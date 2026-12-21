//! Sound identities and attenuation from the stock 1.21.1 registry.
//! Loading the registry and reading a direct or holder field must converge.
//! This does not provide an audio device or play a sound.
use super::*;
use crate::mod_shims::registries::builtin_registry;
use crate::mod_shims::resource_location::{alloc_location, parse_location};
use crate::classloader::SHIM_CLASS_SOUND_EVENT;

const EVENT: &str = "net/minecraft/sounds/SoundEvent";
const FIELDS: &str = "net/minecraft/sounds/SoundEvents";
pub(super) const REGISTRY: &str = "minecraft:sound_event";

fn rows() -> impl Iterator<Item = (&'static str, &'static str, &'static str)> {
    include_str!("../sound_fields_1_21_1.tsv")
        .lines()
        .map(|row| {
            let (name, rest) = row.split_once('\t').expect("sound field");
            let (descriptor, rest) = rest.split_once('\t').expect("sound type");
            let (id, mode) = rest.split_once('\t').expect("sound id");
            assert_eq!(mode, "variable", "unknown stock sound range for {id}");
            (name, descriptor, id)
        })
}

fn event(rt: &mut McRuntime, location: JValue, fixed: JValue) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_SOUND_EVENT, 2);
    rt.heap.set_field(handle, 0, location).unwrap();
    rt.heap.set_field(handle, 1, fixed).unwrap();
    JValue::Ref(handle)
}

pub(super) fn install(rt: &mut McRuntime, st: &mut ShimState, registry: ObjHandle) {
    for (_, _, id) in rows() {
        let (ns, path) = parse_location(id);
        let location = alloc_location(rt, st, ns, path);
        let value = event(rt, location, JValue::Null);
        let data = st.registries.registries.get_mut(&registry.0).unwrap();
        data.order.push(id.to_owned());
        data.entries.insert(id.to_owned(), value);
        data.by_value
            .insert(value.as_ref().unwrap().0, id.to_owned());
    }
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    loader.require_exact_fields(FIELDS);
    for (name, descriptor, id) in rows() {
        // Some entries are published in collections without a named field.
        if name == "-" {
            continue;
        }
        let captured = state.clone();
        loader.register_static_field_factory(
            FIELDS,
            name,
            descriptor,
            Arc::new(move |rt| {
                let mut st = lock(&captured);
                let registry = builtin_registry(rt, &mut st, REGISTRY).as_ref().unwrap();
                if matches!(
                    descriptor,
                    "Lnet/minecraft/core/Holder$Reference;" | "Lnet/minecraft/core/Holder;"
                ) {
                    let (ns, path) = id.split_once(':').unwrap();
                    let holder = registry_holders::lookup(rt, &mut st, registry, ns, path)
                        .expect("sound registry installed")
                        .expect("stock sound registered");
                    JValue::Ref(holder)
                } else {
                    st.registries.registries[&registry.0].entries[id]
                }
            }),
        );
    }
    for (name, desc, fixed) in [
        (
            "createVariableRangeEvent",
            "(Lnet/minecraft/resources/ResourceLocation;)Lnet/minecraft/sounds/SoundEvent;",
            false,
        ),
        (
            "createFixedRangeEvent",
            "(Lnet/minecraft/resources/ResourceLocation;F)Lnet/minecraft/sounds/SoundEvent;",
            true,
        ),
    ] {
        reg(
            loader,
            state,
            count,
            EVENT,
            name,
            desc,
            move |_, rt, args| {
                let location = args.first().copied().ok_or("missing sound location")?;
                let range = if fixed {
                    JValue::F64(f32_arg(args, 1)? as f64)
                } else {
                    JValue::Null
                };
                Ok(Some(event(rt, location, range)))
            },
        );
    }
    reg(
        loader,
        state,
        count,
        EVENT,
        "getLocation",
        "()Lnet/minecraft/resources/ResourceLocation;",
        |_, rt, args| {
            rt.heap
                .get_field(recv_handle(args)?, 0)
                .map(Some)
                .map_err(|e| format!("sound location: {e:?}"))
        },
    );
    reg(
        loader,
        state,
        count,
        EVENT,
        "getRange",
        "(F)F",
        |_, rt, args| {
            let value = rt
                .heap
                .get_field(recv_handle(args)?, 1)
                .map_err(|e| format!("sound range: {e:?}"))?;
            let volume = f32_arg(args, 1)?;
            match value {
                JValue::Null => Ok(Some(JValue::F64(if volume > 1.0 {
                    (16.0 * volume) as f64
                } else {
                    16.0
                }))),
                JValue::F64(_) => Ok(Some(value)),
                _ => Err("invalid sound range".into()),
            }
        },
    );
}

#[test]
fn every_sound_field_resolves_to_its_registered_value() {
    use std::collections::HashSet;
    let mut loader = ModClassLoader::new();
    let (_, state) = register_default_mod_shims_with_state(&mut loader);
    let mut rt = McRuntime::new();
    let registry = builtin_registry(&mut rt, &mut lock(&state), REGISTRY)
        .as_ref()
        .unwrap();
    let mut expected: HashSet<_> = include_str!("../builtin_entries_1_21_1.tsv")
        .lines()
        .filter_map(|row| row.strip_prefix("minecraft:sound_event\t"))
        .collect();
    assert_eq!(expected.len(), 1611);
    let mut named = 0;
    for (name, descriptor, id) in rows() {
        assert!(expected.remove(id), "duplicate or unexpected sound {id}");
        let registered = lock(&state).registries.registries[&registry.0].entries[id];
        if name == "-" {
            continue;
        }
        named += 1;
        let field = loader
            .resolve_static_field_shim(FIELDS, name, descriptor, &mut rt)
            .unwrap();
        assert_eq!(
            loader.resolve_static_field_shim(FIELDS, name, descriptor, &mut rt),
            Some(field)
        );
        let value = if descriptor == "Lnet/minecraft/sounds/SoundEvent;" {
            field
        } else {
            loader
                .invoke_virtual(
                    field.as_ref().unwrap(),
                    "value",
                    "()Ljava/lang/Object;",
                    &[],
                    &mut rt,
                )
                .unwrap()
                .unwrap()
        };
        assert_eq!(value, registered, "{name}");
        assert_eq!(
            loader.resolve_static_field_shim(FIELDS, name, "Ljava/lang/Object;", &mut rt),
            None
        );
    }
    assert_eq!(named, 1603);
    assert!(expected.is_empty());
    assert_eq!(
        loader.resolve_static_field_shim(
            FIELDS,
            "MISSING",
            "Lnet/minecraft/sounds/SoundEvent;",
            &mut rt
        ),
        None
    );
}
