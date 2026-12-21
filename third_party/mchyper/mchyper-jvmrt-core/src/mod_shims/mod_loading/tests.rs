use super::*;
use crate::mod_shims::test_support::*;
use crate::classloader::ModClassLoader;
use crate::mc_thunks::McRuntime;

#[test]
fn register_config_records_server_configs_only_and_dedupes() {
    let mut loader = ModClassLoader::new();
    let (_, state) = register_default_mod_shims_with_state(&mut loader);
    let mut rt = McRuntime::new();
    let server = loader
        .resolve_static_field_shim(
            "net/neoforged/fml/config/ModConfig$Type",
            "SERVER",
            "Lnet/neoforged/fml/config/ModConfig$Type;",
            &mut rt,
        )
        .expect("ModConfig$Type.SERVER");
    let common = loader
        .resolve_static_field_shim(
            "net/neoforged/fml/config/ModConfig$Type",
            "COMMON",
            "Lnet/neoforged/fml/config/ModConfig$Type;",
            &mut rt,
        )
        .expect("ModConfig$Type.COMMON");
    let container = rt.heap.alloc_instance(ClassId::OBJECT, 0);
    let mod_id = JValue::Ref(rt.heap.alloc_string("alpha".to_owned()));
    lock(&state)
        .object_props
        .entry(container.0)
        .or_default()
        .insert("mod_id".to_owned(), mod_id);
    let spec = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
    let two_arg = "(Lnet/neoforged/fml/config/ModConfig$Type;Lnet/neoforged/fml/config/IConfigSpec;)V";
    let three_arg = "(Lnet/neoforged/fml/config/ModConfig$Type;Lnet/neoforged/fml/config/IConfigSpec;Ljava/lang/String;)V";
    let _ = call_shim(
        &mut loader,
        &mut rt,
        "net/neoforged/fml/ModContainer",
        "registerConfig",
        two_arg,
        &[JValue::Ref(container), server, spec],
    );
    let _ = call_shim(
        &mut loader,
        &mut rt,
        "net/neoforged/fml/ModContainer",
        "registerConfig",
        two_arg,
        &[JValue::Ref(container), server, spec],
    );
    assert_eq!(rt.registered_server_configs, vec!["alpha-server.toml".to_owned()]);
    let custom = jstr(&mut rt, "alpha-extra.toml");
    let _ = call_shim(
        &mut loader,
        &mut rt,
        "net/neoforged/fml/ModContainer",
        "registerConfig",
        three_arg,
        &[JValue::Ref(container), server, spec, custom],
    );
    let ignored = jstr(&mut rt, "alpha-common.toml");
    let _ = call_shim(
        &mut loader,
        &mut rt,
        "net/neoforged/fml/ModContainer",
        "registerConfig",
        three_arg,
        &[JValue::Ref(container), common, spec, ignored],
    );
    assert_eq!(
        rt.registered_server_configs,
        vec![
            "alpha-server.toml".to_owned(),
            "alpha-extra.toml".to_owned()
        ]
    );
}
