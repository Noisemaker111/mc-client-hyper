use super::*;
use crate::mod_shims::test_support::*;
use crate::mod_shims::block_states::property_value_name;
use crate::classloader::ModClassLoader;
use crate::mc_thunks::McRuntime;

#[test]
fn boolean_fields_and_boxing_share_identity_and_property_labels() {
    let mut loader = ModClassLoader::new();
    let (_, state) = register_default_mod_shims_with_state(&mut loader);
    let mut rt = McRuntime::new();
    const BOOL: &str = "java/lang/Boolean";
    const DESC: &str = "Ljava/lang/Boolean;";
    // Read TRUE first. Resolve FALSE after boxing to exercise both orders.
    let yes = loader.resolve_static_field_shim(BOOL, "TRUE", DESC, &mut rt).unwrap();
    for (n, field, text) in [(0, "FALSE", "false"), (1, "TRUE", "true")] {
        let boxed = call_shim(&mut loader, &mut rt, BOOL, "valueOf",
            "(Z)Ljava/lang/Boolean;", &[JValue::I32(n)]).unwrap();
        assert_eq!(Some(boxed), loader.resolve_static_field_shim(BOOL, field, DESC, &mut rt));
        assert_eq!(boxed == yes, n == 1);
        assert_eq!(property_value_name(&rt, &lock(&state), boxed), text);
    }
}
