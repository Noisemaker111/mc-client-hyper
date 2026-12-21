use super::*;
use crate::mod_shims::test_support::*;
use crate::classloader::ModClassLoader;
use crate::mc_thunks::McRuntime;

#[test]
fn no_argument_loggers_use_the_java_caller_and_restore_the_frame() {
    let mut loader = ModClassLoader::new();
    register_default_mod_shims(&mut loader);
    let mut rt = McRuntime::new();
    for (owner, expected) in [("demo/First", "demo.First"), ("demo/Second", "demo.Second")] {
        let mut cp = CpBuilder::new();
        let get = cp.methodref("org/apache/logging/log4j/LogManager", "getLogger",
            "()Lorg/apache/logging/log4j/Logger;");
        let name = cp.interface_methodref("org/apache/logging/log4j/Logger", "getName",
            "()Ljava/lang/String;");
        let bytes = build_class(&mut cp, owner, "java/lang/Object", vec![], vec![MethodSpec {
            access: 0x0009, name: "read", descriptor: "()Ljava/lang/String;",
            max_stack: 1, max_locals: 0,
            code: cat(&[ref_code(0xb8, get), iface_code(name, 1), vec![0xb0]]),
        }], vec![]);
        loader.define_class_bytes(&bytes).unwrap();
        let value = loader.invoke_static(owner, "read", "()Ljava/lang/String;", &[], &mut rt).unwrap().unwrap();
        assert_eq!(heap_string(&rt, value).as_deref(), Some(expected));
        assert_eq!(loader.caller_class(), None);
    }
}
