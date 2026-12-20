//! Per-loader value map backing `java/lang/ClassLoader.createOrGetClassLoaderValueMap`
//! on the built-in shim class-loader handles. Verifies the installed JDK 21
//! bytecode before lazily creating and caching a real `ConcurrentHashMap`.
use super::*;
use crate::classloader::{CpEntry, LoadedClass, cp_class_name, cp_member_ref};

const METHOD: &str = "createOrGetClassLoaderValueMap";
const DESC: &str = "()Ljava/util/concurrent/ConcurrentHashMap;";
const FIELD: &str = "classLoaderValueMap";
const FIELD_DESC: &str = "Ljava/util/concurrent/ConcurrentHashMap;";
const MAP: &str = "java/util/concurrent/ConcurrentHashMap";
const TRY_SET: &str = "trySetObjectField";
const TRY_SET_DESC: &str = "(Ljava/lang/String;Ljava/lang/Object;)Z";
const UNSAFE: &str = "jdk/internal/misc/Unsafe";

fn cp_string(cp: &[CpEntry], index: u16) -> Option<&str> {
    let Some(CpEntry::String { string_index }) = cp.get(usize::from(index)) else {
        return None;
    };
    match cp.get(usize::from(*string_index)) {
        Some(CpEntry::Utf8(text)) => Some(text.as_str()),
        _ => None,
    }
}

fn verify_try_set_object_field(class: &LoadedClass) -> bool {
    let Some(method) = class.methods.iter().find(|m| {
        !m.is_static
            && m.name == TRY_SET
            && m.descriptor == TRY_SET_DESC
            && m.exception_table.is_empty()
    }) else {
        return false;
    };
    let (get_unsafe, class_idx, offset_ref, cas_ref) = match method.code.as_slice() {
        // invokestatic, astore_3, ldc, astore 4, aload_3, aload 4, aload_1,
        // invokevirtual, lstore 5, aload_3, aload_0, lload 5, aconst_null,
        // aload_2, invokevirtual, ireturn
        &[
            0xb8, a, b, 0x4e, 0x12, c, 0x3a, 0x04, 0x2d, 0x19, 0x04, 0x2b, 0xb6, d, e, 0x37,
            0x05, 0x2d, 0x2a, 0x16, 0x05, 0x01, 0x2c, 0xb6, f, g, 0xac,
        ] => (
            u16::from_be_bytes([a, b]),
            u16::from(c),
            u16::from_be_bytes([d, e]),
            u16::from_be_bytes([f, g]),
        ),
        &[
            0xb8, a, b, 0x4e, 0x13, c1, c2, 0x3a, 0x04, 0x2d, 0x19, 0x04, 0x2b, 0xb6, d, e, 0x37,
            0x05, 0x2d, 0x2a, 0x16, 0x05, 0x01, 0x2c, 0xb6, f, g, 0xac,
        ] => (
            u16::from_be_bytes([a, b]),
            u16::from_be_bytes([c1, c2]),
            u16::from_be_bytes([d, e]),
            u16::from_be_bytes([f, g]),
        ),
        _ => return false,
    };
    let cp = &class.const_pool;
    cp_member_ref(cp, get_unsafe).ok().as_deref_tuple()
        == Some((UNSAFE, "getUnsafe", "()Ljdk/internal/misc/Unsafe;"))
        && cp_class_name(cp, class_idx).ok().as_deref() == Some(LOADER)
        && cp_member_ref(cp, offset_ref).ok().as_deref_tuple()
            == Some((UNSAFE, "objectFieldOffset", "(Ljava/lang/Class;Ljava/lang/String;)J"))
        && cp_member_ref(cp, cas_ref).ok().as_deref_tuple()
            == Some((
                UNSAFE,
                "compareAndSetReference",
                "(Ljava/lang/Object;JLjava/lang/Object;Ljava/lang/Object;)Z",
            ))
}

trait TupleDeref {
    fn as_deref_tuple(&self) -> Option<(&str, &str, &str)>;
}

impl TupleDeref for Option<(String, String, String)> {
    fn as_deref_tuple(&self) -> Option<(&str, &str, &str)> {
        self.as_ref()
            .map(|(a, b, c)| (a.as_str(), b.as_str(), c.as_str()))
    }
}

fn verify_provider(class: &LoadedClass) -> bool {
    let Some(method) = class.methods.iter().find(|m| {
        !m.is_static
            && m.name == METHOD
            && m.descriptor == DESC
            && m.exception_table.is_empty()
    }) else {
        return false;
    };
    let (get1, new_ty, init_ref, field_str, try_set_ref, get2) = match method.code.as_slice() {
        // aload_0, getfield, astore_1, aload_1, ifnonnull +29,
        // new, dup, invokespecial, astore_1,
        // aload_0, ldc_w, aload_1, invokevirtual, istore_2, iload_2, ifne +8,
        // aload_0, getfield, astore_1, aload_1, areturn
        &[
            0x2a, 0xb4, a, b, 0x4c, 0x2b, 0xc7, 0x00, 0x1d, 0xbb, c, d, 0x59, 0xb7, e, f, 0x4c,
            0x2a, 0x13, g, h, 0x2b, 0xb6, i, j, 0x3d, 0x1c, 0x9a, 0x00, 0x08, 0x2a, 0xb4, k, l,
            0x4c, 0x2b, 0xb0,
        ] => (
            u16::from_be_bytes([a, b]),
            u16::from_be_bytes([c, d]),
            u16::from_be_bytes([e, f]),
            u16::from_be_bytes([g, h]),
            u16::from_be_bytes([i, j]),
            u16::from_be_bytes([k, l]),
        ),
        &[
            0x2a, 0xb4, a, b, 0x4c, 0x2b, 0xc7, 0x00, 0x1c, 0xbb, c, d, 0x59, 0xb7, e, f, 0x4c,
            0x2a, 0x12, g, 0x2b, 0xb6, i, j, 0x3d, 0x1c, 0x9a, 0x00, 0x08, 0x2a, 0xb4, k, l, 0x4c,
            0x2b, 0xb0,
        ] => (
            u16::from_be_bytes([a, b]),
            u16::from_be_bytes([c, d]),
            u16::from_be_bytes([e, f]),
            u16::from(g),
            u16::from_be_bytes([i, j]),
            u16::from_be_bytes([k, l]),
        ),
        _ => return false,
    };
    let cp = &class.const_pool;
    let field_ref = Some((LOADER, FIELD, FIELD_DESC));
    cp_member_ref(cp, get1).ok().as_deref_tuple() == field_ref
        && cp_class_name(cp, new_ty).ok().as_deref() == Some(MAP)
        && cp_member_ref(cp, init_ref).ok().as_deref_tuple() == Some((MAP, "<init>", "()V"))
        && cp_string(cp, field_str) == Some(FIELD)
        && cp_member_ref(cp, try_set_ref).ok().as_deref_tuple()
            == Some((LOADER, TRY_SET, TRY_SET_DESC))
        && cp_member_ref(cp, get2).ok().as_deref_tuple() == field_ref
        && verify_try_set_object_field(class)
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
        LOADER,
        METHOD,
        DESC,
        |loader, state, rt, args| {
            let Some(receiver_val) = args.first().copied() else {
                return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
            };
            if is_null_value(receiver_val) {
                return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
            }
            if !loader
                .declared_class(LOADER)
                .is_some_and(verify_provider)
            {
                return Err(
                    format!("missing or changed value map provider {LOADER}.{METHOD}{DESC}").into(),
                );
            }
            let receiver = recv_handle(args)?;
            {
                let st = lock(state);
                if st.class_loaders.app != Some(receiver)
                    && st.class_loaders.platform != Some(receiver)
                {
                    return Err("unsupported custom ClassLoader".to_owned().into());
                }
                if let Some(&existing) = st.class_loaders.value_maps.get(&receiver) {
                    return Ok(Some(JValue::Ref(existing)));
                }
            }
            let map = loader.new_instance(MAP, rt)?;
            loader.invoke_constructor(map, MAP, "()V", &[], rt)?;
            let mut st = lock(state);
            let stored = *st.class_loaders.value_maps.entry(receiver).or_insert(map);
            Ok(Some(JValue::Ref(stored)))
        },
    );
}

#[test]
fn rejects_missing_jdk_provider_without_silent_empty_map() {
    let mut loader = ModClassLoader::new();
    let mut rt = McRuntime::new();
    register_default_mod_shims(&mut loader);
    let app = loader
        .invoke_static(LOADER, "getSystemClassLoader", GET, &[], &mut rt)
        .unwrap()
        .unwrap()
        .as_ref()
        .unwrap();
    let err = loader
        .invoke_virtual(app, METHOD, DESC, &[], &mut rt)
        .unwrap_err();
    assert!(
        err.to_string().contains("missing or changed value map provider"),
        "unexpected error: {err}"
    );
}

#[test]
#[ignore = "requires MCHYPER_CONSTRUCTOR_RUN with pinned JDK 21.0.13"]
fn class_loader_value_map_shares_mutable_state_per_loader_and_rejects_wrong_receivers() {
    use crate::platform_loader::PlatformClassIndex;
    use std::path::PathBuf;

    let mut loader = ModClassLoader::new();
    let mut rt = McRuntime::new();
    register_default_mod_shims(&mut loader);

    let dir = PathBuf::from(std::env::var_os("MCHYPER_CONSTRUCTOR_RUN").unwrap());
    let libraries = std::fs::read_to_string(dir.join("libraries.tsv")).unwrap();
    loader.set_platform_index(Arc::new(PlatformClassIndex::from_jars(
        libraries
            .lines()
            .map(|line| PathBuf::from(line.split_once('\t').unwrap().1))
            .collect(),
    )));
    loader.capture_platform_init_errors();

    // Verify real JDK bytecode matches and mutated bytecode is rejected.
    let declared = loader.declared_class(LOADER).unwrap().clone();
    assert!(verify_provider(&declared));
    let mut bad_map = declared.clone();
    bad_map
        .methods
        .iter_mut()
        .find(|m| m.name == METHOD && m.descriptor == DESC)
        .unwrap()
        .code[0] = 0x00;
    assert!(!verify_provider(&bad_map));
    let mut bad_cas = declared;
    bad_cas
        .methods
        .iter_mut()
        .find(|m| m.name == TRY_SET && m.descriptor == TRY_SET_DESC)
        .unwrap()
        .code[0] = 0x00;
    assert!(!verify_provider(&bad_cas));

    let app = loader
        .invoke_static(LOADER, "getSystemClassLoader", GET, &[], &mut rt)
        .unwrap()
        .unwrap()
        .as_ref()
        .unwrap();
    let platform = loader
        .invoke_static(LOADER, "getPlatformClassLoader", GET, &[], &mut rt)
        .unwrap()
        .unwrap()
        .as_ref()
        .unwrap();
    assert_ne!(app, platform);
    // Built-in shim handles keep zero invented field slots.
    assert!(rt.heap.get_field(app, 0).is_err());
    assert!(rt.heap.get_field(platform, 0).is_err());

    // Caller 1: System$2 via SharedSecrets.getJavaLangAccess().
    let jla = loader
        .invoke_static(
            "jdk/internal/access/SharedSecrets",
            "getJavaLangAccess",
            "()Ljdk/internal/access/JavaLangAccess;",
            &[],
            &mut rt,
        )
        .unwrap()
        .unwrap()
        .as_ref()
        .unwrap();
    let jla_desc = "(Ljava/lang/ClassLoader;)Ljava/util/concurrent/ConcurrentHashMap;";
    let app_map_via_jla = loader
        .invoke_virtual(jla, METHOD, jla_desc, &[JValue::Ref(app)], &mut rt)
        .unwrap()
        .unwrap()
        .as_ref()
        .unwrap();

    let key = JValue::Ref(rt.heap.alloc_string("probe-key"));
    let val_a = JValue::Ref(rt.heap.alloc_string("val-a"));
    let val_b = JValue::Ref(rt.heap.alloc_string("val-b"));
    const PUT_IF_ABSENT: &str = "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;";
    const GET_OBJ: &str = "(Ljava/lang/Object;)Ljava/lang/Object;";

    assert_eq!(
        loader
            .invoke_virtual(app_map_via_jla, "putIfAbsent", PUT_IF_ABSENT, &[key, val_a], &mut rt)
            .unwrap(),
        Some(JValue::Null)
    );

    // Caller 2 (independent): direct ClassLoader.createOrGetClassLoaderValueMap() reuses the same map.
    let app_map_direct = loader
        .invoke_virtual(app, METHOD, DESC, &[], &mut rt)
        .unwrap()
        .unwrap()
        .as_ref()
        .unwrap();
    assert_eq!(app_map_via_jla, app_map_direct);
    assert_eq!(
        loader
            .invoke_virtual(app_map_direct, "get", GET_OBJ, &[key], &mut rt)
            .unwrap(),
        Some(val_a)
    );
    assert_eq!(
        loader
            .invoke_virtual(app_map_direct, "putIfAbsent", PUT_IF_ABSENT, &[key, val_b], &mut rt)
            .unwrap(),
        Some(val_a)
    );

    // Platform loader gets a distinct, isolated map reused across callers.
    let platform_map_via_jla = loader
        .invoke_virtual(jla, METHOD, jla_desc, &[JValue::Ref(platform)], &mut rt)
        .unwrap()
        .unwrap()
        .as_ref()
        .unwrap();
    assert_ne!(app_map_via_jla, platform_map_via_jla);
    assert_eq!(
        loader
            .invoke_virtual(platform_map_via_jla, "get", GET_OBJ, &[key], &mut rt)
            .unwrap(),
        Some(JValue::Null)
    );
    assert_eq!(
        loader
            .invoke_virtual(
                platform_map_via_jla,
                "putIfAbsent",
                PUT_IF_ABSENT,
                &[key, val_b],
                &mut rt,
            )
            .unwrap(),
        Some(JValue::Null)
    );
    let platform_map_direct = loader
        .invoke_virtual(platform, METHOD, DESC, &[], &mut rt)
        .unwrap()
        .unwrap()
        .as_ref()
        .unwrap();
    assert_eq!(platform_map_via_jla, platform_map_direct);
    assert_eq!(
        loader
            .invoke_virtual(platform_map_direct, "get", GET_OBJ, &[key], &mut rt)
            .unwrap(),
        Some(val_b)
    );
    assert_eq!(
        loader
            .invoke_virtual(app_map_direct, "get", GET_OBJ, &[key], &mut rt)
            .unwrap(),
        Some(val_a)
    );

    // Caller 3 (independent JDK bytecode): two distinct ClassLoaderValue instances
    // exercising AbstractClassLoaderValue.map -> System$2 -> ClassLoader.
    const CLV: &str = "jdk/internal/loader/ClassLoaderValue";
    const CLV_PUT: &str = "(Ljava/lang/ClassLoader;Ljava/lang/Object;)Ljava/lang/Object;";
    const CLV_GET: &str = "(Ljava/lang/ClassLoader;)Ljava/lang/Object;";
    let clv1 = loader.new_instance(CLV, &mut rt).unwrap();
    loader.invoke_constructor(clv1, CLV, "()V", &[], &mut rt).unwrap();
    let clv2 = loader.new_instance(CLV, &mut rt).unwrap();
    loader.invoke_constructor(clv2, CLV, "()V", &[], &mut rt).unwrap();

    assert_eq!(
        loader
            .invoke_virtual(clv1, "putIfAbsent", CLV_PUT, &[JValue::Ref(app), val_a], &mut rt)
            .unwrap(),
        Some(JValue::Null)
    );
    assert_eq!(
        loader
            .invoke_virtual(clv1, "get", CLV_GET, &[JValue::Ref(app)], &mut rt)
            .unwrap(),
        Some(val_a)
    );
    assert_eq!(
        loader
            .invoke_virtual(clv1, "get", CLV_GET, &[JValue::Ref(platform)], &mut rt)
            .unwrap(),
        Some(JValue::Null)
    );
    assert_eq!(
        loader
            .invoke_virtual(clv2, "get", CLV_GET, &[JValue::Ref(app)], &mut rt)
            .unwrap(),
        Some(JValue::Null)
    );
    assert_eq!(
        loader
            .invoke_virtual(clv2, "putIfAbsent", CLV_PUT, &[JValue::Ref(app), val_b], &mut rt)
            .unwrap(),
        Some(JValue::Null)
    );
    assert_eq!(
        loader
            .invoke_virtual(clv2, "get", CLV_GET, &[JValue::Ref(app)], &mut rt)
            .unwrap(),
        Some(val_b)
    );
    assert_eq!(
        loader
            .invoke_virtual(clv1, "get", CLV_GET, &[JValue::Ref(app)], &mut rt)
            .unwrap(),
        Some(val_a)
    );
    assert_eq!(
        loader
            .invoke_virtual(
                clv1,
                "putIfAbsent",
                CLV_PUT,
                &[JValue::Ref(platform), val_b],
                &mut rt,
            )
            .unwrap(),
        Some(JValue::Null)
    );
    assert_eq!(
        loader
            .invoke_virtual(clv1, "get", CLV_GET, &[JValue::Ref(platform)], &mut rt)
            .unwrap(),
        Some(val_b)
    );
    // Mutating the underlying app value map is immediately observed through ClassLoaderValue,
    // while leaving clv2 and platform's map intact.
    assert_eq!(
        loader
            .invoke_virtual(app_map_direct, "remove", GET_OBJ, &[JValue::Ref(clv1)], &mut rt)
            .unwrap(),
        Some(val_a)
    );
    assert_eq!(
        loader
            .invoke_virtual(clv1, "get", CLV_GET, &[JValue::Ref(app)], &mut rt)
            .unwrap(),
        Some(JValue::Null)
    );
    assert_eq!(
        loader
            .invoke_virtual(clv2, "get", CLV_GET, &[JValue::Ref(app)], &mut rt)
            .unwrap(),
        Some(val_b)
    );
    assert_eq!(
        loader
            .invoke_virtual(clv1, "get", CLV_GET, &[JValue::Ref(platform)], &mut rt)
            .unwrap(),
        Some(val_b)
    );

    // Negative controls for wrong receivers.
    let null_err = loader
        .invoke_virtual(jla, METHOD, jla_desc, &[JValue::Null], &mut rt)
        .unwrap_err();
    assert!(
        matches!(&null_err, ClassLoadError::JavaException { class, .. } if class == "java/lang/NullPointerException")
            || null_err.to_string().contains("without receiver")
            || null_err.to_string().contains("null receiver"),
        "unexpected null receiver error: {null_err}"
    );
    let bogus_str = rt.heap.alloc_string("not-a-loader");
    assert!(
        loader
            .invoke_virtual(bogus_str, METHOD, DESC, &[], &mut rt)
            .is_err()
    );
    let untracked_loader = rt.heap.alloc_instance(SHIM_CLASS_CLASS_LOADER, 0);
    let untracked_err = loader
        .invoke_virtual(jla, METHOD, jla_desc, &[JValue::Ref(untracked_loader)], &mut rt)
        .unwrap_err();
    assert!(
        untracked_err
            .to_string()
            .contains("unsupported custom ClassLoader"),
        "unexpected untracked loader error: {untracked_err}"
    );

    assert!(
        loader.platform_init_errors().is_empty(),
        "{:?}",
        loader.platform_init_errors()
    );
}
