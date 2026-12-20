//! Class mirrors report flags from the provider's declaration.
use super::*;

const INTERFACE: u16 = 0x0200;
const PUBLIC: u16 = 0x0001;
const ABSTRACT_FINAL: u16 = 0x0410;
const VISIBILITY: u16 = 0x0007;
const MODIFIERS: u16 = 0x761f;

fn modifiers(loader: &mut ModClassLoader, name: &str) -> u16 {
    let element = name.trim_start_matches('[');
    if element.len() != name.len() {
        let visibility = element
            .strip_prefix('L')
            .and_then(|s| s.strip_suffix(';'))
            .map_or(PUBLIC, |owner| modifiers(loader, owner) & VISIBILITY);
        return visibility | ABSTRACT_FINAL;
    }
    if class_initialization::primitive(loader, name) {
        return PUBLIC | ABSTRACT_FINAL;
    }
    // A subset of shim-allocated classes has no classfile in a bare runtime.
    loader.declared_class(name).map_or(PUBLIC, |class| {
        class.inner_access_flags.unwrap_or(class.access_flags) & MODIFIERS
    })
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    for (method, descriptor) in [("getModifiers", "()I"), ("isInterface", "()Z")] {
        reg_ctx(
            loader,
            state,
            count,
            "java/lang/Class",
            method,
            descriptor,
            move |loader, _, _, args| {
                let name = loader
                    .class_name_of_object(recv_handle(args)?)
                    .ok_or_else(|| "expected Class mirror".to_owned())?
                    .to_owned();
                let flags = modifiers(loader, &name);
                Ok(Some(JValue::I32(if method == "isInterface" {
                    i32::from(flags & INTERFACE != 0)
                } else {
                    i32::from(flags)
                })))
            },
        );
    }
}
