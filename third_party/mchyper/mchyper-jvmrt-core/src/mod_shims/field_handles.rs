//! Instance field VarHandles for the single-threaded bytecode interpreter.
//! Use the same slots as getfield/putfield. No host memory offsets escape.
use super::*;
use crate::classloader::{SHIM_CLASS_FIELD_HANDLE, descriptor_param_types};

#[derive(Clone)]
pub(crate) struct FieldHandle {
    owner: String,
    descriptor: String,
    slot: usize,
    read_only: bool,
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    reg_ctx(
        loader,
        state,
        count,
        "java/lang/invoke/MethodHandles$Lookup",
        "findVarHandle",
        "(Ljava/lang/Class;Ljava/lang/String;Ljava/lang/Class;)Ljava/lang/invoke/VarHandle;",
        |loader, _, rt, args| {
            if args.iter().any(|v| is_null_value(*v)) {
                return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
            }
            let lookup = recv_handle(args)?;
            let mirror = |v: JValue| {
                v.as_ref()
                    .and_then(|h| loader.class_name_of_object(h))
                    .map(str::to_owned)
                    .ok_or_else(|| "VarHandle requires a Class mirror".to_owned())
            };
            let caller = mirror(
                loader
                    .get_instance_field_by_name(lookup, "lookupClass", rt)
                    .ok_or_else(|| "missing Lookup.lookupClass".to_owned())?,
            )?;
            let modes = loader
                .get_instance_field_by_name(lookup, "allowedModes", rt)
                .and_then(|v| v.as_i32())
                .ok_or_else(|| "missing Lookup.allowedModes".to_owned())?;
            let owner = mirror(args[1])?;
            let name = str_arg(rt, args, 2)?;
            let ty = mirror(args[3])?;
            let descriptor = match ty.as_str() {
                "int" => "I".to_owned(),
                "long" => "J".to_owned(),
                "boolean" => "Z".to_owned(),
                "byte" => "B".to_owned(),
                "short" => "S".to_owned(),
                "char" => "C".to_owned(),
                "float" => "F".to_owned(),
                "double" => "D".to_owned(),
                t if t.starts_with('[') => ty,
                _ => format!("L{ty};"),
            };
            if !loader.ensure_class_loaded(&owner) {
                return Err(ClassLoadError::ClassNotFound(owner));
            }
            let Some(field) = loader.loaded_class(&owner).and_then(|cl| {
                cl.fields
                    .iter()
                    .find(|f| f.name == name && f.descriptor == descriptor)
            }) else {
                if loader.field_slot(&owner, &name, &descriptor).is_some() {
                    return Err("inherited VarHandle lookup unsupported".to_owned().into());
                }
                return Err(loader.implicit_exception("java/lang/NoSuchFieldException", rt));
            };
            // Only grant private access to the declaring class, package
            // access within the same package and the same loader scope.
            let package = |n: &str| n.rsplit_once('/').map(|p| p.0.to_owned());
            let same_package = package(&owner) == package(&caller)
                && loader.jdk_module(&caller) == loader.jdk_module(&owner);
            let private = field.access_flags & 2 != 0;
            let allowed = if private {
                caller == owner && modes & 2 != 0
            } else {
                same_package && modes & 8 != 0
            };
            if field.is_static || !allowed {
                if !field.is_static && !private && field.access_flags & 5 != 0 {
                    return Err("cross-package VarHandle lookup unsupported"
                        .to_owned()
                        .into());
                }
                return Err(loader.implicit_exception("java/lang/IllegalAccessException", rt));
            }
            let read_only = field.access_flags & 16 != 0;
            let slot = loader
                .field_slot(&owner, &name, &descriptor)
                .ok_or_else(|| format!("no slot for {owner}.{name}"))?;
            let handle = rt.heap.alloc_instance(SHIM_CLASS_FIELD_HANDLE, 0);
            loader.field_handles.insert(
                handle,
                FieldHandle {
                    owner,
                    descriptor,
                    slot,
                    read_only,
                },
            );
            Ok(Some(JValue::Ref(handle)))
        },
    );
}

fn reference(desc: &str) -> bool {
    desc.starts_with(['L', '['])
}

impl FieldHandle {
    pub(crate) fn invoke(
        &self,
        loader: &mut ModClassLoader,
        rt: &mut McRuntime,
        name: &str,
        descriptor: &str,
        args: &[JValue],
    ) -> Result<Option<JValue>, ClassLoadError> {
        enum Op {
            Read,
            Write,
            Swap,
            Compare,
            Exchange,
            Add,
        }
        let op = match name {
            "get" | "getVolatile" | "getAcquire" | "getOpaque" => Op::Read,
            "set" | "setVolatile" | "setRelease" | "setOpaque" => Op::Write,
            "getAndSet" | "getAndSetAcquire" | "getAndSetRelease" => Op::Swap,
            "compareAndSet"
            | "weakCompareAndSet"
            | "weakCompareAndSetPlain"
            | "weakCompareAndSetAcquire"
            | "weakCompareAndSetRelease" => Op::Compare,
            "compareAndExchange" | "compareAndExchangeAcquire" | "compareAndExchangeRelease" => {
                Op::Exchange
            }
            "getAndAdd" | "getAndAddAcquire" | "getAndAddRelease" => Op::Add,
            _ => {
                return Err(ClassLoadError::MethodNotFound(format!(
                    "VarHandle.{name}{descriptor}"
                )));
            }
        };
        if self.read_only && !matches!(op, Op::Read) {
            return Err(loader.implicit_exception("java/lang/UnsupportedOperationException", rt));
        }
        let params = descriptor_param_types(descriptor)?;
        let count = match op {
            Op::Read => 1,
            Op::Compare | Op::Exchange => 3,
            _ => 2,
        };
        let result = descriptor.split_once(')').unwrap().1;
        let compatible =
            |d: &str| d == self.descriptor || (reference(d) && reference(&self.descriptor));
        let returns = match op {
            Op::Compare => result == "Z",
            Op::Write => result == "V",
            _ => compatible(result),
        };
        if params.len() != count
            || args.len() != count
            || !returns
            || !reference(&params[0])
            || !params[1..].iter().all(|p| compatible(p))
        {
            return Err(loader.implicit_exception("java/lang/invoke/WrongMethodTypeException", rt));
        }
        let Some(target) = args[0].as_ref() else {
            return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
        };
        if !loader.is_instance_of_name(target, &self.owner, rt) {
            return Err(loader.implicit_exception("java/lang/ClassCastException", rt));
        }
        if reference(&self.descriptor) {
            let ty = self
                .descriptor
                .strip_prefix('L')
                .and_then(|v| v.strip_suffix(';'))
                .unwrap_or(&self.descriptor);
            for value in &args[1..] {
                if let Some(h) = value.as_ref()
                    && !loader.is_instance_of_name(h, ty, rt)
                {
                    return Err(loader.implicit_exception("java/lang/ClassCastException", rt));
                }
            }
        } else if !matches!(self.descriptor.as_str(), "I" | "J" | "Z") {
            return Err(format!("unsupported VarHandle type {}", self.descriptor).into());
        }
        let old = rt
            .heap
            .get_field(target, self.slot)
            .map_err(|e| format!("VarHandle read: {e:?}"))?;
        let matched = matches!(op, Op::Compare | Op::Exchange) && old == args[1];
        let write = match op {
            Op::Read => None,
            Op::Compare | Op::Exchange => matched.then_some(args[2]),
            Op::Write | Op::Swap => Some(args[1]),
            Op::Add => Some(match (old, args[1]) {
                (JValue::I32(a), JValue::I32(b)) if self.descriptor == "I" => {
                    JValue::I32(a.wrapping_add(b))
                }
                (JValue::I64(a), JValue::I64(b)) => JValue::I64(a.wrapping_add(b)),
                _ => {
                    return Err(
                        loader.implicit_exception("java/lang/UnsupportedOperationException", rt)
                    );
                }
            }),
        };
        if let Some(value) = write {
            rt.heap
                .set_field(target, self.slot, value)
                .map_err(|e| format!("VarHandle write: {e:?}"))?;
        }
        if let Some(h) = old.as_ref()
            && !matches!(op, Op::Compare | Op::Write)
            && reference(result)
        {
            let ty = result
                .strip_prefix('L')
                .and_then(|d| d.strip_suffix(';'))
                .unwrap_or(result);
            if !loader.is_instance_of_name(h, ty, rt) {
                return Err(loader.implicit_exception("java/lang/ClassCastException", rt));
            }
        }
        Ok(match op {
            Op::Write => None,
            Op::Compare => Some(JValue::I32(i32::from(matched))),
            _ => Some(old),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform_loader::PlatformClassIndex;
    use std::{fs, path::PathBuf, process::Command};
    const SOURCE: &str = r#"
import java.lang.invoke.*;
import java.util.concurrent.ConcurrentSkipListMap;
import java.util.concurrent.atomic.*;
class OtherField { private int value; }
public class FieldCalls {
    private int padding = 5;
    private int value = 11;
    private String label;
    private final int frozen = 13;
    public static int probe(int step) throws Exception {
        FieldCalls obj = new FieldCalls();
        MethodHandles.Lookup lookup = MethodHandles.lookup();
        if (lookup.lookupClass() != FieldCalls.class) return -1;
        VarHandle v = lookup.findVarHandle(FieldCalls.class,"value",int.class);
        if (step == 9) {
            var access = jdk.internal.access.SharedSecrets.getJavaLangRefAccess();
            if (access != jdk.internal.access.SharedSecrets.getJavaLangRefAccess()) return -16;
            var q = access.newNativeReferenceQueue();
            if (q == access.newNativeReferenceQueue() || q.poll() != null) return -17;
            var weak = new java.lang.ref.WeakReference<Object>(obj, q);
            if (weak.get()!=obj) return -18;
            weak.clear();
            return weak.get()==null ? 61 : -19;
        }
        switch(step) {
        case 1:
            if (v.compareAndSet(obj,3,7) || obj.value != 11) return -2;
            if (!v.compareAndSet(obj,11,19)) return -3;
            return 100*(int)v.getAndAdd(obj,4) + obj.value;
        case 2:
            VarHandle l = lookup.findVarHandle(FieldCalls.class,"label",String.class);
            if (!l.compareAndSet(obj,null,"old") || l.compareAndSet(obj,null,"bad")) return -4;
            if (l.getAndSet(obj,"new") != "old" || obj.label != "new") return -5;
            try { l.set(obj,(Object)obj); } catch(ClassCastException e) { return obj.label == "new"?31:-6; }
            return -7;
        case 3:
            try {lookup.findVarHandle(FieldCalls.class,"value",long.class);}
            catch (NoSuchFieldException e) {return 37;} return -8;
        case 4:
            try {lookup.findVarHandle(OtherField.class,"value",int.class);}
            catch (IllegalAccessException e) {return 41;} return -9;
        case 5:
            try {lookup.findVarHandle(FieldCalls.class,"frozen",int.class).set(obj,4);}
            catch(UnsupportedOperationException e) {return 43;} return -10;
        case 6:
            AtomicBoolean b=new AtomicBoolean(true);
            if(!b.compareAndSet(true,false) || b.get()) return -11;
            AtomicReference<String> r=new AtomicReference<>("yes");
            return r.compareAndSet("yes","changed") && r.get()=="changed"?47:-12;
        case 7:
            ConcurrentSkipListMap<String,String> m=new ConcurrentSkipListMap<>();
            if (m.put("k","first")!=null || m.put("k","second")!="first") return -13;
            return m.get("k")=="second" ? 53:-14;
        case 8:
            jdk.internal.misc.Unsafe u=jdk.internal.misc.Unsafe.getUnsafe();
            long offset=u.objectFieldOffset(FieldCalls.class.getDeclaredField("value"));
            if(!u.compareAndSetInt(obj,offset,11,59) || obj.padding!=5) return -15;
            return obj.value;
        default: throw new AssertionError();
        }
    }
    public static void main(String[] args) throws Exception {
        for (int step=1;step<=9;step++) System.out.println(probe(step));
    }
}
"#;
    #[test]
    fn literal_pool_releases_unreachable_strings_before_slot_reuse() {
        let mut rt = McRuntime::new();
        let first = rt.heap.intern_string("live".into(), None);
        let released = rt.heap.intern_string("released".into(), None);
        rt.heap.collect_garbage(&[first]);
        let replacement = rt.heap.alloc_string("different");
        assert_eq!(replacement, released);
        assert_eq!(rt.heap.intern_string("live".into(), None), first);
        let fresh = rt.heap.intern_string("released".into(), None);
        assert_ne!(fresh, replacement);
        assert_eq!(rt.heap.java_string(fresh).unwrap(), "released");
    }

    #[test]
    #[ignore = "requires pinned JDK 21"]
    fn field_handles_match_selected_jdk() {
        let home = PathBuf::from(std::env::var_os("MCHYPER_JDK").unwrap());
        let dir = std::env::temp_dir().join(format!("mchyper-field-handle-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let tool = |name: &str| {
            Command::new(
                home.join("bin")
                    .join(format!("{name}{}", std::env::consts::EXE_SUFFIX)),
            )
        };
        fs::write(dir.join("FieldCalls.java"), SOURCE).unwrap();
        assert!(
            tool("javac")
                .current_dir(&dir)
                .args([
                    "--add-exports",
                    "java.base/jdk.internal.misc=ALL-UNNAMED",
                    "--add-exports",
                    "java.base/jdk.internal.access=ALL-UNNAMED"
                ])
                .arg("FieldCalls.java")
                .status()
                .unwrap()
                .success()
        );
        let output = tool("java")
            .current_dir(&dir)
            .args([
                "--add-exports",
                "java.base/jdk.internal.misc=ALL-UNNAMED",
                "--add-exports",
                "java.base/jdk.internal.access=ALL-UNNAMED",
            ])
            .args(["-cp", ".", "FieldCalls"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stock: Vec<i32> = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|s| s.parse().unwrap())
            .collect();
        assert_eq!(stock, [1923, 31, 37, 41, 43, 47, 53, 59, 61]);
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        loader.set_platform_index(Arc::new(PlatformClassIndex::from_jars(vec![
            home.join("jmods/java.base.jmod"),
        ])));
        loader.capture_platform_init_errors();
        for name in ["FieldCalls", "OtherField"] {
            loader
                .define_class_bytes(&fs::read(dir.join(format!("{name}.class"))).unwrap())
                .unwrap();
        }
        fs::remove_dir_all(dir).unwrap();
        let mut rt = McRuntime::new();
        // Check the startup service before any collection can initialize Reference.
        for step in [9, 1, 2, 3, 4, 5, 6, 7, 8] {
            let expected = stock[step as usize - 1];
            let actual =
                loader.invoke_static("FieldCalls", "probe", "(I)I", &[JValue::I32(step)], &mut rt);
            assert_eq!(
                actual,
                Ok(Some(JValue::I32(expected))),
                "step {step}: {:?}",
                loader.platform_init_errors()
            );
        }
        // The interpreter and native constant trampoline must share the
        // String.intern table while ordinary allocations stay distinct.
        use crate::classloader::CpEntry;
        let cp = &loader.loaded_class("FieldCalls").unwrap().const_pool;
        let literal = cp
            .iter()
            .position(|e| {
                matches!(e, CpEntry::String { string_index }
            if matches!(&cp[*string_index as usize],CpEntry::Utf8(s) if s=="old"))
            })
            .unwrap();
        let id = loader
            .native_const_string("FieldCalls", literal as i32, &mut rt)
            .unwrap();
        let other = rt.heap.alloc_string("old");
        assert_ne!(id, i64::from(other.0));
        let canonical = loader
            .invoke_virtual(other, "intern", "()Ljava/lang/String;", &[], &mut rt)
            .unwrap();
        assert_eq!(canonical, Some(JValue::Ref(ObjHandle(id as i32))));
        assert!(
            loader.platform_init_errors().is_empty(),
            "{:?}",
            loader.platform_init_errors()
        );
    }
}
