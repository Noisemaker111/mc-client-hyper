//! A host provider for Netty's two plain ConcurrentHashMap factories. Verify
//! the installed body has no platform reads or other calls before routing
//! here. This does not initialize PlatformDependent or serve native memory.
use super::*;
use crate::classloader::{LoadedClass, cp_class_name, cp_member_ref};

const OWNER: &str = "io/netty/util/internal/PlatformDependent";
const METHOD: &str = "newConcurrentHashMap";
const EMPTY: &str = "()Ljava/util/concurrent/ConcurrentMap;";
const CAPACITY: &str = "(I)Ljava/util/concurrent/ConcurrentMap;";
const MAP: &str = "java/util/concurrent/ConcurrentHashMap";

fn constructor(class: &LoadedClass, desc: &str) -> Option<&'static str> {
    let method = class.methods.iter().find(|m| {
        m.is_public
            && m.is_static
            && m.name == METHOD
            && m.descriptor == desc
            && m.exception_table.is_empty()
    })?;
    // new, dup, [iload_0], invokespecial, areturn
    let (ty, init, sig) = match method.code.as_slice() {
        &[0xbb, a, b, 0x59, 0xb7, c, d, 0xb0] if desc == EMPTY => ([a, b], [c, d], "()V"),
        &[0xbb, a, b, 0x59, 0x1a, 0xb7, c, d, 0xb0] if desc == CAPACITY => ([a, b], [c, d], "(I)V"),
        _ => return None,
    };
    let cp = &class.const_pool;
    let target = cp_class_name(cp, u16::from_be_bytes(ty)).ok()?;
    let (owner, name, descriptor) = cp_member_ref(cp, u16::from_be_bytes(init)).ok()?;
    (target == MAP && owner == MAP && name == "<init>" && descriptor == sig).then_some(sig)
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    for desc in [EMPTY, CAPACITY] {
        reg_ctx(
            loader,
            state,
            count,
            OWNER,
            METHOD,
            desc,
            move |loader, _, rt, args| {
                let signature = loader
                    .declared_class(OWNER)
                    .and_then(|c| constructor(c, desc))
                    .ok_or_else(|| {
                        format!("missing or changed map provider {OWNER}.{METHOD}{desc}")
                    })?;
                if desc == CAPACITY && i32_arg(args, 0)? < 0 {
                    return Err(loader.implicit_exception("java/lang/IllegalArgumentException", rt));
                }
                let handle = loader.new_instance(MAP, rt)?;
                loader.invoke_constructor(handle, MAP, signature, args, rt)?;
                Ok(Some(JValue::Ref(handle)))
            },
        );
    }
}

#[test]
#[ignore = "requires MCHYPER_CONSTRUCTOR_RUN with pinned Netty and JDK"]
fn netty_constants_share_keys_and_reject_duplicates() {
    use crate::platform_loader::PlatformClassIndex;
    use std::path::PathBuf;
    let mut loader = ModClassLoader::new();
    let mut rt = McRuntime::new();
    register_default_mod_shims(&mut loader);
    assert!(
        loader
            .invoke_static(OWNER, METHOD, EMPTY, &[], &mut rt)
            .is_err()
    );
    let dir = PathBuf::from(std::env::var_os("MCHYPER_CONSTRUCTOR_RUN").unwrap());
    let libraries = std::fs::read_to_string(dir.join("libraries.tsv")).unwrap();
    loader.set_platform_index(Arc::new(PlatformClassIndex::from_jars(
        libraries
            .lines()
            .map(|line| PathBuf::from(line.split_once('\t').unwrap().1))
            .collect(),
    )));
    loader.capture_platform_init_errors();
    let mut changed = loader.declared_class(OWNER).unwrap().clone();
    changed
        .methods
        .iter_mut()
        .find(|m| m.name == METHOD && m.descriptor == EMPTY)
        .unwrap()
        .code[3] = 0x00;
    assert!(constructor(&changed, EMPTY).is_none());
    let first = loader
        .invoke_static(OWNER, METHOD, EMPTY, &[], &mut rt)
        .unwrap()
        .unwrap()
        .as_ref()
        .unwrap();
    let other = loader
        .invoke_static(OWNER, METHOD, CAPACITY, &[JValue::I32(8)], &mut rt)
        .unwrap()
        .unwrap()
        .as_ref()
        .unwrap();
    assert_ne!(first, other);
    assert!(
        matches!(loader.invoke_static(OWNER,METHOD,CAPACITY,&[JValue::I32(-1)],&mut rt),
        Err(ClassLoadError::JavaException{class,..}) if class=="java/lang/IllegalArgumentException")
    );
    let key = JValue::Ref(rt.heap.alloc_string("probe"));
    let a = JValue::Ref(rt.heap.alloc_string("a"));
    let b = JValue::Ref(rt.heap.alloc_string("b"));
    const PUT: &str = "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;";
    assert_eq!(
        loader
            .invoke_virtual(first, "putIfAbsent", PUT, &[key, a], &mut rt)
            .unwrap(),
        Some(JValue::Null)
    );
    assert_eq!(
        loader
            .invoke_virtual(first, "putIfAbsent", PUT, &[key, b], &mut rt)
            .unwrap(),
        Some(a)
    );
    assert!(
        matches!(loader.invoke_virtual(first,"putIfAbsent",PUT,&[key,JValue::Null],&mut rt),
        Err(ClassLoadError::JavaException{class,..}) if class=="java/lang/NullPointerException")
    );
    assert_eq!(
        loader
            .invoke_virtual(other, "size", "()I", &[], &mut rt)
            .unwrap(),
        Some(JValue::I32(0))
    );
    for kind in ["AttributeKey", "Signal"] {
        let owner = format!("io/netty/util/{kind}");
        let desc = format!("(Ljava/lang/String;)L{owner};");
        let k = loader
            .invoke_static(&owner, "valueOf", &desc, &[key], &mut rt)
            .unwrap()
            .unwrap();
        assert!(!is_null_value(k));
        let same = JValue::Ref(rt.heap.alloc_string("probe"));
        assert_eq!(
            loader
                .invoke_static(&owner, "valueOf", &desc, &[same], &mut rt)
                .unwrap(),
            Some(k)
        );
        if kind == "AttributeKey" {
            assert!(
                matches!(loader.invoke_static(&owner,"newInstance",&desc,&[same],&mut rt),
                Err(ClassLoadError::JavaException{class,..}) if class=="java/lang/IllegalArgumentException")
            );
        }
    }
    assert!(
        loader.platform_init_errors().is_empty(),
        "{:?}",
        loader.platform_init_errors()
    );
}
