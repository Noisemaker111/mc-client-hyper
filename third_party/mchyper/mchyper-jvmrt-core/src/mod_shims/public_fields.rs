//! Public Class field queries return fresh mirrors in JDK 21 traversal order.
use super::reflected_fields::{declared, exception, mirror};
use super::*;

fn public_fields(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    class: ObjHandle,
    name: Option<&str>,
) -> Result<JValue, ClassLoadError> {
    let root = loader
        .class_name_of_object(class)
        .ok_or_else(|| "field lookup requires a class mirror".to_owned())?;
    let mut pending = vec![root.to_owned()];
    let mut visited = HashSet::new();
    let mut fields = Vec::new();
    while let Some(owner) = pending.pop() {
        // Object has no public fields and may be intrinsic. Deduplicate diamond
        // paths by declaring class, preserving same-named fields on other owners.
        if owner == "java/lang/Object" || !visited.insert(owner.clone()) {
            continue;
        }
        let handle = loader
            .class_object_for_name(&owner, rt)
            .as_ref()
            .ok_or_else(|| "missing class mirror".to_owned())?;
        for field in declared(loader, state, rt, handle, true)? {
            if let Some(key) = name {
                if field.0.name == key {
                    // A successful getField must not link unrelated ancestors.
                    return mirror(state, rt, handle, field);
                }
            } else {
                fields.push(mirror(state, rt, handle, field)?);
            }
        }
        // Reverse push for depth-first traversal of direct interfaces in
        // class-file order, followed by the superclass. Use declaration-only
        // metadata too. Primitives and arrays have no declarations to follow.
        if let Some(meta) = loader.declared_class(&owner) {
            pending.extend(meta.super_name.iter().cloned());
            pending.extend(meta.interfaces.iter().rev().cloned());
        }
    }
    match name {
        Some(key) => Err(exception(
            loader,
            state,
            rt,
            "java/lang/NoSuchFieldException",
            key,
        )),
        None => Ok(alloc_object_array(rt, &fields)),
    }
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
        "java/lang/Class",
        "getField",
        "(Ljava/lang/String;)Ljava/lang/reflect/Field;",
        |loader, state, rt, args| {
            if args.get(1).copied().is_some_and(is_null_value) {
                return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
            }
            let name = str_arg(rt, args, 1)?;
            public_fields(loader, state, rt, recv_handle(args)?, Some(&name)).map(Some)
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        "java/lang/Class",
        "getFields",
        "()[Ljava/lang/reflect/Field;",
        |loader, state, rt, args| {
            public_fields(loader, state, rt, recv_handle(args)?, None).map(Some)
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform_loader::PlatformClassIndex;
    use std::{fs, path::PathBuf, process::Command};

    const SOURCE: &str = r#"
import java.lang.reflect.Field;

interface Root { int key = 7; }
interface Left extends Root { int left = 11; }
interface Right extends Root { int key = 13; }
class Base { public String value; public int key; public int same; }
class Child extends Base implements Left, Right {
    public int same;
    private int hidden;
    public String local;
}
class Absent {}
class Broken { public Absent broken; }
class Local extends Broken { public int ok; }

class FieldRead {
    static int probe() throws Exception {
        Child obj = new Child();
        obj.value = "before";
        Class<?> type = obj.getClass();
        Field a = type.getField("value");
        Field b = type.getField("value");
        if (a == b || !a.equals(b) || a.getDeclaringClass() != Base.class ||
            a.getType() != String.class || !"before".equals(a.get(obj))) return -1;
        obj.value = "after";
        if (!"after".equals(b.get(obj))) return -2;
        if (type.getField("same").getDeclaringClass() != Child.class ||
            type.getField("key").getDeclaringClass() != Root.class) return -3;
        try { type.getField("hidden"); return -4; } catch (NoSuchFieldException expected) {}
        try { type.getField("absent"); return -5; } catch (NoSuchFieldException expected) {}
        try { type.getField(null); return -6; } catch (NullPointerException expected) {}
        return Local.class.getField("ok").getModifiers();
    }
}

class FieldScan {
    static int probe() throws Exception {
        Field[] a = Child.class.getFields();
        Field old = a[0];
        a[0] = null;
        Field[] b = Child.class.getFields();
        if (a == b || a[0] != null || old == b[0] || !old.equals(b[0])) return -1;
        Field[] expected = {
            Child.class.getDeclaredField("same"), Child.class.getDeclaredField("local"),
            Left.class.getDeclaredField("left"), Root.class.getDeclaredField("key"),
            Right.class.getDeclaredField("key"), Base.class.getDeclaredField("value"),
            Base.class.getDeclaredField("key"), Base.class.getDeclaredField("same")
        };
        if (b.length != expected.length) return -2;
        for (int i = 0; i < b.length; i++)
            if (!b[i].equals(expected[i]) || b[i] == a[i]) return -3 - i;
        try { Local.class.getFields(); return -20; } catch (NoClassDefFoundError e) {}
        return b.length;
    }
}

public class FieldCalls {
    public static void main(String[] args) throws Exception {
        System.out.println(FieldRead.probe());
        System.out.println(FieldScan.probe());
    }
}
"#;

    #[test]
    #[ignore = "set MCHYPER_JDK to the JDK 21 used by the pack probe"]
    fn public_fields_match_selected_jdk() {
        let home = PathBuf::from(std::env::var_os("MCHYPER_JDK").unwrap());
        let dir = std::env::temp_dir().join(format!("mchyper-fields-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let run = |tool: &str, args: &[&str]| {
            let output = Command::new(
                home.join("bin")
                    .join(format!("{tool}{}", std::env::consts::EXE_SUFFIX)),
            )
            .current_dir(&dir)
            .args(args)
            .output()
            .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap()
        };
        fs::write(dir.join("FieldCalls.java"), SOURCE).unwrap();
        run("javac", &["-proc:none", "FieldCalls.java"]);
        // With the dependency present the expected linkage error must disappear.
        let linked = run("java", &["-cp", ".", "FieldCalls"]);
        assert_eq!(linked.lines().collect::<Vec<_>>(), ["1", "-20"]);
        fs::remove_file(dir.join("Absent.class")).unwrap();
        let stock = run("java", &["-cp", ".", "FieldCalls"]);
        let expected: Vec<i32> = stock.lines().map(|s| s.parse().unwrap()).collect();
        assert_eq!(expected, [1, 8]);

        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        loader.set_platform_index(Arc::new(PlatformClassIndex::from_jars(vec![
            home.join("jmods/java.base.jmod"),
        ])));
        for name in [
            "Root",
            "Left",
            "Right",
            "Base",
            "Child",
            "Broken",
            "Local",
            "FieldRead",
            "FieldScan",
        ] {
            let bytes = fs::read(dir.join(format!("{name}.class"))).unwrap();
            loader.define_class_bytes(&bytes).unwrap();
        }
        fs::remove_dir_all(dir).unwrap();
        let mut rt = McRuntime::new();
        for (caller, result) in ["FieldRead", "FieldScan"].into_iter().zip(expected) {
            assert_eq!(
                loader.invoke_static(caller, "probe", "()I", &[], &mut rt),
                Ok(Some(JValue::I32(result))),
                "{caller}"
            );
        }
    }
}
