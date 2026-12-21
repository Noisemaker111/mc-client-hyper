//! Registry holder identity: `Registry.getHolder`, `getHolderOrThrow`,
//! `createIntrusiveHolder`, `registerForHolder` and the `Holder$Reference`
//! accessors.
//!
//! Reference: javap -c -p on MappedRegistry, Holder and Holder$Reference in
//! neoforge-21.1.268-client.jar (SHA-256 374997701b28d3c9374d5dd5fa8bdd96e4143a6786ccba660246b4451a0be23d)
//! and BaseMappedRegistry and DeferredHolder in neoforge-21.1.268-universal.jar
//! (SHA-256 e6fcccbf378ebe0c8a400292f92f5308429ec18b620a024e5eb3a8801f5e43d5).
//! The tests pin the results of an executable Java control run against those
//! jars on the same inputs.
//!
//! A registry hands out one `Holder$Reference` per registered id. Intrusive
//! registries create the reference before registration, keyed by value
//! identity, and registration binds that same object. NeoForge resolves keys
//! through aliases first; aliases are not modelled.

use super::*;
use crate::mod_shims::optional::alloc_optional;
#[cfg(test)]
use crate::mod_shims::registries::{builtin_id, builtin_registry};
#[cfg(test)]
use crate::mod_shims::resource_location::alloc_location;
use crate::mod_shims::resource_location::{alloc_resource_key, parse_location};
use crate::classloader::{SHIM_CLASS_HOLDER, SHIM_CLASS_ILLEGAL_STATE};

const REGISTRY_OWNERS: [&str; 3] = [
    "net/minecraft/core/Registry",
    "net/minecraft/core/DefaultedRegistry",
    "net/minecraft/core/MappedRegistry",
];
// Shim objects report the first SHIM_CLASS_HOLDER name as their class, and
// platform bytecode can name either type. Only abstract Holder methods and
// names Holder lacks are bound on the interface, so no other implementation
// can reach these closures through a default method.
const HOLDER_OWNERS: [&str; 2] = [
    "net/minecraft/core/Holder$Reference",
    "net/minecraft/core/Holder",
];
const BY_KEY: &str = "(Lnet/minecraft/resources/ResourceKey;)Ljava/util/Optional;";
const BY_LOCATION: &str = "(Lnet/minecraft/resources/ResourceLocation;)Ljava/util/Optional;";
const OR_THROW: &str =
    "(Lnet/minecraft/resources/ResourceKey;)Lnet/minecraft/core/Holder$Reference;";
const INTRUSIVE_DESC: &str = "(Ljava/lang/Object;)Lnet/minecraft/core/Holder$Reference;";
const REGISTER_KEY: &str = "(Lnet/minecraft/core/Registry;Lnet/minecraft/resources/ResourceKey;Ljava/lang/Object;)Ljava/lang/Object;";
const REGISTER_LOCATION: &str = "(Lnet/minecraft/core/Registry;Lnet/minecraft/resources/ResourceLocation;Ljava/lang/Object;)Ljava/lang/Object;";
const FOR_HOLDER_KEY: &str = "(Lnet/minecraft/core/Registry;Lnet/minecraft/resources/ResourceKey;Ljava/lang/Object;)Lnet/minecraft/core/Holder$Reference;";
const FOR_HOLDER_LOCATION: &str = "(Lnet/minecraft/core/Registry;Lnet/minecraft/resources/ResourceLocation;Ljava/lang/Object;)Lnet/minecraft/core/Holder$Reference;";
const ROOT: &str = "minecraft:root";

/// Registries that BuiltInRegistries 1.21.1 creates through
/// `register{Defaulted,Simple}WithIntrusiveHolders`.
const INTRUSIVE_BUILTINS: [&str; 5] = [
    "minecraft:block",
    "minecraft:block_entity_type",
    "minecraft:entity_type",
    "minecraft:fluid",
    "minecraft:item",
];

// SHIM_CLASS_HOLDER slots.
const OWNER: usize = 0;
const KEY: usize = 1;
const VALUE: usize = 2;
const INTRUSIVE: usize = 3;
const SLOTS: usize = 4;

/// Holder state of one registry (`byKey`/`byLocation` references,
/// `unregisteredIntrusiveHolders`, `frozen`) plus what is known about the
/// vanilla contents that the runtime does not materialize.
#[derive(Default)]
pub(super) struct Holders {
    by_id: HashMap<String, ObjHandle>,
    // None: the registry cannot create intrusive holders.
    pending: Option<HashMap<i32, ObjHandle>>,
    frozen: bool,
    // Vanilla ids of a builtin registry. Entries are complete for every
    // other registry.
    vanilla: Option<&'static HashSet<&'static str>>,
}

impl Holders {
    /// `new MappedRegistry(key, lifecycle, true)`.
    pub(super) fn intrusive() -> Self {
        Self {
            pending: Some(HashMap::new()),
            ..Self::default()
        }
    }

    /// Index the vanilla report once across all isolated class loaders.
    /// Only enable intrusive holders when the constructors create them.
    pub(super) fn builtin(id: &str, constructors_bind: bool) -> Self {
        static INDEX: std::sync::LazyLock<HashMap<&str, HashSet<&str>>> =
            std::sync::LazyLock::new(|| {
                let mut index = HashMap::new();
                for row in include_str!("../builtin_entries_1_21_1.tsv").lines() {
                    let (registry, entry) = row.split_once('\t').expect("invalid registry report");
                    index
                        .entry(registry)
                        .or_insert_with(HashSet::new)
                        .insert(entry);
                }
                index
            });
        Self {
            pending: (constructors_bind && INTRUSIVE_BUILTINS.contains(&id)).then(HashMap::new),
            vanilla: INDEX.get(id),
            ..Self::default()
        }
    }
}

/// A Java exception owed by a registry write, raised by [`refusal_error`]
/// once the shim state lock is released.
#[derive(Debug)]
pub(super) enum Refusal {
    Unbound,
    NotIntrusive,
    Frozen,
    FrozenKey(String),
    DuplicateKey(String),
    DuplicateValue(JValue),
    MissingIntrusive(String, JValue),
}

fn identity(value: JValue) -> i32 {
    value.as_ref().map_or(0, |handle| handle.0)
}

fn key_text(registry: &str, namespace: &str, path: &str) -> String {
    format!("ResourceKey[{registry} / {namespace}:{path}]")
}

fn new_holder(
    rt: &mut McRuntime,
    registry: ObjHandle,
    key: JValue,
    value: JValue,
    intrusive: bool,
) -> Result<ObjHandle, String> {
    let holder = rt.heap.alloc_instance(SHIM_CLASS_HOLDER, SLOTS);
    for (slot, field) in [
        (OWNER, JValue::Ref(registry)),
        (KEY, key),
        (VALUE, value),
        (INTRUSIVE, JValue::I32(i32::from(intrusive))),
    ] {
        rt.heap
            .set_field(holder, slot, field)
            .map_err(|e| format!("Holder$Reference slot {slot}: {e:?}"))?;
    }
    Ok(holder)
}

/// Binds the reference for a registration before the caller writes the
/// entry. Mirrors MappedRegistry.register(int, key, value, info): frozen,
/// duplicate location, duplicate value, then the intrusive holder or a new
/// stand-alone reference. Nothing is changed when a refusal is returned.
pub(super) fn bind_registration(
    rt: &mut McRuntime,
    st: &mut ShimState,
    registry: ObjHandle,
    namespace: &str,
    path: &str,
    value: JValue,
) -> Result<ObjHandle, Refusal> {
    let id = format!("{namespace}:{path}");
    let data = st.registries.registries.get(&registry.0).ok_or(Refusal::Unbound)?;
    let text = key_text(&data.id, namespace, path);
    if data.holders.frozen {
        return Err(Refusal::FrozenKey(text));
    }
    let occupied = data.holders.by_id.contains_key(&id) || data.entries.contains_key(&id);
    if occupied {
        return Err(Refusal::DuplicateKey(text));
    }
    if value
        .as_ref()
        .is_some_and(|handle| data.by_value.contains_key(&handle.0))
    {
        return Err(Refusal::DuplicateValue(value));
    }
    let adopted = match &data.holders.pending {
        None => None,
        Some(pending) => match pending.get(&identity(value)) {
            Some(holder) => Some(*holder),
            None => return Err(Refusal::MissingIntrusive(text, value)),
        },
    };
    let registry_id = data.id.clone();
    let key = alloc_resource_key(rt, st, registry_id, namespace.to_owned(), path.to_owned());
    let holder = match adopted {
        Some(holder) => {
            rt.heap
                .set_field(holder, KEY, key)
                .map_err(|_| Refusal::Unbound)?;
            holder
        }
        None => new_holder(rt, registry, key, value, false).map_err(|_| Refusal::Unbound)?,
    };
    let holders = &mut st
        .registries.registries
        .get_mut(&registry.0)
        .ok_or(Refusal::Unbound)?
        .holders;
    if let Some(pending) = holders.pending.as_mut() {
        pending.remove(&identity(value));
    }
    holders.by_id.insert(id, holder);
    Ok(holder)
}

/// MappedRegistry.createIntrusiveHolder. Also the hook for constructors
/// that call it on a builtin registry (Block, Item, Fluid, EntityType,
/// BlockEntityType).
pub(super) fn create_intrusive(
    rt: &mut McRuntime,
    st: &mut ShimState,
    registry: ObjHandle,
    value: JValue,
) -> Result<ObjHandle, Refusal> {
    let holders = &mut st
        .registries.registries
        .get_mut(&registry.0)
        .ok_or(Refusal::Unbound)?
        .holders;
    if holders.pending.is_none() {
        return Err(Refusal::NotIntrusive);
    }
    if holders.frozen {
        return Err(Refusal::Frozen);
    }
    let pending = holders.pending.as_mut().ok_or(Refusal::NotIntrusive)?;
    if let Some(holder) = pending.get(&identity(value)) {
        return Ok(*holder);
    }
    let holder =
        new_holder(rt, registry, JValue::Null, value, true).map_err(|_| Refusal::Unbound)?;
    pending.insert(identity(value), holder);
    Ok(holder)
}

/// `String.valueOf(Object)`: `"null"` or the receiver's own `toString()`.
fn string_of(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    value: JValue,
) -> Result<String, ClassLoadError> {
    let Some(handle) = value.as_ref().filter(|handle| !handle.is_null()) else {
        return Ok("null".to_owned());
    };
    if let Some(text) = heap_string(rt, value) {
        return Ok(text);
    }
    let text = loader
        .invoke_virtual(handle, "toString", "()Ljava/lang/String;", &[], rt)?
        .unwrap_or(JValue::Null);
    heap_string(rt, text).ok_or_else(|| "toString returned no string".to_owned().into())
}

fn illegal_state(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    message: String,
) -> ClassLoadError {
    let exception = rt.heap.alloc_instance(SHIM_CLASS_ILLEGAL_STATE, 1);
    let message = JValue::Ref(rt.heap.alloc_string(message));
    match loader.invoke_constructor(
        exception,
        "java/lang/IllegalStateException",
        "(Ljava/lang/String;)V",
        &[message],
        rt,
    ) {
        Ok(_) => loader.thrown(exception, rt),
        Err(error) => error,
    }
}

/// Raises the Java exception for `refusal`. Call without the state lock:
/// formatting a value runs `String.valueOf`.
pub(super) fn refusal_error(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    refusal: Refusal,
) -> ClassLoadError {
    let message = match refusal {
        Refusal::Unbound => return "registry write on unbound registry".to_owned().into(),
        Refusal::NotIntrusive => "This registry can't create intrusive holders".to_owned(),
        Refusal::Frozen => "Registry is already frozen".to_owned(),
        Refusal::FrozenKey(key) => format!("Registry is already frozen (trying to add key {key})"),
        Refusal::DuplicateKey(key) => format!("Adding duplicate key '{key}' to registry"),
        Refusal::DuplicateValue(value) => match string_of(loader, rt, value) {
            Ok(text) => format!("Adding duplicate value '{text}' to registry"),
            Err(error) => return error,
        },
        Refusal::MissingIntrusive(key, value) => {
            let text = match string_of(loader, rt, value) {
                Ok(text) => text,
                Err(error) => return error,
            };
            let ClassLoadError::JavaException { object, .. } =
                loader.implicit_exception("java/lang/AssertionError", rt)
            else {
                return "cannot allocate AssertionError".to_owned().into();
            };
            let detail = JValue::Ref(
                rt.heap
                    .alloc_string(format!("Missing intrusive holder for {key}:{text}")),
            );
            return match loader.invoke_constructor(
                object,
                "java/lang/AssertionError",
                "(Ljava/lang/Object;)V",
                &[detail],
                rt,
            ) {
                Ok(_) => loader.thrown(object, rt),
                Err(error) => error,
            };
        }
    };
    illegal_state(loader, rt, message)
}

/// The registered reference for `namespace:path`, or None when Java's
/// lookup is empty. Errors where the runtime cannot decide.
pub(super) fn lookup(
    rt: &mut McRuntime,
    st: &mut ShimState,
    registry: ObjHandle,
    namespace: &str,
    path: &str,
) -> Result<Option<ObjHandle>, String> {
    let id = format!("{namespace}:{path}");
    let builtin = st
        .registries.builtins
        .iter()
        .any(|(name, value)| *name != ROOT && value.as_ref() == Some(registry));
    let data = st
        .registries.registries
        .get(&registry.0)
        .ok_or_else(|| "getHolder on unbound registry".to_owned())?;
    if let Some(holder) = data.holders.by_id.get(&id) {
        return Ok(Some(*holder));
    }
    let entry = data.entries.get(&id).copied();
    let Some(value) = entry else {
        return match &data.holders.vanilla {
            Some(ids) if ids.contains(id.as_str()) => Err(format!(
                "{id} is a vanilla {} entry without a runtime value",
                data.id
            )),
            Some(_) => Ok(None),
            None if builtin => Err(format!(
                "vanilla contents of {} are not installed, so {id} is undecided",
                data.id
            )),
            None => Ok(None),
        };
    };
    // Written by a route that bypassed bind_registration (the root registry's
    // builtin children). An intrusive registry has no such route in Java.
    if data.holders.pending.is_some() {
        return Err(format!(
            "{id} entered intrusive registry {} without its intrusive holder",
            data.id
        ));
    }
    let registry_id = data.id.clone();
    let key = alloc_resource_key(rt, st, registry_id, namespace.to_owned(), path.to_owned());
    let holder = new_holder(rt, registry, key, value, false)?;
    st.registries.registries
        .get_mut(&registry.0)
        .ok_or_else(|| "getHolder on unbound registry".to_owned())?
        .holders
        .by_id
        .insert(id, holder);
    Ok(Some(holder))
}

fn by_key(
    rt: &mut McRuntime,
    st: &mut ShimState,
    registry: ObjHandle,
    key: ObjHandle,
) -> Result<Option<ObjHandle>, String> {
    let key = st
        .resource_location.resource_keys
        .get(&key.0)
        .cloned()
        .ok_or_else(|| "getHolder key is not a ResourceKey".to_owned())?;
    let data = st
        .registries.registries
        .get(&registry.0)
        .ok_or_else(|| "getHolder on unbound registry".to_owned())?;
    // ResourceKey is interned and compared by identity: the same location
    // under another registry is a different key.
    if key.registry != data.id {
        return Ok(None);
    }
    lookup(rt, st, registry, &key.namespace, &key.path)
}

fn optional(
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    holder: Option<ObjHandle>,
) -> JValue {
    let mut st = lock(state);
    alloc_optional(rt, &mut st, holder.map(JValue::Ref))
}

pub(super) fn holder_slots(
    rt: &McRuntime,
    args: &[JValue],
) -> Result<(ObjHandle, JValue, JValue, JValue), String> {
    let holder = recv_handle(args)?;
    if rt.heap.class_id_of(holder) != Some(SHIM_CLASS_HOLDER) {
        return Err("Holder$Reference method on a different object".to_owned());
    }
    let slot = |index| {
        rt.heap
            .get_field(holder, index)
            .map_err(|e| format!("Holder$Reference slot {index}: {e:?}"))
    };
    Ok((holder, slot(OWNER)?, slot(KEY)?, slot(VALUE)?))
}

// Holder$Reference.key() and value() on an unbound reference. Java prints the
// registry lookup, whose class is MappedRegistry$1 for every registry, with
// its identity hash; the runtime's identity hash is the handle.
fn unbound(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    shown: JValue,
    owner: JValue,
) -> ClassLoadError {
    let text = match string_of(loader, rt, shown) {
        Ok(text) => text,
        Err(error) => return error,
    };
    let owner = identity(owner);
    illegal_state(
        loader,
        rt,
        format!(
            "Trying to access unbound value '{text}' from registry net.minecraft.core.MappedRegistry$1@{owner:x}"
        ),
    )
}

fn bound_key(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    args: &[JValue],
) -> Result<JValue, ClassLoadError> {
    let (_, owner, key, value) = holder_slots(rt, args)?;
    if is_null_value(key) {
        return Err(unbound(loader, rt, value, owner));
    }
    Ok(key)
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    for owner in REGISTRY_OWNERS {
        reg(
            loader,
            state,
            count,
            owner,
            "getResourceKey",
            "(Ljava/lang/Object;)Ljava/util/Optional;",
            |state, rt, args| {
                let registry = recv_handle(args)?;
                let value = args.get(1).ok_or("missing registry value")?;
                let mut st = lock(state);
                let data = st.registries.registries.get(&registry.0).ok_or("unbound registry")?;
                // Unlike getKey on a DefaultedRegistry, this never substitutes
                // the default key for a value absent from the identity map.
                let entry = value.as_ref().and_then(|h| data.by_value.get(&h.0))
                    .map(|id| (data.id.clone(), parse_location(id)));
                let key = entry.map(|(owner, (ns, path))| alloc_resource_key(rt, &mut st, owner, ns, path));
                Ok(Some(alloc_optional(rt, &mut st, key)))
            },
        );
        reg_ctx(
            loader,
            state,
            count,
            owner,
            "getHolder",
            BY_KEY,
            |loader, state, rt, args| {
                let registry = recv_handle(args)?;
                let key = args.get(1).copied().unwrap_or(JValue::Null);
                // BaseMappedRegistry.resolve dereferences the key first.
                let Some(key) = key.as_ref().filter(|handle| !handle.is_null()) else {
                    return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
                };
                let found = by_key(rt, &mut lock(state), registry, key)?;
                Ok(Some(optional(state, rt, found)))
            },
        );
        reg(
            loader,
            state,
            count,
            owner,
            "getHolder",
            BY_LOCATION,
            |state, rt, args| {
                let registry = recv_handle(args)?;
                let location = args.get(1).copied().unwrap_or(JValue::Null);
                let found = match location.as_ref().filter(|handle| !handle.is_null()) {
                    // byLocation.get(null) after resolve(null) returns null.
                    None => {
                        lock(state)
                            .registries.registries
                            .get(&registry.0)
                            .ok_or_else(|| "getHolder on unbound registry".to_owned())?;
                        None
                    }
                    Some(location) => {
                        let mut st = lock(state);
                        let (namespace, path) =
                            st.resource_location.locations.get(&location.0).cloned().ok_or_else(|| {
                                "getHolder location is not a ResourceLocation".to_owned()
                            })?;
                        lookup(rt, &mut st, registry, &namespace, &path)?
                    }
                };
                Ok(Some(optional(state, rt, found)))
            },
        );
        reg_ctx(
            loader,
            state,
            count,
            owner,
            "getHolderOrThrow",
            OR_THROW,
            |loader, state, rt, args| {
                let registry = recv_handle(args)?;
                let key = args.get(1).copied().unwrap_or(JValue::Null);
                let Some(key) = key.as_ref().filter(|handle| !handle.is_null()) else {
                    return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
                };
                let (found, message) = {
                    let mut st = lock(state);
                    let found = by_key(rt, &mut st, registry, key)?;
                    let data = &st.resource_location.resource_keys[&key.0];
                    let wanted = key_text(&data.registry, &data.namespace, &data.path);
                    let (namespace, path) = parse_location(&st.registries.registries[&registry.0].id);
                    (
                        found,
                        format!(
                            "Missing key in {}: {wanted}",
                            key_text(ROOT, &namespace, &path)
                        ),
                    )
                };
                match found {
                    Some(holder) => Ok(Some(JValue::Ref(holder))),
                    None => Err(illegal_state(loader, rt, message)),
                }
            },
        );
        reg_ctx(
            loader,
            state,
            count,
            owner,
            "createIntrusiveHolder",
            INTRUSIVE_DESC,
            |loader, state, rt, args| {
                let registry = recv_handle(args)?;
                let value = args
                    .get(1)
                    .copied()
                    .ok_or_else(|| "createIntrusiveHolder requires a value".to_owned())?;
                let created = create_intrusive(rt, &mut lock(state), registry, value);
                match created {
                    Ok(holder) => Ok(Some(JValue::Ref(holder))),
                    Err(refusal) => Err(refusal_error(loader, rt, refusal)),
                }
            },
        );
    }
    for (descriptor, register) in [
        (FOR_HOLDER_KEY, REGISTER_KEY),
        (FOR_HOLDER_LOCATION, REGISTER_LOCATION),
    ] {
        reg_ctx(
            loader,
            state,
            count,
            "net/minecraft/core/Registry",
            "registerForHolder",
            descriptor,
            move |loader, state, rt, args| {
                let [registry, key, _] = args else {
                    return Err("registerForHolder requires registry, key and value"
                        .to_owned()
                        .into());
                };
                // Registry.register performs every check and write. The
                // reference is the one it bound.
                loader.invoke_static(
                    "net/minecraft/core/Registry",
                    "register",
                    register,
                    args,
                    rt,
                )?;
                let registry = registry
                    .as_ref()
                    .ok_or_else(|| "registerForHolder registry missing".to_owned())?;
                let mut st = lock(state);
                let (namespace, path) = match key.as_ref().and_then(|h| st.resource_location.resource_keys.get(&h.0))
                {
                    Some(data) => (data.namespace.clone(), data.path.clone()),
                    None => key
                        .as_ref()
                        .and_then(|h| st.resource_location.locations.get(&h.0).cloned())
                        .ok_or_else(|| "registerForHolder key missing".to_owned())?,
                };
                let holder = lookup(rt, &mut st, registry, &namespace, &path)?
                    .ok_or_else(|| "Registry.register left no holder".to_owned())?;
                Ok(Some(JValue::Ref(holder)))
            },
        );
    }
    for owner in HOLDER_OWNERS {
        reg_ctx(
            loader,
            state,
            count,
            owner,
            "value",
            "()Ljava/lang/Object;",
            |loader, _, rt, args| {
                let (_, owner, key, value) = holder_slots(rt, args)?;
                if is_null_value(value) {
                    return Err(unbound(loader, rt, key, owner));
                }
                Ok(Some(value))
            },
        );
        reg(
            loader,
            state,
            count,
            owner,
            "isBound",
            "()Z",
            |_, rt, args| {
                let (_, _, key, value) = holder_slots(rt, args)?;
                Ok(Some(JValue::I32(i32::from(
                    !is_null_value(key) && !is_null_value(value),
                ))))
            },
        );
        reg_ctx(
            loader,
            state,
            count,
            owner,
            "key",
            "()Lnet/minecraft/resources/ResourceKey;",
            |loader, _, rt, args| bound_key(loader, rt, args).map(Some),
        );
        reg(
            loader,
            state,
            count,
            owner,
            "getKey",
            "()Lnet/minecraft/resources/ResourceKey;",
            |_, rt, args| {
                let (_, _, key, _) = holder_slots(rt, args)?;
                Ok(Some(key))
            },
        );
        reg_ctx(
            loader,
            state,
            count,
            owner,
            "unwrapKey",
            "()Ljava/util/Optional;",
            |loader, state, rt, args| {
                let key = bound_key(loader, rt, args)?;
                let mut st = lock(state);
                Ok(Some(alloc_optional(rt, &mut st, Some(key))))
            },
        );
        reg_ctx(
            loader,
            state,
            count,
            owner,
            "is",
            "(Lnet/minecraft/resources/ResourceKey;)Z",
            |loader, _, rt, args| {
                let key = bound_key(loader, rt, args)?;
                let other = args.get(1).copied().unwrap_or(JValue::Null);
                Ok(Some(JValue::I32(i32::from(key == other))))
            },
        );
        reg_ctx(
            loader,
            state,
            count,
            owner,
            "is",
            "(Lnet/minecraft/resources/ResourceLocation;)Z",
            |loader, state, rt, args| {
                let key = bound_key(loader, rt, args)?;
                let other = args.get(1).copied().unwrap_or(JValue::Null);
                let st = lock(state);
                let own = key
                    .as_ref()
                    .and_then(|h| st.resource_location.resource_keys.get(&h.0))
                    .map(|data| (data.namespace.clone(), data.path.clone()))
                    .ok_or_else(|| "Holder key is not a ResourceKey".to_owned())?;
                let matches = other
                    .as_ref()
                    .and_then(|h| st.resource_location.locations.get(&h.0))
                    .is_some_and(|location| *location == own);
                Ok(Some(JValue::I32(i32::from(matches))))
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classloader::{CapturedLambda, SHIM_CLASS_REGISTRY};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const MAPPED: &str = "net/minecraft/core/MappedRegistry";
    const MAPPED_INIT: &str =
        "(Lnet/minecraft/resources/ResourceKey;Lcom/mojang/serialization/Lifecycle;Z)V";
    const KEY_TYPE: &str = "net/minecraft/resources/ResourceKey";
    const OR_ELSE: &str = "(Ljava/lang/Object;)Ljava/lang/Object;";
    const MESSAGE: &str = "()Ljava/lang/String;";
    const GET: &str = "(Lnet/minecraft/resources/ResourceLocation;)Ljava/lang/Object;";

    struct Fixture {
        loader: ModClassLoader,
        state: Arc<Mutex<ShimState>>,
        rt: McRuntime,
    }

    impl Fixture {
        fn new() -> Self {
            let mut loader = ModClassLoader::new();
            let (_, state) = register_default_mod_shims_with_state(&mut loader);
            Self {
                loader,
                state,
                rt: McRuntime::new(),
            }
        }

        fn location(&mut self, namespace: &str, path: &str) -> JValue {
            let mut st = lock(&self.state);
            alloc_location(&mut self.rt, &mut st, namespace.to_owned(), path.to_owned())
        }

        fn registry_key(&mut self, path: &str) -> JValue {
            let location = self.location("probe", path);
            self.call_static(
                KEY_TYPE,
                "createRegistryKey",
                "(Lnet/minecraft/resources/ResourceLocation;)Lnet/minecraft/resources/ResourceKey;",
                &[location],
            )
        }

        fn key(&mut self, registry_key: JValue, path: &str) -> JValue {
            let location = self.location("probe", path);
            self.call_static(KEY_TYPE, "create", "(Lnet/minecraft/resources/ResourceKey;Lnet/minecraft/resources/ResourceLocation;)Lnet/minecraft/resources/ResourceKey;", &[registry_key, location])
        }

        // new MappedRegistry(key, Lifecycle.stable(), intrusive)
        fn registry(&mut self, registry_key: JValue, intrusive: bool) -> ObjHandle {
            let registry = self.rt.heap.alloc_instance(SHIM_CLASS_REGISTRY, 0);
            let lifecycle = JValue::Ref(self.rt.heap.alloc_instance(crate::heap::CLASS_OBJECT, 0));
            self.loader
                .invoke_constructor(
                    registry,
                    MAPPED,
                    MAPPED_INIT,
                    &[registry_key, lifecycle, JValue::I32(i32::from(intrusive))],
                    &mut self.rt,
                )
                .unwrap();
            registry
        }

        fn value(&mut self, text: &str) -> JValue {
            JValue::Ref(self.rt.heap.alloc_string(text))
        }

        fn call_static(&mut self, owner: &str, name: &str, desc: &str, args: &[JValue]) -> JValue {
            self.loader
                .invoke_static(owner, name, desc, args, &mut self.rt)
                .unwrap()
                .unwrap()
        }

        fn try_call(
            &mut self,
            receiver: ObjHandle,
            name: &str,
            desc: &str,
            args: &[JValue],
        ) -> Result<Option<JValue>, ClassLoadError> {
            self.loader
                .invoke_virtual(receiver, name, desc, args, &mut self.rt)
        }

        fn call(&mut self, receiver: ObjHandle, name: &str, desc: &str, args: &[JValue]) -> JValue {
            self.try_call(receiver, name, desc, args).unwrap().unwrap()
        }

        fn register(
            &mut self,
            registry: ObjHandle,
            key: JValue,
            value: JValue,
        ) -> Result<Option<JValue>, ClassLoadError> {
            self.loader.invoke_static(
                "net/minecraft/core/Registry",
                "register",
                REGISTER_KEY,
                &[JValue::Ref(registry), key, value],
                &mut self.rt,
            )
        }

        // DeferredHolder.bind: registry.getHolder(key).orElse(null)
        fn holder(&mut self, registry: ObjHandle, key: JValue) -> JValue {
            let optional = self
                .call(registry, "getHolder", BY_KEY, &[key])
                .as_ref()
                .unwrap();
            self.call(optional, "orElse", OR_ELSE, &[JValue::Null])
        }

        fn holder_at(&mut self, registry: ObjHandle, location: JValue) -> JValue {
            let optional = self
                .call(registry, "getHolder", BY_LOCATION, &[location])
                .as_ref()
                .unwrap();
            self.call(optional, "orElse", OR_ELSE, &[JValue::Null])
        }

        fn create(
            &mut self,
            registry: ObjHandle,
            value: JValue,
        ) -> Result<Option<JValue>, ClassLoadError> {
            self.try_call(registry, "createIntrusiveHolder", INTRUSIVE_DESC, &[value])
        }

        fn thrown(
            &mut self,
            result: Result<Option<JValue>, ClassLoadError>,
            class: &str,
        ) -> String {
            let Err(ClassLoadError::JavaException {
                object,
                class: actual,
                ..
            }) = result
            else {
                panic!("expected {class}, got {result:?}");
            };
            assert_eq!(actual, class);
            let message = self.call(object, "getMessage", MESSAGE, &[]);
            heap_string(&self.rt, message).unwrap()
        }

        fn size(&self, registry: ObjHandle) -> (usize, usize, usize) {
            let st = lock(&self.state);
            let data = &st.registries.registries[&registry.0];
            (data.entries.len(), data.order.len(), data.by_value.len())
        }
    }

    fn handle(value: JValue) -> ObjHandle {
        value.as_ref().unwrap()
    }

    #[test]
    fn registration_yields_one_reference_for_both_lookup_routes() {
        let mut f = Fixture::new();
        let plain_key = f.registry_key("plain");
        let other_key = f.registry_key("intrusive");
        let plain = f.registry(plain_key, false);
        let a = f.key(plain_key, "a");
        assert_eq!(f.key(plain_key, "a"), a);
        let elsewhere = f.key(other_key, "a");
        let location = f.location("probe", "a");
        assert_eq!(f.holder(plain, a), JValue::Null);
        assert_eq!(f.holder_at(plain, location), JValue::Null);

        let va = f.value("va");
        assert_eq!(f.register(plain, a, va).unwrap(), Some(va));
        let h1 = f.holder(plain, a);
        assert_eq!(f.holder(plain, a), h1);
        let fresh_location = f.location("probe", "a");
        assert_eq!(f.holder_at(plain, fresh_location), h1);
        let h = handle(h1);
        assert_eq!(f.call(h, "value", "()Ljava/lang/Object;", &[]), va);
        assert_eq!(
            f.call(h, "key", "()Lnet/minecraft/resources/ResourceKey;", &[]),
            a
        );
        assert_eq!(
            f.call(h, "getKey", "()Lnet/minecraft/resources/ResourceKey;", &[]),
            a
        );
        assert_eq!(f.call(h, "isBound", "()Z", &[]), JValue::I32(1));
        let unwrapped = handle(f.call(h, "unwrapKey", "()Ljava/util/Optional;", &[]));
        assert_eq!(f.call(unwrapped, "orElse", OR_ELSE, &[JValue::Null]), a);
        assert_eq!(
            f.call(h, "is", "(Lnet/minecraft/resources/ResourceKey;)Z", &[a]),
            JValue::I32(1)
        );
        assert_eq!(
            f.call(
                h,
                "is",
                "(Lnet/minecraft/resources/ResourceKey;)Z",
                &[elsewhere]
            ),
            JValue::I32(0)
        );
        assert_eq!(
            f.call(
                h,
                "is",
                "(Lnet/minecraft/resources/ResourceLocation;)Z",
                &[location]
            ),
            JValue::I32(1)
        );
        // The entry route agrees with the holder route.
        assert_eq!(f.call(plain, "get", GET, &[location]), va);

        // Same location under another registry, an unknown id, a null
        // location and a null key.
        assert_eq!(f.holder(plain, elsewhere), JValue::Null);
        let missing = f.key(plain_key, "missing");
        assert_eq!(f.holder(plain, missing), JValue::Null);
        assert_eq!(f.holder_at(plain, JValue::Null), JValue::Null);
        assert!(matches!(
            f.try_call(plain, "getHolder", BY_KEY, &[JValue::Null]),
            Err(ClassLoadError::JavaException { class, .. }) if class == "java/lang/NullPointerException"
        ));
        assert_eq!(f.call(plain, "getHolderOrThrow", OR_THROW, &[a]), h1);
        let result = f.try_call(plain, "getHolderOrThrow", OR_THROW, &[missing]);
        assert_eq!(
            f.thrown(result, "java/lang/IllegalStateException"),
            "Missing key in ResourceKey[minecraft:root / probe:plain]: ResourceKey[probe:plain / probe:missing]"
        );
        let result = f.try_call(plain, "getHolderOrThrow", OR_THROW, &[elsewhere]);
        assert_eq!(
            f.thrown(result, "java/lang/IllegalStateException"),
            "Missing key in ResourceKey[minecraft:root / probe:plain]: ResourceKey[probe:intrusive / probe:a]"
        );
    }

    #[test]
    fn rejected_writes_change_nothing() {
        let mut f = Fixture::new();
        let plain_key = f.registry_key("plain");
        let plain = f.registry(plain_key, false);
        let a = f.key(plain_key, "a");
        let b = f.key(plain_key, "b");
        let va = f.value("va");
        f.register(plain, a, va).unwrap();
        let h1 = f.holder(plain, a);
        let writes = f.rt.registry_writes.len();
        let before = f.size(plain);

        let x = f.value("x");
        let result = f.create(plain, x);
        assert_eq!(
            f.thrown(result, "java/lang/IllegalStateException"),
            "This registry can't create intrusive holders"
        );
        let other = f.value("other");
        let result = f.register(plain, a, other);
        assert_eq!(
            f.thrown(result, "java/lang/IllegalStateException"),
            "Adding duplicate key 'ResourceKey[probe:plain / probe:a]' to registry"
        );
        let result = f.register(plain, b, va);
        assert_eq!(
            f.thrown(result, "java/lang/IllegalStateException"),
            "Adding duplicate value 'va' to registry"
        );
        assert_eq!(f.holder(plain, b), JValue::Null);
        assert_eq!(f.holder(plain, a), h1);
        assert_eq!(f.call(handle(h1), "value", "()Ljava/lang/Object;", &[]), va);
        assert_eq!(f.size(plain), before);
        assert_eq!(f.rt.registry_writes.len(), writes);
    }

    #[test]
    fn intrusive_reference_is_created_first_and_bound_by_registration() {
        let mut f = Fixture::new();
        let intrusive_key = f.registry_key("intrusive");
        let intrusive = f.registry(intrusive_key, true);
        let vi = f.value("vi");
        let pre = f.create(intrusive, vi).unwrap().unwrap();
        assert_eq!(f.create(intrusive, vi).unwrap(), Some(pre));
        let p = handle(pre);
        assert_eq!(f.call(p, "isBound", "()Z", &[]), JValue::I32(0));
        assert_eq!(f.call(p, "value", "()Ljava/lang/Object;", &[]), vi);
        assert_eq!(
            f.call(p, "getKey", "()Lnet/minecraft/resources/ResourceKey;", &[]),
            JValue::Null
        );
        let prefix = "Trying to access unbound value 'vi' from registry net.minecraft.core.MappedRegistry$1@";
        for name in ["key", "unwrapKey"] {
            let desc = if name == "key" {
                "()Lnet/minecraft/resources/ResourceKey;"
            } else {
                "()Ljava/util/Optional;"
            };
            let result = f.try_call(p, name, desc, &[]);
            assert!(
                f.thrown(result, "java/lang/IllegalStateException")
                    .starts_with(prefix)
            );
        }
        let ik = f.key(intrusive_key, "i");
        assert_eq!(f.holder(intrusive, ik), JValue::Null);
        f.register(intrusive, ik, vi).unwrap();
        assert_eq!(f.holder(intrusive, ik), pre);
        let location = f.location("probe", "i");
        assert_eq!(f.holder_at(intrusive, location), pre);
        assert_eq!(
            f.call(p, "key", "()Lnet/minecraft/resources/ResourceKey;", &[]),
            ik
        );
        assert_eq!(f.call(p, "isBound", "()Z", &[]), JValue::I32(1));
        // The pending entry was consumed, so a later request makes a new one.
        let late = f.create(intrusive, vi).unwrap().unwrap();
        assert_ne!(late, pre);

        // Without a holder, or with one from another registry, registration
        // fails before any write.
        let writes = f.rt.registry_writes.len();
        let before = f.size(intrusive);
        let m = f.key(intrusive_key, "m");
        let vm = f.value("vm");
        let result = f.register(intrusive, m, vm);
        assert_eq!(
            f.thrown(result, "java/lang/AssertionError"),
            "Missing intrusive holder for ResourceKey[probe:intrusive / probe:m]:vm"
        );
        assert_eq!(f.holder(intrusive, m), JValue::Null);
        let nulls_key = f.registry_key("nulls");
        let nulls = f.registry(nulls_key, true);
        let shared = f.value("shared");
        let foreign = f.create(nulls, shared).unwrap().unwrap();
        let s = f.key(intrusive_key, "shared");
        let result = f.register(intrusive, s, shared);
        assert_eq!(
            f.thrown(result, "java/lang/AssertionError"),
            "Missing intrusive holder for ResourceKey[probe:intrusive / probe:shared]:shared"
        );
        assert_eq!(
            f.call(handle(foreign), "isBound", "()Z", &[]),
            JValue::I32(0)
        );
        assert_eq!(f.size(intrusive), before);
        assert_eq!(f.rt.registry_writes.len(), writes);

        // Identity, not equality, selects the pending holder, and null is a
        // valid value whose reference stays unbound.
        let same = [f.value("same"), f.value("same")];
        assert_ne!(
            f.create(nulls, same[0]).unwrap(),
            f.create(nulls, same[1]).unwrap()
        );
        let n = f.create(nulls, JValue::Null).unwrap().unwrap();
        assert_eq!(f.create(nulls, JValue::Null).unwrap(), Some(n));
        let result = f.try_call(handle(n), "value", "()Ljava/lang/Object;", &[]);
        assert!(f
            .thrown(result, "java/lang/IllegalStateException")
            .starts_with("Trying to access unbound value 'null' from registry net.minecraft.core.MappedRegistry$1@"));
    }

    #[test]
    fn frozen_registries_refuse_writes_and_keep_references() {
        let mut f = Fixture::new();
        let plain_key = f.registry_key("plain");
        let plain = f.registry(plain_key, false);
        let a = f.key(plain_key, "a");
        let va = f.value("va");
        f.register(plain, a, va).unwrap();
        let h1 = f.holder(plain, a);
        let frozen_key = f.registry_key("frozen");
        let frozen_intrusive = f.registry(frozen_key, true);
        for registry in [plain, frozen_intrusive] {
            lock(&f.state)
                .registries.registries
                .get_mut(&registry.0)
                .unwrap()
                .holders
                .frozen = true;
        }
        let v = f.value("f");
        let result = f.create(frozen_intrusive, v);
        assert_eq!(
            f.thrown(result, "java/lang/IllegalStateException"),
            "Registry is already frozen"
        );
        // Capability is checked before the frozen flag.
        let result = f.create(plain, v);
        assert_eq!(
            f.thrown(result, "java/lang/IllegalStateException"),
            "This registry can't create intrusive holders"
        );
        let c = f.key(plain_key, "c");
        let vc = f.value("vc");
        let result = f.register(plain, c, vc);
        assert_eq!(
            f.thrown(result, "java/lang/IllegalStateException"),
            "Registry is already frozen (trying to add key ResourceKey[probe:plain / probe:c])"
        );
        assert_eq!(f.holder(plain, c), JValue::Null);
        assert_eq!(f.holder(plain, a), h1);
    }

    #[test]
    fn deferred_entry_is_absent_until_its_value_is_registered() {
        let mut f = Fixture::new();
        let registry_key = f.registry_key("deferred");
        let registry = f.registry(registry_key, false);
        let namespace = f.value("probe");
        let register = handle(f.call_static(
            "net/neoforged/neoforge/registries/DeferredRegister",
            "create",
            "(Lnet/minecraft/resources/ResourceKey;Ljava/lang/String;)Lnet/neoforged/neoforge/registries/DeferredRegister;",
            &[registry_key, namespace],
        ));
        let calls = Arc::new(AtomicUsize::new(0));
        let observed = calls.clone();
        f.loader.register_native_shim(
            "Probe",
            "supply",
            "()Ljava/lang/Object;",
            Arc::new(move |_, _| {
                observed.fetch_add(1, Ordering::SeqCst);
                Err("supplier must not run".to_owned())
            }),
        );
        let supplier = JValue::Ref(f.loader.capture_lambda(
            CapturedLambda {
                owner: "Probe".into(),
                name: "supply".into(),
                descriptor: "()Ljava/lang/Object;".into(),
                sam_name: "get".into(),
                sam_descriptor: "()Ljava/lang/Object;".into(),
                interface_name: "java/util/function/Supplier".into(),
                ref_kind: 6,
                captured: vec![],
            },
            &mut f.rt,
        ));
        let path = f.value("d");
        f.call(
            register,
            "register",
            "(Ljava/lang/String;Ljava/util/function/Supplier;)Lnet/neoforged/neoforge/registries/DeferredHolder;",
            &[path, supplier],
        );
        let d = f.key(registry_key, "d");
        let location = f.location("probe", "d");
        assert_eq!(f.call(registry, "get", GET, &[location]), JValue::Null);
        assert_eq!(f.holder(registry, d), JValue::Null);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        // RegisterEvent registers the supplied value under the same id.
        let vd = f.value("vd");
        f.register(registry, d, vd).unwrap();
        assert_eq!(f.call(registry, "get", GET, &[location]), vd);
        let h = handle(f.holder(registry, d));
        assert_eq!(f.call(h, "value", "()Ljava/lang/Object;", &[]), vd);
    }

    #[test]
    fn builtin_registries_answer_from_vanilla_contents_only() {
        let mut f = Fixture::new();
        let (fluid, root) = {
            let mut st = lock(&f.state);
            let fluid =
                builtin_registry(&mut f.rt, &mut st, builtin_id("minecraft:fluid").unwrap());
            let root = builtin_registry(&mut f.rt, &mut st, builtin_id(ROOT).unwrap());
            (handle(fluid), handle(root))
        };
        let fluids = {
            let mut st = lock(&f.state);
            alloc_resource_key(
                &mut f.rt,
                &mut st,
                ROOT.to_owned(),
                "minecraft".to_owned(),
                "fluid".to_owned(),
            )
        };
        // NeoForgeMod.<clinit>: DeferredHolder.create(Registries.FLUID, "milk")
        // reaches getHolder through BuiltInRegistries.REGISTRY.get.
        let fluid_location = f.location("minecraft", "fluid");
        assert_eq!(
            f.call(root, "get", GET, &[fluid_location]),
            JValue::Ref(fluid)
        );
        let root_holder = handle(f.holder(root, fluids));
        assert_eq!(
            f.call(root_holder, "value", "()Ljava/lang/Object;", &[]),
            JValue::Ref(fluid)
        );
        assert_eq!(f.holder(root, fluids), JValue::Ref(root_holder));
        let milk = {
            let mut st = lock(&f.state);
            alloc_resource_key(
                &mut f.rt,
                &mut st,
                "minecraft:fluid".to_owned(),
                "minecraft".to_owned(),
                "milk".to_owned(),
            )
        };
        assert_eq!(f.holder(fluid, milk), JValue::Null);
        let modded = f.location("probe", "slime");
        assert_eq!(f.holder_at(fluid, modded), JValue::Null);
        // Vanilla water exists in Java, and the runtime has no object for it.
        let water = f.location("minecraft", "water");
        assert!(matches!(
            f.try_call(fluid, "getHolder", BY_LOCATION, &[water]),
            Err(ClassLoadError::NativeBridgeError(message)) if message.contains("minecraft:water")
        ));
        // Without the vanilla contents nothing can be decided.
        lock(&f.state).registries.registries.get_mut(&fluid.0).unwrap().holders = Holders::default();
        assert!(matches!(
            f.try_call(fluid, "getHolder", BY_KEY, &[milk]),
            Err(ClassLoadError::NativeBridgeError(message)) if message.contains("not installed")
        ));
        // Intrusive creation on a builtin follows the constructor binding.
        let block = f.value("block");
        for (registry, bind, intrusive) in [
            ("minecraft:fluid", true, true),
            ("minecraft:fluid", false, false),
            ("minecraft:sound_event", true, false),
        ] {
            lock(&f.state).registries.registries.get_mut(&fluid.0).unwrap().holders =
                Holders::builtin(registry, bind);
            assert_eq!(
                f.create(fluid, block).is_ok(),
                intrusive,
                "{registry} {bind}"
            );
        }
    }

    #[test]
    fn register_for_holder_returns_the_bound_reference() {
        let mut f = Fixture::new();
        let plain_key = f.registry_key("plain");
        let plain = f.registry(plain_key, false);
        let intrusive_key = f.registry_key("intrusive");
        let intrusive = f.registry(intrusive_key, true);
        let a = f.key(plain_key, "a");
        let va = f.value("va");
        let by_key = f.call_static(
            "net/minecraft/core/Registry",
            "registerForHolder",
            FOR_HOLDER_KEY,
            &[JValue::Ref(plain), a, va],
        );
        assert_eq!(f.holder(plain, a), by_key);
        let vi = f.value("vi");
        let pre = f.create(intrusive, vi).unwrap().unwrap();
        let location = f.location("probe", "i");
        let by_location = f.call_static(
            "net/minecraft/core/Registry",
            "registerForHolder",
            FOR_HOLDER_LOCATION,
            &[JValue::Ref(intrusive), location, vi],
        );
        assert_eq!(by_location, pre);
        let again = f.value("again");
        let duplicate = f.loader.invoke_static(
            "net/minecraft/core/Registry",
            "registerForHolder",
            FOR_HOLDER_KEY,
            &[JValue::Ref(plain), a, again],
            &mut f.rt,
        );
        assert_eq!(
            f.thrown(duplicate, "java/lang/IllegalStateException"),
            "Adding duplicate key 'ResourceKey[probe:plain / probe:a]' to registry"
        );
    }
}
