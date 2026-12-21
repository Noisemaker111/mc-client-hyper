//! Equality, hashing, printing and type tests that dispatch over every
//! shim-backed object kind, so they read several families' state.

use super::*;
use crate::mod_shims::block_pos::{alloc_block_pos, block_pos_hash, pos_of};
use crate::mod_shims::boxed_numbers::alloc_boxed;
use crate::mod_shims::components::alloc_component;
use crate::mod_shims::direction::alloc_direction;
use crate::mod_shims::resource_location::alloc_location;
use crate::mod_shims::strings::format_f64;

pub(super) fn stringify(rt: &McRuntime, state: &ShimState, value: JValue) -> String {
    match value {
        JValue::Null => "null".to_owned(),
        JValue::I32(int_value) => int_value.to_string(),
        JValue::I64(long_value) => long_value.to_string(),
        JValue::F64(float_value) => format_f64(float_value),
        JValue::Ref(handle) => {
            if let Some(text) = heap_string(rt, value) {
                return text;
            }
            if let Some((ns, path)) = state.resource_location.locations.get(&handle.0) {
                return format!("{ns}:{path}");
            }
            if let Some(inner) = state.boxed_numbers.boxed.get(&handle.0) {
                return stringify(rt, state, *inner);
            }
            if let Some((x, y, z)) = pos_of(rt, state, handle) {
                return format!("BlockPos{{x={x}, y={y}, z={z}}}");
            }
            if let Some(Some(inner)) = state.optional.optionals.get(&handle.0) {
                return format!("Optional[{}]", stringify(rt, state, *inner));
            }
            if let Some((name, _)) = state.objects.enums.get(&handle.0) {
                return name.clone();
            }
            if let Some((name, _, _, _, _)) = state.direction.directions.get(&handle.0) {
                return name.clone();
            }
            if let Some(text) = state.components.components.get(&handle.0) {
                return text.clone();
            }
            if let Some((_, message)) = state.exceptions.exceptions.get(&handle.0) {
                return message.clone();
            }
            format!("object#{}", handle.0)
        }
    }
}

pub(super) fn values_equal(rt: &McRuntime, state: &ShimState, lhs: JValue, rhs: JValue) -> bool {
    match (lhs, rhs) {
        (JValue::Null, JValue::Null) => true,
        (JValue::Ref(a), JValue::Ref(b)) => {
            if a == b {
                return true;
            }
            if let (Some(text_a), Some(text_b)) =
                (heap_string(rt, lhs), heap_string(rt, rhs))
            {
                return text_a == text_b;
            }
            if let (Some(inner_a), Some(inner_b)) =
                (state.boxed_numbers.boxed.get(&a.0), state.boxed_numbers.boxed.get(&b.0))
            {
                return values_equal(rt, state, *inner_a, *inner_b);
            }
            if let (Some(loc_a), Some(loc_b)) =
                (state.resource_location.locations.get(&a.0), state.resource_location.locations.get(&b.0))
            {
                return loc_a == loc_b;
            }
            if let (Some(pos_a), Some(pos_b)) = (pos_of(rt, state, a), pos_of(rt, state, b)) {
                return pos_a == pos_b;
            }
            if state.objects.enums.contains_key(&a.0) && state.objects.enums.contains_key(&b.0) {
                // Identical handles already returned true. Distinct enum
                // classes can have the same constant name and ordinal.
                return false;
            }
            if let (Some(da), Some(db)) = (state.direction.directions.get(&a.0), state.direction.directions.get(&b.0)) {
                return da.0 == db.0;
            }
            if let (Some(ca), Some(cb)) = (state.components.components.get(&a.0), state.components.components.get(&b.0)) {
                return ca == cb;
            }
            false
        }
        (JValue::I32(a), JValue::I32(b)) => a == b,
        (JValue::I64(a), JValue::I64(b)) => a == b,
        (JValue::I32(a), JValue::I64(b)) | (JValue::I64(b), JValue::I32(a)) => {
            i64::from(a) == b
        }
        (JValue::F64(a), JValue::F64(b)) => a == b,
        (JValue::I32(a), JValue::F64(b)) => f64::from(a) == b,
        (JValue::F64(a), JValue::I32(b)) => a == f64::from(b),
        (JValue::I64(a), JValue::F64(b)) => a as f64 == b,
        (JValue::F64(a), JValue::I64(b)) => a == b as f64,
        _ => false,
    }
}

pub(super) fn hash_of(rt: &McRuntime, state: &ShimState, value: JValue) -> i32 {
    match value {
        JValue::Null => 0,
        JValue::I32(int_value) => int_value,
        JValue::I64(long_value) => (long_value ^ (long_value >> 32)) as i32,
        JValue::F64(float_value) => {
            let bits = float_value.to_bits();
            (bits ^ (bits >> 32)) as i32
        }
        JValue::Ref(handle) => {
            if let Some(text) = heap_string(rt, value) {
                return java_hash(&text);
            }
            if let Some(inner) = state.boxed_numbers.boxed.get(&handle.0) {
                return hash_of(rt, state, *inner);
            }
            if let Some((x, y, z)) = pos_of(rt, state, handle) {
                return block_pos_hash(x, y, z);
            }
            if let Some((ns, path)) = state.resource_location.locations.get(&handle.0) {
                return java_hash(&format!("{ns}:{path}"));
            }
            if let Some((name, ordinal)) = state.objects.enums.get(&handle.0) {
                return java_hash(name).wrapping_add(*ordinal);
            }
            if let Some((name, _, _, _, _)) = state.direction.directions.get(&handle.0) {
                return java_hash(name);
            }
            if let Some(text) = state.components.components.get(&handle.0) {
                return java_hash(text);
            }
            handle.0
        }
    }
}

pub(super) fn key_of(rt: &McRuntime, state: &ShimState, value: JValue) -> String {
    match value {
        JValue::Null => "n:".to_owned(),
        JValue::I32(int_value) => format!("i:{int_value}"),
        JValue::I64(long_value) => format!("l:{long_value}"),
        JValue::F64(float_value) => format!("f:{}", float_value.to_bits()),
        JValue::Ref(handle) => {
            if let Some(text) = heap_string(rt, value) {
                return string_key(&text);
            }
            if let Some(inner) = state.boxed_numbers.boxed.get(&handle.0) {
                return key_of(rt, state, *inner);
            }
            if let Some((ns, path)) = state.resource_location.locations.get(&handle.0) {
                return format!("rl:{ns}:{path}");
            }
            if let Some((x, y, z)) = pos_of(rt, state, handle) {
                return format!("bp:{x},{y},{z}");
            }
            if let Some((name, ordinal)) = state.objects.enums.get(&handle.0) {
                return format!("en:{name}:{ordinal}");
            }
            if let Some((name, _, _, _, _)) = state.direction.directions.get(&handle.0) {
                return format!("dir:{name}");
            }
            if let Some(text) = state.components.components.get(&handle.0) {
                return format!("comp:{text}");
            }
            format!("r:{}", handle.0)
        }
    }
}

pub(super) fn dedup_values(rt: &McRuntime, state: &ShimState, items: Vec<JValue>) -> Vec<JValue> {
    let mut out: Vec<JValue> = Vec::with_capacity(items.len());
    for item in items {
        if !out
            .iter()
            .any(|existing| values_equal(rt, state, *existing, item))
        {
            out.push(item);
        }
    }
    out
}

pub(super) fn builtin_supertypes(name: &str) -> &'static [&'static str] {
    match name {
        "net/minecraft/core/component/DataComponentType$Builder$SimpleType" => &["net/minecraft/core/component/DataComponentType"],
        "java/util/ArrayList" | "java/util/Vector" | "java/util/Stack" | "java/util/AbstractList" => &[
            "java/util/List",
            "java/util/AbstractCollection",
            "java/util/Collection",
            "java/lang/Iterable",
            "java/util/RandomAccess",
            "java/lang/Cloneable",
            "java/io/Serializable",
        ],
        "java/util/LinkedList" | "java/util/AbstractSequentialList" => &[
            "java/util/List",
            "java/util/Deque",
            "java/util/Queue",
            "java/util/AbstractCollection",
            "java/util/Collection",
            "java/lang/Iterable",
        ],
        "java/util/ImmutableList" | "com/google/common/collect/ImmutableList" => &[
            "java/util/List",
            "java/util/Collection",
            "java/lang/Iterable",
        ],
        "java/util/List" | "java/util/Set" | "java/util/Queue" | "java/util/Deque"
        | "java/util/Collection" => &["java/lang/Iterable"],
        "java/util/HashSet"
        | "java/util/LinkedHashSet"
        | "java/util/TreeSet"
        | "java/util/EnumSet"
        | "java/util/AbstractSet" => &[
            "java/util/Set",
            "java/util/AbstractCollection",
            "java/util/Collection",
            "java/lang/Iterable",
            "java/lang/Cloneable",
            "java/io/Serializable",
        ],
        "java/util/ImmutableSet" | "com/google/common/collect/ImmutableSet" => &[
            "java/util/Set",
            "java/util/Collection",
            "java/lang/Iterable",
        ],
        "java/util/HashMap"
        | "java/util/LinkedHashMap"
        | "java/util/TreeMap"
        | "java/util/EnumMap"
        | "java/util/IdentityHashMap"
        | "java/util/concurrent/ConcurrentHashMap"
        | "java/util/AbstractMap" => &["java/util/Map", "java/lang/Cloneable", "java/io/Serializable"],
        "java/lang/String" => &[
            "java/lang/CharSequence",
            "java/lang/Comparable",
            "java/io/Serializable",
        ],
        "java/lang/StringBuilder" | "java/lang/StringBuffer" => &[
            "java/lang/CharSequence",
            "java/lang/Appendable",
            "java/io/Serializable",
        ],
        "java/lang/Integer"
        | "java/lang/Long"
        | "java/lang/Short"
        | "java/lang/Byte"
        | "java/lang/Float"
        | "java/lang/Double" => &[
            "java/lang/Number",
            "java/lang/Comparable",
            "java/io/Serializable",
        ],
        "java/lang/Boolean" | "java/lang/Character" => {
            &["java/lang/Comparable", "java/io/Serializable"]
        }
        "java/lang/AssertionError" => &["java/lang/Error", "java/lang/Throwable"],
        "java/lang/Error" => &["java/lang/Throwable"],
        "java/lang/StringIndexOutOfBoundsException" => &["java/lang/IndexOutOfBoundsException"],
        "java/lang/MatchException"
        | "java/lang/NegativeArraySizeException"
        | "java/lang/ArithmeticException"
        | "java/lang/IndexOutOfBoundsException"
        | "java/util/NoSuchElementException"
        | "net/minecraft/ResourceLocationException"
        | "java/lang/IllegalArgumentException"
        | "java/lang/IllegalStateException"
        | "java/lang/NullPointerException" => &[
            "java/lang/RuntimeException",
            "java/lang/Exception",
            "java/lang/Throwable",
        ],
        "java/lang/RuntimeException" => &["java/lang/Exception", "java/lang/Throwable"],
        "java/lang/Exception" => &["java/lang/Throwable"],
        "net/minecraft/world/level/Level"
        | "net/minecraft/server/level/ServerLevel"
        | "net/minecraft/client/multiplayer/ClientLevel" => &[
            "net/minecraft/world/level/LevelReader",
            "net/minecraft/world/level/LevelAccessor",
            "net/minecraft/world/level/BlockGetter",
        ],
        "net/minecraft/world/level/LevelAccessor" => &[
            "net/minecraft/world/level/LevelReader",
            "net/minecraft/world/level/BlockGetter",
        ],
        "net/minecraft/world/level/LevelReader" => &["net/minecraft/world/level/BlockGetter"],
        "net/minecraft/world/entity/item/ItemEntity" => &["net/minecraft/world/entity/Entity"],
        "net/minecraft/world/entity/player/Player"
        | "net/minecraft/server/level/ServerPlayer"
        | "net/minecraft/client/player/LocalPlayer" => &[
            "net/minecraft/world/entity/LivingEntity",
            "net/minecraft/world/entity/Entity",
        ],
        "net/minecraft/world/entity/LivingEntity" => &["net/minecraft/world/entity/Entity"],
        "net/minecraft/network/chat/MutableComponent" => &["net/minecraft/network/chat/Component"],
        _ => &[],
    }
}

pub(crate) fn class_name_is_assignable(loader: &ModClassLoader, actual: &str, target: &str) -> bool {
    if actual == target {
        return true;
    }
    if target == "java/lang/Object" {
        return true;
    }
    let mut pending = vec![actual.to_owned()];
    let mut seen: HashSet<String> = HashSet::new();
    while let Some(name) = pending.pop() {
        if name == target {
            return true;
        }
        if !seen.insert(name.clone()) {
            continue;
        }
        if let Some(class) = loader.loaded_class(&name) {
            if let Some(super_name) = &class.super_name {
                pending.push(super_name.clone());
            }
            for interface in &class.interfaces {
                pending.push(interface.clone());
            }
        }
        for super_name in builtin_supertypes(&name) {
            pending.push((*super_name).to_owned());
        }
    }
    false
}

pub(super) fn resolve_object_class_name(
    loader: &ModClassLoader,
    rt: &McRuntime,
    state: &ShimState,
    handle: ObjHandle,
) -> String {
    if let Some((name, _)) = state.exceptions.exceptions.get(&handle.0) {
        return name.clone();
    }
    if let Some(name) = loader.class_name_of_handle(handle, rt)
        && name != "java/lang/Object"
    {
        return name;
    }
    if state.collections.lists.contains_key(&handle.0) {
        return "java/util/ArrayList".to_owned();
    }
    if state.collections.sets.contains_key(&handle.0) {
        return "java/util/HashSet".to_owned();
    }
    if state.collections.maps.contains_key(&handle.0) {
        return "java/util/HashMap".to_owned();
    }
    if state.optional.optionals.contains_key(&handle.0) {
        return "java/util/Optional".to_owned();
    }
    if state.collections.iterators.contains_key(&handle.0) {
        return "java/util/Iterator".to_owned();
    }
    if state.codecs.stream_codecs.contains_key(&handle.0) {
        return "net/minecraft/network/codec/StreamCodec".to_owned();
    }
    if state.resource_location.locations.contains_key(&handle.0) {
        return "net/minecraft/resources/ResourceLocation".to_owned();
    }
    if state.block_pos.block_positions.contains_key(&handle.0) {
        return "net/minecraft/core/BlockPos".to_owned();
    }
    if state.components.components.contains_key(&handle.0) {
        return "net/minecraft/network/chat/Component".to_owned();
    }
    if state.uuid.uuids.contains_key(&handle.0) {
        return "java/util/UUID".to_owned();
    }
    loader
        .class_name_of_handle(handle, rt)
        .unwrap_or_else(|| "java/lang/Object".to_owned())
}

/// Converts a `key_of` map key back into a runtime value on a best-effort
/// basis. String/number keys decode to fresh string/boxed values; opaque
/// reference keys stay null.
pub(super) fn decode_map_key(rt: &mut McRuntime, state: &mut ShimState, key: &str) -> JValue {
    if let Some(text) = key.strip_prefix("s:") {
        JValue::Ref(rt.heap.alloc_string(text.to_owned()))
    } else if let Some(value) = key.strip_prefix("i:").and_then(|v| v.parse::<i32>().ok()) {
        alloc_boxed(rt, state, SHIM_CLASS_INTEGER, JValue::I32(value))
    } else if let Some(value) = key.strip_prefix("l:").and_then(|v| v.parse::<i64>().ok()) {
        alloc_boxed(rt, state, SHIM_CLASS_LONG, JValue::I64(value))
    } else if let Some(value) = key.strip_prefix("f:")
        && let Ok(bits) = value.parse::<u64>()
    {
        JValue::F64(f64::from_bits(bits))
    } else if let Some(value) = key.strip_prefix("en:") {
        let (name, ordinal) = value.split_once(':').unwrap_or((value, "0"));
        let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        state
            .objects.enums
            .insert(handle.0, (name.to_owned(), ordinal.parse().unwrap_or(0)));
        JValue::Ref(handle)
    } else if let Some(value) = key.strip_prefix("dir:") {
        alloc_direction(rt, state, value)
    } else if let Some(value) = key.strip_prefix("rl:")
        && let Some((namespace, path)) = value.split_once(':')
    {
        alloc_location(rt, state, namespace.to_owned(), path.to_owned())
    } else if let Some(value) = key.strip_prefix("bp:") {
        let mut parts = value.split(',');
        let x = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
        let y = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
        let z = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
        JValue::Ref(alloc_block_pos(rt, state, (x, y, z)))
    } else if let Some(value) = key.strip_prefix("comp:") {
        alloc_component(rt, value.to_owned(), state)
    } else if let Some(value) = key.strip_prefix("n:") {
        let _ = value;
        JValue::Null
    } else {
        JValue::Null
    }
}
