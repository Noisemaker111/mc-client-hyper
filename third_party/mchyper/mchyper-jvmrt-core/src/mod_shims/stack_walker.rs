//! The JDK owns the real StackWalker and option selection. A caller query
//! needs the two live Java frames. This does not implement walk() streams.
use super::*;

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    reg_ctx(
        loader,
        state,
        count,
        "java/lang/StackWalker",
        "getCallerClass",
        "()Ljava/lang/Class;",
        |loader, _, rt, args| {
            let walker = recv_handle(args)?;
            match loader.get_instance_field_by_name(walker, "retainClassRef", rt) {
                Some(JValue::I32(1)) => {}
                Some(JValue::I32(0)) => {
                    return Err(
                        loader.implicit_exception("java/lang/UnsupportedOperationException", rt)
                    );
                }
                _ => return Err("StackWalker missing reference policy".to_owned().into()),
            }
            let continuation = loader
                .get_instance_field_by_name(walker, "continuation", rt)
                .ok_or_else(|| "StackWalker missing continuation field".to_owned())?;
            if !is_null_value(continuation) {
                return Err(
                    loader.implicit_exception("java/lang/UnsupportedOperationException", rt)
                );
            }
            let Some(parent) = loader.parent_class().map(str::to_owned) else {
                return Err(loader.implicit_exception("java/lang/IllegalCallerException", rt));
            };
            Ok(Some(loader.class_object_for_name(&parent, rt)))
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform_loader::PlatformClassIndex;
    use std::{fs, path::PathBuf, process::Command};

    #[test]
    #[ignore = "requires verified JDK 21 from MCHYPER_CONSTRUCTOR_RUN"]
    fn callers_match_selected_jdk() {
        let run = PathBuf::from(std::env::var_os("MCHYPER_CONSTRUCTOR_RUN").unwrap());
        let inputs = fs::read_to_string(run.join("libraries.tsv")).unwrap();
        let base = inputs
            .lines()
            .find_map(|s| {
                s.strip_prefix("ac2ca58dc79698741816ed5db6ce50e489852c7d5d05cffcbfcf5315e029fb80\t")
            })
            .map(PathBuf::from)
            .unwrap();
        let bin = base.parent().unwrap().parent().unwrap().join("bin");
        let dir = std::env::temp_dir().join(format!("mc-caller-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("Caller.java"),r#"
class Inspector {
    static final StackWalker walker = StackWalker.getInstance(StackWalker.Option.RETAIN_CLASS_REFERENCE);
    static Class<?> who() { return walker.getCallerClass(); }
    static Class<?> same() { return who(); }
}
class Other { static Class<?> check() { return Inspector.who(); } }
public class Caller {
    static int compare() {
        int result = Inspector.who() == Caller.class ? 1 : 0;
        if (Other.check() == Other.class) result |= 2;
        if (Inspector.same() == Inspector.class) result |= 4;
        try {
            StackWalker.getInstance().getCallerClass();
        } catch (UnsupportedOperationException expected) { result |= 8; }
        if (Inspector.who() == Caller.class) result |= 16;
        return result;
    }
    public static void main(String[] args) { System.out.println(compare()); }
}
"#).unwrap();
        let command = |tool: &str, arg: &str| {
            let out = Command::new(bin.join(format!("{tool}{}", std::env::consts::EXE_SUFFIX)))
                .current_dir(&dir)
                .args(["-cp", ".", arg])
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap()
        };
        command("javac", "Caller.java");
        let stock = command("java", "Caller").trim().parse::<i32>().unwrap();
        assert_eq!(stock, 31);
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        loader.set_platform_index(Arc::new(PlatformClassIndex::from_jars(vec![base])));
        loader.capture_platform_init_errors();
        for owner in ["Inspector", "Other", "Caller"] {
            loader
                .define_class_bytes(&fs::read(dir.join(format!("{owner}.class"))).unwrap())
                .unwrap();
        }
        fs::remove_dir_all(dir).unwrap();
        let mut rt = McRuntime::new();
        let got = loader.invoke_static("Caller", "compare", "()I", &[], &mut rt);
        assert_eq!(
            got,
            Ok(Some(JValue::I32(stock))),
            "{:?}",
            loader.platform_init_errors()
        );
        assert!(
            loader.platform_init_errors().is_empty(),
            "{:?}",
            loader.platform_init_errors()
        );
        // No outer Java frame on direct host entry.
        assert!(
            loader
                .invoke_static("Inspector", "who", "()Ljava/lang/Class;", &[], &mut rt)
                .is_err()
        );
        assert!(loader.parent_class().is_none());
    }
}
