//! Real pure-Rust shims for the top external JDK + Minecraft API
//! surface found in real mod jars, registered on a
//! [`ModClassLoader`] by [`register_default_mod_shims`]. Stateful
//! objects (`StringBuilder`, `ArrayList`, `Iterator`, `HashMap`,
//! `Optional`, `ResourceLocation`, `BlockPos`, `ItemStack`,
//! `CompoundTag`, boxed numerics) keep their mutable state in one
//! shared [`ShimState`] keyed by heap handle; strings live on the
//! runtime heap as usual.

pub mod block_entity_level;
pub mod block_entity_save;
mod block_properties;
mod class_initialization;
mod class_loading;
mod class_modifiers;
pub mod codec_providers;
mod component_formatting;
mod constant_pool;
mod data_component_type;
mod deferred_helpers;
mod directories;
pub(crate) mod field_handles;
mod heap_buffer;
mod id_resolver;
mod item_stack_set;
mod java_logging;
mod location_methods;
mod logger_identity;
mod logging_markers;
mod mod_metadata;
mod netty_maps;
mod object_equality;
mod path_operations;
mod payload_type;
mod platform_properties;
#[cfg(test)]
mod preview_tests;
mod public_fields;
mod reflected_factory;
pub(crate) mod reflected_fields;
mod registry_codecs;
mod registry_holders;
mod registry_set_builder;
mod service_loader;
mod sound_events;
mod stack_walker;
mod state_properties;
mod string_construction;
mod system_streams;
mod thread_groups;
mod voxel_shapes;

pub use state_properties::PlacementState;

#[cfg(test)]
fn oracle_source(name: &str) -> String {
    let mmt = std::env::var_os("MMT_ROOT").map(std::path::PathBuf::from).or_else(|| {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).ancestors()
            .map(|dir| dir.join("modding-accelerator"))
            .find(|path| path.join("bench/oracle/parity").is_dir())
    }).expect("set MMT_ROOT to a checkout containing bench/oracle/parity");
    let path = mmt.join("bench/oracle/parity").join(format!("{name}.java"));
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
}

use crate::classloader::{
    ClassLoadError, ContextShimFn, ModClassLoader, SHIM_CLASS_BLOCK, SHIM_CLASS_BLOCK_ENTITY,
    SHIM_CLASS_BLOCK_POS, SHIM_CLASS_BLOCK_STATE, SHIM_CLASS_BOOLEAN,
    SHIM_CLASS_CHARACTER, SHIM_CLASS_CHAT_FORMATTING, SHIM_CLASS_COLLECTOR, SHIM_CLASS_COMPONENT,
    SHIM_CLASS_DATA_COMPONENT, SHIM_CLASS_DEFERRED_HOLDER, SHIM_CLASS_DEFERRED_REGISTER,
    SHIM_CLASS_DIRECTION, SHIM_CLASS_HASH_SET, SHIM_CLASS_ILLEGAL_ARGUMENT,
    SHIM_CLASS_ILLEGAL_STATE, SHIM_CLASS_INTEGER,
    SHIM_CLASS_ITERATOR, SHIM_CLASS_LONG, SHIM_CLASS_NONNULL_LIST,
    SHIM_CLASS_NULL_POINTER, SHIM_CLASS_OBJECT_ARRAY, SHIM_CLASS_OPTIONAL,
    SHIM_CLASS_REGISTRY, SHIM_CLASS_RESOURCE_KEY, SHIM_CLASS_RESOURCE_LOCATION,
    SHIM_CLASS_RUNTIME, SHIM_CLASS_STREAM, SHIM_CLASS_TAG_KEY,
    SHIM_CLASS_EVENT_BUS, SHIM_CLASS_MOD_LIST,
    SHIM_CLASS_LIST_TAG, SHIM_CLASS_BYTE_TAG, SHIM_CLASS_SHORT_TAG, SHIM_CLASS_INT_TAG,
    SHIM_CLASS_LONG_TAG, SHIM_CLASS_FLOAT_TAG, SHIM_CLASS_DOUBLE_TAG, SHIM_CLASS_STRING_TAG,
    SHIM_CLASS_BYTE_ARRAY_TAG, SHIM_CLASS_INT_ARRAY_TAG, SHIM_CLASS_LONG_ARRAY_TAG,
    SHIM_CLASS_TAG, SHIM_CLASS_FLUID_STACK, SHIM_CLASS_CONTAINER,
    SHIM_CLASS_MAP_ENTRY, SHIM_CLASS_UUID,
    SHIM_CLASS_VEC3, SHIM_CLASS_CODEC,
    SHIM_CLASS_STREAM_CODEC, SHIM_CLASS_DATA_RESULT,
    SHIM_CLASS_PATH, SHIM_CLASS_SYNCED_DATA,
    SHIM_CLASS_DYNAMIC_OPS, SHIM_CLASS_IMMUTABLE_MAP, SHIM_CLASS_IMMUTABLE_LIST, SHIM_CLASS_IMMUTABLE_SET,
    SHIM_CLASS_FLUID_STATE, SHIM_CLASS_FLUID,
    SHIM_CLASS_RANDOM_SOURCE, SHIM_CLASS_PLAYER, SHIM_CLASS_ITEM,
};
use crate::classloader::SHIM_CLASS_COMPOUND_TAG;
use crate::heap::{ClassId, JValue, ObjHandle};
use crate::host_abi::HostWorld;
use crate::mc_thunks::McRuntime;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

/// Mutable state behind every registered shim closure.
#[derive(Default)]
struct ShimState {
    builders: HashMap<i32, Vec<u16>>,
    lists: HashMap<i32, Vec<JValue>>,
    iterators: HashMap<i32, (Vec<JValue>, usize)>,
    maps: HashMap<i32, HashMap<String, JValue>>,
    /// Preserves the exact original JVM `JValue` key object for every entry
    /// inserted into `maps[handle]`, so `keySet()`/`entrySet()`/`forEach()`
    /// maintain exact JVM reference identity (`==`) for enums, `Direction`,
    /// `Block`, `ResourceLocation`, etc.
    map_keys: HashMap<i32, HashMap<String, JValue>>,
    map_order: HashMap<i32, MapOrder>,
    /// Singleton `Thread.currentThread()` handle so re-entrant locks
    /// (`AbstractQueuedSynchronizer` / `ReentrantLock`) recognize the
    /// owning thread via reference identity (`current == exclusiveOwnerThread`).
    main_thread: Option<ObjHandle>,
    next_thread_id: Option<i64>,
    optionals: HashMap<i32, Option<JValue>>,
    locations: HashMap<i32, (String, String)>,
    block_positions: HashMap<i32, (i32, i32, i32)>,
    air_item: Option<ObjHandle>,
    empty_stack: Option<ObjHandle>,
    item_stacks: HashMap<i32, i32>,
    item_ids: HashMap<i32, JValue>,
    item_components: HashMap<i32, HashMap<String, JValue>>,
    nbt_tags: HashMap<i32, NbtTag>,
    nbt_files: HashMap<String, JValue>,
    boxed: HashMap<i32, JValue>,
    boolean_constants: [Option<JValue>; 2],
    sets: HashMap<i32, Vec<JValue>>,
    stack_sets: std::collections::HashSet<i32>,
    enums: HashMap<i32, (String, i32)>,
    directions: HashMap<i32, (String, i32, i32, i32, i32)>,
    components: HashMap<i32, String>,
    exceptions: HashMap<i32, (String, String)>,
    block_entity_positions: HashMap<i32, JValue>,
    streams: HashMap<i32, Vec<JValue>>,
    int_streams: HashMap<i32, Vec<i32>>,
    collectors: HashMap<i32, CollectorKind>,
    deferred_registers: HashMap<i32, DeferredRegisterData>,
    deferred_holders: HashMap<i32, DeferredHolderData>,
    resource_keys: HashMap<i32, ResourceKeyData>,
    interned_keys: HashMap<ResourceKeyData, ObjHandle>,
    registries: HashMap<i32, RegistryData>,
    builtins: HashMap<&'static str, JValue>,
    item_handlers: HashMap<i32, Vec<JValue>>,
    block_states: HashMap<i32, BlockStateData>,
    blocks_air: HashMap<i32, bool>,
    stock_block_predicates: HashMap<&'static str, JValue>,
    state_builder_properties: HashMap<i32, std::collections::BTreeMap<String, ObjHandle>>,
    levels: HashMap<i32, LevelData>,
    byte_bufs: HashMap<i32, ByteBufState>,
    properties: HashMap<i32, String>,
    stock_properties: state_properties::Properties,
    chat_formattings: HashMap<i32, (String, i32)>,
    data_components: HashMap<i32, String>,
    tag_keys: HashMap<i32, (ObjHandle, ObjHandle)>,
    interned_tags: HashMap<(ObjHandle, String, String), ObjHandle>,
    constructors: HashMap<i32, reflected_factory::Constructor>,
    event_bus_listeners: HashMap<i32, Vec<JValue>>,
    minecraft_singleton: Option<JValue>,
    minecraft_objects: HashMap<String, JValue>,
    mod_list: Option<JValue>,
    // ---- shim pack #4 state ----
    uuids: HashMap<i32, (i64, i64)>,
    uuid_counter: u64,
    object_props: HashMap<i32, HashMap<String, JValue>>,
    map_entries: HashMap<i32, (JValue, JValue)>,
    vec3s: HashMap<i32, (f64, f64, f64)>,
    fluid_stacks: HashMap<i32, (JValue, i32)>,
    fluid_handlers: HashMap<i32, Vec<(JValue, i32, i32)>>,
    energy: HashMap<i32, EnergyData>,
    containers: HashMap<i32, Vec<JValue>>,
    codecs: HashMap<i32, CodecData>,
    stream_codecs: HashMap<i32, StreamCodecData>,
    data_results: HashMap<i32, Option<JValue>>,
    files: HashMap<i32, String>,
    render_state: HashMap<String, JValue>,
    component_patches: HashMap<i32, HashMap<String, JValue>>,
    item_damage: HashMap<i32, i32>,
    entity_data: HashMap<i32, HashMap<String, JValue>>,
    random_seed: HashMap<i32, u64>,
    // ---- wave #2 state ----
    iterator_sources: HashMap<i32, i32>,
    suppressed: HashMap<i32, Vec<JValue>>,
    // ---- wave #3 state ----
    entity_id_counter: i32,
    default_file_system: Option<ObjHandle>,
    directories: directories::Directories,
    system_properties: Option<ObjHandle>,
    boot_properties: Option<ObjHandle>,
    distributions: [Option<ObjHandle>; 2],
    methods: HashMap<i32, reflected_factory::Method>,
    services: service_loader::Services,
    class_loaders: class_loading::Loaders,
    initialization_failures: HashMap<String, ClassLoadError>,
    logging: java_logging::Logging,
    logger_identity: logger_identity::Loggers,
    logging_markers: logging_markers::Markers,
}

#[derive(Clone)]
enum CollectorKind {
    ToList,
    ToSet,
    Joining {
        delimiter: String,
        prefix: String,
        suffix: String,
    },
    Counting,
}

#[derive(Clone)]
struct DeferredRegisterData {
    namespace: String,
    registry: String,
    entries: Vec<ObjHandle>,
}

#[derive(Clone)]
struct DeferredHolderData {
    namespace: String,
    path: String,
    registry: String,
    supplier: Option<JValue>,
    value: Option<JValue>,
    bound: bool,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct ResourceKeyData {
    registry: String,
    namespace: String,
    path: String,
}

#[derive(Default)]
struct RegistryData {
    id: String,
    key: Option<JValue>,
    sync: bool,
    // Java uses reference identity for the reverse lookup.
    by_value: HashMap<i32, String>,
    entries: HashMap<String, JValue>,
    order: Vec<String>,
    holders: registry_holders::Holders,
}

#[derive(Clone)]
struct BlockStateData {
    block: JValue,
    air: bool,
    props: Vec<(String, JValue, JValue)>,
}

#[derive(Default)]
struct LevelData {
    client_side: bool,
    blocks: HashMap<(i32, i32, i32), JValue>,
    block_entities: HashMap<(i32, i32, i32), JValue>,
    entities: Vec<JValue>,
    game_time: i64,
    day_time: i64,
    loaded_chunks: HashSet<(i32, i32)>,
}

#[derive(Default)]
struct ByteBufState {
    data: Vec<u8>,
    cursor: usize,
}

impl ByteBufState {
    fn write_varint(&mut self, value: i32) {
        let mut remaining = value as u32;
        loop {
            if remaining & !0x7F == 0 {
                self.data.push(remaining as u8);
                break;
            }
            self.data.push(((remaining & 0x7F) | 0x80) as u8);
            remaining >>= 7;
        }
    }

    fn read_varint(&mut self) -> Result<i32, String> {
        let mut result: u32 = 0;
        let mut shift = 0_u32;
        loop {
            let byte = *self
                .data
                .get(self.cursor)
                .ok_or_else(|| "VarInt read past end of buffer".to_owned())?;
            self.cursor += 1;
            result |= u32::from(byte & 0x7F) << shift;
            if byte & 0x80 == 0 {
                return Ok(result as i32);
            }
            shift += 7;
            if shift >= 35 {
                return Err("VarInt too long".to_owned());
            }
        }
    }

    fn read_exact(&mut self, count: usize) -> Result<Vec<u8>, String> {
        let end = self
            .cursor
            .checked_add(count)
            .ok_or_else(|| "buffer cursor overflow".to_owned())?;
        let slice = self
            .data
            .get(self.cursor..end)
            .ok_or_else(|| {
                format!(
                    "read {count} bytes at cursor {} past end {}",
                    self.cursor,
                    self.data.len()
                )
            })?;
        self.cursor = end;
        Ok(slice.to_vec())
    }

    fn read_u8(&mut self) -> Result<u8, String> {
        Ok(self.read_exact(1)?[0])
    }

    fn write_varlong(&mut self, value: i64) {
        let mut remaining = value as u64;
        loop {
            if remaining & !0x7F == 0 {
                self.data.push(remaining as u8);
                break;
            }
            self.data.push(((remaining & 0x7F) | 0x80) as u8);
            remaining >>= 7;
        }
    }

    fn read_varlong(&mut self) -> Result<i64, String> {
        let mut result: u64 = 0;
        let mut shift = 0_u32;
        loop {
            let byte = self.read_u8()?;
            result |= u64::from(byte & 0x7F) << shift;
            if byte & 0x80 == 0 {
                return Ok(result as i64);
            }
            shift += 7;
            if shift >= 70 {
                return Err("VarLong too long".to_owned());
            }
        }
    }

    fn write_utf(&mut self, text: &str) {
        let bytes = text.as_bytes();
        self.write_varint(bytes.len() as i32);
        self.data.extend_from_slice(bytes);
    }

    fn read_utf(&mut self) -> Result<String, String> {
        let len = self.read_varint()?.max(0) as usize;
        let bytes = self.read_exact(len)?;
        String::from_utf8(bytes).map_err(|err| format!("bad utf8: {err}"))
    }
}

#[derive(Clone, Debug)]
enum NbtTag {
    End,
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<i8>),
    String(String),
    List(Vec<JValue>),
    Compound(HashMap<String, JValue>),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

impl NbtTag {
    fn type_id(&self) -> i8 {
        match self {
            NbtTag::End => 0,
            NbtTag::Byte(_) => 1,
            NbtTag::Short(_) => 2,
            NbtTag::Int(_) => 3,
            NbtTag::Long(_) => 4,
            NbtTag::Float(_) => 5,
            NbtTag::Double(_) => 6,
            NbtTag::ByteArray(_) => 7,
            NbtTag::String(_) => 8,
            NbtTag::List(_) => 9,
            NbtTag::Compound(_) => 10,
            NbtTag::IntArray(_) => 11,
            NbtTag::LongArray(_) => 12,
        }
    }

}

#[derive(Clone, Default)]
struct EnergyData {
    energy: i32,
    capacity: i32,
    max_receive: i32,
    max_extract: i32,
    can_receive: bool,
    can_extract: bool,
}

#[derive(Clone)]
enum CodecData {
    Primitive(String),
}

#[derive(Clone)]
enum StreamCodecData {
    Primitive(String),
    Of {
        writer: JValue,
        reader: JValue,
    },
    StreamOf {
        encoder: JValue,
        decoder: JValue,
        member: bool,
    },
    Composite {
        parts: Vec<(i32, JValue)>,
        ctor: JValue,
    },
    Map {
        inner: i32,
        decode: JValue,
        encode: JValue,
    },
    MapOf {
        key_codec: i32,
        value_codec: i32,
        _factory: JValue,
    },
    Collection {
        inner: i32,
        factory: Option<JValue>,
    },
    Optional {
        inner: i32,
    },
    FromCodec(i32),
    Unit(JValue),
    Applied {
        inner: i32,
        _operation: JValue,
    },
}

type ShimResult = Result<Option<JValue>, String>;

fn lock(state: &Arc<Mutex<ShimState>>) -> MutexGuard<'_, ShimState> {
    state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn is_null_value(value: JValue) -> bool {
    matches!(value, JValue::Null) || matches!(value, JValue::Ref(handle) if handle.is_null())
}

fn recv_handle(args: &[JValue]) -> Result<ObjHandle, String> {
    args.first()
        .and_then(|value| value.as_ref())
        .filter(|handle| !handle.is_null())
        .ok_or_else(|| "missing receiver".to_owned())
}

fn i32_arg(args: &[JValue], index: usize) -> Result<i32, String> {
    match args.get(index) {
        Some(JValue::I32(value)) => Ok(*value),
        Some(JValue::I64(value)) => Ok(*value as i32),
        slot => Err(format!("arg {index} not i32: {slot:?}")),
    }
}

fn i64_arg(args: &[JValue], index: usize) -> Result<i64, String> {
    match args.get(index) {
        Some(JValue::I64(value)) => Ok(*value),
        Some(JValue::I32(value)) => Ok(i64::from(*value)),
        slot => Err(format!("arg {index} not i64: {slot:?}")),
    }
}

fn heap_string(rt: &McRuntime, value: JValue) -> Option<String> {
    let handle = value.as_ref()?;
    rt.heap.java_string(handle).ok().map(ToOwned::to_owned)
}

fn str_arg(rt: &McRuntime, args: &[JValue], index: usize) -> Result<String, String> {
    let value = args
        .get(index)
        .copied()
        .ok_or_else(|| format!("arg {index} missing"))?;
    heap_string(rt, value).ok_or_else(|| format!("arg {index} not a string: {value:?}"))
}

fn format_f64(value: f64) -> String {
    if value.is_nan() {
        "NaN".to_owned()
    } else if value.is_infinite() {
        if value > 0.0 {
            "Infinity".to_owned()
        } else {
            "-Infinity".to_owned()
        }
    } else if value.fract() == 0.0 && value.abs() < 1.0e15 {
        format!("{value:.1}")
    } else {
        format!("{value}")
    }
}

fn format_integer_arg(state: &ShimState, value: JValue) -> Option<i64> {
    match value {
        JValue::I32(v) => Some(i64::from(v)),
        JValue::I64(v) => Some(v),
        JValue::F64(v) => Some(v as i64),
        JValue::Ref(handle) => state
            .boxed
            .get(&handle.0)
            .and_then(|inner| format_integer_arg(state, *inner)),
        JValue::Null => None,
    }
}

fn format_float_arg(state: &ShimState, value: JValue) -> Option<f64> {
    match value {
        JValue::I32(v) => Some(f64::from(v)),
        JValue::I64(v) => Some(v as f64),
        JValue::F64(v) => Some(v),
        JValue::Ref(handle) => state
            .boxed
            .get(&handle.0)
            .and_then(|inner| format_float_arg(state, *inner)),
        JValue::Null => None,
    }
}

fn group_decimal_integer(text: &str) -> String {
    let (sign, body) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text),
    };
    let (integer, fraction) = body.split_once('.').unwrap_or((body, ""));
    let mut grouped = String::new();
    for (index, ch) in integer.chars().rev().enumerate() {
        if index > 0 && index % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    let integer: String = grouped.chars().rev().collect();
    if fraction.is_empty() {
        format!("{sign}{integer}")
    } else {
        format!("{sign}{integer}.{fraction}")
    }
}

fn pad_formatted(text: String, width: usize, left: bool, zero: bool) -> String {
    let len = text.chars().count();
    if width <= len {
        return text;
    }
    let pad = width - len;
    if left {
        format!("{text}{}", " ".repeat(pad))
    } else if zero {
        if let Some(rest) = text.strip_prefix('-') {
            format!("-{}{rest}", "0".repeat(pad))
        } else if let Some(rest) = text.strip_prefix('+') {
            format!("+{}{rest}", "0".repeat(pad))
        } else {
            format!("{}{text}", "0".repeat(pad))
        }
    } else {
        format!("{}{text}", " ".repeat(pad))
    }
}

fn java_string_format(
    rt: &McRuntime,
    state: &ShimState,
    format: &str,
    args: &[JValue],
) -> Result<String, String> {
    let mut chars = format.chars().peekable();
    let mut out = String::new();
    let mut arg_index = 0_usize;
    while let Some(ch) = chars.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        match chars.peek().copied() {
            Some('%') => {
                chars.next();
                out.push('%');
                continue;
            }
            Some('n') => {
                chars.next();
                out.push('\n');
                continue;
            }
            None => return Err("incomplete format specifier".to_owned()),
            _ => {}
        }
        let mut flags = String::new();
        while let Some(flag) = chars.peek().copied() {
            if matches!(flag, '-' | '+' | ' ' | '0' | ',' | '(' | '#') {
                flags.push(flag);
                chars.next();
            } else {
                break;
            }
        }
        let mut width_text = String::new();
        while let Some(digit) = chars.peek().copied() {
            if digit.is_ascii_digit() {
                width_text.push(digit);
                chars.next();
            } else {
                break;
            }
        }
        let width: usize = width_text.parse().unwrap_or(0);
        let mut precision: Option<usize> = None;
        if chars.peek() == Some(&'.') {
            chars.next();
            let mut precision_text = String::new();
            while let Some(digit) = chars.peek().copied() {
                if digit.is_ascii_digit() {
                    precision_text.push(digit);
                    chars.next();
                } else {
                    break;
                }
            }
            precision = Some(precision_text.parse().unwrap_or(0));
        }
        let conversion = chars
            .next()
            .ok_or_else(|| "incomplete format specifier".to_owned())?;
        let value = args.get(arg_index).copied().unwrap_or(JValue::Null);
        arg_index += 1;
        let left = flags.contains('-');
        let zero = flags.contains('0');
        let formatted = match conversion {
            's' | 'S' => {
                let mut text = stringify(rt, state, value);
                if let Some(limit) = precision {
                    text = text.chars().take(limit).collect();
                }
                if conversion == 'S' {
                    text.to_uppercase()
                } else {
                    text
                }
            }
            'd' => {
                let integer = format_integer_arg(state, value)
                    .ok_or_else(|| format!("%d argument is not integral: {value:?}"))?;
                if flags.contains('+') && integer >= 0 {
                    format!("+{integer}")
                } else if flags.contains(' ') && integer >= 0 {
                    format!(" {integer}")
                } else {
                    integer.to_string()
                }
            }
            'f' => {
                let float = format_float_arg(state, value)
                    .ok_or_else(|| format!("%f argument is not numeric: {value:?}"))?;
                let digits = precision.unwrap_or(6);
                let mut text = format!("{float:.digits$}");
                if flags.contains(',') {
                    text = group_decimal_integer(&text);
                }
                if flags.contains('+') && !text.starts_with('-') {
                    text.insert(0, '+');
                } else if flags.contains(' ') && !text.starts_with('-') {
                    text.insert(0, ' ');
                }
                text
            }
            'x' | 'X' => {
                let integer = format_integer_arg(state, value)
                    .ok_or_else(|| format!("%x argument is not integral: {value:?}"))?;
                let text = if integer < 0 {
                    format!("{:x}", integer as u64)
                } else {
                    format!("{integer:x}")
                };
                if conversion == 'X' {
                    text.to_uppercase()
                } else {
                    text
                }
            }
            'b' | 'B' => {
                let truth = match value {
                    JValue::Null => false,
                    JValue::Ref(handle) => match state.boxed.get(&handle.0) {
                        Some(JValue::I32(v)) => *v != 0,
                        Some(_) => true,
                        None => true,
                    },
                    _ => true,
                };
                let text = if truth { "true" } else { "false" };
                if conversion == 'B' {
                    text.to_uppercase()
                } else {
                    text.to_owned()
                }
            }
            'c' | 'C' => {
                let code = format_integer_arg(state, value).unwrap_or(-1);
                let text = if code >= 0 {
                    char::from_u32(code as u32)
                        .unwrap_or('\u{fffd}')
                        .to_string()
                } else {
                    stringify(rt, state, value)
                        .chars()
                        .next()
                        .unwrap_or('\u{fffd}')
                        .to_string()
                };
                if conversion == 'C' {
                    text.to_uppercase()
                } else {
                    text
                }
            }
            other => {
                return Err(format!("unsupported format conversion %{other}"));
            }
        };
        out.push_str(&pad_formatted(formatted, width, left, zero));
    }
    Ok(out)
}

/// Exact Java `String.hashCode` over UTF-16 code units.
fn java_hash(text: &str) -> i32 {
    let mut hash: i32 = 0;
    for unit in text.encode_utf16() {
        hash = hash.wrapping_mul(31).wrapping_add(i32::from(unit));
    }
    hash
}

fn pos_of(rt: &McRuntime, state: &ShimState, handle: ObjHandle) -> Option<(i32, i32, i32)> {
    if let Some(coords) = state.block_positions.get(&handle.0) {
        return Some(*coords);
    }
    let x = rt.heap.get_field(handle, 0).ok()?.as_i32()?;
    let y = rt.heap.get_field(handle, 1).ok()?.as_i32()?;
    let z = rt.heap.get_field(handle, 2).ok()?.as_i32()?;
    Some((x, y, z))
}

fn stringify(rt: &McRuntime, state: &ShimState, value: JValue) -> String {
    match value {
        JValue::Null => "null".to_owned(),
        JValue::I32(int_value) => int_value.to_string(),
        JValue::I64(long_value) => long_value.to_string(),
        JValue::F64(float_value) => format_f64(float_value),
        JValue::Ref(handle) => {
            if let Some(text) = heap_string(rt, value) {
                return text;
            }
            if let Some(text) = state.builders.get(&handle.0) {
                return String::from_utf16_lossy(text);
            }
            if let Some((ns, path)) = state.locations.get(&handle.0) {
                return format!("{ns}:{path}");
            }
            if let Some(inner) = state.boxed.get(&handle.0) {
                return stringify(rt, state, *inner);
            }
            if let Some((x, y, z)) = pos_of(rt, state, handle) {
                return format!("BlockPos{{x={x}, y={y}, z={z}}}");
            }
            if let Some(Some(inner)) = state.optionals.get(&handle.0) {
                return format!("Optional[{}]", stringify(rt, state, *inner));
            }
            if let Some((name, _)) = state.enums.get(&handle.0) {
                return name.clone();
            }
            if let Some((name, _, _, _, _)) = state.directions.get(&handle.0) {
                return name.clone();
            }
            if let Some(text) = state.components.get(&handle.0) {
                return text.clone();
            }
            if let Some((_, message)) = state.exceptions.get(&handle.0) {
                return message.clone();
            }
            format!("object#{}", handle.0)
        }
    }
}

fn values_equal(rt: &McRuntime, state: &ShimState, lhs: JValue, rhs: JValue) -> bool {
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
                (state.boxed.get(&a.0), state.boxed.get(&b.0))
            {
                return values_equal(rt, state, *inner_a, *inner_b);
            }
            if let (Some(loc_a), Some(loc_b)) =
                (state.locations.get(&a.0), state.locations.get(&b.0))
            {
                return loc_a == loc_b;
            }
            if let (Some(pos_a), Some(pos_b)) = (pos_of(rt, state, a), pos_of(rt, state, b)) {
                return pos_a == pos_b;
            }
            if state.enums.contains_key(&a.0) && state.enums.contains_key(&b.0) {
                // Identical handles already returned true. Distinct enum
                // classes can have the same constant name and ordinal.
                return false;
            }
            if let (Some(da), Some(db)) = (state.directions.get(&a.0), state.directions.get(&b.0)) {
                return da.0 == db.0;
            }
            if let (Some(ca), Some(cb)) = (state.components.get(&a.0), state.components.get(&b.0)) {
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

fn hash_of(rt: &McRuntime, state: &ShimState, value: JValue) -> i32 {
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
            if let Some(inner) = state.boxed.get(&handle.0) {
                return hash_of(rt, state, *inner);
            }
            if let Some((x, y, z)) = pos_of(rt, state, handle) {
                return block_pos_hash(x, y, z);
            }
            if let Some((ns, path)) = state.locations.get(&handle.0) {
                return java_hash(&format!("{ns}:{path}"));
            }
            if let Some((name, ordinal)) = state.enums.get(&handle.0) {
                return java_hash(name).wrapping_add(*ordinal);
            }
            if let Some((name, _, _, _, _)) = state.directions.get(&handle.0) {
                return java_hash(name);
            }
            if let Some(text) = state.components.get(&handle.0) {
                return java_hash(text);
            }
            handle.0
        }
    }
}

fn block_pos_hash(x: i32, y: i32, z: i32) -> i32 {
    let mut hash = x;
    hash = hash.wrapping_mul(31).wrapping_add(y);
    hash.wrapping_mul(31).wrapping_add(z)
}

fn string_key(text: &str) -> String {
    format!("s:{text}")
}

fn key_of(rt: &McRuntime, state: &ShimState, value: JValue) -> String {
    match value {
        JValue::Null => "n:".to_owned(),
        JValue::I32(int_value) => format!("i:{int_value}"),
        JValue::I64(long_value) => format!("l:{long_value}"),
        JValue::F64(float_value) => format!("f:{}", float_value.to_bits()),
        JValue::Ref(handle) => {
            if let Some(text) = heap_string(rt, value) {
                return string_key(&text);
            }
            if let Some(inner) = state.boxed.get(&handle.0) {
                return key_of(rt, state, *inner);
            }
            if let Some((ns, path)) = state.locations.get(&handle.0) {
                return format!("rl:{ns}:{path}");
            }
            if let Some((x, y, z)) = pos_of(rt, state, handle) {
                return format!("bp:{x},{y},{z}");
            }
            if let Some((name, ordinal)) = state.enums.get(&handle.0) {
                return format!("en:{name}:{ordinal}");
            }
            if let Some((name, _, _, _, _)) = state.directions.get(&handle.0) {
                return format!("dir:{name}");
            }
            if let Some(text) = state.components.get(&handle.0) {
                return format!("comp:{text}");
            }
            format!("r:{}", handle.0)
        }
    }
}

/// Mirrors a value into a heap field slot on a best-effort basis:
/// handles that are not heap instances keep their authoritative
/// state in [`ShimState`] instead.
fn mirror_field(rt: &mut McRuntime, handle: ObjHandle, slot: usize, value: JValue) {
    if rt.heap.set_field(handle, slot, value).is_err() {
        // State map remains authoritative for this handle.
    }
}

fn air_item(rt: &mut McRuntime, state: &mut ShimState) -> JValue {
    let handle = *state.air_item.get_or_insert_with(|| rt.heap.alloc_instance(SHIM_CLASS_ITEM, 0));
    state.data_components.entry(handle.0).or_insert_with(|| "item:AIR".to_owned());
    JValue::Ref(handle)
}

fn stack_item(rt: &mut McRuntime, state: &mut ShimState, handle: ObjHandle) -> JValue {
    if item_count(rt, state, handle) == 0 {
        return air_item(rt, state);
    }
    state.item_ids.get(&handle.0).copied().unwrap_or(JValue::Null)
}

fn item_count(rt: &McRuntime, state: &ShimState, handle: ObjHandle) -> i32 {
    if state.empty_stack == Some(handle)
        || state.air_item.is_some_and(|air| state.item_ids.get(&handle.0) == Some(&JValue::Ref(air)))
    {
        return 0;
    }
    if let Some(count) = state.item_stacks.get(&handle.0) {
        return (*count).max(0);
    }
    rt.heap
        .get_field(handle, 1)
        .ok()
        .and_then(|value| value.as_i32())
        .unwrap_or(0)
}

fn set_item_count(rt: &mut McRuntime, state: &mut ShimState, handle: ObjHandle, count: i32) {
    // Inventory limits constrain insertion. ItemStack itself stores the raw Java int.
    state.item_stacks.insert(handle.0, count);
    mirror_field(rt, handle, 1, JValue::I32(count));
}

fn alloc_block_pos(
    rt: &mut McRuntime,
    state: &mut ShimState,
    coords: (i32, i32, i32),
) -> ObjHandle {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_BLOCK_POS, 3);
    state.block_positions.insert(handle.0, coords);
    mirror_field(rt, handle, 0, JValue::I32(coords.0));
    mirror_field(rt, handle, 1, JValue::I32(coords.1));
    mirror_field(rt, handle, 2, JValue::I32(coords.2));
    handle
}

// FileSystem obtains its separators and working directory through getProperties,
// while mods often call getProperty directly. Both read one per-loader snapshot.
fn system_properties(loader: &ModClassLoader, st: &mut ShimState, rt: &mut McRuntime) -> Result<ObjHandle, String> {
    if let Some(handle) = st.system_properties {
        return Ok(handle);
    }
    let mut values = HashMap::new();
    for (key, value) in platform_properties::snapshot(loader.java_home())? {
        values.insert(string_key(key), JValue::Ref(rt.heap.alloc_string(value)));
    }
    let handle = rt.heap.alloc_instance(crate::heap::CLASS_HASH_MAP, 0);
    // The JDK keeps a private startup copy even when code changes System
    // properties before the first lazy VM access.
    let saved = rt.heap.alloc_instance(crate::heap::CLASS_HASH_MAP, 0);
    st.maps.insert(saved.0, values.clone());
    st.boot_properties = Some(saved);
    st.maps.insert(handle.0, values);
    st.system_properties = Some(handle);
    Ok(handle)
}

fn distribution(st: &mut ShimState, rt: &mut McRuntime, ordinal: usize) -> JValue {
    let handle = *st.distributions[ordinal].get_or_insert_with(|| {
        rt.heap.alloc_instance(crate::classloader::SHIM_CLASS_DIST, 0)
    });
    st.enums.entry(handle.0).or_insert_with(|| {
        (["CLIENT", "DEDICATED_SERVER"][ordinal].to_owned(), ordinal as i32)
    });
    JValue::Ref(handle)
}

fn parse_location(text: &str) -> (String, String) {
    let (ns, path) = text.split_once(':').unwrap_or(("minecraft", text));
    (if ns.is_empty() { "minecraft" } else { ns }.to_owned(), path.to_owned())
}

fn valid_location(ns: &str, path: &str) -> bool {
    let valid = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'-');
    ns.bytes().all(valid) && path.bytes().all(|c| c == b'/' || valid(c))
}

fn alloc_location(
    rt: &mut McRuntime,
    state: &mut ShimState,
    namespace: String,
    path: String,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_RESOURCE_LOCATION, 2);
    state.locations.insert(handle.0, (namespace, path));
    JValue::Ref(handle)
}

fn alloc_optional(
    rt: &mut McRuntime,
    state: &mut ShimState,
    value: Option<JValue>,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_OPTIONAL, 1);
    state.optionals.insert(handle.0, value);
    JValue::Ref(handle)
}

// Both the no-loader native bridge and getstatic must see the same objects.
fn boolean_constant(rt: &mut McRuntime, state: &mut ShimState, value: bool) -> JValue {
    let slot = usize::from(value);
    if let Some(existing) = state.boolean_constants[slot] {
        return existing;
    }
    let boxed = alloc_boxed(rt, state, SHIM_CLASS_BOOLEAN, JValue::I32(i32::from(value)));
    state.boolean_constants[slot] = Some(boxed);
    boxed
}

fn alloc_boxed(
    rt: &mut McRuntime,
    state: &mut ShimState,
    class_id: crate::heap::ClassId,
    inner: JValue,
) -> JValue {
    let handle = rt.heap.alloc_instance(class_id, 1);
    state.boxed.insert(handle.0, inner);
    mirror_field(rt, handle, 0, inner);
    JValue::Ref(handle)
}

const DIRECTIONS: [(&str, i32, i32, i32, i32, &str); 6] = [
    ("down", 0, -1, 0, 0, "up"),
    ("up", 0, 1, 0, 1, "down"),
    ("north", 0, 0, -1, 2, "south"),
    ("south", 0, 0, 1, 3, "north"),
    ("west", -1, 0, 0, 4, "east"),
    ("east", 1, 0, 0, 5, "west"),
];

fn alloc_direction(rt: &mut McRuntime, state: &mut ShimState, name: &str) -> JValue {
    let entry = DIRECTIONS
        .iter()
        .find(|entry| entry.0 == name)
        .copied()
        .unwrap_or(DIRECTIONS[2]);
    let handle = rt.heap.alloc_instance(SHIM_CLASS_DIRECTION, 2);
    let label = rt.heap.alloc_string(entry.0.to_owned());
    mirror_field(rt, handle, 1, JValue::Ref(label));
    state
        .directions
        .insert(handle.0, (entry.0.to_owned(), entry.1, entry.2, entry.3, entry.4));
    mirror_field(rt, handle, 0, JValue::I32(entry.4));
    JValue::Ref(handle)
}

fn direction_of(state: &ShimState, handle: ObjHandle) -> Option<(String, i32, i32, i32, i32)> {
    state.directions.get(&handle.0).cloned()
}

fn component_style(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    handle: ObjHandle,
) -> Result<JValue, ClassLoadError> {
    if rt.heap.class_id_of(handle) != Some(SHIM_CLASS_COMPONENT) {
        return Err("expected a lightweight text component".to_owned().into());
    }
    // Explicit setStyle(null) is distinguishable from an untouched component.
    if let Some(style) = lock(state).object_props.get(&handle.0).and_then(|p| p.get("style")).copied() {
        return Ok(style);
    }
    const STYLE: &str = "net/minecraft/network/chat/Style";
    loader.ensure_initialized(STYLE, rt)?;
    loader.get_static(STYLE, "EMPTY").filter(|v| !is_null_value(*v))
        .ok_or_else(|| ClassLoadError::FieldNotFound(format!("{STYLE}.EMPTY")))
}

fn alloc_component(rt: &mut McRuntime, text: String, state: &mut ShimState) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_COMPONENT, 1);
    state.components.insert(handle.0, text);
    JValue::Ref(handle)
}

fn alloc_object_array(rt: &mut McRuntime, elements: &[JValue]) -> JValue {
    let handle = rt
        .heap
        .alloc_instance(SHIM_CLASS_OBJECT_ARRAY, elements.len());
    for (slot, value) in elements.iter().enumerate() {
        mirror_field(rt, handle, slot, *value);
    }
    JValue::Ref(handle)
}

fn array_len_of(rt: &McRuntime, handle: ObjHandle) -> Option<usize> {
    if let Ok(crate::heap::HeapObject::Instance { fields, .. }) = rt.heap.object(handle) {
        return Some(fields.len());
    }
    rt.heap.int_array_len(handle).ok()
}

fn array_elem_of(rt: &McRuntime, handle: ObjHandle, index: usize) -> Option<JValue> {
    if let Ok(value) = rt.heap.get_field(handle, index) {
        return Some(value);
    }
    rt.heap.int_array_get(handle, index).ok().map(JValue::I32)
}

fn exception_message_arg(rt: &McRuntime, args: &[JValue], index: usize) -> String {
    if args.len() <= index {
        return String::new();
    }
    heap_string(rt, args[index]).unwrap_or_default()
}

fn boxed_inner(
    rt: &McRuntime,
    state: &ShimState,
    value: JValue,
) -> Result<JValue, String> {
    match value {
        JValue::I32(_) | JValue::I64(_) => Ok(value),
        JValue::Ref(handle) => {
            if let Some(inner) = state.boxed.get(&handle.0) {
                return Ok(*inner);
            }
            rt.heap
                .get_field(handle, 0)
                .map_err(|err| format!("boxed field: {err:?}"))
        }
        other => Err(format!("not a boxed value: {other:?}")),
    }
}

// ---------- shim pack #4 helpers: NBT, UUID, collections, math ----------

fn nbt_class_id(tag: &NbtTag) -> ClassId {
    match tag {
        NbtTag::End => SHIM_CLASS_TAG,
        NbtTag::Byte(_) => SHIM_CLASS_BYTE_TAG,
        NbtTag::Short(_) => SHIM_CLASS_SHORT_TAG,
        NbtTag::Int(_) => SHIM_CLASS_INT_TAG,
        NbtTag::Long(_) => SHIM_CLASS_LONG_TAG,
        NbtTag::Float(_) => SHIM_CLASS_FLOAT_TAG,
        NbtTag::Double(_) => SHIM_CLASS_DOUBLE_TAG,
        NbtTag::ByteArray(_) => SHIM_CLASS_BYTE_ARRAY_TAG,
        NbtTag::String(_) => SHIM_CLASS_STRING_TAG,
        NbtTag::List(_) => SHIM_CLASS_LIST_TAG,
        NbtTag::Compound(_) => SHIM_CLASS_COMPOUND_TAG,
        NbtTag::IntArray(_) => SHIM_CLASS_INT_ARRAY_TAG,
        NbtTag::LongArray(_) => SHIM_CLASS_LONG_ARRAY_TAG,
    }
}

fn alloc_nbt_tag(rt: &mut McRuntime, state: &mut ShimState, tag: NbtTag) -> JValue {
    let handle = rt.heap.alloc_instance(nbt_class_id(&tag), 0);
    state.nbt_tags.insert(handle.0, tag);
    JValue::Ref(handle)
}

fn alloc_nbt_compound(rt: &mut McRuntime, state: &mut ShimState) -> JValue {
    alloc_nbt_tag(rt, state, NbtTag::Compound(HashMap::new()))
}

fn alloc_nbt_list(rt: &mut McRuntime, state: &mut ShimState, items: Vec<JValue>) -> JValue {
    alloc_nbt_tag(rt, state, NbtTag::List(items))
}

fn nbt_wrap_value(rt: &mut McRuntime, state: &mut ShimState, value: JValue) -> JValue {
    if let Some(handle) = value.as_ref()
        && state.nbt_tags.contains_key(&handle.0)
    {
        return value;
    }
    if let Some(text) = heap_string(rt, value) {
        return alloc_nbt_tag(rt, state, NbtTag::String(text));
    }
    match value {
        JValue::I32(v) => alloc_nbt_tag(rt, state, NbtTag::Int(v)),
        JValue::I64(v) => alloc_nbt_tag(rt, state, NbtTag::Long(v)),
        JValue::F64(v) => alloc_nbt_tag(rt, state, NbtTag::Double(v)),
        JValue::Null => JValue::Null,
        _ => value,
    }
}

fn nbt_deep_copy(rt: &mut McRuntime, state: &mut ShimState, value: JValue) -> JValue {
    let Some(handle) = value.as_ref() else {
        return value;
    };
    let Some(tag) = state.nbt_tags.get(&handle.0).cloned() else {
        return value;
    };
    match tag {
        NbtTag::Compound(map) => {
            let mut copied = HashMap::with_capacity(map.len());
            for (key, child) in map {
                copied.insert(key, nbt_deep_copy(rt, state, child));
            }
            alloc_nbt_tag(rt, state, NbtTag::Compound(copied))
        }
        NbtTag::List(items) => {
            let copied: Vec<JValue> = items
                .into_iter()
                .map(|item| nbt_deep_copy(rt, state, item))
                .collect();
            alloc_nbt_list(rt, state, copied)
        }
        other => alloc_nbt_tag(rt, state, other),
    }
}

fn nbt_escape_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn nbt_stringify(state: &ShimState, value: JValue) -> String {
    let Some(handle) = value.as_ref() else {
        return "null".to_owned();
    };
    let Some(tag) = state.nbt_tags.get(&handle.0) else {
        return format!("object#{}", handle.0);
    };
    match tag {
        NbtTag::End => "END".to_owned(),
        NbtTag::Byte(v) => format!("{v}b"),
        NbtTag::Short(v) => format!("{v}s"),
        NbtTag::Int(v) => v.to_string(),
        NbtTag::Long(v) => format!("{v}L"),
        NbtTag::Float(v) => format!("{}f", format_f64(f64::from(*v))),
        NbtTag::Double(v) => format!("{}d", format_f64(*v)),
        NbtTag::ByteArray(values) => {
            let parts: Vec<String> = values.iter().map(|v| format!("{v}b")).collect();
            format!("[B;{}]", parts.join(","))
        }
        NbtTag::String(text) => nbt_escape_string(text),
        NbtTag::List(items) => {
            let parts: Vec<String> = items.iter().map(|item| nbt_stringify(state, *item)).collect();
            format!("[{}]", parts.join(","))
        }
        NbtTag::Compound(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .map(|key| format!("{}:{}", key, nbt_stringify(state, map[key])))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        NbtTag::IntArray(values) => {
            let parts: Vec<String> = values.iter().map(i32::to_string).collect();
            format!("[I;{}]", parts.join(","))
        }
        NbtTag::LongArray(values) => {
            let parts: Vec<String> = values.iter().map(|v| format!("{v}L")).collect();
            format!("[L;{}]", parts.join(","))
        }
    }
}

fn nbt_equal(state: &ShimState, lhs: JValue, rhs: JValue) -> bool {
    let Some(lh) = lhs.as_ref() else { return false; };
    let Some(rh) = rhs.as_ref() else { return false; };
    if lh == rh {
        return true;
    }
    let (Some(a), Some(b)) = (state.nbt_tags.get(&lh.0), state.nbt_tags.get(&rh.0)) else {
        return false;
    };
    if a.type_id() != b.type_id() {
        return false;
    }
    match (a, b) {
        (NbtTag::Byte(x), NbtTag::Byte(y)) => x == y,
        (NbtTag::Short(x), NbtTag::Short(y)) => x == y,
        (NbtTag::Int(x), NbtTag::Int(y)) => x == y,
        (NbtTag::Long(x), NbtTag::Long(y)) => x == y,
        (NbtTag::Float(x), NbtTag::Float(y)) => x.to_bits() == y.to_bits(),
        (NbtTag::Double(x), NbtTag::Double(y)) => x.to_bits() == y.to_bits(),
        (NbtTag::String(x), NbtTag::String(y)) => x == y,
        (NbtTag::IntArray(x), NbtTag::IntArray(y)) => x == y,
        (NbtTag::LongArray(x), NbtTag::LongArray(y)) => x == y,
        (NbtTag::ByteArray(x), NbtTag::ByteArray(y)) => x == y,
        _ => nbt_stringify(state, lhs) == nbt_stringify(state, rhs),
    }
}

#[derive(Clone, Debug)]
enum ParsedNbt {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    String(String),
    List(Vec<ParsedNbt>),
    Compound(Vec<(String, ParsedNbt)>),
    ByteArray(Vec<i8>),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

struct SnbtParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> SnbtParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Result<ParsedNbt, String> {
        match self.peek().ok_or_else(|| "unexpected end of SNBT".to_owned())? {
            b'{' => self.parse_compound(),
            b'[' => self.parse_bracket(),
            b'"' | b'\'' => Ok(ParsedNbt::String(self.parse_quoted()?)),
            _ => self.parse_primitive(),
        }
    }

    fn parse_quoted(&mut self) -> Result<String, String> {
        self.skip_ws();
        let quote = self.bytes.get(self.pos).copied().unwrap_or(b'"');
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let byte = self.bytes[self.pos];
            self.pos += 1;
            if byte == quote {
                return Ok(out);
            }
            if byte == b'\\' && self.pos < self.bytes.len() {
                let escaped = self.bytes[self.pos];
                self.pos += 1;
                match escaped {
                    b'n' => out.push('\n'),
                    b't' => out.push('\t'),
                    b'r' => out.push('\r'),
                    other => out.push(other as char),
                }
            } else {
                out.push(byte as char);
            }
        }
        Err("unterminated SNBT string".to_owned())
    }

    fn parse_key(&mut self) -> Result<String, String> {
        if matches!(self.peek(), Some(b'"') | Some(b'\'')) {
            return self.parse_quoted();
        }
        let start = self.pos;
        while self.pos < self.bytes.len() {
            let byte = self.bytes[self.pos];
            if byte == b':' || byte.is_ascii_whitespace() || byte == b',' || byte == b'}' {
                break;
            }
            self.pos += 1;
        }
        if self.pos == start {
            return Err("empty SNBT key".to_owned());
        }
        Ok(String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned())
    }

    fn parse_compound(&mut self) -> Result<ParsedNbt, String> {
        self.pos += 1;
        let mut entries = Vec::new();
        loop {
            self.skip_ws();
            match self.bytes.get(self.pos).copied() {
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(ParsedNbt::Compound(entries));
                }
                None => return Err("unterminated SNBT compound".to_owned()),
                _ => {}
            }
            let key = self.parse_key()?;
            self.skip_ws();
            if self.bytes.get(self.pos).copied() != Some(b':') {
                return Err(format!("expected ':' after SNBT key {key}"));
            }
            self.pos += 1;
            let value = self.parse_value()?;
            entries.push((key, value));
            self.skip_ws();
            if self.bytes.get(self.pos).copied() == Some(b',') {
                self.pos += 1;
            }
        }
    }

    fn parse_bracket(&mut self) -> Result<ParsedNbt, String> {
        self.pos += 1;
        self.skip_ws();
        if matches!(self.bytes.get(self.pos).copied(), Some(b'B' | b'I' | b'L'))
            && self.bytes.get(self.pos + 1).copied() == Some(b';')
        {
            let kind = self.bytes[self.pos];
            self.pos += 2;
            let mut items = Vec::new();
            loop {
                self.skip_ws();
                if self.bytes.get(self.pos).copied() == Some(b']') {
                    self.pos += 1;
                    break;
                }
                let parsed = self.parse_primitive()?;
                items.push(parsed);
                self.skip_ws();
                if self.bytes.get(self.pos).copied() == Some(b',') {
                    self.pos += 1;
                }
            }
            return match kind {
                b'B' => Ok(ParsedNbt::ByteArray(
                    items
                        .into_iter()
                        .map(|item| match item {
                            ParsedNbt::Byte(v) => v,
                            ParsedNbt::Int(v) => v as i8,
                            _ => 0,
                        })
                        .collect(),
                )),
                b'I' => Ok(ParsedNbt::IntArray(
                    items
                        .into_iter()
                        .map(|item| match item {
                            ParsedNbt::Int(v) => v,
                            _ => 0,
                        })
                        .collect(),
                )),
                _ => Ok(ParsedNbt::LongArray(
                    items
                        .into_iter()
                        .map(|item| match item {
                            ParsedNbt::Long(v) => v,
                            ParsedNbt::Int(v) => i64::from(v),
                            _ => 0,
                        })
                        .collect(),
                )),
            };
        }
        let mut items = Vec::new();
        loop {
            self.skip_ws();
            if self.bytes.get(self.pos).copied() == Some(b']') {
                self.pos += 1;
                return Ok(ParsedNbt::List(items));
            }
            if self.pos >= self.bytes.len() {
                return Err("unterminated SNBT list".to_owned());
            }
            items.push(self.parse_value()?);
            self.skip_ws();
            if self.bytes.get(self.pos).copied() == Some(b',') {
                self.pos += 1;
            }
        }
    }

    fn parse_primitive(&mut self) -> Result<ParsedNbt, String> {
        self.skip_ws();
        let start = self.pos;
        while self.pos < self.bytes.len() {
            let byte = self.bytes[self.pos];
            if byte.is_ascii_whitespace() || matches!(byte, b',' | b']' | b'}' | b':') {
                break;
            }
            self.pos += 1;
        }
        let token = String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned();
        if token.is_empty() {
            return Err("empty SNBT token".to_owned());
        }
        if token == "true" {
            return Ok(ParsedNbt::Byte(1));
        }
        if token == "false" {
            return Ok(ParsedNbt::Byte(0));
        }
        if let Some(rest) = token.strip_suffix('b')
            && let Ok(v) = rest.parse::<i8>() {
                return Ok(ParsedNbt::Byte(v));
            }
        if let Some(rest) = token.strip_suffix('s')
            && let Ok(v) = rest.parse::<i16>() {
                return Ok(ParsedNbt::Short(v));
            }
        if let Some(rest) = token.strip_suffix('L')
            && let Ok(v) = rest.parse::<i64>() {
                return Ok(ParsedNbt::Long(v));
            }
        if let Some(rest) = token.strip_suffix('f')
            && let Ok(v) = rest.parse::<f32>() {
                return Ok(ParsedNbt::Float(v));
            }
        if let Some(rest) = token.strip_suffix('d')
            && let Ok(v) = rest.parse::<f64>() {
                return Ok(ParsedNbt::Double(v));
            }
        if let Ok(v) = token.parse::<i32>() {
            return Ok(ParsedNbt::Int(v));
        }
        if let Ok(v) = token.parse::<f64>() {
            return Ok(ParsedNbt::Double(v));
        }
        Ok(ParsedNbt::String(token))
    }
}

fn parsed_to_nbt(rt: &mut McRuntime, state: &mut ShimState, parsed: &ParsedNbt) -> JValue {
    match parsed {
        ParsedNbt::Byte(v) => alloc_nbt_tag(rt, state, NbtTag::Byte(*v)),
        ParsedNbt::Short(v) => alloc_nbt_tag(rt, state, NbtTag::Short(*v)),
        ParsedNbt::Int(v) => alloc_nbt_tag(rt, state, NbtTag::Int(*v)),
        ParsedNbt::Long(v) => alloc_nbt_tag(rt, state, NbtTag::Long(*v)),
        ParsedNbt::Float(v) => alloc_nbt_tag(rt, state, NbtTag::Float(*v)),
        ParsedNbt::Double(v) => alloc_nbt_tag(rt, state, NbtTag::Double(*v)),
        ParsedNbt::String(v) => alloc_nbt_tag(rt, state, NbtTag::String(v.clone())),
        ParsedNbt::ByteArray(v) => alloc_nbt_tag(rt, state, NbtTag::ByteArray(v.clone())),
        ParsedNbt::IntArray(v) => alloc_nbt_tag(rt, state, NbtTag::IntArray(v.clone())),
        ParsedNbt::LongArray(v) => alloc_nbt_tag(rt, state, NbtTag::LongArray(v.clone())),
        ParsedNbt::List(items) => {
            let children: Vec<JValue> = items
                .iter()
                .map(|item| parsed_to_nbt(rt, state, item))
                .collect();
            alloc_nbt_list(rt, state, children)
        }
        ParsedNbt::Compound(entries) => {
            let mut map = HashMap::new();
            for (key, value) in entries {
                let child = parsed_to_nbt(rt, state, value);
                map.insert(key.clone(), child);
            }
            alloc_nbt_tag(rt, state, NbtTag::Compound(map))
        }
    }
}

fn alloc_uuid(rt: &mut McRuntime, state: &mut ShimState, msb: i64, lsb: i64) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_UUID, 0);
    state.uuids.insert(handle.0, (msb, lsb));
    JValue::Ref(handle)
}

fn uuid_bits(state: &ShimState, handle: ObjHandle) -> Option<(i64, i64)> {
    state.uuids.get(&handle.0).copied()
}

fn parse_uuid_text(text: &str) -> Result<(i64, i64), String> {
    let hex: String = text.chars().filter(|ch| *ch != '-').collect();
    if hex.len() != 32 {
        return Err(format!("invalid UUID string: {text}"));
    }
    let high = u64::from_str_radix(&hex[..16], 16)
        .map_err(|_| format!("invalid UUID string: {text}"))?;
    let low = u64::from_str_radix(&hex[16..], 16)
        .map_err(|_| format!("invalid UUID string: {text}"))?;
    Ok((high as i64, low as i64))
}

fn uuid_to_string_text(msb: i64, lsb: i64) -> String {
    let high = msb as u64;
    let low = lsb as u64;
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        high >> 32,
        (high >> 16) & 0xFFFF,
        high & 0xFFFF,
        low >> 48,
        low & 0x0000_FFFF_FFFF_FFFF
    )
}

fn next_uuid_bits(state: &mut ShimState) -> (i64, i64) {
    state.uuid_counter = state.uuid_counter.wrapping_add(1);
    let mut seed = state.uuid_counter.wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ 0xA5A5_5A5A_1234_5678;
    seed ^= seed >> 30;
    seed = seed.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    seed ^= seed >> 27;
    seed = seed.wrapping_mul(0x94D0_49BB_1331_11EB);
    seed ^= seed >> 31;
    let high = (seed as i64 & !0xF000_i64) | 0x4000_i64;
    let low = (seed.rotate_left(29) as i64 & !(0xC000_0000_0000_0000_u64 as i64))
        | 0x8000_0000_0000_0000_u64 as i64;
    (high, low)
}

fn object_prop_int(state: &ShimState, handle: ObjHandle, key: &str, default: i32) -> i32 {
    state
        .object_props
        .get(&handle.0)
        .and_then(|props| props.get(key))
        .and_then(|value| value.as_i32())
        .unwrap_or(default)
}

fn object_prop_get(state: &ShimState, handle: ObjHandle, key: &str) -> JValue {
    state
        .object_props
        .get(&handle.0)
        .and_then(|props| props.get(key))
        .copied()
        .unwrap_or(JValue::Null)
}

fn set_object_prop(state: &mut ShimState, handle: ObjHandle, key: &str, value: JValue) {
    state
        .object_props
        .entry(handle.0)
        .or_default()
        .insert(key.to_owned(), value);
}



fn alloc_map_entry(
    rt: &mut McRuntime,
    state: &mut ShimState,
    key: JValue,
    value: JValue,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_MAP_ENTRY, 0);
    state.map_entries.insert(handle.0, (key, value));
    JValue::Ref(handle)
}

fn alloc_immutable_list(
    rt: &mut McRuntime,
    state: &mut ShimState,
    items: Vec<JValue>,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_IMMUTABLE_LIST, 0);
    state.lists.insert(handle.0, items);
    JValue::Ref(handle)
}


fn alloc_immutable_set(
    rt: &mut McRuntime,
    state: &mut ShimState,
    items: Vec<JValue>,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_IMMUTABLE_SET, 0);
    state.sets.insert(handle.0, items);
    JValue::Ref(handle)
}

fn alloc_hash_set(
    rt: &mut McRuntime,
    state: &mut ShimState,
    items: Vec<JValue>,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0);
    state.sets.insert(handle.0, items);
    JValue::Ref(handle)
}

fn f32_arg(args: &[JValue], index: usize) -> Result<f32, String> {
    match args.get(index) {
        Some(JValue::F64(value)) => Ok(*value as f32),
        Some(JValue::I32(value)) => Ok(*value as f32),
        Some(JValue::I64(value)) => Ok(*value as f32),
        slot => Err(format!("arg {index} not float: {slot:?}")),
    }
}

fn f64_arg(args: &[JValue], index: usize) -> Result<f64, String> {
    match args.get(index) {
        Some(JValue::F64(value)) => Ok(*value),
        Some(JValue::I32(value)) => Ok(f64::from(*value)),
        Some(JValue::I64(value)) => Ok(*value as f64),
        slot => Err(format!("arg {index} not double: {slot:?}")),
    }
}

fn bool_arg(args: &[JValue], index: usize) -> bool {
    match args.get(index) {
        Some(JValue::I32(v)) => *v != 0,
        Some(JValue::I64(v)) => *v != 0,
        Some(JValue::F64(v)) => *v != 0.0,
        Some(JValue::Ref(handle)) => !handle.is_null(),
        _ => false,
    }
}

fn set_array_elem(rt: &mut McRuntime, handle: ObjHandle, index: usize, value: JValue) {
    if rt.heap.set_field(handle, index, value).is_ok() {
        return;
    }
    if let Some(int_value) = value.as_i32() {
        let _ = rt.heap.int_array_set(handle, index, int_value);
    }
}

fn default_value_cmp(
    rt: &McRuntime,
    state: &ShimState,
    lhs: JValue,
    rhs: JValue,
) -> std::cmp::Ordering {
    let unbox = |value: JValue| -> JValue {
        if let Some(handle) = value.as_ref()
            && let Some(inner) = state.boxed.get(&handle.0)
        {
            return *inner;
        }
        value
    };
    match (unbox(lhs), unbox(rhs)) {
        (JValue::I32(a), JValue::I32(b)) => a.cmp(&b),
        (JValue::I64(a), JValue::I64(b)) => a.cmp(&b),
        (JValue::I32(a), JValue::I64(b)) => i64::from(a).cmp(&b),
        (JValue::I64(a), JValue::I32(b)) => a.cmp(&i64::from(b)),
        (JValue::F64(a), JValue::F64(b)) => a.total_cmp(&b),
        (JValue::F64(a), JValue::I32(b)) => a.total_cmp(&f64::from(b)),
        (JValue::I32(a), JValue::F64(b)) => f64::from(a).total_cmp(&b),
        (JValue::F64(a), JValue::I64(b)) => a.total_cmp(&(b as f64)),
        (JValue::I64(a), JValue::F64(b)) => (a as f64).total_cmp(&b),
        (a, b) => stringify(rt, state, a).cmp(&stringify(rt, state, b)),
    }
}

fn extract_collection_items(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    source: JValue,
) -> Vec<JValue> {
    let Some(h) = source.as_ref() else {
        return Vec::new();
    };
    {
        let st = lock(state);
        if let Some(items) = st
            .lists
            .get(&h.0)
            .or_else(|| st.sets.get(&h.0))
            .or_else(|| st.containers.get(&h.0))
        {
            return items.clone();
        }
    }
    if let Ok(Some(JValue::Ref(arr))) =
        invoke_object_method(loader, rt, source, "toArray", "()[Ljava/lang/Object;", &[])
        && let Some(len) = array_len_of(rt, arr)
    {
        let mut out = Vec::with_capacity(len);
        for idx in 0..len {
            out.push(array_elem_of(rt, arr, idx).unwrap_or(JValue::Null));
        }
        return out;
    }
    Vec::new()
}

fn sort_values_by_comparator(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    values: &mut [JValue],
    comparator: JValue,
) -> Result<(), String> {
    if values.len() < 2 {
        return Ok(());
    }
    if is_null_value(comparator) {
        let st = lock(state);
        values.sort_by(|a, b| default_value_cmp(rt, &st, *a, *b));
        return Ok(());
    }
    // Stable insertion sort invoking the comparator shim through the loader.
    for i in 1..values.len() {
        let mut j = i;
        while j > 0 {
            let cmp = match invoke_object_method(
                loader,
                rt,
                comparator,
                "compare",
                "(Ljava/lang/Object;Ljava/lang/Object;)I",
                &[values[j - 1], values[j]],
            ) {
                Ok(value) => value.unwrap_or(JValue::I32(0)),
                Err(_) => loader
                    .invoke_static(
                        "java/util/Comparator",
                        "compare",
                        "(Ljava/lang/Object;Ljava/lang/Object;)I",
                        &[comparator, values[j - 1], values[j]],
                        rt,
                    )
                    .map_err(|err| err.to_string())?
                    .unwrap_or(JValue::I32(0)),
            };
            let greater = matches!(cmp, JValue::I32(v) if v > 0);
            if !greater {
                break;
            }
            values.swap(j - 1, j);
            j -= 1;
        }
    }
    Ok(())
}

fn alloc_codec(rt: &mut McRuntime, state: &mut ShimState, data: CodecData) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_CODEC, 0);
    state.codecs.insert(handle.0, data);
    JValue::Ref(handle)
}


fn alloc_stream_codec(
    rt: &mut McRuntime,
    state: &mut ShimState,
    data: StreamCodecData,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_STREAM_CODEC, 0);
    state.stream_codecs.insert(handle.0, data);
    JValue::Ref(handle)
}

fn alloc_data_result_ok(rt: &mut McRuntime, state: &mut ShimState, value: JValue) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_DATA_RESULT, 0);
    state.data_results.insert(handle.0, Some(value));
    JValue::Ref(handle)
}



fn next_random(state: &mut ShimState, handle: i32) -> u64 {
    let mut x = state.random_seed.get(&handle).copied().unwrap_or(0x9E37_79B9_7F4A_7C15);
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    state.random_seed.insert(handle, x);
    x
}

/// SplitMix64 draw for `java.util.Random` seeded state.
fn next_splitmix64(state: &mut ShimState, handle: i32) -> u64 {
    let entry = state
        .random_seed
        .entry(handle)
        .or_insert(0x1234_5678_9ABC_DEF0);
    *entry = entry.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *entry;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn action_name(state: &Arc<Mutex<ShimState>>, handle: Option<ObjHandle>) -> String {
    let Some(handle) = handle else {
        return String::new();
    };
    let st = lock(state);
    if let Some((name, _)) = st.enums.get(&handle.0) {
        return name.clone();
    }
    st.object_props
        .get(&handle.0)
        .and_then(|props| props.get("enum_name"))
        .and_then(|value| value.as_ref())
        .map(|h| h.0.to_string())
        .unwrap_or_default()
}

fn nbt_tag_from_stack(rt: &mut McRuntime, state: &mut ShimState, stack: JValue) -> JValue {
    let Some(handle) = stack.as_ref() else {
        return alloc_nbt_compound(rt, state);
    };
    let count = state.item_stacks.get(&handle.0).copied().unwrap_or(0);
    let damage = state.item_damage.get(&handle.0).copied().unwrap_or(0);
    let item = state.item_ids.get(&handle.0).copied().unwrap_or(JValue::Null);
    let item_name = item
        .as_ref()
        .and_then(|item_handle| state.data_components.get(&item_handle.0).cloned())
        .unwrap_or_else(|| "minecraft:air".to_owned());
    let id_tag = alloc_nbt_tag(rt, state, NbtTag::String(item_name));
    let count_tag = alloc_nbt_tag(rt, state, NbtTag::Int(count));
    let damage_tag = alloc_nbt_tag(rt, state, NbtTag::Int(damage));
    let mut map = HashMap::new();
    map.insert("id".to_owned(), id_tag);
    map.insert("count".to_owned(), count_tag);
    map.insert("Damage".to_owned(), damage_tag);
    let components = state.item_components.get(&handle.0).cloned().unwrap_or_default();
    if !components.is_empty() {
        let mut comp_map = HashMap::new();
        for (key, value) in components {
            let wrapped = nbt_wrap_value(rt, state, value);
            comp_map.insert(key, wrapped);
        }
        let comp_tag = alloc_nbt_tag(rt, state, NbtTag::Compound(comp_map));
        map.insert("components".to_owned(), comp_tag);
    }
    alloc_nbt_tag(rt, state, NbtTag::Compound(map))
}

fn alloc_bare_object(
    rt: &mut McRuntime,
    state: &Arc<Mutex<ShimState>>,
    class_id: ClassId,
) -> ObjHandle {
    let handle = rt.heap.alloc_instance(class_id, 0);
    lock(state).object_props.entry(handle.0).or_default();
    handle
}

fn dedup_values(rt: &McRuntime, state: &ShimState, items: Vec<JValue>) -> Vec<JValue> {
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

fn builtin_supertypes(name: &str) -> &'static [&'static str] {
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

fn resolve_object_class_name(
    loader: &ModClassLoader,
    rt: &McRuntime,
    state: &ShimState,
    handle: ObjHandle,
) -> String {
    if let Some((name, _)) = state.exceptions.get(&handle.0) {
        return name.clone();
    }
    if let Some(name) = loader.class_name_of_handle(handle, rt)
        && name != "java/lang/Object"
    {
        return name;
    }
    if state.lists.contains_key(&handle.0) {
        return "java/util/ArrayList".to_owned();
    }
    if state.sets.contains_key(&handle.0) {
        return "java/util/HashSet".to_owned();
    }
    if state.maps.contains_key(&handle.0) {
        return "java/util/HashMap".to_owned();
    }
    if state.optionals.contains_key(&handle.0) {
        return "java/util/Optional".to_owned();
    }
    if state.builders.contains_key(&handle.0) {
        return "java/lang/StringBuilder".to_owned();
    }
    if state.iterators.contains_key(&handle.0) {
        return "java/util/Iterator".to_owned();
    }
    if state.stream_codecs.contains_key(&handle.0) {
        return "net/minecraft/network/codec/StreamCodec".to_owned();
    }
    if state.locations.contains_key(&handle.0) {
        return "net/minecraft/resources/ResourceLocation".to_owned();
    }
    if state.block_positions.contains_key(&handle.0) {
        return "net/minecraft/core/BlockPos".to_owned();
    }
    if state.components.contains_key(&handle.0) {
        return "net/minecraft/network/chat/Component".to_owned();
    }
    if state.uuids.contains_key(&handle.0) {
        return "java/util/UUID".to_owned();
    }
    loader
        .class_name_of_handle(handle, rt)
        .unwrap_or_else(|| "java/lang/Object".to_owned())
}

fn exception_display(rt: &McRuntime, state: &ShimState, value: JValue) -> String {
    if let Some(handle) = value.as_ref()
        && let Some((class_name, message)) = state.exceptions.get(&handle.0)
    {
        let class_name = class_name.replace('/', ".");
        return if message.is_empty() {
            class_name
        } else {
            format!("{class_name}: {message}")
        };
    }
    stringify(rt, state, value)
}

fn array_values(rt: &McRuntime, handle: ObjHandle) -> Vec<JValue> {
    let len = array_len_of(rt, handle).unwrap_or(0);
    (0..len)
        .filter_map(|index| array_elem_of(rt, handle, index))
        .collect()
}



fn stream_write_primitive(
    buf: &mut ByteBufState,
    kind: &str,
    value: JValue,
) -> Result<(), String> {
    match kind {
        "VAR_INT" => buf.write_varint(value.as_i32().unwrap_or(0)),
        "INT" => buf
            .data
            .extend_from_slice(&value.as_i32().unwrap_or(0).to_be_bytes()),
        "VAR_LONG" => buf.write_varlong(value.as_i64().unwrap_or(0)),
        "LONG" => buf
            .data
            .extend_from_slice(&value.as_i64().unwrap_or(0).to_be_bytes()),
        "BOOL" => buf.data.push(if truthy(value) { 1 } else { 0 }),
        "BYTE" => buf.data.push(value.as_i32().unwrap_or(0) as u8),
        "SHORT" => buf
            .data
            .extend_from_slice(&(value.as_i32().unwrap_or(0) as i16).to_be_bytes()),
        "FLOAT" => {
            let f = match value {
                JValue::F64(v) => v as f32,
                JValue::I32(v) => v as f32,
                JValue::I64(v) => v as f32,
                _ => 0.0,
            };
            buf.data.extend_from_slice(&f.to_bits().to_be_bytes());
        }
        "DOUBLE" => {
            let f = match value {
                JValue::F64(v) => v,
                JValue::I32(v) => f64::from(v),
                JValue::I64(v) => v as f64,
                _ => 0.0,
            };
            buf.data.extend_from_slice(&f.to_bits().to_be_bytes());
        }
        other => return Err(format!("unsupported stream primitive kind {other}")),
    }
    Ok(())
}

fn stream_read_primitive(
    buf: &mut ByteBufState,
    kind: &str,
    rt: &mut McRuntime,
) -> Result<JValue, String> {
    Ok(match kind {
        "VAR_INT" => JValue::I32(buf.read_varint()?),
        "INT" => {
            let bytes = buf.read_exact(4)?;
            JValue::I32(i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
        }
        "VAR_LONG" => JValue::I64(buf.read_varlong()?),
        "LONG" => {
            let bytes = buf.read_exact(8)?;
            JValue::I64(i64::from_be_bytes(bytes.try_into().map_err(|_| "bad long".to_owned())?))
        }
        "BOOL" => JValue::I32(i32::from(buf.read_u8()? != 0)),
        "BYTE" => JValue::I32(i32::from(buf.read_u8()? as i8)),
        "SHORT" => {
            let bytes = buf.read_exact(2)?;
            JValue::I32(i32::from(i16::from_be_bytes([bytes[0], bytes[1]])))
        }
        "FLOAT" => {
            let bytes = buf.read_exact(4)?;
            let bits = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            JValue::F64(f64::from(f32::from_bits(bits)))
        }
        "DOUBLE" => {
            let bytes = buf.read_exact(8)?;
            let bits = u64::from_be_bytes(bytes.try_into().map_err(|_| "bad double".to_owned())?);
            JValue::F64(f64::from_bits(bits))
        }
        "STRING_UTF8" | "STRING" | "COMPOUND_TAG" | "NBT" => {
            let text = buf.read_utf()?;
            JValue::Ref(rt.heap.alloc_string(text))
        }
        other => return Err(format!("unsupported stream primitive kind {other}")),
    })
}

fn stream_encode(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    codec: JValue,
    buf_handle: ObjHandle,
    value: JValue,
) -> Result<(), ClassLoadError> {
    let handle = codec.as_ref().ok_or_else(|| "StreamCodec receiver missing".to_owned())?;
    let data = lock(state)
        .stream_codecs
        .get(&handle.0)
        .cloned()
        .ok_or_else(|| "unknown StreamCodec".to_owned())?;
    match data {
        StreamCodecData::Primitive(kind) => {
            if kind == "COMPOUND_TAG" || kind == "NBT" {
                let text = nbt_stringify(&lock(state), value);
                let mut st = lock(state);
                let buf = st.byte_bufs.entry(buf_handle.0).or_default();
                buf.write_utf(&text);
                return Ok(());
            }
            if kind == "UUID" {
                let bits = value.as_ref().and_then(|h| uuid_bits(&lock(state), h));
                let (msb, lsb) = bits.ok_or_else(|| "StreamCodec UUID value not UUID".to_owned())?;
                let mut st = lock(state);
                let buf = st.byte_bufs.entry(buf_handle.0).or_default();
                buf.data.extend_from_slice(&msb.to_be_bytes());
                buf.data.extend_from_slice(&lsb.to_be_bytes());
                return Ok(());
            }
            let mut st = lock(state);
            let unboxed = value
                .as_ref()
                .and_then(|h| st.boxed.get(&h.0).copied())
                .unwrap_or(value);
            let buf = st.byte_bufs.entry(buf_handle.0).or_default();
            if kind == "STRING_UTF8" || kind == "STRING" {
                let text = heap_string(rt, value).unwrap_or_default();
                buf.write_utf(&text);
                return Ok(());
            }
            stream_write_primitive(buf, &kind, unboxed)?;
            Ok(())
        }
        StreamCodecData::Of { writer, .. } => {
            invoke_object_method(loader, rt, writer, "accept", "(Ljava/lang/Object;Ljava/lang/Object;)V", &[value, JValue::Ref(buf_handle)])?;
            Ok(())
        }
        StreamCodecData::StreamOf { encoder, member, .. } => {
            let buffer = JValue::Ref(buf_handle);
            let arguments = if member { [value, buffer] } else { [buffer, value] };
            invoke_object_method(loader, rt, encoder, "encode", "(Ljava/lang/Object;Ljava/lang/Object;)V", &arguments)?;
            Ok(())
        }
        StreamCodecData::Composite { parts, .. } => {
            for (component_codec, getter) in parts {
                let component_value = invoke_function(loader, rt, getter, value)?;
                let component_codec_value = JValue::Ref(ObjHandle(component_codec));
                stream_encode(loader, state, rt, component_codec_value, buf_handle, component_value)?;
            }
            Ok(())
        }
        StreamCodecData::Map { inner, encode, .. } => {
            let mapped = invoke_function(loader, rt, encode, value)?;
            let inner_value = JValue::Ref(ObjHandle(inner));
            stream_encode(loader, state, rt, inner_value, buf_handle, mapped)
        }
        StreamCodecData::MapOf {
            key_codec,
            value_codec,
            ..
        } => {
            let entries: Vec<(JValue, JValue)> = {
                let mut st = lock(state);
                let raw = value
                    .as_ref()
                    .and_then(|handle| st.maps.get(&handle.0).cloned())
                    .unwrap_or_default();
                let mut pairs: Vec<(String, JValue)> = raw.into_iter().collect();
                pairs.sort_by(|a, b| a.0.cmp(&b.0));
                let mut out = Vec::with_capacity(pairs.len());
                for (key, entry_value) in pairs {
                    let decoded = decode_map_key(rt, &mut st, &key);
                    out.push((decoded, entry_value));
                }
                out
            };
            {
                let mut st = lock(state);
                let buf = st.byte_bufs.entry(buf_handle.0).or_default();
                buf.write_varint(entries.len() as i32);
            }
            for (key, entry_value) in entries {
                let key_value = JValue::Ref(ObjHandle(key_codec));
                let value_value = JValue::Ref(ObjHandle(value_codec));
                stream_encode(loader, state, rt, key_value, buf_handle, key)?;
                stream_encode(loader, state, rt, value_value, buf_handle, entry_value)?;
            }
            Ok(())
        }
        StreamCodecData::Unit(_unit) => Ok(()),
        StreamCodecData::Collection { inner, .. } => {
            let items = value.as_ref().map(|h| list_values(&lock(state), h)).unwrap_or_default();
            {
                let mut st = lock(state);
                let buf = st.byte_bufs.entry(buf_handle.0).or_default();
                buf.write_varint(items.len() as i32);
            }
            for item in items {
                let inner_value = JValue::Ref(ObjHandle(inner));
                stream_encode(loader, state, rt, inner_value, buf_handle, item)?;
            }
            Ok(())
        }
        StreamCodecData::Optional { inner } => {
            let present = !is_null_value(value);
            {
                let mut st = lock(state);
                let buf = st.byte_bufs.entry(buf_handle.0).or_default();
                buf.data.push(if present { 1 } else { 0 });
            }
            if present {
                let inner_value = JValue::Ref(ObjHandle(inner));
                stream_encode(loader, state, rt, inner_value, buf_handle, value)?;
            }
            Ok(())
        }
        StreamCodecData::FromCodec(inner) => {
            let codec_handle = JValue::Ref(ObjHandle(inner));
            let result = codec_encode_value(loader, state, rt, codec_handle, value)?;
            let encoded = result
                .as_ref()
                .and_then(|rh| lock(state).data_results.get(&rh.0).copied().flatten())
                .unwrap_or(value);
            let text = {
                let st = lock(state);
                stringify(rt, &st, encoded)
            };
            let mut st = lock(state);
            let buf = st.byte_bufs.entry(buf_handle.0).or_default();
            buf.write_utf(&text);
            Ok(())
        }
        StreamCodecData::Applied { inner, .. } => {
            let inner_value = JValue::Ref(ObjHandle(inner));
            stream_encode(loader, state, rt, inner_value, buf_handle, value)
        }
    }
}

fn stream_decode(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    codec: JValue,
    buf_handle: ObjHandle,
) -> Result<JValue, ClassLoadError> {
    let handle = codec.as_ref().ok_or_else(|| "StreamCodec receiver missing".to_owned())?;
    let data = lock(state)
        .stream_codecs
        .get(&handle.0)
        .cloned()
        .ok_or_else(|| "unknown StreamCodec".to_owned())?;
    match data {
        StreamCodecData::Primitive(kind) => {
            if kind == "COMPOUND_TAG" || kind == "NBT" {
                let text = {
                    let mut st = lock(state);
                    let buf = st.byte_bufs.entry(buf_handle.0).or_default();
                    buf.read_utf()?
                };
                let mut parser = SnbtParser { bytes: text.as_bytes(), pos: 0 };
                let parsed = parser.parse_value().map_err(|err| format!("readNbt: {err}"))?;
                let mut st = lock(state);
                let value = parsed_to_nbt(rt, &mut st, &parsed);
                if value.as_ref().is_some_and(|h| matches!(st.nbt_tags.get(&h.0), Some(NbtTag::Compound(_)))) {
                    return Ok(value);
                }
                return Ok(alloc_nbt_compound(rt, &mut st));
            }
            if kind == "UUID" {
                let (msb, lsb) = {
                    let mut st = lock(state);
                    let buf = st.byte_bufs.entry(buf_handle.0).or_default();
                    let bytes = buf.read_exact(16)?;
                    let msb = i64::from_be_bytes(bytes[0..8].try_into().map_err(|_| "bad uuid".to_owned())?);
                    let lsb = i64::from_be_bytes(bytes[8..16].try_into().map_err(|_| "bad uuid".to_owned())?);
                    (msb, lsb)
                };
                let mut st = lock(state);
                return Ok(alloc_uuid(rt, &mut st, msb, lsb));
            }
            if kind == "STRING_UTF8" || kind == "STRING" {
                let text = {
                    let mut st = lock(state);
                    let buf = st.byte_bufs.entry(buf_handle.0).or_default();
                    buf.read_utf()?
                };
                return Ok(JValue::Ref(rt.heap.alloc_string(text)));
            }
            let mut st = lock(state);
            let buf = st.byte_bufs.entry(buf_handle.0).or_default();
            Ok(stream_read_primitive(buf, &kind, rt)?)
        }
        StreamCodecData::Of { reader, .. } => {
            let value = invoke_function(loader, rt, reader, JValue::Ref(buf_handle))?;
            Ok(value)
        }
        StreamCodecData::StreamOf { decoder, .. } => {
            let value = invoke_object_method(loader, rt, decoder, "decode", "(Ljava/lang/Object;)Ljava/lang/Object;", &[JValue::Ref(buf_handle)])?;
            Ok(value.unwrap_or(JValue::Null))
        }
        StreamCodecData::Composite { parts, ctor } => {
            let mut values = Vec::with_capacity(parts.len());
            for (component_codec, _) in &parts {
                let component_codec_value = JValue::Ref(ObjHandle(*component_codec));
                values.push(stream_decode(loader, state, rt, component_codec_value, buf_handle)?);
            }
            invoke_object_method(
                loader,
                rt,
                ctor,
                "apply",
                match values.len() {
                    1 => "(Ljava/lang/Object;)Ljava/lang/Object;",
                    2 => "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;",
                    3 => "(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;",
                    4 => "(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;",
                    5 => "(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;",
                    _ => "(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;",
                },
                &values,
            )?
            .ok_or_else(|| "StreamCodec.composite constructor returned nothing".to_owned().into())
        }
        StreamCodecData::Map { inner, decode, .. } => {
            let inner_value = JValue::Ref(ObjHandle(inner));
            let raw = stream_decode(loader, state, rt, inner_value, buf_handle)?;
            invoke_function(loader, rt, decode, raw)
        }
        StreamCodecData::MapOf {
            key_codec,
            value_codec,
            ..
        } => {
            let count = {
                let mut st = lock(state);
                let buf = st.byte_bufs.entry(buf_handle.0).or_default();
                buf.read_varint()?
            };
            let mut map = HashMap::new();
            for _ in 0..count.max(0) {
                let key_value = JValue::Ref(ObjHandle(key_codec));
                let value_value = JValue::Ref(ObjHandle(value_codec));
                let key = stream_decode(loader, state, rt, key_value, buf_handle)?;
                let entry_value = stream_decode(loader, state, rt, value_value, buf_handle)?;
                let key_text = {
                    let st = lock(state);
                    key_of(rt, &st, key)
                };
                map.insert(key_text, entry_value);
            }
            let map_handle = rt.heap.alloc_instance(crate::heap::CLASS_HASH_MAP, 0);
            let mut st = lock(state);
            st.maps.insert(map_handle.0, map);
            Ok(JValue::Ref(map_handle))
        }
        StreamCodecData::Unit(unit) => Ok(unit),
        StreamCodecData::Collection { inner, factory } => {
            let count = {
                let mut st = lock(state);
                let buf = st.byte_bufs.entry(buf_handle.0).or_default();
                buf.read_varint()?
            };
            let mut items = Vec::new();
            for _ in 0..count.max(0) {
                let inner_value = JValue::Ref(ObjHandle(inner));
                items.push(stream_decode(loader, state, rt, inner_value, buf_handle)?);
            }
            if let Some(factory) = factory
                && let Ok(array) = invoke_int_function(loader, rt, factory, items.len() as i32)
                    && let Some(array_handle) = array.as_ref()
                {
                    for (index, value) in items.iter().enumerate() {
                        set_array_elem(rt, array_handle, index, *value);
                    }
                    return Ok(array);
                }
            let mut st = lock(state);
            let list_handle = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
            st.lists.insert(list_handle.0, items);
            Ok(JValue::Ref(list_handle))
        }
        StreamCodecData::Optional { inner } => {
            let present = {
                let mut st = lock(state);
                let buf = st.byte_bufs.entry(buf_handle.0).or_default();
                buf.read_u8()? != 0
            };
            if present {
                let inner_value = JValue::Ref(ObjHandle(inner));
                stream_decode(loader, state, rt, inner_value, buf_handle)
            } else {
                Ok(JValue::Null)
            }
        }
        StreamCodecData::FromCodec(inner) => {
            let text = {
                let mut st = lock(state);
                let buf = st.byte_bufs.entry(buf_handle.0).or_default();
                buf.read_utf()?
            };
            let input = JValue::Ref(rt.heap.alloc_string(text));
            let codec_handle = JValue::Ref(ObjHandle(inner));
            let result = codec_decode_value(loader, state, rt, codec_handle, input)?;
            let decoded = result
                .as_ref()
                .and_then(|rh| lock(state).data_results.get(&rh.0).copied().flatten());
            Ok(decoded.unwrap_or(input))
        }
        StreamCodecData::Applied { inner, .. } => {
            let inner_value = JValue::Ref(ObjHandle(inner));
            stream_decode(loader, state, rt, inner_value, buf_handle)
        }
    }
}

fn codec_encode_value(
    _loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    codec: JValue,
    value: JValue,
) -> Result<JValue, String> {
    let handle = codec.as_ref().ok_or_else(|| "Codec receiver missing".to_owned())?;
    let data = lock(state)
        .codecs
        .get(&handle.0)
        .cloned()
        .ok_or_else(|| "unknown Codec".to_owned())?;
    match data {
        CodecData::Primitive(kind) => {
            let converted = match kind.as_str() {
                "INT" => JValue::I32(value.as_i32().or_else(|| value.as_f64().map(|v| v as i32)).unwrap_or(0)),
                "LONG" => JValue::I64(value.as_i64().or_else(|| value.as_i32().map(i64::from)).unwrap_or(0)),
                "DOUBLE" | "FLOAT" => JValue::F64(value.as_f64().or_else(|| value.as_i32().map(f64::from)).unwrap_or(0.0)),
                "BOOL" => JValue::I32(i32::from(truthy(value))),
                _ => value,
            };
            let mut st = lock(state);
            Ok(alloc_data_result_ok(rt, &mut st, converted))
        }
    }
}

fn codec_decode_value(
    _loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    codec: JValue,
    input: JValue,
) -> Result<JValue, String> {
    let handle = codec.as_ref().ok_or_else(|| "Codec receiver missing".to_owned())?;
    let data = lock(state)
        .codecs
        .get(&handle.0)
        .cloned()
        .ok_or_else(|| "unknown Codec".to_owned())?;
    match data {
        CodecData::Primitive(kind) => {
            let converted = match kind.as_str() {
                "INT" => JValue::I32(input.as_i32().or_else(|| input.as_f64().map(|v| v as i32)).unwrap_or(0)),
                "LONG" => JValue::I64(input.as_i64().or_else(|| input.as_i32().map(i64::from)).unwrap_or(0)),
                "DOUBLE" | "FLOAT" => JValue::F64(input.as_f64().or_else(|| input.as_i32().map(f64::from)).unwrap_or(0.0)),
                "BOOL" => JValue::I32(i32::from(truthy(input))),
                _ => input,
            };
            let mut st = lock(state);
            Ok(alloc_data_result_ok(rt, &mut st, converted))
        }
    }
}

fn list_values(state: &ShimState, handle: ObjHandle) -> Vec<JValue> {
    state
        .lists
        .get(&handle.0)
        .cloned()
        .or_else(|| state.containers.get(&handle.0).cloned())
        .unwrap_or_default()
}

fn set_values(state: &ShimState, handle: ObjHandle) -> Vec<JValue> {
    state.sets.get(&handle.0).cloned().unwrap_or_default()
}

fn map_string_values(state: &ShimState, handle: ObjHandle) -> HashMap<String, JValue> {
    state.maps.get(&handle.0).cloned().unwrap_or_default()
}

// Sources initialized by library bytecode do not have a shim backing store.
// Visit the JDK 21 MapN table in MapNIterator order. The seed and direction
// belong to this loader. A missing table must not silently become an empty map.
fn immutable_map_entries(
    loader: &ModClassLoader,
    rt: &McRuntime,
    source: ObjHandle,
) -> Result<Vec<(JValue, JValue)>, String> {
    let class = loader.class_name_of_handle(source, rt);
    let field = |handle, name| loader.get_instance_field_by_name(handle, name, rt)
        .ok_or_else(|| format!("missing immutable map field {name}"));
    match class.as_deref() {
        Some("java/util/ImmutableCollections$MapN") => {
            let size = field(source, "size")?.as_i32().ok_or("invalid MapN size")?;
            let table = field(source, "table")?.as_ref().ok_or("missing MapN table")?;
            let len = array_len_of(rt, table).ok_or("invalid MapN table")?;
            if size < 0 || len % 2 != 0 || size as usize > len / 2 {
                return Err("invalid MapN layout".into());
            }
            let mut pairs = Vec::new();
            if len != 0 {
                let owner = "java/util/ImmutableCollections";
                let Some(JValue::I64(salt)) = loader.get_static(owner, "SALT32L") else {
                    return Err("missing immutable map iteration salt".into());
                };
                let Some(JValue::I32(reverse)) = loader.get_static(owner, "REVERSE") else {
                    return Err("missing immutable map iteration direction".into());
                };
                let buckets = len / 2;
                let mut index = ((salt as u32 as u64 * buckets as u64) >> 32) as usize;
                for _ in 0..buckets {
                    index = (index + if reverse != 0 { 1 } else { buckets - 1 }) % buckets;
                    let key = array_elem_of(rt, table, index * 2).ok_or("missing MapN key")?;
                    let value = array_elem_of(rt, table, index * 2 + 1).ok_or("missing MapN value")?;
                    if is_null_value(key) != is_null_value(value) {
                        return Err("incomplete MapN entry".into());
                    }
                    if !is_null_value(key) { pairs.push((key, value)); }
                }
            }
            if pairs.len() != size as usize { return Err("incorrect MapN size".into()); }
            Ok(pairs)
        }
        Some("com/google/common/collect/RegularImmutableMap") => {
            let entries = field(source, "entries")?.as_ref().ok_or("missing immutable map entries")?;
            let len = array_len_of(rt, entries).ok_or("invalid immutable map entries")?;
            (0..len).map(|i| {
                let entry = array_elem_of(rt, entries, i).and_then(|e| e.as_ref())
                    .ok_or("missing immutable map entry")?;
                Ok((field(entry, "key")?, field(entry, "value")?))
            }).collect()
        }
        _ => Err(format!("unsupported map copy source {class:?}")),
    }
}

/// Converts a `key_of` map key back into a runtime value on a best-effort
/// basis. String/number keys decode to fresh string/boxed values; opaque
/// reference keys stay null.
fn decode_map_key(rt: &mut McRuntime, state: &mut ShimState, key: &str) -> JValue {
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
            .enums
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

/// JDK HashMap visits buckets in index order, retaining insertion order
/// within ordinary chains. LinkedHashMap instead traverses its linked list.
/// Track default constructed maps separately from other Map implementations.
struct MapOrder {
    linked: bool,
    capacity: usize,
    entries: Vec<String>,
}

fn note_key(st: &mut ShimState, handle: ObjHandle, key: &str) {
    if st.maps.get(&handle.0).is_some_and(|m| m.contains_key(key)) { return; }
    if let Some(order) = st.map_order.get_mut(&handle.0) {
        order.entries.push(key.to_owned());
        if order.entries.len() > order.capacity * 3 / 4 {
            order.capacity *= 2;
        }
    }
}

fn ordered_keys(st: &ShimState, handle: ObjHandle, map: &HashMap<String, JValue>) -> Vec<String> {
    if let Some(order) = st.map_order.get(&handle.0)
        && order.entries.len() == map.len()
        && order.entries.iter().all(|k| map.contains_key(k))
    {
        if order.linked {
            return order.entries.clone();
        }
        if order.entries.iter().all(|key| key.starts_with("s:")) {
            let mut keys = order.entries.clone();
            keys.sort_by_key(|key| {
                let h = java_hash(&key[2..]) as u32;
                (h ^ (h >> 16)) as usize & (order.capacity - 1)
            });
            return keys;
        }
    }
    let mut keys: Vec<_> = map.keys().cloned().collect();
    keys.sort();
    keys
}

fn map_key_values_for(
    rt: &mut McRuntime,
    state: &mut ShimState,
    handle: ObjHandle,
    map: &HashMap<String, JValue>,
) -> Vec<JValue> {
    let keys = ordered_keys(state, handle, map);
    let preserved = state.map_keys.get(&handle.0).cloned();
    keys.iter()
        .map(|key| {
            preserved
                .as_ref()
                .and_then(|kmap| kmap.get(key).copied())
                .unwrap_or_else(|| decode_map_key(rt, state, key))
        })
        .collect()
}

fn map_entry_values_for(
    rt: &mut McRuntime,
    state: &mut ShimState,
    handle: ObjHandle,
    map: &HashMap<String, JValue>,
) -> Vec<JValue> {
    let pairs = ordered_keys(state, handle, map).into_iter().map(|k| (k.clone(), map[&k]));
    let preserved = state.map_keys.get(&handle.0).cloned();
    let mut out = Vec::with_capacity(map.len());
    for (key, value) in pairs {
        let decoded = preserved
            .as_ref()
            .and_then(|kmap| kmap.get(&key).copied())
            .unwrap_or_else(|| decode_map_key(rt, state, &key));
        out.push(alloc_map_entry(rt, state, decoded, value));
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn reg<F>(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
    owner: &str,
    name: &str,
    descriptor: &str,
    shim: F,
) where
    F: Fn(&Arc<Mutex<ShimState>>, &mut McRuntime, &[JValue]) -> ShimResult + Send + Sync + 'static,
{
    let captured = state.clone();
    loader.register_native_shim(
        owner,
        name,
        descriptor,
        Arc::new(move |rt, args| shim(&captured, rt, args)),
    );
    *count += 1;
}

#[allow(clippy::too_many_arguments)]
fn reg_ctx<F>(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
    owner: &str,
    name: &str,
    descriptor: &str,
    shim: F,
) where
    F: Fn(&mut ModClassLoader, &Arc<Mutex<ShimState>>, &mut McRuntime, &[JValue]) -> Result<Option<JValue>, ClassLoadError>
        + Send
        + Sync
        + 'static,
{
    let captured = state.clone();
    let function: ContextShimFn = Arc::new(move |loader, rt, args| {
        shim(loader, &captured, rt, args)
    });
    loader.register_context_shim(owner, name, descriptor, function);
    *count += 1;
}

fn truthy(value: JValue) -> bool {
    match value {
        JValue::Null => false,
        JValue::I32(v) => v != 0,
        JValue::I64(v) => v != 0,
        JValue::F64(v) => v != 0.0,
        JValue::Ref(handle) => !handle.is_null(),
    }
}

fn invoke_object_method(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    target: JValue,
    method: &str,
    descriptor: &str,
    args: &[JValue],
) -> Result<Option<JValue>, ClassLoadError> {
    let handle = target
        .as_ref()
        .filter(|handle| !handle.is_null())
        .ok_or_else(|| format!("{method} target is not an object: {target:?}"))?;
    if loader.lambda_of(handle).is_some() {
        return loader
            .invoke_virtual(handle, method, descriptor, args, rt);
    }
    match loader.invoke_virtual(handle, method, descriptor, args, rt) {
        Ok(value) => Ok(value),
        Err(err) => {
            if matches!(err, ClassLoadError::MethodNotFound(_))
                && method == "get"
                && descriptor == "()Ljava/lang/Object;"
                && let Ok(value) = loader.invoke_static(
                    "net/neoforged/neoforge/registries/DeferredHolder",
                    "get",
                    "()Ljava/lang/Object;",
                    &[JValue::Ref(handle)],
                    rt,
                )
            {
                return Ok(value);
            }
            Err(err)
        }
    }
}

fn invoke_function(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    function: JValue,
    value: JValue,
) -> Result<JValue, ClassLoadError> {
    Ok(
        invoke_object_method(
            loader,
            rt,
            function,
            "apply",
            "(Ljava/lang/Object;)Ljava/lang/Object;",
            &[value],
        )?
        .unwrap_or(JValue::Null),
    )
}

fn invoke_bifunction(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    function: JValue,
    lhs: JValue,
    rhs: JValue,
) -> Result<JValue, ClassLoadError> {
    Ok(
        invoke_object_method(
            loader,
            rt,
            function,
            "apply",
            "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;",
            &[lhs, rhs],
        )?
        .unwrap_or(JValue::Null),
    )
}

fn invoke_predicate(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    predicate: JValue,
    value: JValue,
) -> Result<bool, ClassLoadError> {
    let result = invoke_object_method(
        loader,
        rt,
        predicate,
        "test",
        "(Ljava/lang/Object;)Z",
        &[value],
    )?
    .unwrap_or(JValue::I32(0));
    Ok(truthy(result))
}

fn invoke_consumer(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    consumer: JValue,
    value: JValue,
) -> Result<(), ClassLoadError> {
    invoke_object_method(
        loader,
        rt,
        consumer,
        "accept",
        "(Ljava/lang/Object;)V",
        &[value],
    )?;
    Ok(())
}

fn invoke_int_function(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    function: JValue,
    value: i32,
) -> Result<JValue, ClassLoadError> {
    Ok(
        invoke_object_method(
            loader,
            rt,
            function,
            "apply",
            "(I)Ljava/lang/Object;",
            &[JValue::I32(value)],
        )?
        .unwrap_or(JValue::Null),
    )
}

fn invoke_to_int_function(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    function: JValue,
    value: JValue,
) -> Result<i32, ClassLoadError> {
    let result = invoke_object_method(
        loader,
        rt,
        function,
        "applyAsInt",
        "(Ljava/lang/Object;)I",
        &[value],
    )?
    .unwrap_or(JValue::I32(0));
    match result {
        JValue::I32(v) => Ok(v),
        JValue::I64(v) => Ok(v as i32),
        other => Err(format!("ToIntFunction returned {other:?}").into()),
    }
}

fn invoke_supplier(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    supplier: JValue,
) -> Result<JValue, ClassLoadError> {
    Ok(
        invoke_object_method(
            loader,
            rt,
            supplier,
            "get",
            "()Ljava/lang/Object;",
            &[],
        )?
        .unwrap_or(JValue::Null),
    )
}

fn alloc_stream(
    rt: &mut McRuntime,
    state: &mut ShimState,
    items: Vec<JValue>,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_STREAM, 0);
    state.streams.insert(handle.0, items);
    JValue::Ref(handle)
}

fn alloc_collector(
    rt: &mut McRuntime,
    state: &mut ShimState,
    kind: CollectorKind,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_COLLECTOR, 0);
    state.collectors.insert(handle.0, kind);
    JValue::Ref(handle)
}

fn alloc_boxed_character(rt: &mut McRuntime, state: &mut ShimState, code: i32) -> JValue {
    alloc_boxed(
        rt,
        state,
        SHIM_CLASS_CHARACTER,
        JValue::I32(code & 0xFFFF),
    )
}

fn alloc_resource_key(
    rt: &mut McRuntime,
    state: &mut ShimState,
    registry: String,
    namespace: String,
    path: String,
) -> JValue {
    let key = ResourceKeyData { registry, namespace, path };
    if let Some(&handle) = state.interned_keys.get(&key) {
        return JValue::Ref(handle);
    }
    let handle = rt.heap.alloc_instance(SHIM_CLASS_RESOURCE_KEY, 0);
    state.interned_keys.insert(key.clone(), handle);
    state.resource_keys.insert(handle.0, key);
    JValue::Ref(handle)
}

fn tag_key(
    rt: &mut McRuntime,
    state: &mut ShimState,
    registry: ObjHandle,
    location: ObjHandle,
) -> Result<JValue, String> {
    if !state.resource_keys.contains_key(&registry.0) {
        return Err("TagKey.create expected ResourceKey".to_owned());
    }
    let (namespace, path) = state.locations.get(&location.0).cloned()
        .ok_or_else(|| "TagKey.create expected ResourceLocation".to_owned())?;
    let key = (registry, namespace, path);
    let handle = *state.interned_tags.entry(key).or_insert_with(|| {
        let handle = rt.heap.alloc_instance(SHIM_CLASS_TAG_KEY, 0);
        state.tag_keys.insert(handle.0, (registry, location));
        handle
    });
    Ok(JValue::Ref(handle))
}

fn tag_registry(rt: &mut McRuntime, state: &mut ShimState, id: &str) -> ObjHandle {
    let (ns, path) = parse_location(id);
    alloc_resource_key(rt, state, "minecraft:root".to_owned(), ns, path).as_ref().unwrap()
}

fn builtin_id(id: &str) -> Option<&'static str> {
    include_str!("builtin_registries_1_21_1.tsv").lines()
        .filter_map(|row| row.rsplit_once('\t').map(|(_, name)| name))
        .find(|name| *name == id)
}

// Generated in registry order by MMT StockRegistries after stock bootstrap.
fn stock_blocks() -> impl Iterator<Item = (&'static str, &'static str, &'static str, bool)> {
    include_str!("block_fields_1_21_1.tsv").lines().map(|row| {
        let (field, rest) = row.split_once('\t').expect("block field");
        let (descriptor, rest) = rest.split_once('\t').expect("block type");
        let (id, air) = rest.split_once('\t').expect("block id");
        (field, descriptor, id, air.parse().expect("block air flag"))
    })
}

fn builtin_registry(rt: &mut McRuntime, st: &mut ShimState, id: &'static str) -> JValue {
    if let Some(value) = st.builtins.get(id) {
        return *value;
    }
    let value = alloc_registry(rt, st, id.to_owned());
    st.builtins.insert(id, value);
    if id != "minecraft:root" {
        let data = st.registries.get_mut(&value.as_ref().unwrap().0).unwrap();
        // The stock BlockEntityType constructor runs as Java bytecode and
        // creates its reference before Registry.register binds it.
        data.holders = registry_holders::Holders::builtin(id, id == "minecraft:block_entity_type");
    }
    if id == sound_events::REGISTRY {
        sound_events::install(rt, st, value.as_ref().unwrap());
    }
    if id == "minecraft:block" {
        let data = st.registries.get_mut(&value.as_ref().unwrap().0).unwrap();
        for (_, _, key, air) in stock_blocks() {
            let handle = rt.heap.alloc_instance(SHIM_CLASS_BLOCK, 0);
            st.blocks_air.insert(handle.0, air);
            data.order.push(key.to_owned());
            data.entries.insert(key.to_owned(), JValue::Ref(handle));
            data.by_value.insert(handle.0, key.to_owned());
        }
    }
    if id == "minecraft:root" {
        // The two root fields alias one registry. Its entries are the very
        // same objects exposed by the remaining static fields.
        for row in include_str!("builtin_registries_1_21_1.tsv").lines() {
            let (_, child) = row.rsplit_once('\t').expect("builtin id");
            if child == id {
                continue;
            }
            let entry = builtin_registry(rt, st, child);
            let root = st.registries.get_mut(&value.as_ref().unwrap().0).unwrap();
            root.order.push(child.to_owned());
            root.entries.insert(child.to_owned(), entry);
            root.by_value.insert(entry.as_ref().unwrap().0, child.to_owned());
        }
    }
    value
}

fn alloc_registry(
    rt: &mut McRuntime,
    state: &mut ShimState,
    id: String,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_REGISTRY, 0);
    state.registries.insert(
        handle.0,
        RegistryData {
            id,
            ..RegistryData::default()
        },
    );
    JValue::Ref(handle)
}

fn alloc_deferred_register_handle(
    rt: &mut McRuntime,
    state: &mut ShimState,
    namespace: String,
    registry_id: String,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_DEFERRED_REGISTER, 0);
    let namespace_value = JValue::Ref(rt.heap.alloc_string(namespace.clone()));
    let registry_value = JValue::Ref(rt.heap.alloc_string(registry_id.clone()));
    state.deferred_registers.insert(
        handle.0,
        DeferredRegisterData {
            namespace,
            registry: registry_id,
            entries: Vec::new(),
        },
    );
    let props = state.object_props.entry(handle.0).or_default();
    props.insert("namespace".to_owned(), namespace_value);
    props.insert("registry".to_owned(), registry_value);
    JValue::Ref(handle)
}

fn register_deferred_holder(
    rt: &mut McRuntime,
    state: &mut ShimState,
    register: ObjHandle,
    path: String,
    supplier: Option<JValue>,
    value: Option<JValue>,
) -> Result<JValue, String> {
    let (namespace, registry_id) = state
        .deferred_registers
        .get(&register.0)
        .map(|data| (data.namespace.clone(), data.registry.clone()))
        .ok_or_else(|| "DeferredRegister.register on non-register".to_owned())?;
    rt.record_mod_entry(registry_id.clone(), namespace.clone(), path.clone());
    let holder = rt.heap.alloc_instance(SHIM_CLASS_DEFERRED_HOLDER, 0);
    if matches!(registry_id.as_str(), "block" | "blocks" | "minecraft:block")
        && let Some(sup) = supplier
        && !is_null_value(sup)
    {
        rt.registered_block_suppliers
            .push((format!("{namespace}:{path}"), sup));
    }
    state.deferred_holders.insert(
        holder.0,
        DeferredHolderData {
            namespace: namespace.clone(),
            path: path.clone(),
            registry: registry_id.clone(),
            supplier,
            value,
            bound: true,
        },
    );
    if let Some(data) = state.deferred_registers.get_mut(&register.0) {
        data.entries.push(holder);
    }
    // DeferredRegister owns pending suppliers. They are observable via
    // getEntries, but do not become registry values before registration.
    Ok(JValue::Ref(holder))
}

fn alloc_literal_builder(
    rt: &mut McRuntime,
    state: &mut ShimState,
    literal: JValue,
) -> JValue {
    let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
    let children = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
    state.lists.insert(children.0, Vec::new());
    let props = state.object_props.entry(handle.0).or_default();
    props.insert("literal".to_owned(), literal);
    props.insert("children".to_owned(), JValue::Ref(children));
    JValue::Ref(handle)
}

fn entity_level_value(
    rt: &mut McRuntime,
    state: &mut ShimState,
    handle: ObjHandle,
) -> JValue {
    let existing = object_prop_get(state, handle, "level");
    if !is_null_value(existing) {
        return existing;
    }
    let level = rt.heap.alloc_instance(crate::heap::CLASS_LEVEL, 0);
    let value = JValue::Ref(level);
    set_object_prop(state, handle, "level", value);
    state.levels.entry(level.0).or_default();
    value
}

fn entity_coord(state: &ShimState, handle: ObjHandle, axis: &str) -> f64 {
    let Some(props) = state.object_props.get(&handle.0) else {
        return 0.0;
    };
    let getter = match axis {
        "x" => "getX",
        "y" => "getY",
        _ => "getZ",
    };
    for key in [axis, getter] {
        if let Some(value) = props.get(key) {
            if let Some(coord) = value.as_f64() {
                return coord;
            }
            if let Some(coord) = value.as_i32() {
                return f64::from(coord);
            }
        }
    }
    0.0
}

fn entity_id_value(state: &mut ShimState, handle: ObjHandle) -> i32 {
    if let Some(id) = state
        .object_props
        .get(&handle.0)
        .and_then(|props| props.get("id"))
        .and_then(|value| value.as_i32())
    {
        return id;
    }
    state.entity_id_counter = state.entity_id_counter.wrapping_add(1).max(1);
    let id = state.entity_id_counter;
    set_object_prop(state, handle, "id", JValue::I32(id));
    id
}

fn interaction_hand_key(state: &ShimState, hand: JValue) -> String {
    hand.as_ref()
        .and_then(|handle| state.enums.get(&handle.0))
        .map(|entry| entry.0.clone())
        .unwrap_or_else(|| "MAIN_HAND".to_owned())
}

fn entity_hand_stack(
    rt: &mut McRuntime,
    state: &mut ShimState,
    handle: ObjHandle,
    hand_key: &str,
) -> JValue {
    let stored = object_prop_get(state, handle, &format!("hand:{hand_key}"));
    if !is_null_value(stored) {
        stored
    } else {
        empty_item_stack(rt, state)
    }
}

fn alloc_argument_builder(
    rt: &mut McRuntime,
    state: &mut ShimState,
    name: JValue,
    argument_type: JValue,
) -> JValue {
    let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
    let children = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
    state.lists.insert(children.0, Vec::new());
    let props = state.object_props.entry(handle.0).or_default();
    props.insert("literal".to_owned(), name);
    props.insert("name".to_owned(), name);
    props.insert("argument_type".to_owned(), argument_type);
    props.insert("children".to_owned(), JValue::Ref(children));
    JValue::Ref(handle)
}

fn level_random_value(
    rt: &mut McRuntime,
    state: &mut ShimState,
    handle: ObjHandle,
) -> JValue {
    let existing = object_prop_get(state, handle, "random");
    if !is_null_value(existing) {
        return existing;
    }
    let random = rt.heap.alloc_instance(SHIM_CLASS_RANDOM_SOURCE, 0);
    let seed = 0x9E37_79B9_7F4A_7C15_u64
        ^ (handle.0 as u32 as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    state.random_seed.insert(random.0, seed);
    let value = JValue::Ref(random);
    set_object_prop(state, handle, "random", value);
    set_object_prop(state, random, "level", JValue::Ref(handle));
    value
}

fn level_chunk_source_value(
    rt: &mut McRuntime,
    state: &mut ShimState,
    handle: ObjHandle,
) -> JValue {
    let existing = object_prop_get(state, handle, "chunk_source");
    if !is_null_value(existing) {
        return existing;
    }
    let source = rt.heap.alloc_instance(ClassId::OBJECT, 0);
    let value = JValue::Ref(source);
    set_object_prop(state, source, "level", JValue::Ref(handle));
    set_object_prop(state, handle, "chunk_source", value);
    value
}

fn alloc_codec_operation(
    rt: &mut McRuntime,
    state: &mut ShimState,
    kind: &str,
    factory: JValue,
    max: i32,
) -> JValue {
    let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
    let props = state.object_props.entry(handle.0).or_default();
    props.insert(
        "codec_operation".to_owned(),
        JValue::Ref(rt.heap.alloc_string(kind.to_owned())),
    );
    props.insert("factory".to_owned(), factory);
    props.insert("max".to_owned(), JValue::I32(max));
    JValue::Ref(handle)
}

fn player_flag(state: &ShimState, handle: ObjHandle, key: &str) -> bool {
    let Some(props) = state.object_props.get(&handle.0) else {
        return false;
    };
    if let Some(value) = props.get(key) {
        return truthy(*value);
    }
    if let Some(abilities) = props.get("abilities").and_then(|value| value.as_ref())
        && let Some(ability_props) = state.object_props.get(&abilities.0)
    {
        let ability_key = if key == "creative" {
            "instabuild"
        } else {
            "spectator"
        };
        if let Some(value) = ability_props.get(ability_key) {
            return truthy(*value);
        }
        if let Some(value) = ability_props.get(key) {
            return truthy(*value);
        }
    }
    false
}

fn alloc_completed_future(
    rt: &mut McRuntime,
    state: &mut ShimState,
    result: JValue,
) -> JValue {
    let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
    let props = state.object_props.entry(handle.0).or_default();
    props.insert("completed".to_owned(), JValue::I32(1));
    props.insert("result".to_owned(), result);
    JValue::Ref(handle)
}

fn alloc_property_with_values(
    class_id: ClassId,
    rt: &mut McRuntime,
    state: &mut ShimState,
    name: String,
    values: Vec<String>,
) -> JValue {
    let handle = rt.heap.alloc_instance(class_id, 0);
    state.properties.insert(handle.0, name.clone());
    rt.property_possible_values.insert(handle.0, (name, values));
    JValue::Ref(handle)
}

fn property_value_name(rt: &McRuntime, state: &ShimState, val: JValue) -> String {
    match val {
        JValue::I32(n) => n.to_string(),
        JValue::I64(n) => n.to_string(),
        JValue::F64(f) => f.to_string(),
        JValue::Null => "null".to_owned(),
        JValue::Ref(handle) => {
            if let Some(text) = heap_string(rt, JValue::Ref(handle)) {
                return text;
            }
            if let Some((dir_name, _, _, _, _)) = direction_of(state, handle) {
                return dir_name.to_ascii_lowercase();
            }
            if let Some(inner) = state.boxed.get(&handle.0).copied() {
                if rt.heap.class_id_of(handle) == Some(SHIM_CLASS_BOOLEAN) {
                    return if matches!(inner, JValue::I32(n) if n != 0) {
                        "true".to_owned()
                    } else {
                        "false".to_owned()
                    };
                }
                return property_value_name(rt, state, inner);
            }
            if let Ok(name_val) = rt.heap.get_field(handle, 0)
                && let Some(enum_name) = heap_string(rt, name_val)
            {
                return enum_name.to_ascii_lowercase();
            }
            format!("ref_{}", handle.0)
        }
    }
}

fn alloc_chat_formatting(
    rt: &mut McRuntime,
    state: &mut ShimState,
    name: &str,
) -> JValue {
    let color = match name {
        "BLACK" => 0,
        "DARK_BLUE" => 0x0000AA,
        "DARK_GREEN" => 0x00AA00,
        "DARK_AQUA" => 0x00AAAA,
        "DARK_RED" => 0xAA0000,
        "DARK_PURPLE" => 0xAA00AA,
        "GOLD" => 0xFFAA00,
        "GRAY" => 0xAAAAAA,
        "DARK_GRAY" => 0x555555,
        "BLUE" => 0x5555FF,
        "GREEN" => 0x55FF55,
        "AQUA" => 0x55FFFF,
        "RED" => 0xFF5555,
        "LIGHT_PURPLE" => 0xFF55FF,
        "YELLOW" => 0xFFFF55,
        "WHITE" => 0xFFFFFF,
        _ => -1,
    };
    let handle = rt.heap.alloc_instance(SHIM_CLASS_CHAT_FORMATTING, 0);
    state.chat_formattings.insert(handle.0, (name.to_owned(), color));
    JValue::Ref(handle)
}

fn alloc_data_component(
    rt: &mut McRuntime,
    state: &mut ShimState,
    name: &str,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_DATA_COMPONENT, 0);
    state.data_components.insert(handle.0, name.to_owned());
    JValue::Ref(handle)
}

fn alloc_block_entity(
    rt: &mut McRuntime,
    state: &mut ShimState,
    pos: JValue,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_BLOCK_ENTITY, 0);
    state.block_entity_positions.insert(handle.0, pos);
    JValue::Ref(handle)
}

fn alloc_block_state(
    rt: &mut McRuntime,
    state: &mut ShimState,
    block: JValue,
    air: bool,
    props: Vec<(String, JValue, JValue)>,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_BLOCK_STATE, 0);
    state.block_states.insert(
        handle.0,
        BlockStateData { block, air, props },
    );
    JValue::Ref(handle)
}

fn property_key(state: &ShimState, property: JValue) -> String {
    if let Some(handle) = property.as_ref()
        && let Some(name) = state.properties.get(&handle.0)
    {
        return format!("prop:{name}");
    }
    match property {
        JValue::Ref(handle) if !handle.is_null() => format!("prop_ref:{}", handle.0),
        other => format!("prop_val:{other:?}"),
    }
}

fn item_identity(rt: &McRuntime, state: &ShimState, item: JValue) -> String {
    match item {
        JValue::Null => "null".to_owned(),
        JValue::Ref(handle) => {
            if let Some(text) = heap_string(rt, item) {
                format!("s:{text}")
            } else {
                format!("ref:{}", handle.0)
            }
        }
        other => key_of(rt, state, other),
    }
}

fn item_stack_copy(
    rt: &mut McRuntime,
    state: &mut ShimState,
    source: ObjHandle,
) -> JValue {
    let count = item_count(rt, state, source);
    if count == 0 {
        return empty_item_stack(rt, state);
    }
    let item = state.item_ids.get(&source.0).copied().unwrap_or(JValue::Null);
    let components = state
        .item_components
        .get(&source.0)
        .cloned()
        .unwrap_or_default();
    let handle = rt.heap.alloc_instance(crate::heap::CLASS_ITEM_STACK, 2);
    state.item_stacks.insert(handle.0, count);
    state.item_ids.insert(handle.0, item);
    state.item_components.insert(handle.0, components);
    mirror_field(rt, handle, 0, item);
    mirror_field(rt, handle, 1, JValue::I32(count));
    JValue::Ref(handle)
}

fn alloc_item_stack_with(
    rt: &mut McRuntime,
    state: &mut ShimState,
    item: JValue,
    count: i32,
) -> JValue {
    let handle = rt.heap.alloc_instance(crate::heap::CLASS_ITEM_STACK, 2);
    set_item_count(rt, state, handle, count);
    state.item_ids.insert(handle.0, item);
    state.item_components.insert(handle.0, HashMap::new());
    mirror_field(rt, handle, 0, item);
    JValue::Ref(handle)
}

fn empty_item_stack(rt: &mut McRuntime, state: &mut ShimState) -> JValue {
    if let Some(handle) = state.empty_stack {
        return JValue::Ref(handle);
    }
    let empty = alloc_item_stack_with(rt, state, JValue::Null, 0);
    state.empty_stack = empty.as_ref();
    empty
}

fn handler_slot_limit(_slot: i32) -> i32 {
    64
}

fn alloc_nonnull_list(
    rt: &mut McRuntime,
    state: &mut ShimState,
    items: Vec<JValue>,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_NONNULL_LIST, 0);
    state.lists.insert(handle.0, items);
    JValue::Ref(handle)
}

fn register_component_key(
    rt: &McRuntime,
    state: &ShimState,
    component: JValue,
    fallback: Option<&str>,
) -> String {
    if let Some(handle) = component.as_ref() {
        if let Some(name) = state.data_components.get(&handle.0) {
            return format!("dc:{name}");
        }
        if let Some(name) = state.properties.get(&handle.0) {
            return format!("prop:{name}");
        }
        if let Some(text) = heap_string(rt, component) {
            return string_key(&text);
        }
        if let Some(fallback) = fallback {
            return format!("{fallback}:{}", handle.0);
        }
        return format!("ref:{}", handle.0);
    }
    match component {
        JValue::Null => "null".to_owned(),
        other => key_of(rt, state, other),
    }
}

/// Registers the full default JDK + Minecraft API shim surface on
/// `loader`; returns the exact number of shims registered.
pub fn register_default_mod_shims(loader: &mut ModClassLoader) -> usize {
    register_default_mod_shims_with_state(loader).0
}

/// Opaque handle to the mutable host-boundary shim state backing a
/// loader. Used by the stateful host-boundary proof tests to inject
/// inputs (such as creative mode flags) and inspect recorded host
/// events that have no public Minecraft getter.
#[doc(hidden)]
#[derive(Clone)]
pub struct HostBoundaryProbe {
    state: Arc<Mutex<ShimState>>,
}

impl HostBoundaryProbe {
    /// Install Java's process output streams once for this loader and heap.
    pub fn bind_standard_streams(
        &self,
        loader: &mut ModClassLoader,
        rt: &mut McRuntime,
    ) -> Result<(), ClassLoadError> {
        system_streams::install(loader, rt)
    }

    /// Bind the installed Fabric Loader before mod entrypoints run. Knot's
    /// constructor installs the launcher, and the loader builds both Paths.
    pub fn bind_fabric_profile(
        &self,
        loader: &mut ModClassLoader,
        rt: &mut McRuntime,
        game_dir: &std::path::Path,
        side: crate::platform_loader::FabricSide,
    ) -> Result<(), ClassLoadError> {
        const FABRIC: &str = "net/fabricmc/loader/api/FabricLoader";
        const LAUNCHER: &str = "net/fabricmc/loader/impl/launch/FabricLauncherBase";
        const KNOT: &str = "net/fabricmc/loader/impl/launch/knot/Knot";
        const ENV: &str = "Lnet/fabricmc/api/EnvType;";
        const GET_LAUNCHER: &str = "()Lnet/fabricmc/loader/impl/launch/FabricLauncher;";
        if !loader.ensure_class_loaded("net/fabricmc/loader/impl/FabricLoaderImpl") {
            return Ok(());
        }
        self.bind_standard_streams(loader, rt)?;
        self.mount_game_directory(loader, game_dir)?;
        let env_field = match side {
            crate::platform_loader::FabricSide::Client => "CLIENT",
            crate::platform_loader::FabricSide::Server => "SERVER",
        };
        let env = loader.read_platform_static("net/fabricmc/api/EnvType", env_field, ENV, rt)?;
        if is_null_value(env) {
            return Err(format!("Fabric environment {env_field} did not initialize").into());
        }
        let launcher = loader.invoke_static(LAUNCHER, "getLauncher", GET_LAUNCHER, &[], rt)?;
        if let Some(existing) = launcher.and_then(JValue::as_ref).filter(|h| !h.is_null()) {
            let actual = loader.invoke_virtual(
                existing, "getEnvironmentType", "()Lnet/fabricmc/api/EnvType;", &[], rt,
            )?;
            if actual != Some(env) {
                return Err(format!("Fabric launcher is already bound to a different environment than {env_field}").into());
            }
        } else {
            let knot = loader.new_instance(KNOT, rt)?;
            loader.invoke_constructor(knot, KNOT, "(Lnet/fabricmc/api/EnvType;)V", &[env], rt)?;
        }
        let root = loader.isolated_root.as_deref().and_then(std::path::Path::to_str).map(str::to_owned)
            .ok_or_else(|| "non-Unicode Fabric game directory".to_owned())?;
        let instance = loader
            .invoke_static(FABRIC, "getInstance", "()Lnet/fabricmc/loader/api/FabricLoader;", &[], rt)?
            .and_then(JValue::as_ref)
            .filter(|instance| !instance.is_null())
            .ok_or_else(|| "Fabric Loader has no installed instance".to_owned())?;
        let path = path_operations::alloc_path(&mut lock(&self.state), rt, root);
        loader.invoke_virtual(instance, "setGameDir", "(Ljava/nio/file/Path;)V", &[path], rt)?;
        Ok(())
    }

    /// Unfiltered insertions for checking addFreshEntity independently of
    /// the game provider's spatial and type query.
    pub fn inserted_entities(&self, level: ObjHandle) -> Vec<JValue> {
        lock(&self.state).levels.get(&level.0)
            .map(|data| data.entities.clone()).unwrap_or_default()
    }

    /// Reads a stored host-object property.
    pub fn object_prop(&self, handle: ObjHandle, key: &str) -> JValue {
        object_prop_get(&lock(&self.state), handle, key)
    }

    /// Sets a stored host-object property for proof input injection.
    pub fn set_object_prop(&self, handle: ObjHandle, key: &str, value: JValue) {
        set_object_prop(&mut lock(&self.state), handle, key, value);
    }

    /// Sets the client-side flag of a host Level for proof input injection.
    pub fn set_level_client_side(&self, handle: ObjHandle, client_side: bool) {
        lock(&self.state).levels.entry(handle.0).or_default().client_side = client_side;
    }

    /// Sets the game time of a host Level for proof input injection.
    pub fn set_level_game_time(&self, handle: ObjHandle, game_time: i64) {
        lock(&self.state).levels.entry(handle.0).or_default().game_time = game_time;
    }
}

/// Registers the default mod shims and returns the bridge count plus
/// an opaque [`HostBoundaryProbe`] over the same state.
#[doc(hidden)]
pub fn register_default_mod_shims_with_probe(
    loader: &mut ModClassLoader,
) -> (usize, HostBoundaryProbe) {
    let (count, state) = register_default_mod_shims_with_state(loader);
    (count, HostBoundaryProbe { state })
}

fn register_default_mod_shims_with_state(
    loader: &mut ModClassLoader,
) -> (usize, Arc<Mutex<ShimState>>) {
    let state = Arc::new(Mutex::new(ShimState::default()));
    let mut count = 0_usize;

    // ---- java/lang/Object ----
    reg(loader, &state, &mut count, "java/lang/Object", "<init>", "()V", |_, _, _| {
        Ok(None)
    });
    reg(loader, &state, &mut count, "java/lang/Object", "equals", "(Ljava/lang/Object;)Z", |state, rt, args| {
        let st = lock(state);
        let equal = values_equal(rt, &st, args.first().copied().unwrap_or(JValue::Null), args.get(1).copied().unwrap_or(JValue::Null));
        Ok(Some(JValue::I32(i32::from(equal))))
    });
    reg(loader, &state, &mut count, "java/lang/Object", "hashCode", "()I", |state, rt, args| {
        let st = lock(state);
        Ok(Some(JValue::I32(hash_of(rt, &st, args.first().copied().unwrap_or(JValue::Null)))))
    });
    reg(loader, &state, &mut count, "java/lang/Object", "toString", "()Ljava/lang/String;", |state, rt, args| {
        let st = lock(state);
        let text = stringify(rt, &st, args.first().copied().unwrap_or(JValue::Null));
        Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
    });

    // ---- java/lang/String ----
    string_construction::register(loader, &state, &mut count);
    reg_ctx(loader, &state, &mut count, "java/lang/String", "charAt", "(I)C", |loader, _, rt, args| {
        let receiver = recv_handle(args)?;
        let index = i32_arg(args, 1)?;
        let text = rt.heap.java_string(receiver).map_err(|_| "charAt on non-string".to_owned())?;
        let unit = usize::try_from(index).ok().and_then(|i| text.encode_utf16().nth(i));
        unit.map(|c| Some(JValue::I32(i32::from(c))))
            .ok_or_else(|| loader.implicit_exception("java/lang/StringIndexOutOfBoundsException", rt))
    });
    reg_ctx(loader, &state, &mut count, "java/lang/String", "length", "()I", |loader, _, rt, args| {
        let receiver = recv_handle(args)?;
        let text = heap_string(rt, JValue::Ref(receiver))
            .ok_or_else(|| format!("length on non-string {:?}", loader.class_name_of_handle(receiver, rt)))?;
        Ok(Some(JValue::I32(text.encode_utf16().count() as i32)))
    });
    reg(loader, &state, &mut count, "java/lang/String", "isEmpty", "()Z", |_, rt, args| {
        let text = heap_string(rt, args.first().copied().unwrap_or(JValue::Null))
            .ok_or_else(|| "isEmpty on non-string".to_owned())?;
        Ok(Some(JValue::I32(i32::from(text.is_empty()))))
    });
    reg(loader, &state, &mut count, "java/lang/String", "isBlank", "()Z", |_, rt, args| {
        let text = heap_string(rt, args.first().copied().unwrap_or(JValue::Null))
            .ok_or_else(|| "isBlank on non-string".to_owned())?;
        Ok(Some(JValue::I32(i32::from(text.trim().is_empty()))))
    });
    reg(loader, &state, &mut count, "java/lang/String", "strip", "()Ljava/lang/String;", |_, rt, args| {
        let text = heap_string(rt, args.first().copied().unwrap_or(JValue::Null))
            .ok_or_else(|| "strip on non-string".to_owned())?;
        Ok(Some(JValue::Ref(rt.heap.alloc_string(text.trim().to_owned()))))
    });
    reg(loader, &state, &mut count, "java/lang/String", "lines", "()Ljava/util/stream/Stream;", |state, rt, args| {
        let text = heap_string(rt, args.first().copied().unwrap_or(JValue::Null))
            .ok_or_else(|| "lines on non-string".to_owned())?;
        let items: Vec<JValue> = text
            .lines()
            .map(|line| JValue::Ref(rt.heap.alloc_string(line.to_owned())))
            .collect();
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, items)))
    });
    reg(loader, &state, &mut count, "java/lang/String", "equals", "(Ljava/lang/Object;)Z", |state, rt, args| {
        let st = lock(state);
        let equal = values_equal(rt, &st, args.first().copied().unwrap_or(JValue::Null), args.get(1).copied().unwrap_or(JValue::Null));
        Ok(Some(JValue::I32(i32::from(equal))))
    });
    reg(loader, &state, &mut count, "java/lang/String", "equalsIgnoreCase", "(Ljava/lang/String;)Z", |_, rt, args| {
        let a = heap_string(rt, args.first().copied().unwrap_or(JValue::Null)).unwrap_or_default();
        let b = heap_string(rt, args.get(1).copied().unwrap_or(JValue::Null)).unwrap_or_default();
        Ok(Some(JValue::I32(i32::from(a.eq_ignore_ascii_case(&b) && a.to_lowercase() == b.to_lowercase()))))
    });
    reg(loader, &state, &mut count, "java/lang/String", "startsWith", "(Ljava/lang/String;)Z", |_, rt, args| {
        let a = heap_string(rt, args.first().copied().unwrap_or(JValue::Null)).ok_or_else(|| "startsWith on non-string".to_owned())?;
        let b = str_arg(rt, args, 1)?;
        Ok(Some(JValue::I32(i32::from(a.starts_with(&b)))))
    });
    reg(loader, &state, &mut count, "java/lang/String", "endsWith", "(Ljava/lang/String;)Z", |_, rt, args| {
        let a = heap_string(rt, args.first().copied().unwrap_or(JValue::Null)).ok_or_else(|| "endsWith on non-string".to_owned())?;
        let b = str_arg(rt, args, 1)?;
        Ok(Some(JValue::I32(i32::from(a.ends_with(&b)))))
    });
    reg(loader, &state, &mut count, "java/lang/String", "contains", "(Ljava/lang/CharSequence;)Z", |state, rt, args| {
        let a = heap_string(rt, args.first().copied().unwrap_or(JValue::Null)).ok_or_else(|| "contains on non-string".to_owned())?;
        let arg1 = args.get(1).copied().unwrap_or(JValue::Null);
        let b = heap_string(rt, arg1).unwrap_or_else(|| {
            let st = lock(state);
            stringify(rt, &st, arg1)
        });
        Ok(Some(JValue::I32(i32::from(a.contains(&b)))))
    });
    reg(loader, &state, &mut count, "java/lang/String", "substring", "(I)Ljava/lang/String;", |_, rt, args| {
        let text = heap_string(rt, args.first().copied().unwrap_or(JValue::Null)).ok_or_else(|| "substring on non-string".to_owned())?;
        let begin = i32_arg(args, 1)?;
        let chars: Vec<char> = text.chars().collect();
        if begin < 0 || begin as usize > chars.len() {
            return Err(format!("substring begin {begin} out of bounds"));
        }
        let out: String = chars[begin as usize..].iter().collect();
        Ok(Some(JValue::Ref(rt.heap.alloc_string(out))))
    });
    reg(loader, &state, &mut count, "java/lang/String", "substring", "(II)Ljava/lang/String;", |_, rt, args| {
        let text = heap_string(rt, args.first().copied().unwrap_or(JValue::Null)).ok_or_else(|| "substring on non-string".to_owned())?;
        let begin = i32_arg(args, 1)?;
        let end = i32_arg(args, 2)?;
        let chars: Vec<char> = text.chars().collect();
        if begin < 0 || end < begin || end as usize > chars.len() {
            return Err(format!("substring [{begin}, {end}) out of bounds"));
        }
        let out: String = chars[begin as usize..end as usize].iter().collect();
        Ok(Some(JValue::Ref(rt.heap.alloc_string(out))))
    });
    reg(loader, &state, &mut count, "java/lang/String", "concat", "(Ljava/lang/String;)Ljava/lang/String;", |_, rt, args| {
        let a = heap_string(rt, args.first().copied().unwrap_or(JValue::Null)).ok_or_else(|| "concat on non-string".to_owned())?;
        let b = str_arg(rt, args, 1)?;
        Ok(Some(JValue::Ref(rt.heap.alloc_string(format!("{a}{b}")))))
    });
    reg(loader, &state, &mut count, "java/lang/String", "toLowerCase", "()Ljava/lang/String;", |_, rt, args| {
        let text = heap_string(rt, args.first().copied().unwrap_or(JValue::Null)).ok_or_else(|| "toLowerCase on non-string".to_owned())?;
        Ok(Some(JValue::Ref(rt.heap.alloc_string(text.to_lowercase()))))
    });
    reg(loader, &state, &mut count, "java/lang/String", "toUpperCase", "()Ljava/lang/String;", |_, rt, args| {
        let text = heap_string(rt, args.first().copied().unwrap_or(JValue::Null)).ok_or_else(|| "toUpperCase on non-string".to_owned())?;
        Ok(Some(JValue::Ref(rt.heap.alloc_string(text.to_uppercase()))))
    });
    reg(loader, &state, &mut count, "java/lang/String", "hashCode", "()I", |_, rt, args| {
        let text = heap_string(rt, args.first().copied().unwrap_or(JValue::Null)).ok_or_else(|| "hashCode on non-string".to_owned())?;
        Ok(Some(JValue::I32(java_hash(&text))))
    });
    reg(loader, &state, &mut count, "java/lang/String", "valueOf", "(C)Ljava/lang/String;", |_, rt, args| {
        let unit = i32_arg(args, 0)? as u16;
        let text = String::from_utf16(&[unit])
            .map_err(|_| "String.valueOf: isolated UTF-16 surrogate unsupported".to_owned())?;
        Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
    });
    reg(loader, &state, &mut count, "java/lang/String", "valueOf", "(I)Ljava/lang/String;", |_, rt, args| {
        Ok(Some(JValue::Ref(rt.heap.alloc_string(i32_arg(args, 0)?.to_string()))))
    });
    reg(loader, &state, &mut count, "java/lang/String", "valueOf", "(J)Ljava/lang/String;", |_, rt, args| {
        Ok(Some(JValue::Ref(rt.heap.alloc_string(i64_arg(args, 0)?.to_string()))))
    });
    reg(loader, &state, &mut count, "java/lang/String", "valueOf", "(Z)Ljava/lang/String;", |_, rt, args| {
        let text = if i32_arg(args, 0)? != 0 { "true" } else { "false" };
        Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
    });
    reg(loader, &state, &mut count, "java/lang/String", "valueOf", "(Ljava/lang/Object;)Ljava/lang/String;", |state, rt, args| {
        let value = args.first().copied().unwrap_or(JValue::Null);
        if heap_string(rt, value).is_some() {
            return Ok(Some(value));
        }
        let st = lock(state);
        let text = stringify(rt, &st, value);
        Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
    });

    // ---- java/lang/StringBuilder ----
    reg_ctx(loader, &state, &mut count, "java/lang/StringBuilder", "<init>", "(I)V", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        if i32_arg(args, 1)? < 0 {
            return Err(loader.implicit_exception("java/lang/NegativeArraySizeException", rt));
        }
        lock(state).builders.insert(handle.0, Vec::new());
        Ok(None)
    });
    reg(loader, &state, &mut count, "java/lang/StringBuilder", "<init>", "()V", |state, _, args| {
        let handle = recv_handle(args)?;
        lock(state).builders.insert(handle.0, Vec::new());
        Ok(None)
    });
    reg(loader, &state, &mut count, "java/lang/StringBuilder", "<init>", "(Ljava/lang/String;)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let text = str_arg(rt, args, 1)?;
        lock(state).builders.insert(handle.0, text.encode_utf16().collect());
        Ok(None)
    });
    reg_ctx(loader, &state, &mut count, "java/lang/StringBuilder", "setLength", "(I)V", |loader, state, rt, args| {
        let builder = recv_handle(args)?;
        let length = i32_arg(args, 1)?;
        let Ok(length) = usize::try_from(length) else {
            return Err(loader.implicit_exception("java/lang/StringIndexOutOfBoundsException", rt));
        };
        let mut st = lock(state);
        let units = st.builders.get_mut(&builder.0)
            .ok_or_else(|| "StringBuilder has no initialized buffer".to_owned())?;
        if length > 128 * 1024 * 1024 || units.try_reserve(length.saturating_sub(units.len())).is_err() {
            drop(st);
            return Err(loader.implicit_exception("java/lang/OutOfMemoryError", rt));
        }
        units.resize(length, 0);
        Ok(None)
    });
    let sb_append = |loader: &mut ModClassLoader, count: &mut usize, descriptor: &str, kind: u8| {
        reg(loader, &state, count, "java/lang/StringBuilder", "append", descriptor, move |state, rt, args| {
            let handle = recv_handle(args)?;
            let fragment = match kind {
                0 => heap_string(rt, args.get(1).copied().unwrap_or(JValue::Null)).unwrap_or_else(|| "null".to_owned()),
                1 => i32_arg(args, 1)?.to_string(),
                2 => i64_arg(args, 1)?.to_string(),
                3 => if i32_arg(args, 1)? != 0 { "true".to_owned() } else { "false".to_owned() },
                4 => {
                    let unit = i32_arg(args, 1)? as u16;
                    lock(state).builders.entry(handle.0).or_default().push(unit);
                    return Ok(Some(JValue::Ref(handle)));
                }
                _ => {
                    let st = lock(state);
                    stringify(rt, &st, args.get(1).copied().unwrap_or(JValue::Null))
                }
            };
            let mut st = lock(state);
            st.builders.entry(handle.0).or_default().extend(fragment.encode_utf16());
            Ok(Some(JValue::Ref(handle)))
        });
    };
    sb_append(loader, &mut count, "(Ljava/lang/String;)Ljava/lang/StringBuilder;", 0);
    sb_append(loader, &mut count, "(I)Ljava/lang/StringBuilder;", 1);
    sb_append(loader, &mut count, "(J)Ljava/lang/StringBuilder;", 2);
    sb_append(loader, &mut count, "(Z)Ljava/lang/StringBuilder;", 3);
    sb_append(loader, &mut count, "(C)Ljava/lang/StringBuilder;", 4);
    sb_append(loader, &mut count, "(Ljava/lang/Object;)Ljava/lang/StringBuilder;", 5);
    for desc in ["([C)Ljava/lang/StringBuilder;", "([CII)Ljava/lang/StringBuilder;"] {
        reg_ctx(loader, &state, &mut count, "java/lang/StringBuilder", "append", desc, |loader, state, rt, args| {
            let target = recv_handle(args)?;
            let source = args[1].as_ref().filter(|h| !h.is_null())
                .ok_or_else(|| loader.implicit_exception("java/lang/NullPointerException", rt))?;
            let len = array_len_of(rt, source).ok_or_else(|| "expected char array".to_owned())?;
            let (offset, count) = if args.len() == 4 { (i32_arg(args, 2)?, i32_arg(args, 3)?) } else { (0, len as i32) };
            if offset < 0 || count < 0 || offset as usize + count as usize > len {
                return Err(loader.implicit_exception("java/lang/IndexOutOfBoundsException", rt));
            }
            let units = (offset as usize..offset as usize + count as usize)
                .map(|i| array_elem_of(rt, source, i).and_then(JValue::as_i32).map(|v| v as u16)
                    .ok_or_else(|| "invalid char array".to_owned()))
                .collect::<Result<Vec<_>, _>>()?;
            lock(state).builders.entry(target.0).or_default().extend(units);
            Ok(Some(JValue::Ref(target)))
        });
    }
    reg_ctx(loader, &state, &mut count, "java/lang/StringBuilder", "append", "(Ljava/lang/CharSequence;II)Ljava/lang/StringBuilder;", |loader, state, rt, args| {
        let target = recv_handle(args)?;
        let start = i32_arg(args, 2)?;
        let end = i32_arg(args, 3)?;
        let source = args[1];
        // Java offsets are UTF-16 code units. Snapshot before a self-append.
        let units: Option<Vec<u16>> = if is_null_value(source) {
            Some("null".encode_utf16().collect())
        } else if let Some(text) = heap_string(rt, source) {
            Some(text.encode_utf16().collect())
        } else {
            source.as_ref().and_then(|h| lock(state).builders.get(&h.0).cloned())
        };
        let length = match &units {
            Some(text) => text.len() as i32,
            None => loader.invoke_virtual(recv_handle(&args[1..])?, "length", "()I", &[], rt)?
                .and_then(JValue::as_i32).ok_or("CharSequence.length missing result".to_owned())?,
        };
        if start < 0 || start > end || end > length {
            return Err(loader.implicit_exception("java/lang/IndexOutOfBoundsException", rt));
        }
        let mut fragment = Vec::new();
        if let Some(text) = units {
            fragment.extend_from_slice(&text[start as usize..end as usize]);
        } else {
            let sequence = recv_handle(&args[1..])?;
            for index in start..end {
                let unit = loader.invoke_virtual(sequence, "charAt", "(I)C", &[JValue::I32(index)], rt)?
                    .and_then(JValue::as_i32).ok_or("CharSequence.charAt missing result".to_owned())?;
                fragment.push(unit as u16);
            }
        }
        lock(state).builders.entry(target.0).or_default().extend(fragment);
        Ok(Some(JValue::Ref(target)))
    });
    reg_ctx(loader, &state, &mut count, "java/lang/StringBuilder", "charAt", "(I)C", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let index = i32_arg(args, 1)? as usize;
        let unit = lock(state).builders.get(&handle.0).and_then(|t| t.get(index)).copied()
            .ok_or_else(|| loader.implicit_exception("java/lang/StringIndexOutOfBoundsException", rt))?;
        Ok(Some(JValue::I32(i32::from(unit))))
    });
    reg(loader, &state, &mut count, "java/lang/StringBuilder", "toString", "()Ljava/lang/String;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let text = lock(state).builders.get(&handle.0).cloned().unwrap_or_default();
        Ok(Some(JValue::Ref(rt.heap.alloc_string(String::from_utf16_lossy(&text)))))
    });
    reg(loader, &state, &mut count, "java/lang/StringBuilder", "length", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        let len = lock(state).builders.get(&handle.0).map_or(0, Vec::len);
        Ok(Some(JValue::I32(len as i32)))
    });

    // ---- java/lang/Math ----
    reg(loader, &state, &mut count, "java/lang/Math", "min", "(II)I", |_, _, args| {
        Ok(Some(JValue::I32(i32_arg(args, 0)?.min(i32_arg(args, 1)?))))
    });
    reg(loader, &state, &mut count, "java/lang/Math", "max", "(II)I", |_, _, args| {
        Ok(Some(JValue::I32(i32_arg(args, 0)?.max(i32_arg(args, 1)?))))
    });
    reg(loader, &state, &mut count, "java/lang/Math", "abs", "(I)I", |_, _, args| {
        Ok(Some(JValue::I32(i32_arg(args, 0)?.wrapping_abs())))
    });
    reg(loader, &state, &mut count, "java/lang/Math", "min", "(JJ)J", |_, _, args| {
        Ok(Some(JValue::I64(i64_arg(args, 0)?.min(i64_arg(args, 1)?))))
    });
    reg(loader, &state, &mut count, "java/lang/Math", "max", "(JJ)J", |_, _, args| {
        Ok(Some(JValue::I64(i64_arg(args, 0)?.max(i64_arg(args, 1)?))))
    });
    reg(loader, &state, &mut count, "java/lang/Math", "abs", "(J)J", |_, _, args| {
        Ok(Some(JValue::I64(i64_arg(args, 0)?.wrapping_abs())))
    });
    reg(loader, &state, &mut count, "java/lang/Math", "min", "(DD)D", |_, _, args| {
        Ok(Some(JValue::F64(f64_arg(args, 0)?.min(f64_arg(args, 1)?))))
    });
    reg(loader, &state, &mut count, "java/lang/Math", "max", "(DD)D", |_, _, args| {
        Ok(Some(JValue::F64(f64_arg(args, 0)?.max(f64_arg(args, 1)?))))
    });
    reg(loader, &state, &mut count, "java/lang/Math", "min", "(FF)F", |_, _, args| {
        Ok(Some(JValue::F64(f64::from(f32_arg(args, 0)?.min(f32_arg(args, 1)?)))))
    });
    reg(loader, &state, &mut count, "java/lang/Math", "max", "(FF)F", |_, _, args| {
        Ok(Some(JValue::F64(f64::from(f32_arg(args, 0)?.max(f32_arg(args, 1)?)))))
    });
    let math_d = |loader: &mut ModClassLoader, count: &mut usize, name: &str, kind: u8| {
        for owner in ["java/lang/Math", "java/lang/StrictMath"] {
            reg(loader, &state, count, owner, name, "(D)D", move |_, _, args| {
                let value = match args.first() {
                    Some(JValue::F64(float_value)) => *float_value,
                    Some(JValue::I32(int_value)) => f64::from(*int_value),
                    Some(JValue::I64(long_value)) => *long_value as f64,
                    slot => return Err(format!("Math arg not double: {slot:?}")),
                };
                let out = match kind {
                    0 => value.floor(),
                    1 => value.ceil(),
                    2 => value.sqrt(),
                    3 => value.sin(),
                    4 => value.cos(),
                    5 => value.tan(),
                    6 => value.asin(),
                    7 => value.acos(),
                    8 => value.atan(),
                    9 => value.exp(),
                    10 => value.ln(),
                    11 => value.log10(),
                    12 => value.cbrt(),
                    13 => value.sinh(),
                    14 => value.cosh(),
                    15 => value.tanh(),
                    _ => value.round_ties_even(),
                };
                Ok(Some(JValue::F64(out)))
            });
        }
    };
    math_d(loader, &mut count, "floor", 0);
    math_d(loader, &mut count, "ceil", 1);
    math_d(loader, &mut count, "sqrt", 2);
    math_d(loader, &mut count, "sin", 3);
    math_d(loader, &mut count, "cos", 4);
    math_d(loader, &mut count, "tan", 5);
    math_d(loader, &mut count, "asin", 6);
    math_d(loader, &mut count, "acos", 7);
    math_d(loader, &mut count, "atan", 8);
    math_d(loader, &mut count, "exp", 9);
    math_d(loader, &mut count, "log", 10);
    math_d(loader, &mut count, "log10", 11);
    math_d(loader, &mut count, "cbrt", 12);
    math_d(loader, &mut count, "sinh", 13);
    math_d(loader, &mut count, "cosh", 14);
    math_d(loader, &mut count, "tanh", 15);
    math_d(loader, &mut count, "rint", 16);
    for owner in ["java/lang/Math", "java/lang/StrictMath"] {
        reg(loader, &state, &mut count, owner, "atan2", "(DD)D", |_, _, args| {
            Ok(Some(JValue::F64(f64_arg(args, 0)?.atan2(f64_arg(args, 1)?))))
        });
        reg(loader, &state, &mut count, owner, "hypot", "(DD)D", |_, _, args| {
            Ok(Some(JValue::F64(f64_arg(args, 0)?.hypot(f64_arg(args, 1)?))))
        });
        reg(loader, &state, &mut count, owner, "pow", "(DD)D", |_, _, args| {
            Ok(Some(JValue::F64(f64_arg(args, 0)?.powf(f64_arg(args, 1)?))))
        });
    }
    reg(loader, &state, &mut count, "java/lang/Math", "abs", "(D)D", |_, _, args| {
        Ok(Some(JValue::F64(f64_arg(args, 0)?.abs())))
    });
    reg(loader, &state, &mut count, "java/lang/Math", "abs", "(F)F", |_, _, args| {
        Ok(Some(JValue::F64(f64_arg(args, 0)?.abs())))
    });
    reg(loader, &state, &mut count, "java/lang/Math", "round", "(D)J", |_, _, args| {
        let value = f64_arg(args, 0)?;
        let out = if value.is_nan() { 0_i64 } else { (value + 0.5).floor() as i64 };
        Ok(Some(JValue::I64(out)))
    });
    reg(loader, &state, &mut count, "java/lang/Math", "round", "(F)I", |_, _, args| {
        let value = f64_arg(args, 0)?;
        let out = if value.is_nan() { 0_i32 } else { (value + 0.5).floor() as i32 };
        Ok(Some(JValue::I32(out)))
    });
    for (name, quotient) in [("floorDiv", true), ("floorMod", false)] {
        reg_ctx(loader, &state, &mut count, "java/lang/Math", name, "(II)I", move |loader, _, rt, args| {
            let x = i32_arg(args, 0)?;
            let y = i32_arg(args, 1)?;
            if y == 0 {
                return Err(loader.implicit_exception("java/lang/ArithmeticException", rt));
            }
            // Java rounds toward negative infinity even for negative divisors.
            let rem = x.wrapping_rem(y);
            let adjust = rem != 0 && (x ^ y) < 0;
            let result = if quotient {
                x.wrapping_div(y) - i32::from(adjust)
            } else if adjust {
                rem + y
            } else {
                rem
            };
            Ok(Some(JValue::I32(result)))
        });
    }
    reg(loader, &state, &mut count, "java/lang/Math", "clamp", "(III)I", |_, _, args| {
        let value = i32_arg(args, 0)?;
        let min = i32_arg(args, 1)?;
        let max = i32_arg(args, 2)?;
        if min > max {
            return Err("Math.clamp min > max".to_owned());
        }
        Ok(Some(JValue::I32(value.clamp(min, max))))
    });

    // ---- java/lang/Integer, Long, Boolean ----
    reg(loader, &state, &mut count, "java/lang/Integer", "valueOf", "(I)Ljava/lang/Integer;", |state, rt, args| {
        let mut st = lock(state);
        Ok(Some(alloc_boxed(rt, &mut st, SHIM_CLASS_INTEGER, JValue::I32(i32_arg(args, 0)?))))
    });
    reg(loader, &state, &mut count, "java/lang/Integer", "intValue", "()I", |state, rt, args| {
        let st = lock(state);
        let inner = boxed_inner(rt, &st, args.first().copied().unwrap_or(JValue::Null))?;
        match inner {
            JValue::I32(value) => Ok(Some(JValue::I32(value))),
            JValue::I64(value) => Ok(Some(JValue::I32(value as i32))),
            other => Err(format!("intValue on {other:?}")),
        }
    });
    reg(loader, &state, &mut count, "java/lang/Integer", "parseInt", "(Ljava/lang/String;)I", |_, rt, args| {
        let text = str_arg(rt, args, 0)?;
        text.parse::<i32>().map(|value| Some(JValue::I32(value))).map_err(|_| format!("parseInt: {text:?}"))
    });
    reg(loader, &state, &mut count, "java/lang/Integer", "compare", "(II)I", |_, _, args| {
        Ok(Some(JValue::I32(i32_arg(args, 0)?.cmp(&i32_arg(args, 1)?) as i32)))
    });
    reg(loader, &state, &mut count, "java/lang/Integer", "toString", "(I)Ljava/lang/String;", |_, rt, args| {
        Ok(Some(JValue::Ref(rt.heap.alloc_string(i32_arg(args, 0)?.to_string()))))
    });
    reg(loader, &state, &mut count, "java/lang/Long", "valueOf", "(J)Ljava/lang/Long;", |state, rt, args| {
        let mut st = lock(state);
        Ok(Some(alloc_boxed(rt, &mut st, SHIM_CLASS_LONG, JValue::I64(i64_arg(args, 0)?))))
    });
    reg(loader, &state, &mut count, "java/lang/Long", "longValue", "()J", |state, rt, args| {
        let st = lock(state);
        let inner = boxed_inner(rt, &st, args.first().copied().unwrap_or(JValue::Null))?;
        match inner {
            JValue::I64(value) => Ok(Some(JValue::I64(value))),
            JValue::I32(value) => Ok(Some(JValue::I64(i64::from(value)))),
            other => Err(format!("longValue on {other:?}")),
        }
    });
    reg(loader, &state, &mut count, "java/lang/Long", "compare", "(JJ)I", |_, _, args| {
        Ok(Some(JValue::I32(i64_arg(args, 0)?.cmp(&i64_arg(args, 1)?) as i32)))
    });
    reg(loader, &state, &mut count, "java/lang/Boolean", "valueOf", "(Z)Ljava/lang/Boolean;", |state, rt, args| {
        Ok(Some(boolean_constant(rt, &mut lock(state), i32_arg(args, 0)? != 0)))
    });
    reg(loader, &state, &mut count, "java/lang/Boolean", "booleanValue", "()Z", |state, rt, args| {
        let st = lock(state);
        let inner = boxed_inner(rt, &st, args.first().copied().unwrap_or(JValue::Null))?;
        let truth = match inner {
            JValue::I32(value) => value != 0,
            JValue::I64(value) => value != 0,
            other => return Err(format!("booleanValue on {other:?}")),
        };
        Ok(Some(JValue::I32(i32::from(truth))))
    });

    // ---- java/util/Objects ----
    reg_ctx(loader, &state, &mut count, "java/util/Objects", "requireNonNull", "(Ljava/lang/Object;)Ljava/lang/Object;", |loader, _, rt, args| {
        match args.first() {
            Some(JValue::Null) | None => Err(loader.implicit_exception("java/lang/NullPointerException", rt)),
            Some(JValue::Ref(handle)) if handle.is_null() => Err(loader.implicit_exception("java/lang/NullPointerException", rt)),
            Some(value) => Ok(Some(*value)),
        }
    });
    reg_ctx(loader, &state, &mut count, "java/util/Objects", "requireNonNull", "(Ljava/lang/Object;Ljava/lang/String;)Ljava/lang/Object;", |loader, _, rt, args| {
        match args.first() {
            Some(JValue::Null) | None => Err(loader.implicit_exception("java/lang/NullPointerException", rt)),
            Some(JValue::Ref(handle)) if handle.is_null() => Err(loader.implicit_exception("java/lang/NullPointerException", rt)),
            Some(value) => Ok(Some(*value)),
        }
    });
    object_equality::register(loader, &state, &mut count);
    reg(loader, &state, &mut count, "java/util/Objects", "hashCode", "(Ljava/lang/Object;)I", |state, rt, args| {
        let st = lock(state);
        Ok(Some(JValue::I32(hash_of(rt, &st, args.first().copied().unwrap_or(JValue::Null)))))
    });
    reg(loader, &state, &mut count, "java/util/Objects", "isNull", "(Ljava/lang/Object;)Z", |_, _, args| {
        let is_null = is_null_value(args.first().copied().unwrap_or(JValue::Null));
        Ok(Some(JValue::I32(i32::from(is_null))))
    });
    reg(loader, &state, &mut count, "java/util/Objects", "nonNull", "(Ljava/lang/Object;)Z", |_, _, args| {
        let non_null = !is_null_value(args.first().copied().unwrap_or(JValue::Null));
        Ok(Some(JValue::I32(i32::from(non_null))))
    });

    // ---- java/util/Optional ----
    reg(loader, &state, &mut count, "java/util/Optional", "empty", "()Ljava/util/Optional;", |state, rt, _| {
        let mut st = lock(state);
        Ok(Some(alloc_optional(rt, &mut st, None)))
    });
    reg_ctx(loader, &state, &mut count, "java/util/Optional", "of", "(Ljava/lang/Object;)Ljava/util/Optional;", |loader, state, rt, args| {
        let value = args.first().copied().unwrap_or(JValue::Null);
        if is_null_value(value) {
            return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
        }
        let mut st = lock(state);
        Ok(Some(alloc_optional(rt, &mut st, Some(value))))
    });
    reg(loader, &state, &mut count, "java/util/Optional", "ofNullable", "(Ljava/lang/Object;)Ljava/util/Optional;", |state, rt, args| {
        let value = args.first().copied().unwrap_or(JValue::Null);
        let stored = if is_null_value(value) {
            None
        } else {
            Some(value)
        };
        let mut st = lock(state);
        Ok(Some(alloc_optional(rt, &mut st, stored)))
    });
    reg(loader, &state, &mut count, "java/util/Optional", "isPresent", "()Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let present = matches!(lock(state).optionals.get(&handle.0), Some(Some(_)));
        Ok(Some(JValue::I32(i32::from(present))))
    });
    reg(loader, &state, &mut count, "java/util/Optional", "isEmpty", "()Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let present = matches!(lock(state).optionals.get(&handle.0), Some(Some(_)));
        Ok(Some(JValue::I32(i32::from(!present))))
    });
    reg_ctx(loader, &state, &mut count, "java/util/Optional", "get", "()Ljava/lang/Object;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        match lock(state).optionals.get(&handle.0) {
            Some(Some(value)) => Ok(Some(*value)),
            _ => Err(loader.implicit_exception("java/util/NoSuchElementException", rt)),
        }
    });
    reg(loader, &state, &mut count, "java/util/Optional", "orElse", "(Ljava/lang/Object;)Ljava/lang/Object;", |state, _, args| {
        let handle = recv_handle(args)?;
        match lock(state).optionals.get(&handle.0) {
            Some(Some(value)) => Ok(Some(*value)),
            _ => Ok(args.get(1).copied()),
        }
    });

    // Keep the host list and indexed writes in the same storage. The JDK
    // ArrayList bytecode expects elementData, which host lists do not have.
    for owner in ["java/util/ArrayList", "java/util/List"] {
        reg_ctx(loader, &state, &mut count, owner, "add", "(ILjava/lang/Object;)V", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let index = i32_arg(args, 1)?;
            let value = *args.get(2).ok_or_else(|| "missing list element".to_owned())?;
            let mut st = lock(state);
            let list = st.lists.get_mut(&handle.0).ok_or_else(|| "indexed add on non-list".to_owned())?;
            if index < 0 || index as usize > list.len() {
                drop(st);
                return Err(loader.implicit_exception("java/lang/IndexOutOfBoundsException", rt));
            }
            list.insert(index as usize, value);
            Ok(None)
        });
    }

    // ---- java/util/ArrayList + java/util/List + ConcurrentLinkedQueue (VarHandle CAS native) ----
    for owner in [
        "java/util/ArrayList",
        "java/util/List",
        "java/util/concurrent/ConcurrentLinkedQueue",
    ] {
        reg(loader, &state, &mut count, owner, "<init>", "()V", |state, _, args| {
            let handle = recv_handle(args)?;
            lock(state).lists.insert(handle.0, Vec::new());
            Ok(None)
        });
        reg(loader, &state, &mut count, owner, "<init>", "(I)V", |state, _, args| {
            let handle = recv_handle(args)?;
            lock(state).lists.insert(handle.0, Vec::new());
            Ok(None)
        });
        reg(loader, &state, &mut count, owner, "add", "(Ljava/lang/Object;)Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let value = args.get(1).copied().unwrap_or(JValue::Null);
            lock(state).lists.entry(handle.0).or_default().push(value);
            Ok(Some(JValue::I32(1)))
        });
        reg_ctx(loader, &state, &mut count, owner, "addAll", "(Ljava/util/Collection;)Z", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let source = args.get(1).copied().unwrap_or(JValue::Null);
            let additions = extract_collection_items(loader, state, rt, source);
            let changed = !additions.is_empty();
            lock(state).lists.entry(handle.0).or_default().extend(additions);
            Ok(Some(JValue::I32(i32::from(changed))))
        });
        reg_ctx(loader, &state, &mut count, owner, "get", "(I)Ljava/lang/Object;", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let index = i32_arg(args, 1)?;
            let st = lock(state);
            let list = st.lists.get(&handle.0).ok_or_else(|| "get on non-list".to_owned())?;
            usize::try_from(index).ok().and_then(|i| list.get(i))
                .copied()
                .ok_or_else(|| loader.implicit_exception("java/lang/IndexOutOfBoundsException", rt))
                .map(Some)
        });
        reg_ctx(loader, &state, &mut count, owner, "set", "(ILjava/lang/Object;)Ljava/lang/Object;", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let index = i32_arg(args, 1)?;
            let value = args.get(2).copied().unwrap_or(JValue::Null);
            let mut st = lock(state);
            let list = st.lists.get_mut(&handle.0).ok_or_else(|| "set on non-list".to_owned())?;
            let slot = usize::try_from(index).ok().and_then(|i| list.get_mut(i))
                .ok_or_else(|| loader.implicit_exception("java/lang/IndexOutOfBoundsException", rt))?;
            let old = *slot;
            *slot = value;
            Ok(Some(old))
        });
        reg(loader, &state, &mut count, owner, "subList", "(II)Ljava/util/List;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let from = i32_arg(args, 1)?;
            let to = i32_arg(args, 2)?;
            let items = {
                let st = lock(state);
                let list = st.lists.get(&handle.0).cloned().unwrap_or_default();
                let len = list.len();
                let lo = usize::try_from(from).unwrap_or(0).min(len);
                let hi = usize::try_from(to).unwrap_or(lo).clamp(lo, len);
                list[lo..hi].to_vec()
            };
            let out = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
            lock(state).lists.insert(out.0, items);
            Ok(Some(JValue::Ref(out)))
        });
        reg(loader, &state, &mut count, owner, "size", "()I", |state, _, args| {
            let handle = recv_handle(args)?;
            let size = lock(state).lists.get(&handle.0).map_or(0, Vec::len);
            Ok(Some(JValue::I32(size as i32)))
        });
        reg(loader, &state, &mut count, owner, "isEmpty", "()Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let empty = lock(state).lists.get(&handle.0).is_none_or(Vec::is_empty);
            Ok(Some(JValue::I32(i32::from(empty))))
        });
        reg(loader, &state, &mut count, owner, "contains", "(Ljava/lang/Object;)Z", |state, rt, args| {
            let handle = recv_handle(args)?;
            let needle = args.get(1).copied().unwrap_or(JValue::Null);
            let st = lock(state);
            let found = st.lists.get(&handle.0).is_some_and(|list| {
                list.iter().any(|value| values_equal(rt, &st, *value, needle))
            });
            Ok(Some(JValue::I32(i32::from(found))))
        });
        reg(loader, &state, &mut count, owner, "clear", "()V", |state, _, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            if let Some(list) = st.lists.get_mut(&handle.0) {
                list.clear();
            }
            Ok(None)
        });
        reg(loader, &state, &mut count, owner, "remove", "(I)Ljava/lang/Object;", |state, _, args| {
            let handle = recv_handle(args)?;
            let index = i32_arg(args, 1)?;
            let mut st = lock(state);
            let list = st.lists.get_mut(&handle.0).ok_or_else(|| "remove on non-list".to_owned())?;
            let idx = usize::try_from(index).map_err(|_| format!("list index {index} out of bounds"))?;
            if idx >= list.len() {
                return Err(format!("list index {index} out of bounds"));
            }
            Ok(Some(list.remove(idx)))
        });
        reg(loader, &state, &mut count, owner, "iterator", "()Ljava/util/Iterator;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let snapshot = lock(state).lists.get(&handle.0).cloned().unwrap_or_default();
            let iter_handle = rt.heap.alloc_instance(SHIM_CLASS_ITERATOR, 0);
            lock(state).iterators.insert(iter_handle.0, (snapshot, 0));
            lock(state).iterator_sources.insert(iter_handle.0, handle.0);
            Ok(Some(JValue::Ref(iter_handle)))
        });
        reg(loader, &state, &mut count, owner, "listIterator", "()Ljava/util/ListIterator;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let snapshot = lock(state).lists.get(&handle.0).cloned().unwrap_or_default();
            let iter_handle = rt.heap.alloc_instance(SHIM_CLASS_ITERATOR, 0);
            lock(state).iterators.insert(iter_handle.0, (snapshot, 0));
            lock(state).iterator_sources.insert(iter_handle.0, handle.0);
            Ok(Some(JValue::Ref(iter_handle)))
        });
        reg(loader, &state, &mut count, owner, "listIterator", "(I)Ljava/util/ListIterator;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let start = i32_arg(args, 1)?.max(0) as usize;
            let snapshot = lock(state).lists.get(&handle.0).cloned().unwrap_or_default();
            let cursor = start.min(snapshot.len());
            let iter_handle = rt.heap.alloc_instance(SHIM_CLASS_ITERATOR, 0);
            lock(state).iterators.insert(iter_handle.0, (snapshot, cursor));
            lock(state).iterator_sources.insert(iter_handle.0, handle.0);
            Ok(Some(JValue::Ref(iter_handle)))
        });
    }

    for owner in ["java/util/ArrayList", "java/util/List"] {
        reg_ctx(loader, &state, &mut count, owner, "indexOf", "(Ljava/lang/Object;)I", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let needle = *args.get(1).ok_or_else(|| "indexOf missing argument".to_owned())?;
            let len = lock(state).lists.get(&handle.0).ok_or_else(|| "indexOf on non-list".to_owned())?.len();
            for index in 0..len {
                // Release the lock before equals. It can re-enter the list and
                // replace a later element, which the next comparison must see.
                let item = lock(state).lists.get(&handle.0)
                    .and_then(|list| list.get(index)).copied().unwrap_or(JValue::Null);
                let matched = if is_null_value(needle) {
                    is_null_value(item)
                } else {
                    let receiver = needle.as_ref().ok_or_else(|| "indexOf expected an object".to_owned())?;
                    loader.invoke_equals(receiver, item, rt)?
                };
                if matched {
                    return Ok(Some(JValue::I32(index as i32)));
                }
            }
            Ok(Some(JValue::I32(-1)))
        });
    }

    // ---- java/util/Iterator + java/util/ListIterator ----
    for iter_owner in ["java/util/Iterator", "java/util/ListIterator"] {
        reg(loader, &state, &mut count, iter_owner, "hasNext", "()Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let st = lock(state);
            let has = st.iterators.get(&handle.0).is_some_and(|(items, cursor)| *cursor < items.len());
            Ok(Some(JValue::I32(i32::from(has))))
        });
        reg_ctx(loader, &state, &mut count, iter_owner, "next", "()Ljava/lang/Object;", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            let entry = st.iterators.get_mut(&handle.0).ok_or_else(|| "next on non-iterator".to_owned())?;
            let value = entry.0.get(entry.1).copied().ok_or_else(|| loader.implicit_exception("java/util/NoSuchElementException", rt))?;
            entry.1 += 1;
            if st.services.iterators.contains(&handle.0) {
                drop(st);
                return service_loader::cached(loader, state, rt, value).map(Some);
            }
            Ok(Some(value))
        });
    }
    reg(loader, &state, &mut count, "java/util/ListIterator", "hasPrevious", "()Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        let has = st.iterators.get(&handle.0).is_some_and(|(_, cursor)| *cursor > 0);
        Ok(Some(JValue::I32(i32::from(has))))
    });
    reg_ctx(loader, &state, &mut count, "java/util/ListIterator", "previous", "()Ljava/lang/Object;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        let entry = st.iterators.get_mut(&handle.0).ok_or_else(|| "previous on non-iterator".to_owned())?;
        if entry.1 == 0 {
            return Err(loader.implicit_exception("java/util/NoSuchElementException", rt));
        }
        entry.1 -= 1;
        let value = entry.0.get(entry.1).copied().ok_or_else(|| loader.implicit_exception("java/util/NoSuchElementException", rt))?;
        Ok(Some(value))
    });
    reg(loader, &state, &mut count, "java/util/ListIterator", "nextIndex", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        let idx = lock(state).iterators.get(&handle.0).map_or(0, |(_, cursor)| *cursor as i32);
        Ok(Some(JValue::I32(idx)))
    });
    reg(loader, &state, &mut count, "java/util/ListIterator", "previousIndex", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        let idx = lock(state).iterators.get(&handle.0).map_or(-1, |(_, cursor)| *cursor as i32 - 1);
        Ok(Some(JValue::I32(idx)))
    });

    // Util.make invokes the supplied code exactly once. Keep exceptions and
    // partial mutations visible, including those from a captured lambda.
    reg_ctx(loader, &state, &mut count, "net/minecraft/Util", "make", "(Ljava/util/function/Supplier;)Ljava/lang/Object;", |loader, _, rt, args| {
        let [supplier] = args else { return Err("Util.make requires a supplier".to_owned().into()); };
        let Some(handle) = supplier.as_ref().filter(|h| !h.is_null()) else {
            return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
        };
        loader.invoke_virtual(handle, "get", "()Ljava/lang/Object;", &[], rt)
    });
    reg_ctx(loader, &state, &mut count, "net/minecraft/Util", "make", "(Ljava/lang/Object;Ljava/util/function/Consumer;)Ljava/lang/Object;", |loader, _, rt, args| {
        let [value, consumer] = args else { return Err("Util.make requires an object and consumer".to_owned().into()); };
        if is_null_value(*consumer) {
            return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
        }
        invoke_consumer(loader, rt, *consumer, *value)?;
        Ok(Some(*value))
    });

    // ---- net/minecraft/resources/ResourceLocation ----
    block_properties::register(loader, &state, &mut count);
    class_initialization::register(loader, &state, &mut count);
    class_loading::register(loader, &state, &mut count);
    constant_pool::register(loader, &state, &mut count);
    data_component_type::register(loader, &state, &mut count);
    deferred_helpers::register(loader, &state, &mut count);
    field_handles::register(loader, &state, &mut count);
    heap_buffer::register(loader, &state, &mut count);
    id_resolver::register(loader, &state, &mut count);
    java_logging::register(loader, &state, &mut count);
    location_methods::register(loader, &state, &mut count);
    payload_type::register(loader, &state, &mut count);
    public_fields::register(loader, &state, &mut count);
    reflected_factory::register(loader, &state, &mut count);
    reflected_fields::register(loader, &state, &mut count);
    codec_providers::register(loader, &state, &mut count);
    registry_codecs::register(loader, &state, &mut count);
    registry_holders::register(loader, &state, &mut count);
    sound_events::register(loader, &state, &mut count);
    registry_set_builder::register(loader, &state, &mut count);
    reg_ctx(loader, &state, &mut count, "net/minecraft/resources/ResourceLocation", "fromNamespaceAndPath", "(Ljava/lang/String;Ljava/lang/String;)Lnet/minecraft/resources/ResourceLocation;", |loader, state, rt, args| {
        let namespace = str_arg(rt, args, 0)?;
        let path = str_arg(rt, args, 1)?;
        if !valid_location(&namespace, &path) {
            return Err(loader.implicit_exception("net/minecraft/ResourceLocationException", rt));
        }
        let mut st = lock(state);
        Ok(Some(alloc_location(rt, &mut st, namespace, path)))
    });
    reg_ctx(loader, &state, &mut count, "net/minecraft/resources/ResourceLocation", "parse", "(Ljava/lang/String;)Lnet/minecraft/resources/ResourceLocation;", |loader, state, rt, args| {
        let (namespace, path) = parse_location(&str_arg(rt, args, 0)?);
        if !valid_location(&namespace, &path) {
            return Err(loader.implicit_exception("net/minecraft/ResourceLocationException", rt));
        }
        let mut st = lock(state);
        Ok(Some(alloc_location(rt, &mut st, namespace, path)))
    });
    reg(loader, &state, &mut count, "net/minecraft/resources/ResourceLocation", "withDefaultNamespace", "(Ljava/lang/String;)Lnet/minecraft/resources/ResourceLocation;", |state, rt, args| {
        let path = str_arg(rt, args, 0)?;
        let mut st = lock(state);
        Ok(Some(alloc_location(rt, &mut st, "minecraft".to_owned(), path)))
    });
    reg(loader, &state, &mut count, "net/minecraft/resources/ResourceLocation", "getNamespace", "()Ljava/lang/String;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let ns = lock(state).locations.get(&handle.0).map(|loc| loc.0.clone())
            .ok_or_else(|| "getNamespace on non-ResourceLocation".to_owned())?;
        Ok(Some(JValue::Ref(rt.heap.alloc_string(ns))))
    });
    reg(loader, &state, &mut count, "net/minecraft/resources/ResourceLocation", "getPath", "()Ljava/lang/String;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let path = lock(state).locations.get(&handle.0).map(|loc| loc.1.clone())
            .ok_or_else(|| "getPath on non-ResourceLocation".to_owned())?;
        Ok(Some(JValue::Ref(rt.heap.alloc_string(path))))
    });
    reg(loader, &state, &mut count, "net/minecraft/resources/ResourceLocation", "toString", "()Ljava/lang/String;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let text = lock(state).locations.get(&handle.0)
            .map(|loc| format!("{}:{}", loc.0, loc.1))
            .ok_or_else(|| "toString on non-ResourceLocation".to_owned())?;
        Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
    });
    reg(loader, &state, &mut count, "net/minecraft/resources/ResourceLocation", "equals", "(Ljava/lang/Object;)Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let other = args.get(1).and_then(|value| value.as_ref());
        let st = lock(state);
        let equal = match (st.locations.get(&handle.0), other.and_then(|h| st.locations.get(&h.0))) {
            (Some(a), Some(b)) => a == b,
            _ => other == Some(handle),
        };
        Ok(Some(JValue::I32(i32::from(equal))))
    });

    // ---- net/minecraft/core/BlockPos ----
    reg(loader, &state, &mut count, "net/minecraft/core/BlockPos", "<init>", "(III)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let coords = (i32_arg(args, 1)?, i32_arg(args, 2)?, i32_arg(args, 3)?);
        let mut st = lock(state);
        st.block_positions.insert(handle.0, coords);
        mirror_field(rt, handle, 0, JValue::I32(coords.0));
        mirror_field(rt, handle, 1, JValue::I32(coords.1));
        mirror_field(rt, handle, 2, JValue::I32(coords.2));
        Ok(None)
    });
    for (name, slot) in [("getX", 0_usize), ("getY", 1_usize), ("getZ", 2_usize)] {
        reg(loader, &state, &mut count, "net/minecraft/core/BlockPos", name, "()I", move |state, rt, args| {
            let handle = recv_handle(args)?;
            let st = lock(state);
            let coords = pos_of(rt, &st, handle).ok_or_else(|| format!("{name} on non-BlockPos"))?;
            let value = [coords.0, coords.1, coords.2][slot];
            Ok(Some(JValue::I32(value)))
        });
    }
    let blockpos_move = |loader: &mut ModClassLoader, count: &mut usize, name: &str, dx: i32, dy: i32, dz: i32| {
        let name_owned = name.to_owned();
        reg(loader, &state, count, "net/minecraft/core/BlockPos", name, "()Lnet/minecraft/core/BlockPos;", move |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            let (x, y, z) = pos_of(rt, &st, handle).ok_or_else(|| format!("{name_owned} on non-BlockPos"))?;
            let moved = alloc_block_pos(rt, &mut st, (x.wrapping_add(dx), y.wrapping_add(dy), z.wrapping_add(dz)));
            Ok(Some(JValue::Ref(moved)))
        });
    };
    blockpos_move(loader, &mut count, "above", 0, 1, 0);
    blockpos_move(loader, &mut count, "below", 0, -1, 0);
    blockpos_move(loader, &mut count, "north", 0, 0, -1);
    blockpos_move(loader, &mut count, "south", 0, 0, 1);
    blockpos_move(loader, &mut count, "east", 1, 0, 0);
    blockpos_move(loader, &mut count, "west", -1, 0, 0);
    reg(loader, &state, &mut count, "net/minecraft/core/BlockPos", "offset", "(III)Lnet/minecraft/core/BlockPos;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        let (x, y, z) = pos_of(rt, &st, handle).ok_or_else(|| "offset on non-BlockPos".to_owned())?;
        let moved = alloc_block_pos(rt, &mut st, (
            x.wrapping_add(i32_arg(args, 1)?),
            y.wrapping_add(i32_arg(args, 2)?),
            z.wrapping_add(i32_arg(args, 3)?),
        ));
        Ok(Some(JValue::Ref(moved)))
    });
    // EnumProperty calls StringRepresentable through an interface. External
    // direction constants keep a stable name alongside the numeric id.
    for method in ["getName", "getSerializedName"] {
        reg(loader, &state, &mut count, "net/minecraft/core/Direction", method, "()Ljava/lang/String;", |_, rt, args| {
            let direction = recv_handle(args)?;
            let label = rt.heap.get_field(direction, 1)
                .map_err(|err| format!("missing direction name: {err:?}"))?;
            Ok(Some(label))
        });
    }
    reg(loader, &state, &mut count, "net/minecraft/core/BlockPos", "relative", "(Lnet/minecraft/core/Direction;)Lnet/minecraft/core/BlockPos;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let dir_handle = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "relative direction missing".to_owned())?;
        let mut st = lock(state);
        let (x, y, z) = pos_of(rt, &st, handle).ok_or_else(|| "relative on non-BlockPos".to_owned())?;
        let dir = direction_of(&st, dir_handle).ok_or_else(|| "relative on non-Direction".to_owned())?;
        let moved = alloc_block_pos(rt, &mut st, (
            x.wrapping_add(dir.1),
            y.wrapping_add(dir.2),
            z.wrapping_add(dir.3),
        ));
        Ok(Some(JValue::Ref(moved)))
    });
    reg(loader, &state, &mut count, "net/minecraft/core/BlockPos", "relative", "(Lnet/minecraft/core/Direction;I)Lnet/minecraft/core/BlockPos;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let dir_handle = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "relative direction missing".to_owned())?;
        let distance = i32_arg(args, 2)?;
        let mut st = lock(state);
        let (x, y, z) = pos_of(rt, &st, handle).ok_or_else(|| "relative on non-BlockPos".to_owned())?;
        let dir = direction_of(&st, dir_handle).ok_or_else(|| "relative on non-Direction".to_owned())?;
        let moved = alloc_block_pos(rt, &mut st, (
            x.wrapping_add(dir.1.wrapping_mul(distance)),
            y.wrapping_add(dir.2.wrapping_mul(distance)),
            z.wrapping_add(dir.3.wrapping_mul(distance)),
        ));
        Ok(Some(JValue::Ref(moved)))
    });
    reg(loader, &state, &mut count, "net/minecraft/core/BlockPos", "offset", "(Lnet/minecraft/core/Direction;)Lnet/minecraft/core/BlockPos;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let dir_handle = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "offset direction missing".to_owned())?;
        let mut st = lock(state);
        let (x, y, z) = pos_of(rt, &st, handle).ok_or_else(|| "offset on non-BlockPos".to_owned())?;
        let dir = direction_of(&st, dir_handle).ok_or_else(|| "offset on non-Direction".to_owned())?;
        let moved = alloc_block_pos(rt, &mut st, (
            x.wrapping_add(dir.1),
            y.wrapping_add(dir.2),
            z.wrapping_add(dir.3),
        ));
        Ok(Some(JValue::Ref(moved)))
    });
    reg(loader, &state, &mut count, "net/minecraft/core/BlockPos", "offset", "(Lnet/minecraft/core/Direction;I)Lnet/minecraft/core/BlockPos;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let dir_handle = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "offset direction missing".to_owned())?;
        let distance = i32_arg(args, 2)?;
        let mut st = lock(state);
        let (x, y, z) = pos_of(rt, &st, handle).ok_or_else(|| "offset on non-BlockPos".to_owned())?;
        let dir = direction_of(&st, dir_handle).ok_or_else(|| "offset on non-Direction".to_owned())?;
        let moved = alloc_block_pos(rt, &mut st, (
            x.wrapping_add(dir.1.wrapping_mul(distance)),
            y.wrapping_add(dir.2.wrapping_mul(distance)),
            z.wrapping_add(dir.3.wrapping_mul(distance)),
        ));
        Ok(Some(JValue::Ref(moved)))
    });
    reg(loader, &state, &mut count, "net/minecraft/core/BlockPos", "equals", "(Ljava/lang/Object;)Z", |state, rt, args| {
        let handle = recv_handle(args)?;
        let other = args.get(1).and_then(|value| value.as_ref());
        let st = lock(state);
        let equal = match (pos_of(rt, &st, handle), other.and_then(|h| pos_of(rt, &st, h))) {
            (Some(a), Some(b)) => a == b,
            _ => other == Some(handle),
        };
        Ok(Some(JValue::I32(i32::from(equal))))
    });
    reg(loader, &state, &mut count, "net/minecraft/core/BlockPos", "hashCode", "()I", |state, rt, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        let (x, y, z) = pos_of(rt, &st, handle).ok_or_else(|| "hashCode on non-BlockPos".to_owned())?;
        Ok(Some(JValue::I32(block_pos_hash(x, y, z))))
    });

    // ---- net/minecraft/world/item/ItemStack ----
    reg(loader, &state, &mut count, "net/minecraft/world/item/ItemStack", "<init>", "()V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        set_item_count(rt, &mut st, handle, 0);
        st.item_ids.insert(handle.0, JValue::Null);
        st.item_components.insert(handle.0, HashMap::new());
        Ok(None)
    });
    for desc in [
        "(Lnet/minecraft/world/item/Item;)V",
        "(Lnet/minecraft/world/item/Item;I)V",
        "(Lnet/minecraft/world/level/ItemLike;)V",
        "(Lnet/minecraft/world/level/ItemLike;I)V",
        "(Lnet/minecraft/core/Holder;)V",
    ] {
        reg(loader, &state, &mut count, "net/minecraft/world/item/ItemStack", "<init>", desc, |state, rt, args| {
            let handle = recv_handle(args)?;
            let item = args.get(1).copied().unwrap_or(JValue::Null);
            let count = if args.len() > 2 { i32_arg(args, 2)? } else { 1 };
            let mut st = lock(state);
            set_item_count(rt, &mut st, handle, count);
            st.item_ids.insert(handle.0, item);
            st.item_components.insert(handle.0, HashMap::new());
            mirror_field(rt, handle, 0, item);
            Ok(None)
        });
    }
    reg(loader, &state, &mut count, "net/minecraft/world/item/ItemStack", "isEmpty", "()Z", |state, rt, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        Ok(Some(JValue::I32(i32::from(item_count(rt, &st, handle) == 0))))
    });
    reg(loader, &state, &mut count, "net/minecraft/world/item/ItemStack", "getCount", "()I", |state, rt, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        Ok(Some(JValue::I32(item_count(rt, &st, handle))))
    });
    reg(loader, &state, &mut count, "net/minecraft/world/item/ItemStack", "setCount", "(I)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let count_value = i32_arg(args, 1)?;
        let mut st = lock(state);
        set_item_count(rt, &mut st, handle, count_value);
        Ok(None)
    });
    reg(loader, &state, &mut count, "net/minecraft/world/item/ItemStack", "grow", "(I)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let delta = i32_arg(args, 1)?;
        let mut st = lock(state);
        let current = item_count(rt, &st, handle);
        set_item_count(rt, &mut st, handle, current.wrapping_add(delta));
        Ok(None)
    });
    reg(loader, &state, &mut count, "net/minecraft/world/item/ItemStack", "shrink", "(I)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let delta = i32_arg(args, 1)?;
        let mut st = lock(state);
        let current = item_count(rt, &st, handle);
        set_item_count(rt, &mut st, handle, current.wrapping_sub(delta));
        Ok(None)
    });
    reg(loader, &state, &mut count, "net/minecraft/world/item/ItemStack", "getMaxStackSize", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        let item = st.item_ids.get(&handle.0).copied().unwrap_or(JValue::Null);
        let max_stack = item
            .as_ref()
            .and_then(|h| st.object_props.get(&h.0))
            .and_then(|props| props.get("max_stack_size"))
            .and_then(|value| value.as_i32())
            .unwrap_or(64);
        Ok(Some(JValue::I32(max_stack)))
    });
    reg(loader, &state, &mut count, "net/minecraft/world/item/ItemStack", "getItem", "()Lnet/minecraft/world/item/Item;", |state, rt, args| {
        let handle = recv_handle(args)?;
        Ok(Some(stack_item(rt, &mut lock(state), handle)))
    });
    reg(loader, &state, &mut count, "net/minecraft/world/item/ItemStack", "copy", "()Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        Ok(Some(item_stack_copy(rt, &mut st, handle)))
    });
    reg(loader, &state, &mut count, "net/minecraft/world/item/ItemStack", "copyWithCount", "(I)Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let count_value = i32_arg(args, 1)?;
        let mut st = lock(state);
        let copied = item_stack_copy(rt, &mut st, handle);
        if let Some(copied_handle) = copied.as_ref()
            && Some(copied_handle) != st.empty_stack
        {
            set_item_count(rt, &mut st, copied_handle, count_value);
        }
        Ok(Some(copied))
    });
    reg(loader, &state, &mut count, "net/minecraft/world/item/ItemStack", "is", "(Lnet/minecraft/world/item/Item;)Z", |state, rt, args| {
        let handle = recv_handle(args)?;
        let item = args.get(1).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let own = stack_item(rt, &mut st, handle);
        let equal = item_identity(rt, &st, own) == item_identity(rt, &st, item);
        Ok(Some(JValue::I32(i32::from(equal))))
    });
    reg(loader, &state, &mut count, "net/minecraft/world/item/ItemStack", "get", "(Lnet/minecraft/core/component/DataComponentType;)Ljava/lang/Object;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let component = args.get(1).copied().unwrap_or(JValue::Null);
        let st = lock(state);
        let key = register_component_key(rt, &st, component, Some("dc"));
        let found = st
            .item_components
            .get(&handle.0)
            .and_then(|map| map.get(&key))
            .copied()
            .or_else(|| {
                let item = st.item_ids.get(&handle.0).copied()?;
                let item_handle = item.as_ref()?;
                let components = st.object_props.get(&item_handle.0)?.get("components").copied()?;
                let map_handle = components.as_ref()?;
                st.maps.get(&map_handle.0)?.get(&key).copied()
            });
        Ok(Some(found.unwrap_or(JValue::Null)))
    });
    reg(loader, &state, &mut count, "net/minecraft/world/item/ItemStack", "set", "(Lnet/minecraft/core/component/DataComponentType;Ljava/lang/Object;)Ljava/lang/Object;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let component = args.get(1).copied().unwrap_or(JValue::Null);
        let value = args.get(2).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let key = register_component_key(rt, &st, component, Some("dc"));
        let old = st.item_components.entry(handle.0).or_default().insert(key, value);
        Ok(Some(old.unwrap_or(JValue::Null)))
    });
    reg(loader, &state, &mut count, "net/minecraft/world/item/ItemStack", "has", "(Lnet/minecraft/core/component/DataComponentType;)Z", |state, rt, args| {
        let handle = recv_handle(args)?;
        let component = args.get(1).copied().unwrap_or(JValue::Null);
        let st = lock(state);
        let key = register_component_key(rt, &st, component, Some("dc"));
        let found = st.item_components.get(&handle.0).is_some_and(|map| map.contains_key(&key))
            || (|| {
                let item = st.item_ids.get(&handle.0).copied()?;
                let item_handle = item.as_ref()?;
                let components = st.object_props.get(&item_handle.0)?.get("components").copied()?;
                let map_handle = components.as_ref()?;
                Some(st.maps.get(&map_handle.0)?.contains_key(&key))
            })()
            .unwrap_or(false);
        Ok(Some(JValue::I32(i32::from(found))))
    });
    reg(loader, &state, &mut count, "net/minecraft/world/item/ItemStack", "remove", "(Lnet/minecraft/core/component/DataComponentType;)Ljava/lang/Object;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let component = args.get(1).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let key = register_component_key(rt, &st, component, Some("dc"));
        let old = st.item_components.get_mut(&handle.0).and_then(|map| map.remove(&key));
        Ok(Some(old.unwrap_or(JValue::Null)))
    });
    reg_ctx(loader, &state, &mut count, "net/minecraft/world/item/ItemStack", "has", "(Ljava/util/function/Supplier;)Z", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let supplier = args.get(1).copied().unwrap_or(JValue::Null);
        let component = invoke_supplier(loader, rt, supplier)?;
        let st = lock(state);
        let key = register_component_key(rt, &st, component, Some("dc"));
        let found = st.item_components.get(&handle.0).is_some_and(|map| map.contains_key(&key));
        Ok(Some(JValue::I32(i32::from(found))))
    });
    reg_ctx(loader, &state, &mut count, "net/minecraft/world/item/ItemStack", "get", "(Ljava/util/function/Supplier;)Ljava/lang/Object;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let supplier = args.get(1).copied().unwrap_or(JValue::Null);
        let component = invoke_supplier(loader, rt, supplier)?;
        let st = lock(state);
        let key = register_component_key(rt, &st, component, Some("dc"));
        let found = st.item_components.get(&handle.0).and_then(|map| map.get(&key)).copied();
        Ok(Some(found.unwrap_or(JValue::Null)))
    });
    reg_ctx(loader, &state, &mut count, "net/minecraft/world/item/ItemStack", "set", "(Ljava/util/function/Supplier;Ljava/lang/Object;)Ljava/lang/Object;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let supplier = args.get(1).copied().unwrap_or(JValue::Null);
        let value = args.get(2).copied().unwrap_or(JValue::Null);
        let component = invoke_supplier(loader, rt, supplier)?;
        let mut st = lock(state);
        let key = register_component_key(rt, &st, component, Some("dc"));
        let old = st.item_components.entry(handle.0).or_default().insert(key, value);
        Ok(Some(old.unwrap_or(JValue::Null)))
    });
    reg_ctx(loader, &state, &mut count, "net/minecraft/world/item/ItemStack", "getOrDefault", "(Ljava/util/function/Supplier;Ljava/lang/Object;)Ljava/lang/Object;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let supplier = args.get(1).copied().unwrap_or(JValue::Null);
        let fallback = args.get(2).copied().unwrap_or(JValue::Null);
        let component = invoke_supplier(loader, rt, supplier)?;
        let st = lock(state);
        let key = register_component_key(rt, &st, component, Some("dc"));
        let found = st.item_components.get(&handle.0).and_then(|map| map.get(&key)).copied();
        Ok(Some(found.unwrap_or(fallback)))
    });
    reg(loader, &state, &mut count, "net/minecraft/world/item/ItemStack", "isSameItemSameComponents", "(Lnet/minecraft/world/item/ItemStack;Lnet/minecraft/world/item/ItemStack;)Z", |state, rt, args| {
        let lhs = args.first().and_then(|v| v.as_ref());
        let rhs = args.get(1).and_then(|v| v.as_ref());
        let st = lock(state);
        let same = match (lhs, rhs) {
            (Some(a), Some(b)) => item_stack_set::same_stack(rt, &st, a, b),
            _ => false,
        };
        Ok(Some(JValue::I32(i32::from(same))))
    });
    reg(loader, &state, &mut count, "net/minecraft/world/item/ItemStack", "isSameItem", "(Lnet/minecraft/world/item/ItemStack;Lnet/minecraft/world/item/ItemStack;)Z", |state, rt, args| {
        let lhs = args.first().and_then(|v| v.as_ref());
        let rhs = args.get(1).and_then(|v| v.as_ref());
        let st = lock(state);
        let same = match (lhs, rhs) {
            (Some(a), Some(b)) => {
                let item_a = st.item_ids.get(&a.0).copied().unwrap_or(JValue::Null);
                let item_b = st.item_ids.get(&b.0).copied().unwrap_or(JValue::Null);
                item_identity(rt, &st, item_a) == item_identity(rt, &st, item_b)
            }
            _ => false,
        };
        Ok(Some(JValue::I32(i32::from(same))))
    });

    // ---- net/minecraft/nbt (Pack #4 full tag model) ----
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "<init>", "()V", |state, _, args| {
        let handle = recv_handle(args)?;
        lock(state).nbt_tags.insert(handle.0, NbtTag::Compound(HashMap::new()));
        Ok(None)
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "putInt", "(Ljava/lang/String;I)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let value = i32_arg(args, 2)?;
        let mut st = lock(state);
        let child = alloc_nbt_tag(rt, &mut st, NbtTag::Int(value));
        if let Some(NbtTag::Compound(map)) = st.nbt_tags.get_mut(&handle.0) {
            map.insert(key, child);
        }
        Ok(None)
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "getInt", "(Ljava/lang/String;)I", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let st = lock(state);
        let value = match st.nbt_tags.get(&handle.0).and_then(|tag| match tag {
            NbtTag::Compound(map) => map.get(&key),
            _ => None,
        }).and_then(|child| child.as_ref()).and_then(|child| st.nbt_tags.get(&child.0)) {
            Some(NbtTag::Int(int_value)) => *int_value,
            Some(NbtTag::Short(v)) => i32::from(*v),
            Some(NbtTag::Byte(v)) => i32::from(*v),
            _ => 0,
        };
        Ok(Some(JValue::I32(value)))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "putString", "(Ljava/lang/String;Ljava/lang/String;)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let value = str_arg(rt, args, 2)?;
        let mut st = lock(state);
        let child = alloc_nbt_tag(rt, &mut st, NbtTag::String(value));
        if let Some(NbtTag::Compound(map)) = st.nbt_tags.get_mut(&handle.0) {
            map.insert(key, child);
        }
        Ok(None)
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "getString", "(Ljava/lang/String;)Ljava/lang/String;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let st = lock(state);
        let value = match st.nbt_tags.get(&handle.0).and_then(|tag| match tag {
            NbtTag::Compound(map) => map.get(&key),
            _ => None,
        }).and_then(|child| child.as_ref()).and_then(|child| st.nbt_tags.get(&child.0)) {
            Some(NbtTag::String(text)) => text.clone(),
            _ => String::new(),
        };
        Ok(Some(JValue::Ref(rt.heap.alloc_string(value))))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "putBoolean", "(Ljava/lang/String;Z)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let value = i32_arg(args, 2)? != 0;
        let mut st = lock(state);
        let child = alloc_nbt_tag(rt, &mut st, NbtTag::Byte(i8::from(value)));
        if let Some(NbtTag::Compound(map)) = st.nbt_tags.get_mut(&handle.0) {
            map.insert(key, child);
        }
        Ok(None)
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "getBoolean", "(Ljava/lang/String;)Z", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let st = lock(state);
        let value = matches!(
            st.nbt_tags.get(&handle.0).and_then(|tag| match tag {
                NbtTag::Compound(map) => map.get(&key),
                _ => None,
            }).and_then(|child| child.as_ref()).and_then(|child| st.nbt_tags.get(&child.0)),
            Some(NbtTag::Byte(v)) if *v != 0
        );
        Ok(Some(JValue::I32(i32::from(value))))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "contains", "(Ljava/lang/String;)Z", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let st = lock(state);
        let found = matches!(st.nbt_tags.get(&handle.0), Some(NbtTag::Compound(map)) if map.contains_key(&key));
        Ok(Some(JValue::I32(i32::from(found))))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "contains", "(Ljava/lang/String;I)Z", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let wanted = i32_arg(args, 2)? as i8;
        let st = lock(state);
        let found = st.nbt_tags.get(&handle.0).and_then(|tag| match tag {
            NbtTag::Compound(map) => map.get(&key),
            _ => None,
        }).and_then(|child| child.as_ref()).and_then(|child| st.nbt_tags.get(&child.0))
            .is_some_and(|child| child.type_id() == wanted);
        Ok(Some(JValue::I32(i32::from(found))))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "remove", "(Ljava/lang/String;)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let mut st = lock(state);
        if let Some(NbtTag::Compound(map)) = st.nbt_tags.get_mut(&handle.0) {
            map.remove(&key);
        }
        Ok(None)
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "remove", "(Ljava/lang/String;)Lnet/minecraft/nbt/Tag;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let mut st = lock(state);
        let old = match st.nbt_tags.get_mut(&handle.0) {
            Some(NbtTag::Compound(map)) => map.remove(&key),
            _ => None,
        };
        Ok(Some(old.unwrap_or(JValue::Null)))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "put", "(Ljava/lang/String;Lnet/minecraft/nbt/Tag;)Lnet/minecraft/nbt/Tag;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let value = args.get(2).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let stored = if value.as_ref().is_some_and(|h| st.nbt_tags.contains_key(&h.0)) {
            value
        } else if value.as_ref().is_some() {
            nbt_deep_copy(rt, &mut st, value)
        } else {
            JValue::Null
        };
        let old = match st.nbt_tags.get_mut(&handle.0) {
            Some(NbtTag::Compound(map)) => map.insert(key, stored),
            _ => None,
        };
        Ok(Some(old.unwrap_or(JValue::Null)))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "get", "(Ljava/lang/String;)Lnet/minecraft/nbt/Tag;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let st = lock(state);
        let found = match st.nbt_tags.get(&handle.0) {
            Some(NbtTag::Compound(map)) => map.get(&key).copied().unwrap_or(JValue::Null),
            _ => JValue::Null,
        };
        Ok(Some(found))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "size", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        let size = match lock(state).nbt_tags.get(&handle.0) {
            Some(NbtTag::Compound(map)) => map.len(),
            _ => 0,
        };
        Ok(Some(JValue::I32(size as i32)))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "isEmpty", "()Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let empty = match lock(state).nbt_tags.get(&handle.0) {
            Some(NbtTag::Compound(map)) => map.is_empty(),
            _ => true,
        };
        Ok(Some(JValue::I32(i32::from(empty))))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "copy", "()Lnet/minecraft/nbt/CompoundTag;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        let copied = nbt_deep_copy(rt, &mut st, JValue::Ref(handle));
        Ok(Some(copied))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "getAllKeys", "()Ljava/util/Set;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let keys: Vec<String> = match lock(state).nbt_tags.get(&handle.0) {
            Some(NbtTag::Compound(map)) => map.keys().cloned().collect(),
            _ => Vec::new(),
        };
        let key_values: Vec<JValue> = keys
            .into_iter()
            .map(|key| JValue::Ref(rt.heap.alloc_string(key)))
            .collect();
        let mut st = lock(state);
        Ok(Some(alloc_hash_set(rt, &mut st, key_values)))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "putByte", "(Ljava/lang/String;B)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let value = i32_arg(args, 2)? as i8;
        let mut st = lock(state);
        let child = alloc_nbt_tag(rt, &mut st, NbtTag::Byte(value));
        if let Some(NbtTag::Compound(map)) = st.nbt_tags.get_mut(&handle.0) {
            map.insert(key, child);
        }
        Ok(None)
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "getByte", "(Ljava/lang/String;)B", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let st = lock(state);
        let value = match st.nbt_tags.get(&handle.0).and_then(|tag| match tag {
            NbtTag::Compound(map) => map.get(&key),
            _ => None,
        }).and_then(|child| child.as_ref()).and_then(|child| st.nbt_tags.get(&child.0)) {
            Some(NbtTag::Byte(v)) => *v,
            _ => 0,
        };
        Ok(Some(JValue::I32(i32::from(value))))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "putShort", "(Ljava/lang/String;S)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let value = i32_arg(args, 2)? as i16;
        let mut st = lock(state);
        let child = alloc_nbt_tag(rt, &mut st, NbtTag::Short(value));
        if let Some(NbtTag::Compound(map)) = st.nbt_tags.get_mut(&handle.0) {
            map.insert(key, child);
        }
        Ok(None)
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "getShort", "(Ljava/lang/String;)S", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let st = lock(state);
        let value = match st.nbt_tags.get(&handle.0).and_then(|tag| match tag {
            NbtTag::Compound(map) => map.get(&key),
            _ => None,
        }).and_then(|child| child.as_ref()).and_then(|child| st.nbt_tags.get(&child.0)) {
            Some(NbtTag::Short(v)) => i32::from(*v),
            _ => 0,
        };
        Ok(Some(JValue::I32(value)))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "putLong", "(Ljava/lang/String;J)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let value = i64_arg(args, 2)?;
        let mut st = lock(state);
        let child = alloc_nbt_tag(rt, &mut st, NbtTag::Long(value));
        if let Some(NbtTag::Compound(map)) = st.nbt_tags.get_mut(&handle.0) {
            map.insert(key, child);
        }
        Ok(None)
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "getLong", "(Ljava/lang/String;)J", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let st = lock(state);
        let value = match st.nbt_tags.get(&handle.0).and_then(|tag| match tag {
            NbtTag::Compound(map) => map.get(&key),
            _ => None,
        }).and_then(|child| child.as_ref()).and_then(|child| st.nbt_tags.get(&child.0)) {
            Some(NbtTag::Long(v)) => *v,
            _ => 0,
        };
        Ok(Some(JValue::I64(value)))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "putFloat", "(Ljava/lang/String;F)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let value = f32_arg(args, 2)?;
        let mut st = lock(state);
        let child = alloc_nbt_tag(rt, &mut st, NbtTag::Float(value));
        if let Some(NbtTag::Compound(map)) = st.nbt_tags.get_mut(&handle.0) {
            map.insert(key, child);
        }
        Ok(None)
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "getFloat", "(Ljava/lang/String;)F", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let st = lock(state);
        let value = match st.nbt_tags.get(&handle.0).and_then(|tag| match tag {
            NbtTag::Compound(map) => map.get(&key),
            _ => None,
        }).and_then(|child| child.as_ref()).and_then(|child| st.nbt_tags.get(&child.0)) {
            Some(NbtTag::Float(v)) => f64::from(*v),
            _ => 0.0,
        };
        Ok(Some(JValue::F64(value)))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "putDouble", "(Ljava/lang/String;D)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let value = f64_arg(args, 2)?;
        let mut st = lock(state);
        let child = alloc_nbt_tag(rt, &mut st, NbtTag::Double(value));
        if let Some(NbtTag::Compound(map)) = st.nbt_tags.get_mut(&handle.0) {
            map.insert(key, child);
        }
        Ok(None)
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "getDouble", "(Ljava/lang/String;)D", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let st = lock(state);
        let value = match st.nbt_tags.get(&handle.0).and_then(|tag| match tag {
            NbtTag::Compound(map) => map.get(&key),
            _ => None,
        }).and_then(|child| child.as_ref()).and_then(|child| st.nbt_tags.get(&child.0)) {
            Some(NbtTag::Double(v)) => *v,
            Some(NbtTag::Float(v)) => f64::from(*v),
            _ => 0.0,
        };
        Ok(Some(JValue::F64(value)))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "putUUID", "(Ljava/lang/String;Ljava/util/UUID;)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let uuid_handle = args.get(2).and_then(|v| v.as_ref()).ok_or_else(|| "putUUID uuid missing".to_owned())?;
        let mut st = lock(state);
        let (msb, lsb) = uuid_bits(&st, uuid_handle).ok_or_else(|| "putUUID arg not UUID".to_owned())?;
        let parts = vec![
            (msb >> 32) as i32,
            msb as i32,
            (lsb >> 32) as i32,
            lsb as i32,
        ];
        let child = alloc_nbt_tag(rt, &mut st, NbtTag::IntArray(parts));
        if let Some(NbtTag::Compound(map)) = st.nbt_tags.get_mut(&handle.0) {
            map.insert(key, child);
        }
        Ok(None)
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "getUUID", "(Ljava/lang/String;)Ljava/util/UUID;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let mut st = lock(state);
        let parts = match st.nbt_tags.get(&handle.0).and_then(|tag| match tag {
            NbtTag::Compound(map) => map.get(&key),
            _ => None,
        }).and_then(|child| child.as_ref()).and_then(|child| st.nbt_tags.get(&child.0)) {
            Some(NbtTag::IntArray(values)) if values.len() == 4 => values.clone(),
            _ => vec![0, 0, 0, 0],
        };
        let msb = ((parts[0] as u32 as u64) << 32 | parts[1] as u32 as u64) as i64;
        let lsb = ((parts[2] as u32 as u64) << 32 | parts[3] as u32 as u64) as i64;
        Ok(Some(alloc_uuid(rt, &mut st, msb, lsb)))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "putIntArray", "(Ljava/lang/String;[I)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let mut values = Vec::new();
        if let Some(array) = args.get(2).and_then(|v| v.as_ref()) {
            let len = array_len_of(rt, array).unwrap_or(0);
            for index in 0..len {
                values.push(array_elem_of(rt, array, index).and_then(|v| v.as_i32()).unwrap_or(0));
            }
        }
        let mut st = lock(state);
        let child = alloc_nbt_tag(rt, &mut st, NbtTag::IntArray(values));
        if let Some(NbtTag::Compound(map)) = st.nbt_tags.get_mut(&handle.0) {
            map.insert(key, child);
        }
        Ok(None)
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "getIntArray", "(Ljava/lang/String;)[I", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let values = {
            let st = lock(state);
            match st.nbt_tags.get(&handle.0).and_then(|tag| match tag {
                NbtTag::Compound(map) => map.get(&key),
                _ => None,
            }).and_then(|child| child.as_ref()).and_then(|child| st.nbt_tags.get(&child.0)) {
                Some(NbtTag::IntArray(values)) => values.clone(),
                _ => Vec::new(),
            }
        };
        let array = rt.heap.alloc_int_array(values.len());
        for (index, value) in values.iter().enumerate() {
            let _ = rt.heap.int_array_set(array, index, *value);
        }
        Ok(Some(JValue::Ref(array)))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "putByteArray", "(Ljava/lang/String;[B)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let mut values = Vec::new();
        if let Some(array) = args.get(2).and_then(|v| v.as_ref()) {
            let len = array_len_of(rt, array).unwrap_or(0);
            for index in 0..len {
                values.push(array_elem_of(rt, array, index).and_then(|v| v.as_i32()).unwrap_or(0) as i8);
            }
        }
        let mut st = lock(state);
        let child = alloc_nbt_tag(rt, &mut st, NbtTag::ByteArray(values));
        if let Some(NbtTag::Compound(map)) = st.nbt_tags.get_mut(&handle.0) {
            map.insert(key, child);
        }
        Ok(None)
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "getByteArray", "(Ljava/lang/String;)[B", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let values = {
            let st = lock(state);
            match st.nbt_tags.get(&handle.0).and_then(|tag| match tag {
                NbtTag::Compound(map) => map.get(&key),
                _ => None,
            }).and_then(|child| child.as_ref()).and_then(|child| st.nbt_tags.get(&child.0)) {
                Some(NbtTag::ByteArray(values)) => values.clone(),
                _ => Vec::new(),
            }
        };
        let array_values: Vec<JValue> = values.iter().map(|v| JValue::I32(i32::from(*v))).collect();
        Ok(Some(alloc_object_array(rt, &array_values)))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "putLongArray", "(Ljava/lang/String;[J)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let mut values = Vec::new();
        if let Some(array) = args.get(2).and_then(|v| v.as_ref()) {
            let len = array_len_of(rt, array).unwrap_or(0);
            for index in 0..len {
                values.push(array_elem_of(rt, array, index).and_then(|v| v.as_i64()).unwrap_or(0));
            }
        }
        let mut st = lock(state);
        let child = alloc_nbt_tag(rt, &mut st, NbtTag::LongArray(values));
        if let Some(NbtTag::Compound(map)) = st.nbt_tags.get_mut(&handle.0) {
            map.insert(key, child);
        }
        Ok(None)
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "getLongArray", "(Ljava/lang/String;)[J", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let values = {
            let st = lock(state);
            match st.nbt_tags.get(&handle.0).and_then(|tag| match tag {
                NbtTag::Compound(map) => map.get(&key),
                _ => None,
            }).and_then(|child| child.as_ref()).and_then(|child| st.nbt_tags.get(&child.0)) {
                Some(NbtTag::LongArray(values)) => values.clone(),
                _ => Vec::new(),
            }
        };
        let array_values: Vec<JValue> = values.iter().map(|v| JValue::I64(*v)).collect();
        Ok(Some(alloc_object_array(rt, &array_values)))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "getCompound", "(Ljava/lang/String;)Lnet/minecraft/nbt/CompoundTag;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let mut st = lock(state);
        let existing = match st.nbt_tags.get(&handle.0) {
            Some(NbtTag::Compound(map)) => map.get(&key).copied(),
            _ => None,
        };
        if let Some(child) = existing
            && child.as_ref().is_some_and(|h| matches!(st.nbt_tags.get(&h.0), Some(NbtTag::Compound(_))))
        {
            return Ok(Some(child));
        }
        let child = alloc_nbt_compound(rt, &mut st);
        if let Some(NbtTag::Compound(map)) = st.nbt_tags.get_mut(&handle.0) {
            map.insert(key, child);
        }
        Ok(Some(child))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "getList", "(Ljava/lang/String;I)Lnet/minecraft/nbt/ListTag;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = str_arg(rt, args, 1)?;
        let mut st = lock(state);
        let existing = match st.nbt_tags.get(&handle.0) {
            Some(NbtTag::Compound(map)) => map.get(&key).copied(),
            _ => None,
        };
        if let Some(child) = existing
            && child.as_ref().is_some_and(|h| matches!(st.nbt_tags.get(&h.0), Some(NbtTag::List(_))))
        {
            return Ok(Some(child));
        }
        let child = alloc_nbt_list(rt, &mut st, Vec::new());
        if let Some(NbtTag::Compound(map)) = st.nbt_tags.get_mut(&handle.0) {
            map.insert(key, child);
        }
        Ok(Some(child))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "merge", "(Lnet/minecraft/nbt/CompoundTag;)Lnet/minecraft/nbt/CompoundTag;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let other_handle = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "merge other missing".to_owned())?;
        let mut st = lock(state);
        let other = match st.nbt_tags.get(&other_handle.0).cloned() {
            Some(NbtTag::Compound(map)) => map,
            _ => HashMap::new(),
        };
        for (key, value) in other {
            let copied = nbt_deep_copy(rt, &mut st, value);
            if let Some(NbtTag::Compound(map)) = st.nbt_tags.get_mut(&handle.0) {
                map.insert(key, copied);
            }
        }
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "toString", "()Ljava/lang/String;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let text = nbt_stringify(&lock(state), JValue::Ref(handle));
        Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/CompoundTag", "hashCode", "()I", |state, rt, args| {
        let handle = recv_handle(args)?;
        let text = nbt_stringify(&lock(state), JValue::Ref(handle));
        let _ = rt;
        Ok(Some(JValue::I32(java_hash(&text))))
    });

    // ---- ListTag / primitive tags / Tag ----
    reg(loader, &state, &mut count, "net/minecraft/nbt/ListTag", "<init>", "()V", |state, _, args| {
        let handle = recv_handle(args)?;
        lock(state).nbt_tags.insert(handle.0, NbtTag::List(Vec::new()));
        Ok(None)
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/ListTag", "add", "(Ljava/lang/Object;)Z", |state, rt, args| {
        let handle = recv_handle(args)?;
        let value = args.get(1).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let stored = nbt_wrap_value(rt, &mut st, value);
        if let Some(NbtTag::List(items)) = st.nbt_tags.get_mut(&handle.0) {
            items.push(stored);
        }
        Ok(Some(JValue::I32(1)))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/ListTag", "size", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        let size = match lock(state).nbt_tags.get(&handle.0) {
            Some(NbtTag::List(items)) => items.len(),
            _ => 0,
        };
        Ok(Some(JValue::I32(size as i32)))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/ListTag", "isEmpty", "()Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let empty = match lock(state).nbt_tags.get(&handle.0) {
            Some(NbtTag::List(items)) => items.is_empty(),
            _ => true,
        };
        Ok(Some(JValue::I32(i32::from(empty))))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/ListTag", "get", "(I)Lnet/minecraft/nbt/Tag;", |state, _, args| {
        let handle = recv_handle(args)?;
        let index = i32_arg(args, 1)?;
        let value = match lock(state).nbt_tags.get(&handle.0) {
            Some(NbtTag::List(items)) => items
                .get(usize::try_from(index).unwrap_or(usize::MAX))
                .copied()
                .unwrap_or(JValue::Null),
            _ => JValue::Null,
        };
        Ok(Some(value))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/ListTag", "getCompound", "(I)Lnet/minecraft/nbt/CompoundTag;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let index = i32_arg(args, 1)? as usize;
        let mut st = lock(state);
        let existing = match st.nbt_tags.get(&handle.0) {
            Some(NbtTag::List(items)) => items.get(index).copied(),
            _ => None,
        };
        if let Some(child) = existing
            && child.as_ref().is_some_and(|h| matches!(st.nbt_tags.get(&h.0), Some(NbtTag::Compound(_))))
        {
            return Ok(Some(child));
        }
        Ok(Some(alloc_nbt_compound(rt, &mut st)))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/ListTag", "getString", "(I)Ljava/lang/String;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let index = i32_arg(args, 1)?;
        let resolved = {
            let st = lock(state);
            match st.nbt_tags.get(&handle.0) {
                Some(NbtTag::List(items)) => items
                    .get(usize::try_from(index).unwrap_or(usize::MAX))
                    .and_then(|item| item.as_ref())
                    .and_then(|h| st.nbt_tags.get(&h.0))
                    .map(|tag| match tag {
                        NbtTag::String(text) => text.clone(),
                        NbtTag::Byte(v) => v.to_string(),
                        NbtTag::Short(v) => v.to_string(),
                        NbtTag::Int(v) => v.to_string(),
                        NbtTag::Long(v) => v.to_string(),
                        NbtTag::Float(v) => v.to_string(),
                        NbtTag::Double(v) => v.to_string(),
                        _ => String::new(),
                    })
                    .unwrap_or_default(),
                _ => String::new(),
            }
        };
        Ok(Some(JValue::Ref(rt.heap.alloc_string(resolved))))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/ListTag", "stream", "()Ljava/util/stream/Stream;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let items = match lock(state).nbt_tags.get(&handle.0) {
            Some(NbtTag::List(items)) => items.clone(),
            _ => Vec::new(),
        };
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, items)))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/ListTag", "iterator", "()Ljava/util/Iterator;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let items = match lock(state).nbt_tags.get(&handle.0) {
            Some(NbtTag::List(items)) => items.clone(),
            _ => Vec::new(),
        };
        let iter_handle = rt.heap.alloc_instance(SHIM_CLASS_ITERATOR, 0);
        lock(state).iterators.insert(iter_handle.0, (items, 0));
        Ok(Some(JValue::Ref(iter_handle)))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/ListTag", "clear", "()V", |state, _, args| {
        let handle = recv_handle(args)?;
        if let Some(NbtTag::List(items)) = lock(state).nbt_tags.get_mut(&handle.0) {
            items.clear();
        }
        Ok(None)
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/ListTag", "copy", "()Lnet/minecraft/nbt/ListTag;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        let copied = nbt_deep_copy(rt, &mut st, JValue::Ref(handle));
        Ok(Some(copied))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/Tag", "getId", "()B", |state, _, args| {
        let handle = recv_handle(args)?;
        let id = lock(state).nbt_tags.get(&handle.0).map_or(0, NbtTag::type_id);
        Ok(Some(JValue::I32(i32::from(id))))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/Tag", "equals", "(Ljava/lang/Object;)Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let other = args.get(1).copied().unwrap_or(JValue::Null);
        let st = lock(state);
        Ok(Some(JValue::I32(i32::from(nbt_equal(&st, JValue::Ref(handle), other)))))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/Tag", "toString", "()Ljava/lang/String;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let text = nbt_stringify(&lock(state), JValue::Ref(handle));
        Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
    });
    for (owner, type_name) in [
        ("net/minecraft/nbt/ByteTag", "Byte"),
        ("net/minecraft/nbt/ShortTag", "Short"),
        ("net/minecraft/nbt/IntTag", "Int"),
        ("net/minecraft/nbt/LongTag", "Long"),
        ("net/minecraft/nbt/FloatTag", "Float"),
        ("net/minecraft/nbt/DoubleTag", "Double"),
        ("net/minecraft/nbt/StringTag", "String"),
    ] {
        let _ = type_name;
        reg(loader, &state, &mut count, owner, "getId", "()B", |state, _, args| {
            let handle = recv_handle(args)?;
            let id = lock(state).nbt_tags.get(&handle.0).map_or(0, NbtTag::type_id);
            Ok(Some(JValue::I32(i32::from(id))))
        });
        reg(loader, &state, &mut count, owner, "equals", "(Ljava/lang/Object;)Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let other = args.get(1).copied().unwrap_or(JValue::Null);
            let st = lock(state);
            Ok(Some(JValue::I32(i32::from(nbt_equal(&st, JValue::Ref(handle), other)))))
        });
    }
    reg(loader, &state, &mut count, "net/minecraft/nbt/ByteTag", "valueOf", "(Z)Lnet/minecraft/nbt/ByteTag;", |state, rt, args| {
        let value = i8::from(i32_arg(args, 0)? != 0);
        let mut st = lock(state);
        Ok(Some(alloc_nbt_tag(rt, &mut st, NbtTag::Byte(value))))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/ByteTag", "valueOf", "(B)Lnet/minecraft/nbt/ByteTag;", |state, rt, args| {
        let value = i32_arg(args, 0)? as i8;
        let mut st = lock(state);
        Ok(Some(alloc_nbt_tag(rt, &mut st, NbtTag::Byte(value))))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/ByteTag", "getAsByte", "()B", |state, _, args| {
        let handle = recv_handle(args)?;
        let value = match lock(state).nbt_tags.get(&handle.0) {
            Some(NbtTag::Byte(v)) => i32::from(*v),
            _ => 0,
        };
        Ok(Some(JValue::I32(value)))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/StringTag", "valueOf", "(Ljava/lang/String;)Lnet/minecraft/nbt/StringTag;", |state, rt, args| {
        let value = str_arg(rt, args, 0)?;
        let mut st = lock(state);
        Ok(Some(alloc_nbt_tag(rt, &mut st, NbtTag::String(value))))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/StringTag", "getAsString", "()Ljava/lang/String;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let value = match lock(state).nbt_tags.get(&handle.0) {
            Some(NbtTag::String(text)) => text.clone(),
            _ => String::new(),
        };
        Ok(Some(JValue::Ref(rt.heap.alloc_string(value))))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/IntTag", "valueOf", "(I)Lnet/minecraft/nbt/IntTag;", |state, rt, args| {
        let value = i32_arg(args, 0)?;
        let mut st = lock(state);
        Ok(Some(alloc_nbt_tag(rt, &mut st, NbtTag::Int(value))))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/IntTag", "getAsInt", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        let value = match lock(state).nbt_tags.get(&handle.0) {
            Some(NbtTag::Int(v)) => *v,
            _ => 0,
        };
        Ok(Some(JValue::I32(value)))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/LongTag", "valueOf", "(J)Lnet/minecraft/nbt/LongTag;", |state, rt, args| {
        let value = i64_arg(args, 0)?;
        let mut st = lock(state);
        Ok(Some(alloc_nbt_tag(rt, &mut st, NbtTag::Long(value))))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/LongTag", "getAsLong", "()J", |state, _, args| {
        let handle = recv_handle(args)?;
        let value = match lock(state).nbt_tags.get(&handle.0) {
            Some(NbtTag::Long(v)) => *v,
            _ => 0,
        };
        Ok(Some(JValue::I64(value)))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/FloatTag", "valueOf", "(F)Lnet/minecraft/nbt/FloatTag;", |state, rt, args| {
        let value = f32_arg(args, 0)?;
        let mut st = lock(state);
        Ok(Some(alloc_nbt_tag(rt, &mut st, NbtTag::Float(value))))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/DoubleTag", "valueOf", "(D)Lnet/minecraft/nbt/DoubleTag;", |state, rt, args| {
        let value = f64_arg(args, 0)?;
        let mut st = lock(state);
        Ok(Some(alloc_nbt_tag(rt, &mut st, NbtTag::Double(value))))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/TagParser", "parseTag", "(Ljava/lang/String;)Lnet/minecraft/nbt/CompoundTag;", |state, rt, args| {
        let text = str_arg(rt, args, 0)?;
        let mut parser = SnbtParser { bytes: text.as_bytes(), pos: 0 };
        let parsed = parser.parse_value().map_err(|err| format!("TagParser: {err}"))?;
        let mut st = lock(state);
        let value = parsed_to_nbt(rt, &mut st, &parsed);
        if let Some(handle) = value.as_ref()
            && matches!(st.nbt_tags.get(&handle.0), Some(NbtTag::Compound(_)))
        {
            return Ok(Some(value));
        }
        let compound = alloc_nbt_compound(rt, &mut st);
        if let Some(handle) = compound.as_ref() {
            st.nbt_tags.insert(handle.0, NbtTag::Compound(HashMap::new()));
        }
        Ok(Some(compound))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/NbtIo", "read", "(Ljava/nio/file/Path;)Lnet/minecraft/nbt/CompoundTag;", |state, rt, args| {
        let path_arg = args.first().copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let path_key = path_arg
            .as_ref()
            .and_then(|h| st.files.get(&h.0).cloned())
            .unwrap_or_default();
        if let Some(existing) = st.nbt_files.get(&path_key).copied() {
            let copied = nbt_deep_copy(rt, &mut st, existing);
            return Ok(Some(copied));
        }
        Ok(Some(alloc_nbt_compound(rt, &mut st)))
    });
    reg(loader, &state, &mut count, "net/minecraft/nbt/NbtIo", "write", "(Lnet/minecraft/nbt/CompoundTag;Ljava/nio/file/Path;)V", |state, rt, args| {
        let tag = args.first().copied().unwrap_or(JValue::Null);
        let path_arg = args.get(1).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let path_key = path_arg
            .as_ref()
            .and_then(|h| st.files.get(&h.0).cloned())
            .unwrap_or_default();
        let copied = nbt_deep_copy(rt, &mut st, tag);
        st.nbt_files.insert(path_key, copied);
        Ok(None)
    });

    // ---- net/minecraft/world/level/Level (stateful shims in Pack #3) ----

    // ---- Shim Pack #2: java/lang/Enum ----
    reg(loader, &state, &mut count, "java/lang/Enum", "<init>", "(Ljava/lang/String;I)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let name = str_arg(rt, args, 1)?;
        let ordinal = i32_arg(args, 2)?;
        lock(state).enums.insert(handle.0, (name, ordinal));
        Ok(None)
    });
    reg(loader, &state, &mut count, "java/lang/Enum", "name", "()Ljava/lang/String;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let name = lock(state).enums.get(&handle.0).map(|e| e.0.clone()).unwrap_or_default();
        Ok(Some(JValue::Ref(rt.heap.alloc_string(name))))
    });
    reg(loader, &state, &mut count, "java/lang/Enum", "ordinal", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        let ordinal = lock(state).enums.get(&handle.0).map_or(0, |e| e.1);
        Ok(Some(JValue::I32(ordinal)))
    });
    reg(loader, &state, &mut count, "java/lang/Enum", "toString", "()Ljava/lang/String;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let name = lock(state).enums.get(&handle.0).map(|e| e.0.clone()).unwrap_or_default();
        Ok(Some(JValue::Ref(rt.heap.alloc_string(name))))
    });
    reg(loader, &state, &mut count, "java/lang/Enum", "equals", "(Ljava/lang/Object;)Z", |_, _, args| {
        let handle = recv_handle(args)?;
        let other = args.get(1).and_then(|v| v.as_ref());
        Ok(Some(JValue::I32(i32::from(other == Some(handle)))))
    });

    // ---- Shim Pack #2: java/lang/Class ----
    reg_ctx(loader, &state, &mut count, "java/lang/Class", "getName", "()Ljava/lang/String;", |loader, _, rt, args| {
        let name = loader.class_name_of_object(recv_handle(args)?)
            .ok_or_else(|| "Class.getName requires a class mirror".to_owned())?;
        Ok(Some(JValue::Ref(rt.heap.alloc_string(name.replace('/', ".")))))
    });
    reg_ctx(loader, &state, &mut count, "java/lang/Class", "getSimpleName", "()Ljava/lang/String;", |loader, _, rt, args| {
        let name = loader.class_name_of_object(recv_handle(args)?)
            .ok_or_else(|| "Class.getSimpleName requires a class mirror".to_owned())?;
        let tail = name.rsplit(['/', '.']).next().unwrap_or(name);
        let simple = tail.rsplit(['$']).next().unwrap_or(tail).to_owned();
        Ok(Some(JValue::Ref(rt.heap.alloc_string(simple))))
    });

    // ---- Shim Pack #2: java/util/Arrays ----
    reg(loader, &state, &mut count, "java/util/Arrays", "asList", "([Ljava/lang/Object;)Ljava/util/List;", |state, rt, args| {
        let arr = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "asList arg not array".to_owned())?;
        let len = array_len_of(rt, arr).ok_or_else(|| "asList on non-array".to_owned())?;
        let mut elems = Vec::with_capacity(len);
        for i in 0..len {
            elems.push(array_elem_of(rt, arr, i).unwrap_or(JValue::Null));
        }
        let handle = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
        lock(state).lists.insert(handle.0, elems);
        Ok(Some(JValue::Ref(handle)))
    });
    for desc in ["([Ljava/lang/Object;I)[Ljava/lang/Object;", "([II)[I"] {
        reg(loader, &state, &mut count, "java/util/Arrays", "copyOf", desc, |_, rt, args| {
            let arr = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "copyOf arg not array".to_owned())?;
            let new_len = i32_arg(args, 1)?;
            if new_len < 0 {
                return Err("copyOf negative length".to_owned());
            }
            let old_len = array_len_of(rt, arr).unwrap_or(0);
            let mut elems = Vec::with_capacity(new_len as usize);
            for i in 0..new_len as usize {
                elems.push(if i < old_len { array_elem_of(rt, arr, i).unwrap_or(JValue::Null) } else { JValue::Null });
            }
            Ok(Some(alloc_object_array(rt, &elems)))
        });
    }

    // ---- Shim Pack #2: java/util/Collections ----
    reg(loader, &state, &mut count, "java/util/Collections", "emptyList", "()Ljava/util/List;", |state, rt, _| {
        let mut st = lock(state);
        let handle = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
        st.lists.insert(handle.0, Vec::new());
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, &state, &mut count, "java/util/Collections", "emptyMap", "()Ljava/util/Map;", |state, rt, _| {
        let mut st = lock(state);
        let handle = rt.heap.alloc_instance(crate::heap::CLASS_HASH_MAP, 0);
        st.maps.insert(handle.0, HashMap::new());
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, &state, &mut count, "java/util/Collections", "emptySet", "()Ljava/util/Set;", |state, rt, _| {
        let mut st = lock(state);
        let handle = rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0);
        st.sets.insert(handle.0, Vec::new());
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, &state, &mut count, "java/util/Collections", "singletonList", "(Ljava/lang/Object;)Ljava/util/List;", |state, rt, args| {
        let value = args.first().copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let handle = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
        st.lists.insert(handle.0, vec![value]);
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, &state, &mut count, "java/util/Collections", "unmodifiableList", "(Ljava/util/List;)Ljava/util/List;", |state, rt, args| {
        let src = args.first().and_then(|v| v.as_ref());
        let snapshot = src.and_then(|h| lock(state).lists.get(&h.0).cloned()).unwrap_or_default();
        let mut st = lock(state);
        let handle = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
        st.lists.insert(handle.0, snapshot);
        Ok(Some(JValue::Ref(handle)))
    });

    item_stack_set::register(loader, &state, &mut count);
    // ---- Shim Pack #2: java/util/HashSet & Set ----
    for owner in ["java/util/HashSet", "java/util/Set"] {
        reg(loader, &state, &mut count, owner, "<init>", "()V", |state, _, args| {
            let handle = recv_handle(args)?;
            lock(state).sets.insert(handle.0, Vec::new());
            Ok(None)
        });
        reg(loader, &state, &mut count, owner, "add", "(Ljava/lang/Object;)Z", |state, rt, args| {
            let handle = recv_handle(args)?;
            let value = args.get(1).copied().unwrap_or(JValue::Null);
            let mut st = lock(state);
            let exists = st
                .sets
                .get(&handle.0)
                .is_some_and(|set| set.iter().any(|v| item_stack_set::equals(rt, &st, handle, *v, value)));
            if exists {
                return Ok(Some(JValue::I32(0)));
            }
            st.sets.entry(handle.0).or_default().push(value);
            Ok(Some(JValue::I32(1)))
        });
        reg(loader, &state, &mut count, owner, "contains", "(Ljava/lang/Object;)Z", |state, rt, args| {
            let handle = recv_handle(args)?;
            let needle = args.get(1).copied().unwrap_or(JValue::Null);
            let st = lock(state);
            let found = st.sets.get(&handle.0).is_some_and(|set| set.iter().any(|v| item_stack_set::equals(rt, &st, handle, *v, needle)));
            Ok(Some(JValue::I32(i32::from(found))))
        });
        reg(loader, &state, &mut count, owner, "remove", "(Ljava/lang/Object;)Z", |state, rt, args| {
            let handle = recv_handle(args)?;
            let needle = args.get(1).copied().unwrap_or(JValue::Null);
            let mut st = lock(state);
            let pos = st
                .sets
                .get(&handle.0)
                .and_then(|set| set.iter().position(|v| item_stack_set::equals(rt, &st, handle, *v, needle)));
            match pos {
                Some(index) => {
                    if let Some(set) = st.sets.get_mut(&handle.0) {
                        set.remove(index);
                    }
                    Ok(Some(JValue::I32(1)))
                }
                None => Ok(Some(JValue::I32(0))),
            }
        });
        reg(loader, &state, &mut count, owner, "size", "()I", |state, _, args| {
            let handle = recv_handle(args)?;
            let size = lock(state).sets.get(&handle.0).map_or(0, Vec::len);
            Ok(Some(JValue::I32(size as i32)))
        });
        reg(loader, &state, &mut count, owner, "isEmpty", "()Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let empty = lock(state).sets.get(&handle.0).is_none_or(Vec::is_empty);
            Ok(Some(JValue::I32(i32::from(empty))))
        });
        reg(loader, &state, &mut count, owner, "clear", "()V", |state, _, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            if let Some(set) = st.sets.get_mut(&handle.0) {
                set.clear();
            }
            Ok(None)
        });
        reg(loader, &state, &mut count, owner, "iterator", "()Ljava/util/Iterator;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let snapshot = lock(state).sets.get(&handle.0).cloned().unwrap_or_default();
            let iter_handle = rt.heap.alloc_instance(SHIM_CLASS_ITERATOR, 0);
            lock(state).iterators.insert(iter_handle.0, (snapshot, 0));
            lock(state).iterator_sources.insert(iter_handle.0, handle.0);
            Ok(Some(JValue::Ref(iter_handle)))
        });
    }

    // Abstract functional interfaces have no fallback implementation.
    // Dispatch concrete receivers and captured lambdas in the loader.

    // ---- Shim Pack #2: Component / MutableComponent ----
    reg(loader, &state, &mut count, "net/minecraft/network/chat/Component", "literal", "(Ljava/lang/String;)Lnet/minecraft/network/chat/MutableComponent;", |state, rt, args| {
        let text = str_arg(rt, args, 0)?;
        let mut st = lock(state);
        Ok(Some(alloc_component(rt, text, &mut st)))
    });
    reg(loader, &state, &mut count, "net/minecraft/network/chat/Component", "translatable", "(Ljava/lang/String;)Lnet/minecraft/network/chat/MutableComponent;", |state, rt, args| {
        let text = str_arg(rt, args, 0)?;
        let mut st = lock(state);
        Ok(Some(alloc_component(rt, text, &mut st)))
    });
    reg(loader, &state, &mut count, "net/minecraft/network/chat/Component", "empty", "()Lnet/minecraft/network/chat/MutableComponent;", |state, rt, _| {
        let mut st = lock(state);
        Ok(Some(alloc_component(rt, String::new(), &mut st)))
    });
    for owner in ["net/minecraft/network/chat/Component", "net/minecraft/network/chat/MutableComponent"] {
        reg(loader, &state, &mut count, owner, "getString", "()Ljava/lang/String;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let text = lock(state).components.get(&handle.0).cloned().unwrap_or_default();
            Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
        });
        reg(loader, &state, &mut count, owner, "append", "(Ljava/lang/Object;)Lnet/minecraft/network/chat/MutableComponent;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let fragment = {
                let st = lock(state);
                stringify(rt, &st, args.get(1).copied().unwrap_or(JValue::Null))
            };
            let mut st = lock(state);
            st.components.entry(handle.0).or_default().push_str(&fragment);
            Ok(Some(JValue::Ref(handle)))
        });
    }

    // The lightweight text receiver keeps its own style, but precedence,
    // inheritance and empty-style identity belong to the game's Style.applyTo.
    for owner in ["net/minecraft/network/chat/Component", "net/minecraft/network/chat/MutableComponent"] {
        reg_ctx(loader, &state, &mut count, owner, "getStyle", "()Lnet/minecraft/network/chat/Style;", |loader, state, rt, args| {
            component_style(loader, state, rt, recv_handle(args)?).map(Some)
        });
    }
    reg_ctx(loader, &state, &mut count, "net/minecraft/network/chat/MutableComponent", "withStyle",
        "(Lnet/minecraft/network/chat/Style;)Lnet/minecraft/network/chat/MutableComponent;", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let current = component_style(loader, state, rt, handle)?;
            let overlay = args[1].as_ref().filter(|h| !h.is_null())
                .ok_or_else(|| loader.implicit_exception("java/lang/NullPointerException", rt))?;
            let merged = loader.invoke_virtual(overlay, "applyTo",
                "(Lnet/minecraft/network/chat/Style;)Lnet/minecraft/network/chat/Style;", &[current], rt)?
                .ok_or("Style.applyTo returned void".to_owned())?;
            set_object_prop(&mut lock(state), handle, "style", merged);
            Ok(Some(JValue::Ref(handle)))
        });

    component_formatting::register(loader, &state, &mut count);

    // ---- Shim Pack #2: BlockEntity ----
    reg(loader, &state, &mut count, "net/minecraft/world/level/block/entity/BlockEntity", "<init>", "()V", |state, _, args| {
        let handle = recv_handle(args)?;
        lock(state).block_entity_positions.remove(&handle.0);
        Ok(None)
    });
    reg(loader, &state, &mut count, "net/minecraft/world/level/block/entity/BlockEntity", "getBlockPos", "()Lnet/minecraft/core/BlockPos;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        if let Some(pos) = st.block_entity_positions.get(&handle.0).copied() {
            return Ok(Some(pos));
        }
        let pos = JValue::Ref(alloc_block_pos(rt, &mut st, (0, 0, 0)));
        st.block_entity_positions.insert(handle.0, pos);
        Ok(Some(pos))
    });
    reg(loader, &state, &mut count, "net/minecraft/world/level/block/entity/BlockEntity", "setChanged", "()V", |_, _, _| Ok(None));

    // ---- Shim Pack #2: exceptions ----
    for (owner, _class_id, class_name) in [
        ("java/lang/IllegalArgumentException", SHIM_CLASS_ILLEGAL_ARGUMENT, "java/lang/IllegalArgumentException"),
        ("java/lang/IllegalStateException", SHIM_CLASS_ILLEGAL_STATE, "java/lang/IllegalStateException"),
        ("java/lang/RuntimeException", SHIM_CLASS_RUNTIME, "java/lang/RuntimeException"),
        ("java/lang/NullPointerException", SHIM_CLASS_NULL_POINTER, "java/lang/NullPointerException"),
    ] {
        reg(loader, &state, &mut count, owner, "<init>", "()V", move |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            st.exceptions.insert(handle.0, (class_name.to_owned(), String::new()));
            set_object_prop(&mut st, handle, "detailMessage", JValue::Null);
            mirror_field(rt, handle, 0, JValue::Null);
            Ok(None)
        });
        reg(loader, &state, &mut count, owner, "<init>", "(Ljava/lang/String;)V", move |state, rt, args| {
            let handle = recv_handle(args)?;
            let message = exception_message_arg(rt, args, 1);
            let mut st = lock(state);
            st.exceptions.insert(handle.0, (class_name.to_owned(), message));
            let detail = args.get(1).copied().unwrap_or(JValue::Null);
            set_object_prop(&mut st, handle, "detailMessage", detail);
            mirror_field(rt, handle, 0, detail);
            Ok(None)
        });
    }

    // ---- Shim Pack #3: java/util/stream + Collectors ----
    for owner in [
        "java/util/List",
        "java/util/Collection",
        "java/util/ArrayList",
        "java/util/concurrent/ConcurrentLinkedQueue",
        "java/lang/Iterable",
    ] {
        reg(loader, &state, &mut count, owner, "stream", "()Ljava/util/stream/Stream;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let st = lock(state);
            let items = st
                .lists
                .get(&handle.0)
                .or_else(|| st.sets.get(&handle.0))
                .cloned()
                .unwrap_or_default();
            drop(st);
            let mut st = lock(state);
            Ok(Some(alloc_stream(rt, &mut st, items)))
        });
    }
    for owner in ["java/util/Set", "java/util/HashSet"] {
        reg(loader, &state, &mut count, owner, "stream", "()Ljava/util/stream/Stream;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let items = lock(state).sets.get(&handle.0).cloned().unwrap_or_default();
            let mut st = lock(state);
            Ok(Some(alloc_stream(rt, &mut st, items)))
        });
    }
    for owner in [
        "java/util/Collection",
        "java/util/AbstractCollection",
        "java/util/List",
        "java/util/ArrayList",
        "java/util/LinkedList",
        "java/util/concurrent/ConcurrentLinkedQueue",
        "java/util/Set",
        "java/util/HashSet",
        "java/util/LinkedHashSet",
        "net/minecraft/core/NonNullList",
    ] {
        reg(loader, &state, &mut count, owner, "toArray", "()[Ljava/lang/Object;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let st = lock(state);
            let items = st
                .lists
                .get(&handle.0)
                .or_else(|| st.sets.get(&handle.0))
                .cloned()
                .unwrap_or_default();
            drop(st);
            Ok(Some(alloc_object_array(rt, &items)))
        });
        reg(loader, &state, &mut count, owner, "toArray", "([Ljava/lang/Object;)[Ljava/lang/Object;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let target = args.get(1).and_then(|v| v.as_ref());
            let st = lock(state);
            let items = st
                .lists
                .get(&handle.0)
                .or_else(|| st.sets.get(&handle.0))
                .cloned()
                .unwrap_or_default();
            drop(st);
            if let Some(arr) = target
                && array_len_of(rt, arr).unwrap_or(0) >= items.len()
            {
                for (i, item) in items.iter().enumerate() {
                    set_array_elem(rt, arr, i, *item);
                }
                if array_len_of(rt, arr).unwrap_or(0) > items.len() {
                    set_array_elem(rt, arr, items.len(), JValue::Null);
                }
                return Ok(Some(JValue::Ref(arr)));
            }
            Ok(Some(alloc_object_array(rt, &items)))
        });
    }
    reg_ctx(loader, &state, &mut count, "net/minecraft/core/NonNullList", "stream", "()Ljava/util/stream/Stream;", |_loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let items = lock(state).lists.get(&handle.0).cloned().unwrap_or_default();
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, items)))
    });
    reg(loader, &state, &mut count, "java/util/Arrays", "stream", "([Ljava/lang/Object;)Ljava/util/stream/Stream;", |state, rt, args| {
        let array = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Arrays.stream arg not array".to_owned())?;
        let len = array_len_of(rt, array).ok_or_else(|| "Arrays.stream on non-array".to_owned())?;
        let mut items = Vec::with_capacity(len);
        for index in 0..len {
            items.push(array_elem_of(rt, array, index).unwrap_or(JValue::Null));
        }
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, items)))
    });
    reg(loader, &state, &mut count, "java/util/stream/Stream", "empty", "()Ljava/util/stream/Stream;", |state, rt, _| {
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, Vec::new())))
    });
    reg(loader, &state, &mut count, "java/util/stream/Stream", "of", "([Ljava/lang/Object;)Ljava/util/stream/Stream;", |state, rt, args| {
        let array = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Stream.of arg not array".to_owned())?;
        let len = array_len_of(rt, array).unwrap_or(0);
        let mut items = Vec::with_capacity(len);
        for index in 0..len {
            items.push(array_elem_of(rt, array, index).unwrap_or(JValue::Null));
        }
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, items)))
    });
    reg(loader, &state, &mut count, "java/util/stream/Stream", "of", "(Ljava/lang/Object;)Ljava/util/stream/Stream;", |state, rt, args| {
        let item = args.first().copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, vec![item])))
    });
    reg(loader, &state, &mut count, "java/util/stream/Stream", "concat", "(Ljava/util/stream/Stream;Ljava/util/stream/Stream;)Ljava/util/stream/Stream;", |state, rt, args| {
        let first = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Stream.concat first not stream".to_owned())?;
        let second = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "Stream.concat second not stream".to_owned())?;
        let mut st = lock(state);
        let mut items = st.streams.get(&first.0).cloned().ok_or_else(|| "Stream.concat first not stream".to_owned())?;
        items.extend(st.streams.get(&second.0).cloned().ok_or_else(|| "Stream.concat second not stream".to_owned())?);
        Ok(Some(alloc_stream(rt, &mut st, items)))
    });
    reg_ctx(loader, &state, &mut count, "java/util/stream/Stream", "map", "(Ljava/util/function/Function;)Ljava/util/stream/Stream;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let function = args.get(1).copied().unwrap_or(JValue::Null);
        let items = lock(state).streams.get(&handle.0).cloned().ok_or_else(|| "Stream.map receiver not stream".to_owned())?;
        let mut mapped = Vec::with_capacity(items.len());
        for item in items {
            mapped.push(invoke_function(loader, rt, function, item)?);
        }
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, mapped)))
    });
    reg_ctx(loader, &state, &mut count, "java/util/stream/Stream", "filter", "(Ljava/util/function/Predicate;)Ljava/util/stream/Stream;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let predicate = args.get(1).copied().unwrap_or(JValue::Null);
        let items = lock(state).streams.get(&handle.0).cloned().ok_or_else(|| "Stream.filter receiver not stream".to_owned())?;
        let mut kept = Vec::new();
        for item in items {
            if invoke_predicate(loader, rt, predicate, item)? {
                kept.push(item);
            }
        }
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, kept)))
    });
    reg_ctx(loader, &state, &mut count, "java/util/stream/Stream", "forEach", "(Ljava/util/function/Consumer;)V", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let consumer = args.get(1).copied().unwrap_or(JValue::Null);
        let items = lock(state).streams.get(&handle.0).cloned().ok_or_else(|| "Stream.forEach receiver not stream".to_owned())?;
        for item in items {
            invoke_consumer(loader, rt, consumer, item)?;
        }
        Ok(None)
    });
    reg_ctx(loader, &state, &mut count, "java/util/stream/Stream", "peek", "(Ljava/util/function/Consumer;)Ljava/util/stream/Stream;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let consumer = args.get(1).copied().unwrap_or(JValue::Null);
        let items = lock(state).streams.get(&handle.0).cloned().ok_or_else(|| "Stream.peek receiver not stream".to_owned())?;
        for item in &items {
            invoke_consumer(loader, rt, consumer, *item)?;
        }
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, items)))
    });
    for (method, mode) in [("anyMatch", 0_u8), ("allMatch", 1_u8), ("noneMatch", 2_u8)] {
        reg_ctx(loader, &state, &mut count, "java/util/stream/Stream", method, "(Ljava/util/function/Predicate;)Z", move |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let predicate = args.get(1).copied().unwrap_or(JValue::Null);
            let items = lock(state).streams.get(&handle.0).cloned().ok_or_else(|| format!("Stream.{method} receiver not stream"))?;
            let mut matched_any = false;
            let mut all = true;
            for item in items {
                let hit = invoke_predicate(loader, rt, predicate, item)?;
                matched_any |= hit;
                all &= hit;
            }
            let result = match mode {
                0 => matched_any,
                1 => all,
                _ => !matched_any,
            };
            Ok(Some(JValue::I32(i32::from(result))))
        });
    }
    reg_ctx(loader, &state, &mut count, "java/util/stream/Stream", "flatMap", "(Ljava/util/function/Function;)Ljava/util/stream/Stream;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let function = args.get(1).copied().unwrap_or(JValue::Null);
        let items = lock(state).streams.get(&handle.0).cloned().ok_or_else(|| "Stream.flatMap receiver not stream".to_owned())?;
        let mut out = Vec::new();
        for item in items {
            let mapped = invoke_function(loader, rt, function, item)?;
            if let Some(mapped_handle) = mapped.as_ref() {
                let st = lock(state);
                if let Some(inner) = st.streams.get(&mapped_handle.0) {
                    out.extend(inner.iter().copied());
                } else if let Some(inner) = st.lists.get(&mapped_handle.0) {
                    out.extend(inner.iter().copied());
                }
            }
        }
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, out)))
    });
    reg_ctx(loader, &state, &mut count, "java/util/stream/Stream", "mapToInt", "(Ljava/util/function/ToIntFunction;)Ljava/util/stream/IntStream;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let function = args.get(1).copied().unwrap_or(JValue::Null);
        let items = lock(state).streams.get(&handle.0).cloned().ok_or_else(|| "Stream.mapToInt receiver not stream".to_owned())?;
        let mut ints = Vec::with_capacity(items.len());
        for item in items {
            ints.push(invoke_to_int_function(loader, rt, function, item)?);
        }
        let int_handle = rt.heap.alloc_instance(crate::classloader::SHIM_CLASS_INT_STREAM, 0);
        lock(state).int_streams.insert(int_handle.0, ints);
        Ok(Some(JValue::Ref(int_handle)))
    });
    reg_ctx(loader, &state, &mut count, "java/util/stream/Stream", "reduce", "(Ljava/lang/Object;Ljava/util/function/BinaryOperator;)Ljava/lang/Object;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let mut accumulator = args.get(1).copied().unwrap_or(JValue::Null);
        let function = args.get(2).copied().unwrap_or(JValue::Null);
        let items = lock(state).streams.get(&handle.0).cloned().ok_or_else(|| "Stream.reduce receiver not stream".to_owned())?;
        for item in items {
            accumulator = invoke_bifunction(loader, rt, function, accumulator, item)?;
        }
        Ok(Some(accumulator))
    });
    reg_ctx(loader, &state, &mut count, "java/util/stream/Stream", "reduce", "(Ljava/util/function/BinaryOperator;)Ljava/util/Optional;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let function = args.get(1).copied().unwrap_or(JValue::Null);
        let items = lock(state).streams.get(&handle.0).cloned().ok_or_else(|| "Stream.reduce receiver not stream".to_owned())?;
        let mut iter = items.into_iter();
        let mut accumulator = iter.next();
        if let Some(first) = accumulator {
            accumulator = Some(first);
            for item in iter {
                accumulator = Some(invoke_bifunction(loader, rt, function, accumulator.unwrap_or(JValue::Null), item)?);
            }
        }
        let mut st = lock(state);
        Ok(Some(alloc_optional(rt, &mut st, accumulator)))
    });
    reg(loader, &state, &mut count, "java/util/stream/Stream", "findFirst", "()Ljava/util/Optional;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let first = lock(state).streams.get(&handle.0).and_then(|items| items.first().copied());
        let mut st = lock(state);
        Ok(Some(alloc_optional(rt, &mut st, first)))
    });
    reg(loader, &state, &mut count, "java/util/stream/Stream", "findAny", "()Ljava/util/Optional;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let first = lock(state).streams.get(&handle.0).and_then(|items| items.first().copied());
        let mut st = lock(state);
        Ok(Some(alloc_optional(rt, &mut st, first)))
    });
    reg(loader, &state, &mut count, "java/util/stream/Stream", "count", "()J", |state, _, args| {
        let handle = recv_handle(args)?;
        let len = lock(state).streams.get(&handle.0).map_or(0, Vec::len);
        Ok(Some(JValue::I64(len as i64)))
    });
    reg(loader, &state, &mut count, "java/util/stream/Stream", "limit", "(J)Ljava/util/stream/Stream;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let limit = i64_arg(args, 1)?.max(0) as usize;
        let mut items = lock(state).streams.get(&handle.0).cloned().unwrap_or_default();
        items.truncate(limit);
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, items)))
    });
    reg(loader, &state, &mut count, "java/util/stream/Stream", "skip", "(J)Ljava/util/stream/Stream;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let skip = i64_arg(args, 1)?.max(0) as usize;
        let items = lock(state).streams.get(&handle.0).cloned().unwrap_or_default();
        let remaining = items.into_iter().skip(skip).collect();
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, remaining)))
    });
    reg(loader, &state, &mut count, "java/util/stream/Stream", "sorted", "()Ljava/util/stream/Stream;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        let mut items = st.streams.get(&handle.0).cloned().unwrap_or_default();
        items.sort_by_key(|value| stringify(rt, &st, *value));
        drop(st);
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, items)))
    });
    reg_ctx(loader, &state, &mut count, "java/util/stream/Stream", "sorted", "(Ljava/util/Comparator;)Ljava/util/stream/Stream;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let comparator = args.get(1).copied().unwrap_or(JValue::Null);
        let mut items = lock(state).streams.get(&handle.0).cloned().unwrap_or_default();
        if let Err(err) = sort_values_by_comparator(loader, state, rt, &mut items, comparator) {
            if std::env::var_os("MCHYPER_TRACE_BLOCK_STATES").is_some() {
                eprintln!("Stream.sorted failed: cmp={comparator:?} items={items:?} err={err}");
            }
            return Err(err.into());
        }
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, items)))
    });
    reg(loader, &state, &mut count, "java/util/stream/Stream", "distinct", "()Ljava/util/stream/Stream;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        let items = st.streams.get(&handle.0).cloned().unwrap_or_default();
        let mut unique: Vec<JValue> = Vec::new();
        for item in items {
            if !unique.iter().any(|existing| values_equal(rt, &st, *existing, item)) {
                unique.push(item);
            }
        }
        drop(st);
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, unique)))
    });
    reg(loader, &state, &mut count, "java/util/stream/Stream", "toList", "()Ljava/util/List;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let items = lock(state).streams.get(&handle.0).cloned().unwrap_or_default();
        let list_handle = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
        lock(state).lists.insert(list_handle.0, items);
        Ok(Some(JValue::Ref(list_handle)))
    });
    reg(loader, &state, &mut count, "java/util/stream/Stream", "toArray", "()[Ljava/lang/Object;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let items = lock(state).streams.get(&handle.0).cloned().unwrap_or_default();
        Ok(Some(alloc_object_array(rt, &items)))
    });
    reg_ctx(loader, &state, &mut count, "java/util/stream/Stream", "toArray", "(Ljava/util/function/IntFunction;)[Ljava/lang/Object;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let generator = args.get(1).copied().unwrap_or(JValue::Null);
        let items = lock(state).streams.get(&handle.0).cloned().unwrap_or_default();
        if let Ok(result) = invoke_int_function(loader, rt, generator, items.len() as i32)
            && let Some(array_handle) = result.as_ref()
        {
            for (index, value) in items.iter().enumerate() {
                mirror_field(rt, array_handle, index, *value);
            }
            return Ok(Some(result));
        }
        Ok(Some(alloc_object_array(rt, &items)))
    });
    reg_ctx(loader, &state, &mut count, "java/util/stream/Stream", "collect", "(Ljava/util/stream/Collector;)Ljava/lang/Object;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let collector_handle = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "Stream.collect collector not ref".to_owned())?;
        let items = lock(state).streams.get(&handle.0).cloned().unwrap_or_default();
        let kind_opt = lock(state).collectors.get(&collector_handle.0).cloned();
        let Some(kind) = kind_opt else {
            // Generic Java Collector contract for any lifted JDK/Guava/mod Collector:
            // supplier().get() -> accumulator().accept(acc, elem) -> finisher().apply(acc)
            let supplier = loader
                .invoke_virtual(collector_handle, "supplier", "()Ljava/util/function/Supplier;", &[], rt)?
                .and_then(|v| v.as_ref())
                .ok_or_else(|| "Stream.collect unknown collector (null supplier)".to_owned())?;
            let accumulator = loader
                .invoke_virtual(collector_handle, "accumulator", "()Ljava/util/function/BiConsumer;", &[], rt)?
                .and_then(|v| v.as_ref())
                .ok_or_else(|| "Stream.collect null accumulator".to_owned())?;
            let finisher = loader
                .invoke_virtual(collector_handle, "finisher", "()Ljava/util/function/Function;", &[], rt)?
                .and_then(|v| v.as_ref());
            let acc = loader
                .invoke_virtual(supplier, "get", "()Ljava/lang/Object;", &[], rt)?
                .unwrap_or(JValue::Null);
            for item in items {
                loader
                    .invoke_virtual(
                        accumulator,
                        "accept",
                        "(Ljava/lang/Object;Ljava/lang/Object;)V",
                        &[acc, item],
                        rt,
                    )?;
            }
            let final_val = if let Some(fin_handle) = finisher {
                loader
                    .invoke_virtual(
                        fin_handle,
                        "apply",
                        "(Ljava/lang/Object;)Ljava/lang/Object;",
                        &[acc],
                        rt,
                    )?
                    .unwrap_or(acc)
            } else {
                acc
            };
            return Ok(Some(final_val));
        };
        let st = lock(state);
        let result = match kind {
            CollectorKind::ToList | CollectorKind::ToSet => {
                let to_set = matches!(kind, CollectorKind::ToSet);
                let values = if to_set {
                    let mut unique: Vec<JValue> = Vec::new();
                    for item in &items {
                        if !unique.iter().any(|existing| values_equal(rt, &st, *existing, *item)) {
                            unique.push(*item);
                        }
                    }
                    unique
                } else {
                    items
                };
                if to_set {
                    let set_handle = rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0);
                    drop(st);
                    let mut st = lock(state);
                    st.sets.insert(set_handle.0, values);
                    JValue::Ref(set_handle)
                } else {
                    let list_handle = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
                    drop(st);
                    let mut st = lock(state);
                    st.lists.insert(list_handle.0, values);
                    JValue::Ref(list_handle)
                }
            }
            CollectorKind::Joining { delimiter, prefix, suffix } => {
                let parts: Vec<String> = items
                    .iter()
                    .map(|item| stringify(rt, &st, *item))
                    .collect();
                drop(st);
                let text = format!("{prefix}{}{suffix}", parts.join(&delimiter));
                JValue::Ref(rt.heap.alloc_string(text))
            }
            CollectorKind::Counting => {
                drop(st);
                JValue::I64(items.len() as i64)
            }
        };
        Ok(Some(result))
    });

    // ---- java/util/stream/Collectors ----
    reg(loader, &state, &mut count, "java/util/stream/Collectors", "toList", "()Ljava/util/stream/Collector;", |state, rt, _| {
        let mut st = lock(state);
        Ok(Some(alloc_collector(rt, &mut st, CollectorKind::ToList)))
    });
    reg(loader, &state, &mut count, "java/util/stream/Collectors", "toSet", "()Ljava/util/stream/Collector;", |state, rt, _| {
        let mut st = lock(state);
        Ok(Some(alloc_collector(rt, &mut st, CollectorKind::ToSet)))
    });
    reg(loader, &state, &mut count, "java/util/stream/Collectors", "toUnmodifiableList", "()Ljava/util/stream/Collector;", |state, rt, _| {
        let mut st = lock(state);
        Ok(Some(alloc_collector(rt, &mut st, CollectorKind::ToList)))
    });
    reg(loader, &state, &mut count, "java/util/stream/Collectors", "toUnmodifiableSet", "()Ljava/util/stream/Collector;", |state, rt, _| {
        let mut st = lock(state);
        Ok(Some(alloc_collector(rt, &mut st, CollectorKind::ToSet)))
    });
    reg(loader, &state, &mut count, "java/util/stream/Collectors", "counting", "()Ljava/util/stream/Collector;", |state, rt, _| {
        let mut st = lock(state);
        Ok(Some(alloc_collector(rt, &mut st, CollectorKind::Counting)))
    });
    reg(loader, &state, &mut count, "java/util/stream/Collectors", "joining", "()Ljava/util/stream/Collector;", |state, rt, _| {
        let mut st = lock(state);
        Ok(Some(alloc_collector(rt, &mut st, CollectorKind::Joining {
            delimiter: String::new(),
            prefix: String::new(),
            suffix: String::new(),
        })))
    });
    reg(loader, &state, &mut count, "java/util/stream/Collectors", "joining", "(Ljava/lang/CharSequence;)Ljava/util/stream/Collector;", |state, rt, args| {
        let handle = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Collectors.joining arg not ref".to_owned())?;
        let delimiter = heap_string(rt, args[0]).or_else(|| lock(state).builders.get(&handle.0).map(|s| String::from_utf16_lossy(s))).unwrap_or_default();
        let mut st = lock(state);
        Ok(Some(alloc_collector(rt, &mut st, CollectorKind::Joining {
            delimiter,
            prefix: String::new(),
            suffix: String::new(),
        })))
    });
    reg(loader, &state, &mut count, "java/util/stream/Collectors", "joining", "(Ljava/lang/CharSequence;Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Ljava/util/stream/Collector;", |state, rt, args| {
        let read = |index: usize| -> String {
            let Some(value) = args.get(index).copied() else { return String::new(); };
            let Some(handle) = value.as_ref() else { return String::new(); };
            heap_string(rt, value).or_else(|| lock(state).builders.get(&handle.0).map(|s| String::from_utf16_lossy(s))).unwrap_or_default()
        };
        let delimiter = read(1);
        let prefix = read(2);
        let suffix = read(3);
        let mut st = lock(state);
        Ok(Some(alloc_collector(rt, &mut st, CollectorKind::Joining { delimiter, prefix, suffix })))
    });

    // ---- Shim Pack #3: java/util/stream/IntStream ----
    reg(loader, &state, &mut count, "java/util/stream/IntStream", "range", "(II)Ljava/util/stream/IntStream;", |state, rt, args| {
        let start = i32_arg(args, 0)?;
        let end = i32_arg(args, 1)?;
        let ints: Vec<i32> = if start < end { (start..end).collect() } else { Vec::new() };
        let handle = rt.heap.alloc_instance(crate::classloader::SHIM_CLASS_INT_STREAM, 0);
        lock(state).int_streams.insert(handle.0, ints);
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, &state, &mut count, "java/util/stream/IntStream", "rangeClosed", "(II)Ljava/util/stream/IntStream;", |state, rt, args| {
        let start = i32_arg(args, 0)?;
        let end = i32_arg(args, 1)?;
        let ints: Vec<i32> = if start <= end { (start..=end).collect() } else { Vec::new() };
        let handle = rt.heap.alloc_instance(crate::classloader::SHIM_CLASS_INT_STREAM, 0);
        lock(state).int_streams.insert(handle.0, ints);
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, &state, &mut count, "java/util/stream/IntStream", "toArray", "()[I", |state, rt, args| {
        let handle = recv_handle(args)?;
        let ints = lock(state).int_streams.get(&handle.0).cloned().unwrap_or_default();
        let array_handle = rt.heap.alloc_int_array(ints.len());
        for (index, value) in ints.iter().enumerate() {
            let _ = rt.heap.int_array_set(array_handle, index, *value);
        }
        Ok(Some(JValue::Ref(array_handle)))
    });
    reg(loader, &state, &mut count, "java/util/stream/IntStream", "limit", "(J)Ljava/util/stream/IntStream;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let limit = i64_arg(args, 1)?.max(0) as usize;
        let mut ints = lock(state).int_streams.get(&handle.0).cloned().unwrap_or_default();
        ints.truncate(limit);
        let out = rt.heap.alloc_instance(crate::classloader::SHIM_CLASS_INT_STREAM, 0);
        lock(state).int_streams.insert(out.0, ints);
        Ok(Some(JValue::Ref(out)))
    });
    reg_ctx(loader, &state, &mut count, "java/util/stream/IntStream", "forEach", "(Ljava/util/function/IntConsumer;)V", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let consumer = args.get(1).copied().unwrap_or(JValue::Null);
        let ints = lock(state).int_streams.get(&handle.0).cloned().unwrap_or_default();
        for value in ints {
            invoke_object_method(loader, rt, consumer, "accept", "(I)V", &[JValue::I32(value)])?;
        }
        Ok(None)
    });
    reg_ctx(loader, &state, &mut count, "java/util/stream/IntStream", "allMatch", "(Ljava/util/function/IntPredicate;)Z", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let predicate = args.get(1).copied().unwrap_or(JValue::Null);
        let ints = lock(state).int_streams.get(&handle.0).cloned().unwrap_or_default();
        let mut all = true;
        for value in ints {
            let hit = invoke_object_method(loader, rt, predicate, "test", "(I)Z", &[JValue::I32(value)])?.unwrap_or(JValue::I32(0));
            all &= truthy(hit);
        }
        Ok(Some(JValue::I32(i32::from(all))))
    });
    reg_ctx(loader, &state, &mut count, "java/util/stream/IntStream", "mapToObj", "(Ljava/util/function/IntFunction;)Ljava/util/stream/Stream;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let function = args.get(1).copied().unwrap_or(JValue::Null);
        let ints = lock(state).int_streams.get(&handle.0).cloned().unwrap_or_default();
        let mut items = Vec::with_capacity(ints.len());
        for value in ints {
            items.push(invoke_int_function(loader, rt, function, value)?);
        }
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, items)))
    });

    for owner in ["net/minecraft/network/chat/Component", "net/minecraft/network/chat/MutableComponent"] {
        loader.restrict_shim_receiver(owner, &["getStyle", "setStyle", "withStyle"], SHIM_CLASS_COMPONENT);
    }
    loader.restrict_shim_receiver("net/minecraft/core/Direction", &["getName", "getSerializedName"], SHIM_CLASS_DIRECTION);

    // ---- Shim Pack #3: ResourceKey / Registry / DeferredRegister / DeferredHolder ----
    reg(loader, &state, &mut count, "net/minecraft/resources/ResourceKey", "createRegistryKey", "(Lnet/minecraft/resources/ResourceLocation;)Lnet/minecraft/resources/ResourceKey;", |state, rt, args| {
        let location = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "createRegistryKey location missing".to_owned())?;
        let mut st = lock(state);
        let (namespace, path) = st.locations.get(&location.0).cloned().ok_or_else(|| "createRegistryKey on non-ResourceLocation".to_owned())?;
        Ok(Some(alloc_resource_key(rt, &mut st, "minecraft:root".to_owned(), namespace, path)))
    });
    reg(loader, &state, &mut count, "net/minecraft/resources/ResourceKey", "create", "(Lnet/minecraft/resources/ResourceKey;Lnet/minecraft/resources/ResourceLocation;)Lnet/minecraft/resources/ResourceKey;", |state, rt, args| {
        let registry_key = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "ResourceKey.create registry key missing".to_owned())?;
        let location = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "ResourceKey.create location missing".to_owned())?;
        let mut st = lock(state);
        let registry = st.resource_keys.get(&registry_key.0).map(|key| format!("{}:{}", key.namespace, key.path))
            .ok_or_else(|| "ResourceKey.create on non-ResourceKey".to_owned())?;
        let (namespace, path) = st.locations.get(&location.0).cloned().ok_or_else(|| "ResourceKey.create location not ResourceLocation".to_owned())?;
        Ok(Some(alloc_resource_key(rt, &mut st, registry, namespace, path)))
    });
    reg(loader, &state, &mut count, "net/minecraft/resources/ResourceKey", "location", "()Lnet/minecraft/resources/ResourceLocation;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        let (namespace, path) = st.resource_keys.get(&handle.0).map(|key| (key.namespace.clone(), key.path.clone())).ok_or_else(|| "location on non-ResourceKey".to_owned())?;
        Ok(Some(alloc_location(rt, &mut st, namespace, path)))
    });
    reg(loader, &state, &mut count, "net/minecraft/resources/ResourceKey", "registry", "()Lnet/minecraft/resources/ResourceLocation;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        let key = st.resource_keys.get(&handle.0).ok_or_else(|| "registry on non-ResourceKey".to_owned())?;
        let (namespace, path) = parse_location(&key.registry);
        Ok(Some(alloc_location(rt, &mut st, namespace, path)))
    });
    reg(loader, &state, &mut count, "net/minecraft/resources/ResourceKey", "registryKey", "()Lnet/minecraft/resources/ResourceKey;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        let key = st.resource_keys.get(&handle.0).ok_or_else(|| "registryKey on non-ResourceKey".to_owned())?;
        let (namespace, path) = parse_location(&key.registry);
        Ok(Some(alloc_resource_key(rt, &mut st, "minecraft:root".to_owned(), namespace, path)))
    });
    reg(loader, &state, &mut count, "net/minecraft/resources/ResourceKey", "isFor", "(Lnet/minecraft/resources/ResourceKey;)Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        let key = st.resource_keys.get(&handle.0).ok_or_else(|| "isFor on non-ResourceKey".to_owned())?;
        let other = args.get(1).and_then(|v| v.as_ref()).and_then(|h| st.resource_keys.get(&h.0))
            .ok_or_else(|| "isFor missing registry key".to_owned())?;
        Ok(Some(JValue::I32(i32::from(key.registry == format!("{}:{}", other.namespace, other.path)))))
    });
    for key_type in ["java/lang/String", "net/minecraft/resources/ResourceKey", "net/minecraft/resources/ResourceLocation"] {
        let descriptor = format!("(Lnet/minecraft/core/Registry;L{key_type};Ljava/lang/Object;)Ljava/lang/Object;");
        reg_ctx(loader, &state, &mut count, "net/minecraft/core/Registry", "register", &descriptor, move |loader, state, rt, args| {
            let [registry, key, value] = args else {
                return Err("Registry.register requires registry, key and value".to_owned().into());
            };
            let handle = |v: JValue| v.as_ref().filter(|h| !h.is_null());
            let Some((registry, key)) = handle(*registry).zip(handle(*key)) else {
                return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
            };
            let mut st = lock(state);
            let (ns, path) = match key_type {
                "java/lang/String" => parse_location(&str_arg(rt, args, 1)?),
                "net/minecraft/resources/ResourceKey" => {
                    let data = st.resource_keys.get(&key.0).ok_or_else(|| "invalid registry key".to_owned())?;
                    (data.namespace.clone(), data.path.clone())
                }
                _ => st.locations.get(&key.0).cloned().ok_or_else(|| "invalid registry location".to_owned())?,
            };
            if !valid_location(&ns, &path) {
                return Err(loader.implicit_exception("net/minecraft/ResourceLocationException", rt));
            }
            let Some(object) = handle(*value) else {
                return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
            };
            if !st.registries.contains_key(&registry.0) {
                return Err("unbound registry".to_owned().into());
            }
            if let Err(refusal) = registry_holders::bind_registration(rt, &mut st, registry, &ns, &path, *value) {
                drop(st);
                return Err(registry_holders::refusal_error(loader, rt, refusal));
            }
            let data = st.registries.get_mut(&registry.0).ok_or_else(|| "unbound registry".to_owned())?;
            let id = format!("{ns}:{path}");
            data.order.push(id.clone());
            data.by_value.insert(object.0, id.clone());
            data.entries.insert(id.clone(), *value);
            match data.id.as_str() {
                "minecraft:block" => {
                    rt.direct_blocks.insert(object.0, id.clone());
                    if let Some(builder) = rt.block_state_builders.get(&object.0)
                        && let Some(properties) = rt.state_def_builders.get(builder)
                    {
                        let defaults = rt.block_default_props.get(&object.0).cloned().unwrap_or_default();
                        rt.registered_block_states.insert(id.clone(), crate::mc_thunks::ModdedBlockStateLayout::from_properties(properties, &defaults));
                    }
                }
                "minecraft:item" => { rt.direct_items.insert(id.clone(), object.0); }
                _ => {}
            }
            rt.registry_writes.push((data.id.clone(), id));
            Ok(Some(*value))
        });
    }
    // NeoForge's RegistryBuilder constructs the receiver before setting sync
    // and tracking its key. Separate constructions can have the same key.
    let mapped = "net/minecraft/core/MappedRegistry";
    let base = "net/neoforged/neoforge/registries/BaseMappedRegistry";
    for descriptor in [
        "(Lnet/minecraft/resources/ResourceKey;Lcom/mojang/serialization/Lifecycle;)V",
        "(Lnet/minecraft/resources/ResourceKey;Lcom/mojang/serialization/Lifecycle;Z)V",
    ] {
        reg(loader, &state, &mut count, mapped, "<init>", descriptor, |state, _, args| {
            let receiver = recv_handle(args)?;
            let key = args.get(1).and_then(|value| value.as_ref())
                .ok_or_else(|| "MappedRegistry missing key".to_owned())?;
            let lifecycle = args.get(2).copied().ok_or_else(|| "MappedRegistry missing lifecycle".to_owned())?;
            let mut st = lock(state);
            let data = st.resource_keys.get(&key.0)
                .ok_or_else(|| "MappedRegistry invalid key".to_owned())?;
            let id = format!("{}:{}", data.namespace, data.path);
            let intrusive = matches!(args.get(3), Some(JValue::I32(flag)) if *flag != 0);
            st.registries.insert(receiver.0, RegistryData {
                id,
                key: Some(JValue::Ref(key)),
                holders: if intrusive {
                    registry_holders::Holders::intrusive()
                } else {
                    registry_holders::Holders::default()
                },
                ..RegistryData::default()
            });
            let props = st.object_props.entry(receiver.0).or_default();
            props.insert("registryLifecycle".to_owned(), lifecycle);
            props.insert("intrusiveHolders".to_owned(), args.get(3).copied().unwrap_or(JValue::I32(0)));
            Ok(None)
        });
    }
    for owner in [mapped, base] {
        reg(loader, &state, &mut count, owner, "setSync", "(Z)V", |state, _, args| {
            let receiver = recv_handle(args)?;
            let sync = i32_arg(args, 1)? != 0;
            lock(state).registries.get_mut(&receiver.0)
                .ok_or_else(|| "setSync on unbound registry".to_owned())?.sync = sync;
            Ok(None)
        });
        reg(loader, &state, &mut count, owner, "doesSync", "()Z", |state, _, args| {
            let receiver = recv_handle(args)?;
            let sync = lock(state).registries.get(&receiver.0)
                .ok_or_else(|| "doesSync on unbound registry".to_owned())?.sync;
            Ok(Some(JValue::I32(i32::from(sync))))
        });
    }
    for owner in [mapped, base, "net/minecraft/core/Registry", "net/minecraft/core/DefaultedRegistry"] {
        reg(loader, &state, &mut count, owner, "key", "()Lnet/minecraft/resources/ResourceKey;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            let data = st.registries.get(&handle.0).ok_or_else(|| "key on unbound registry".to_owned())?;
            if let Some(key) = data.key {
                return Ok(Some(key));
            }
            let (ns, path) = parse_location(&data.id);
            Ok(Some(alloc_resource_key(rt, &mut st, "minecraft:root".to_owned(), ns, path)))
        });
    }
    for owner in ["net/minecraft/core/Registry", "net/minecraft/core/DefaultedRegistry", mapped] {
        reg(loader, &state, &mut count, owner, "get", "(Lnet/minecraft/resources/ResourceLocation;)Ljava/lang/Object;", |state, _rt, args| {
            let registry = recv_handle(args)?;
            let location = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "Registry.get location missing".to_owned())?;
            let st = lock(state);
            let key_text = st.locations.get(&location.0).map(|(ns, path)| format!("{ns}:{path}")).ok_or_else(|| "Registry.get location not ResourceLocation".to_owned())?;
            let found = st.registries.get(&registry.0).and_then(|reg| reg.entries.get(&key_text)).copied();
            Ok(Some(found.unwrap_or(JValue::Null)))
        });
        reg(loader, &state, &mut count, owner, "containsKey", "(Lnet/minecraft/resources/ResourceLocation;)Z", |state, _rt, args| {
            let registry = recv_handle(args)?;
            let location = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "Registry.containsKey location missing".to_owned())?;
            let st = lock(state);
            let key_text = st.locations.get(&location.0).map(|(ns, path)| format!("{ns}:{path}")).unwrap_or_default();
            let found = st.registries.get(&registry.0).is_some_and(|reg| reg.entries.contains_key(&key_text));
            Ok(Some(JValue::I32(i32::from(found))))
        });
        reg(loader, &state, &mut count, owner, "containsValue", "(Ljava/lang/Object;)Z", |state, rt, args| {
            let registry = recv_handle(args)?;
            let needle = args.get(1).copied().unwrap_or(JValue::Null);
            let st = lock(state);
            let found = st.registries.get(&registry.0).is_some_and(|reg| {
                reg.entries.values().any(|value| values_equal(rt, &st, *value, needle))
            });
            Ok(Some(JValue::I32(i32::from(found))))
        });
        reg(loader, &state, &mut count, owner, "getKey", "(Ljava/lang/Object;)Lnet/minecraft/resources/ResourceLocation;", |state, rt, args| {
            let registry = recv_handle(args)?;
            let needle = args.get(1).copied().unwrap_or(JValue::Null);
            let mut st = lock(state);
            let key_text = st.registries.get(&registry.0).and_then(|reg| {
                needle.as_ref().and_then(|h| reg.by_value.get(&h.0)).cloned().or_else(|| {
                    reg.order.iter().find(|key| reg.entries.get(*key) == Some(&needle)).cloned()
                })
            });
            match key_text {
                Some(text) => {
                    let (ns, path) = text.split_once(':').map(|(ns, path)| (ns.to_owned(), path.to_owned())).unwrap_or(("minecraft".to_owned(), text));
                    Ok(Some(alloc_location(rt, &mut st, ns, path)))
                }
                None => {
                    // Unregistered values still need a stable key; derive it
                    // from the object's own id/name properties when present.
                    let derived = needle
                        .as_ref()
                        .and_then(|h| st.object_props.get(&h.0))
                        .and_then(|props| props.get("id").or_else(|| props.get("registry_name")).or_else(|| props.get("name")))
                        .and_then(|value| heap_string(rt, *value));
                    let key = derived.unwrap_or_else(|| "minecraft:air".to_owned());
                    let (ns, path) = key
                        .split_once(':')
                        .map(|(ns, path)| (ns.to_owned(), path.to_owned()))
                        .unwrap_or(("minecraft".to_owned(), key));
                    Ok(Some(alloc_location(rt, &mut st, ns, path)))
                }
            }
        });
        reg(loader, &state, &mut count, owner, "stream", "()Ljava/util/stream/Stream;", |state, rt, args| {
            let registry = recv_handle(args)?;
            let items: Vec<JValue> = lock(state).registries.get(&registry.0).map(|reg| reg.order.iter().filter_map(|key| reg.entries.get(key).copied()).collect()).unwrap_or_default();
            let mut st = lock(state);
            Ok(Some(alloc_stream(rt, &mut st, items)))
        });
        reg(loader, &state, &mut count, owner, "getTag", "(Lnet/minecraft/tags/TagKey;)Ljava/util/Optional;", |state, rt, _| {
            let mut st = lock(state);
            Ok(Some(alloc_optional(rt, &mut st, None)))
        });
        reg(loader, &state, &mut count, owner, "wrapAsHolder", "(Ljava/lang/Object;)Lnet/minecraft/core/Holder;", |_, _, args| {
            Ok(Some(args.get(1).copied().unwrap_or(JValue::Null)))
        });
    }
    reg(loader, &state, &mut count, "net/minecraft/core/DefaultedRegistry", "getTagOrEmpty", "(Lnet/minecraft/tags/TagKey;)Ljava/lang/Iterable;", |state, rt, _| {
        let list_handle = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
        lock(state).lists.insert(list_handle.0, Vec::new());
        Ok(Some(JValue::Ref(list_handle)))
    });

    for owner in [
        "net/minecraft/core/RegistryAccess",
        "net/minecraft/core/RegistryAccess$Frozen",
    ] {
        reg(loader, &state, &mut count, owner, "registryOrThrow", "(Lnet/minecraft/resources/ResourceKey;)Lnet/minecraft/core/Registry;", |state, rt, args| {
            let access = recv_handle(args)?;
            let key = args.get(1).and_then(|value| value.as_ref()).ok_or_else(|| "RegistryAccess.registryOrThrow key missing".to_owned())?;
            let mut st = lock(state);
            let key_data = st.resource_keys.get(&key.0).cloned().ok_or_else(|| "RegistryAccess.registryOrThrow key not ResourceKey".to_owned())?;
            let registry_id = format!("{}:{}", key_data.namespace, key_data.path);
            let prop_key = format!("registry:{registry_id}");
            if let Some(existing) = st.object_props.get(&access.0).and_then(|props| props.get(&prop_key)).copied() {
                return Ok(Some(existing));
            }
            let value = if let Some(id) = builtin_id(&registry_id) {
                builtin_registry(rt, &mut st, id)
            } else {
                let existing_handle = st.registries.iter().find(|(_, data)| data.id == registry_id).map(|(handle, _)| *handle);
                match existing_handle {
                    Some(handle) => JValue::Ref(ObjHandle(handle)),
                    None => alloc_registry(rt, &mut st, registry_id),
                }
            };
            st.object_props.entry(access.0).or_default().insert(prop_key, value);
            Ok(Some(value))
        });
    }

    reg(loader, &state, &mut count, "net/neoforged/neoforge/registries/DeferredRegister", "create", "(Lnet/minecraft/core/Registry;Ljava/lang/String;)Lnet/neoforged/neoforge/registries/DeferredRegister;", |state, rt, args| {
        let registry = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "DeferredRegister.create registry missing".to_owned())?;
        let namespace = str_arg(rt, args, 1)?;
        let mut st = lock(state);
        let registry_id = st.registries.get(&registry.0).map(|reg| reg.id.clone())
            .ok_or_else(|| "DeferredRegister.create unbound registry".to_owned())?;
        Ok(Some(alloc_deferred_register_handle(rt, &mut st, namespace, registry_id)))
    });
    reg(loader, &state, &mut count, "net/neoforged/neoforge/registries/DeferredRegister", "create", "(Lnet/minecraft/resources/ResourceKey;Ljava/lang/String;)Lnet/neoforged/neoforge/registries/DeferredRegister;", |state, rt, args| {
        let resource_key = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "DeferredRegister.create key missing".to_owned())?;
        let namespace = str_arg(rt, args, 1)?;
        let mut st = lock(state);
        let registry_id = st.resource_keys.get(&resource_key.0).map(|key| format!("{}:{}", key.namespace, key.path))
            .ok_or_else(|| "DeferredRegister.create invalid registry key".to_owned())?;
        Ok(Some(alloc_deferred_register_handle(rt, &mut st, namespace, registry_id)))
    });
    reg(loader, &state, &mut count, "net/neoforged/neoforge/registries/DeferredRegister", "create", "(Lnet/minecraft/resources/ResourceLocation;Ljava/lang/String;)Lnet/neoforged/neoforge/registries/DeferredRegister;", |state, rt, args| {
        let loc = args.first().and_then(|v| v.as_ref());
        let namespace = str_arg(rt, args, 1)?;
        let mut st = lock(state);
        let registry_id = loc
            .and_then(|h| st.locations.get(&h.0))
            .map(|(ns, p)| format!("{ns}:{p}"))
            .unwrap_or_else(|| "minecraft:registry".to_owned());
        Ok(Some(alloc_deferred_register_handle(rt, &mut st, namespace, registry_id)))
    });
    for desc in [
        "(Lnet/minecraft/resources/ResourceKey;Ljava/lang/String;)Lnet/neoforged/neoforge/registries/DeferredRegister$DataComponents;",
        "(Ljava/lang/String;)Lnet/neoforged/neoforge/registries/DeferredRegister$DataComponents;",
    ] {
        reg(loader, &state, &mut count, "net/neoforged/neoforge/registries/DeferredRegister", "createDataComponents", desc, |state, rt, args| {
            let namespace = if args.len() >= 2 {
                str_arg(rt, args, 1)?
            } else {
                str_arg(rt, args, 0)?
            };
            let mut st = lock(state);
            Ok(Some(alloc_deferred_register_handle(rt, &mut st, namespace, "minecraft:data_component_type".to_owned())))
        });
    }
    reg(loader, &state, &mut count, "net/neoforged/neoforge/registries/DeferredRegister", "createEntities", "(Ljava/lang/String;)Lnet/neoforged/neoforge/registries/DeferredRegister$Entities;", |state, rt, args| {
        let namespace = str_arg(rt, args, 0)?;
        let mut st = lock(state);
        Ok(Some(alloc_deferred_register_handle(rt, &mut st, namespace, "minecraft:entity_type".to_owned())))
    });
    reg(loader, &state, &mut count, "net/neoforged/neoforge/registries/DeferredRegister", "makeRegistry", "(Ljava/util/function/Consumer;)Lnet/minecraft/core/Registry;", |state, rt, args| {
        let register = recv_handle(args)?;
        let mut st = lock(state);
        let reg_id = st
            .deferred_registers
            .get(&register.0)
            .map(|d| d.registry.clone())
            .unwrap_or_else(|| "minecraft:registry".to_owned());
        Ok(Some(alloc_registry(rt, &mut st, reg_id)))
    });
    for (method, registry_id) in [("createBlocks", "minecraft:block"), ("createItems", "minecraft:item")] {
        reg(loader, &state, &mut count, "net/neoforged/neoforge/registries/DeferredRegister", method, "(Ljava/lang/String;)Lnet/neoforged/neoforge/registries/DeferredRegister;", move |state, rt, args| {
            let namespace = str_arg(rt, args, 0)?;
            let mut st = lock(state);
            Ok(Some(alloc_deferred_register_handle(rt, &mut st, namespace, registry_id.to_owned())))
        });
        let desc = if method == "createBlocks" {
            "(Ljava/lang/String;)Lnet/neoforged/neoforge/registries/DeferredRegister$Blocks;"
        } else {
            "(Ljava/lang/String;)Lnet/neoforged/neoforge/registries/DeferredRegister$Items;"
        };
        reg(loader, &state, &mut count, "net/neoforged/neoforge/registries/DeferredRegister", method, desc, move |state, rt, args| {
            let namespace = str_arg(rt, args, 0)?;
            let mut st = lock(state);
            Ok(Some(alloc_deferred_register_handle(rt, &mut st, namespace, registry_id.to_owned())))
        });
    }
    for owner in [
        "net/neoforged/neoforge/registries/DeferredRegister",
        "net/neoforged/neoforge/registries/DeferredRegister$DataComponents",
        "net/neoforged/neoforge/registries/DeferredRegister$Entities",
    ] {
        for desc in [
            "(Ljava/lang/String;Ljava/util/function/Supplier;)Lnet/neoforged/neoforge/registries/DeferredHolder;",
            "(Ljava/lang/String;Ljava/util/function/Function;)Lnet/neoforged/neoforge/registries/DeferredHolder;",
        ] {
            reg(loader, &state, &mut count, owner, "register", desc, |state, rt, args| {
                let register = recv_handle(args)?;
                let path = str_arg(rt, args, 1)?;
                let supplier = args.get(2).copied().unwrap_or(JValue::Null);
                let mut st = lock(state);
                let holder = register_deferred_holder(rt, &mut st, register, path, Some(supplier), None)?;
                Ok(Some(holder))
            });
        }
        reg(loader, &state, &mut count, owner, "register", "(Lnet/neoforged/bus/api/IEventBus;)V", |_, _, _| Ok(None));
    }
    reg(loader, &state, &mut count, "net/neoforged/neoforge/registries/DeferredRegister$DataComponents", "registerComponentType", "(Ljava/lang/String;Ljava/util/function/UnaryOperator;)Lnet/neoforged/neoforge/registries/DeferredHolder;", |state, rt, args| {
        let register = recv_handle(args)?;
        let path = str_arg(rt, args, 1)?;
        let mut st = lock(state);
        let val = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
        Ok(Some(register_deferred_holder(rt, &mut st, register, path, None, Some(val))?))
    });
    for (owner, holder_owner, simple_method, props_type, default_factory) in [
        (
            "net/neoforged/neoforge/registries/DeferredRegister$Items",
            "net/neoforged/neoforge/registries/DeferredItem",
            "registerSimpleItem",
            "Lnet/minecraft/world/item/Item$Properties;",
            "item",
        ),
        (
            "net/neoforged/neoforge/registries/DeferredRegister$Blocks",
            "net/neoforged/neoforge/registries/DeferredBlock",
            "registerSimpleBlock",
            "Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;",
            "block",
        ),
    ] {
        let register_desc = format!("(Ljava/lang/String;Ljava/util/function/Supplier;)L{holder_owner};");
        let simple_desc = format!("(Ljava/lang/String;)L{holder_owner};");
        let simple_props_desc = format!("(Ljava/lang/String;{props_type})L{holder_owner};");
        let simple_supplier_desc = format!("(Ljava/lang/String;Ljava/util/function/Supplier;)L{holder_owner};");
        reg(loader, &state, &mut count, owner, "register", &register_desc, move |state, rt, args| {
            let register = recv_handle(args)?;
            let path = str_arg(rt, args, 1)?;
            let supplier = args.get(2).copied().unwrap_or(JValue::Null);
            let mut st = lock(state);
            Ok(Some(register_deferred_holder(rt, &mut st, register, path, Some(supplier), None)?))
        });
        for desc in [&simple_desc, &simple_props_desc] {
            reg(loader, &state, &mut count, owner, simple_method, desc, move |state, rt, args| {
                let register = recv_handle(args)?;
                let path = str_arg(rt, args, 1)?;
                let mut st = lock(state);
                let value = if default_factory == "item" {
                    JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_ITEM, 0))
                } else {
                    let block_handle = rt.heap.alloc_instance(SHIM_CLASS_BLOCK, 0);
                    st.blocks_air.insert(block_handle.0, false);
                    JValue::Ref(block_handle)
                };
                Ok(Some(register_deferred_holder(rt, &mut st, register, path, None, Some(value))?))
            });
        }
        reg(loader, &state, &mut count, owner, simple_method, &simple_supplier_desc, move |state, rt, args| {
            let register = recv_handle(args)?;
            let path = str_arg(rt, args, 1)?;
            let supplier = args.get(2).copied().unwrap_or(JValue::Null);
            let mut st = lock(state);
            Ok(Some(register_deferred_holder(rt, &mut st, register, path, Some(supplier), None)?))
        });
        reg(loader, &state, &mut count, owner, "getEntries", "()Ljava/util/Collection;", |state, rt, args| {
            let register = recv_handle(args)?;
            let entries: Vec<JValue> = lock(state).deferred_registers.get(&register.0).map(|data| data.entries.iter().map(|handle| JValue::Ref(*handle)).collect()).unwrap_or_default();
            let list_handle = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
            lock(state).lists.insert(list_handle.0, entries);
            Ok(Some(JValue::Ref(list_handle)))
        });
        reg(loader, &state, &mut count, owner, "get", "()Ljava/util/function/Supplier;", |_, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(JValue::Ref(handle)))
        });
        reg(loader, &state, &mut count, owner, "register", "(Lnet/neoforged/bus/api/IEventBus;)V", |_, _, _| Ok(None));
    }
    for owner in [
        "net/neoforged/neoforge/registries/DeferredRegister$Items",
        "net/neoforged/neoforge/registries/DeferredRegister",
    ] {
        for desc in [
            "(Ljava/lang/String;Ljava/util/function/Function;)Lnet/neoforged/neoforge/registries/DeferredItem;",
            "(Ljava/lang/String;Ljava/util/function/Function;Lnet/minecraft/world/item/Item$Properties;)Lnet/neoforged/neoforge/registries/DeferredItem;",
        ] {
            reg(loader, &state, &mut count, owner, "registerItem", desc, |state, rt, args| {
                let register = recv_handle(args)?;
                let path = str_arg(rt, args, 1)?;
                let mut st = lock(state);
                let item_val = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_ITEM, 0));
                Ok(Some(register_deferred_holder(rt, &mut st, register, path, None, Some(item_val))?))
            });
        }
        for desc in [
            "(Lnet/minecraft/core/Holder;)Lnet/neoforged/neoforge/registries/DeferredItem;",
            "(Lnet/minecraft/core/Holder;Lnet/minecraft/world/item/Item$Properties;)Lnet/neoforged/neoforge/registries/DeferredItem;",
        ] {
            reg(loader, &state, &mut count, owner, "registerSimpleBlockItem", desc, |state, rt, args| {
                let register = recv_handle(args)?;
                let block_holder = args
                    .get(1)
                    .and_then(|v| v.as_ref())
                    .ok_or_else(|| "registerSimpleBlockItem block holder missing".to_owned())?;
                let mut st = lock(state);
                let path = st
                    .deferred_holders
                    .get(&block_holder.0)
                    .map(|data| data.path.clone())
                    .ok_or_else(|| "registerSimpleBlockItem unknown block holder".to_owned())?;
                let item_val = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_ITEM, 0));
                Ok(Some(register_deferred_holder(rt, &mut st, register, path, None, Some(item_val))?))
            });
        }
    }
    reg(loader, &state, &mut count, "net/neoforged/neoforge/registries/DeferredRegister", "register", "(Lnet/neoforged/bus/api/IEventBus;)V", |_, _, _| Ok(None));
    reg(loader, &state, &mut count, "net/neoforged/neoforge/registries/DeferredRegister", "getEntries", "()Ljava/util/Collection;", |state, rt, args| {
        let register = recv_handle(args)?;
        let entries: Vec<JValue> = lock(state).deferred_registers.get(&register.0).map(|data| data.entries.iter().map(|handle| JValue::Ref(*handle)).collect()).unwrap_or_default();
        let list_handle = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
        lock(state).lists.insert(list_handle.0, entries);
        Ok(Some(JValue::Ref(list_handle)))
    });
    reg(loader, &state, &mut count, "net/neoforged/neoforge/registries/DeferredRegister", "get", "()Ljava/util/function/Supplier;", |_, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(JValue::Ref(handle)))
    });
    for owner in [
        "net/neoforged/neoforge/registries/DeferredHolder",
        "net/neoforged/neoforge/registries/DeferredItem",
        "net/neoforged/neoforge/registries/DeferredBlock",
    ] {
        loader.restrict_shim_receiver(owner, &["get", "value", "isBound", "getId", "getKey"], SHIM_CLASS_DEFERRED_HOLDER);
        reg_ctx(loader, &state, &mut count, owner, "get", "()Ljava/lang/Object;", move |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let data = lock(state).deferred_holders.get(&handle.0).cloned().ok_or_else(|| format!("{owner}.get on non-holder"))?;
            if let Some(value) = data.value {
                return Ok(Some(value));
            }
            if let Some(supplier) = data.supplier {
                let value = invoke_supplier(loader, rt, supplier)?;
                if let Some(holder) = lock(state).deferred_holders.get_mut(&handle.0) {
                    holder.value = Some(value);
                }
                return Ok(Some(value));
            }
            Ok(Some(JValue::Null))
        });
        reg_ctx(loader, &state, &mut count, owner, "value", "()Ljava/lang/Object;", move |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let data = lock(state).deferred_holders.get(&handle.0).cloned().ok_or_else(|| format!("{owner}.value on non-holder"))?;
            if let Some(value) = data.value {
                return Ok(Some(value));
            }
            if let Some(supplier) = data.supplier {
                let value = invoke_supplier(loader, rt, supplier)?;
                if let Some(holder) = lock(state).deferred_holders.get_mut(&handle.0) {
                    holder.value = Some(value);
                }
                return Ok(Some(value));
            }
            Ok(Some(JValue::Null))
        });
        reg(loader, &state, &mut count, owner, "isBound", "()Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let bound = lock(state).deferred_holders.get(&handle.0).is_some_and(|data| data.bound || data.value.is_some());
            Ok(Some(JValue::I32(i32::from(bound))))
        });
        reg(loader, &state, &mut count, owner, "getId", "()Lnet/minecraft/resources/ResourceLocation;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let (namespace, path) = lock(state).deferred_holders.get(&handle.0).map(|data| (data.namespace.clone(), data.path.clone())).ok_or_else(|| "DeferredHolder.getId on non-holder".to_owned())?;
            let mut st = lock(state);
            Ok(Some(alloc_location(rt, &mut st, namespace, path)))
        });
        reg(loader, &state, &mut count, owner, "getKey", "()Lnet/minecraft/resources/ResourceKey;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let data = lock(state).deferred_holders.get(&handle.0).cloned().ok_or_else(|| "DeferredHolder.getKey on non-holder".to_owned())?;
            let mut st = lock(state);
            Ok(Some(alloc_resource_key(rt, &mut st, data.registry, data.namespace, data.path)))
        });
    }

    // ---- Shim Pack #3: IItemHandler / ItemStackHandler ----
    for owner in [
        "net/neoforged/neoforge/items/IItemHandler",
        "net/neoforged/neoforge/items/IItemHandlerModifiable",
        "net/neoforged/neoforge/items/ItemStackHandler",
    ] {
        reg(loader, &state, &mut count, owner, "<init>", "()V", |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            let empty = empty_item_stack(rt, &mut st);
            st.item_handlers.insert(handle.0, vec![empty; 9]);
            Ok(None)
        });
        reg(loader, &state, &mut count, owner, "<init>", "(I)V", |state, rt, args| {
            let handle = recv_handle(args)?;
            let size = i32_arg(args, 1)?.max(0) as usize;
            let mut st = lock(state);
            let empty = empty_item_stack(rt, &mut st);
            st.item_handlers.insert(handle.0, vec![empty; size]);
            Ok(None)
        });
        reg(loader, &state, &mut count, owner, "<init>", "(Lnet/minecraft/core/NonNullList;)V", |state, rt, args| {
            let handle = recv_handle(args)?;
            let source = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "ItemStackHandler nonnull list missing".to_owned())?;
            let mut slots = lock(state).lists.get(&source.0).cloned().unwrap_or_default();
            let empty = {
                let mut st = lock(state);
                empty_item_stack(rt, &mut st)
            };
            if slots.is_empty() {
                slots = vec![empty; 9];
            }
            lock(state).item_handlers.insert(handle.0, slots);
            Ok(None)
        });
        reg(loader, &state, &mut count, owner, "getSlots", "()I", |state, _, args| {
            let handle = recv_handle(args)?;
            let slots = lock(state).item_handlers.get(&handle.0).map_or(0, Vec::len);
            Ok(Some(JValue::I32(slots as i32)))
        });
        reg(loader, &state, &mut count, owner, "getSlotLimit", "(I)I", |state, _, args| {
            let handle = recv_handle(args)?;
            let slot = i32_arg(args, 1)?;
            let limit = if slot >= 0 && lock(state).item_handlers.get(&handle.0).is_some_and(|slots| (slot as usize) < slots.len()) {
                handler_slot_limit(slot)
            } else {
                0
            };
            Ok(Some(JValue::I32(limit)))
        });
        reg(loader, &state, &mut count, owner, "getStackInSlot", "(I)Lnet/minecraft/world/item/ItemStack;", |state, _rt, args| {
            let handle = recv_handle(args)?;
            let slot = i32_arg(args, 1)?;
            if slot < 0 {
                return Err("getStackInSlot negative slot".to_owned());
            }
            let st = lock(state);
            let stack = st.item_handlers.get(&handle.0).and_then(|slots| slots.get(slot as usize).copied());
            Ok(Some(stack.unwrap_or(JValue::Null)))
        });
        reg(loader, &state, &mut count, owner, "setStackInSlot", "(ILnet/minecraft/world/item/ItemStack;)V", |state, _, args| {
            let handle = recv_handle(args)?;
            let slot = i32_arg(args, 1)?;
            let stack = args.get(2).copied().unwrap_or(JValue::Null);
            let mut st = lock(state);
            let slots = st.item_handlers.get_mut(&handle.0).ok_or_else(|| "setStackInSlot on non-handler".to_owned())?;
            if slot < 0 || slot as usize >= slots.len() {
                return Err(format!("setStackInSlot slot {slot} out of bounds"));
            }
            slots[slot as usize] = stack;
            Ok(None)
        });
        reg(loader, &state, &mut count, owner, "isItemValid", "(ILnet/minecraft/world/item/ItemStack;)Z", |state, rt, args| {
            let handle = recv_handle(args)?;
            let slot = i32_arg(args, 1)?;
            let stack = args.get(2).copied().unwrap_or(JValue::Null);
            let st = lock(state);
            let in_range = st.item_handlers.get(&handle.0).is_some_and(|slots| slot >= 0 && (slot as usize) < slots.len());
            let non_empty = stack.as_ref().is_some_and(|h| st.item_stacks.get(&h.0).copied().unwrap_or(0) > 0);
            let _ = rt;
            Ok(Some(JValue::I32(i32::from(in_range && non_empty))))
        });
        reg(loader, &state, &mut count, owner, "insertItem", "(ILnet/minecraft/world/item/ItemStack;Z)Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let slot = i32_arg(args, 1)?;
            let incoming = args.get(2).copied().unwrap_or(JValue::Null);
            let simulate = i32_arg(args, 3)? != 0;
            let incoming_handle = incoming.as_ref().ok_or_else(|| "insertItem stack missing".to_owned())?;
            let mut st = lock(state);
            let incoming_count = st.item_stacks.get(&incoming_handle.0).copied().unwrap_or(0);
            if incoming_count <= 0 {
                let empty = empty_item_stack(rt, &mut st);
                return Ok(Some(empty));
            }
            let incoming_item = st.item_ids.get(&incoming_handle.0).copied().unwrap_or(JValue::Null);
            let slots = st.item_handlers.get(&handle.0).cloned().ok_or_else(|| "insertItem on non-handler".to_owned())?;
            if slot < 0 || slot as usize >= slots.len() {
                return Err(format!("insertItem slot {slot} out of bounds"));
            }
            let existing = slots[slot as usize];
            let existing_handle = existing.as_ref();
            let existing_count = existing_handle.and_then(|h| st.item_stacks.get(&h.0).copied()).unwrap_or(0);
            let existing_item = existing_handle.and_then(|h| st.item_ids.get(&h.0).copied()).unwrap_or(JValue::Null);
            if existing_count > 0 && item_identity(rt, &st, existing_item) != item_identity(rt, &st, incoming_item) {
                let remainder = item_stack_copy(rt, &mut st, incoming_handle);
                return Ok(Some(remainder));
            }
            let limit = handler_slot_limit(slot);
            let capacity = (limit - existing_count).max(0);
            let moved = incoming_count.min(capacity);
            let remainder_count = incoming_count - moved;
            if !simulate && moved > 0 {
                if existing_count > 0 {
                    if let Some(existing_handle) = existing_handle {
                        set_item_count(rt, &mut st, existing_handle, existing_count + moved);
                    }
                } else {
                    let replacement = alloc_item_stack_with(rt, &mut st, incoming_item, moved);
                    if let Some(slots) = st.item_handlers.get_mut(&handle.0) {
                        slots[slot as usize] = replacement;
                    }
                }
                set_item_count(rt, &mut st, incoming_handle, remainder_count);
            }
            let remainder = item_stack_copy(rt, &mut st, incoming_handle);
            if let Some(rem_handle) = remainder.as_ref() {
                set_item_count(rt, &mut st, rem_handle, remainder_count);
            }
            Ok(Some(remainder))
        });
        reg(loader, &state, &mut count, owner, "extractItem", "(IIZ)Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let slot = i32_arg(args, 1)?;
            let amount = i32_arg(args, 2)?;
            let simulate = i32_arg(args, 3)? != 0;
            let mut st = lock(state);
            let slots = st.item_handlers.get(&handle.0).cloned().ok_or_else(|| "extractItem on non-handler".to_owned())?;
            if slot < 0 || slot as usize >= slots.len() {
                return Err(format!("extractItem slot {slot} out of bounds"));
            }
            let Some(existing) = slots[slot as usize].as_ref() else {
                let empty = empty_item_stack(rt, &mut st);
                return Ok(Some(empty));
            };
            let existing_count = st.item_stacks.get(&existing.0).copied().unwrap_or(0);
            let extracted = existing_count.min(amount.max(0));
            if extracted <= 0 {
                let empty = empty_item_stack(rt, &mut st);
                return Ok(Some(empty));
            }
            let extracted_stack = item_stack_copy(rt, &mut st, existing);
            if let Some(extracted_handle) = extracted_stack.as_ref() {
                set_item_count(rt, &mut st, extracted_handle, extracted);
            }
            if !simulate {
                let remaining = existing_count - extracted;
                set_item_count(rt, &mut st, existing, remaining);
                if remaining == 0 {
                    let empty = empty_item_stack(rt, &mut st);
                    if let Some(slots) = st.item_handlers.get_mut(&handle.0) {
                        slots[slot as usize] = empty;
                    }
                }
            }
            Ok(Some(extracted_stack))
        });
    }

    // ---- Shim Pack #3: net/minecraft/core/NonNullList ----
    reg(loader, &state, &mut count, "net/minecraft/core/NonNullList", "withSize", "(ILjava/lang/Object;)Lnet/minecraft/core/NonNullList;", |state, rt, args| {
        let size = i32_arg(args, 0)?.max(0) as usize;
        let element = args.get(1).copied().unwrap_or(JValue::Null);
        let handle = rt.heap.alloc_instance(SHIM_CLASS_NONNULL_LIST, 0);
        lock(state).lists.insert(handle.0, vec![element; size]);
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, &state, &mut count, "net/minecraft/core/NonNullList", "create", "()Lnet/minecraft/core/NonNullList;", |state, rt, _| {
        let mut st = lock(state);
        Ok(Some(alloc_nonnull_list(rt, &mut st, Vec::new())))
    });
    reg(loader, &state, &mut count, "net/minecraft/core/NonNullList", "of", "(Ljava/lang/Object;[Ljava/lang/Object;)Lnet/minecraft/core/NonNullList;", |state, rt, args| {
        let array = args.get(1).and_then(|v| v.as_ref());
        let mut items = Vec::new();
        if let Some(array) = array {
            let len = array_len_of(rt, array).unwrap_or(0);
            for index in 0..len {
                items.push(array_elem_of(rt, array, index).unwrap_or(JValue::Null));
            }
        }
        let mut st = lock(state);
        Ok(Some(alloc_nonnull_list(rt, &mut st, items)))
    });
    reg(loader, &state, &mut count, "net/minecraft/core/NonNullList", "get", "(I)Ljava/lang/Object;", |state, _, args| {
        let handle = recv_handle(args)?;
        let index = i32_arg(args, 1)?;
        let st = lock(state);
        let value = st.lists.get(&handle.0).and_then(|list| list.get(usize::try_from(index).ok()?)).copied().ok_or_else(|| format!("NonNullList index {index} out of bounds"))?;
        Ok(Some(value))
    });
    reg(loader, &state, &mut count, "net/minecraft/core/NonNullList", "set", "(ILjava/lang/Object;)Ljava/lang/Object;", |state, _, args| {
        let handle = recv_handle(args)?;
        let index = i32_arg(args, 1)?;
        let value = args.get(2).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let slot = st.lists.get_mut(&handle.0).and_then(|list| list.get_mut(usize::try_from(index).ok()?)).ok_or_else(|| format!("NonNullList index {index} out of bounds"))?;
        let old = *slot;
        *slot = value;
        Ok(Some(old))
    });
    reg(loader, &state, &mut count, "net/minecraft/core/NonNullList", "size", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        let size = lock(state).lists.get(&handle.0).map_or(0, Vec::len);
        Ok(Some(JValue::I32(size as i32)))
    });
    reg(loader, &state, &mut count, "net/minecraft/core/NonNullList", "clear", "()V", |state, _, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        if let Some(list) = st.lists.get_mut(&handle.0) {
            list.clear();
        }
        Ok(None)
    });
    reg(loader, &state, &mut count, "net/minecraft/core/NonNullList", "iterator", "()Ljava/util/Iterator;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let snapshot = lock(state).lists.get(&handle.0).cloned().unwrap_or_default();
        let iter_handle = rt.heap.alloc_instance(SHIM_CLASS_ITERATOR, 0);
        lock(state).iterators.insert(iter_handle.0, (snapshot, 0));
        lock(state).iterator_sources.insert(iter_handle.0, handle.0);
        Ok(Some(JValue::Ref(iter_handle)))
    });
    reg(loader, &state, &mut count, "net/minecraft/core/NonNullList", "isEmpty", "()Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let empty = lock(state).lists.get(&handle.0).is_none_or(Vec::is_empty);
        Ok(Some(JValue::I32(i32::from(empty))))
    });
    reg(loader, &state, &mut count, "net/minecraft/core/NonNullList", "add", "(Ljava/lang/Object;)Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let value = args.get(1).copied().unwrap_or(JValue::Null);
        lock(state).lists.entry(handle.0).or_default().push(value);
        Ok(Some(JValue::I32(1)))
    });
    reg(loader, &state, &mut count, "net/minecraft/core/NonNullList", "addAll", "(Ljava/util/Collection;)Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let source = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "NonNullList.addAll source missing".to_owned())?;
        let mut st = lock(state);
        let additions = st.lists.get(&source.0).cloned().unwrap_or_default();
        let list = st.lists.entry(handle.0).or_default();
        let changed = !additions.is_empty();
        list.extend(additions);
        Ok(Some(JValue::I32(i32::from(changed))))
    });

    // ---- Shim Pack #3: BlockState / Property / Block ----
    reg(loader, &state, &mut count, "net/minecraft/world/level/block/state/properties/BooleanProperty", "create", "(Ljava/lang/String;)Lnet/minecraft/world/level/block/state/properties/BooleanProperty;", |state, rt, args| {
        let name = str_arg(rt, args, 0)?;
        let mut st = lock(state);
        Ok(Some(alloc_property_with_values(
            crate::classloader::SHIM_CLASS_BOOLEAN_PROPERTY,
            rt,
            &mut st,
            name,
            vec!["true".to_owned(), "false".to_owned()],
        )))
    });
    reg(loader, &state, &mut count, "net/minecraft/world/level/block/state/properties/IntegerProperty", "create", "(Ljava/lang/String;II)Lnet/minecraft/world/level/block/state/properties/IntegerProperty;", |state, rt, args| {
        let name = str_arg(rt, args, 0)?;
        let min = args.get(1).and_then(|v| v.as_i32()).unwrap_or(0);
        let max = args.get(2).and_then(|v| v.as_i32()).unwrap_or(min).max(min);
        let values: Vec<String> = (min..=max.min(min.saturating_add(1024)))
            .map(|n| n.to_string())
            .collect();
        let mut st = lock(state);
        Ok(Some(alloc_property_with_values(crate::classloader::SHIM_CLASS_INTEGER_PROPERTY, rt, &mut st, name, values)))
    });
    reg_ctx(loader, &state, &mut count, "net/minecraft/world/level/block/state/StateDefinition$Builder", "add", "([Lnet/minecraft/world/level/block/state/properties/Property;)Lnet/minecraft/world/level/block/state/StateDefinition$Builder;", |loader, state, rt, args| {
        let builder = recv_handle(args)?;
        if let Some(arr_handle) = args.get(1).and_then(|v| v.as_ref()) {
            let len = array_len_of(rt, arr_handle).unwrap_or(0);
            let mut entries = Vec::new();
            for idx in 0..len {
                let Some(JValue::Ref(prop_handle)) = array_elem_of(rt, arr_handle, idx) else {
                    if std::env::var_os("MCHYPER_TRACE_BLOCK_STATES").is_some() {
                        eprintln!("StateDefinition$Builder.add[{idx}]: null property");
                    }
                    continue;
                };
                if let Some((prop_name, values)) =
                    rt.property_possible_values.get(&prop_handle.0).cloned()
                {
                    entries.push((prop_name, values, prop_handle));
                    continue;
                }
                // Fall back to invoking real lifted Property.getName() + getPossibleValues()
                // so any vanilla or modded EnumProperty/DirectionProperty/IntegerProperty works
                // without manual property shims.
                let name_val = loader
                    .invoke_virtual(prop_handle, "getName", "()Ljava/lang/String;", &[], rt)
                    .ok()
                    .flatten();
                let Some(prop_name) = name_val.and_then(|v| heap_string(rt, v)) else {
                    continue;
                };
                let mut values = Vec::new();
                if let Ok(Some(JValue::Ref(coll_handle))) = loader.invoke_virtual(
                    prop_handle,
                    "getPossibleValues",
                    "()Ljava/util/Collection;",
                    &[],
                    rt,
                ) {
                    let raw_items: Vec<JValue> = {
                        let st = lock(state);
                        if let Some(list) = st.lists.get(&coll_handle.0) {
                            list.clone()
                        } else if let Some(set) = st.sets.get(&coll_handle.0) {
                            set.clone()
                        } else {
                            Vec::new()
                        }
                    };
                    let items = if !raw_items.is_empty() {
                        raw_items
                    } else if let Ok(Some(JValue::Ref(arr))) = loader.invoke_virtual(
                        coll_handle,
                        "toArray",
                        "()[Ljava/lang/Object;",
                        &[],
                        rt,
                    ) {
                        let n = array_len_of(rt, arr).unwrap_or(0);
                        (0..n)
                            .filter_map(|i| array_elem_of(rt, arr, i))
                            .collect()
                    } else {
                        Vec::new()
                    };
                    for item in items {
                        let label = loader
                            .invoke_virtual(
                                prop_handle,
                                "getName",
                                "(Ljava/lang/Comparable;)Ljava/lang/String;",
                                &[item],
                                rt,
                            )
                            .ok()
                            .flatten()
                            .and_then(|v| heap_string(rt, v))
                            .unwrap_or_else(|| {
                                let st = lock(state);
                                stringify(rt, &st, item).to_ascii_lowercase()
                            });
                        values.push(label);
                    }
                }
                if !values.is_empty() {
                    rt.property_possible_values
                        .insert(prop_handle.0, (prop_name.clone(), values.clone()));
                    entries.push((prop_name, values, prop_handle));
                }
            }
            let target = rt.state_def_builders.entry(builder.0).or_default();
            let mut st = lock(state);
            let captured = st.state_builder_properties.entry(builder.0).or_default();
            for (prop_name, values, property) in entries {
                captured.insert(prop_name.clone(), property);
                target.insert(prop_name, values);
            }
        }
        Ok(Some(JValue::Ref(builder)))
    });
    for desc in ["()Lnet/minecraft/world/level/block/state/StateHolder;", "()Lnet/minecraft/world/level/block/state/BlockState;"] {
        reg(loader, &state, &mut count, "net/minecraft/world/level/block/state/StateDefinition", "any", desc, |state, _, args| {
            let value = object_prop_get(&lock(state), recv_handle(args)?, "first_state");
            if is_null_value(value) { return Err("StateDefinition.any on an uninitialized definition".into()) }
            Ok(Some(value))
        });
    }
    state_properties::register(loader, &state, &mut count);
    for owner in ["net/minecraft/world/level/block/Block", "net/minecraft/world/level/block/state/BlockBehaviour"] {
        reg_ctx(loader, &state, &mut count, owner, "<init>", "(Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;)V", move |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let props = args.get(1).copied().ok_or_else(|| "missing block properties".to_owned())?;
            if is_null_value(props) {
                return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
            }
            if !props.as_ref().is_some_and(|h| loader.is_instance_of_name(h, "net/minecraft/world/level/block/state/BlockBehaviour$Properties", rt)) {
                return Err("expected BlockBehaviour.Properties".to_owned().into());
            }
            loader.set_instance_field_by_name(handle, "properties", props, rt);
            lock(state).object_props.entry(handle.0).or_default().insert("properties".into(), props);
            if owner == "net/minecraft/world/level/block/Block" && loader.is_instance_of_name(handle, owner, rt) {
                state_properties::initialize_block_states(loader, state, rt, handle)?;
            }
            Ok(None)
        });
        reg(loader, &state, &mut count, owner, "registerDefaultState", "(Lnet/minecraft/world/level/block/state/BlockState;)V", |state, rt, args| {
            let handle = recv_handle(args)?;
            let state_value = args.get(1).copied().unwrap_or(JValue::Null);
            let mut st = lock(state);
            let mut prop_map = HashMap::new();
            if let Some(state_handle) = state_value.as_ref()
                && let Some(data) = st.block_states.get_mut(&state_handle.0)
            {
                data.block = JValue::Ref(handle);
                let props_snapshot = data.props.clone();
                for (prop_name, prop_ref, prop_val) in props_snapshot {
                    let clean_name = prop_name
                        .strip_prefix("prop:")
                        .unwrap_or(&prop_name)
                        .to_owned();
                    let label = state_properties::saved_label(&st, prop_ref, prop_val)
                        .map(str::to_owned).unwrap_or_else(|| property_value_name(rt, &st, prop_val));
                    prop_map.insert(clean_name, label);
                }
            }
            if !prop_map.is_empty() {
                rt.block_default_props.insert(handle.0, prop_map);
            }
            st.object_props
                .entry(handle.0)
                .or_default()
                .insert("default_state".to_owned(), state_value);
            Ok(None)
        });
        reg(loader, &state, &mut count, owner, "defaultBlockState", "()Lnet/minecraft/world/level/block/state/BlockState;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let stored = object_prop_get(&lock(state), handle, "default_state");
            if !is_null_value(stored) {
                return Ok(Some(stored));
            }
            let air = lock(state).blocks_air.get(&handle.0).copied().unwrap_or(false);
            let mut st = lock(state);
            Ok(Some(alloc_block_state(rt, &mut st, JValue::Ref(handle), air, Vec::new())))
        });
    }
    reg(loader, &state, &mut count, "net/minecraft/world/level/block/Block", "getDescriptionId", "()Ljava/lang/String;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let text = match lock(state).blocks_air.get(&handle.0).copied() {
            Some(true) => "block.minecraft.air".to_owned(),
            _ => format!("block.object.{}", handle.0),
        };
        Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
    });
    reg(loader, &state, &mut count, "net/minecraft/world/level/block/Block", "getName", "()Lnet/minecraft/network/chat/MutableComponent;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let text = match lock(state).blocks_air.get(&handle.0).copied() {
            Some(true) => "block.minecraft.air".to_owned(),
            _ => format!("block.object.{}", handle.0),
        };
        let mut st = lock(state);
        Ok(Some(alloc_component(rt, text, &mut st)))
    });
    reg(loader, &state, &mut count, "net/minecraft/world/level/block/state/BlockState", "<init>", "()V", |state, _rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        st.block_states.insert(handle.0, BlockStateData { block: JValue::Null, air: true, props: Vec::new() });
        Ok(None)
    });
    reg(loader, &state, &mut count, "net/minecraft/world/level/block/state/BlockState", "getBlock", "()Lnet/minecraft/world/level/block/Block;", |state, _, args| {
        let handle = recv_handle(args)?;
        let block = lock(state).block_states.get(&handle.0).map(|data| data.block).unwrap_or(JValue::Null);
        Ok(Some(block))
    });
    reg(loader, &state, &mut count, "net/minecraft/world/level/block/state/BlockState", "isAir", "()Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let air = lock(state).block_states.get(&handle.0).is_some_and(|data| data.air);
        Ok(Some(JValue::I32(i32::from(air))))
    });
    reg(loader, &state, &mut count, "net/minecraft/world/level/block/state/BlockState", "getValue", "(Lnet/minecraft/world/level/block/state/properties/Property;)Ljava/lang/Comparable;", |state, _, args| {
        let handle = recv_handle(args)?;
        let property = args.get(1).copied().unwrap_or(JValue::Null);
        let st = lock(state);
        let key = property_key(&st, property);
        let value = st.block_states.get(&handle.0).and_then(|data| data.props.iter().find(|(k, _, _)| *k == key).map(|(_, _, v)| *v)).unwrap_or(JValue::Null);
        Ok(Some(value))
    });
    reg_ctx(loader, &state, &mut count, "net/minecraft/world/level/block/state/BlockState", "setValue", "(Lnet/minecraft/world/level/block/state/properties/Property;Ljava/lang/Comparable;)Ljava/lang/Object;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let property = args.get(1).copied().unwrap_or(JValue::Null);
        let value = args.get(2).copied().unwrap_or(JValue::Null);
        if let Some(h) = property.as_ref() {
            state_properties::label(loader, state, rt, h, value)?;
        }
        let lifted_prop_name = property
            .as_ref()
            .and_then(|h| loader.get_instance_field_by_name(h, "name", rt))
            .and_then(|v| heap_string(rt, v));
        let mut st = lock(state);
        if let (Some(h), Some(name)) = (property.as_ref(), lifted_prop_name) {
            st.properties.entry(h.0).or_insert(name);
        }
        let data = st.block_states.get(&handle.0).cloned().ok_or_else(|| "BlockState.setValue on non-state".to_owned())?;
        let key = property_key(&st, property);
        let mut props = data.props.clone();
        if let Some(entry) = props.iter_mut().find(|(k, _, _)| *k == key) {
            entry.2 = value;
        } else {
            props.push((key, property, value));
        }
        Ok(Some(alloc_block_state(rt, &mut st, data.block, data.air, props)))
    });
    reg(loader, &state, &mut count, "net/minecraft/world/level/block/state/BlockState", "is", "(Lnet/minecraft/world/level/block/Block;)Z", |state, rt, args| {
        let handle = recv_handle(args)?;
        let block = args.get(1).copied().unwrap_or(JValue::Null);
        let st = lock(state);
        let own = st.block_states.get(&handle.0).map(|data| data.block).unwrap_or(JValue::Null);
        let equal = item_identity(rt, &st, own) == item_identity(rt, &st, block);
        Ok(Some(JValue::I32(i32::from(equal))))
    });
    reg(loader, &state, &mut count, "net/minecraft/world/level/block/state/BlockState", "hasProperty", "(Lnet/minecraft/world/level/block/state/properties/Property;)Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let property = args.get(1).copied().unwrap_or(JValue::Null);
        let st = lock(state);
        let key = property_key(&st, property);
        let found = st.block_states.get(&handle.0).is_some_and(|data| data.props.iter().any(|(k, _, _)| *k == key));
        Ok(Some(JValue::I32(i32::from(found))))
    });
    reg(loader, &state, &mut count, "net/minecraft/world/level/block/state/BlockState", "getProperties", "()Ljava/util/Collection;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let props: Vec<JValue> = lock(state).block_states.get(&handle.0).map(|data| data.props.iter().map(|(_, p, _)| *p).collect()).unwrap_or_default();
        let list_handle = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
        lock(state).lists.insert(list_handle.0, props);
        Ok(Some(JValue::Ref(list_handle)))
    });
    reg(loader, &state, &mut count, "net/minecraft/world/level/block/state/BlockState", "getLightEmission", "(Lnet/minecraft/world/level/block/BlockGetter;Lnet/minecraft/core/BlockPos;)I", |_, _, _| Ok(Some(JValue::I32(0))));

    // ---- Shim Pack #3: Level / LevelAccessor / BlockEntity ----
    let level_state_getter = |state: &Arc<Mutex<ShimState>>, rt: &mut McRuntime, args: &[JValue]| -> ShimResult {
        let level_handle = recv_handle(args)?;
        let pos_handle = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "Level.getBlockState pos missing".to_owned())?;
        let mut st = lock(state);
        let coords = pos_of(rt, &st, pos_handle).ok_or_else(|| "Level.getBlockState pos not BlockPos".to_owned())?;
        if let Some(value) = st.levels.get(&level_handle.0).and_then(|level| level.blocks.get(&coords)).copied() {
            return Ok(Some(value));
        }
        let air = alloc_block_state(rt, &mut st, JValue::Null, true, Vec::new());
        st.levels.entry(level_handle.0).or_default().blocks.insert(coords, air);
        Ok(Some(air))
    };
    let level_block_entity_getter = |state: &Arc<Mutex<ShimState>>, rt: &mut McRuntime, args: &[JValue]| -> ShimResult {
        let level_handle = recv_handle(args)?;
        let pos_value = args.get(1).copied().unwrap_or(JValue::Null);
        let pos_handle = pos_value.as_ref().ok_or_else(|| "Level.getBlockEntity pos missing".to_owned())?;
        let mut st = lock(state);
        let coords = pos_of(rt, &st, pos_handle).ok_or_else(|| "Level.getBlockEntity pos not BlockPos".to_owned())?;
        if let Some(value) = st.levels.get(&level_handle.0).and_then(|level| level.block_entities.get(&coords)).copied() {
            return Ok(Some(value));
        }
        let entity = alloc_block_entity(rt, &mut st, pos_value);
        st.levels.entry(level_handle.0).or_default().block_entities.insert(coords, entity);
        Ok(Some(entity))
    };
    for owner in [
        "net/minecraft/world/level/Level",
        "net/minecraft/world/level/LevelAccessor",
        "net/minecraft/world/level/LevelReader",
        "net/minecraft/world/level/BlockGetter",
        "net/minecraft/server/level/ServerLevel",
        "net/minecraft/client/multiplayer/ClientLevel",
    ] {
        {
            let captured = state.clone();
            let f = level_state_getter;
            reg(loader, &state, &mut count, owner, "getBlockState", "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/block/state/BlockState;", move |_state, rt, args| f(&captured, rt, args));
        }
        {
            let captured = state.clone();
            let f = level_block_entity_getter;
            reg(loader, &state, &mut count, owner, "getBlockEntity", "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/block/entity/BlockEntity;", move |_state, rt, args| f(&captured, rt, args));
        }
    }
    reg(loader, &state, &mut count, "net/minecraft/world/level/Level", "isClientSide", "()Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let client = lock(state).levels.get(&handle.0).is_some_and(|level| level.client_side);
        Ok(Some(JValue::I32(i32::from(client))))
    });
    for owner in [
        "net/minecraft/world/level/LevelAccessor",
        "net/minecraft/world/level/BlockGetter",
    ] {
        reg(loader, &state, &mut count, owner, "isClientSide", "()Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let client = lock(state).levels.get(&handle.0).is_some_and(|level| level.client_side);
            Ok(Some(JValue::I32(i32::from(client))))
        });
    }
    reg(loader, &state, &mut count, "net/minecraft/client/multiplayer/ClientLevel", "isClientSide", "()Z", |_, _, _| Ok(Some(JValue::I32(1))));
    reg(loader, &state, &mut count, "net/minecraft/world/level/Level", "getGameTime", "()J", |state, rt, args| {
        let handle = recv_handle(args)?;
        let tick = lock(state).levels.get(&handle.0).map_or_else(|| rt.world.current_tick() as i64, |level| level.game_time);
        Ok(Some(JValue::I64(tick)))
    });
    reg(loader, &state, &mut count, "net/minecraft/world/level/Level", "setBlockAndUpdate", "(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;)Z", |state, rt, args| {
        let level_handle = recv_handle(args)?;
        let pos_handle = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "Level.setBlockAndUpdate pos missing".to_owned())?;
        let block_state = args.get(2).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let coords = pos_of(rt, &st, pos_handle).ok_or_else(|| "Level.setBlockAndUpdate pos not BlockPos".to_owned())?;
        st.levels.entry(level_handle.0).or_default().blocks.insert(coords, block_state);
        Ok(Some(JValue::I32(1)))
    });
    reg(loader, &state, &mut count, "net/minecraft/world/level/Level", "setBlock", "(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;I)Z", |state, rt, args| {
        let level_handle = recv_handle(args)?;
        let pos_handle = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "Level.setBlock pos missing".to_owned())?;
        let block_state = args.get(2).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let coords = pos_of(rt, &st, pos_handle).ok_or_else(|| "Level.setBlock pos not BlockPos".to_owned())?;
        st.levels.entry(level_handle.0).or_default().blocks.insert(coords, block_state);
        Ok(Some(JValue::I32(1)))
    });
    reg(loader, &state, &mut count, "net/minecraft/world/level/Level", "removeBlockEntity", "(Lnet/minecraft/core/BlockPos;)V", |state, rt, args| {
        let level_handle = recv_handle(args)?;
        let pos_handle = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "Level.removeBlockEntity pos missing".to_owned())?;
        let mut st = lock(state);
        let coords = pos_of(rt, &st, pos_handle).ok_or_else(|| "Level.removeBlockEntity pos not BlockPos".to_owned())?;
        if let Some(level) = st.levels.get_mut(&level_handle.0) {
            level.block_entities.remove(&coords);
        }
        Ok(None)
    });
    reg(loader, &state, &mut count, "net/minecraft/world/level/Level", "isLoaded", "(Lnet/minecraft/core/BlockPos;)Z", |_, _, _| Ok(Some(JValue::I32(1))));
    reg(loader, &state, &mut count, "net/minecraft/world/level/Level", "hasNeighborSignal", "(Lnet/minecraft/core/BlockPos;)Z", |_, _, _| Ok(Some(JValue::I32(0))));
    reg(loader, &state, &mut count, "net/minecraft/world/level/Level", "registryAccess", "()Lnet/minecraft/core/RegistryAccess;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "registry_access");
        if !is_null_value(existing) {
            return Ok(Some(existing));
        }
        let access = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let mut st = lock(state);
        st.object_props.entry(access.0).or_default().insert("level".to_owned(), JValue::Ref(handle));
        set_object_prop(&mut st, handle, "registry_access", JValue::Ref(access));
        Ok(Some(JValue::Ref(access)))
    });
    reg(loader, &state, &mut count, "net/minecraft/world/level/block/entity/BlockEntity", "getBlockState", "()Lnet/minecraft/world/level/block/state/BlockState;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        let supplied = object_prop_get(&st, handle, "block_entity_state");
        if !is_null_value(supplied) {
            return Ok(Some(supplied));
        }
        let pos = st.block_entity_positions.get(&handle.0).copied().unwrap_or(JValue::Null);
        st.block_states.entry(handle.0).or_insert_with(|| BlockStateData { block: pos, air: true, props: Vec::new() });
        Ok(Some(alloc_block_state(rt, &mut st, pos, true, Vec::new())))
    });
    block_entity_level::register(loader, &state, &mut count);

    // ---- Shim Pack #3: FriendlyByteBuf / RegistryFriendlyByteBuf ----
    for owner in [
        "net/minecraft/network/FriendlyByteBuf",
        "net/minecraft/network/RegistryFriendlyByteBuf",
    ] {
        reg(loader, &state, &mut count, owner, "<init>", "()V", |state, rt, args| {
            let handle = recv_handle(args)?;
            lock(state).byte_bufs.insert(handle.0, ByteBufState::default());
            let _ = rt;
            Ok(None)
        });
        reg(loader, &state, &mut count, owner, "<init>", "(Lio/netty/buffer/ByteBuf;Lnet/minecraft/core/RegistryAccess;)V", |state, _, args| {
            let handle = recv_handle(args)?;
            lock(state).byte_bufs.insert(handle.0, ByteBufState::default());
            Ok(None)
        });
        reg(loader, &state, &mut count, owner, "writeInt", "(I)Lnet/minecraft/network/FriendlyByteBuf;", |state, _, args| {
            let handle = recv_handle(args)?;
            let value = i32_arg(args, 1)?;
            lock(state).byte_bufs.entry(handle.0).or_default().data.extend_from_slice(&value.to_be_bytes());
            Ok(Some(JValue::Ref(handle)))
        });
        reg(loader, &state, &mut count, owner, "readInt", "()I", |state, _, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            let bytes = st.byte_bufs.entry(handle.0).or_default().read_exact(4)?;
            Ok(Some(JValue::I32(i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))))
        });
        reg(loader, &state, &mut count, owner, "writeVarInt", "(I)Lnet/minecraft/network/FriendlyByteBuf;", |state, _, args| {
            let handle = recv_handle(args)?;
            let value = i32_arg(args, 1)?;
            lock(state).byte_bufs.entry(handle.0).or_default().write_varint(value);
            Ok(Some(JValue::Ref(handle)))
        });
        reg(loader, &state, &mut count, owner, "readVarInt", "()I", |state, _, args| {
            let handle = recv_handle(args)?;
            let value = lock(state).byte_bufs.entry(handle.0).or_default().read_varint()?;
            Ok(Some(JValue::I32(value)))
        });
        reg(loader, &state, &mut count, owner, "writeLong", "(J)Lnet/minecraft/network/FriendlyByteBuf;", |state, _, args| {
            let handle = recv_handle(args)?;
            let value = i64_arg(args, 1)?;
            lock(state).byte_bufs.entry(handle.0).or_default().data.extend_from_slice(&value.to_be_bytes());
            Ok(Some(JValue::Ref(handle)))
        });
        reg(loader, &state, &mut count, owner, "readLong", "()J", |state, _, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            let bytes = st.byte_bufs.entry(handle.0).or_default().read_exact(8)?;
            Ok(Some(JValue::I64(i64::from_be_bytes(bytes.try_into().map_err(|_| "bad long bytes".to_owned())?))))
        });
        reg(loader, &state, &mut count, owner, "writeBoolean", "(Z)Lnet/minecraft/network/FriendlyByteBuf;", |state, _, args| {
            let handle = recv_handle(args)?;
            let value = if i32_arg(args, 1)? != 0 { 1_u8 } else { 0_u8 };
            lock(state).byte_bufs.entry(handle.0).or_default().data.push(value);
            Ok(Some(JValue::Ref(handle)))
        });
        reg(loader, &state, &mut count, owner, "readBoolean", "()Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let value = lock(state).byte_bufs.entry(handle.0).or_default().read_u8()?;
            Ok(Some(JValue::I32(i32::from(value != 0))))
        });
        reg(loader, &state, &mut count, owner, "writeByte", "(I)Lnet/minecraft/network/FriendlyByteBuf;", |state, _, args| {
            let handle = recv_handle(args)?;
            let value = i32_arg(args, 1)? as u8;
            lock(state).byte_bufs.entry(handle.0).or_default().data.push(value);
            Ok(Some(JValue::Ref(handle)))
        });
        reg(loader, &state, &mut count, owner, "readByte", "()B", |state, _, args| {
            let handle = recv_handle(args)?;
            let value = lock(state).byte_bufs.entry(handle.0).or_default().read_u8()?;
            Ok(Some(JValue::I32(i32::from(value as i8))))
        });
        reg(loader, &state, &mut count, owner, "writeUtf", "(Ljava/lang/String;)Lnet/minecraft/network/FriendlyByteBuf;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let text = str_arg(rt, args, 1)?;
            let bytes = text.as_bytes();
            let mut st = lock(state);
            let buf = st.byte_bufs.entry(handle.0).or_default();
            buf.write_varint(bytes.len() as i32);
            buf.data.extend_from_slice(bytes);
            Ok(Some(JValue::Ref(handle)))
        });
        reg(loader, &state, &mut count, owner, "readUtf", "()Ljava/lang/String;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let (length, bytes) = {
                let mut st = lock(state);
                let buf = st.byte_bufs.entry(handle.0).or_default();
                let length = buf.read_varint()?.max(0) as usize;
                let bytes = buf.read_exact(length)?;
                (length, bytes)
            };
            let _ = length;
            let text = String::from_utf8(bytes).map_err(|err| format!("readUtf bad utf8: {err}"))?;
            Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
        });
        reg(loader, &state, &mut count, owner, "writeBlockPos", "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/network/FriendlyByteBuf;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let pos_handle = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "writeBlockPos pos missing".to_owned())?;
            let coords = {
                let st = lock(state);
                pos_of(rt, &st, pos_handle).ok_or_else(|| "writeBlockPos pos not BlockPos".to_owned())?
            };
            let mut st = lock(state);
            let buf = st.byte_bufs.entry(handle.0).or_default();
            buf.data.extend_from_slice(&(coords.0 as i64).to_be_bytes());
            buf.data.extend_from_slice(&(coords.1 as i64).to_be_bytes());
            buf.data.extend_from_slice(&(coords.2 as i64).to_be_bytes());
            Ok(Some(JValue::Ref(handle)))
        });
        reg(loader, &state, &mut count, owner, "readBlockPos", "()Lnet/minecraft/core/BlockPos;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            let coords = {
                let buf = st.byte_bufs.entry(handle.0).or_default();
                let bx = buf.read_exact(8)?;
                let by = buf.read_exact(8)?;
                let bz = buf.read_exact(8)?;
                (
                    i64::from_be_bytes(bx.try_into().map_err(|_| "bad blockpos x".to_owned())?) as i32,
                    i64::from_be_bytes(by.try_into().map_err(|_| "bad blockpos y".to_owned())?) as i32,
                    i64::from_be_bytes(bz.try_into().map_err(|_| "bad blockpos z".to_owned())?) as i32,
                )
            };
            let moved = alloc_block_pos(rt, &mut st, coords);
            Ok(Some(JValue::Ref(moved)))
        });
    }

    // ---- Shim Pack #3: java/lang/Record / Character / Enum.valueOf ----
    reg(loader, &state, &mut count, "java/lang/Record", "<init>", "()V", |_, _, _| Ok(None));
    reg(loader, &state, &mut count, "java/lang/Character", "valueOf", "(C)Ljava/lang/Character;", |state, rt, args| {
        let code = i32_arg(args, 0)?;
        let mut st = lock(state);
        Ok(Some(alloc_boxed_character(rt, &mut st, code)))
    });
    reg(loader, &state, &mut count, "java/lang/Character", "charValue", "()C", |state, rt, args| {
        let st = lock(state);
        let inner = boxed_inner(rt, &st, args.first().copied().unwrap_or(JValue::Null))?;
        match inner {
            JValue::I32(value) => Ok(Some(JValue::I32(value & 0xFFFF))),
            JValue::I64(value) => Ok(Some(JValue::I32((value as i32) & 0xFFFF))),
            other => Err(format!("charValue on {other:?}")),
        }
    });
    reg(loader, &state, &mut count, "java/lang/Character", "isDigit", "(I)Z", |_, _, args| {
        let code = i32_arg(args, 0)?;
        let is_digit = u32::try_from(code).ok().and_then(char::from_u32).is_some_and(|ch| ch.is_numeric());
        Ok(Some(JValue::I32(i32::from(is_digit))))
    });
    reg_ctx(loader, &state, &mut count, "java/lang/Enum", "valueOf", "(Ljava/lang/Class;Ljava/lang/String;)Ljava/lang/Enum;", |loader, _state, rt, args| {
        if args.iter().any(|v| is_null_value(*v)) {
            return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
        }
        let class_handle = recv_handle(args)?;
        let name = str_arg(rt, args, 1)?;
        let class_name = loader.class_name_of_object(class_handle).ok_or_else(|| "Enum.valueOf on non-Class".to_owned())?.to_owned();
        loader.ensure_initialized(&class_name, rt)?;
        let constant = loader.loaded_class(&class_name).is_some_and(|c| {
            c.super_name.as_deref() == Some("java/lang/Enum")
                && c.fields.iter().any(|f| f.name == name && f.is_static
                    && f.descriptor == format!("L{class_name};")
                    && (c.access_flags & 0x4000 == 0 || f.access_flags & 0x4000 != 0))
        });
        if constant && let Some(value) = loader.get_static(&class_name, &name) {
            return Ok(Some(value));
        }
        Err(loader.implicit_exception("java/lang/IllegalArgumentException", rt))
    });

    // ---- Shim Pack #3: Optional higher-order methods ----
    reg_ctx(loader, &state, &mut count, "java/util/Optional", "map", "(Ljava/util/function/Function;)Ljava/util/Optional;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let function = args.get(1).copied().unwrap_or(JValue::Null);
        let inner = lock(state).optionals.get(&handle.0).copied().flatten();
        let mapped = match inner {
            Some(value) => Some(invoke_function(loader, rt, function, value)?),
            None => None,
        };
        let mut st = lock(state);
        Ok(Some(alloc_optional(rt, &mut st, mapped)))
    });
    reg_ctx(loader, &state, &mut count, "java/util/Optional", "filter", "(Ljava/util/function/Predicate;)Ljava/util/Optional;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let predicate = args.get(1).copied().unwrap_or(JValue::Null);
        let inner = lock(state).optionals.get(&handle.0).copied().flatten();
        let kept = match inner {
            Some(value) if invoke_predicate(loader, rt, predicate, value)? => Some(value),
            _ => None,
        };
        let mut st = lock(state);
        Ok(Some(alloc_optional(rt, &mut st, kept)))
    });
    reg_ctx(loader, &state, &mut count, "java/util/Optional", "ifPresent", "(Ljava/util/function/Consumer;)V", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let consumer = args.get(1).copied().unwrap_or(JValue::Null);
        let inner = lock(state).optionals.get(&handle.0).copied().flatten();
        if let Some(value) = inner {
            invoke_consumer(loader, rt, consumer, value)?;
        }
        Ok(None)
    });
    reg_ctx(loader, &state, &mut count, "java/util/Optional", "flatMap", "(Ljava/util/function/Function;)Ljava/util/Optional;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let function = args.get(1).copied().unwrap_or(JValue::Null);
        let inner = lock(state).optionals.get(&handle.0).copied().flatten();
        let mapped = match inner {
            Some(value) => {
                let result = invoke_function(loader, rt, function, value)?;
                result.as_ref().and_then(|h| lock(state).optionals.get(&h.0).copied().flatten())
            }
            None => None,
        };
        let mut st = lock(state);
        Ok(Some(alloc_optional(rt, &mut st, mapped)))
    });
    reg_ctx(loader, &state, &mut count, "java/util/Optional", "orElseGet", "(Ljava/util/function/Supplier;)Ljava/lang/Object;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let supplier = args.get(1).copied().unwrap_or(JValue::Null);
        let inner = lock(state).optionals.get(&handle.0).copied().flatten();
        match inner {
            Some(value) => Ok(Some(value)),
            None => Ok(Some(invoke_supplier(loader, rt, supplier)?)),
        }
    });
    reg_ctx(loader, &state, &mut count, "java/util/Optional", "orElseThrow", "(Ljava/util/function/Supplier;)Ljava/lang/Object;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let supplier = args.get(1).copied().unwrap_or(JValue::Null);
        let inner = lock(state).optionals.get(&handle.0).copied().flatten();
        match inner {
            Some(value) => Ok(Some(value)),
            None => {
                let supplied = invoke_supplier(loader, rt, supplier)?;
                match supplied.as_ref().filter(|h| !h.is_null()) {
                    Some(object) => Err(loader.thrown(object, rt)),
                    None => Err(loader.implicit_exception("java/lang/NullPointerException", rt)),
                }
            }
        }
    });
    reg_ctx(loader, &state, &mut count, "java/util/Optional", "orElseThrow", "()Ljava/lang/Object;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        match lock(state).optionals.get(&handle.0).copied().flatten() {
            Some(value) => Ok(Some(value)),
            None => Err(loader.implicit_exception("java/util/NoSuchElementException", rt)),
        }
    });
    reg(loader, &state, &mut count, "java/util/Optional", "stream", "()Ljava/util/stream/Stream;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let items: Vec<JValue> = lock(state).optionals.get(&handle.0).copied().flatten().into_iter().collect();
        let mut st = lock(state);
        Ok(Some(alloc_stream(rt, &mut st, items)))
    });
    reg(loader, &state, &mut count, "java/util/Optional", "or", "(Ljava/util/function/Supplier;)Ljava/util/Optional;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let supplier = args.get(1).copied().unwrap_or(JValue::Null);
        let inner = lock(state).optionals.get(&handle.0).copied().flatten();
        let mut st = lock(state);
        if inner.is_some() {
            return Ok(Some(alloc_optional(rt, &mut st, inner)));
        }
        let _ = supplier;
        Ok(Some(alloc_optional(rt, &mut st, None)))
    });
    reg(loader, &state, &mut count, "java/util/EnumSet", "of", "(Ljava/lang/Enum;)Ljava/util/EnumSet;", |state, rt, args| {
        let value = args.first().copied().unwrap_or(JValue::Null);
        let set_handle = rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0);
        lock(state).sets.insert(set_handle.0, vec![value]);
        Ok(Some(JValue::Ref(set_handle)))
    });
    reg(loader, &state, &mut count, "java/util/EnumSet", "of", "(Ljava/lang/Enum;[Ljava/lang/Enum;)Ljava/util/EnumSet;", |state, rt, args| {
        let mut values = vec![args.first().copied().unwrap_or(JValue::Null)];
        if let Some(array) = args.get(1).and_then(|v| v.as_ref()) {
            let len = array_len_of(rt, array).unwrap_or(0);
            for index in 0..len {
                values.push(array_elem_of(rt, array, index).unwrap_or(JValue::Null));
            }
        }
        let set_handle = rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0);
        lock(state).sets.insert(set_handle.0, values);
        Ok(Some(JValue::Ref(set_handle)))
    });
    reg(loader, &state, &mut count, "java/util/EnumSet", "noneOf", "(Ljava/lang/Class;)Ljava/util/EnumSet;", |state, rt, _| {
        let set_handle = rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0);
        lock(state).sets.insert(set_handle.0, Vec::new());
        Ok(Some(JValue::Ref(set_handle)))
    });
    for (owner, desc) in [
        ("java/util/EnumSet", "()Ljava/util/EnumSet;"),
        ("java/util/HashSet", "()Ljava/util/EnumSet;"),
        ("java/util/HashSet", "()Ljava/lang/Object;"),
    ] {
        reg(loader, &state, &mut count, owner, "clone", desc, |state, rt, args| {
            let handle = recv_handle(args)?;
            let cloned = lock(state).sets.get(&handle.0).cloned().unwrap_or_default();
            let out = rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0);
            lock(state).sets.insert(out.0, cloned);
            Ok(Some(JValue::Ref(out)))
        });
    }



    reg(loader, &state, &mut count, "net/minecraft/world/item/Item$Properties", "<init>", "()V", |state, _, args| {
        let handle = recv_handle(args)?;
        lock(state).object_props.entry(handle.0).or_default().insert("max_stack_size".to_owned(), JValue::I32(64));
        Ok(None)
    });
    reg_ctx(loader, &state, &mut count, "net/minecraft/world/level/block/state/BlockBehaviour$Properties", "of", "()Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;", |loader, state, rt, _| {
        // The 1.21.1 factory constructs a new Properties. Compiled setters
        // access its real instance fields, including constructor defaults.
        let owner = "net/minecraft/world/level/block/state/BlockBehaviour$Properties";
        let handle = if loader.ensure_class_loaded(owner) {
            let instance = loader.new_instance(owner, rt)?;
            loader.invoke_constructor(instance, owner, "()V", &[], rt)?;
            instance
        } else {
            rt.heap.alloc_instance(crate::classloader::SHIM_CLASS_BLOCK_PROPERTIES, 0)
        };
        lock(state).object_props.entry(handle.0).or_default();
        Ok(Some(JValue::Ref(handle)))
    });
    reg_ctx(loader, &state, &mut count, "net/minecraft/world/item/Item", "<init>", "(Lnet/minecraft/world/item/Item$Properties;)V", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        block_properties::initialize_item(loader, state, rt, handle, args.get(1))?;
        Ok(None)
    });
    reg_ctx(loader, &state, &mut count, "net/minecraft/world/item/BlockItem", "<init>", "(Lnet/minecraft/world/level/block/Block;Lnet/minecraft/world/item/Item$Properties;)V", |loader, state, rt, args| {
        let item = recv_handle(args)?;
        let block = args.get(1).and_then(|v| v.as_ref()).filter(|h| !h.is_null())
            .ok_or_else(|| "BlockItem requires a block".to_owned())?;
        block_properties::initialize_item(loader, state, rt, item, args.get(2))?;
        rt.block_item_targets.insert(item.0, block.0);
        Ok(None)
    });
    reg(loader, &state, &mut count, "net/minecraft/world/item/BlockItem", "getBlock", "()Lnet/minecraft/world/level/block/Block;", |_, rt, args| {
        let item = recv_handle(args)?;
        let block = rt.block_item_targets.get(&item.0)
            .ok_or_else(|| "BlockItem has no block".to_owned())?;
        Ok(Some(JValue::Ref(ObjHandle(*block))))
    });

    // ---- Shim Pack #3: DataComponentType builder / TagKey / tags ----
    reg(loader, &state, &mut count, "net/minecraft/tags/TagKey", "create", "(Lnet/minecraft/resources/ResourceKey;Lnet/minecraft/resources/ResourceLocation;)Lnet/minecraft/tags/TagKey;", |state, rt, args| {
        let registry_key = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "TagKey.create registry key missing".to_owned())?;
        let location = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "TagKey.create location missing".to_owned())?;
        tag_key(rt, &mut lock(state), registry_key, location).map(Some)
    });
    reg(loader, &state, &mut count, "net/minecraft/tags/TagKey", "location", "()Lnet/minecraft/resources/ResourceLocation;", |state, _, args| {
        let handle = recv_handle(args)?;
        let location = lock(state).tag_keys.get(&handle.0).map(|t| t.1).ok_or_else(|| "TagKey.location on non-TagKey".to_owned())?;
        Ok(Some(JValue::Ref(location)))
    });
    reg(loader, &state, &mut count, "net/minecraft/tags/TagKey", "registry", "()Lnet/minecraft/resources/ResourceKey;", |state, _, args| {
        let handle = recv_handle(args)?;
        let registry = lock(state).tag_keys.get(&handle.0).map(|t| t.0).ok_or_else(|| "TagKey registry unavailable".to_owned())?;
        Ok(Some(JValue::Ref(registry)))
    });
    for (owner, id) in [
        ("net/minecraft/tags/ItemTags", "minecraft:item"),
        ("net/minecraft/tags/BlockTags", "minecraft:block"),
        ("net/minecraft/tags/FluidTags", "minecraft:fluid"),
    ] {
        reg(loader, &state, &mut count, owner, "create", "(Lnet/minecraft/resources/ResourceLocation;)Lnet/minecraft/tags/TagKey;", move |state, rt, args| {
            let location = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "TagKey.create location missing".to_owned())?;
            let mut st = lock(state);
            let registry = tag_registry(rt, &mut st, id);
            tag_key(rt, &mut st, registry, location).map(Some)
        });
    }

    // ---- Shim Pack #3: math / creative tab / level resource / packets / reflection / loader misc ----
    reg(loader, &state, &mut count, "java/lang/System", "currentTimeMillis", "()J", |_, rt, _| {
        Ok(Some(JValue::I64(rt.world.current_tick().saturating_mul(50) as i64)))
    });
    reg(loader, &state, &mut count, "java/lang/System", "nanoTime", "()J", |_, rt, _| {
        Ok(Some(JValue::I64(rt.world.current_tick().saturating_mul(50_000_000) as i64)))
    });
    reg(loader, &state, &mut count, "java/lang/System", "identityHashCode", "(Ljava/lang/Object;)I", |_, _, args| {
        let code = match args.first().copied() {
            Some(JValue::Ref(h)) => h.0,
            _ => 0,
        };
        Ok(Some(JValue::I32(code)))
    });
    reg(loader, &state, &mut count, "java/lang/System", "registerNatives", "()V", |_, _, _| Ok(None));
    reg(loader, &state, &mut count, "java/lang/System", "arraycopy", "(Ljava/lang/Object;ILjava/lang/Object;II)V", |_, rt, args| {
        let src = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "System.arraycopy null src".to_owned())?;
        let src_pos = i32_arg(args, 1)?.max(0) as usize;
        let dst = args.get(2).and_then(|v| v.as_ref()).ok_or_else(|| "System.arraycopy null dst".to_owned())?;
        let dst_pos = i32_arg(args, 3)?.max(0) as usize;
        let len = i32_arg(args, 4)?.max(0) as usize;
        let mut copied = Vec::with_capacity(len);
        for offset in 0..len {
            copied.push(array_elem_of(rt, src, src_pos + offset).unwrap_or(JValue::Null));
        }
        for (offset, val) in copied.into_iter().enumerate() {
            set_array_elem(rt, dst, dst_pos + offset, val);
        }
        Ok(None)
    });
    reg(loader, &state, &mut count, "net/minecraft/world/level/block/entity/BlockEntity", "<init>", "(Lnet/minecraft/world/level/block/entity/BlockEntityType;Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let pos = args.get(2).copied().unwrap_or(JValue::Null);
        let _ = rt;
        let mut st = lock(state);
        st.block_entity_positions.insert(handle.0, pos);
        set_object_prop(&mut st, handle, "block_entity_type", args.get(1).copied().unwrap_or(JValue::Null));
        set_object_prop(&mut st, handle, "block_entity_state", args.get(3).copied().unwrap_or(JValue::Null));
        Ok(None)
    });

    // ---- Shim Pack #3: reflection / logging / mod list / event bus / minecraft singleton ----
    reg_ctx(loader, &state, &mut count, "java/lang/Class", "getSuperclass", "()Ljava/lang/Class;", |loader, _, rt, args| {
        let class_handle = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Class.getSuperclass receiver missing".to_owned())?;
        let Some(class_name) = loader.class_name_of_object(class_handle).map(str::to_owned) else {
            return Ok(Some(JValue::Null));
        };
        match loader.superclass_of(&class_name) {
            Some(super_name) => Ok(Some(loader.class_object_for_name(&super_name, rt))),
            None => Ok(Some(JValue::Null)),
        }
    });
    reg_ctx(loader, &state, &mut count, "java/lang/Class", "getComponentType", "()Ljava/lang/Class;", |loader, _, rt, args| {
        let class_handle = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Class.getComponentType receiver missing".to_owned())?;
        let Some(class_name) = loader.class_name_of_object(class_handle).map(str::to_owned) else {
            return Ok(Some(JValue::Null));
        };
        if let Some(rest) = class_name.strip_prefix('[') {
            let component = rest
                .strip_prefix('L')
                .and_then(|s| s.strip_suffix(';'))
                .unwrap_or(rest);
            return Ok(Some(loader.class_object_for_name(component, rt)));
        }
        Ok(Some(loader.class_object_for_name("java/lang/Object", rt)))
    });
    reg_ctx(loader, &state, &mut count, "java/lang/Class", "isPrimitive", "()Z", |loader, _, _, args| {
        let class_handle = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Class.isPrimitive receiver missing".to_owned())?;
        let is_prim = loader
            .class_name_of_object(class_handle)
            .is_some_and(|n| matches!(n, "boolean" | "byte" | "char" | "short" | "int" | "long" | "float" | "double" | "void" | "Z" | "B" | "C" | "S" | "I" | "J" | "F" | "D" | "V"));
        Ok(Some(JValue::I32(i32::from(is_prim))))
    });
    reg_ctx(loader, &state, &mut count, "java/lang/Class", "isArray", "()Z", |loader, _, _, args| {
        let class_handle = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Class.isArray receiver missing".to_owned())?;
        let is_arr = loader
            .class_name_of_object(class_handle)
            .is_some_and(|n| n.starts_with('['));
        Ok(Some(JValue::I32(i32::from(is_arr))))
    });
    class_modifiers::register(loader, &state, &mut count);
    reg_ctx(loader, &state, &mut count, "java/lang/Class", "isAssignableFrom", "(Ljava/lang/Class;)Z", |loader, _, _, args| {
        let target_h = args.first().and_then(|v| v.as_ref());
        let other_h = args.get(1).and_then(|v| v.as_ref());
        let (Some(th), Some(oh)) = (target_h, other_h) else {
            return Ok(Some(JValue::I32(0)));
        };
        let target = loader.class_name_of_object(th).map(str::to_owned);
        let other = loader.class_name_of_object(oh).map(str::to_owned);
        let ok = match (target, other) {
            (Some(t), Some(o)) => loader.is_assignable_from(&t, &o),
            _ => false,
        };
        Ok(Some(JValue::I32(i32::from(ok))))
    });
    for (method, desc) in [
        ("getDeclaredMethods0", "(Z)[Ljava/lang/reflect/Method;"),
        ("getDeclaredClasses0", "()[Ljava/lang/Class;"),
        ("getNestMembers0", "()[Ljava/lang/Class;"),
        ("getPermittedSubclasses0", "()[Ljava/lang/Class;"),
        ("getRecordComponents0", "()[Ljava/lang/reflect/RecordComponent;"),
    ] {
        reg(loader, &state, &mut count, "java/lang/Class", method, desc, |_, rt, _| {
            Ok(Some(alloc_object_array(rt, &[])))
        });
    }
    reg_ctx(loader, &state, &mut count, "java/lang/Class", "getInterfaces0", "()[Ljava/lang/Class;", |loader, _, rt, args| {
        let ifaces = args
            .first()
            .and_then(|v| v.as_ref())
            .and_then(|h| loader.class_name_of_object(h).map(str::to_owned))
            .map(|cn| loader.interfaces_of(&cn))
            .unwrap_or_default();
        let elems: Vec<JValue> = ifaces
            .into_iter()
            .map(|name| loader.class_object_for_name(&name, rt))
            .collect();
        Ok(Some(alloc_object_array(rt, &elems)))
    });
    reg_ctx(loader, &state, &mut count, "java/lang/Class", "initClassName", "()Ljava/lang/String;", |loader, _, rt, args| {
        let name = args
            .first()
            .and_then(|v| v.as_ref())
            .and_then(|h| loader.class_name_of_object(h).map(str::to_owned))
            .unwrap_or_else(|| "java/lang/Object".to_owned())
            .replace('/', ".");
        Ok(Some(JValue::Ref(rt.heap.alloc_string(name))))
    });
    reg_ctx(loader, &state, &mut count, "java/lang/Class", "getPrimitiveClass", "(Ljava/lang/String;)Ljava/lang/Class;", |loader, _, rt, args| {
        let name = str_arg(rt, args, 0).unwrap_or_else(|_| "int".to_owned());
        Ok(Some(loader.class_object_for_name(&name, rt)))
    });
    reg(loader, &state, &mut count, "java/lang/Class", "getNestHost0", "()Ljava/lang/Class;", |_, _, args| {
        Ok(Some(args.first().copied().unwrap_or(JValue::Null)))
    });
    reg(loader, &state, &mut count, "java/lang/Class", "registerNatives", "()V", |_, _, _| Ok(None));
    for (method, desc) in [
        ("getEnclosingMethod0", "()[Ljava/lang/Object;"),
        ("getDeclaringClass0", "()Ljava/lang/Class;"),
        ("getSimpleBinaryName0", "()Ljava/lang/String;"),
        ("getGenericSignature0", "()Ljava/lang/String;"),
    ] {
        reg(loader, &state, &mut count, "java/lang/Class", method, desc, |_, _, _| Ok(Some(JValue::Null)));
    }
    for (method, desc) in [
        ("isRecord0", "()Z"),
        ("isHidden", "()Z"),
        ("desiredAssertionStatus0", "(Ljava/lang/Class;)Z"),
    ] {
        reg(loader, &state, &mut count, "java/lang/Class", method, desc, |_, _, _| Ok(Some(JValue::I32(0))));
    }
    reg(loader, &state, &mut count, "java/lang/Class", "getClassFileVersion0", "()I", |_, _, _| Ok(Some(JValue::I32(65))));
    reg(loader, &state, &mut count, "java/lang/Class", "getClassAccessFlagsRaw0", "()I", |_, _, _| Ok(Some(JValue::I32(1))));
    reg_ctx(loader, &state, &mut count, "jdk/internal/reflect/Reflection", "getCallerClass", "()Ljava/lang/Class;", |loader, _, rt, _| {
        let caller = loader.parent_class().map(str::to_owned);
        Ok(Some(caller.map_or(JValue::Null, |name| loader.class_object_for_name(&name, rt))))
    });
    reg(loader, &state, &mut count, "jdk/internal/reflect/Reflection", "getClassAccessFlags", "(Ljava/lang/Class;)I", |_, _, _| Ok(Some(JValue::I32(1))));
    reg(loader, &state, &mut count, "jdk/internal/reflect/Reflection", "areNestMates", "(Ljava/lang/Class;Ljava/lang/Class;)Z", |_, _, _| Ok(Some(JValue::I32(1))));
    reg(loader, &state, &mut count, "java/security/AccessController", "ensureMaterializedForStackWalk", "(Ljava/lang/Object;)V", |_, _, _| Ok(None));
    reg(loader, &state, &mut count, "java/security/AccessController", "getStackAccessControlContext", "()Ljava/security/AccessControlContext;", |_, _, _| Ok(Some(JValue::Null)));
    reg(loader, &state, &mut count, "java/security/AccessController", "getInheritedAccessControlContext", "()Ljava/security/AccessControlContext;", |_, _, _| Ok(Some(JValue::Null)));
    for desc in [
        "(Ljava/security/PrivilegedAction;)Ljava/lang/Object;",
        "(Ljava/security/PrivilegedExceptionAction;)Ljava/lang/Object;",
    ] {
        reg_ctx(loader, &state, &mut count, "java/security/AccessController", "doPrivileged", desc, |loader, _, rt, args| {
            let Some(action) = args.first().and_then(|v| v.as_ref()) else {
                return Ok(Some(JValue::Null));
            };
            loader
                .invoke_virtual(action, "run", "()Ljava/lang/Object;", &[], rt)
                .map(|opt| Some(opt.unwrap_or(JValue::Null)))
        });
    }
    for method in ["newInstance", "newArray"] {
        reg(loader, &state, &mut count, "java/lang/reflect/Array", method, "(Ljava/lang/Class;I)Ljava/lang/Object;", |_, rt, args| {
            let len = i32_arg(args, 1)?.max(0) as usize;
            let elems = vec![JValue::Null; len];
            Ok(Some(alloc_object_array(rt, &elems)))
        });
    }
    reg_ctx(loader, &state, &mut count, "jdk/internal/misc/Unsafe", "getUnsafe", "()Ljdk/internal/misc/Unsafe;", |loader, state, rt, _| {
        let existing = lock(state)
            .object_props
            .get(&0)
            .and_then(|p| p.get("jdk_unsafe"))
            .copied();
        if let Some(val) = existing {
            return Ok(Some(val));
        }
        let handle = loader
            .new_instance("jdk/internal/misc/Unsafe", rt)
            .unwrap_or_else(|_| rt.heap.alloc_instance(ClassId::OBJECT, 0));
        lock(state)
            .object_props
            .entry(0)
            .or_default()
            .insert("jdk_unsafe".to_owned(), JValue::Ref(handle));
        Ok(Some(JValue::Ref(handle)))
    });
    reg_ctx(loader, &state, &mut count, "jdk/internal/misc/Unsafe", "objectFieldOffset0", "(Ljava/lang/reflect/Field;)J", |loader, _, rt, args| {
        let field = recv_handle(&args[1..])?;
        let (owner, name) = reflected_fields::identity(loader, rt, field)?;
        let Some(meta) = loader.loaded_class(&owner).and_then(|c| c.fields.iter().find(|f| f.name == name)) else {
            return Err(ClassLoadError::FieldNotFound(format!("{owner}.{name}")));
        };
        if meta.is_static {
            return Err(loader.implicit_exception("java/lang/IllegalArgumentException", rt));
        }
        let slot = loader.field_slot(&owner, &name, &meta.descriptor)
            .ok_or_else(|| ClassLoadError::FieldNotFound(format!("{owner}.{name}")))?;
        Ok(Some(JValue::I64(slot as i64)))
    });
    reg_ctx(loader, &state, &mut count, "jdk/internal/misc/Unsafe", "objectFieldOffset", "(Ljava/lang/Class;Ljava/lang/String;)J", |loader, _, rt, args| {
        let cls = args.get(1).and_then(|v| v.as_ref());
        let field_name = str_arg(rt, args, 2).unwrap_or_default();
        let slot = cls
            .and_then(|h| loader.class_name_of_object(h).map(str::to_owned))
            .and_then(|cn| loader.field_slot_by_name(&cn, &field_name))
            .unwrap_or(0);
        Ok(Some(JValue::I64(slot as i64)))
    });
    reg(loader, &state, &mut count, "jdk/internal/misc/Unsafe", "compareAndSetReference", "(Ljava/lang/Object;JLjava/lang/Object;Ljava/lang/Object;)Z", |_, rt, args| {
        let Some(obj) = args.get(1).and_then(|v| v.as_ref()) else {
            return Ok(Some(JValue::I32(0)));
        };
        let slot = i64_arg(args, 2)?.max(0) as usize;
        let expected = args.get(3).copied().unwrap_or(JValue::Null);
        let new_val = args.get(4).copied().unwrap_or(JValue::Null);
        let current = rt.heap.get_field(obj, slot).unwrap_or(JValue::Null);
        if current == expected {
            let _ = rt.heap.set_field(obj, slot, new_val);
            Ok(Some(JValue::I32(1)))
        } else {
            Ok(Some(JValue::I32(0)))
        }
    });
    reg(loader, &state, &mut count, "jdk/internal/misc/Unsafe", "compareAndSetInt", "(Ljava/lang/Object;JII)Z", |_, rt, args| {
        let Some(obj) = args.get(1).and_then(|v| v.as_ref()) else {
            return Ok(Some(JValue::I32(0)));
        };
        let slot = i64_arg(args, 2)?.max(0) as usize;
        let expected = i32_arg(args, 3)?;
        let new_val = i32_arg(args, 4)?;
        let current = rt.heap.get_field(obj, slot).ok().and_then(|v| v.as_i32()).unwrap_or(0);
        if current == expected {
            let _ = rt.heap.set_field(obj, slot, JValue::I32(new_val));
            Ok(Some(JValue::I32(1)))
        } else {
            Ok(Some(JValue::I32(0)))
        }
    });
    reg(loader, &state, &mut count, "jdk/internal/misc/Unsafe", "compareAndSetLong", "(Ljava/lang/Object;JJJ)Z", |_, rt, args| {
        let Some(obj) = args.get(1).and_then(|v| v.as_ref()) else {
            return Ok(Some(JValue::I32(0)));
        };
        let slot = i64_arg(args, 2)?.max(0) as usize;
        let expected = i64_arg(args, 3)?;
        let new_val = i64_arg(args, 4)?;
        let current = rt.heap.get_field(obj, slot).ok().and_then(|v| v.as_i64()).unwrap_or(0);
        if current == expected {
            let _ = rt.heap.set_field(obj, slot, JValue::I64(new_val));
            Ok(Some(JValue::I32(1)))
        } else {
            Ok(Some(JValue::I32(0)))
        }
    });
    for method in ["getReferenceVolatile", "getReferenceAcquire", "getReference"] {
        reg(loader, &state, &mut count, "jdk/internal/misc/Unsafe", method, "(Ljava/lang/Object;J)Ljava/lang/Object;", |_, rt, args| {
            let Some(obj) = args.get(1).and_then(|v| v.as_ref()) else {
                return Ok(Some(JValue::Null));
            };
            let slot = i64_arg(args, 2)?.max(0) as usize;
            Ok(Some(rt.heap.get_field(obj, slot).unwrap_or(JValue::Null)))
        });
    }
    for method in ["putReferenceVolatile", "putReferenceRelease", "putReference"] {
        reg(loader, &state, &mut count, "jdk/internal/misc/Unsafe", method, "(Ljava/lang/Object;JLjava/lang/Object;)V", |_, rt, args| {
            if let Some(obj) = args.get(1).and_then(|v| v.as_ref()) {
                let slot = i64_arg(args, 2)?.max(0) as usize;
                let val = args.get(3).copied().unwrap_or(JValue::Null);
                let _ = rt.heap.set_field(obj, slot, val);
            }
            Ok(None)
        });
    }
    reg(loader, &state, &mut count, "java/util/concurrent/ConcurrentLinkedQueue", "offer", "(Ljava/lang/Object;)Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let value = args.get(1).copied().unwrap_or(JValue::Null);
        lock(state).lists.entry(handle.0).or_default().push(value);
        Ok(Some(JValue::I32(1)))
    });
    reg(loader, &state, &mut count, "java/util/concurrent/ConcurrentLinkedQueue", "poll", "()Ljava/lang/Object;", |state, _, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        let list = st.lists.entry(handle.0).or_default();
        Ok(Some(if list.is_empty() { JValue::Null } else { list.remove(0) }))
    });
    reg(loader, &state, &mut count, "java/util/concurrent/ConcurrentLinkedQueue", "peek", "()Ljava/lang/Object;", |state, _, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        Ok(Some(st.lists.get(&handle.0).and_then(|l| l.first().copied()).unwrap_or(JValue::Null)))
    });
    reg(loader, &state, &mut count, "java/lang/Float", "floatToRawIntBits", "(F)I", |_, _, args| {
        Ok(Some(JValue::I32((f32_arg(args, 0)?).to_bits() as i32)))
    });
    reg(loader, &state, &mut count, "java/lang/Float", "intBitsToFloat", "(I)F", |_, _, args| {
        Ok(Some(JValue::F64(f64::from(f32::from_bits(i32_arg(args, 0)? as u32)))))
    });
    reg(loader, &state, &mut count, "java/lang/Double", "doubleToRawLongBits", "(D)J", |_, _, args| {
        Ok(Some(JValue::I64((f64_arg(args, 0)?).to_bits() as i64)))
    });
    reg(loader, &state, &mut count, "java/lang/Double", "longBitsToDouble", "(J)D", |_, _, args| {
        Ok(Some(JValue::F64(f64::from_bits(i64_arg(args, 0)? as u64))))
    });
    // This runtime enters through mod code without System.initPhase1. At
    // the VM's native bootstrap boundary publish its private property map
    // for the original VM.getSavedProperty/getSavedProperties bytecode.
    reg_ctx(loader, &state, &mut count, "jdk/internal/misc/VM", "initialize", "()V", |loader, state, rt, _| {
        let mut st = lock(state);
        system_properties(loader, &mut st, rt)?;
        let saved = st.boot_properties.ok_or_else(|| "missing VM startup properties".to_owned())?;
        loader.set_static("jdk/internal/misc/VM", "savedProps", JValue::Ref(saved));
        Ok(None)
    });
    // Java caches this at VM startup. Changing the public property must
    // not change a later Writer.newLine() or the identity of this String.
    reg_ctx(loader, &state, &mut count, "java/lang/System", "lineSeparator", "()Ljava/lang/String;", |loader, state, rt, _| {
        let mut st = lock(state);
        system_properties(loader, &mut st, rt)?;
        let separator = st.boot_properties.and_then(|saved| st.maps.get(&saved.0))
            .and_then(|values| values.get(&string_key("line.separator"))).copied()
            .ok_or_else(|| "missing startup line separator".to_owned())?;
        Ok(Some(separator))
    });
    reg_ctx(loader, &state, &mut count, "java/lang/System", "setProperty", "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;", |loader, state, rt, args| {
        if is_null_value(args[0]) {
            return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
        }
        let key = str_arg(rt, args, 0)?;
        if key.is_empty() {
            return Err(loader.implicit_exception("java/lang/IllegalArgumentException", rt));
        }
        if is_null_value(args[1]) {
            return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
        }
        let mut st = lock(state);
        let handle = system_properties(loader, &mut st, rt)?;
        let map = st.maps.get_mut(&handle.0).ok_or_else(|| "missing System properties".to_owned())?;
        Ok(Some(map.insert(string_key(&key), args[1]).unwrap_or(JValue::Null)))
    });
    reg_ctx(loader, &state, &mut count, "java/lang/System", "getProperties", "()Ljava/util/Properties;", |loader, state, rt, _| {
        Ok(Some(JValue::Ref(system_properties(loader, &mut lock(state), rt)?)))
    });
    for descriptor in [
        "(Ljava/lang/String;)Ljava/lang/String;",
        "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
    ] {
        reg_ctx(loader, &state, &mut count, "java/lang/System", "getProperty", descriptor, |loader, state, rt, args| {
            if args.first().copied().is_some_and(is_null_value) {
                return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
            }
            let key = str_arg(rt, args, 0)?;
            if key.is_empty() {
                return Err(loader.implicit_exception("java/lang/IllegalArgumentException", rt));
            }
            let mut st = lock(state);
            let handle = system_properties(loader, &mut st, rt)?;
            let value = st.maps[&handle.0].get(&string_key(&key)).copied();
            Ok(Some(value.or_else(|| args.get(1).copied()).unwrap_or(JValue::Null)))
        });
    }
    reg(loader, &state, &mut count, "java/util/Properties", "getProperty", "(Ljava/lang/String;)Ljava/lang/String;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = heap_string(rt, args.get(1).copied().unwrap_or(JValue::Null)).unwrap_or_default();
        let val = lock(state).maps.get(&handle.0).and_then(|m| m.get(&string_key(&key)).copied());
        Ok(Some(val.unwrap_or(JValue::Null)))
    });
    reg(loader, &state, &mut count, "java/util/Properties", "getProperty", "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let key = heap_string(rt, args.get(1).copied().unwrap_or(JValue::Null)).unwrap_or_default();
        let default = args.get(2).copied().unwrap_or(JValue::Null);
        let val = lock(state).maps.get(&handle.0).and_then(|m| m.get(&string_key(&key)).copied());
        Ok(Some(val.unwrap_or(default)))
    });
    reg(loader, &state, &mut count, "java/lang/Runtime", "availableProcessors", "()I", |_, _, _| {
        let cpus = std::thread::available_parallelism().map(std::num::NonZeroUsize::get).unwrap_or(4);
        Ok(Some(JValue::I32(i32::try_from(cpus).unwrap_or(4))))
    });
    reg(loader, &state, &mut count, "java/lang/Thread", "registerNatives", "()V", |_, _, _| {
        Ok(None)
    });
    stack_walker::register(loader, &state, &mut count);
    thread_groups::register(loader, &state, &mut count);
    voxel_shapes::register(loader, &state, &mut count);
    reg(loader, &state, &mut count, "java/lang/String", "intern", "()Ljava/lang/String;", |_, rt, args| {
        let handle = recv_handle(args)?;
        let Some(text) = heap_string(rt, JValue::Ref(handle)) else {
            return Ok(Some(JValue::Ref(handle)));
        };
        let canonical = rt.heap.intern_string(text, Some(handle));
        Ok(Some(JValue::Ref(canonical)))
    });
    for desc in [
        "(I)Ljava/lang/Class;",
        "(Ljava/lang/String;)Ljava/lang/Class;",
        "(Ljava/lang/Class;)Ljava/lang/Class;",
        "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/Class;",
    ] {
        reg_ctx(loader, &state, &mut count, "org/apache/logging/log4j/util/StackLocatorUtil", "getCallerClass", desc, |loader, _, rt, _| {
            Ok(Some(loader.class_object_for_name("java/lang/Object", rt)))
        });
    }
    for desc in [
        "(Z)Lorg/apache/logging/log4j/spi/LoggerContext;",
        "(Ljava/lang/ClassLoader;Z)Lorg/apache/logging/log4j/spi/LoggerContext;",
        "(Ljava/lang/ClassLoader;ZLjava/net/URI;)Lorg/apache/logging/log4j/spi/LoggerContext;",
    ] {
        reg(loader, &state, &mut count, "org/apache/logging/log4j/LogManager", "getContext", desc, |_, rt, _| {
            Ok(Some(JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0))))
        });
    }
    for desc in [
        "(Ljava/lang/String;Lorg/apache/logging/log4j/Level;)V",
        "(Ljava/util/Map;)V",
        "(Ljava/lang/Class;Lorg/apache/logging/log4j/Level;)V",
    ] {
        reg(loader, &state, &mut count, "org/apache/logging/log4j/core/config/Configurator", "setLevel", desc, |_, _, _| {
            Ok(None)
        });
    }
    service_loader::register(loader, &state, &mut count);
    reg(loader, &state, &mut count, "java/nio/file/Path", "getFileSystem", "()Ljava/nio/file/FileSystem;", |state, rt, _| {
        let mut st = lock(state);
        let handle = *st.default_file_system.get_or_insert_with(|| {
            rt.heap.alloc_instance(crate::classloader::SHIM_CLASS_FILE_SYSTEM, 0)
        });
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, &state, &mut count, "java/nio/file/FileSystems", "getDefault", "()Ljava/nio/file/FileSystem;", |state, rt, _| {
        let mut st = lock(state);
        let handle = *st.default_file_system.get_or_insert_with(|| {
            rt.heap.alloc_instance(crate::classloader::SHIM_CLASS_FILE_SYSTEM, 0)
        });
        Ok(Some(JValue::Ref(handle)))
    });
    directories::register(loader, &state, &mut count);
    path_operations::register(loader, &state, &mut count);
    system_streams::register(loader, &state, &mut count);
    reg(loader, &state, &mut count, "java/util/concurrent/atomic/AtomicLong", "VMSupportsCS8", "()Z", |_, _, _| {
        Ok(Some(JValue::I32(1)))
    });
    for method in ["getIntVolatile", "getIntAcquire", "getInt"] {
        reg(loader, &state, &mut count, "jdk/internal/misc/Unsafe", method, "(Ljava/lang/Object;J)I", |_, rt, args| {
            let Some(obj) = args.get(1).and_then(|v| v.as_ref()) else {
                return Ok(Some(JValue::I32(0)));
            };
            let slot = i64_arg(args, 2)?.max(0) as usize;
            let val = rt.heap.get_field(obj, slot).ok().and_then(|v| v.as_i32()).unwrap_or(0);
            Ok(Some(JValue::I32(val)))
        });
    }
    for method in ["putIntVolatile", "putIntRelease", "putInt"] {
        reg(loader, &state, &mut count, "jdk/internal/misc/Unsafe", method, "(Ljava/lang/Object;JI)V", |_, rt, args| {
            if let Some(obj) = args.get(1).and_then(|v| v.as_ref()) {
                let slot = i64_arg(args, 2)?.max(0) as usize;
                let val = i32_arg(args, 3)?;
                let _ = rt.heap.set_field(obj, slot, JValue::I32(val));
            }
            Ok(None)
        });
    }
    for method in ["getLongVolatile", "getLongAcquire", "getLong"] {
        reg(loader, &state, &mut count, "jdk/internal/misc/Unsafe", method, "(Ljava/lang/Object;J)J", |_, rt, args| {
            let Some(obj) = args.get(1).and_then(|v| v.as_ref()) else {
                return Ok(Some(JValue::I64(0)));
            };
            let slot = i64_arg(args, 2)?.max(0) as usize;
            let val = rt.heap.get_field(obj, slot).ok().and_then(|v| v.as_i64()).unwrap_or(0);
            Ok(Some(JValue::I64(val)))
        });
    }
    for method in ["putLongVolatile", "putLongRelease", "putLong"] {
        reg(loader, &state, &mut count, "jdk/internal/misc/Unsafe", method, "(Ljava/lang/Object;JJ)V", |_, rt, args| {
            if let Some(obj) = args.get(1).and_then(|v| v.as_ref()) {
                let slot = i64_arg(args, 2)?.max(0) as usize;
                let val = i64_arg(args, 3)?;
                let _ = rt.heap.set_field(obj, slot, JValue::I64(val));
            }
            Ok(None)
        });
    }
    for fence in ["fullFence", "loadFence", "storeFence"] {
        reg(loader, &state, &mut count, "jdk/internal/misc/Unsafe", fence, "()V", |_, _, _| {
            Ok(None)
        });
    }
    reg(loader, &state, &mut count, "jdk/internal/misc/Unsafe", "park", "(ZJ)V", |_, _, _| {
        Ok(None)
    });
    reg(loader, &state, &mut count, "jdk/internal/misc/Unsafe", "unpark", "(Ljava/lang/Object;)V", |_, _, _| {
        Ok(None)
    });
    reg_ctx(loader, &state, &mut count, "jdk/internal/misc/PreviewFeatures", "isPreviewEnabled", "()Z", |loader, _, _, _| {
        Ok(Some(JValue::I32(i32::from(loader.preview_enabled()))))
    });
    reg(loader, &state, &mut count, "jdk/internal/misc/Unsafe", "registerNatives", "()V", |_, _, _| {
        Ok(None)
    });
    reg(loader, &state, &mut count, "jdk/internal/misc/CDS", "isDumpingClassList0", "()Z", |_, _, _| {
        Ok(Some(JValue::I32(0)))
    });
    reg(loader, &state, &mut count, "jdk/internal/misc/CDS", "isDumpingArchive0", "()Z", |_, _, _| {
        Ok(Some(JValue::I32(0)))
    });
    reg(loader, &state, &mut count, "jdk/internal/misc/CDS", "isSharingEnabled0", "()Z", |_, _, _| {
        Ok(Some(JValue::I32(0)))
    });
    reg(loader, &state, &mut count, "jdk/internal/misc/CDS", "initializeFromArchive", "(Ljava/lang/Class;)V", |_, _, _| {
        Ok(None)
    });
    reg(loader, &state, &mut count, "jdk/internal/misc/CDS", "getRandomSeedForDumping", "()J", |_, _, _| {
        Ok(Some(JValue::I64(0)))
    });
    // HotSpot initializes Reference at VM startup. For a lazy JDK index,
    // run its original initializer before the first shared-service read.
    // The embedded VM starts after System.initPhase1. Install the JDK's own
    // accessor lazily, preserving an already installed provider.
    reg_ctx(loader, &state, &mut count, "jdk/internal/access/SharedSecrets", "getJavaLangAccess", "()Ljdk/internal/access/JavaLangAccess;", |loader, _, rt, _| {
        let owner = "jdk/internal/access/SharedSecrets";
        loader.ensure_initialized(owner, rt)?;
        if loader.get_static(owner, "javaLangAccess").is_none_or(is_null_value) {
            loader.invoke_static("java/lang/System", "setJavaLangAccess", "()V", &[], rt)?;
        }
        let access = loader.get_static(owner, "javaLangAccess").filter(|v| !is_null_value(*v))
            .ok_or_else(|| "System.setJavaLangAccess did not install a provider".to_owned())?;
        Ok(Some(access))
    });
    reg_ctx(loader, &state, &mut count, "jdk/internal/access/SharedSecrets", "getJavaLangRefAccess", "()Ljdk/internal/access/JavaLangRefAccess;", |loader, _, rt, _| {
        loader.ensure_initialized("jdk/internal/access/SharedSecrets", rt)?;
        loader.ensure_initialized("java/lang/ref/Reference", rt)?;
        let access = loader.get_static("jdk/internal/access/SharedSecrets", "javaLangRefAccess")
            .filter(|v| v.as_ref().is_some())
            .ok_or_else(|| "Reference did not install JavaLangRefAccess".to_owned())?;
        Ok(Some(access))
    });
    reg_ctx(loader, &state, &mut count, "java/lang/ref/Reference", "get0", "()Ljava/lang/Object;", |loader, _, rt, args| {
        let handle = recv_handle(args)?;
        let slot = loader
            .field_slot("java/lang/ref/Reference", "referent", "Ljava/lang/Object;")
            .unwrap_or(0);
        Ok(Some(rt.heap.get_field(handle, slot).unwrap_or(JValue::Null)))
    });
    reg_ctx(loader, &state, &mut count, "java/lang/ref/Reference", "refersTo0", "(Ljava/lang/Object;)Z", |loader, _, rt, args| {
        let handle = recv_handle(args)?;
        let target = args.get(1).copied().unwrap_or(JValue::Null);
        let slot = loader
            .field_slot("java/lang/ref/Reference", "referent", "Ljava/lang/Object;")
            .unwrap_or(0);
        let referent = rt.heap.get_field(handle, slot).unwrap_or(JValue::Null);
        Ok(Some(JValue::I32(i32::from(referent == target))))
    });
    reg_ctx(loader, &state, &mut count, "java/lang/ref/Reference", "clear0", "()V", |loader, _, rt, args| {
        let handle = recv_handle(args)?;
        let slot = loader
            .field_slot("java/lang/ref/Reference", "referent", "Ljava/lang/Object;")
            .unwrap_or(0);
        let _ = rt.heap.set_field(handle, slot, JValue::Null);
        Ok(None)
    });
    reg(loader, &state, &mut count, "java/lang/StringUTF16", "isBigEndian", "()Z", |_, _, _| {
        Ok(Some(JValue::I32(0)))
    });
    reg(loader, &state, &mut count, "java/lang/Throwable", "fillInStackTrace", "(I)Ljava/lang/Throwable;", |_, _, args| {
        Ok(Some(args.first().copied().unwrap_or(JValue::Null)))
    });
    reg(loader, &state, &mut count, "jdk/internal/misc/Unsafe", "getAndAddInt", "(Ljava/lang/Object;JI)I", |_, rt, args| {
        let Some(obj) = args.get(1).and_then(|v| v.as_ref()) else {
            return Ok(Some(JValue::I32(0)));
        };
        let slot = i64_arg(args, 2)?.max(0) as usize;
        let delta = i32_arg(args, 3)?;
        let old = rt.heap.get_field(obj, slot).ok().and_then(|v| v.as_i32()).unwrap_or(0);
        let _ = rt.heap.set_field(obj, slot, JValue::I32(old.wrapping_add(delta)));
        Ok(Some(JValue::I32(old)))
    });
    reg(loader, &state, &mut count, "jdk/internal/misc/Unsafe", "getAndAddLong", "(Ljava/lang/Object;JJ)J", |state, rt, args| {
        let offset = i64_arg(args, 2)?;
        let delta = i64_arg(args, 3)?;
        if matches!(args.get(1), Some(JValue::Null)) {
            return thread_groups::atomic_add(state, offset, delta).map_err(|e|e.to_string());
        }
        let obj = recv_handle(&args[1..])?;
        let slot = usize::try_from(offset).map_err(|_| "invalid atomic field offset".to_owned())?;
        let old = rt.heap.get_field(obj, slot).ok().and_then(|v| v.as_i64()).unwrap_or(0);
        let _ = rt.heap.set_field(obj, slot, JValue::I64(old.wrapping_add(delta)));
        Ok(Some(JValue::I64(old)))
    });
    reg(loader, &state, &mut count, "jdk/internal/misc/Unsafe", "getAndSetInt", "(Ljava/lang/Object;JI)I", |_, rt, args| {
        let Some(obj) = args.get(1).and_then(|v| v.as_ref()) else {
            return Ok(Some(JValue::I32(0)));
        };
        let slot = i64_arg(args, 2)?.max(0) as usize;
        let new_val = i32_arg(args, 3)?;
        let old = rt.heap.get_field(obj, slot).ok().and_then(|v| v.as_i32()).unwrap_or(0);
        let _ = rt.heap.set_field(obj, slot, JValue::I32(new_val));
        Ok(Some(JValue::I32(old)))
    });
    reg(loader, &state, &mut count, "jdk/internal/misc/Unsafe", "getAndSetLong", "(Ljava/lang/Object;JJ)J", |_, rt, args| {
        let Some(obj) = args.get(1).and_then(|v| v.as_ref()) else {
            return Ok(Some(JValue::I64(0)));
        };
        let slot = i64_arg(args, 2)?.max(0) as usize;
        let new_val = i64_arg(args, 3)?;
        let old = rt.heap.get_field(obj, slot).ok().and_then(|v| v.as_i64()).unwrap_or(0);
        let _ = rt.heap.set_field(obj, slot, JValue::I64(new_val));
        Ok(Some(JValue::I64(old)))
    });
    reg(loader, &state, &mut count, "jdk/internal/misc/Unsafe", "getAndSetReference", "(Ljava/lang/Object;JLjava/lang/Object;)Ljava/lang/Object;", |_, rt, args| {
        let Some(obj) = args.get(1).and_then(|v| v.as_ref()) else {
            return Ok(Some(JValue::Null));
        };
        let slot = i64_arg(args, 2)?.max(0) as usize;
        let new_val = args.get(3).copied().unwrap_or(JValue::Null);
        let old = rt.heap.get_field(obj, slot).ok().unwrap_or(JValue::Null);
        let _ = rt.heap.set_field(obj, slot, new_val);
        Ok(Some(old))
    });
    reg(loader, &state, &mut count, "jdk/internal/misc/Unsafe", "arrayBaseOffset0", "(Ljava/lang/Class;)I", |_, _, _| {
        Ok(Some(JValue::I32(0)))
    });
    reg_ctx(loader, &state, &mut count, "jdk/internal/misc/Unsafe", "arrayIndexScale0", "(Ljava/lang/Class;)I", |loader, _, rt, args| {
        // ArraysSupport derives its vector width from long[]. A unit stride
        // for every primitive made the JDK attempt overlapping 8-byte reads.
        // References still use one slot in the interpreter's reference heap.
        let mirror = args.get(1).and_then(|v| v.as_ref())
            .ok_or_else(|| loader.implicit_exception("java/lang/NullPointerException", rt))?;
        let width = match loader.class_name_of_object(mirror) {
            Some("[Z" | "[B") => 1,
            Some("[S" | "[C") => 2,
            Some("[I" | "[F") => 4,
            Some("[J" | "[D") => 8,
            Some(name) if name.starts_with("[L") || name.starts_with("[[") => 1,
            // This HotSpot build attempts to throw java/lang/InvalidClassException
            // for non-arrays. The class does not exist in java.lang.
            _ => return Err(loader.implicit_exception("java/lang/NoClassDefFoundError", rt)),
        };
        Ok(Some(JValue::I32(width)))
    });
    reg_ctx(loader, &state, &mut count, "jdk/internal/misc/Unsafe", "allocateUninitializedArray", "(Ljava/lang/Class;I)Ljava/lang/Object;", |loader, _, rt, args| {
        let cls = args.get(1).and_then(|v| v.as_ref());
        let len = i32_arg(args, 2)?.max(0) as usize;
        let default = match cls.and_then(|h| loader.class_name_of_object(h)) {
            Some("long" | "J") => JValue::I64(0),
            Some("float" | "double" | "F" | "D") => JValue::F64(0.0),
            Some("boolean" | "byte" | "char" | "short" | "int" | "Z" | "B" | "C" | "S" | "I") => JValue::I32(0),
            _ => JValue::I32(0),
        };
        let elems = vec![default; len];
        Ok(Some(alloc_object_array(rt, &elems)))
    });
    reg(loader, &state, &mut count, "net/neoforged/fml/ModList", "get", "()Lnet/neoforged/fml/ModList;", |state, rt, _| {
        let mut st = lock(state);
        if st.mod_list.is_none() {
            let handle = rt.heap.alloc_instance(SHIM_CLASS_MOD_LIST, 0);
            st.mod_list = Some(JValue::Ref(handle));
        }
        Ok(Some(st.mod_list.unwrap_or(JValue::Null)))
    });
    reg(loader, &state, &mut count, "net/neoforged/fml/ModList", "getAllScanData", "()Ljava/util/List;", |state, rt, _| {
        let list = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
        lock(state).lists.insert(list.0, Vec::new());
        Ok(Some(JValue::Ref(list)))
    });
    reg(loader, &state, &mut count, "net/neoforged/fml/ModList", "getModFileById", "(Ljava/lang/String;)Lnet/neoforged/neoforgespi/language/IModFileInfo;", |_, rt, _| {
        Ok(Some(JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0))))
    });
    reg(loader, &state, &mut count, "net/neoforged/neoforgespi/language/IModFileInfo", "getFile", "()Lnet/neoforged/neoforgespi/locating/IModFile;", |_, rt, _| {
        Ok(Some(JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0))))
    });
    reg(loader, &state, &mut count, "net/neoforged/neoforgespi/locating/IModFile", "getScanResult", "()Lnet/neoforged/neoforgespi/language/ModFileScanData;", |_, rt, _| {
        Ok(Some(JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0))))
    });
    reg(loader, &state, &mut count, "net/neoforged/neoforgespi/language/ModFileScanData", "getAnnotations", "()Ljava/util/Set;", |state, rt, _| {
        let set = rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0);
        lock(state).sets.insert(set.0, Vec::new());
        Ok(Some(JValue::Ref(set)))
    });
    logger_identity::register(loader, &state, &mut count);
    logging_markers::register(loader, &state, &mut count);
    netty_maps::register(loader, &state, &mut count);
    for (field, relative) in [
        ("CONFIGDIR", "config"),
        ("DEFAULTCONFIGSDIR", "defaultconfigs"),
        ("FMLCONFIG", "config/fml.toml"),
        ("GAMEDIR", ""),
        ("MODSDIR", "mods"),
    ] {
        let captured = state.clone();
        loader.register_static_field_factory(
            "net/neoforged/fml/loading/FMLPaths", field, "Lnet/neoforged/fml/loading/FMLPaths;",
            Arc::new(move |rt| {
                let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
                set_object_prop(&mut lock(&captured), handle, "relative", JValue::Ref(rt.heap.alloc_string(relative)));
                JValue::Ref(handle)
            }),
        );
    }
    reg_ctx(loader, &state, &mut count, "net/neoforged/fml/loading/FMLPaths", "get", "()Ljava/nio/file/Path;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        let cached = object_prop_get(&st, handle, "absolutePath");
        if !is_null_value(cached) { return Ok(Some(cached)); }
        let relative = heap_string(rt, object_prop_get(&st, handle, "relative")).ok_or_else(|| "unknown FML path".to_owned())?;
        let mut path = match &loader.isolated_root {
            Some(root) => root.clone(),
            None => std::env::current_dir().map_err(|err| err.to_string())?,
        };
        for component in relative.split('/').filter(|s| !s.is_empty()) { path.push(component); }
        let text = path.into_os_string().into_string().map_err(|_| "non-Unicode FML path".to_owned())?;
        let value = path_operations::alloc_path(&mut st, rt, text);
        set_object_prop(&mut st, handle, "absolutePath", value);
        Ok(Some(value))
    });
    loader.register_static_field(
        "net/neoforged/fml/loading/FMLEnvironment",
        "production",
        "Z",
        JValue::I32(1),
    );
    for owner in ["org/apache/logging/log4j/Logger", "org/slf4j/Logger"] {
        for method in ["info", "warn", "error", "debug", "trace", "fatal"] {
            for desc in [
                "(Ljava/lang/String;)V",
                "(Ljava/lang/Object;)V",
                "(Ljava/lang/String;Ljava/lang/Object;)V",
                "(Ljava/lang/String;Ljava/lang/Object;Ljava/lang/Object;)V",
                "(Ljava/lang/String;[Ljava/lang/Object;)V",
                "(Ljava/lang/String;Ljava/lang/Throwable;)V",
                "(Lorg/apache/logging/log4j/Marker;Ljava/lang/String;)V",
                "(Lorg/apache/logging/log4j/Marker;Ljava/lang/String;Ljava/lang/Object;)V",
                "(Lorg/apache/logging/log4j/Marker;Ljava/lang/String;Ljava/lang/Object;Ljava/lang/Object;)V",
                "(Lorg/apache/logging/log4j/Marker;Ljava/lang/String;[Ljava/lang/Object;)V",
                "(Lorg/slf4j/Marker;Ljava/lang/String;)V",
                "(Lorg/slf4j/Marker;Ljava/lang/String;Ljava/lang/Object;)V",
            ] {
                reg(loader, &state, &mut count, owner, method, desc, |_, _, _| Ok(None));
            }
        }
        for method in ["isDebugEnabled", "isTraceEnabled", "isInfoEnabled", "isWarnEnabled", "isErrorEnabled"] {
            reg(loader, &state, &mut count, owner, method, "()Z", |_, _, _| Ok(Some(JValue::I32(0))));
        }
    }
    reg(loader, &state, &mut count, "net/neoforged/bus/api/IEventBus", "addListener", "(Ljava/util/function/Consumer;)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let listener = args.get(1).copied().unwrap_or(JValue::Null);
        lock(state).event_bus_listeners.entry(handle.0).or_default().push(listener);
        Ok(None)
    });
    for (desc, idx) in [
        ("(Lnet/neoforged/bus/api/EventPriority;Ljava/util/function/Consumer;)V", 2_usize),
        ("(ZLjava/util/function/Consumer;)V", 2),
        ("(Ljava/lang/Class;Ljava/util/function/Consumer;)V", 2),
        ("(Lnet/neoforged/bus/api/EventPriority;ZLjava/util/function/Consumer;)V", 3),
        ("(Lnet/neoforged/bus/api/EventPriority;Ljava/lang/Class;Ljava/util/function/Consumer;)V", 3),
        ("(ZLjava/lang/Class;Ljava/util/function/Consumer;)V", 3),
        ("(Lnet/neoforged/bus/api/EventPriority;ZLjava/lang/Class;Ljava/util/function/Consumer;)V", 4),
    ] {
        reg(loader, &state, &mut count, "net/neoforged/bus/api/IEventBus", "addListener", desc, move |state, _, args| {
            let handle = recv_handle(args)?;
            let listener = args.get(idx).copied().unwrap_or(JValue::Null);
            lock(state).event_bus_listeners.entry(handle.0).or_default().push(listener);
            Ok(None)
        });
    }
    reg(loader, &state, &mut count, "net/neoforged/bus/api/IEventBus", "register", "(Ljava/lang/Object;)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let listener = args.get(1).copied().unwrap_or(JValue::Null);
        lock(state).event_bus_listeners.entry(handle.0).or_default().push(listener);
        Ok(None)
    });
    reg(loader, &state, &mut count, "net/neoforged/bus/api/IEventBus", "post", "(Lnet/neoforged/bus/api/Event;)Lnet/neoforged/bus/api/Event;", |_, _, args| {
        Ok(Some(args.get(1).copied().unwrap_or(JValue::Null)))
    });
    reg(loader, &state, &mut count, "net/minecraft/client/Minecraft", "getInstance", "()Lnet/minecraft/client/Minecraft;", |state, rt, _| {
        let mut st = lock(state);
        if st.minecraft_singleton.is_none() {
            st.minecraft_singleton = Some(JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0)));
        }
        Ok(Some(st.minecraft_singleton.unwrap_or(JValue::Null)))
    });
    for (method, desc) in [
        ("font", "()Lnet/minecraft/client/gui/Font;"),
        ("getModelManager", "()Lnet/minecraft/client/resources/model/ModelManager;"),
        ("getBlockEntityRenderDispatcher", "()Lnet/minecraft/client/renderer/blockentity/BlockEntityRenderDispatcher;"),
        ("getEntityRenderDispatcher", "()Lnet/minecraft/client/renderer/entity/EntityRenderDispatcher;"),
        ("getTextureManager", "()Lnet/minecraft/client/renderer/texture/TextureManager;"),
        ("getWindow", "()Lcom/mojang/blaze3d/platform/Window;"),
    ] {
        reg(loader, &state, &mut count, "net/minecraft/client/Minecraft", method, desc, move |state, rt, _| {
            let mut st = lock(state);
            if let Some(value) = st.minecraft_objects.get(method) {
                return Ok(Some(*value));
            }
            let value = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
            st.minecraft_objects.insert(method.to_owned(), value);
            Ok(Some(value))
        });
    }
    for owner in [
        "net/minecraft/world/entity/Entity",
        "net/minecraft/world/entity/player/Player",
        "net/minecraft/world/entity/LivingEntity",
        "net/minecraft/server/level/ServerPlayer",
        "net/minecraft/world/entity/item/ItemEntity",
    ] {
        reg(loader, &state, &mut count, owner, "level", "()Lnet/minecraft/world/level/Level;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            Ok(Some(entity_level_value(rt, &mut st, handle)))
        });
    }
    reg(loader, &state, &mut count, "net/minecraft/world/entity/player/Player", "getItemInHand", "(Lnet/minecraft/world/InteractionHand;)Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
        let _ = recv_handle(args)?;
        let mut st = lock(state);
        Ok(Some(empty_item_stack(rt, &mut st)))
    });

    // ---- Shim Pack #2: external static fields ----
    {
        let dir_desc = "Lnet/minecraft/core/Direction;";
        for (upper, lower) in [("DOWN", "down"), ("UP", "up"), ("NORTH", "north"), ("SOUTH", "south"), ("WEST", "west"), ("EAST", "east")] {
            let captured = state.clone();
            let lower_owned = lower.to_owned();
            loader.register_static_field_factory(
                "net/minecraft/core/Direction",
                upper,
                dir_desc,
                Arc::new(move |rt| {
                    let mut st = lock(&captured);
                    alloc_direction(rt, &mut st, &lower_owned)
                }),
            );
        }
        let captured = state.clone();
        loader.register_static_field_factory(
            "net/minecraft/core/BlockPos",
            "ZERO",
            "Lnet/minecraft/core/BlockPos;",
            Arc::new(move |rt| {
                let mut st = lock(&captured);
                JValue::Ref(alloc_block_pos(rt, &mut st, (0, 0, 0)))
            }),
        );
        let captured = state.clone();
        loader.register_static_field_factory(
            "net/minecraft/world/item/ItemStack",
            "EMPTY",
            "Lnet/minecraft/world/item/ItemStack;",
            Arc::new(move |rt| {
                let mut st = lock(&captured);
                empty_item_stack(rt, &mut st)
            }),
        );
        for (name, truth) in [("TRUE", 1), ("FALSE", 0)] {
            let captured = state.clone();
            loader.register_static_field_factory(
                "java/lang/Boolean",
                name,
                "Ljava/lang/Boolean;",
                Arc::new(move |rt| {
                    let mut st = lock(&captured);
                    boolean_constant(rt, &mut st, truth != 0)
                }),
            );
        }
        let captured = state.clone();
        loader.register_static_field_factory(
            "java/util/Collections",
            "EMPTY_LIST",
            "Ljava/util/List;",
            Arc::new(move |rt| {
                let mut st = lock(&captured);
                let handle = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
                st.lists.insert(handle.0, Vec::new());
                JValue::Ref(handle)
            }),
        );
        loader.register_static_field("java/lang/Integer", "MAX_VALUE", "I", JValue::I32(i32::MAX));
        loader.register_static_field("java/lang/Integer", "MIN_VALUE", "I", JValue::I32(i32::MIN));
        loader.register_static_field("java/lang/Long", "MAX_VALUE", "J", JValue::I64(i64::MAX));
        loader.register_static_field("java/lang/Long", "MIN_VALUE", "J", JValue::I64(i64::MIN));
        for row in include_str!("builtin_registries_1_21_1.tsv").lines() {
            let (field, rest) = row.split_once('\t').expect("registry field");
            let (descriptor, id) = rest.split_once('\t').expect("registry type");
            let captured = state.clone();
            loader.register_static_field_factory(
                "net/minecraft/core/registries/BuiltInRegistries", field, descriptor,
                Arc::new(move |rt| builtin_registry(rt, &mut lock(&captured), id)),
            );
        }
        for row in include_str!("creative_tabs_1_21_1.tsv").lines() {
            let (field, rest) = row.split_once('\t').expect("tab field");
            let (descriptor, id) = rest.split_once('\t').expect("tab type");
            let (ns, path) = id.split_once(':').expect("tab location");
            let captured = state.clone();
            loader.register_static_field_factory(
                "net/minecraft/world/item/CreativeModeTabs", field, descriptor,
                Arc::new(move |rt| alloc_resource_key(rt, &mut lock(&captured),
                    "minecraft:creative_mode_tab".to_owned(), ns.to_owned(), path.to_owned())),
            );
        }
        // Field names do not determine paths (e.g. BIOME is worldgen/biome).
        // Verify the complete table against bootstrapped stock Java in StackFixture.
        for row in include_str!("registry_keys_1_21_1.tsv").lines() {
            let (field_name, rest) = row.split_once('\t').expect("registry field");
            let (registry, id) = rest.split_once('\t').expect("registry id");
            let (namespace, path) = id.split_once(':').expect("namespaced key");
            let captured = state.clone();
            loader.register_static_field_factory(
                "net/minecraft/core/registries/Registries",
                field_name,
                "Lnet/minecraft/resources/ResourceKey;",
                Arc::new(move |rt| {
                    let mut st = lock(&captured);
                    alloc_resource_key(
                        rt,
                        &mut st,
                        registry.to_owned(),
                        namespace.to_owned(),
                        path.to_owned(),
                    )
                }),
            );
        }
        let captured = state.clone();
        loader.register_static_field_factory(
            "net/minecraft/world/level/Level",
            "OVERWORLD",
            "Lnet/minecraft/resources/ResourceKey;",
            Arc::new(move |rt| {
                let mut st = lock(&captured);
                alloc_resource_key(
                    rt,
                    &mut st,
                    "minecraft:dimension".to_owned(),
                    "minecraft".to_owned(),
                    "overworld".to_owned(),
                )
            }),
        );
        for name in [
            "BLACK",
            "DARK_BLUE",
            "DARK_GREEN",
            "DARK_AQUA",
            "DARK_RED",
            "DARK_PURPLE",
            "GOLD",
            "GRAY",
            "DARK_GRAY",
            "BLUE",
            "GREEN",
            "AQUA",
            "RED",
            "LIGHT_PURPLE",
            "YELLOW",
            "WHITE",
            "RESET",
        ] {
            let captured = state.clone();
            loader.register_static_field_factory(
                "net/minecraft/ChatFormatting",
                name,
                "Lnet/minecraft/ChatFormatting;",
                Arc::new(move |rt| {
                    let mut st = lock(&captured);
                    alloc_chat_formatting(rt, &mut st, name)
                }),
            );
        }
        const COMPONENTS:&str = "net/minecraft/core/component/DataComponents";
        loader.require_exact_fields(COMPONENTS);
        for row in include_str!("component_fields_1_21_1.tsv").lines() {
            let (field, rest) = row.split_once('\t').expect("component field");
            let (descriptor,id) = rest.split_once('\t').expect("component registry key");
            let captured = state.clone();
            loader.register_static_field_factory(COMPONENTS, field, descriptor, Arc::new(move |rt| {
                alloc_data_component(rt, &mut lock(&captured), id)
            }));
        }
        // MMT observes the canonical registry and location after stock bootstrap.
        for row in include_str!("tag_fields_1_21_1.tsv").lines() {
            let (owner, rest) = row.split_once('\t').expect("tag owner");
            let (field, rest) = rest.split_once('\t').expect("tag field");
            let (registry, id) = rest.split_once('\t').expect("tag registry");
            loader.require_exact_fields(owner);
            let captured = state.clone();
            loader.register_static_field_factory(owner, field, "Lnet/minecraft/tags/TagKey;", Arc::new(move |rt| {
                let mut st = lock(&captured);
                let registry = tag_registry(rt, &mut st, registry);
                let (ns, path) = parse_location(id);
                let location = alloc_location(rt, &mut st, ns, path).as_ref().unwrap();
                tag_key(rt, &mut st, registry, location).expect("stock tag identity")
            }));
        }
        // Loader-owned tags use their original initializer and game providers.
        // The field and both registry lookup directions share one per-heap identity.
        loader.require_exact_fields("net/minecraft/world/level/block/Blocks");
        for (name, descriptor, id, _) in stock_blocks() {
            let captured = state.clone();
            loader.register_static_field_factory(
                "net/minecraft/world/level/block/Blocks", name, descriptor,
                Arc::new(move |rt| {
                    let mut st = lock(&captured);
                    let registry = builtin_registry(rt, &mut st, "minecraft:block").as_ref().unwrap();
                    st.registries[&registry.0].entries[id]
                }),
            );
        }
        let captured = state.clone();
        loader.register_static_field_factory(
            "net/minecraft/core/registries/Registries", "ROOT_REGISTRY_NAME",
            "Lnet/minecraft/resources/ResourceLocation;",
            Arc::new(move |rt| alloc_location(rt, &mut lock(&captured), "minecraft".into(), "root".into())),
        );
        // Stock public static final Item identities, checked by StackFixture.
        // The table only supplies identity. Item-specific behavior is separate.
        for name in include_str!("item_fields_1_21_1.txt").lines() {
            let captured = state.clone();
            loader.register_static_field_factory(
                "net/minecraft/world/item/Items",
                name,
                "Lnet/minecraft/world/item/Item;",
                Arc::new(move |rt| {
                    if name == "AIR" {
                        return air_item(rt, &mut lock(&captured));
                    }
                    let handle = rt.heap.alloc_instance(crate::classloader::SHIM_CLASS_ITEM, 0);
                    lock(&captured).data_components.insert(handle.0, format!("item:{name}"));
                    JValue::Ref(handle)
                }),
            );
        }
        let captured = state.clone();
        loader.register_static_field_factory(
            "net/neoforged/neoforge/common/NeoForge",
            "EVENT_BUS",
            "Lnet/neoforged/bus/api/IEventBus;",
            Arc::new(move |rt| {
                let handle = rt.heap.alloc_instance(SHIM_CLASS_EVENT_BUS, 0);
                lock(&captured).event_bus_listeners.entry(handle.0).or_default();
                JValue::Ref(handle)
            }),
        );
        let captured = state.clone();
        loader.register_static_field_factory(
            "java/util/stream/Collector$Characteristics",
            "IDENTITY_FINISH",
            "Ljava/util/stream/Collector$Characteristics;",
            Arc::new(move |rt| {
                let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
                lock(&captured).enums.insert(handle.0, ("IDENTITY_FINISH".to_owned(), 0));
                JValue::Ref(handle)
            }),
        );
    }

    register_pack4_shims(loader, &state, &mut count);
    register_wave2_shims(loader, &state, &mut count);
    mod_metadata::register(loader, &state, &mut count);

    (count, state)
}

/// Wave #2: thin host-boundary bridges and core JDK intrinsics from the
/// Pareto gap census. Every bridge reads or mutates real host state and
/// exposes deterministic observable output.
fn register_wave2_shims(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    // ---- Thin native host-boundary bridges ----
    reg_ctx(
        loader,
        state,
        count,
        "net/neoforged/neoforge/network/handling/IPayloadContext",
        "enqueueWork",
        "(Ljava/lang/Runnable;)Ljava/util/concurrent/CompletableFuture;",
        |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let runnable = args.get(1).copied().unwrap_or(JValue::Null);
            if !is_null_value(runnable) {
                match invoke_object_method(loader, rt, runnable, "run", "()V", &[]) {
                    Ok(_) => {}
                    Err(err) => {
                        if runnable
                            .as_ref()
                            .is_some_and(|handle| loader.lambda_of(handle).is_some())
                        {
                            return Err(err);
                        }
                        loader
                            .invoke_static("java/lang/Runnable", "run", "()V", &[runnable], rt)
                            .map_err(|err| err.to_string())?;
                    }
                }
            }
            let mut st = lock(state);
            let work_items = object_prop_int(&st, handle, "work_items", 0) + 1;
            st.object_props
                .entry(handle.0)
                .or_default()
                .insert("work_items".to_owned(), JValue::I32(work_items));
            let future = alloc_completed_future(rt, &mut st, JValue::Null);
            Ok(Some(future))
        },
    );

    for owner in [
        "net/minecraft/world/entity/Entity",
        "net/minecraft/world/entity/player/Player",
        "net/minecraft/world/entity/LivingEntity",
        "net/minecraft/server/level/ServerPlayer",
        "net/minecraft/world/entity/item/ItemEntity",
    ] {
        reg(
            loader,
            state,
            count,
            owner,
            "getType",
            "()Lnet/minecraft/world/entity/EntityType;",
            |state, rt, args| {
                let handle = recv_handle(args)?;
                let existing = {
                    let st = lock(state);
                    let direct = object_prop_get(&st, handle, "entityType");
                    if !is_null_value(direct) {
                        direct
                    } else {
                        object_prop_get(&st, handle, "entity_type")
                    }
                };
                if !is_null_value(existing) {
                    let mut st = lock(state);
                    set_object_prop(&mut st, handle, "entityType", existing);
                    mirror_field(rt, handle, 0, existing);
                    return Ok(Some(existing));
                }
                let entity_type = rt.heap.alloc_instance(ClassId::OBJECT, 0);
                let value = JValue::Ref(entity_type);
                let marker = JValue::Ref(rt.heap.alloc_string("EntityType".to_owned()));
                let mut st = lock(state);
                st.object_props
                    .entry(entity_type.0)
                    .or_default()
                    .insert("kind".to_owned(), marker);
                set_object_prop(&mut st, handle, "entityType", value);
                set_object_prop(&mut st, handle, "entity_type", value);
                mirror_field(rt, handle, 0, value);
                Ok(Some(value))
            },
        );
    }

    reg(
        loader,
        state,
        count,
        "net/minecraft/network/codec/StreamCodec",
        "apply",
        "(Lnet/minecraft/network/codec/StreamCodec$CodecOperation;)Lnet/minecraft/network/codec/StreamCodec;",
        |state, rt, args| {
            let receiver = recv_handle(args)?;
            let operation = args.get(1).copied().unwrap_or(JValue::Null);
            let mut st = lock(state);
            let mut op_kind: Option<String> = None;
            let mut op_factory: Option<JValue> = None;
            let mut op_max: Option<i32> = None;
            if let Some(op_handle) = operation.as_ref()
                && let Some(props) = st.object_props.get(&op_handle.0)
            {
                if let Some(kind_value) = props.get("codec_operation").copied() {
                    op_kind = heap_string(rt, kind_value);
                }
                op_factory = props
                    .get("factory")
                    .copied()
                    .filter(|value| !is_null_value(*value));
                op_max = props.get("max").and_then(|value| value.as_i32());
            }
            let data = match op_kind.as_deref() {
                Some("list") | Some("collection") => StreamCodecData::Collection {
                    inner: receiver.0,
                    factory: op_factory,
                },
                _ => StreamCodecData::Applied {
                    inner: receiver.0,
                    _operation: operation,
                },
            };
            let derived = alloc_stream_codec(rt, &mut st, data);
            if let Some(handle) = derived.as_ref() {
                let props = st.object_props.entry(handle.0).or_default();
                props.insert("base_codec".to_owned(), JValue::Ref(receiver));
                props.insert("derived_from".to_owned(), JValue::Ref(receiver));
                props.insert("operation".to_owned(), operation);
                if let Some(max) = op_max {
                    props.insert("max".to_owned(), JValue::I32(max));
                }
                if let Some(factory) = op_factory {
                    props.insert("factory".to_owned(), factory);
                }
            }
            Ok(Some(derived))
        },
    );

    reg_ctx(
        loader,
        state,
        count,
        "java/lang/Class",
        "isInstance",
        "(Ljava/lang/Object;)Z",
        |loader, state, rt, args| {
            let class_handle = recv_handle(args)?;
            let target = loader.class_name_of_object(class_handle)
                .ok_or_else(|| "Class.isInstance requires a class mirror".to_owned())?.to_owned();
            let value = args.get(1).copied().unwrap_or(JValue::Null);
            if is_null_value(value) {
                return Ok(Some(JValue::I32(0)));
            }
            let JValue::Ref(object_handle) = value else {
                return Ok(Some(JValue::I32(0)));
            };
            let st = lock(state);
            let actual = resolve_object_class_name(loader, rt, &st, object_handle);
            let matched = class_name_is_assignable(loader, &actual, &target);
            Ok(Some(JValue::I32(i32::from(matched))))
        },
    );
    reg(
        loader,
        state,
        count,
        "java/lang/Class",
        "desiredAssertionStatus",
        "()Z",
        |_, _, _| Ok(Some(JValue::I32(0))),
    );

    reg_ctx(
        loader,
        state,
        count,
        "net/minecraft/commands/CommandSourceStack",
        "sendSuccess",
        "(Ljava/util/function/Supplier;Z)V",
        |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let supplier = args.get(1).copied().unwrap_or(JValue::Null);
            let broadcast = bool_arg(args, 2);
            let message = if is_null_value(supplier) {
                JValue::Null
            } else {
                let supplier_handle = supplier.as_ref();
                match invoke_supplier(loader, rt, supplier) {
                    Ok(value) => value,
                    Err(err) => {
                        if supplier_handle.is_some_and(|handle| loader.lambda_of(handle).is_some()) {
                            return Err(err);
                        }
                        let st = lock(state);
                        let mut message = JValue::Null;
                        if let Some(handle) = supplier_handle {
                            let value = object_prop_get(&st, handle, "value");
                            let message_prop = object_prop_get(&st, handle, "message");
                            if !is_null_value(value) {
                                message = value;
                            } else if !is_null_value(message_prop) {
                                message = message_prop;
                            } else {
                                message = supplier;
                            }
                        }
                        message
                    }
                }
            };
            let mut st = lock(state);
            let props = st.object_props.entry(handle.0).or_default();
            props.insert("feedback".to_owned(), message);
            props.insert("last_feedback".to_owned(), message);
            props.insert("last_success".to_owned(), message);
            props.insert("last_broadcast".to_owned(), JValue::I32(i32::from(broadcast)));
            props.insert("has_feedback".to_owned(), JValue::I32(1));
            let success_count = props
                .get("success_count")
                .and_then(|value| value.as_i32())
                .unwrap_or(0)
                + 1;
            props.insert("success_count".to_owned(), JValue::I32(success_count));
            let feedback_count = props
                .get("feedback_count")
                .and_then(|value| value.as_i32())
                .unwrap_or(0)
                + 1;
            props.insert("feedback_count".to_owned(), JValue::I32(feedback_count));
            Ok(None)
        },
    );
    reg(
        loader,
        state,
        count,
        "net/minecraft/commands/CommandSourceStack",
        "sendFailure",
        "(Lnet/minecraft/network/chat/Component;)V",
        |state, _, args| {
            let handle = recv_handle(args)?;
            let message = args.get(1).copied().unwrap_or(JValue::Null);
            let mut st = lock(state);
            let props = st.object_props.entry(handle.0).or_default();
            props.insert("feedback".to_owned(), message);
            props.insert("last_feedback".to_owned(), message);
            props.insert("last_failure".to_owned(), message);
            props.insert("has_feedback".to_owned(), JValue::I32(1));
            let failure_count = props
                .get("failure_count")
                .and_then(|value| value.as_i32())
                .unwrap_or(0)
                + 1;
            props.insert("failure_count".to_owned(), JValue::I32(failure_count));
            let feedback_count = props
                .get("feedback_count")
                .and_then(|value| value.as_i32())
                .unwrap_or(0)
                + 1;
            props.insert("feedback_count".to_owned(), JValue::I32(feedback_count));
            Ok(None)
        },
    );

    reg(
        loader,
        state,
        count,
        "net/neoforged/neoforge/event/RegisterCommandsEvent",
        "getDispatcher",
        "()Lcom/mojang/brigadier/CommandDispatcher;",
        |state, rt, args| {
            let event = recv_handle(args)?;
            let existing = object_prop_get(&lock(state), event, "dispatcher");
            if !is_null_value(existing) {
                return Ok(Some(existing));
            }
            let dispatcher = rt.heap.alloc_instance(ClassId::OBJECT, 0);
            let commands = rt
                .heap
                .alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
            let mut st = lock(state);
            st.lists.entry(commands.0).or_default();
            let props = st.object_props.entry(dispatcher.0).or_default();
            props.insert("event".to_owned(), JValue::Ref(event));
            props.insert("commands".to_owned(), JValue::Ref(commands));
            props.insert("registered_commands".to_owned(), JValue::Ref(commands));
            props.insert("command_names".to_owned(), JValue::Ref(commands));
            props.insert("registered_command_names".to_owned(), JValue::Ref(commands));
            props.insert("command_count".to_owned(), JValue::I32(0));
            set_object_prop(&mut st, event, "dispatcher", JValue::Ref(dispatcher));
            Ok(Some(JValue::Ref(dispatcher)))
        },
    );
    reg(
        loader,
        state,
        count,
        "com/mojang/brigadier/CommandDispatcher",
        "register",
        "(Lcom/mojang/brigadier/builder/LiteralArgumentBuilder;)Lcom/mojang/brigadier/tree/LiteralCommandNode;",
        |state, rt, args| {
            let dispatcher = recv_handle(args)?;
            let builder = args
                .get(1)
                .and_then(|value| value.as_ref())
                .ok_or_else(|| "CommandDispatcher.register builder missing".to_owned())?;
            let builder_props = {
                let st = lock(state);
                let literal = {
                    let direct = object_prop_get(&st, builder, "literal");
                    if !is_null_value(direct) {
                        direct
                    } else {
                        object_prop_get(&st, builder, "name")
                    }
                };
                let mut props = st.object_props.get(&builder.0).cloned().unwrap_or_default();
                props.insert("literal".to_owned(), literal);
                props
            };
            let literal = builder_props
                .get("literal")
                .copied()
                .unwrap_or(JValue::Null);
            let _name_text = heap_string(rt, literal).unwrap_or_default();
            let existing_list = {
                let st = lock(state);
                object_prop_get(&st, dispatcher, "commands").as_ref()
            };
            let list_handle = match existing_list {
                Some(handle) => handle,
                None => rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0),
            };
            let node = rt.heap.alloc_instance(ClassId::OBJECT, 0);
            let mut st = lock(state);
            let list = st.lists.entry(list_handle.0).or_default();
            list.push(literal);
            let command_count = list.len() as i32;
            let dispatcher_props = st.object_props.entry(dispatcher.0).or_default();
            for key in [
                "commands",
                "registered_commands",
                "command_names",
                "registered_command_names",
            ] {
                dispatcher_props.insert(key.to_owned(), JValue::Ref(list_handle));
            }
            dispatcher_props.insert("command_count".to_owned(), JValue::I32(command_count));
            dispatcher_props.insert("last_command".to_owned(), literal);
            dispatcher_props.insert("last_node".to_owned(), JValue::Ref(node));
            let node_props = st.object_props.entry(node.0).or_default();
            node_props.insert("literal".to_owned(), literal);
            node_props.insert("name".to_owned(), literal);
            node_props.insert("dispatcher".to_owned(), JValue::Ref(dispatcher));
            for key in ["command", "requirement", "children"] {
                if let Some(value) = builder_props.get(key).copied() {
                    node_props.insert(key.to_owned(), value);
                }
            }
            Ok(Some(JValue::Ref(node)))
        },
    );
    for owner in [
        "com/mojang/brigadier/tree/LiteralCommandNode",
        "com/mojang/brigadier/tree/CommandNode",
    ] {
        for (method, desc, key) in [
            ("getName", "()Ljava/lang/String;", "name"),
            ("getLiteral", "()Ljava/lang/String;", "literal"),
            ("getCommand", "()Lcom/mojang/brigadier/Command;", "command"),
            ("getRequirement", "()Ljava/util/function/Predicate;", "requirement"),
            ("getDispatcher", "()Lcom/mojang/brigadier/CommandDispatcher;", "dispatcher"),
        ] {
            reg(
                loader,
                state,
                count,
                owner,
                method,
                desc,
                move |state, _, args| {
                    let handle = recv_handle(args)?;
                    let st = lock(state);
                    let value = object_prop_get(&st, handle, key);
                    if key == "name" && is_null_value(value) {
                        Ok(Some(object_prop_get(&st, handle, "literal")))
                    } else {
                        Ok(Some(value))
                    }
                },
            );
        }
    }

    // ---- Core JDK intrinsics ----
    for owner in [
        "java/util/ArrayList",
        "java/util/concurrent/ConcurrentLinkedQueue",
    ] {
        reg_ctx(
            loader,
            state,
            count,
            owner,
            "<init>",
            "(Ljava/util/Collection;)V",
            |loader, state, rt, args| {
                let handle = recv_handle(args)?;
                let source = args.get(1).copied().unwrap_or(JValue::Null);
                let items = extract_collection_items(loader, state, rt, source);
                lock(state).lists.insert(handle.0, items);
                Ok(None)
            },
        );
    }

    reg(
        loader,
        state,
        count,
        "java/lang/String",
        "format",
        "(Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/String;",
        |state, rt, args| {
            let format = str_arg(rt, args, 0)?;
            let values = args
                .get(1)
                .and_then(|value| value.as_ref())
                .map(|handle| array_values(rt, handle))
                .unwrap_or_default();
            let st = lock(state);
            let text = java_string_format(rt, &st, &format, &values)?;
            drop(st);
            Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
        },
    );
    reg(
        loader,
        state,
        count,
        "java/lang/String",
        "format",
        "(Ljava/util/Locale;Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/String;",
        |state, rt, args| {
            let format = str_arg(rt, args, 1)?;
            let values = args
                .get(2)
                .and_then(|value| value.as_ref())
                .map(|handle| array_values(rt, handle))
                .unwrap_or_default();
            let st = lock(state);
            let text = java_string_format(rt, &st, &format, &values)?;
            drop(st);
            Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
        },
    );

    reg(
        loader,
        state,
        count,
        "java/lang/MatchException",
        "<init>",
        "(Ljava/lang/String;Ljava/lang/Throwable;)V",
        |state, rt, args| {
            let handle = recv_handle(args)?;
            let message = exception_message_arg(rt, args, 1);
            let cause = args.get(2).copied().unwrap_or(JValue::Null);
            let msg_handle = rt.heap.alloc_string(message.clone());
            let mut st = lock(state);
            st.exceptions
                .insert(handle.0, ("java/lang/MatchException".to_owned(), message));
            if !is_null_value(cause) {
                st.object_props
                    .entry(handle.0)
                    .or_default()
                    .insert("cause".to_owned(), cause);
            }
            mirror_field(rt, handle, 0, JValue::Ref(msg_handle));
            Ok(None)
        },
    );
    reg(
        loader,
        state,
        count,
        "java/lang/AssertionError",
        "<init>",
        "()V",
        |state, rt, args| {
            let handle = recv_handle(args)?;
            let msg_handle = rt.heap.alloc_string(String::new());
            let mut st = lock(state);
            st.exceptions
                .insert(handle.0, ("java/lang/AssertionError".to_owned(), String::new()));
            mirror_field(rt, handle, 0, JValue::Ref(msg_handle));
            Ok(None)
        },
    );
    reg(
        loader,
        state,
        count,
        "java/lang/AssertionError",
        "<init>",
        "(Ljava/lang/Object;)V",
        |state, rt, args| {
            let handle = recv_handle(args)?;
            let detail = args.get(1).copied().unwrap_or(JValue::Null);
            let (message, cause) = {
                let st = lock(state);
                let is_exception = detail
                    .as_ref()
                    .is_some_and(|handle| st.exceptions.contains_key(&handle.0));
                let message = if is_exception {
                    exception_display(rt, &st, detail)
                } else {
                    stringify(rt, &st, detail)
                };
                (message, if is_exception { Some(detail) } else { None })
            };
            let msg_handle = rt.heap.alloc_string(message.clone());
            let mut st = lock(state);
            st.exceptions
                .insert(handle.0, ("java/lang/AssertionError".to_owned(), message));
            if let Some(cause) = cause {
                st.object_props
                    .entry(handle.0)
                    .or_default()
                    .insert("cause".to_owned(), cause);
            }
            mirror_field(rt, handle, 0, JValue::Ref(msg_handle));
            Ok(None)
        },
    );
    reg(
        loader,
        state,
        count,
        "java/lang/RuntimeException",
        "<init>",
        "(Ljava/lang/Throwable;)V",
        |state, rt, args| {
            let handle = recv_handle(args)?;
            let cause = args.get(1).copied().unwrap_or(JValue::Null);
            let message = {
                let st = lock(state);
                if is_null_value(cause) {
                    String::new()
                } else {
                    exception_display(rt, &st, cause)
                }
            };
            let msg_handle = rt.heap.alloc_string(message.clone());
            let mut st = lock(state);
            st.exceptions
                .insert(handle.0, ("java/lang/RuntimeException".to_owned(), message));
            if !is_null_value(cause) {
                st.object_props
                    .entry(handle.0)
                    .or_default()
                    .insert("cause".to_owned(), cause);
            }
            mirror_field(rt, handle, 0, JValue::Ref(msg_handle));
            Ok(None)
        },
    );
    for owner in ["java/lang/Throwable", "java/lang/Exception", "java/lang/RuntimeException", "java/lang/IllegalArgumentException", "java/lang/IllegalStateException"] {
        reg(loader, state, count, owner, "<init>", "(Ljava/lang/String;Ljava/lang/Throwable;)V", move |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            st.exceptions.insert(handle.0, (owner.to_owned(), exception_message_arg(rt, args, 1)));
            set_object_prop(&mut st, handle, "detailMessage", args[1]);
            set_object_prop(&mut st, handle, "cause", args[2]);
            Ok(None)
        });
    }
    let init_error = "java/lang/ExceptionInInitializerError";
    reg(loader, state, count, init_error, "<init>", "(Ljava/lang/Throwable;)V", |state, _, args| {
        set_object_prop(&mut lock(state), recv_handle(args)?, "cause", args[1]);
        Ok(None)
    });
    reg(loader, state, count, init_error, "getException", "()Ljava/lang/Throwable;", |state, _, args| {
        Ok(Some(object_prop_get(&lock(state), recv_handle(args)?, "cause")))
    });
    for owner in [
        init_error,
        "java/lang/Throwable",
        "java/lang/Exception",
        "java/lang/RuntimeException",
        "java/lang/IllegalArgumentException",
        "java/lang/IllegalStateException",
        "java/lang/NullPointerException",
        "java/lang/AssertionError",
        "java/lang/MatchException",
    ] {
        reg_ctx(loader, state, count, owner, "getMessage", "()Ljava/lang/String;", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let st = lock(state);
            // A missing message is null. Preserve an explicitly supplied empty
            // string (and its identity) as well as real JDK throwable fields.
            if let Some(detail) = st.object_props.get(&handle.0).and_then(|p| p.get("detailMessage")) {
                return Ok(Some(*detail));
            }
            if let Some((_, message)) = st.exceptions.get(&handle.0) {
                return Ok(Some(JValue::Ref(rt.heap.alloc_string(message.clone()))));
            }
            Ok(Some(loader.get_instance_field_by_name(handle, "detailMessage", rt).unwrap_or(JValue::Null)))
        });
        reg(
            loader,
            state,
            count,
            owner,
            "getCause",
            "()Ljava/lang/Throwable;",
            |state, _, args| {
                let handle = recv_handle(args)?;
                Ok(Some(object_prop_get(&lock(state), handle, "cause")))
            },
        );
    }

    reg(
        loader,
        state,
        count,
        "java/lang/String",
        "toLowerCase",
        "(Ljava/util/Locale;)Ljava/lang/String;",
        |_, rt, args| {
            let text = heap_string(rt, args.first().copied().unwrap_or(JValue::Null))
                .ok_or_else(|| "toLowerCase(Locale) on non-string".to_owned())?;
            Ok(Some(JValue::Ref(rt.heap.alloc_string(text.to_lowercase()))))
        },
    );
    reg(
        loader,
        state,
        count,
        "java/lang/String",
        "toUpperCase",
        "(Ljava/util/Locale;)Ljava/lang/String;",
        |_, rt, args| {
            let text = heap_string(rt, args.first().copied().unwrap_or(JValue::Null))
                .ok_or_else(|| "toUpperCase(Locale) on non-string".to_owned())?;
            Ok(Some(JValue::Ref(rt.heap.alloc_string(text.to_uppercase()))))
        },
    );

    reg_ctx(
        loader,
        state,
        count,
        "java/util/function/BiConsumer",
        "accept",
        "(Ljava/lang/Object;Ljava/lang/Object;)V",
        |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let first = args.get(1).copied().unwrap_or(JValue::Null);
            let second = args.get(2).copied().unwrap_or(JValue::Null);
            let is_lambda = loader.lambda_of(handle).is_some();
            let is_loaded = loader
                .class_name_of_handle(handle, rt)
                .and_then(|name| loader.loaded_class(&name).map(|_| ()))
                .is_some();
            if is_lambda || is_loaded {
                match loader.invoke_virtual(
                    handle,
                    "accept",
                    "(Ljava/lang/Object;Ljava/lang/Object;)V",
                    &[first, second],
                    rt,
                ) {
                    Ok(_) => return Ok(None),
                    Err(err) if is_lambda => return Err(err),
                    Err(_) => {}
                }
            }
            let mut st = lock(state);
            let props = st.object_props.entry(handle.0).or_default();
            props.insert("accepted_first".to_owned(), first);
            props.insert("accepted_second".to_owned(), second);
            let accepted = props
                .get("accept_count")
                .and_then(|value| value.as_i32())
                .unwrap_or(0)
                + 1;
            props.insert("accept_count".to_owned(), JValue::I32(accepted));
            Ok(None)
        },
    );

    for owner in [
        "java/lang/Throwable",
        "java/lang/Exception",
        "java/lang/RuntimeException",
        "java/lang/AssertionError",
        "java/lang/MatchException",
    ] {
        reg(
            loader,
            state,
            count,
            owner,
            "addSuppressed",
            "(Ljava/lang/Throwable;)V",
            |state, _, args| {
                let handle = recv_handle(args)?;
                let suppressed = args.get(1).copied().unwrap_or(JValue::Null);
                if suppressed.as_ref() == Some(handle) {
                    return Err("IllegalArgumentException: self-suppression not permitted".to_owned());
                }
                lock(state)
                    .suppressed
                    .entry(handle.0)
                    .or_default()
                    .push(suppressed);
                Ok(None)
            },
        );
        reg(
            loader,
            state,
            count,
            owner,
            "getSuppressed",
            "()[Ljava/lang/Throwable;",
            |state, rt, args| {
                let handle = recv_handle(args)?;
                let items = lock(state)
                    .suppressed
                    .get(&handle.0)
                    .cloned()
                    .unwrap_or_default();
                Ok(Some(alloc_object_array(rt, &items)))
            },
        );
    }

    reg(
        loader,
        state,
        count,
        "java/util/Set",
        "of",
        "()Ljava/util/Set;",
        |state, rt, _| {
            let mut st = lock(state);
            Ok(Some(alloc_hash_set(rt, &mut st, Vec::new())))
        },
    );
    reg(
        loader,
        state,
        count,
        "java/util/Set",
        "of",
        "(Ljava/lang/Object;)Ljava/util/Set;",
        |state, rt, args| {
            let items = vec![args.first().copied().unwrap_or(JValue::Null)];
            let dedup = {
                let st = lock(state);
                dedup_values(rt, &st, items)
            };
            let mut st = lock(state);
            Ok(Some(alloc_hash_set(rt, &mut st, dedup)))
        },
    );
    reg(
        loader,
        state,
        count,
        "java/util/Set",
        "of",
        "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/util/Set;",
        |state, rt, args| {
            let items = vec![
                args.first().copied().unwrap_or(JValue::Null),
                args.get(1).copied().unwrap_or(JValue::Null),
            ];
            let dedup = {
                let st = lock(state);
                dedup_values(rt, &st, items)
            };
            let mut st = lock(state);
            Ok(Some(alloc_hash_set(rt, &mut st, dedup)))
        },
    );
    reg(
        loader,
        state,
        count,
        "java/util/Set",
        "of",
        "(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)Ljava/util/Set;",
        |state, rt, args| {
            let items = vec![
                args.first().copied().unwrap_or(JValue::Null),
                args.get(1).copied().unwrap_or(JValue::Null),
                args.get(2).copied().unwrap_or(JValue::Null),
            ];
            let dedup = {
                let st = lock(state);
                dedup_values(rt, &st, items)
            };
            let mut st = lock(state);
            Ok(Some(alloc_hash_set(rt, &mut st, dedup)))
        },
    );
    reg(
        loader,
        state,
        count,
        "java/util/Set",
        "of",
        "([Ljava/lang/Object;)Ljava/util/Set;",
        |state, rt, args| {
            let mut items = Vec::new();
            if let Some(array) = args.first().and_then(|value| value.as_ref()) {
                let len = array_len_of(rt, array).unwrap_or(0);
                for index in 0..len {
                    items.push(array_elem_of(rt, array, index).unwrap_or(JValue::Null));
                }
            }
            let dedup = {
                let st = lock(state);
                dedup_values(rt, &st, items)
            };
            let mut st = lock(state);
            Ok(Some(alloc_hash_set(rt, &mut st, dedup)))
        },
    );

    for owner in [
        "java/util/List",
        "java/util/ArrayList",
        "java/util/Collection",
        "java/util/AbstractList",
    ] {
        reg(
            loader,
            state,
            count,
            owner,
            "remove",
            "(Ljava/lang/Object;)Z",
            |state, rt, args| {
                let handle = recv_handle(args)?;
                let needle = args.get(1).copied().unwrap_or(JValue::Null);
                let mut st = lock(state);
                let position = {
                    let list = st
                        .lists
                        .get(&handle.0)
                        .ok_or_else(|| "remove on non-list".to_owned())?;
                    list.iter()
                        .position(|value| values_equal(rt, &st, *value, needle))
                };
                match position {
                    Some(index) => {
                        if let Some(list) = st.lists.get_mut(&handle.0) {
                            list.remove(index);
                        }
                        Ok(Some(JValue::I32(1)))
                    }
                    None => Ok(Some(JValue::I32(0))),
                }
            },
        );
    }

    reg(
        loader,
        state,
        count,
        "java/util/Iterator",
        "remove",
        "()V",
        |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            let source = st.iterator_sources.get(&handle.0).copied();
            let removed = {
                let (items, cursor) = st
                    .iterators
                    .get_mut(&handle.0)
                    .ok_or_else(|| "remove on non-iterator".to_owned())?;
                if *cursor == 0 {
                    return Err("IllegalStateException: remove before next".to_owned());
                }
                let index = *cursor - 1;
                let removed = items
                    .get(index)
                    .copied()
                    .ok_or_else(|| "IllegalStateException".to_owned())?;
                items.remove(index);
                *cursor = index;
                removed
            };
            if let Some(source) = source {
                let snapshot_list = st.lists.get(&source).cloned();
                if let Some(list_snapshot) = snapshot_list {
                    let position = list_snapshot
                        .iter()
                        .position(|value| values_equal(rt, &st, *value, removed));
                    if let Some(position) = position
                        && let Some(list) = st.lists.get_mut(&source)
                        && position < list.len()
                    {
                        list.remove(position);
                    }
                } else {
                    let snapshot_set = st.sets.get(&source).cloned();
                    if let Some(set_snapshot) = snapshot_set {
                        let position = set_snapshot
                            .iter()
                            .position(|value| values_equal(rt, &st, *value, removed));
                        if let Some(position) = position
                            && let Some(set) = st.sets.get_mut(&source)
                            && position < set.len()
                        {
                            set.remove(position);
                        }
                    }
                }
            }
            let props = st.object_props.entry(handle.0).or_default();
            let removed_count = props
                .get("removed_count")
                .and_then(|value| value.as_i32())
                .unwrap_or(0)
                + 1;
            props.insert("removed_count".to_owned(), JValue::I32(removed_count));
            Ok(None)
        },
    );

    reg(
        loader,
        state,
        count,
        "java/util/Comparator",
        "comparing",
        "(Ljava/util/function/Function;)Ljava/util/Comparator;",
        |state, rt, args| {
            let function = args.first().copied().unwrap_or(JValue::Null);
            let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
            let mut st = lock(state);
            let props = st.object_props.entry(handle.0).or_default();
            props.insert(
                "kind".to_owned(),
                JValue::Ref(rt.heap.alloc_string("comparing".to_owned())),
            );
            props.insert("fn".to_owned(), function);
            Ok(Some(JValue::Ref(handle)))
        },
    );

    reg(
        loader,
        state,
        count,
        "java/util/Random",
        "<init>",
        "()V",
        |state, _, args| {
            let handle = recv_handle(args)?;
            lock(state)
                .random_seed
                .insert(handle.0, 0x1234_5678_9ABC_DEF0);
            Ok(None)
        },
    );
    reg(
        loader,
        state,
        count,
        "java/util/Random",
        "<init>",
        "(J)V",
        |state, _, args| {
            let handle = recv_handle(args)?;
            let seed = i64_arg(args, 1)? as u64;
            lock(state).random_seed.insert(handle.0, seed);
            Ok(None)
        },
    );
    reg(
        loader,
        state,
        count,
        "java/util/Random",
        "nextInt",
        "()I",
        |state, _, args| {
            let handle = recv_handle(args)?;
            let value = next_splitmix64(&mut lock(state), handle.0);
            Ok(Some(JValue::I32(value as i32)))
        },
    );
    reg(
        loader,
        state,
        count,
        "java/util/Random",
        "nextInt",
        "(I)I",
        |state, _, args| {
            let handle = recv_handle(args)?;
            let bound = i32_arg(args, 1)?;
            if bound <= 0 {
                return Err(format!("bound must be positive: {bound}"));
            }
            let value = next_splitmix64(&mut lock(state), handle.0) as u32;
            Ok(Some(JValue::I32((value % bound as u32) as i32)))
        },
    );
    reg(
        loader,
        state,
        count,
        "java/util/Random",
        "nextLong",
        "()J",
        |state, _, args| {
            let handle = recv_handle(args)?;
            let value = next_splitmix64(&mut lock(state), handle.0);
            Ok(Some(JValue::I64(value as i64)))
        },
    );
    reg(
        loader,
        state,
        count,
        "java/util/Random",
        "nextFloat",
        "()F",
        |state, _, args| {
            let handle = recv_handle(args)?;
            let value = next_splitmix64(&mut lock(state), handle.0);
            Ok(Some(JValue::F64(f64::from(
                (value >> 40) as f32 / (1_u32 << 24) as f32,
            ))))
        },
    );
    reg(
        loader,
        state,
        count,
        "java/util/Random",
        "nextDouble",
        "()D",
        |state, _, args| {
            let handle = recv_handle(args)?;
            let value = next_splitmix64(&mut lock(state), handle.0);
            Ok(Some(JValue::F64(
                (value >> 11) as f64 / (1_u64 << 53) as f64,
            )))
        },
    );
    reg(
        loader,
        state,
        count,
        "java/util/Random",
        "nextBoolean",
        "()Z",
        |state, _, args| {
            let handle = recv_handle(args)?;
            let value = next_splitmix64(&mut lock(state), handle.0);
            Ok(Some(JValue::I32(i32::from((value & 1) != 0))))
        },
    );
    reg(
        loader,
        state,
        count,
        "java/util/Random",
        "setSeed",
        "(J)V",
        |state, _, args| {
            let handle = recv_handle(args)?;
            let seed = i64_arg(args, 1)? as u64;
            lock(state).random_seed.insert(handle.0, seed);
            Ok(None)
        },
    );
}

/// Shim Pack #4: full NBT model helpers, JDK collections/UUID/IO,
/// Mojang Codec/StreamCodec/DFU, JOML math, Guava, NeoForge fluids/energy,
/// capabilities/config, recipe builders, containers/menus, and MC client UI
/// state. Structural standard APIs only.
fn register_pack4_shims(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    // ---- Pack #4: java/util/UUID ----
    reg(loader, state, count, "java/util/UUID", "<init>", "(JJ)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let msb = i64_arg(args, 1)?;
        let lsb = i64_arg(args, 2)?;
        lock(state).uuids.insert(handle.0, (msb, lsb));
        Ok(None)
    });
    reg(loader, state, count, "java/util/UUID", "randomUUID", "()Ljava/util/UUID;", |state, rt, _| {
        let mut st = lock(state);
        let (msb, lsb) = next_uuid_bits(&mut st);
        Ok(Some(alloc_uuid(rt, &mut st, msb, lsb)))
    });
    reg(loader, state, count, "java/util/UUID", "fromString", "(Ljava/lang/String;)Ljava/util/UUID;", |state, rt, args| {
        let text = str_arg(rt, args, 0)?;
        let (msb, lsb) = parse_uuid_text(&text)?;
        let mut st = lock(state);
        Ok(Some(alloc_uuid(rt, &mut st, msb, lsb)))
    });
    reg(loader, state, count, "java/util/UUID", "nameUUIDFromBytes", "([B)Ljava/util/UUID;", |state, rt, args| {
        let array = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "nameUUIDFromBytes arg not array".to_owned())?;
        let len = array_len_of(rt, array).unwrap_or(0);
        let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
        let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
        for index in 0..len {
            let byte = array_elem_of(rt, array, index).and_then(|v| v.as_i32()).unwrap_or(0) as u8 as u64;
            h1 = (h1 ^ byte).wrapping_mul(0x0000_0100_0000_01B3);
            h2 = h2.rotate_left(13) ^ h1 ^ byte.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        }
        let msb = ((h1 & !0xF000) | 0x3000) as i64;
        let lsb = ((h2 & !(0xC000_0000_0000_0000_u64)) | 0x8000_0000_0000_0000_u64) as i64;
        let mut st = lock(state);
        Ok(Some(alloc_uuid(rt, &mut st, msb, lsb)))
    });
    reg(loader, state, count, "java/util/UUID", "toString", "()Ljava/lang/String;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let (msb, lsb) = uuid_bits(&lock(state), handle).ok_or_else(|| "toString on non-UUID".to_owned())?;
        Ok(Some(JValue::Ref(rt.heap.alloc_string(uuid_to_string_text(msb, lsb)))))
    });
    reg(loader, state, count, "java/util/UUID", "equals", "(Ljava/lang/Object;)Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let other = args.get(1).copied().unwrap_or(JValue::Null);
        let st = lock(state);
        let equal = match (uuid_bits(&st, handle), other.as_ref().and_then(|h| uuid_bits(&st, h))) {
            (Some(a), Some(b)) => a == b,
            _ => other.as_ref() == Some(handle),
        };
        Ok(Some(JValue::I32(i32::from(equal))))
    });
    reg(loader, state, count, "java/util/UUID", "hashCode", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        let (msb, lsb) = uuid_bits(&lock(state), handle).ok_or_else(|| "hashCode on non-UUID".to_owned())?;
        let hash = (msb ^ (msb >> 32) ^ lsb ^ (lsb >> 32)) as i32;
        Ok(Some(JValue::I32(hash)))
    });
    reg(loader, state, count, "java/util/UUID", "getMostSignificantBits", "()J", |state, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(JValue::I64(uuid_bits(&lock(state), handle).map_or(0, |bits| bits.0))))
    });
    reg(loader, state, count, "java/util/UUID", "getLeastSignificantBits", "()J", |state, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(JValue::I64(uuid_bits(&lock(state), handle).map_or(0, |bits| bits.1))))
    });

    // ---- Pack #4: java/util/Arrays extras ----
    reg(loader, state, count, "java/util/Arrays", "fill", "([II)V", |_, rt, args| {
        let array = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Arrays.fill array missing".to_owned())?;
        let value = i32_arg(args, 1)?;
        let len = array_len_of(rt, array).unwrap_or(0);
        for index in 0..len {
            set_array_elem(rt, array, index, JValue::I32(value));
        }
        Ok(None)
    });
    reg(loader, state, count, "java/util/Arrays", "fill", "([Ljava/lang/Object;Ljava/lang/Object;)V", |_, rt, args| {
        let array = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Arrays.fill array missing".to_owned())?;
        let value = args.get(1).copied().unwrap_or(JValue::Null);
        let len = array_len_of(rt, array).unwrap_or(0);
        for index in 0..len {
            set_array_elem(rt, array, index, value);
        }
        Ok(None)
    });
    reg(loader, state, count, "java/util/Arrays", "sort", "([I)V", |_, rt, args| {
        let array = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Arrays.sort array missing".to_owned())?;
        let len = array_len_of(rt, array).unwrap_or(0);
        let mut values: Vec<i32> = (0..len).map(|i| array_elem_of(rt, array, i).and_then(|v| v.as_i32()).unwrap_or(0)).collect();
        values.sort_unstable();
        for (index, value) in values.into_iter().enumerate() {
            set_array_elem(rt, array, index, JValue::I32(value));
        }
        Ok(None)
    });
    reg(loader, state, count, "java/util/Arrays", "sort", "([Ljava/lang/Object;)V", |state, rt, args| {
        let array = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Arrays.sort array missing".to_owned())?;
        let len = array_len_of(rt, array).unwrap_or(0);
        let st = lock(state);
        let mut values: Vec<JValue> = (0..len).map(|i| array_elem_of(rt, array, i).unwrap_or(JValue::Null)).collect();
        values.sort_by(|a, b| default_value_cmp(rt, &st, *a, *b));
        drop(st);
        for (index, value) in values.into_iter().enumerate() {
            set_array_elem(rt, array, index, value);
        }
        Ok(None)
    });
    reg_ctx(loader, state, count, "java/util/Arrays", "sort", "([Ljava/lang/Object;Ljava/util/Comparator;)V", |loader, state, rt, args| {
        let array = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Arrays.sort array missing".to_owned())?;
        let comparator = args.get(1).copied().unwrap_or(JValue::Null);
        let len = array_len_of(rt, array).unwrap_or(0);
        let mut values: Vec<JValue> = (0..len).map(|i| array_elem_of(rt, array, i).unwrap_or(JValue::Null)).collect();
        sort_values_by_comparator(loader, state, rt, &mut values, comparator)?;
        for (index, value) in values.into_iter().enumerate() {
            set_array_elem(rt, array, index, value);
        }
        Ok(None)
    });
    reg(loader, state, count, "java/util/Arrays", "toString", "([I)Ljava/lang/String;", |_, rt, args| {
        let array = args.first().and_then(|v| v.as_ref());
        let len = array.and_then(|a| array_len_of(rt, a)).unwrap_or(0);
        let parts: Vec<String> = (0..len).map(|i| array_elem_of(rt, array.unwrap(), i).and_then(|v| v.as_i32()).unwrap_or(0).to_string()).collect();
        Ok(Some(JValue::Ref(rt.heap.alloc_string(format!("[{}]", parts.join(", "))))))
    });
    reg(loader, state, count, "java/util/Arrays", "toString", "([Ljava/lang/Object;)Ljava/lang/String;", |state, rt, args| {
        let array = args.first().and_then(|v| v.as_ref());
        let len = array.and_then(|a| array_len_of(rt, a)).unwrap_or(0);
        let st = lock(state);
        let parts: Vec<String> = (0..len).map(|i| stringify(rt, &st, array.and_then(|a| array_elem_of(rt, a, i)).unwrap_or(JValue::Null))).collect();
        drop(st);
        Ok(Some(JValue::Ref(rt.heap.alloc_string(format!("[{}]", parts.join(", "))))))
    });
    reg(loader, state, count, "java/util/Arrays", "equals", "([I[I)Z", |_, rt, args| {
        let a = args.first().and_then(|v| v.as_ref());
        let b = args.get(1).and_then(|v| v.as_ref());
        let same = match (a, b) {
            (Some(a), Some(b)) => {
                let len = array_len_of(rt, a).unwrap_or(0);
                len == array_len_of(rt, b).unwrap_or(usize::MAX)
                    && (0..len).all(|i| {
                        array_elem_of(rt, a, i).and_then(|v| v.as_i32())
                            == array_elem_of(rt, b, i).and_then(|v| v.as_i32())
                    })
            }
            _ => false,
        };
        Ok(Some(JValue::I32(i32::from(same))))
    });
    reg(loader, state, count, "java/util/Arrays", "stream", "([I)Ljava/util/stream/IntStream;", |state, rt, args| {
        let array = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Arrays.stream array missing".to_owned())?;
        let len = array_len_of(rt, array).unwrap_or(0);
        let values: Vec<i32> = (0..len).map(|i| array_elem_of(rt, array, i).and_then(|v| v.as_i32()).unwrap_or(0)).collect();
        let handle = rt.heap.alloc_instance(crate::classloader::SHIM_CLASS_INT_STREAM, 0);
        lock(state).int_streams.insert(handle.0, values);
        Ok(Some(JValue::Ref(handle)))
    });

    // ---- Pack #4: java/util/Collections extras ----
    reg(loader, state, count, "java/util/Collections", "shuffle", "(Ljava/util/List;)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        st.uuid_counter = st.uuid_counter.wrapping_add(0x9E37_79B9);
        let seed = st.uuid_counter;
        let mut rng = seed | 1;
        if let Some(list) = st.lists.get_mut(&handle.0) {
            for i in (1..list.len()).rev() {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                let j = (rng % (i as u64 + 1)) as usize;
                list.swap(i, j);
            }
        }
        Ok(None)
    });
    reg(loader, state, count, "java/util/Collections", "unmodifiableSet", "(Ljava/util/Set;)Ljava/util/Set;", |state, rt, args| {
        let src = args.first().and_then(|v| v.as_ref()).map(|h| set_values(&lock(state), h)).unwrap_or_default();
        let mut st = lock(state);
        Ok(Some(alloc_immutable_set(rt, &mut st, src)))
    });
    reg(loader, state, count, "java/util/Collections", "unmodifiableMap", "(Ljava/util/Map;)Ljava/util/Map;", |state, rt, args| {
        let src = args.first().and_then(|v| v.as_ref()).map(|h| map_string_values(&lock(state), h)).unwrap_or_default();
        let mut st = lock(state);
        let handle = rt.heap.alloc_instance(SHIM_CLASS_IMMUTABLE_MAP, 0);
        st.maps.insert(handle.0, src);
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "java/util/Collections", "max", "(Ljava/util/Collection;)Ljava/lang/Object;", |state, rt, args| {
        let handle = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Collections.max collection missing".to_owned())?;
        let items = list_values(&lock(state), handle);
        let st = lock(state);
        let max = items.into_iter().max_by(|a, b| default_value_cmp(rt, &st, *a, *b));
        match max {
            Some(value) => Ok(Some(value)),
            None => Err("NoSuchElementException".to_owned()),
        }
    });
    reg(loader, state, count, "java/util/Collections", "min", "(Ljava/util/Collection;)Ljava/lang/Object;", |state, rt, args| {
        let handle = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Collections.min collection missing".to_owned())?;
        let items = list_values(&lock(state), handle);
        let st = lock(state);
        let min = items.into_iter().min_by(|a, b| default_value_cmp(rt, &st, *a, *b));
        match min {
            Some(value) => Ok(Some(value)),
            None => Err("NoSuchElementException".to_owned()),
        }
    });
    reg_ctx(loader, state, count, "java/util/Collections", "sort", "(Ljava/util/List;)V", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let mut values = lock(state).lists.get(&handle.0).cloned().unwrap_or_default();
        sort_values_by_comparator(loader, state, rt, &mut values, JValue::Null)?;
        lock(state).lists.insert(handle.0, values);
        Ok(None)
    });
    reg_ctx(loader, state, count, "java/util/Collections", "sort", "(Ljava/util/List;Ljava/util/Comparator;)V", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let comparator = args.get(1).copied().unwrap_or(JValue::Null);
        let mut values = lock(state).lists.get(&handle.0).cloned().unwrap_or_default();
        sort_values_by_comparator(loader, state, rt, &mut values, comparator)?;
        lock(state).lists.insert(handle.0, values);
        Ok(None)
    });
    reg(loader, state, count, "java/util/Collections", "reverse", "(Ljava/util/List;)V", |state, _, args| {
        let handle = recv_handle(args)?;
        if let Some(list) = lock(state).lists.get_mut(&handle.0) {
            list.reverse();
        }
        Ok(None)
    });
    reg(loader, state, count, "java/util/Collections", "swap", "(Ljava/util/List;II)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let i = i32_arg(args, 1)?;
        let j = i32_arg(args, 2)?;
        if let Some(list) = lock(state).lists.get_mut(&handle.0) {
            let (Ok(i), Ok(j)) = (usize::try_from(i), usize::try_from(j)) else { return Err("swap index out of bounds".to_owned()); };
            if i >= list.len() || j >= list.len() {
                return Err("swap index out of bounds".to_owned());
            }
            list.swap(i, j);
        }
        Ok(None)
    });
    reg(loader, state, count, "java/util/Collections", "addAll", "(Ljava/util/Collection;[Ljava/lang/Object;)Z", |state, rt, args| {
        let handle = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Collections.addAll target missing".to_owned())?;
        let mut additions = Vec::new();
        if let Some(array) = args.get(1).and_then(|v| v.as_ref()) {
            let len = array_len_of(rt, array).unwrap_or(0);
            for index in 0..len {
                additions.push(array_elem_of(rt, array, index).unwrap_or(JValue::Null));
            }
        }
        let mut st = lock(state);
        let mut changed = false;
        if st.sets.contains_key(&handle.0) {
            for value in additions {
                if !st.sets[&handle.0].iter().any(|v| item_stack_set::equals(rt, &st, handle, *v, value)) {
                    st.sets.entry(handle.0).or_default().push(value);
                    changed = true;
                }
            }
        } else {
            changed = !additions.is_empty();
            st.lists.entry(handle.0).or_default().extend(additions);
        }
        Ok(Some(JValue::I32(i32::from(changed))))
    });

    // ---- Pack #4: java/util/Comparator ----
    reg(loader, state, count, "java/util/Comparator", "comparingInt", "(Ljava/util/function/ToIntFunction;)Ljava/util/Comparator;", |state, rt, args| {
        let f = args.first().copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let props = st.object_props.entry(handle.0).or_default();
        props.insert("kind".to_owned(), JValue::Ref(rt.heap.alloc_string("comparingInt".to_owned())));
        props.insert("fn".to_owned(), f);
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "java/util/Comparator", "comparingLong", "(Ljava/util/function/ToLongFunction;)Ljava/util/Comparator;", |state, rt, args| {
        let f = args.first().copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let props = st.object_props.entry(handle.0).or_default();
        props.insert("kind".to_owned(), JValue::Ref(rt.heap.alloc_string("comparingLong".to_owned())));
        props.insert("fn".to_owned(), f);
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "java/util/Comparator", "comparingDouble", "(Ljava/util/function/ToDoubleFunction;)Ljava/util/Comparator;", |state, rt, args| {
        let f = args.first().copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let props = st.object_props.entry(handle.0).or_default();
        props.insert("kind".to_owned(), JValue::Ref(rt.heap.alloc_string("comparingDouble".to_owned())));
        props.insert("fn".to_owned(), f);
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "java/util/Comparator", "naturalOrder", "()Ljava/util/Comparator;", |state, rt, _| {
        let mut st = lock(state);
        let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        st.object_props.entry(handle.0).or_default().insert("kind".to_owned(), JValue::Ref(rt.heap.alloc_string("natural".to_owned())));
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "java/util/Comparator", "reverseOrder", "()Ljava/util/Comparator;", |state, rt, _| {
        let mut st = lock(state);
        let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        st.object_props.entry(handle.0).or_default().insert("kind".to_owned(), JValue::Ref(rt.heap.alloc_string("reverse".to_owned())));
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "java/util/Comparator", "reversed", "()Ljava/util/Comparator;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        let existing = st.object_props.get(&handle.0).cloned().unwrap_or_default();
        let new_handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let new_props = st.object_props.entry(new_handle.0).or_default();
        for (key, value) in existing {
            new_props.insert(key, value);
        }
        let reversed = new_props.get("reversed").and_then(|v| v.as_i32()).unwrap_or(0) == 0;
        new_props.insert("reversed".to_owned(), JValue::I32(i32::from(reversed)));
        Ok(Some(JValue::Ref(new_handle)))
    });
    reg_ctx(loader, state, count, "java/util/Comparator", "thenComparingDouble", "(Ljava/util/function/ToDoubleFunction;)Ljava/util/Comparator;", |_, state, rt, args| {
        let handle = recv_handle(args)?;
        let f = args.get(1).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let existing = st.object_props.get(&handle.0).cloned().unwrap_or_default();
        let new_handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let new_props = st.object_props.entry(new_handle.0).or_default();
        for (key, value) in existing {
            new_props.insert(key, value);
        }
        new_props.insert("then_double".to_owned(), f);
        Ok(Some(JValue::Ref(new_handle)))
    });
    reg_ctx(loader, state, count, "java/util/Comparator", "compare", "(Ljava/lang/Object;Ljava/lang/Object;)I", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let lhs = args.get(1).copied().unwrap_or(JValue::Null);
        let rhs = args.get(2).copied().unwrap_or(JValue::Null);
        let props = lock(state).object_props.get(&handle.0).cloned().unwrap_or_default();
        let kind = props.get("kind").copied().map(|value| {
            heap_string(rt, value).unwrap_or_else(|| "natural".to_owned())
        }).unwrap_or_else(|| "natural".to_owned());
        let fn_value = props.get("fn").copied().unwrap_or(JValue::Null);
        let mut ordering = match kind.as_str() {
            "comparingInt" => {
                let a = invoke_object_method(loader, rt, fn_value, "applyAsInt", "(Ljava/lang/Object;)I", &[lhs])?.unwrap_or(JValue::I32(0));
                let b = invoke_object_method(loader, rt, fn_value, "applyAsInt", "(Ljava/lang/Object;)I", &[rhs])?.unwrap_or(JValue::I32(0));
                a.as_i32().unwrap_or(0).cmp(&b.as_i32().unwrap_or(0))
            }
            "comparingLong" => {
                let a = invoke_object_method(loader, rt, fn_value, "applyAsLong", "(Ljava/lang/Object;)J", &[lhs])?.unwrap_or(JValue::I64(0));
                let b = invoke_object_method(loader, rt, fn_value, "applyAsLong", "(Ljava/lang/Object;)J", &[rhs])?.unwrap_or(JValue::I64(0));
                a.as_i64().unwrap_or(0).cmp(&b.as_i64().unwrap_or(0))
            }
            "comparingDouble" => {
                let a = invoke_object_method(loader, rt, fn_value, "applyAsDouble", "(Ljava/lang/Object;)D", &[lhs])?.unwrap_or(JValue::F64(0.0));
                let b = invoke_object_method(loader, rt, fn_value, "applyAsDouble", "(Ljava/lang/Object;)D", &[rhs])?.unwrap_or(JValue::F64(0.0));
                match (a, b) {
                    (JValue::F64(a), JValue::F64(b)) => a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal),
                    _ => std::cmp::Ordering::Equal,
                }
            }
            "comparing" => {
                let a = invoke_function(loader, rt, fn_value, lhs)?;
                let b = invoke_function(loader, rt, fn_value, rhs)?;
                let st = lock(state);
                default_value_cmp(rt, &st, a, b)
            }
            "reverse" => std::cmp::Ordering::Equal,
            _ => {
                let st = lock(state);
                let a = stringify(rt, &st, lhs);
                let b = stringify(rt, &st, rhs);
                if kind == "reverse" { b.cmp(&a) } else { a.cmp(&b) }
            }
        };
        if let Some(then_fn) = props.get("then_double").copied()
            && ordering == std::cmp::Ordering::Equal
        {
            let a = invoke_object_method(loader, rt, then_fn, "applyAsDouble", "(Ljava/lang/Object;)D", &[lhs])?.unwrap_or(JValue::F64(0.0));
            let b = invoke_object_method(loader, rt, then_fn, "applyAsDouble", "(Ljava/lang/Object;)D", &[rhs])?.unwrap_or(JValue::F64(0.0));
            if let (JValue::F64(a), JValue::F64(b)) = (a, b) {
                ordering = a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal);
            }
        }
        if props.get("reversed").and_then(|v| v.as_i32()).unwrap_or(0) != 0 {
            ordering = ordering.reverse();
        }
        let result = match ordering {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        };
        Ok(Some(JValue::I32(result)))
    });

    for owner in [
        "java/util/List",
        "java/util/ArrayList",
        "java/util/concurrent/ConcurrentLinkedQueue",
        "java/util/Collection",
        "java/lang/Iterable",
    ] {
        reg_ctx(loader, state, count, owner, "forEach", "(Ljava/util/function/Consumer;)V", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let consumer = args.get(1).copied().unwrap_or(JValue::Null);
            let items = {
                let st = lock(state);
                let mut items = st.lists.get(&handle.0).cloned().unwrap_or_default();
                if items.is_empty() {
                    items = st.sets.get(&handle.0).cloned().unwrap_or_default();
                }
                items
            };
            for item in items {
                invoke_consumer(loader, rt, consumer, item)?;
            }
            Ok(None)
        });
        reg(loader, state, count, owner, "iterator", "()Ljava/util/Iterator;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let items = {
                let st = lock(state);
                let mut items = st.lists.get(&handle.0).cloned().unwrap_or_default();
                if items.is_empty() {
                    items = st.sets.get(&handle.0).cloned().unwrap_or_default();
                }
                items
            };
            let iter_handle = rt.heap.alloc_instance(SHIM_CLASS_ITERATOR, 0);
            lock(state).iterators.insert(iter_handle.0, (items, 0));
            lock(state).iterator_sources.insert(iter_handle.0, handle.0);
            Ok(Some(JValue::Ref(iter_handle)))
        });
    }
    // List.sort with comparator access through a context shim.
    reg_ctx(loader, state, count, "java/util/List", "sort", "(Ljava/util/Comparator;)V", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let comparator = args.get(1).copied().unwrap_or(JValue::Null);
        let mut values = lock(state).lists.get(&handle.0).cloned().unwrap_or_default();
        sort_values_by_comparator(loader, state, rt, &mut values, comparator)?;
        lock(state).lists.insert(handle.0, values);
        Ok(None)
    });
    {
        let owner = "java/util/ArrayList";
        reg_ctx(loader, state, count, owner, "sort", "(Ljava/util/Comparator;)V", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let comparator = args.get(1).copied().unwrap_or(JValue::Null);
            let mut values = lock(state).lists.get(&handle.0).cloned().unwrap_or_default();
            sort_values_by_comparator(loader, state, rt, &mut values, comparator)?;
            lock(state).lists.insert(handle.0, values);
            Ok(None)
        });
    }
    // ---- Pack #4: java/util/Set extras ----
    for owner in ["java/util/Set", "java/util/HashSet"] {
        reg(loader, state, count, owner, "addAll", "(Ljava/util/Collection;)Z", |state, rt, args| {
            let handle = recv_handle(args)?;
            let additions = args.get(1).and_then(|v| v.as_ref()).map(|h| {
                let st = lock(state);
                let mut items = st.lists.get(&h.0).cloned().unwrap_or_default();
                if items.is_empty() {
                    items = st.sets.get(&h.0).cloned().unwrap_or_default();
                }
                items
            }).unwrap_or_default();
            let mut st = lock(state);
            let mut changed = false;
            for item in additions {
                let exists = st.sets.get(&handle.0).is_some_and(|set| set.iter().any(|v| item_stack_set::equals(rt, &st, handle, *v, item)));
                if !exists {
                    st.sets.entry(handle.0).or_default().push(item);
                    changed = true;
                }
            }
            Ok(Some(JValue::I32(i32::from(changed))))
        });
        reg(loader, state, count, owner, "removeAll", "(Ljava/util/Collection;)Z", |state, rt, args| {
            let handle = recv_handle(args)?;
            let removals = args.get(1).and_then(|v| v.as_ref()).map(|h| {
                let st = lock(state);
                let mut items = st.lists.get(&h.0).cloned().unwrap_or_default();
                if items.is_empty() {
                    items = st.sets.get(&h.0).cloned().unwrap_or_default();
                }
                items
            }).unwrap_or_default();
            let mut st = lock(state);
            let before_set = st.sets.get(&handle.0).cloned().unwrap_or_default();
            let before = before_set.len();
            let kept: Vec<JValue> = before_set
                .into_iter()
                .filter(|item| !removals.iter().any(|r| item_stack_set::equals(rt, &st, handle, *item, *r)))
                .collect();
            let changed = kept.len() != before;
            st.sets.insert(handle.0, kept);
            Ok(Some(JValue::I32(i32::from(changed))))
        });
        reg_ctx(loader, state, count, owner, "forEach", "(Ljava/util/function/Consumer;)V", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let consumer = args.get(1).copied().unwrap_or(JValue::Null);
            let items = set_values(&lock(state), handle);
            for item in items {
                invoke_consumer(loader, rt, consumer, item)?;
            }
            Ok(None)
        });
        reg(loader, state, count, owner, "toArray", "()[Ljava/lang/Object;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let items = set_values(&lock(state), handle);
            Ok(Some(alloc_object_array(rt, &items)))
        });
        reg(loader, state, count, owner, "containsAll", "(Ljava/util/Collection;)Z", |state, rt, args| {
            let handle = recv_handle(args)?;
            let other = args.get(1).and_then(|v| v.as_ref());
            let st = lock(state);
            let set = st.sets.get(&handle.0).cloned().unwrap_or_default();
            let needle = other.map(|h| {
                let mut items = st.lists.get(&h.0).cloned().unwrap_or_default();
                if items.is_empty() {
                    items = st.sets.get(&h.0).cloned().unwrap_or_default();
                }
                items
            }).unwrap_or_default();
            let all = needle.iter().all(|item| set.iter().any(|v| item_stack_set::equals(rt, &st, handle, *v, *item)));
            Ok(Some(JValue::I32(i32::from(all))))
        });
    }

    // ---- Pack #4: java/util/Map / HashMap / LinkedHashMap / EnumMap / TreeMap / IdentityHashMap / ConcurrentHashMap ----
    let map_owners = [
        "java/util/Map",
        "java/util/HashMap",
        "java/util/LinkedHashMap",
        "java/util/EnumMap",
        "java/util/TreeMap",
        "java/util/IdentityHashMap",
        "java/util/concurrent/ConcurrentHashMap",
    ];
    for owner in map_owners {
        if matches!(owner, "java/util/HashMap" | "java/util/LinkedHashMap") {
            // Keep construction and mutation on the same backing store.
            // JDK putMapEntries cannot use a shim-initialized loadFactor.
            reg_ctx(loader, state, count, owner, "<init>", "(Ljava/util/Map;)V", move |loader, state, rt, args| {
                let dest = recv_handle(args)?;
                let value = args.get(1).copied().ok_or("missing map source".to_owned())?;
                if is_null_value(value) {
                    return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
                }
                let src = value.as_ref().ok_or("invalid map source".to_owned())?;
                // MapNIterator reads statics from the enclosing class, which
                // the JVM initializes lazily. Do this before taking the lock.
                if loader.class_name_of_handle(src, rt).as_deref() == Some("java/util/ImmutableCollections$MapN") {
                    loader.ensure_initialized("java/util/ImmutableCollections", rt)?;
                }
                let mut st = lock(state);
                let (entries, keys, order) = if let Some(entries) = st.maps.get(&src.0) {
                    (entries.clone(), st.map_keys.get(&src.0).cloned().unwrap_or_default(),
                        ordered_keys(&st, src, entries))
                } else {
                    let mut entries = HashMap::new();
                    let mut keys = HashMap::new();
                    let mut order = Vec::new();
                    for (key, value) in immutable_map_entries(loader, rt, src)? {
                        let id = key_of(rt, &st, key);
                        if entries.insert(id.clone(), value).is_some() {
                            return Err("ambiguous immutable map key".to_owned().into());
                        }
                        keys.insert(id.clone(), key);
                        order.push(id);
                    }
                    (entries, keys, order)
                };
                let capacity = (entries.len() * 4).div_ceil(3).max(1).next_power_of_two();
                st.maps.insert(dest.0, entries);
                st.map_keys.insert(dest.0, keys);
                st.map_order.insert(dest.0, MapOrder {
                    linked: owner == "java/util/LinkedHashMap",
                    capacity: if order.is_empty() { 16 } else { capacity },
                    entries: order,
                });
                Ok(None)
            });
        }
        reg(loader, state, count, owner, "<init>", "()V", move |state, _, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            st.maps.insert(handle.0, HashMap::new());
            if matches!(owner, "java/util/HashMap" | "java/util/LinkedHashMap" | "java/util/concurrent/ConcurrentHashMap") {
                st.map_order.insert(handle.0, MapOrder {
                    linked: owner == "java/util/LinkedHashMap", capacity: 16, entries: Vec::new(),
                });
            }
            Ok(None)
        });
        reg(loader, state, count, owner, "<init>", "(I)V", |state, _, args| {
            let handle = recv_handle(args)?;
            lock(state).maps.insert(handle.0, HashMap::new());
            Ok(None)
        });
        reg(loader, state, count, owner, "<init>", "(Ljava/util/Comparator;)V", |state, _, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            st.maps.insert(handle.0, HashMap::new());
            if let Some(cmp) = args.get(1).copied() {
                st.object_props.entry(handle.0).or_default().insert("comparator".to_owned(), cmp);
            }
            Ok(None)
        });
        if owner == "java/util/EnumMap" {
            reg(loader, state, count, owner, "<init>", "(Ljava/lang/Class;)V", |state, _, args| {
                let handle = recv_handle(args)?;
                lock(state).maps.insert(handle.0, HashMap::new());
                Ok(None)
            });
            reg(loader, state, count, owner, "put", "(Ljava/lang/Enum;Ljava/lang/Object;)Ljava/lang/Object;", |state, rt, args| {
                let handle = recv_handle(args)?;
                let key_value = args.get(1).copied().unwrap_or(JValue::Null);
                let value = args.get(2).copied().unwrap_or(JValue::Null);
                let mut st = lock(state);
                let key = key_of(rt, &st, key_value);
                note_key(&mut st, handle, &key);
                st.map_keys.entry(handle.0).or_default().insert(key.clone(), key_value);
                let old = st.maps.entry(handle.0).or_default().insert(key, value);
                Ok(Some(old.unwrap_or(JValue::Null)))
            });
        }
        reg(loader, state, count, owner, "put", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let key_value = args.get(1).copied().unwrap_or(JValue::Null);
            let value = args.get(2).copied().unwrap_or(JValue::Null);
            let mut st = lock(state);
            let key = key_of(rt, &st, key_value);
            note_key(&mut st, handle, &key);
            st.map_keys.entry(handle.0).or_default().insert(key.clone(), key_value);
            let old = st.maps.entry(handle.0).or_default().insert(key, value);
            Ok(Some(old.unwrap_or(JValue::Null)))
        });
        reg(loader, state, count, owner, "get", "(Ljava/lang/Object;)Ljava/lang/Object;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let st = lock(state);
            let key = key_of(rt, &st, args.get(1).copied().unwrap_or(JValue::Null));
            let found = st.maps.get(&handle.0).and_then(|map| map.get(&key)).copied();
            Ok(Some(found.unwrap_or(JValue::Null)))
        });
        reg(loader, state, count, owner, "getOrDefault", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let fallback = args.get(2).copied().unwrap_or(JValue::Null);
            let st = lock(state);
            let key = key_of(rt, &st, args.get(1).copied().unwrap_or(JValue::Null));
            let found = st.maps.get(&handle.0).and_then(|map| map.get(&key)).copied();
            Ok(Some(found.unwrap_or(fallback)))
        });
        reg(loader, state, count, owner, "containsKey", "(Ljava/lang/Object;)Z", |state, rt, args| {
            let handle = recv_handle(args)?;
            let st = lock(state);
            let key = key_of(rt, &st, args.get(1).copied().unwrap_or(JValue::Null));
            let found = st.maps.get(&handle.0).is_some_and(|map| map.contains_key(&key));
            Ok(Some(JValue::I32(i32::from(found))))
        });
        reg(loader, state, count, owner, "containsValue", "(Ljava/lang/Object;)Z", |state, rt, args| {
            let handle = recv_handle(args)?;
            let needle = args.get(1).copied().unwrap_or(JValue::Null);
            let st = lock(state);
            let found = st.maps.get(&handle.0).is_some_and(|map| map.values().any(|v| values_equal(rt, &st, *v, needle)));
            Ok(Some(JValue::I32(i32::from(found))))
        });
        reg(loader, state, count, owner, "remove", "(Ljava/lang/Object;)Ljava/lang/Object;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            let key = key_of(rt, &st, args.get(1).copied().unwrap_or(JValue::Null));
            if let Some(kmap) = st.map_keys.get_mut(&handle.0) {
                kmap.remove(&key);
            }
            if let Some(order) = st.map_order.get_mut(&handle.0) { order.entries.retain(|k| k != &key); }
            let old = st.maps.get_mut(&handle.0).and_then(|map| map.remove(&key));
            Ok(Some(old.unwrap_or(JValue::Null)))
        });
        reg_ctx(loader, state, count, owner, "putIfAbsent", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;", move |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let key_value = args.get(1).copied().unwrap_or(JValue::Null);
            let value = args.get(2).copied().unwrap_or(JValue::Null);
            if owner == "java/util/concurrent/ConcurrentHashMap" && (is_null_value(key_value) || is_null_value(value)) {
                return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
            }
            let mut st = lock(state);
            let key = key_of(rt, &st, key_value);
            let existing = st.maps.get(&handle.0).and_then(|map| map.get(&key)).copied();
            let old = match existing {
                Some(existing) if !is_null_value(existing) => existing,
                _ => {
                    note_key(&mut st, handle, &key);
                    st.map_keys.entry(handle.0).or_default().insert(key.clone(), key_value);
                    st.maps.entry(handle.0).or_default().insert(key, value);
                    JValue::Null
                }
            };
            Ok(Some(old))
        });
        reg(loader, state, count, owner, "putAll", "(Ljava/util/Map;)V", |state, _, args| {
            let handle = recv_handle(args)?;
            let (source, source_keys) = args
                .get(1)
                .and_then(|v| v.as_ref())
                .map(|h| {
                    let st = lock(state);
                    (
                        map_string_values(&st, h),
                        st.map_keys.get(&h.0).cloned().unwrap_or_default(),
                    )
                })
                .unwrap_or_default();
            let mut st = lock(state);
            if let Some(src) = args[1].as_ref() {
                for key in ordered_keys(&st, src, &source) {
                    note_key(&mut st, handle, &key);
                }
            }
            st.maps.entry(handle.0).or_default().extend(source);
            st.map_keys.entry(handle.0).or_default().extend(source_keys);
            Ok(None)
        });
        reg(loader, state, count, owner, "size", "()I", |state, _, args| {
            let handle = recv_handle(args)?;
            let size = lock(state).maps.get(&handle.0).map_or(0, HashMap::len);
            Ok(Some(JValue::I32(size as i32)))
        });
        reg(loader, state, count, owner, "isEmpty", "()Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let empty = lock(state).maps.get(&handle.0).is_none_or(HashMap::is_empty);
            Ok(Some(JValue::I32(i32::from(empty))))
        });
        reg(loader, state, count, owner, "clear", "()V", |state, _, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            if let Some(map) = st.maps.get_mut(&handle.0) {
                map.clear();
                if let Some(order) = st.map_order.get_mut(&handle.0) { order.entries.clear(); }
            }
            if let Some(kmap) = st.map_keys.get_mut(&handle.0) {
                kmap.clear();
            }
            Ok(None)
        });
        reg(loader, state, count, owner, "entrySet", "()Ljava/util/Set;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let map = map_string_values(&lock(state), handle);
            let mut st = lock(state);
            let entries = map_entry_values_for(rt, &mut st, handle, &map);
            Ok(Some(alloc_hash_set(rt, &mut st, entries)))
        });
        reg(loader, state, count, owner, "keySet", "()Ljava/util/Set;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let map = map_string_values(&lock(state), handle);
            let mut st = lock(state);
            let keys = map_key_values_for(rt, &mut st, handle, &map);
            Ok(Some(alloc_hash_set(rt, &mut st, keys)))
        });
        reg(loader, state, count, owner, "values", "()Ljava/util/Collection;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            let values: Vec<JValue> = {
                let map = st.maps.get(&handle.0).cloned().unwrap_or_default();
                ordered_keys(&st, handle, &map).into_iter().map(|k| map[&k]).collect()
            };
            let list_handle = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
            st.lists.insert(list_handle.0, values);
            Ok(Some(JValue::Ref(list_handle)))
        });
        reg_ctx(loader, state, count, owner, "forEach", "(Ljava/util/function/BiConsumer;)V", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let consumer = args.get(1).copied().unwrap_or(JValue::Null);
            let (map, preserved) = {
                let st = lock(state);
                (
                    map_string_values(&st, handle),
                    st.map_keys.get(&handle.0).cloned().unwrap_or_default(),
                )
            };
            let keys = ordered_keys(&lock(state), handle, &map);
            for key in keys {
                let value = map[&key];
                let key_value = preserved
                    .get(&key)
                    .copied()
                    .unwrap_or_else(|| decode_map_key(rt, &mut lock(state), &key));
                invoke_object_method(loader, rt, consumer, "accept", "(Ljava/lang/Object;Ljava/lang/Object;)V", &[key_value, value])?;
            }
            Ok(None)
        });
        reg_ctx(loader, state, count, owner, "computeIfAbsent", "(Ljava/lang/Object;Ljava/util/function/Function;)Ljava/lang/Object;", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let key_value = args.get(1).copied().unwrap_or(JValue::Null);
            let function = args.get(2).copied().unwrap_or(JValue::Null);
            let key = {
                let st = lock(state);
                key_of(rt, &st, key_value)
            };
            let existing = lock(state).maps.get(&handle.0).and_then(|map| map.get(&key)).copied();
            if let Some(value) = existing
                && !is_null_value(value)
            {
                return Ok(Some(value));
            }
            let computed = invoke_function(loader, rt, function, key_value)?;
            if !is_null_value(computed) {
                let mut st = lock(state);
                note_key(&mut st, handle, &key);
                st.map_keys.entry(handle.0).or_default().insert(key.clone(), key_value);
                st.maps.entry(handle.0).or_default().insert(key, computed);
            }
            Ok(Some(computed))
        });
        reg_ctx(loader, state, count, owner, "merge", "(Ljava/lang/Object;Ljava/lang/Object;Ljava/util/function/BiFunction;)Ljava/lang/Object;", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let key_value = args.get(1).copied().unwrap_or(JValue::Null);
            let value = args.get(2).copied().unwrap_or(JValue::Null);
            let function = args.get(3).copied().unwrap_or(JValue::Null);
            let key = {
                let st = lock(state);
                key_of(rt, &st, key_value)
            };
            let existing = lock(state).maps.get(&handle.0).and_then(|map| map.get(&key)).copied();
            let merged = match existing {
                Some(old) if !is_null_value(old) => invoke_bifunction(loader, rt, function, old, value)?,
                _ => value,
            };
            if is_null_value(merged) {
                let mut st = lock(state);
                if let Some(map) = st.maps.get_mut(&handle.0) {
                    map.remove(&key);
                    if let Some(order) = st.map_order.get_mut(&handle.0) { order.entries.retain(|k| k != &key); }
                }
                if let Some(kmap) = st.map_keys.get_mut(&handle.0) {
                    kmap.remove(&key);
                }
            } else {
                let mut st = lock(state);
                note_key(&mut st, handle, &key);
                st.map_keys.entry(handle.0).or_default().insert(key.clone(), key_value);
                st.maps.entry(handle.0).or_default().insert(key, merged);
            }
            Ok(Some(merged))
        });
    }
    reg(loader, state, count, "java/util/Map", "of", "()Ljava/util/Map;", |state, rt, _| {
        let mut st = lock(state);
        let handle = rt.heap.alloc_instance(SHIM_CLASS_IMMUTABLE_MAP, 0);
        st.maps.insert(handle.0, HashMap::new());
        Ok(Some(JValue::Ref(handle)))
    });
    for (params, desc) in [
        (1_usize, "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/util/Map;"),
        (2_usize, "(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)Ljava/util/Map;"),
        (3_usize, "(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)Ljava/util/Map;"),
    ] {
        reg(loader, state, count, "java/util/Map", "of", desc, move |state, rt, args| {
            let mut st = lock(state);
            let mut map = HashMap::new();
            let mut kmap = HashMap::new();
            for index in 0..params {
                let key_value = args.get(index * 2).copied().unwrap_or(JValue::Null);
                let key = key_of(rt, &st, key_value);
                let value = args.get(index * 2 + 1).copied().unwrap_or(JValue::Null);
                kmap.insert(key.clone(), key_value);
                map.insert(key, value);
            }
            let handle = rt.heap.alloc_instance(SHIM_CLASS_IMMUTABLE_MAP, 0);
            st.maps.insert(handle.0, map);
            st.map_keys.insert(handle.0, kmap);
            Ok(Some(JValue::Ref(handle)))
        });
    }
    reg(loader, state, count, "java/util/Map", "of", "([Ljava/lang/Object;)Ljava/util/Map;", |state, rt, args| {
        let mut st = lock(state);
        let mut map = HashMap::new();
        let mut kmap = HashMap::new();
        if let Some(array) = args.first().and_then(|v| v.as_ref()) {
            let len = array_len_of(rt, array).unwrap_or(0);
            let mut index = 0;
            while index + 1 < len {
                let key_value = array_elem_of(rt, array, index).unwrap_or(JValue::Null);
                let key = key_of(rt, &st, key_value);
                let value = array_elem_of(rt, array, index + 1).unwrap_or(JValue::Null);
                kmap.insert(key.clone(), key_value);
                map.insert(key, value);
                index += 2;
            }
        }
        let handle = rt.heap.alloc_instance(SHIM_CLASS_IMMUTABLE_MAP, 0);
        st.maps.insert(handle.0, map);
        st.map_keys.insert(handle.0, kmap);
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "java/util/Map$Entry", "getKey", "()Ljava/lang/Object;", |state, _, args| {
        let handle = recv_handle(args)?;
        let key = lock(state).map_entries.get(&handle.0).map(|(key, _)| *key).unwrap_or(JValue::Null);
        Ok(Some(key))
    });
    reg(loader, state, count, "java/util/Map$Entry", "getValue", "()Ljava/lang/Object;", |state, _, args| {
        let handle = recv_handle(args)?;
        let value = lock(state).map_entries.get(&handle.0).map(|(_, value)| *value).unwrap_or(JValue::Null);
        Ok(Some(value))
    });
    reg(loader, state, count, "java/util/Map$Entry", "setValue", "(Ljava/lang/Object;)Ljava/lang/Object;", |state, _, args| {
        let handle = recv_handle(args)?;
        let value = args.get(1).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let entry = st.map_entries.entry(handle.0).or_insert((JValue::Null, JValue::Null));
        let old = entry.1;
        entry.1 = value;
        Ok(Some(old))
    });
    reg(loader, state, count, "java/util/Map$Entry", "equals", "(Ljava/lang/Object;)Z", |state, rt, args| {
        let handle = recv_handle(args)?;
        let other = args.get(1).copied().unwrap_or(JValue::Null);
        let st = lock(state);
        let equal = match (st.map_entries.get(&handle.0), other.as_ref().and_then(|h| st.map_entries.get(&h.0))) {
            (Some((ka, va)), Some((kb, vb))) => values_equal(rt, &st, *ka, *kb) && values_equal(rt, &st, *va, *vb),
            _ => false,
        };
        Ok(Some(JValue::I32(i32::from(equal))))
    });
    reg(loader, state, count, "java/util/Map$Entry", "hashCode", "()I", |state, rt, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        let (key, value) = st.map_entries.get(&handle.0).copied().unwrap_or((JValue::Null, JValue::Null));
        let hash = hash_of(rt, &st, key) ^ hash_of(rt, &st, value);
        Ok(Some(JValue::I32(hash)))
    });

    // ---- Pack #4: Object.getClass / Comparable / Exception / Annotation / UnaryOperator ----
    reg_ctx(loader, state, count, "java/lang/Object", "getClass", "()Ljava/lang/Class;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let _ = state;
        let name = loader.class_name_of_handle(handle, rt).unwrap_or_else(|| "java/lang/Object".to_owned());
        Ok(Some(loader.class_object_for_name(&name, rt)))
    });
    reg(loader, state, count, "java/lang/Comparable", "equals", "(Ljava/lang/Object;)Z", |state, rt, args| {
        let st = lock(state);
        let lhs = args.first().copied().unwrap_or(JValue::Null);
        let rhs = args.get(1).copied().unwrap_or(JValue::Null);
        Ok(Some(JValue::I32(i32::from(values_equal(rt, &st, lhs, rhs)))))
    });
    reg(loader, state, count, "java/lang/Exception", "printStackTrace", "()V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let message = {
            let st = lock(state);
            st.exceptions.get(&handle.0).map(|(name, msg)| if msg.is_empty() { name.clone() } else { format!("{name}: {msg}") }).unwrap_or_default()
        };
        let _ = rt;
        lock(state).render_state.insert("last_stack_trace".to_owned(), JValue::Ref(rt.heap.alloc_string(message)));
        Ok(None)
    });
    reg_ctx(loader, state, count, "java/lang/annotation/Annotation", "annotationType", "()Ljava/lang/Class;", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let name = loader.class_name_of_handle(handle, rt).unwrap_or_else(|| "java/lang/annotation/Annotation".to_owned());
        let _ = state;
        Ok(Some(loader.class_object_for_name(&name, rt)))
    });
    reg(loader, state, count, "java/util/function/UnaryOperator", "apply", "(Ljava/lang/Object;)Ljava/lang/Object;", |_, _, args| {
        Ok(Some(args.get(1).copied().unwrap_or(JValue::Null)))
    });
    reg(loader, state, count, "java/util/concurrent/CompletableFuture", "thenAccept", "(Ljava/util/function/Consumer;)Ljava/util/concurrent/CompletableFuture;", |state, _rt, args| {
        let handle = recv_handle(args)?;
        let _ = state;
        Ok(Some(JValue::Ref(handle)))
    });
    for owner in ["java/lang/IOException", "java/io/IOException"] {
        reg(loader, state, count, owner, "<init>", "(Ljava/lang/String;)V", |state, rt, args| {
            let handle = recv_handle(args)?;
            let message = exception_message_arg(rt, args, 1);
            lock(state).exceptions.insert(handle.0, ("java/io/IOException".to_owned(), message));
            Ok(None)
        });
    }
    reg(loader, state, count, "java/lang/Runnable", "run", "()V", |state, _, args| {
        if let Ok(handle) = recv_handle(args) {
            let mut st = lock(state);
            let runs = st.object_props.get(&handle.0).and_then(|p| p.get("runs")).and_then(|v| v.as_i32()).unwrap_or(0);
            st.object_props.entry(handle.0).or_default().insert("runs".to_owned(), JValue::I32(runs + 1));
        }
        Ok(None)
    });


    // ---- Pack #4: Mojang Codec / MapCodec / RecordCodecBuilder / DFU ----
    for owner in ["com/mojang/serialization/Codec", "com/mojang/serialization/codecs/PrimitiveCodec"] {
        for (field, kind) in [
            ("STRING", "STRING"),
            ("INT", "INT"),
            ("BOOL", "BOOL"),
            ("BOOLEAN", "BOOL"),
            ("LONG", "LONG"),
            ("DOUBLE", "DOUBLE"),
            ("FLOAT", "FLOAT"),
            ("BYTE", "BYTE"),
            ("SHORT", "SHORT"),
        ] {
            let captured = state.clone();
            let kind_owned = kind.to_owned();
            let factory = Arc::new(move |rt: &mut McRuntime| {
                let mut st = lock(&captured);
                alloc_codec(rt, &mut st, CodecData::Primitive(kind_owned.clone()))
            });
            let desc = if owner.ends_with("PrimitiveCodec") {
                "Lcom/mojang/serialization/codecs/PrimitiveCodec;"
            } else {
                "Lcom/mojang/serialization/Codec;"
            };
            loader.register_static_field_factory(owner, field, desc, factory.clone());
            loader.register_static_field_factory(owner, field, "Lcom/mojang/serialization/Codec;", factory);
        }
    }
    // ---- Pack #4: StreamCodec / ByteBufCodecs / ByteBuf NBT + UUID + enum ----
    let stream_codec_primitive_fields = [
        ("VAR_INT", "VAR_INT"),
        ("INT", "INT"),
        ("VAR_LONG", "VAR_LONG"),
        ("LONG", "LONG"),
        ("BOOL", "BOOL"),
        ("FLOAT", "FLOAT"),
        ("DOUBLE", "DOUBLE"),
        ("BYTE", "BYTE"),
        ("SHORT", "SHORT"),
        ("STRING_UTF8", "STRING_UTF8"),
        ("STRING", "STRING"),
        ("BYTE_ARRAY", "BYTE_ARRAY"),
        ("COMPOUND_TAG", "COMPOUND_TAG"),
        ("NBT", "COMPOUND_TAG"),
        ("UUID", "UUID"),
    ];
    for (field, kind) in stream_codec_primitive_fields {
        let captured = state.clone();
        let kind_owned = kind.to_owned();
        loader.register_static_field_factory(
            "net/minecraft/network/codec/ByteBufCodecs",
            field,
            "Lnet/minecraft/network/codec/StreamCodec;",
            Arc::new(move |rt| {
                let mut st = lock(&captured);
                alloc_stream_codec(rt, &mut st, StreamCodecData::Primitive(kind_owned.clone()))
            }),
        );
    }
    reg(loader, state, count, "net/minecraft/network/codec/ByteBufCodecs", "collection", "(Ljava/util/function/IntFunction;Lnet/minecraft/network/codec/StreamCodec;)Lnet/minecraft/network/codec/StreamCodec;", |state, rt, args| {
        let factory = args.first().copied().unwrap_or(JValue::Null);
        let inner = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "ByteBufCodecs.collection inner missing".to_owned())?;
        let mut st = lock(state);
        Ok(Some(alloc_stream_codec(rt, &mut st, StreamCodecData::Collection { inner: inner.0, factory: Some(factory) })))
    });
    reg(loader, state, count, "net/minecraft/network/codec/ByteBufCodecs", "optional", "(Lnet/minecraft/network/codec/StreamCodec;)Lnet/minecraft/network/codec/StreamCodec;", |state, rt, args| {
        let inner = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "ByteBufCodecs.optional inner missing".to_owned())?;
        let mut st = lock(state);
        Ok(Some(alloc_stream_codec(rt, &mut st, StreamCodecData::Optional { inner: inner.0 })))
    });
    reg(loader, state, count, "net/minecraft/network/codec/ByteBufCodecs", "list", "(Lnet/minecraft/network/codec/StreamCodec;)Lnet/minecraft/network/codec/StreamCodec;", |state, rt, args| {
        let inner = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "ByteBufCodecs.list inner missing".to_owned())?;
        let mut st = lock(state);
        Ok(Some(alloc_stream_codec(rt, &mut st, StreamCodecData::Collection { inner: inner.0, factory: None })))
    });
    reg(loader, state, count, "net/minecraft/network/codec/ByteBufCodecs", "fromCodec", "(Lcom/mojang/serialization/Codec;)Lnet/minecraft/network/codec/StreamCodec;", |state, rt, args| {
        let codec = args.first().and_then(|v| v.as_ref()).map_or(0, |h| h.0);
        let mut st = lock(state);
        Ok(Some(alloc_stream_codec(rt, &mut st, StreamCodecData::FromCodec(codec))))
    });
    for name in ["registry", "idMapper"] {
        let desc = if name == "registry" {
            "(Lnet/minecraft/resources/ResourceKey;)Lnet/minecraft/network/codec/StreamCodec;"
        } else {
            "(Lnet/minecraft/core/IdMap;)Lnet/minecraft/network/codec/StreamCodec;"
        };
        reg(loader, state, count, "net/minecraft/network/codec/ByteBufCodecs", name, desc, |state, rt, _| {
            let mut st = lock(state);
            Ok(Some(alloc_stream_codec(rt, &mut st, StreamCodecData::Unit(JValue::Null))))
        });
    }
    reg(loader, state, count, "net/minecraft/network/codec/StreamCodec", "unit", "(Ljava/lang/Object;)Lnet/minecraft/network/codec/StreamCodec;", |state, rt, args| {
        let value = args.first().copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        Ok(Some(alloc_stream_codec(rt, &mut st, StreamCodecData::Unit(value))))
    });
    reg(loader, state, count, "net/minecraft/network/codec/StreamCodec", "ofMember", "(Ljava/util/function/BiConsumer;Ljava/util/function/Function;)Lnet/minecraft/network/codec/StreamCodec;", |state, rt, args| {
        let writer = args.first().copied().unwrap_or(JValue::Null);
        let reader = args.get(1).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        Ok(Some(alloc_stream_codec(rt, &mut st, StreamCodecData::Of { writer, reader })))
    });
    reg(loader, state, count, "net/minecraft/network/codec/StreamCodec", "of", "(Ljava/lang/Object;Ljava/lang/Object;)Lnet/minecraft/network/codec/StreamCodec;", |state, rt, args| {
        let writer = args.first().copied().unwrap_or(JValue::Null);
        let reader = args.get(1).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        Ok(Some(alloc_stream_codec(rt, &mut st, StreamCodecData::Of { writer, reader })))
    });
    let stream = "net/minecraft/network/codec/StreamCodec";
    let member_desc = "(Lnet/minecraft/network/codec/StreamMemberEncoder;Lnet/minecraft/network/codec/StreamDecoder;)Lnet/minecraft/network/codec/StreamCodec;";
    for (owner, method, desc, member) in [
        (stream, "of", "(Lnet/minecraft/network/codec/StreamEncoder;Lnet/minecraft/network/codec/StreamDecoder;)Lnet/minecraft/network/codec/StreamCodec;", false),
        (stream, "ofMember", member_desc, true),
        ("net/minecraft/network/protocol/common/custom/CustomPacketPayload", "codec", member_desc, true),
    ] {
        reg(loader, state, count, owner, method, desc, move |state, rt, args| {
            let [encoder, decoder] = args else {
                return Err("StreamCodec needs encoder and decoder".to_owned());
            };
            Ok(Some(alloc_stream_codec(rt, &mut lock(state), StreamCodecData::StreamOf {
                encoder: *encoder, decoder: *decoder, member,
            })))
        });
    }
    reg(loader, state, count, stream, "cast", "()Lnet/minecraft/network/codec/StreamCodec;", |_, _, args| {
        Ok(Some(JValue::Ref(recv_handle(args)?)))
    });
    reg(loader, state, count, "net/minecraft/network/codec/StreamCodec", "map", "(Ljava/util/function/Function;Ljava/util/function/Function;)Lnet/minecraft/network/codec/StreamCodec;", |state, rt, args| {
        let receiver = recv_handle(args)?;
        // StreamCodec$4 applies `to` after decoding, and `from` before encoding.
        let decode = args.get(1).copied().unwrap_or(JValue::Null);
        let encode = args.get(2).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        Ok(Some(alloc_stream_codec(rt, &mut st, StreamCodecData::Map { inner: receiver.0, decode, encode })))
    });
    reg_ctx(loader, state, count, "net/minecraft/network/codec/StreamCodec", "encode", "(Ljava/lang/Object;Ljava/lang/Object;)V", |loader, state, rt, args| {
        let receiver = recv_handle(args)?;
        let first = args.get(1).copied().unwrap_or(JValue::Null);
        let second = args.get(2).copied().unwrap_or(JValue::Null);
        // StreamCodec<B,V>.encode always takes B first, including arbitrary
        // user-defined buffers. Only the captured member encoder swaps them.
        let buf_handle = first.as_ref().ok_or_else(|| "StreamCodec.encode buffer missing".to_owned())?;
        stream_encode(loader, state, rt, JValue::Ref(receiver), buf_handle, second)?;
        Ok(None)
    });
    reg_ctx(loader, state, count, "net/minecraft/network/codec/StreamCodec", "decode", "(Ljava/lang/Object;)Ljava/lang/Object;", |loader, state, rt, args| {
        let receiver = recv_handle(args)?;
        let buf = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "StreamCodec.decode buffer missing".to_owned())?;
        Ok(Some(stream_decode(loader, state, rt, JValue::Ref(receiver), buf)?))
    });
    for arity in 1..=6_usize {
        let mut desc = "(".to_owned();
        for _ in 0..arity {
            desc.push_str("Lnet/minecraft/network/codec/StreamCodec;Ljava/util/function/Function;");
        }
        match arity {
            1 => desc.push_str("Ljava/util/function/Function;"),
            2 => desc.push_str("Ljava/util/function/BiFunction;"),
            n => desc.push_str(&format!("Lcom/mojang/datafixers/util/Function{n};")),
        }
        desc.push_str(")Lnet/minecraft/network/codec/StreamCodec;");
        reg(loader, state, count, "net/minecraft/network/codec/StreamCodec", "composite", &desc, |state, rt, args| {
            let mut parts = Vec::new();
            let mut index = 0_usize;
            while index + 1 < args.len() {
                let Some(codec_handle) = args[index].as_ref() else { break; };
                let getter = args[index + 1];
                parts.push((codec_handle.0, getter));
                index += 2;
            }
            let ctor = args.last().copied().unwrap_or(JValue::Null);
            let mut st = lock(state);
            Ok(Some(alloc_stream_codec(rt, &mut st, StreamCodecData::Composite { parts, ctor })))
        });
    }
    for owner in ["net/minecraft/network/FriendlyByteBuf", "net/minecraft/network/RegistryFriendlyByteBuf"] {
        reg(loader, state, count, owner, "writeNbt", "(Lnet/minecraft/nbt/Tag;)Lnet/minecraft/network/FriendlyByteBuf;", |state, _rt, args| {
            let handle = recv_handle(args)?;
            let tag = args.get(1).copied().unwrap_or(JValue::Null);
            let text = nbt_stringify(&lock(state), tag);
            let mut st = lock(state);
            let buf = st.byte_bufs.entry(handle.0).or_default();
            buf.write_utf(&text);
            Ok(Some(JValue::Ref(handle)))
        });
        reg(loader, state, count, owner, "readNbt", "()Lnet/minecraft/nbt/CompoundTag;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let text = {
                let mut st = lock(state);
                let buf = st.byte_bufs.entry(handle.0).or_default();
                buf.read_utf()?
            };
            let mut parser = SnbtParser { bytes: text.as_bytes(), pos: 0 };
            let parsed = parser.parse_value().map_err(|err| format!("readNbt: {err}"))?;
            let mut st = lock(state);
            let value = parsed_to_nbt(rt, &mut st, &parsed);
            if value.as_ref().is_some_and(|h| matches!(st.nbt_tags.get(&h.0), Some(NbtTag::Compound(_)))) {
                return Ok(Some(value));
            }
            Ok(Some(alloc_nbt_compound(rt, &mut st)))
        });
        reg(loader, state, count, owner, "writeUUID", "(Ljava/util/UUID;)Lnet/minecraft/network/FriendlyByteBuf;", |state, _rt, args| {
            let handle = recv_handle(args)?;
            let uuid = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "writeUUID uuid missing".to_owned())?;
            let (msb, lsb) = uuid_bits(&lock(state), uuid).ok_or_else(|| "writeUUID arg not UUID".to_owned())?;
            let mut st = lock(state);
            let buf = st.byte_bufs.entry(handle.0).or_default();
            buf.data.extend_from_slice(&msb.to_be_bytes());
            buf.data.extend_from_slice(&lsb.to_be_bytes());
            Ok(Some(JValue::Ref(handle)))
        });
        reg(loader, state, count, owner, "readUUID", "()Ljava/util/UUID;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let (msb, lsb) = {
                let mut st = lock(state);
                let buf = st.byte_bufs.entry(handle.0).or_default();
                let bytes = buf.read_exact(16)?;
                let msb = i64::from_be_bytes(bytes[0..8].try_into().map_err(|_| "bad uuid".to_owned())?);
                let lsb = i64::from_be_bytes(bytes[8..16].try_into().map_err(|_| "bad uuid".to_owned())?);
                (msb, lsb)
            };
            let mut st = lock(state);
            Ok(Some(alloc_uuid(rt, &mut st, msb, lsb)))
        });
        reg_ctx(loader, state, count, owner, "writeEnum", "(Ljava/lang/Enum;)Lnet/minecraft/network/FriendlyByteBuf;", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let enum_value = args.get(1).copied().unwrap_or(JValue::Null);
            let ordinal = enum_value.as_ref().and_then(|h| lock(state).enums.get(&h.0).map(|e| e.1)).unwrap_or_else(|| {
                let _ = loader.class_name_of_handle(handle, rt);
                0
            });
            let mut st = lock(state);
            st.byte_bufs.entry(handle.0).or_default().write_varint(ordinal);
            Ok(Some(JValue::Ref(handle)))
        });
        reg_ctx(loader, state, count, owner, "readEnum", "(Ljava/lang/Class;)Ljava/lang/Enum;", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let class_handle = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "readEnum class missing".to_owned())?;
            let ordinal = {
                let mut st = lock(state);
                st.byte_bufs.entry(handle.0).or_default().read_varint()?
            };
            let class_name = loader.class_name_of_object(class_handle).unwrap_or("java/lang/Enum").to_owned();
            let values_desc = format!("()[L{class_name};");
            if let Ok(Some(JValue::Ref(array))) = loader.invoke_static(&class_name, "values", &values_desc, &[], rt)
                && let Some(value) = array_elem_of(rt, array, ordinal.max(0) as usize)
            {
                return Ok(Some(value));
            }
            Ok(Some(JValue::Null))
        });
        reg_ctx(loader, state, count, owner, "writeCollection", "(Ljava/util/Collection;Lnet/minecraft/network/codec/StreamEncoder;)V", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let collection = args.get(1).and_then(|v| v.as_ref()).map(|h| list_values(&lock(state), h)).unwrap_or_default();
            let encoder = args.get(2).copied().unwrap_or(JValue::Null);
            {
                let mut st = lock(state);
                st.byte_bufs.entry(handle.0).or_default().write_varint(collection.len() as i32);
            }
            for item in collection {
                let _ = invoke_object_method(loader, rt, encoder, "encode", "(Ljava/lang/Object;Ljava/lang/Object;)V", &[item, JValue::Ref(handle)]);
            }
            Ok(None)
        });
        reg_ctx(loader, state, count, owner, "readList", "(Lnet/minecraft/network/codec/StreamDecoder;)Ljava/util/List;", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let decoder = args.get(1).copied().unwrap_or(JValue::Null);
            let count = {
                let mut st = lock(state);
                st.byte_bufs.entry(handle.0).or_default().read_varint()?
            };
            let mut items = Vec::new();
            for _ in 0..count.max(0) {
                let item = invoke_object_method(loader, rt, decoder, "decode", "(Ljava/lang/Object;)Ljava/lang/Object;", &[JValue::Ref(handle)])?.unwrap_or(JValue::Null);
                items.push(item);
            }
            let mut st = lock(state);
            let list_handle = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
            st.lists.insert(list_handle.0, items);
            Ok(Some(JValue::Ref(list_handle)))
        });
    }


    // ---- Pack #4: Minecraft math/physics/value types ----
    // Vec3: thin x/y/z accessors only. Construction/arithmetic/length lift
    // from real server-mojang.jar bytecode via PlatformClassIndex; shim-made
    // instances read the state map, real-bytecode instances read heap fields.
    for (method, axis) in [("x", 0_usize), ("y", 1), ("z", 2)] {
        reg(loader, state, count, "net/minecraft/world/phys/Vec3", method, "()D", move |state, rt, args| {
            let handle = recv_handle(args)?;
            let mapped = lock(state).vec3s.get(&handle.0).copied();
            let value = match mapped {
                Some(v) => [v.0, v.1, v.2][axis],
                None => rt.heap.get_field(handle, axis).ok().and_then(|v| v.as_f64()).unwrap_or(0.0),
            };
            Ok(Some(JValue::F64(value)))
        });
    }
    // RandomSource
    for owner in ["net/minecraft/util/RandomSource", "net/minecraft/world/level/levelgen/GenerationPiece"] {
        let _ = owner;
    }
    reg(loader, state, count, "net/minecraft/util/RandomSource", "create", "()Lnet/minecraft/util/RandomSource;", |state, rt, _| {
        let handle = rt.heap.alloc_instance(SHIM_CLASS_RANDOM_SOURCE, 0);
        lock(state).random_seed.insert(handle.0, 0x9E37_79B9_7F4A_7C15);
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "net/minecraft/util/RandomSource", "create", "(J)Lnet/minecraft/util/RandomSource;", |state, rt, args| {
        let handle = rt.heap.alloc_instance(SHIM_CLASS_RANDOM_SOURCE, 0);
        lock(state).random_seed.insert(handle.0, i64_arg(args, 0)? as u64);
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "net/minecraft/util/RandomSource", "nextInt", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        let value = next_random(&mut lock(state), handle.0);
        Ok(Some(JValue::I32(value as i32)))
    });
    reg(loader, state, count, "net/minecraft/util/RandomSource", "nextInt", "(I)I", |state, _, args| {
        let handle = recv_handle(args)?;
        let bound = i32_arg(args, 1)?.max(1) as u32;
        let value = next_random(&mut lock(state), handle.0) as u32;
        Ok(Some(JValue::I32((value % bound) as i32)))
    });
    reg(loader, state, count, "net/minecraft/util/RandomSource", "nextInt", "(II)I", |state, _, args| {
        let handle = recv_handle(args)?;
        let min = i32_arg(args, 1)?;
        let max = i32_arg(args, 2)?;
        if max <= min { return Ok(Some(JValue::I32(min))); }
        let value = next_random(&mut lock(state), handle.0) as u32;
        Ok(Some(JValue::I32(min + (value % ((max - min) as u32)) as i32)))
    });
    reg(loader, state, count, "net/minecraft/util/RandomSource", "nextFloat", "()F", |state, _, args| {
        let handle = recv_handle(args)?;
        let value = next_random(&mut lock(state), handle.0);
        Ok(Some(JValue::F64(f64::from((value >> 40) as f32 / (1u32 << 24) as f32))))
    });
    reg(loader, state, count, "net/minecraft/util/RandomSource", "nextDouble", "()D", |state, _, args| {
        let handle = recv_handle(args)?;
        let value = next_random(&mut lock(state), handle.0);
        Ok(Some(JValue::F64((value >> 11) as f64 / (1u64 << 53) as f64)))
    });
    reg(loader, state, count, "net/minecraft/util/RandomSource", "nextBoolean", "()Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let value = next_random(&mut lock(state), handle.0) as u32;
        Ok(Some(JValue::I32((value & 1) as i32)))
    });
    reg(loader, state, count, "net/minecraft/util/RandomSource", "setSeed", "(J)V", |state, _, args| {
        let handle = recv_handle(args)?;
        lock(state).random_seed.insert(handle.0, i64_arg(args, 1)? as u64);
        Ok(None)
    });
    // ItemStack extras
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "getComponentsPatch", "()Lnet/minecraft/core/component/DataComponentPatch;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let components = lock(state).item_components.get(&handle.0).cloned().unwrap_or_default();
        let patch = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let mut st = lock(state);
        st.component_patches.insert(patch.0, components.clone());
        st.maps.insert(patch.0, components);
        Ok(Some(JValue::Ref(patch)))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "getHoverName", "()Lnet/minecraft/network/chat/Component;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let name = {
            let st = lock(state);
            st.item_components.get(&handle.0).and_then(|c| c.get("dc:minecraft:custom_name").copied()).and_then(|v| heap_string(rt, v))
        };
        let text = name.unwrap_or_else(|| {
            let st = lock(state);
            st.item_ids.get(&handle.0).and_then(|item| item.as_ref()).and_then(|h| st.data_components.get(&h.0).cloned()).unwrap_or_else(|| "item".to_owned())
        });
        let mut st = lock(state);
        Ok(Some(alloc_component(rt, text, &mut st)))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "applyComponents", "(Lnet/minecraft/core/component/DataComponentPatch;)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let patch = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "applyComponents patch missing".to_owned())?;
        let incoming = lock(state).maps.get(&patch.0).cloned().unwrap_or_default();
        let mut st = lock(state);
        st.component_patches.entry(patch.0).or_insert_with(|| incoming.clone());
        st.item_components.entry(handle.0).or_default().extend(incoming);
        let _ = rt;
        Ok(None)
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "getCapability", "(Lnet/neoforged/neoforge/capabilities/ItemCapability;)Ljava/lang/Object;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let capability = args.get(1).copied().unwrap_or(JValue::Null);
        let existing = object_prop_get(&lock(state), handle, "capability_item").as_ref().and_then(|h| lock(state).maps.get(&h.0).and_then(|m| m.get("item_capability")).copied());
        if let Some(value) = existing { return Ok(Some(value)); }
        let cap_handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let mut st = lock(state);
        st.object_props.entry(cap_handle.0).or_default().insert("capability".to_owned(), capability);
        st.object_props.entry(cap_handle.0).or_default().insert("item_stack".to_owned(), JValue::Ref(handle));
        let map_handle = rt.heap.alloc_instance(crate::heap::CLASS_HASH_MAP, 0);
        let mut m = HashMap::new();
        m.insert("item_capability".to_owned(), JValue::Ref(cap_handle));
        st.maps.insert(map_handle.0, m);
        st.object_props.entry(handle.0).or_default().insert("capability_item".to_owned(), JValue::Ref(map_handle));
        Ok(Some(JValue::Ref(cap_handle)))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "getCapability", "(Lnet/neoforged/neoforge/capabilities/ItemCapability;Ljava/lang/Object;)Ljava/lang/Object;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let capability = args.get(1).copied().unwrap_or(JValue::Null);
        let context = args.get(2).copied().unwrap_or(JValue::Null);
        let cap_handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let mut st = lock(state);
        let props = st.object_props.entry(cap_handle.0).or_default();
        props.insert("capability".to_owned(), capability);
        props.insert("context".to_owned(), context);
        props.insert("item_stack".to_owned(), JValue::Ref(handle));
        Ok(Some(JValue::Ref(cap_handle)))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "getDamageValue", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(JValue::I32(lock(state).item_damage.get(&handle.0).copied().unwrap_or(0))))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "setDamageValue", "(I)V", |state, _, args| {
        let handle = recv_handle(args)?;
        lock(state).item_damage.insert(handle.0, i32_arg(args, 1)?);
        Ok(None)
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "save", "(Lnet/minecraft/core/HolderLookup$Provider;)Lnet/minecraft/nbt/Tag;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        let tag = nbt_tag_from_stack(rt, &mut st, JValue::Ref(handle));
        Ok(Some(tag))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "save", "(Lnet/minecraft/core/HolderLookup$Provider;Lnet/minecraft/nbt/Tag;)Lnet/minecraft/nbt/Tag;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = args.get(2).and_then(|v| v.as_ref());
        let mut st = lock(state);
        let source = nbt_tag_from_stack(rt, &mut st, JValue::Ref(handle));
        if let Some(existing) = existing {
            let mut source_map = match st.nbt_tags.get(&source.as_ref().map_or(0, |h| h.0)).cloned() { Some(NbtTag::Compound(m)) => m, _ => HashMap::new() };
            if let Some(NbtTag::Compound(target)) = st.nbt_tags.get_mut(&existing.0) {
                for (key, value) in source_map.drain() {
                    target.insert(key, value);
                }
            }
            return Ok(Some(JValue::Ref(existing)));
        }
        Ok(Some(source))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "saveOptional", "(Lnet/minecraft/core/HolderLookup$Provider;)Lnet/minecraft/nbt/Tag;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        let tag = nbt_tag_from_stack(rt, &mut st, JValue::Ref(handle));
        Ok(Some(tag))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "parseOptional", "(Lnet/minecraft/core/HolderLookup$Provider;Lnet/minecraft/nbt/CompoundTag;)Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
        let tag = args.get(2).and_then(|v| v.as_ref());
        let (item, count) = tag.and_then(|h| {
            let st = lock(state);
            match st.nbt_tags.get(&h.0) {
                Some(NbtTag::Compound(map)) => {
                    let count = map.get("count").and_then(|v| v.as_ref()).and_then(|ch| st.nbt_tags.get(&ch.0)).and_then(|t| match t { NbtTag::Int(v) => Some(*v), NbtTag::Byte(v) => Some(i32::from(*v)), _ => None }).unwrap_or(1);
                    Some((JValue::Null, count))
                }
                _ => None,
            }
        }).unwrap_or((JValue::Null, 0));
        let mut st = lock(state);
        Ok(Some(alloc_item_stack_with(rt, &mut st, item, count)))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "split", "(I)Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let amount = i32_arg(args, 1)?.max(0);
        let mut st = lock(state);
        let current = st.item_stacks.get(&handle.0).copied().unwrap_or(0);
        let take = amount.min(current);
        st.item_stacks.insert(handle.0, current - take);
        if let Some(crate_count) = st.item_stacks.get_mut(&handle.0) { let _ = crate_count; }
        let item = st.item_ids.get(&handle.0).copied().unwrap_or(JValue::Null);
        Ok(Some(alloc_item_stack_with(rt, &mut st, item, take)))
    });
    // Level / LevelReader / ServerLevel / ClientLevel extras
    reg(loader, state, count, "net/minecraft/world/level/Level", "getCapability", "(Lnet/neoforged/neoforge/capabilities/BlockCapability;Lnet/minecraft/core/BlockPos;Ljava/lang/Object;)Ljava/lang/Object;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let cap = args.get(1).copied().unwrap_or(JValue::Null);
        let pos = args.get(2).copied().unwrap_or(JValue::Null);
        let _context = args.get(3).copied().unwrap_or(JValue::Null);
        let cap_handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let mut st = lock(state);
        let props = st.object_props.entry(cap_handle.0).or_default();
        props.insert("capability".to_owned(), cap);
        props.insert("pos".to_owned(), pos);
        props.insert("level".to_owned(), JValue::Ref(handle));
        Ok(Some(JValue::Ref(cap_handle)))
    });
    reg(loader, state, count, "net/minecraft/world/level/Level", "dimension", "()Lnet/minecraft/resources/ResourceKey;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "dimension");
        if !is_null_value(existing) {
            return Ok(Some(existing));
        }
        let mut st = lock(state);
        let key = alloc_resource_key(rt, &mut st, "minecraft:dimension".to_owned(), "minecraft".to_owned(), "overworld".to_owned());
        set_object_prop(&mut st, handle, "dimension", key);
        Ok(Some(key))
    });
    reg(loader, state, count, "net/minecraft/world/level/Level", "getChunkAt", "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/chunk/LevelChunk;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let pos = args.get(1).copied().unwrap_or(JValue::Null);
        let existing = object_prop_get(&lock(state), handle, "chunk");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let chunk = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let mut st = lock(state);
        let props = st.object_props.entry(chunk.0).or_default();
        props.insert("level".to_owned(), JValue::Ref(handle));
        props.insert("pos".to_owned(), pos);
        st.object_props.entry(handle.0).or_default().insert("chunk".to_owned(), JValue::Ref(chunk));
        Ok(Some(JValue::Ref(chunk)))
    });
    reg(loader, state, count, "net/minecraft/world/level/Level", "getChunkSource", "()Lnet/minecraft/world/level/chunk/ChunkSource;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "chunk_source");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let source = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        set_object_prop(&mut lock(state), handle, "chunk_source", JValue::Ref(source));
        Ok(Some(JValue::Ref(source)))
    });
    reg(loader, state, count, "net/minecraft/world/level/Level", "getFluidState", "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/material/FluidState;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let pos = args.get(1).copied().unwrap_or(JValue::Null);
        let fluid_state = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STATE, 0);
        let mut st = lock(state);
        let props = st.object_props.entry(fluid_state.0).or_default();
        props.insert("level".to_owned(), JValue::Ref(handle));
        props.insert("pos".to_owned(), pos);
        props.insert("amount".to_owned(), JValue::I32(0));
        Ok(Some(JValue::Ref(fluid_state)))
    });
    reg(loader, state, count, "net/minecraft/world/level/Level", "invalidateCapabilities", "(Lnet/minecraft/core/BlockPos;)V", |state, _rt, args| {
        let handle = recv_handle(args)?;
        let pos = args.get(1).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let entry = st.object_props.entry(handle.0).or_default();
        entry.insert("last_invalidated".to_owned(), pos);
        Ok(None)
    });
    for owner in ["net/minecraft/world/level/Level", "net/minecraft/server/level/ServerLevel"] {
        reg(loader, state, count, owner, "playSound", "(Lnet/minecraft/world/entity/player/Player;DDDLnet/minecraft/sounds/SoundEvent;Lnet/minecraft/sounds/SoundSource;FF)V", |state, _, args| {
            let handle = recv_handle(args)?;
            let sound = args.get(5).copied().unwrap_or(JValue::Null);
            let source = args.get(6).copied().unwrap_or(JValue::Null);
            let volume = args.get(7).and_then(|value| value.as_f64()).unwrap_or(0.0);
            let pitch = args.get(8).and_then(|value| value.as_f64()).unwrap_or(0.0);
            let x = args.get(2).and_then(|value| value.as_f64()).unwrap_or(0.0);
            let y = args.get(3).and_then(|value| value.as_f64()).unwrap_or(0.0);
            let z = args.get(4).and_then(|value| value.as_f64()).unwrap_or(0.0);
            let mut st = lock(state);
            let props = st.object_props.entry(handle.0).or_default();
            let count = props.get("sound_count").and_then(|value| value.as_i32()).unwrap_or(0) + 1;
            props.insert("last_sound".to_owned(), sound);
            props.insert("last_sound_source".to_owned(), source);
            props.insert("last_sound_volume".to_owned(), JValue::F64(volume));
            props.insert("last_sound_pitch".to_owned(), JValue::F64(pitch));
            props.insert("last_sound_x".to_owned(), JValue::F64(x));
            props.insert("last_sound_y".to_owned(), JValue::F64(y));
            props.insert("last_sound_z".to_owned(), JValue::F64(z));
            props.insert("sound_count".to_owned(), JValue::I32(count));
            Ok(None)
        });
        reg(loader, state, count, owner, "playSound", "(Lnet/minecraft/world/entity/player/Player;Lnet/minecraft/core/BlockPos;Lnet/minecraft/sounds/SoundEvent;Lnet/minecraft/sounds/SoundSource;FF)V", |state, rt, args| {
            let handle = recv_handle(args)?;
            let pos = args.get(2).copied().unwrap_or(JValue::Null);
            let sound = args.get(3).copied().unwrap_or(JValue::Null);
            let source = args.get(4).copied().unwrap_or(JValue::Null);
            let volume = args.get(5).and_then(|value| value.as_f64()).unwrap_or(0.0);
            let pitch = args.get(6).and_then(|value| value.as_f64()).unwrap_or(0.0);
            let coords = pos.as_ref().and_then(|pos_handle| {
                let st = lock(state);
                pos_of(rt, &st, pos_handle)
            });
            let mut st = lock(state);
            let props = st.object_props.entry(handle.0).or_default();
            let count = props.get("sound_count").and_then(|value| value.as_i32()).unwrap_or(0) + 1;
            props.insert("last_sound".to_owned(), sound);
            props.insert("last_sound_source".to_owned(), source);
            props.insert("last_sound_volume".to_owned(), JValue::F64(volume));
            props.insert("last_sound_pitch".to_owned(), JValue::F64(pitch));
            props.insert("last_sound_pos".to_owned(), pos);
            if let Some((x, y, z)) = coords {
                props.insert("last_sound_x".to_owned(), JValue::F64(f64::from(x)));
                props.insert("last_sound_y".to_owned(), JValue::F64(f64::from(y)));
                props.insert("last_sound_z".to_owned(), JValue::F64(f64::from(z)));
            }
            props.insert("sound_count".to_owned(), JValue::I32(count));
            Ok(None)
        });
        reg(loader, state, count, owner, "addFreshEntity", "(Lnet/minecraft/world/entity/Entity;)Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let entity = args.get(1).copied().unwrap_or(JValue::Null);
            if is_null_value(entity) {
                return Ok(Some(JValue::I32(0)));
            }
            let mut st = lock(state);
            st.levels.entry(handle.0).or_default().entities.push(entity);
            let props = st.object_props.entry(handle.0).or_default();
            props.insert("last_entity".to_owned(), entity);
            let count = props.get("entity_count").and_then(|value| value.as_i32()).unwrap_or(0) + 1;
            props.insert("entity_count".to_owned(), JValue::I32(count));
            Ok(Some(JValue::I32(1)))
        });
        reg(loader, state, count, owner, "addParticle", "(Lnet/minecraft/core/particles/ParticleOptions;DDDDDD)V", |state, _, args| {
            let handle = recv_handle(args)?;
            let particle = args.get(1).copied().unwrap_or(JValue::Null);
            let mut st = lock(state);
            let props = st.object_props.entry(handle.0).or_default();
            props.insert("last_particle".to_owned(), particle);
            let count = props.get("particle_count").and_then(|value| value.as_i32()).unwrap_or(0) + 1;
            props.insert("particle_count".to_owned(), JValue::I32(count));
            for (index, key) in [(2_usize, "last_particle_x"), (3, "last_particle_y"), (4, "last_particle_z")] {
                if let Some(value) = args.get(index).and_then(|value| value.as_f64()) {
                    props.insert(key.to_owned(), JValue::F64(value));
                }
            }
            Ok(None)
        });
        reg(loader, state, count, owner, "sendBlockUpdated", "(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/world/level/block/state/BlockState;I)V", |state, rt, args| {
            let handle = recv_handle(args)?;
            let pos_handle = args.get(1).and_then(|value| value.as_ref()).ok_or_else(|| "Level.sendBlockUpdated pos missing".to_owned())?;
            let block_state = args.get(3).copied().unwrap_or(JValue::Null);
            let flags = args.get(4).and_then(|value| value.as_i32()).unwrap_or(0);
            let mut st = lock(state);
            let coords = pos_of(rt, &st, pos_handle).ok_or_else(|| "Level.sendBlockUpdated pos not BlockPos".to_owned())?;
            let level = st.levels.entry(handle.0).or_default();
            level.blocks.insert(coords, block_state);
            let props = st.object_props.entry(handle.0).or_default();
            props.insert("last_block_update_state".to_owned(), block_state);
            props.insert("last_block_update_flags".to_owned(), JValue::I32(flags));
            Ok(None)
        });
        reg(loader, state, count, owner, "getDayTime", "()J", |state, _, args| {
            let handle = recv_handle(args)?;
            let st = lock(state);
            let day_time = st.levels.get(&handle.0).map_or(0, |level| level.day_time);
            Ok(Some(JValue::I64(day_time)))
        });
        reg(loader, state, count, owner, "setDayTime", "(J)V", |state, _, args| {
            let handle = recv_handle(args)?;
            let day_time = i64_arg(args, 1)?;
            let mut st = lock(state);
            st.levels.entry(handle.0).or_default().day_time = day_time;
            Ok(None)
        });
    }
    for (method, desc) in [
        ("sendParticles", "(Lnet/minecraft/core/particles/ParticleOptions;DDDIDDDD)I"),
        ("sendParticles", "(Lnet/minecraft/core/particles/ParticleOptions;DDDIDDDDDZ)I"),
        ("sendParticles", "(Lnet/minecraft/core/particles/ParticleOptions;DDDIDDDD)Z"),
        ("sendParticles", "(Lnet/minecraft/core/particles/ParticleOptions;DDDIDDDDDZ)Z"),
        ("sendParticles", "(Lnet/minecraft/server/level/ServerPlayer;Lnet/minecraft/core/particles/ParticleOptions;ZDDDIDDDD)I"),
        ("sendParticles", "(Lnet/minecraft/server/level/ServerPlayer;Lnet/minecraft/core/particles/ParticleOptions;ZDDDIDDDD)Z"),
    ] {
        reg(loader, state, count, "net/minecraft/server/level/ServerLevel", method, desc, |state, _, args| {
            let handle = recv_handle(args)?;
            let particle = args.get(1).filter(|value| value.as_ref().is_some_and(|h| !h.is_null())).copied()
                .or_else(|| args.get(2).copied())
                .unwrap_or(JValue::Null);
            let mut st = lock(state);
            let props = st.object_props.entry(handle.0).or_default();
            props.insert("last_particle".to_owned(), particle);
            let count = props.get("particle_count").and_then(|value| value.as_i32()).unwrap_or(0) + 1;
            props.insert("particle_count".to_owned(), JValue::I32(count));
            Ok(Some(JValue::I32(1)))
        });
    }
    reg(loader, state, count, "net/minecraft/server/level/ServerLevel", "isClientSide", "()Z", |_, _, _| Ok(Some(JValue::I32(0))));
    reg(loader, state, count, "net/minecraft/client/multiplayer/ClientLevel", "getGameTime", "()J", |state, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(JValue::I64(lock(state).levels.get(&handle.0).map_or(0, |l| l.game_time))))
    });
    reg(loader, state, count, "net/minecraft/client/multiplayer/ClientLevel", "isAreaLoaded", "(Lnet/minecraft/core/BlockPos;I)Z", |_, _, _| Ok(Some(JValue::I32(1))));
    reg(loader, state, count, "net/minecraft/client/multiplayer/ClientLevel", "registryAccess", "()Lnet/minecraft/core/RegistryAccess;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "registry_access");
        if !is_null_value(existing) {
            return Ok(Some(existing));
        }
        let mut st = lock(state);
        let obj = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        st.object_props.entry(obj.0).or_default().insert("level".to_owned(), JValue::Ref(handle));
        set_object_prop(&mut st, handle, "registry_access", JValue::Ref(obj));
        Ok(Some(JValue::Ref(obj)))
    });
    reg(loader, state, count, "net/minecraft/server/level/ServerLevel", "getGameTime", "()J", |state, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(JValue::I64(lock(state).levels.get(&handle.0).map_or(0, |l| l.game_time))))
    });
    // Player / Inventory / Container / Slot / Menu
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "getInventory", "()Lnet/minecraft/world/entity/player/Inventory;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "inventory");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let inv_handle = rt.heap.alloc_instance(SHIM_CLASS_CONTAINER, 0);
        let mut st = lock(state);
        let slots = vec![empty_item_stack(rt, &mut st); 36];
        st.containers.insert(inv_handle.0, slots);
        st.object_props.entry(handle.0).or_default().insert("inventory".to_owned(), JValue::Ref(inv_handle));
        Ok(Some(JValue::Ref(inv_handle)))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "getAbilities", "()Lnet/minecraft/world/entity/player/Abilities;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "abilities");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let abilities = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let mut st = lock(state);
        st.object_props.entry(abilities.0).or_default();
        st.object_props.entry(handle.0).or_default().insert("abilities".to_owned(), JValue::Ref(abilities));
        Ok(Some(JValue::Ref(abilities)))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "getUUID", "()Ljava/util/UUID;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "uuid");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let mut st = lock(state);
        let (msb, lsb) = next_uuid_bits(&mut st);
        let uuid = alloc_uuid(rt, &mut st, msb, lsb);
        st.object_props.entry(handle.0).or_default().insert("uuid".to_owned(), uuid);
        Ok(Some(uuid))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "setItemInHand", "(Lnet/minecraft/world/InteractionHand;Lnet/minecraft/world/item/ItemStack;)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let hand = args.get(1).and_then(|v| v.as_ref()).map(|h| lock(state).enums.get(&h.0).map(|e| e.0.clone()).unwrap_or_else(|| "MAIN_HAND".to_owned())).unwrap_or_else(|| "MAIN_HAND".to_owned());
        let stack = args.get(2).copied().unwrap_or(JValue::Null);
        lock(state).object_props.entry(handle.0).or_default().insert(format!("hand:{hand}"), stack);
        Ok(None)
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "displayClientMessage", "(Lnet/minecraft/network/chat/Component;Z)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let message = args.get(1).copied().unwrap_or(JValue::Null);
        let action_bar = bool_arg(args, 2);
        lock(state).object_props.entry(handle.0).or_default().insert(if action_bar { "action_bar_message".to_owned() } else { "chat_message".to_owned() }, message);
        Ok(None)
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "getEntityData", "()Lnet/minecraft/network/syncher/SynchedEntityData;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "entity_data");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let data = rt.heap.alloc_instance(SHIM_CLASS_SYNCED_DATA, 0);
        let mut st = lock(state);
        st.object_props.entry(data.0).or_default().insert("player".to_owned(), JValue::Ref(handle));
        st.entity_data.entry(data.0).or_default().insert("player".to_owned(), JValue::Ref(handle));
        st.object_props.entry(handle.0).or_default().insert("entity_data".to_owned(), JValue::Ref(data));
        Ok(Some(JValue::Ref(data)))
    });
    for (method, desc, value) in [
        ("getLuck", "()F", JValue::F64(0.0)),
        ("isShiftKeyDown", "()Z", JValue::I32(0)),
    ] {
        reg(loader, state, count, "net/minecraft/world/entity/player/Player", method, desc, move |state, _, args| {
            let handle = recv_handle(args)?;
            let stored = object_prop_get(&lock(state), handle, method);
            Ok(Some(if is_null_value(stored) { value } else { stored }))
        });
    }
    for owner in [
        "net/minecraft/world/entity/Entity",
        "net/minecraft/world/entity/player/Player",
        "net/minecraft/world/entity/LivingEntity",
        "net/minecraft/server/level/ServerPlayer",
        "net/minecraft/world/entity/item/ItemEntity",
    ] {
        for (method, axis) in [("getX", "x"), ("getY", "y"), ("getZ", "z")] {
            reg(loader, state, count, owner, method, "()D", move |state, _, args| {
                let handle = recv_handle(args)?;
                let value = entity_coord(&lock(state), handle, axis);
                Ok(Some(JValue::F64(value)))
            });
        }
    }
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "position", "()Lnet/minecraft/world/phys/Vec3;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        let x = entity_coord(&st, handle, "x");
        let y = entity_coord(&st, handle, "y");
        let z = entity_coord(&st, handle, "z");
        drop(st);
        let pos = rt.heap.alloc_instance(SHIM_CLASS_VEC3, 0);
        lock(state).vec3s.insert(pos.0, (x, y, z));
        Ok(Some(JValue::Ref(pos)))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "getName", "()Lnet/minecraft/network/chat/Component;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let name = object_prop_get(&lock(state), handle, "name_component");
        if !is_null_value(name) { return Ok(Some(name)); }
        let mut st = lock(state);
        let component = alloc_component(rt, "Player".to_owned(), &mut st);
        st.object_props.entry(handle.0).or_default().insert("name_component".to_owned(), component);
        Ok(Some(component))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "getGameProfile", "()Lcom/mojang/authlib/GameProfile;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "profile");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let profile = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let st_lock = lock(state);
        let uuid = st_lock.object_props.get(&handle.0).and_then(|p| p.get("uuid")).copied().unwrap_or(JValue::Null);
        drop(st_lock);
        let mut st = lock(state);
        let props = st.object_props.entry(profile.0).or_default();
        props.insert("uuid".to_owned(), uuid);
        props.insert("name".to_owned(), JValue::Ref(rt.heap.alloc_string("Player".to_owned())));
        st.object_props.entry(handle.0).or_default().insert("profile".to_owned(), JValue::Ref(profile));
        Ok(Some(JValue::Ref(profile)))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "getMainHandItem", "()Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let stack = object_prop_get(&lock(state), handle, "hand:MAIN_HAND");
        if !is_null_value(stack) { return Ok(Some(stack)); }
        let mut st = lock(state);
        Ok(Some(empty_item_stack(rt, &mut st)))
    });
    // ---- Pack #4: NeoForge fluids / energy / capabilities / network / config / events ----
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "<init>", "(Lnet/minecraft/world/level/material/Fluid;I)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let fluid = args.get(1).copied().unwrap_or(JValue::Null);
        let amount = i32_arg(args, 2)?.max(0);
        lock(state).fluid_stacks.insert(handle.0, (fluid, amount));
        Ok(None)
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "<init>", "(Lnet/minecraft/world/level/material/Fluid;ILnet/minecraft/core/component/DataComponentPatch;)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let fluid = args.get(1).copied().unwrap_or(JValue::Null);
        let amount = i32_arg(args, 2)?.max(0);
        let patch = args.get(3).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        st.fluid_stacks.insert(handle.0, (fluid, amount));
        st.object_props.entry(handle.0).or_default().insert("components_patch".to_owned(), patch);
        Ok(None)
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "getFluid", "()Lnet/minecraft/world/level/material/Fluid;", |state, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(lock(state).fluid_stacks.get(&handle.0).map_or(JValue::Null, |fs| fs.0)))
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "getAmount", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(JValue::I32(lock(state).fluid_stacks.get(&handle.0).map_or(0, |fs| fs.1))))
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "setAmount", "(I)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let amount = i32_arg(args, 1)?.max(0);
        if let Some(fs) = lock(state).fluid_stacks.get_mut(&handle.0) { fs.1 = amount; }
        Ok(None)
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "isEmpty", "()Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let empty = lock(state).fluid_stacks.get(&handle.0).is_none_or(|fs| fs.1 <= 0 || is_null_value(fs.0));
        Ok(Some(JValue::I32(i32::from(empty))))
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "copy", "()Lnet/neoforged/neoforge/fluids/FluidStack;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let (fluid, amount) = lock(state).fluid_stacks.get(&handle.0).copied().unwrap_or((JValue::Null, 0));
        let out = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
        let mut st = lock(state);
        st.fluid_stacks.insert(out.0, (fluid, amount));
        let patch = st.object_props.get(&handle.0).and_then(|p| p.get("components_patch")).copied();
        if let Some(patch) = patch { st.object_props.entry(out.0).or_default().insert("components_patch".to_owned(), patch); }
        Ok(Some(JValue::Ref(out)))
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "grow", "(I)Lnet/neoforged/neoforge/fluids/FluidStack;", |state, _, args| {
        let handle = recv_handle(args)?;
        let delta = i32_arg(args, 1)?;
        if let Some(fs) = lock(state).fluid_stacks.get_mut(&handle.0) { fs.1 = (fs.1 + delta).max(0); }
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "shrink", "(I)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let delta = i32_arg(args, 1)?;
        if let Some(fs) = lock(state).fluid_stacks.get_mut(&handle.0) { fs.1 = (fs.1 - delta).max(0); }
        Ok(None)
    });
    for (method, desc) in [
        ("is", "(Lnet/minecraft/world/level/material/Fluid;)Z"),
        ("is", "(Lnet/minecraft/tags/TagKey;)Z"),
    ] {
        reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", method, desc, move |state, _, args| {
            let handle = recv_handle(args)?;
            let other = args.get(1).copied().unwrap_or(JValue::Null);
            let st = lock(state);
            let fluid = st.fluid_stacks.get(&handle.0).map_or(JValue::Null, |fs| fs.0);
            let matches = if desc.contains("TagKey") {
                false
            } else {
                other.as_ref().is_some_and(|h| fluid.as_ref() == Some(h))
            };
            Ok(Some(JValue::I32(i32::from(matches))))
        });
    }
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "isSameFluid", "(Lnet/neoforged/neoforge/fluids/FluidStack;)Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let other = args.get(1).and_then(|v| v.as_ref());
        let st = lock(state);
        let lhs = st.fluid_stacks.get(&handle.0).map(|fs| fs.0);
        let rhs = other.and_then(|h| st.fluid_stacks.get(&h.0).map(|fs| fs.0));
        Ok(Some(JValue::I32(i32::from(lhs.is_some() && lhs == rhs))))
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "isSameFluidSameComponents", "(Lnet/neoforged/neoforge/fluids/FluidStack;Lnet/neoforged/neoforge/fluids/FluidStack;)Z", |state, _, args| {
        let lhs = args.first().and_then(|v| v.as_ref());
        let rhs = args.get(1).and_then(|v| v.as_ref());
        let st = lock(state);
        let same = lhs.and_then(|h| st.fluid_stacks.get(&h.0).map(|fs| fs.0)) == rhs.and_then(|h| st.fluid_stacks.get(&h.0).map(|fs| fs.0));
        Ok(Some(JValue::I32(i32::from(same && lhs.is_some()))))
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "getComponentsPatch", "()Lnet/minecraft/core/component/DataComponentPatch;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "components_patch");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let patch = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let mut st = lock(state);
        st.maps.insert(patch.0, HashMap::new());
        st.object_props.entry(handle.0).or_default().insert("components_patch".to_owned(), JValue::Ref(patch));
        Ok(Some(JValue::Ref(patch)))
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "getHoverName", "()Lnet/minecraft/network/chat/Component;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let fluid = lock(state).fluid_stacks.get(&handle.0).map_or(JValue::Null, |fs| fs.0);
        let mut st = lock(state);
        Ok(Some(alloc_component(rt, format!("fluid#{}", fluid.as_ref().map_or(0, |h| h.0)), &mut st)))
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "equals", "(Ljava/lang/Object;)Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let other = args.get(1).and_then(|v| v.as_ref());
        let st = lock(state);
        let lhs = st.fluid_stacks.get(&handle.0).map(|fs| (fs.0, fs.1));
        let rhs = other.and_then(|h| st.fluid_stacks.get(&h.0).map(|fs| (fs.0, fs.1)));
        Ok(Some(JValue::I32(i32::from(lhs.is_some() && lhs == rhs))))
    });
    // Fluid handler / FluidTank
    for owner in [
        "net/neoforged/neoforge/fluids/FluidTank",
        "net/neoforged/neoforge/fluids/capability/IFluidHandler",
    ] {
        reg(loader, state, count, owner, "<init>", "(I)V", |state, rt, args| {
            let handle = recv_handle(args)?;
            let capacity = i32_arg(args, 1)?.max(0);
            let fluid = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
            lock(state).fluid_stacks.insert(fluid.0, (JValue::Null, 0));
            lock(state).fluid_handlers.insert(handle.0, vec![(JValue::Ref(fluid), 0, capacity)]);
            Ok(None)
        });
        reg(loader, state, count, owner, "getTanks", "()I", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(JValue::I32(lock(state).fluid_handlers.get(&handle.0).map_or(0, |t| t.len() as i32))))
        });
        reg(loader, state, count, owner, "getFluidInTank", "(I)Lnet/neoforged/neoforge/fluids/FluidStack;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let index = i32_arg(args, 1)?.max(0) as usize;
            let tank = lock(state).fluid_handlers.get(&handle.0).and_then(|t| t.get(index)).cloned();
            let Some((fluid_stack_handle, amount, _capacity)) = tank else {
                let mut st = lock(state);
                let out = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
                st.fluid_stacks.insert(out.0, (JValue::Null, 0));
                return Ok(Some(JValue::Ref(out)));
            };
            let fluid = fluid_stack_handle.as_ref().and_then(|h| lock(state).fluid_stacks.get(&h.0).map(|fs| fs.0)).unwrap_or(JValue::Null);
            let out = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
            lock(state).fluid_stacks.insert(out.0, (fluid, amount));
            Ok(Some(JValue::Ref(out)))
        });
        reg(loader, state, count, owner, "getTankCapacity", "(I)I", |state, _, args| {
            let handle = recv_handle(args)?;
            let index = i32_arg(args, 1)?.max(0) as usize;
            Ok(Some(JValue::I32(lock(state).fluid_handlers.get(&handle.0).and_then(|t| t.get(index)).map_or(0, |t| t.2))))
        });
        reg_ctx(loader, state, count, owner, "fill", "(Lnet/neoforged/neoforge/fluids/FluidStack;Lnet/neoforged/neoforge/fluids/capability/IFluidHandler$FluidAction;)I", |_, state, rt, args| {
            let handle = recv_handle(args)?;
            let stack = args.get(1).and_then(|v| v.as_ref());
            let action = args.get(2).and_then(|v| v.as_ref());
            let (incoming_fluid, incoming_amount) = stack.and_then(|h| lock(state).fluid_stacks.get(&h.0).copied()).unwrap_or((JValue::Null, 0));
            let simulate = action_name(state, action).contains("SIMULATE");
            let (mut tanks, fluids) = {
                let st = lock(state);
                let tanks = st.fluid_handlers.get(&handle.0).cloned().unwrap_or_default();
                (tanks, st.fluid_stacks.clone())
            };
            if tanks.is_empty() {
                let fluid_stack = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
                let mut st = lock(state);
                st.fluid_stacks.insert(fluid_stack.0, (JValue::Null, 0));
                tanks.push((JValue::Ref(fluid_stack), 0, 0));
            }
            let mut accepted = 0_i32;
            for (fluid_handle, amount, capacity) in tanks.iter_mut() {
                let fluid = fluid_handle.as_ref().and_then(|h| fluids.get(&h.0).map(|fs| fs.0)).unwrap_or(JValue::Null);
                let matches = (is_null_value(fluid) || fluid.as_ref() == incoming_fluid.as_ref()) && *amount < *capacity;
                if matches {
                    accepted = incoming_amount.max(0).min((*capacity - *amount).max(0));
                    if !simulate && accepted > 0 {
                        *amount += accepted;
                        if let Some(h) = fluid_handle.as_ref()
                            && let Some(fs) = fluids.get(&h.0) {
                                let _ = fs;
                            }
                    }
                    break;
                }
            }
            let mut st = lock(state);
            if !simulate && accepted > 0 {
                for (index, (fluid_handle, amount, _capacity)) in tanks.iter().enumerate() {
                    if let Some(h) = fluid_handle.as_ref()
                        && let Some(fs) = st.fluid_stacks.get_mut(&h.0)
                            && (fs.1 != *amount || *amount > 0) {
                                fs.0 = incoming_fluid;
                                fs.1 = *amount;
                            }
                    let _ = index;
                }
            }
            st.fluid_handlers.insert(handle.0, tanks);
            Ok(Some(JValue::I32(accepted)))
        });
        reg_ctx(loader, state, count, owner, "drain", "(Lnet/neoforged/neoforge/fluids/FluidStack;Lnet/neoforged/neoforge/fluids/capability/IFluidHandler$FluidAction;)Lnet/neoforged/neoforge/fluids/FluidStack;", |_, state, rt, args| {
            let handle = recv_handle(args)?;
            let requested = args.get(1).and_then(|v| v.as_ref()).and_then(|h| lock(state).fluid_stacks.get(&h.0).map(|fs| fs.1)).unwrap_or(0);
            let action = args.get(2).and_then(|v| v.as_ref());
            let simulate = action_name(state, action).contains("SIMULATE");
            let mut drained = (JValue::Null, 0);
            {
                let mut st = lock(state);
                let mut tanks = st.fluid_handlers.get(&handle.0).cloned().unwrap_or_default();
                if let Some((fluid_handle, amount, _capacity)) = tanks.first_mut() {
                    let take = requested.max(0).min(*amount);
                    let fluid = fluid_handle.as_ref().and_then(|h| st.fluid_stacks.get(&h.0).map(|fs| fs.0)).unwrap_or(JValue::Null);
                    if !simulate {
                        *amount -= take;
                        if let Some(h) = fluid_handle.as_ref()
                            && let Some(fs) = st.fluid_stacks.get_mut(&h.0) { fs.1 = *amount; }
                    }
                    drained = (fluid, take);
                }
                st.fluid_handlers.insert(handle.0, tanks);
            }
            let out = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
            lock(state).fluid_stacks.insert(out.0, drained);
            Ok(Some(JValue::Ref(out)))
        });
        reg_ctx(loader, state, count, owner, "drain", "(ILnet/neoforged/neoforge/fluids/capability/IFluidHandler$FluidAction;)Lnet/neoforged/neoforge/fluids/FluidStack;", |_, state, rt, args| {
            let handle = recv_handle(args)?;
            let requested = i32_arg(args, 1)?.max(0);
            let action = args.get(2).and_then(|v| v.as_ref());
            let simulate = action_name(state, action).contains("SIMULATE");
            let mut drained = (JValue::Null, 0);
            {
                let mut st = lock(state);
                let mut tanks = st.fluid_handlers.get(&handle.0).cloned().unwrap_or_default();
                if let Some((fluid_handle, amount, _capacity)) = tanks.first_mut() {
                    let take = requested.min(*amount);
                    let fluid = fluid_handle.as_ref().and_then(|h| st.fluid_stacks.get(&h.0).map(|fs| fs.0)).unwrap_or(JValue::Null);
                    if !simulate {
                        *amount -= take;
                        if let Some(h) = fluid_handle.as_ref()
                            && let Some(fs) = st.fluid_stacks.get_mut(&h.0) { fs.1 = *amount; }
                    }
                    drained = (fluid, take);
                }
                st.fluid_handlers.insert(handle.0, tanks);
            }
            let out = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
            lock(state).fluid_stacks.insert(out.0, drained);
            Ok(Some(JValue::Ref(out)))
        });
        reg(loader, state, count, owner, "isFluidValid", "(ILnet/neoforged/neoforge/fluids/FluidStack;)Z", |_, _, _| Ok(Some(JValue::I32(1))));
    }
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidActionResult", "success", "(Lnet/minecraft/world/item/ItemStack;)Lnet/neoforged/neoforge/fluids/FluidActionResult;", |state, rt, args| {
        let result = args.first().copied().unwrap_or(JValue::Null);
        let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let mut st = lock(state);
        let props = st.object_props.entry(handle.0).or_default();
        props.insert("success".to_owned(), JValue::I32(1));
        props.insert("result".to_owned(), result);
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidActionResult", "isSuccess", "()Z", |state, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(JValue::I32(i32::from(object_prop_int(&lock(state), handle, "success", 0) != 0))))
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidActionResult", "getResult", "()Lnet/minecraft/world/item/ItemStack;", |state, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(object_prop_get(&lock(state), handle, "result")))
    });
    // EnergyStorage / IEnergyStorage
    for owner in [
        "net/neoforged/neoforge/energy/EnergyStorage",
        "net/neoforged/neoforge/energy/IEnergyStorage",
    ] {
        for (desc, arity) in [("(I)V", 1_usize), ("(II)V", 2), ("(III)V", 3), ("(IIII)V", 4)] {
            reg(loader, state, count, owner, "<init>", desc, move |state, _, args| {
                let handle = recv_handle(args)?;
                let capacity = i32_arg(args, 1)?.max(0);
                let max_receive = if arity >= 2 { i32_arg(args, 2)? } else { capacity };
                let max_extract = if arity >= 3 { i32_arg(args, 3)? } else { capacity };
                let energy = if arity >= 4 { i32_arg(args, 4)? } else { 0 };
                let mut st = lock(state);
                st.energy.insert(handle.0, EnergyData {
                    energy: energy.min(capacity),
                    capacity,
                    max_receive,
                    max_extract,
                    can_receive: true,
                    can_extract: true,
                });
                Ok(None)
            });
        }
        reg(loader, state, count, owner, "receiveEnergy", "(IZ)I", |state, _, args| {
            let handle = recv_handle(args)?;
            let amount = i32_arg(args, 1)?.max(0);
            let simulate = bool_arg(args, 2);
            let mut st = lock(state);
            let data = st.energy.entry(handle.0).or_default();
            let accepted = if data.can_receive { amount.min(data.max_receive.min((data.capacity - data.energy).max(0))).max(0) } else { 0 };
            if !simulate { data.energy += accepted; }
            Ok(Some(JValue::I32(accepted)))
        });
        reg(loader, state, count, owner, "extractEnergy", "(IZ)I", |state, _, args| {
            let handle = recv_handle(args)?;
            let amount = i32_arg(args, 1)?.max(0);
            let simulate = bool_arg(args, 2);
            let mut st = lock(state);
            let data = st.energy.entry(handle.0).or_default();
            let extracted = if data.can_extract { amount.min(data.max_extract).min(data.energy).max(0) } else { 0 };
            if !simulate { data.energy -= extracted; }
            Ok(Some(JValue::I32(extracted)))
        });
        reg(loader, state, count, owner, "getEnergyStored", "()I", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(JValue::I32(lock(state).energy.get(&handle.0).map_or(0, |e| e.energy))))
        });
        reg(loader, state, count, owner, "getMaxEnergyStored", "()I", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(JValue::I32(lock(state).energy.get(&handle.0).map_or(0, |e| e.capacity))))
        });
        reg(loader, state, count, owner, "canExtract", "()Z", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(JValue::I32(i32::from(lock(state).energy.get(&handle.0).is_some_and(|e| e.can_extract)))))
        });
        reg(loader, state, count, owner, "canReceive", "()Z", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(JValue::I32(i32::from(lock(state).energy.get(&handle.0).is_some_and(|e| e.can_receive)))))
        });
    }
    reg(loader, state, count, "net/neoforged/neoforge/energy/EnergyStorage", "setEnergy", "(I)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let value = i32_arg(args, 1)?;
        if let Some(data) = lock(state).energy.get_mut(&handle.0) {
            data.energy = value.clamp(0, data.capacity);
        }
        Ok(None)
    });
    // Capabilities
    for (owner, capability_kind) in [
        ("net/neoforged/neoforge/capabilities/BlockCapability", "block"),
        ("net/neoforged/neoforge/capabilities/ItemCapability", "item"),
    ] {
        reg(loader, state, count, owner, "createSided", "(Lnet/minecraft/resources/ResourceLocation;Ljava/lang/Class;)Lnet/neoforged/neoforge/capabilities/BlockCapability;", move |state, rt, args| {
            let location = args.first().copied().unwrap_or(JValue::Null);
            let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
            let mut st = lock(state);
            let props = st.object_props.entry(handle.0).or_default();
            props.insert("location".to_owned(), location);
            props.insert("kind".to_owned(), JValue::Ref(rt.heap.alloc_string(capability_kind.to_owned())));
            Ok(Some(JValue::Ref(handle)))
        });
    }
    for owner in [
        "net/neoforged/neoforge/capabilities/RegisterCapabilitiesEvent",
        "net/neoforged/bus/api/Event",
        "net/neoforged/fml/event/config/ModConfigEvent$Loading",
        "net/neoforged/fml/event/config/ModConfigEvent$Reloading",
    ] {
        if owner.ends_with("Loading") || owner.ends_with("Reloading") {
            reg(loader, state, count, owner, "getConfig", "()Lnet/neoforged/fml/config/ModConfig;", |state, _, args| {
                let handle = recv_handle(args)?;
                let existing = object_prop_get(&lock(state), handle, "config");
                if !is_null_value(existing) { return Ok(Some(existing)); }
                Ok(Some(JValue::Null))
            });
        }
    }
    loader.register_static_field_factory("net/neoforged/neoforge/capabilities/Capabilities$ItemHandler", "BLOCK", "Lnet/neoforged/neoforge/capabilities/ItemCapability;", {
        let captured = state.clone();
        Arc::new(move |rt| {
            let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
            lock(&captured).object_props.entry(handle.0).or_default().insert("kind".to_owned(), JValue::Ref(rt.heap.alloc_string("item_handler:block".to_owned())));
            JValue::Ref(handle)
        })
    });
    loader.register_static_field_factory("net/neoforged/neoforge/capabilities/Capabilities$FluidHandler", "BLOCK", "Lnet/neoforged/neoforge/capabilities/BlockCapability;", {
        let captured = state.clone();
        Arc::new(move |rt| {
            let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
            lock(&captured).object_props.entry(handle.0).or_default().insert("kind".to_owned(), JValue::Ref(rt.heap.alloc_string("fluid_handler:block".to_owned())));
            JValue::Ref(handle)
        })
    });
    loader.register_static_field_factory("net/neoforged/neoforge/capabilities/Capabilities$EnergyStorage", "BLOCK", "Lnet/neoforged/neoforge/capabilities/BlockCapability;", {
        let captured = state.clone();
        Arc::new(move |rt| {
            let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
            lock(&captured).object_props.entry(handle.0).or_default().insert("kind".to_owned(), JValue::Ref(rt.heap.alloc_string("energy:block".to_owned())));
            JValue::Ref(handle)
        })
    });
    for (owner, fields) in [
        ("net/neoforged/neoforge/capabilities/Capabilities$ItemHandler", &["ITEM", "ENTITY"][..]),
        ("net/neoforged/neoforge/capabilities/Capabilities$FluidHandler", &["ITEM", "ENTITY"][..]),
        ("net/neoforged/neoforge/capabilities/Capabilities$EnergyStorage", &["ITEM", "ENTITY"][..]),
    ] {
        for field in fields {
            let captured = state.clone();
            let field_owned = (*field).to_owned();
            let owner_kind = owner.rsplit('$').next().unwrap_or("capability").to_owned();
            loader.register_static_field_factory(owner, field, "Lnet/neoforged/neoforge/capabilities/BlockCapability;", Arc::new(move |rt| {
                let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
                lock(&captured).object_props.entry(handle.0).or_default().insert("kind".to_owned(), JValue::Ref(rt.heap.alloc_string(format!("{owner_kind}:{field_owned}"))));
                JValue::Ref(handle)
            }));
        }
    }
    // Network payloads
    reg(loader, state, count, "net/neoforged/neoforge/network/handling/IPayloadContext", "player", "()Lnet/minecraft/world/entity/player/Player;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "player");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let player = rt.heap.alloc_instance(SHIM_CLASS_PLAYER, 0);
        let mut st = lock(state);
        st.object_props.entry(player.0).or_default();
        st.object_props.entry(handle.0).or_default().insert("player".to_owned(), JValue::Ref(player));
        Ok(Some(JValue::Ref(player)))
    });
    reg(loader, state, count, "net/neoforged/neoforge/network/handling/IPayloadContext", "level", "()Lnet/minecraft/world/level/Level;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        let level = st.minecraft_objects.get("player_level").copied().unwrap_or_else(|| { let h = rt.heap.alloc_instance(crate::heap::CLASS_LEVEL, 0); st.minecraft_objects.insert("player_level".to_owned(), JValue::Ref(h)); JValue::Ref(h) });
        st.object_props.entry(handle.0).or_default().insert("level".to_owned(), level);
        Ok(Some(level))
    });
    reg_ctx(loader, state, count, "net/neoforged/neoforge/network/handling/IPayloadContext", "enqueueWork", "(Ljava/lang/Runnable;)V", |loader, state, rt, args| {
        let handle = recv_handle(args)?;
        let runnable = args.get(1).copied().unwrap_or(JValue::Null);
        if let Some(runnable_handle) = runnable.as_ref() {
            if loader.lambda_of(runnable_handle).is_some() {
                invoke_object_method(loader, rt, runnable, "run", "()V", &[])?;
            } else {
                let count = object_prop_int(&lock(state), handle, "work_items", 0) + 1;
                lock(state).object_props.entry(handle.0).or_default().insert("work_items".to_owned(), JValue::I32(count));
            }
        }
        Ok(None)
    });
    // ModConfigSpec$Builder and ModConfigSpec$*Value are pure Java in
    // NeoForge's platform library jar and lift cleanly via PlatformClassIndex.
    // FML / mod loading / events
    for container_owner in [
        "net/neoforged/fml/ModContainer",
        "net/neoforged/fml/javafmlmod/FMLModContainer",
    ] {
        reg(loader, state, count, container_owner, "getEventBus", "()Lnet/neoforged/bus/api/IEventBus;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let existing = object_prop_get(&lock(state), handle, "event_bus");
            if !is_null_value(existing) { return Ok(Some(existing)); }
            let bus = rt.heap.alloc_instance(SHIM_CLASS_EVENT_BUS, 0);
            let mut st = lock(state);
            st.event_bus_listeners.entry(bus.0).or_default();
            st.object_props.entry(handle.0).or_default().insert("event_bus".to_owned(), JValue::Ref(bus));
            Ok(Some(JValue::Ref(bus)))
        });
        for ep_desc in [
            "(Ljava/lang/Class;Lnet/neoforged/fml/IExtensionPoint;)V",
            "(Ljava/lang/Class;Ljava/util/function/Supplier;)V",
        ] {
            reg(loader, state, count, container_owner, "registerExtensionPoint", ep_desc, |_, _, _| {
                Ok(None)
            });
        }
    }
    let config_type = "net/neoforged/fml/config/ModConfig$Type";
    let scopes = ["COMMON", "CLIENT", "SERVER", "STARTUP"];
    for (ordinal, field) in scopes.into_iter().enumerate() {
        let captured = state.clone();
        let field_owned = field.to_owned();
        loader.register_static_field_factory(
            config_type,
            field,
            "Lnet/neoforged/fml/config/ModConfig$Type;",
            Arc::new(move |rt| {
                let handle = rt.heap.alloc_instance(crate::classloader::SHIM_CLASS_CONFIG_TYPE, 0);
                let mut st = lock(&captured);
                st.enums.insert(handle.0, (field_owned.clone(), ordinal as i32));
                st.object_props.entry(handle.0).or_default().insert(
                    "enum_name".to_owned(),
                    JValue::Ref(rt.heap.alloc_string(field_owned.clone())),
                );
                JValue::Ref(handle)
            }),
        );
    }
    reg(loader, state, count, config_type, "ordinal", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        let ordinal = lock(state).enums.get(&handle.0).ok_or("unknown config type")?.1;
        Ok(Some(JValue::I32(ordinal)))
    });
    reg_ctx(loader, state, count, config_type, "values", "()[Lnet/neoforged/fml/config/ModConfig$Type;", move |loader, _, rt, _| {
        let values = scopes.map(|name| loader.resolve_static_field_shim(config_type, name, "Lnet/neoforged/fml/config/ModConfig$Type;", rt));
        let values = values.into_iter().collect::<Option<Vec<_>>>().ok_or_else(|| "missing config type".to_owned())?;
        Ok(Some(alloc_object_array(rt, &values)))
    });
    reg(loader, state, count, "net/neoforged/fml/ModContainer", "registerConfig", "(Lnet/neoforged/fml/config/ModConfig$Type;Lnet/neoforged/fml/config/IConfigSpec;)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let config_type = args.get(1).copied().unwrap_or(JValue::Null);
        let spec = args.get(2).copied().unwrap_or(JValue::Null);
        let (mod_id, is_server) = {
            let st = lock(state);
            let mod_id = st
                .object_props
                .get(&handle.0)
                .and_then(|props| props.get("mod_id"))
                .copied()
                .and_then(|value| heap_string(rt, value))
                .or_else(|| rt.active_mod_id.clone())
                .unwrap_or_else(|| "mod".to_owned());
            let is_server = config_type
                .as_ref()
                .and_then(|config_handle| st.enums.get(&config_handle.0).map(|(name, _)| name.clone()))
                .as_deref()
                == Some("SERVER");
            (mod_id, is_server)
        };
        if is_server {
            rt.record_server_config(format!("{mod_id}-server.toml"));
        }
        let mut st = lock(state);
        let props = st.object_props.entry(handle.0).or_default();
        props.insert("config_type".to_owned(), config_type);
        props.insert("config_spec".to_owned(), spec);
        Ok(None)
    });
    reg(loader, state, count, "net/neoforged/fml/ModContainer", "registerConfig", "(Lnet/neoforged/fml/config/ModConfig$Type;Lnet/neoforged/fml/config/IConfigSpec;Ljava/lang/String;)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let config_type = args.get(1).copied().unwrap_or(JValue::Null);
        let spec = args.get(2).copied().unwrap_or(JValue::Null);
        let file_name = str_arg(rt, args, 3)?;
        let is_server = {
            let st = lock(state);
            config_type
                .as_ref()
                .and_then(|config_handle| st.enums.get(&config_handle.0).map(|(name, _)| name.clone()))
                .as_deref()
                == Some("SERVER")
        };
        if is_server {
            rt.record_server_config(file_name);
        }
        let mut st = lock(state);
        let props = st.object_props.entry(handle.0).or_default();
        props.insert("config_type".to_owned(), config_type);
        props.insert("config_spec".to_owned(), spec);
        Ok(None)
    });
    reg(loader, state, count, "net/neoforged/fml/ModLoadingContext", "get", "()Lnet/neoforged/fml/ModLoadingContext;", |state, rt, _| {
        let mut st = lock(state);
        if let Some(existing) = st.object_props.get(&0).and_then(|p| p.get("mod_loading_context")).copied() {
            return Ok(Some(existing));
        }
        let handle = rt.heap.alloc_instance(crate::classloader::SHIM_CLASS_MOD_CONTEXT, 0);
        st.object_props.entry(0).or_default().insert("mod_loading_context".to_owned(), JValue::Ref(handle));
        st.object_props.entry(handle.0).or_default();
        Ok(Some(JValue::Ref(handle)))
    });
    let dist = "net/neoforged/api/distmarker/Dist";
    for (owner, field, ordinal) in [
        (dist, "CLIENT", 0),
        (dist, "DEDICATED_SERVER", 1),
        ("net/neoforged/fml/loading/FMLEnvironment", "dist", 1),
    ] {
        let captured = state.clone();
        loader.register_static_field_factory(
            owner, field, "Lnet/neoforged/api/distmarker/Dist;",
            Arc::new(move |rt| distribution(&mut lock(&captured), rt, ordinal)),
        );
    }
    for (method, ordinal) in [("isClient", 0), ("isDedicatedServer", 1)] {
        reg(loader, state, count, dist, method, "()Z", move |state, _, args| {
            let handle = recv_handle(args)?;
            let matches = lock(state).distributions[ordinal] == Some(handle);
            Ok(Some(JValue::I32(i32::from(matches))))
        });
    }
    reg(loader, state, count, dist, "ordinal", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        let ordinal = lock(state).enums.get(&handle.0).ok_or("missing distribution".to_owned())?.1;
        Ok(Some(JValue::I32(ordinal)))
    });
    reg(loader, state, count, "net/neoforged/fml/loading/FMLLoader", "getDist", "()Lnet/neoforged/api/distmarker/Dist;", |state, rt, _| {
        Ok(Some(distribution(&mut lock(state), rt, 1)))
    });
    reg(loader, state, count, "net/neoforged/fml/loading/FMLLoader", "isProduction", "()Z", |_, _, _| {
        Ok(Some(JValue::I32(1)))
    });
    for owner in ["net/neoforged/fml/config/ModConfig", "net/neoforged/fml/event/config/ModConfigEvent"] {
        reg(loader, state, count, owner, "getType", "()Lnet/neoforged/fml/config/ModConfig$Type;", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(object_prop_get(&lock(state), handle, "config_type")))
        });
    }
    // common NeoForge event/mod event objects
    for owner in [
        "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$LeftClickBlock",
        "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickBlock",
        "net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickItem",
    ] {
        for (method, desc) in [
            ("getPos", "()Lnet/minecraft/core/BlockPos;"),
            ("getFace", "()Lnet/minecraft/core/Direction;"),
            ("getLevel", "()Lnet/minecraft/world/level/Level;"),
            ("getEntity", "()Lnet/minecraft/world/entity/player/Player;"),
            ("getItemStack", "()Lnet/minecraft/world/item/ItemStack;"),
            ("getHand", "()Lnet/minecraft/world/InteractionHand;"),
            ("getUseBlock", "()Lnet/minecraft/world/InteractionResult;"),
            ("getUseItem", "()Lnet/minecraft/world/InteractionResult;"),
            ("setCanceled", "(Z)V"),
        ] {
            reg(loader, state, count, owner, method, desc, move |state, rt, args| {
                let handle = recv_handle(args)?;
                if method == "setCanceled" {
                    let canceled = bool_arg(args, 1);
                    lock(state).object_props.entry(handle.0).or_default().insert("canceled".to_owned(), JValue::I32(i32::from(canceled)));
                    return Ok(None);
                }
                let existing = object_prop_get(&lock(state), handle, "event_data");
                let map = existing.as_ref().and_then(|h| lock(state).maps.get(&h.0).cloned()).unwrap_or_default();
                if let Some(value) = map.get(method).copied() {
                    return Ok(Some(value));
                }
                match method {
                    "getLevel" => {
                        let mut st = lock(state);
                        let level = st.minecraft_objects.get("player_level").copied().unwrap_or_else(|| { let h = rt.heap.alloc_instance(crate::heap::CLASS_LEVEL, 0); st.minecraft_objects.insert("player_level".to_owned(), JValue::Ref(h)); JValue::Ref(h) });
                        Ok(Some(level))
                    }
                    "getEntity" => {
                        let player = rt.heap.alloc_instance(SHIM_CLASS_PLAYER, 0);
                        lock(state).object_props.entry(player.0).or_default();
                        Ok(Some(JValue::Ref(player)))
                    }
                    "getItemStack" => {
                        let mut st = lock(state);
                        Ok(Some(empty_item_stack(rt, &mut st)))
                    }
                    _ => Ok(Some(JValue::Null)),
                }
            });
        }
        reg(loader, state, count, owner, "isCanceled", "()Z", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(JValue::I32(i32::from(object_prop_int(&lock(state), handle, "canceled", 0) != 0))))
        });
    }

    // ---- Pack #4: key static fields for NeoForge/MC enums & fluid stacks ----
    loader.register_static_field_factory(
        "net/neoforged/neoforge/fluids/FluidStack",
        "EMPTY",
        "Lnet/neoforged/neoforge/fluids/FluidStack;",
        Arc::new({
            let captured = state.clone();
            move |rt| {
                let handle = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
                lock(&captured).fluid_stacks.insert(handle.0, (JValue::Null, 0));
                JValue::Ref(handle)
            }
        }),
    );
    for (owner, field, name) in [
        ("net/neoforged/neoforge/fluids/capability/IFluidHandler$FluidAction", "EXECUTE", "EXECUTE"),
        ("net/neoforged/neoforge/fluids/capability/IFluidHandler$FluidAction", "SIMULATE", "SIMULATE"),
        ("net/minecraft/world/InteractionHand", "MAIN_HAND", "MAIN_HAND"),
        ("net/minecraft/world/InteractionHand", "OFF_HAND", "OFF_HAND"),
        ("net/minecraft/world/InteractionResult", "SUCCESS", "SUCCESS"),
        ("net/minecraft/world/InteractionResult", "CONSUME", "CONSUME"),
        ("net/minecraft/world/InteractionResult", "PASS", "PASS"),
        ("net/minecraft/world/InteractionResult", "FAIL", "FAIL"),
        ("net/minecraft/world/item/Rarity", "COMMON", "COMMON"),
        ("net/minecraft/world/item/Rarity", "UNCOMMON", "UNCOMMON"),
        ("net/minecraft/world/item/Rarity", "RARE", "RARE"),
        ("net/minecraft/world/item/Rarity", "EPIC", "EPIC"),
        ("net/minecraft/world/level/material/PushReaction", "NORMAL", "NORMAL"),
        ("net/minecraft/world/level/material/PushReaction", "DESTROY", "DESTROY"),
        ("net/minecraft/world/level/material/PushReaction", "BLOCK", "BLOCK"),
        ("net/minecraft/world/level/material/PushReaction", "IGNORE", "IGNORE"),
        ("net/minecraft/world/level/material/PushReaction", "PUSH_ONLY", "PUSH_ONLY"),
    ] {
        let captured = state.clone();
        let name_owned = name.to_owned();
        loader.register_static_field_factory(owner, field, "Ljava/lang/Object;", Arc::new(move |rt| {
            let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
            let mut st = lock(&captured);
            st.enums.insert(handle.0, (name_owned.clone(), 0));
            st.object_props.entry(handle.0).or_default().insert("enum_name".to_owned(), JValue::Ref(rt.heap.alloc_string(name_owned.clone())));
            JValue::Ref(handle)
        }));
    }
    loader.register_static_field_factory(
        "net/minecraft/nbt/EndTag",
        "INSTANCE",
        "Lnet/minecraft/nbt/EndTag;",
        Arc::new({
            let captured = state.clone();
            move |rt| {
                let mut st = lock(&captured);
                alloc_nbt_tag(rt, &mut st, NbtTag::End)
            }
        }),
    );
    for fluid_name in ["WATER", "LAVA", "EMPTY", "FLOWING_WATER", "FLOWING_LAVA"] {
        let captured = state.clone();
        let name_owned = fluid_name.to_owned();
        loader.register_static_field_factory("net/minecraft/world/level/material/Fluids", fluid_name, "Lnet/minecraft/world/level/material/Fluid;", Arc::new(move |rt| {
            let handle = rt.heap.alloc_instance(SHIM_CLASS_FLUID, 0);
            lock(&captured).object_props.entry(handle.0).or_default().insert("fluid_name".to_owned(), JValue::Ref(rt.heap.alloc_string(name_owned.clone())));
            JValue::Ref(handle)
        }));
    }

    // JsonOps uses the executable DFU provider, including its compression flag.
    {
        let (owner, field) = ("net/minecraft/nbt/NbtOps", "INSTANCE");
        let captured = state.clone();
        loader.register_static_field_factory(owner, field, "Lcom/mojang/serialization/DynamicOps;", Arc::new(move |rt| {
            let handle = rt.heap.alloc_instance(SHIM_CLASS_DYNAMIC_OPS, 0);
            lock(&captured).object_props.entry(handle.0).or_default();
            JValue::Ref(handle)
        }));
    }

    // ---- Pack #4 residual coverage: close remaining allowed gaps ----
    // Reflection
    reg_ctx(loader, state, count, "java/lang/Class", "cast", "(Ljava/lang/Object;)Ljava/lang/Object;", |_, _, _, args| Ok(args.get(1).copied()));
    reg_ctx(loader, state, count, "java/lang/Class", "getEnumConstants", "()[Ljava/lang/Object;", |loader, _, rt, args| {
        let mirror = recv_handle(args)?;
        let owner = loader.class_name_of_object(mirror).ok_or_else(|| "invalid Class receiver".to_owned())?.to_owned();
        if !loader.ensure_class_loaded(&owner) || !loader.is_enum(&owner) {
            return Ok(Some(JValue::Null));
        }
        loader.invoke_static(&owner, "values", &format!("()[L{owner};"), &[], rt)
    });
    for owner in ["java/lang/Class", "java/lang/reflect/Field"] {
        for method in ["getAnnotation", "getDeclaredAnnotation", "isAnnotationPresent"] {
            let present = method == "isAnnotationPresent";
            let desc = if present { "(Ljava/lang/Class;)Z" } else { "(Ljava/lang/Class;)Ljava/lang/annotation/Annotation;" };
            reg_ctx(loader, state, count, owner, method, desc, move |loader, _, rt, args| {
                let receiver = recv_handle(args)?;
                let class = recv_handle(&args[1..]).map_err(|_| loader.implicit_exception("java/lang/NullPointerException", rt))?;
                let annotation = loader.class_name_of_object(class).ok_or_else(|| "annotation type is not a class".to_owned())?.to_owned();
                let (target, field) = if owner == "java/lang/reflect/Field" {
                    let (target, name) = reflected_fields::identity(loader, rt, receiver)?;
                    (target, Some(name))
                } else {
                    (loader.class_name_of_object(receiver).ok_or_else(|| "invalid Class receiver".to_owned())?.to_owned(), None)
                };
                let value = loader.reflected_annotation(&target, field.as_deref(), &annotation, method != "getDeclaredAnnotation", rt)?;
                Ok(Some(if present { JValue::I32(i32::from(!is_null_value(value))) } else { value }))
            });
        }
    }
    {
        let owner = "java/lang/reflect/Field";
        reg(loader, state, count, owner, "setAccessible", "(Z)V", |state, _, args| {
            set_object_prop(&mut lock(state), recv_handle(args)?, "accessible", JValue::I32(i32::from(bool_arg(args, 1))));
            Ok(None)
        });
    }
    reg(loader, state, count, "net/minecraft/network/chat/Component", "getVisualOrderText", "()Lnet/minecraft/util/FormattedCharSequence;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let text = lock(state).components.get(&handle.0).cloned().unwrap_or_default();
        Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
    });
    reg(loader, state, count, "net/minecraft/network/chat/MutableComponent", "getVisualOrderText", "()Lnet/minecraft/util/FormattedCharSequence;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let text = lock(state).components.get(&handle.0).cloned().unwrap_or_default();
        Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
    });
    // EquipmentSlot / InteractionHand enum values via shared static enums
    for (owner, names) in [
        ("net/minecraft/world/entity/EquipmentSlot", &["MAINHAND", "OFFHAND", "FEET", "LEGS", "CHEST", "HEAD", "BODY"][..]),
        ("net/minecraft/world/InteractionHand", &["MAIN_HAND", "OFF_HAND"][..]),
    ] {
        for field in names {
            let captured = state.clone();
            let field_owned = (*field).to_owned();
            loader.register_static_field_factory(owner, field, "Ljava/lang/Object;", Arc::new(move |rt| {
                let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
                lock(&captured).enums.insert(handle.0, (field_owned.clone(), 0));
                JValue::Ref(handle)
            }));
        }
        let count_len = names.len() as i32;
        reg(loader, state, count, owner, "values", &format!("()[L{owner};"), move |state, rt, _| {
            let handles: Vec<JValue> = (0..count_len).map(|_| JValue::Ref(alloc_bare_object(rt, state, ClassId::OBJECT))).collect();
            Ok(Some(alloc_object_array(rt, &handles)))
        });
    }
    reg(loader, state, count, "net/minecraft/world/entity/Entity", "getXRot", "()F", |state, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(JValue::F64(lock(state).object_props.get(&handle.0).and_then(|p| p.get("x_rot")).and_then(|v| v.as_f64()).unwrap_or(0.0))))
    });
    for field in ["NONE", "THIRD_PERSON_LEFT_HAND", "THIRD_PERSON_RIGHT_HAND", "FIRST_PERSON_LEFT_HAND", "FIRST_PERSON_RIGHT_HAND", "HEAD", "GUI", "GROUND", "FIXED"] {
        let captured = state.clone();
        let field_owned = field.to_owned();
        loader.register_static_field_factory("net/minecraft/world/item/ItemDisplayContext", field, "Lnet/minecraft/world/item/ItemDisplayContext;", Arc::new(move |rt| {
            let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
            lock(&captured).enums.insert(handle.0, (field_owned.clone(), 0));
            JValue::Ref(handle)
        }));
    }
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "getDescriptionId", "()Ljava/lang/String;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let item = lock(state).item_ids.get(&handle.0).copied().unwrap_or(JValue::Null);
        let id = item.as_ref().and_then(|h| lock(state).data_components.get(&h.0).cloned()).unwrap_or_else(|| "item".to_owned());
        Ok(Some(JValue::Ref(rt.heap.alloc_string(format!("item.{id}")))))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "getTooltipLines", "(Lnet/minecraft/world/item/Item$TooltipContext;Lnet/minecraft/world/entity/player/Player;Lnet/minecraft/world/item/TooltipFlag;)Ljava/util/List;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let list = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
        let name = {
            let st = lock(state);
            st.item_ids.get(&handle.0).and_then(|item| item.as_ref()).and_then(|h| st.data_components.get(&h.0).cloned()).unwrap_or_else(|| "item".to_owned())
        };
        let mut st = lock(state);
        let component = alloc_component(rt, name, &mut st);
        st.lists.insert(list.0, vec![component]);
        Ok(Some(JValue::Ref(list)))
    });
    reg(loader, state, count, "net/minecraft/world/item/ItemStack", "isDamageableItem", "()Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let item = lock(state).item_ids.get(&handle.0).copied().unwrap_or(JValue::Null);
        let damage = {
            let st = lock(state);
            item.as_ref().and_then(|h| st.object_props.get(&h.0)).and_then(|p| p.get("max_damage")).and_then(|v| v.as_i32()).unwrap_or(0)
        };
        Ok(Some(JValue::I32(i32::from(damage > 0))))
    });
    // Level / server / player residuals
    reg(loader, state, count, "net/minecraft/world/level/Level", "getRecipeManager", "()Lnet/minecraft/world/item/crafting/RecipeManager;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "recipe_manager");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let out = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        lock(state).object_props.entry(out.0).or_default();
        set_object_prop(&mut lock(state), handle, "recipe_manager", JValue::Ref(out));
        Ok(Some(JValue::Ref(out)))
    });
    reg(loader, state, count, "net/minecraft/world/level/Level", "isOutsideBuildHeight", "(Lnet/minecraft/core/BlockPos;)Z", |state, rt, args| {
        let pos = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "isOutsideBuildHeight pos missing".to_owned())?;
        let y = { let st = lock(state); pos_of(rt, &st, pos).map(|c| c.1).unwrap_or(0) };
        Ok(Some(JValue::I32(i32::from(!(-64..320).contains(&y)))))
    });
    reg(loader, state, count, "net/minecraft/world/level/Level", "updateNeighborsAt", "(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/Block;)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        let count = st.object_props.entry(handle.0).or_default().get("neighbor_updates").and_then(|v| v.as_i32()).unwrap_or(0) + 1;
        st.object_props.entry(handle.0).or_default().insert("neighbor_updates".to_owned(), JValue::I32(count));
        let _ = (rt, args);
        Ok(None)
    });
    reg(loader, state, count, "net/minecraft/world/level/Level", "updateNeighbourForOutputSignal", "(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/Block;)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        let count = st.object_props.entry(handle.0).or_default().get("output_signal_updates").and_then(|v| v.as_i32()).unwrap_or(0) + 1;
        st.object_props.entry(handle.0).or_default().insert("output_signal_updates".to_owned(), JValue::I32(count));
        let _ = (rt, args);
        Ok(None)
    });
    for (method, desc) in [
        ("getOptionalParameter", "(Lnet/minecraft/world/level/storage/loot/parameters/LootContextParam;)Ljava/lang/Object;"),
        ("withLuck", "(F)Lnet/minecraft/world/level/storage/loot/LootParams$Builder;"),
        ("withParameter", "(Lnet/minecraft/world/level/storage/loot/parameters/LootContextParam;Ljava/lang/Object;)Lnet/minecraft/world/level/storage/loot/LootParams$Builder;"),
        ("create", "(Lnet/minecraft/world/level/storage/loot/parameters/LootContextParamSet;)Lnet/minecraft/world/level/storage/loot/LootParams;"),
    ] {
        // LootParams$Builder implemented below with both constructors
        let _ = (method, desc);
    }
    // Player / entities
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "distanceToSqr", "(DDD)D", |state, _, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        let x = entity_coord(&st, handle, "x");
        let y = entity_coord(&st, handle, "y");
        let z = entity_coord(&st, handle, "z");
        let (tx, ty, tz) = (f64_arg(args, 1)?, f64_arg(args, 2)?, f64_arg(args, 3)?);
        Ok(Some(JValue::F64((x - tx).powi(2) + (y - ty).powi(2) + (z - tz).powi(2))))
    });
    reg(loader, state, count, "net/minecraft/server/level/ServerPlayer", "distanceToSqr", "(DDD)D", |state, _, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        let x = entity_coord(&st, handle, "x");
        let y = entity_coord(&st, handle, "y");
        let z = entity_coord(&st, handle, "z");
        let (tx, ty, tz) = (f64_arg(args, 1)?, f64_arg(args, 2)?, f64_arg(args, 3)?);
        Ok(Some(JValue::F64((x - tx).powi(2) + (y - ty).powi(2) + (z - tz).powi(2))))
    });
    for owner in [
        "net/minecraft/world/entity/player/Player",
        "net/minecraft/server/level/ServerPlayer",
    ] {
        reg(loader, state, count, owner, "isCreative", "()Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let creative = player_flag(&lock(state), handle, "creative");
            Ok(Some(JValue::I32(i32::from(creative))))
        });
        reg(loader, state, count, owner, "isSpectator", "()Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let spectator = player_flag(&lock(state), handle, "spectator");
            Ok(Some(JValue::I32(i32::from(spectator))))
        });
    }
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "drop", "(Lnet/minecraft/world/item/ItemStack;Z)Lnet/minecraft/world/entity/item/ItemEntity;", |state, rt, args| {
        let player_level = args.first().and_then(|value| value.as_ref()).and_then(|handle| {
            let existing = object_prop_get(&lock(state), handle, "level");
            if is_null_value(existing) { None } else { Some(existing) }
        });
        let stack = args.get(1).copied().unwrap_or(JValue::Null);
        let out = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let mut st = lock(state);
        let props = st.object_props.entry(out.0).or_default();
        props.insert("item".to_owned(), stack);
        if let Some(level) = player_level {
            props.insert("level".to_owned(), level);
        }
        Ok(Some(JValue::Ref(out)))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "getCapability", "(Lnet/neoforged/neoforge/capabilities/EntityCapability;)Ljava/lang/Object;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let cap = args.get(1).copied().unwrap_or(JValue::Null);
        let out = alloc_bare_object(rt, state, ClassId::OBJECT);
        let mut st = lock(state);
        let props = st.object_props.entry(out.0).or_default();
        props.insert("capability".to_owned(), cap);
        props.insert("player".to_owned(), JValue::Ref(handle));
        Ok(Some(JValue::Ref(out)))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "getHandSlots", "()Ljava/lang/Iterable;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let main = object_prop_get(&lock(state), handle, "hand:MAIN_HAND");
        let off = object_prop_get(&lock(state), handle, "hand:OFF_HAND");
        let mut st = lock(state);
        let main = if is_null_value(main) { empty_item_stack(rt, &mut st) } else { main };
        let off = if is_null_value(off) { empty_item_stack(rt, &mut st) } else { off };
        Ok(Some(alloc_immutable_list(rt, &mut st, vec![main, off])))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "getItemBySlot", "(Lnet/minecraft/world/entity/EquipmentSlot;)Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let slot = args.get(1).and_then(|v| v.as_ref()).map(|h| lock(state).enums.get(&h.0).map(|e| e.0.clone()).unwrap_or_default()).unwrap_or_default();
        let key = format!("equip:{slot}");
        let stack = object_prop_get(&lock(state), handle, &key);
        if !is_null_value(stack) { return Ok(Some(stack)); }
        let mut st = lock(state);
        Ok(Some(empty_item_stack(rt, &mut st)))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "getServer", "()Lnet/minecraft/server/MinecraftServer;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "server");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let out = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        lock(state).object_props.entry(out.0).or_default();
        set_object_prop(&mut lock(state), handle, "server", JValue::Ref(out));
        Ok(Some(JValue::Ref(out)))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "isCrouching", "()Z", |_, _, _| Ok(Some(JValue::I32(0))));
    reg(loader, state, count, "net/minecraft/world/entity/player/Player", "playSound", "(Lnet/minecraft/sounds/SoundEvent;FF)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let sound = args.first().copied().unwrap_or(JValue::Null);
        lock(state).object_props.entry(handle.0).or_default().insert("last_sound".to_owned(), sound);
        Ok(None)
    });
    reg(loader, state, count, "net/minecraft/world/entity/LivingEntity", "getOffhandItem", "()Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let stack = object_prop_get(&lock(state), handle, "hand:OFF_HAND");
        if !is_null_value(stack) { return Ok(Some(stack)); }
        let mut st = lock(state);
        Ok(Some(empty_item_stack(rt, &mut st)))
    });
    reg(loader, state, count, "net/minecraft/world/entity/item/ItemEntity", "<init>", "(Lnet/minecraft/world/level/Level;DDDLnet/minecraft/world/item/ItemStack;)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let level = args.get(1).copied().unwrap_or(JValue::Null);
        let x = f64_arg(args, 2)?;
        let y = f64_arg(args, 3)?;
        let z = f64_arg(args, 4)?;
        let item = args.get(5).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let props = st.object_props.entry(handle.0).or_default();
        props.insert("level".to_owned(), level);
        props.insert("x".to_owned(), JValue::F64(x));
        props.insert("y".to_owned(), JValue::F64(y));
        props.insert("z".to_owned(), JValue::F64(z));
        props.insert("item".to_owned(), item);
        props.insert("pickup_delay".to_owned(), JValue::I32(0));
        drop(st);
        mirror_field(rt, handle, 0, level);
        mirror_field(rt, handle, 1, JValue::F64(x));
        mirror_field(rt, handle, 2, JValue::F64(y));
        mirror_field(rt, handle, 3, JValue::F64(z));
        mirror_field(rt, handle, 4, item);
        Ok(None)
    });
    reg(loader, state, count, "net/minecraft/world/entity/item/ItemEntity", "getItem", "()Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let stack = object_prop_get(&lock(state), handle, "item");
        if !is_null_value(stack) { return Ok(Some(stack)); }
        let mut st = lock(state);
        Ok(Some(empty_item_stack(rt, &mut st)))
    });
    reg(loader, state, count, "net/minecraft/world/entity/item/ItemEntity", "setDefaultPickUpDelay", "()V", |state, _, args| {
        let handle = recv_handle(args)?;
        lock(state).object_props.entry(handle.0).or_default().insert("pickup_delay".to_owned(), JValue::I32(10));
        Ok(None)
    });
    reg(loader, state, count, "net/minecraft/world/entity/item/ItemEntity", "getPickUpDelay", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(JValue::I32(object_prop_int(&lock(state), handle, "pickup_delay", 0))))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Inventory", "add", "(Lnet/minecraft/world/item/ItemStack;)Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let stack = args.get(1).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let items = st.containers.entry(handle.0).or_default();
        items.push(stack);
        Ok(Some(JValue::I32(1)))
    });
    // Server infrastructure
    reg(loader, state, count, "net/minecraft/server/level/ServerLevel", "getDataStorage", "()Lnet/minecraft/world/level/storage/DimensionDataStorage;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "data_storage");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let out = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        lock(state).object_props.entry(out.0).or_default();
        set_object_prop(&mut lock(state), handle, "data_storage", JValue::Ref(out));
        Ok(Some(JValue::Ref(out)))
    });
    reg(loader, state, count, "net/minecraft/server/level/ServerLevel", "getPlayers", "(Ljava/util/function/Predicate;)Ljava/util/List;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let predicate = args.get(1).copied().unwrap_or(JValue::Null);
        let existing = lock(state).lists.get(&handle.0).cloned().unwrap_or_default();
        let mut st = lock(state);
        let list = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
        st.lists.insert(list.0, existing);
        let _ = predicate;
        Ok(Some(JValue::Ref(list)))
    });
    reg(loader, state, count, "net/minecraft/server/level/ServerLevel", "getServer", "()Lnet/minecraft/server/MinecraftServer;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "server");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let out = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        lock(state).object_props.entry(out.0).or_default();
        set_object_prop(&mut lock(state), handle, "server", JValue::Ref(out));
        Ok(Some(JValue::Ref(out)))
    });
    reg(loader, state, count, "net/minecraft/server/level/ServerLevel", "registryAccess", "()Lnet/minecraft/core/RegistryAccess;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "registry_access");
        if !is_null_value(existing) {
            return Ok(Some(existing));
        }
        let mut st = lock(state);
        let out = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        st.object_props.entry(out.0).or_default().insert("level".to_owned(), JValue::Ref(handle));
        set_object_prop(&mut st, handle, "registry_access", JValue::Ref(out));
        Ok(Some(JValue::Ref(out)))
    });
    reg(loader, state, count, "net/minecraft/server/level/ServerPlayer", "getUUID", "()Ljava/util/UUID;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "uuid");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let mut st = lock(state);
        let (msb, lsb) = next_uuid_bits(&mut st);
        let uuid = alloc_uuid(rt, &mut st, msb, lsb);
        st.object_props.entry(handle.0).or_default().insert("uuid".to_owned(), uuid);
        Ok(Some(uuid))
    });
    reg(loader, state, count, "net/minecraft/server/level/ServerPlayer", "openMenu", "(Lnet/minecraft/world/MenuProvider;Ljava/util/function/Consumer;)Ljava/util/OptionalInt;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let provider = args.get(1).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        st.object_props.entry(handle.0).or_default().insert("open_menu".to_owned(), provider);
        let id = st.object_props.get(&handle.0).and_then(|p| p.get("menu_id")).and_then(|v| v.as_i32()).unwrap_or(0) + 1;
        st.object_props.entry(handle.0).or_default().insert("menu_id".to_owned(), JValue::I32(id));
        let out = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let props = st.object_props.entry(out.0).or_default();
        props.insert("present".to_owned(), JValue::I32(1));
        props.insert("value".to_owned(), JValue::I32(id));
        Ok(Some(JValue::Ref(out)))
    });
    reg(loader, state, count, "net/minecraft/server/level/ServerPlayer", "registryAccess", "()Lnet/minecraft/core/RegistryAccess;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let out = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        lock(state).object_props.entry(out.0).or_default().insert("player".to_owned(), JValue::Ref(handle));
        Ok(Some(JValue::Ref(out)))
    });
    reg(loader, state, count, "net/minecraft/server/level/ServerPlayer", "serverLevel", "()Lnet/minecraft/server/level/ServerLevel;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "server_level");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let out = rt.heap.alloc_instance(crate::heap::CLASS_LEVEL, 0);
        lock(state).object_props.entry(out.0).or_default();
        set_object_prop(&mut lock(state), handle, "server_level", JValue::Ref(out));
        Ok(Some(JValue::Ref(out)))
    });
    reg(loader, state, count, "net/minecraft/server/MinecraftServer", "getLevel", "(Lnet/minecraft/resources/ResourceKey;)Lnet/minecraft/server/level/ServerLevel;", |state, rt, args| {
        let key = args.get(1).copied().unwrap_or(JValue::Null);
        let out = rt.heap.alloc_instance(crate::heap::CLASS_LEVEL, 0);
        lock(state).object_props.entry(out.0).or_default().insert("dimension".to_owned(), key);
        Ok(Some(JValue::Ref(out)))
    });
    reg(loader, state, count, "net/minecraft/server/MinecraftServer", "getWorldPath", "(Lnet/minecraft/world/level/storage/LevelResource;)Ljava/nio/file/Path;", |state, rt, args| {
        let resource = args.get(1).and_then(|v| v.as_ref()).and_then(|h| lock(state).properties.get(&h.0).cloned()).unwrap_or_else(|| "world".to_owned());
        let path = rt.heap.alloc_instance(SHIM_CLASS_PATH, 0);
        lock(state).files.insert(path.0, format!("world:{resource}"));
        Ok(Some(JValue::Ref(path)))
    });
    reg(loader, state, count, "net/minecraft/server/MinecraftServer", "registryAccess", "()Lnet/minecraft/core/RegistryAccess$Frozen;", |state, rt, _| {
        let out = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        lock(state).object_props.entry(out.0).or_default();
        Ok(Some(JValue::Ref(out)))
    });
    reg(loader, state, count, "net/minecraft/server/MinecraftServer", "reloadableRegistries", "()Lnet/minecraft/server/ReloadableServerRegistries$Holder;", |state, rt, _| {
        let out = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        lock(state).object_props.entry(out.0).or_default();
        Ok(Some(JValue::Ref(out)))
    });
    // Fluid tank templates + fluid stack residuals
    for owner in [
        "net/neoforged/neoforge/fluids/capability/templates/FluidTank",
        "net/neoforged/neoforge/fluids/FluidTank",
    ] {
        reg(loader, state, count, owner, "<init>", "(I)V", |state, rt, args| {
            let handle = recv_handle(args)?;
            let capacity = i32_arg(args, 1)?.max(0);
            let fluid_handle = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
            let mut st = lock(state);
            st.fluid_stacks.insert(fluid_handle.0, (JValue::Null, 0));
            st.fluid_handlers.insert(handle.0, vec![(JValue::Ref(fluid_handle), 0, capacity)]);
            Ok(None)
        });
        reg(loader, state, count, owner, "<init>", "(ILjava/util/function/Predicate;)V", |state, rt, args| {
            let handle = recv_handle(args)?;
            let capacity = i32_arg(args, 1)?.max(0);
            let predicate = args.get(2).copied().unwrap_or(JValue::Null);
            let fluid_handle = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
            let mut st = lock(state);
            st.fluid_stacks.insert(fluid_handle.0, (JValue::Null, 0));
            st.fluid_handlers.insert(handle.0, vec![(JValue::Ref(fluid_handle), 0, capacity)]);
            st.object_props.entry(handle.0).or_default().insert("validator".to_owned(), predicate);
            Ok(None)
        });
        reg(loader, state, count, owner, "getCapacity", "()I", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(JValue::I32(lock(state).fluid_handlers.get(&handle.0).and_then(|t| t.first()).map_or(0, |t| t.2))))
        });
        reg(loader, state, count, owner, "getFluid", "()Lnet/neoforged/neoforge/fluids/FluidStack;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let tank = lock(state).fluid_handlers.get(&handle.0).and_then(|t| t.first()).cloned();
            let (fluid_handle, amount) = tank.map_or((None, 0), |(fh, amount, _)| (fh.as_ref(), amount));
            let fluid = fluid_handle.and_then(|h| lock(state).fluid_stacks.get(&h.0).map(|fs| fs.0)).unwrap_or(JValue::Null);
            let out = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
            lock(state).fluid_stacks.insert(out.0, (fluid, amount));
            Ok(Some(JValue::Ref(out)))
        });
        reg(loader, state, count, owner, "getFluidAmount", "()I", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(JValue::I32(lock(state).fluid_handlers.get(&handle.0).and_then(|t| t.first()).map_or(0, |t| t.1))))
        });
        reg_ctx(loader, state, count, owner, "fill", "(Lnet/neoforged/neoforge/fluids/FluidStack;Lnet/neoforged/neoforge/fluids/capability/IFluidHandler$FluidAction;)I", |_, state, _rt, args| {
            let handle = recv_handle(args)?;
            let incoming_fluid = args.get(1).and_then(|v| v.as_ref()).and_then(|h| lock(state).fluid_stacks.get(&h.0).map(|fs| fs.0)).unwrap_or(JValue::Null);
            let incoming_amount = args.get(1).and_then(|v| v.as_ref()).and_then(|h| lock(state).fluid_stacks.get(&h.0).map(|fs| fs.1)).unwrap_or(0);
            let simulate = action_name(state, args.get(2).and_then(|v| v.as_ref())).contains("SIMULATE");
            let mut st = lock(state);
            let (capacity, current, tank_fluid) = {
                let tanks = st.fluid_handlers.entry(handle.0).or_default();
                let first = tanks.first().cloned();
                first.map_or((0, 0, None), |(fh, amount, cap)| (cap, amount, fh.as_ref()))
            };
            let accepted = incoming_amount.max(0).min((capacity - current).max(0));
            if !simulate && accepted > 0 {
                if let Some(tanks) = st.fluid_handlers.get_mut(&handle.0)
                    && let Some(tank) = tanks.first_mut() {
                        tank.1 += accepted;
                    }
                if let Some(h) = tank_fluid
                    && let Some(fs) = st.fluid_stacks.get_mut(&h.0) { fs.0 = incoming_fluid; fs.1 = current + accepted; }
            }
            Ok(Some(JValue::I32(accepted)))
        });
        for drain_desc in [
            "(ILnet/neoforged/neoforge/fluids/capability/IFluidHandler$FluidAction;)Lnet/neoforged/neoforge/fluids/FluidStack;",
            "(Lnet/neoforged/neoforge/fluids/FluidStack;Lnet/neoforged/neoforge/fluids/capability/IFluidHandler$FluidAction;)Lnet/neoforged/neoforge/fluids/FluidStack;",
        ] {
            reg_ctx(loader, state, count, owner, "drain", drain_desc, |_, state, rt, args| {
                let handle = recv_handle(args)?;
                let requested = if drain_desc.starts_with("(I") {
                    i32_arg(args, 1)?.max(0)
                } else {
                    args.get(1).and_then(|v| v.as_ref()).and_then(|h| lock(state).fluid_stacks.get(&h.0).map(|fs| fs.1)).unwrap_or(0)
                };
                let simulate = action_name(state, args.get(2).and_then(|v| v.as_ref())).contains("SIMULATE");
                let mut st = lock(state);
                let mut drained = (JValue::Null, 0);
                let tank_info = {
                    let tanks = st.fluid_handlers.entry(handle.0).or_default();
                    tanks.first().cloned()
                };
                if let Some((fh, amount, _)) = tank_info {
                    let take = requested.min(amount);
                    let fluid = fh.as_ref().and_then(|h| st.fluid_stacks.get(&h.0).map(|fs| fs.0)).unwrap_or(JValue::Null);
                    if !simulate {
                        if let Some(tanks) = st.fluid_handlers.get_mut(&handle.0)
                            && let Some(tank) = tanks.first_mut() {
                                tank.1 -= take;
                            }
                        if let Some(h) = fh.as_ref()
                            && let Some(fs) = st.fluid_stacks.get_mut(&h.0) { fs.1 = amount - take; }
                    }
                    drained = (fluid, take);
                }
                let out = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
                st.fluid_stacks.insert(out.0, drained);
                Ok(Some(JValue::Ref(out)))
            });
        }
        for (method, desc) in [
            ("getFluidInTank", "(I)Lnet/neoforged/neoforge/fluids/FluidStack;"),
            ("getTankCapacity", "(I)I"),
        ] {
            reg(loader, state, count, owner, method, desc, move |state, rt, args| {
                let handle = recv_handle(args)?;
                let index = i32_arg(args, 1)?.max(0) as usize;
                let tank = lock(state).fluid_handlers.get(&handle.0).and_then(|t| t.get(index)).cloned();
                if method == "getTankCapacity" {
                    return Ok(Some(JValue::I32(tank.map_or(0, |t| t.2))));
                }
                let (fluid_handle, amount) = tank.map_or((None, 0), |(fh, amount, _)| (fh.as_ref(), amount));
                let fluid = fluid_handle.and_then(|h| lock(state).fluid_stacks.get(&h.0).map(|fs| fs.0)).unwrap_or(JValue::Null);
                let out = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
                lock(state).fluid_stacks.insert(out.0, (fluid, amount));
                Ok(Some(JValue::Ref(out)))
            });
        }
    }
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "applyComponents", "(Lnet/minecraft/core/component/DataComponentPatch;)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let patch = args.get(1).copied().unwrap_or(JValue::Null);
        lock(state).object_props.entry(handle.0).or_default().insert("components_patch".to_owned(), patch);
        Ok(None)
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "copyWithAmount", "(I)Lnet/neoforged/neoforge/fluids/FluidStack;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let fluid = lock(state).fluid_stacks.get(&handle.0).map_or(JValue::Null, |fs| fs.0);
        let amount = i32_arg(args, 1)?.max(0);
        let out = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
        lock(state).fluid_stacks.insert(out.0, (fluid, amount));
        Ok(Some(JValue::Ref(out)))
    });
    reg(loader, state, count, "net/neoforged/neoforge/network/handling/IPayloadContext", "flow", "()Lnet/minecraft/network/protocol/PacketFlow;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "flow");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let out = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        lock(state).enums.insert(out.0, ("CLIENTBOUND".to_owned(), 0));
        set_object_prop(&mut lock(state), handle, "flow", JValue::Ref(out));
        Ok(Some(JValue::Ref(out)))
    });
    for (owner, method, desc) in [
        ("net/neoforged/neoforge/network/event/RegisterPayloadHandlersEvent", "registrar", "(Ljava/lang/String;)Lnet/neoforged/neoforge/network/registration/PayloadRegistrar;"),
        ("net/neoforged/neoforge/network/registration/PayloadRegistrar", "versioned", "(Ljava/lang/String;)Lnet/neoforged/neoforge/network/registration/PayloadRegistrar;"),
        ("net/neoforged/neoforge/network/registration/PayloadRegistrar", "playToClient", "(Lnet/minecraft/network/protocol/common/custom/CustomPacketPayload$Type;Lnet/minecraft/network/codec/StreamCodec;Lnet/neoforged/neoforge/network/handling/IPayloadHandler;)Lnet/neoforged/neoforge/network/registration/PayloadRegistrar;"),
        ("net/neoforged/neoforge/network/registration/PayloadRegistrar", "playToServer", "(Lnet/minecraft/network/protocol/common/custom/CustomPacketPayload$Type;Lnet/minecraft/network/codec/StreamCodec;Lnet/neoforged/neoforge/network/handling/IPayloadHandler;)Lnet/neoforged/neoforge/network/registration/PayloadRegistrar;"),
    ] {
        let method_owned = method.to_owned();
        reg(loader, state, count, owner, method, desc, move |state, rt, args| {
            if method_owned == "registrar" {
                let handle = recv_handle(args)?;
                let version = str_arg(rt, args, 1)?;
                let registrar = rt.heap.alloc_instance(ClassId::OBJECT, 0);
                let mut st = lock(state);
                st.object_props.entry(registrar.0).or_default().insert("version".to_owned(), JValue::Ref(rt.heap.alloc_string(version)));
                st.object_props.entry(handle.0).or_default().insert("registrar".to_owned(), JValue::Ref(registrar));
                return Ok(Some(JValue::Ref(registrar)));
            }
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            let props = st.object_props.entry(handle.0).or_default();
            if method_owned == "versioned" {
                props.insert("version".to_owned(), args.get(1).copied().unwrap_or(JValue::Null));
            } else {
                props.insert("payload_type".to_owned(), args.get(1).copied().unwrap_or(JValue::Null));
                props.insert("codec".to_owned(), args.get(2).copied().unwrap_or(JValue::Null));
                props.insert("handler".to_owned(), args.get(3).copied().unwrap_or(JValue::Null));
            }
            Ok(Some(JValue::Ref(handle)))
        });
    }
    for (owner, method, desc) in [
        ("net/neoforged/neoforge/event/entity/living/LivingDeathEvent", "getEntity", "()Lnet/minecraft/world/entity/LivingEntity;"),
        ("net/neoforged/neoforge/event/entity/living/LivingDropsEvent", "getEntity", "()Lnet/minecraft/world/entity/LivingEntity;"),
        ("net/neoforged/neoforge/event/entity/living/LivingDropsEvent", "getDrops", "()Ljava/util/Collection;"),
        ("net/neoforged/neoforge/event/entity/living/LivingDropsEvent", "getSource", "()Lnet/minecraft/world/damagesource/DamageSource;"),
        ("net/neoforged/neoforge/event/entity/player/ItemTooltipEvent", "getItemStack", "()Lnet/minecraft/world/item/ItemStack;"),
        ("net/neoforged/neoforge/event/entity/player/ItemTooltipEvent", "getToolTip", "()Ljava/util/List;"),
        ("net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$LeftClickBlock", "getSide", "()Lnet/neoforged/fml/LogicalSide;"),
        ("net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickBlock", "getHitVec", "()Lnet/minecraft/world/phys/BlockHitResult;"),
        ("net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickBlock", "setCancellationResult", "(Lnet/minecraft/world/InteractionResult;)V"),
        ("net/neoforged/neoforge/event/entity/player/PlayerInteractEvent$RightClickBlock", "setUseItem", "(Lnet/neoforged/neoforge/common/util/TriState;)V"),
        ("net/neoforged/neoforge/event/server/ServerAboutToStartEvent", "getServer", "()Lnet/minecraft/server/MinecraftServer;"),
    ] {
        let method_owned = method.to_owned();
        reg(loader, state, count, owner, method, desc, move |state, rt, args| {
            let handle = recv_handle(args)?;
            if method_owned.starts_with("set") {
                let value = args.get(1).copied().unwrap_or(JValue::Null);
                lock(state).object_props.entry(handle.0).or_default().insert(method_owned.clone(), value);
                return Ok(None);
            }
            let existing = object_prop_get(&lock(state), handle, "event_data");
            let map = existing.as_ref().and_then(|h| lock(state).maps.get(&h.0).cloned()).unwrap_or_default();
            if let Some(value) = map.get(&method_owned).copied() { return Ok(Some(value)); }
            let value = match method_owned.as_str() {
                "getDrops" | "getToolTip" => {
                    let list = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
                    lock(state).lists.insert(list.0, Vec::new());
                    JValue::Ref(list)
                }
                "getItemStack" => { let mut st = lock(state); empty_item_stack(rt, &mut st) }
                _ => {
                    let out = rt.heap.alloc_instance(ClassId::OBJECT, 0);
                    lock(state).object_props.entry(out.0).or_default();
                    JValue::Ref(out)
                }
            };
            Ok(Some(value))
        });
    }
    for field in [
        "WOOD", "GRAVEL", "GRASS", "STONE", "METAL", "GLASS", "WOOL", "SAND", "SNOW",
        "POWDER_SNOW", "LADDER", "ANVIL", "SLIME_BLOCK", "HONEY_BLOCK", "CROP",
        "HARD_CROP", "VINE", "NETHER_WART", "LANTERN", "STEM", "NYLIUM", "FUNGUS",
        "ROOTS", "SHROOMLIGHT", "WEEPING_VINES", "TWISTING_VINES", "SOUL_SAND",
        "SOUL_SOIL", "BASALT", "NETHERRACK", "NETHER_BRICKS", "NETHER_SPROUTS",
        "NETHER_ORE", "BONE_BLOCK", "NETHERITE_BLOCK", "ANCIENT_DEBRIS", "LODESTONE",
        "CHAIN", "NETHER_GOLD_ORE", "GILDED_BLACKSTONE", "CANDLE", "AMETHYST_BLOCK",
        "AMETHYST_CLUSTER", "TUFF", "CALCITE", "DRIPSTONE_BLOCK", "POINTED_DRIPSTONE",
        "COPPER", "COPPER_BULB", "COPPER_GRATE", "COPPER_DOOR", "COPPER_TRAPDOOR",
        "SPRUCE_WOOD", "INTENTIONALLY_EMPTY", "EMPTY",
    ] {
        let captured = state.clone();
        let field_owned = field.to_owned();
        loader.register_static_field_factory("net/minecraft/world/level/block/SoundType", field, "Lnet/minecraft/world/level/block/SoundType;", Arc::new(move |rt| {
            let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
            lock(&captured).object_props.entry(handle.0).or_default().insert("name".to_owned(), JValue::Ref(rt.heap.alloc_string(field_owned.clone())));
            JValue::Ref(handle)
        }));
    }
    for (field, rgb) in [
        ("COLOR_WHITE", 0xFFFF_FFFF_u32 as i32),
        ("COLOR_LIGHT_GRAY", 0xFFA0_A0A0_u32 as i32),
        ("COLOR_GRAY", 0xFF80_8080_u32 as i32),
        ("COLOR_DARK_GRAY", 0xFF40_4040_u32 as i32),
        ("COLOR_BLACK", 0xFF00_0000_u32 as i32),
        ("COLOR_RED", 0xFFA0_2727_u32 as i32),
        ("COLOR_PINK", 0xFFD8_8C8C_u32 as i32),
        ("COLOR_ORANGE", 0xFFD8_7D33_u32 as i32),
        ("COLOR_YELLOW", 0xFFE5_E533_u32 as i32),
        ("COLOR_GREEN", 0xFF49_4959_u32 as i32),
        ("COLOR_LIME", 0xFF70_B919_u32 as i32),
        ("COLOR_CYAN", 0xFF4C_7F99_u32 as i32),
        ("COLOR_LIGHT_BLUE", 0xFF66_99D8_u32 as i32),
        ("COLOR_BLUE", 0xFF3C_44AA_u32 as i32),
        ("COLOR_PURPLE", 0xFF89_32B8_u32 as i32),
        ("COLOR_MAGENTA", 0xFFB0_4BCD_u32 as i32),
        ("COLOR_BROWN", 0xFF72_4729_u32 as i32),
        ("COLOR_LIGHT_GREEN", 0xFF80_B280_u32 as i32),
        ("COLOR_TERRACOTTA", 0xFF9C_6043_u32 as i32),
        ("COLOR_NONE", 0xFF00_0000_u32 as i32),
    ] {
        let captured = state.clone();
        loader.register_static_field_factory("net/minecraft/world/level/material/MapColor", field, "Lnet/minecraft/world/level/material/MapColor;", Arc::new(move |rt| {
            let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
            let mut st = lock(&captured);
            let props = st.object_props.entry(handle.0).or_default();
            props.insert("rgb".to_owned(), JValue::I32(rgb));
            props.insert("col".to_owned(), JValue::I32(rgb));
            JValue::Ref(handle)
        }));
    }
    for (owner, field, kind) in [
        ("net/minecraft/core/UUIDUtil", "CODEC", "STRING"),
        ("net/minecraft/resources/ResourceLocation", "CODEC", "STRING"),
        ("net/minecraft/core/BlockPos", "CODEC", "INT"),
        ("net/minecraft/core/Direction", "CODEC", "STRING"),
        ("net/minecraft/nbt/CompoundTag", "CODEC", "STRING"),
        ("net/minecraft/world/item/ItemStack", "CODEC", "STRING"),
        ("net/minecraft/world/item/ItemStack", "OPTIONAL_CODEC", "STRING"),
        ("net/minecraft/world/item/ItemStack", "STRICT_CODEC", "STRING"),
        ("net/minecraft/world/item/crafting/Ingredient", "CODEC", "STRING"),
        ("net/minecraft/world/item/crafting/Ingredient", "CODEC_NONEMPTY", "STRING"),
        ("net/minecraft/world/item/crafting/Ingredient", "CODEC_EMPTY", "STRING"),
        ("net/neoforged/neoforge/fluids/FluidStack", "CODEC", "STRING"),
        ("net/neoforged/neoforge/fluids/FluidStack", "OPTIONAL_CODEC", "STRING"),
    ] {
        let captured = state.clone();
        let kind_owned = kind.to_owned();
        loader.register_static_field_factory(owner, field, "Lcom/mojang/serialization/Codec;", Arc::new(move |rt| {
            let mut st = lock(&captured);
            alloc_codec(rt, &mut st, CodecData::Primitive(kind_owned.clone()))
        }));
    }
    for owner in [
        "net/minecraft/resources/ResourceLocation",
        "net/minecraft/core/BlockPos",
        "net/minecraft/core/Direction",
        "net/minecraft/nbt/CompoundTag",
        "net/minecraft/world/item/ItemStack",
        "net/minecraft/world/item/crafting/Ingredient",
        "net/neoforged/neoforge/fluids/FluidStack",
    ] {
        let captured = state.clone();
        loader.register_static_field_factory(owner, "STREAM_CODEC", "Lnet/minecraft/network/codec/StreamCodec;", Arc::new(move |rt| {
            let mut st = lock(&captured);
            alloc_stream_codec(rt, &mut st, StreamCodecData::Unit(JValue::Null))
        }));
    }
    for (owner, field, name) in [
        ("java/lang/Boolean", "TYPE", "boolean"),
        ("java/lang/Integer", "TYPE", "int"),
        ("java/lang/Long", "TYPE", "long"),
        ("java/lang/Double", "TYPE", "double"),
        ("java/lang/Float", "TYPE", "float"),
        ("java/lang/Byte", "TYPE", "byte"),
        ("java/lang/Short", "TYPE", "short"),
        ("java/lang/Character", "TYPE", "char"),
        ("java/lang/Void", "TYPE", "void"),
    ] {
        loader.register_context_field(owner, field, "Ljava/lang/Class;", Arc::new(move |loader, rt| {
            loader.class_object_for_name(name, rt)
        }));
    }
    {
        let captured = state.clone();
        loader.register_static_field_factory("net/minecraft/world/item/crafting/Ingredient", "CONTENTS_STREAM_CODEC", "Lnet/minecraft/network/codec/StreamCodec;", Arc::new(move |rt| {
            let mut st = lock(&captured);
            alloc_stream_codec(rt, &mut st, StreamCodecData::Unit(JValue::Null))
        }));
    }
    {
        let captured = state.clone();
        loader.register_static_field_factory("net/minecraft/world/level/block/Block", "stateDefinition", "Lnet/minecraft/world/level/block/state/StateDefinition;", Arc::new(move |rt| {
            let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
            let mut st = lock(&captured);
            st.maps.entry(handle.0).or_default();
            st.object_props.entry(handle.0).or_default();
            JValue::Ref(handle)
        }));
        let _ = captured;
    }
    {
        let captured = state.clone();
        loader.register_static_field_factory("net/minecraft/util/Unit", "INSTANCE", "Lnet/minecraft/util/Unit;", Arc::new(move |rt| {
            let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
            lock(&captured).object_props.entry(handle.0).or_default();
            JValue::Ref(handle)
        }));
    }
    {
        let captured = state.clone();
        loader.register_static_field_factory("net/minecraft/core/UUIDUtil", "STREAM_CODEC", "Lnet/minecraft/network/codec/StreamCodec;", Arc::new(move |rt| {
            let mut st = lock(&captured);
            alloc_stream_codec(rt, &mut st, StreamCodecData::Primitive("UUID".to_owned()))
        }));
    }


    // ---- Thin Native Host-Boundary: commands / server / loader lifecycle ----
    reg(loader, state, count, "net/minecraft/commands/Commands", "literal", "(Ljava/lang/String;)Lcom/mojang/brigadier/builder/LiteralArgumentBuilder;", |state, rt, args| {
        let literal = args.first().copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        Ok(Some(alloc_literal_builder(rt, &mut st, literal)))
    });
    for owner in [
        "com/mojang/brigadier/builder/LiteralArgumentBuilder",
        "com/mojang/brigadier/builder/ArgumentBuilder",
    ] {
        for desc in [
            "(Ljava/util/function/Predicate;)Lcom/mojang/brigadier/builder/LiteralArgumentBuilder;",
            "(Ljava/util/function/Predicate;)Lcom/mojang/brigadier/builder/ArgumentBuilder;",
        ] {
            reg(loader, state, count, owner, "requires", desc, |state, _, args| {
                let handle = recv_handle(args)?;
                let requirement = args.get(1).copied().unwrap_or(JValue::Null);
                lock(state).object_props.entry(handle.0).or_default().insert("requirement".to_owned(), requirement);
                Ok(Some(JValue::Ref(handle)))
            });
        }
        for desc in [
            "(Lcom/mojang/brigadier/builder/ArgumentBuilder;)Lcom/mojang/brigadier/builder/LiteralArgumentBuilder;",
            "(Lcom/mojang/brigadier/builder/ArgumentBuilder;)Lcom/mojang/brigadier/builder/ArgumentBuilder;",
        ] {
            reg(loader, state, count, owner, "then", desc, |state, _, args| {
                let handle = recv_handle(args)?;
                let child = args.get(1).copied().unwrap_or(JValue::Null);
                let mut st = lock(state);
                let children = st.object_props.get(&handle.0).and_then(|props| props.get("children")).and_then(|value| value.as_ref());
                if let Some(children) = children {
                    st.lists.entry(children.0).or_default().push(child);
                }
                Ok(Some(JValue::Ref(handle)))
            });
        }
        for desc in [
            "(Lcom/mojang/brigadier/Command;)Lcom/mojang/brigadier/builder/LiteralArgumentBuilder;",
            "(Lcom/mojang/brigadier/Command;)Lcom/mojang/brigadier/builder/ArgumentBuilder;",
        ] {
            reg(loader, state, count, owner, "executes", desc, |state, _, args| {
                let handle = recv_handle(args)?;
                let command = args.get(1).copied().unwrap_or(JValue::Null);
                lock(state).object_props.entry(handle.0).or_default().insert("command".to_owned(), command);
                Ok(Some(JValue::Ref(handle)))
            });
        }
        reg(loader, state, count, owner, "getRequirement", "()Ljava/util/function/Predicate;", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(object_prop_get(&lock(state), handle, "requirement")))
        });
        reg(loader, state, count, owner, "getCommand", "()Lcom/mojang/brigadier/Command;", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(object_prop_get(&lock(state), handle, "command")))
        });
        reg(loader, state, count, owner, "getArguments", "()Ljava/util/Collection;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let existing = object_prop_get(&lock(state), handle, "children");
            if !is_null_value(existing) {
                return Ok(Some(existing));
            }
            let list = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
            let mut st = lock(state);
            st.lists.insert(list.0, Vec::new());
            set_object_prop(&mut st, handle, "children", JValue::Ref(list));
            Ok(Some(JValue::Ref(list)))
        });
    }
    for owner in [
        "com/mojang/brigadier/builder/LiteralArgumentBuilder",
        "com/mojang/brigadier/builder/ArgumentBuilder",
    ] {
        reg(loader, state, count, owner, "getLiteral", "()Ljava/lang/String;", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(object_prop_get(&lock(state), handle, "literal")))
        });
    }
    reg(loader, state, count, "net/minecraft/commands/CommandSourceStack", "hasPermission", "(I)Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let required = i32_arg(args, 1)?;
        let st = lock(state);
        let props = st.object_props.get(&handle.0);
        let level = props
            .and_then(|props| props.get("permission_level").or_else(|| props.get("permissionLevel")))
            .and_then(|value| value.as_i32())
            .unwrap_or(4);
        Ok(Some(JValue::I32(i32::from(level >= required))))
    });
    reg(loader, state, count, "net/minecraft/commands/CommandSourceStack", "withPermission", "(I)Lnet/minecraft/commands/CommandSourceStack;", |state, _, args| {
        let handle = recv_handle(args)?;
        let level = i32_arg(args, 1)?;
        lock(state).object_props.entry(handle.0).or_default().insert("permission_level".to_owned(), JValue::I32(level));
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "net/minecraft/server/MinecraftServer", "getPlayerList", "()Lnet/minecraft/server/players/PlayerList;", |state, rt, args| {
        let server = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), server, "player_list");
        if !is_null_value(existing) {
            return Ok(Some(existing));
        }
        let player_list = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let players = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
        let mut st = lock(state);
        st.lists.insert(players.0, Vec::new());
        let props = st.object_props.entry(player_list.0).or_default();
        props.insert("players".to_owned(), JValue::Ref(players));
        set_object_prop(&mut st, server, "player_list", JValue::Ref(player_list));
        Ok(Some(JValue::Ref(player_list)))
    });
    reg(loader, state, count, "net/minecraft/server/players/PlayerList", "getPlayers", "()Ljava/util/List;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "players");
        if !is_null_value(existing) {
            return Ok(Some(existing));
        }
        let players = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
        let mut st = lock(state);
        st.lists.insert(players.0, Vec::new());
        set_object_prop(&mut st, handle, "players", JValue::Ref(players));
        Ok(Some(JValue::Ref(players)))
    });
    reg(loader, state, count, "net/minecraft/server/players/PlayerList", "getPlayerCount", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        let count = object_prop_get(&st, handle, "players")
            .as_ref()
            .and_then(|players| st.lists.get(&players.0))
            .map_or(0, |list| list.len() as i32);
        Ok(Some(JValue::I32(count)))
    });
    reg(loader, state, count, "java/util/concurrent/CompletableFuture", "isDone", "()Z", |state, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(JValue::I32(i32::from(object_prop_int(&lock(state), handle, "completed", 0) != 0))))
    });
    reg(loader, state, count, "java/util/concurrent/CompletableFuture", "isCompletedExceptionally", "()Z", |_, _, _| Ok(Some(JValue::I32(0))));
    reg(loader, state, count, "java/util/concurrent/CompletableFuture", "isCancelled", "()Z", |_, _, _| Ok(Some(JValue::I32(0))));
    reg(loader, state, count, "java/util/concurrent/CompletableFuture", "join", "()Ljava/lang/Object;", |state, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(object_prop_get(&lock(state), handle, "result")))
    });
    reg(loader, state, count, "java/util/concurrent/CompletableFuture", "get", "()Ljava/lang/Object;", |state, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(object_prop_get(&lock(state), handle, "result")))
    });
    reg(loader, state, count, "java/util/concurrent/CompletableFuture", "complete", "(Ljava/lang/Object;)Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let result = args.get(1).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let props = st.object_props.entry(handle.0).or_default();
        let was_completed = props.get("completed").and_then(|value| value.as_i32()).unwrap_or(0) != 0;
        if !was_completed {
            props.insert("completed".to_owned(), JValue::I32(1));
            props.insert("result".to_owned(), result);
        }
        Ok(Some(JValue::I32(i32::from(!was_completed))))
    });
    reg(loader, state, count, "java/util/concurrent/CompletableFuture", "completedFuture", "(Ljava/lang/Object;)Ljava/util/concurrent/CompletableFuture;", |state, rt, args| {
        let result = args.first().copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        Ok(Some(alloc_completed_future(rt, &mut st, result)))
    });
    for owner in [
        "net/neoforged/fml/event/lifecycle/FMLClientSetupEvent",
        "net/neoforged/fml/event/lifecycle/FMLCommonSetupEvent",
        "net/neoforged/fml/event/lifecycle/FMLDedicatedServerSetupEvent",
    ] {
        reg_ctx(loader, state, count, owner, "enqueueWork", "(Ljava/lang/Runnable;)Ljava/util/concurrent/CompletableFuture;", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let runnable = args.get(1).copied().unwrap_or(JValue::Null);
            if !is_null_value(runnable) {
                match invoke_object_method(loader, rt, runnable, "run", "()V", &[]) {
                    Ok(_) => {}
                    Err(err) => {
                        if runnable.as_ref().is_some_and(|handle| loader.lambda_of(handle).is_some()) {
                            return Err(err);
                        }
                        loader
                            .invoke_static("java/lang/Runnable", "run", "()V", &[runnable], rt)
                            .map_err(|err| err.to_string())?;
                    }
                }
            }
            let mut st = lock(state);
            let count = object_prop_int(&st, handle, "work_items", 0) + 1;
            st.object_props.entry(handle.0).or_default().insert("work_items".to_owned(), JValue::I32(count));
            let future = alloc_completed_future(rt, &mut st, JValue::Null);
            Ok(Some(future))
        });
    }

    // ---- Wave #3: top Pareto thin native host-boundary bridges ----
    // Commands / Brigadier argument builders.
    reg(loader, state, count, "net/minecraft/commands/Commands", "argument", "(Ljava/lang/String;Lcom/mojang/brigadier/arguments/ArgumentType;)Lcom/mojang/brigadier/builder/RequiredArgumentBuilder;", |state, rt, args| {
        let name = args.first().copied().unwrap_or(JValue::Null);
        let argument_type = args.get(1).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        Ok(Some(alloc_argument_builder(rt, &mut st, name, argument_type)))
    });
    {
        let builder_owner = "com/mojang/brigadier/builder/RequiredArgumentBuilder";
        for return_owner in [
            "com/mojang/brigadier/builder/RequiredArgumentBuilder",
            "com/mojang/brigadier/builder/ArgumentBuilder",
        ] {
            let requires_desc = format!("(Ljava/util/function/Predicate;)L{return_owner};");
            reg(loader, state, count, builder_owner, "requires", &requires_desc, |state, _, args| {
                let handle = recv_handle(args)?;
                let requirement = args.get(1).copied().unwrap_or(JValue::Null);
                lock(state)
                    .object_props
                    .entry(handle.0)
                    .or_default()
                    .insert("requirement".to_owned(), requirement);
                Ok(Some(JValue::Ref(handle)))
            });
            let then_desc = format!("(Lcom/mojang/brigadier/builder/ArgumentBuilder;)L{return_owner};");
            reg(loader, state, count, builder_owner, "then", &then_desc, |state, rt, args| {
                let handle = recv_handle(args)?;
                let child = args.get(1).copied().unwrap_or(JValue::Null);
                let mut st = lock(state);
                let children = st
                    .object_props
                    .get(&handle.0)
                    .and_then(|props| props.get("children"))
                    .and_then(|value| value.as_ref())
                    .map(|children| children.0);
                if let Some(children) = children {
                    st.lists.entry(children).or_default().push(child);
                } else {
                    let list = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
                    st.lists.insert(list.0, vec![child]);
                    set_object_prop(&mut st, handle, "children", JValue::Ref(list));
                }
                Ok(Some(JValue::Ref(handle)))
            });
            let executes_desc = format!("(Lcom/mojang/brigadier/Command;)L{return_owner};");
            reg(loader, state, count, builder_owner, "executes", &executes_desc, |state, _, args| {
                let handle = recv_handle(args)?;
                let command = args.get(1).copied().unwrap_or(JValue::Null);
                lock(state)
                    .object_props
                    .entry(handle.0)
                    .or_default()
                    .insert("command".to_owned(), command);
                Ok(Some(JValue::Ref(handle)))
            });
            let suggests_desc = format!("(Lcom/mojang/brigadier/suggestion/SuggestionProvider;)L{return_owner};");
            reg(loader, state, count, builder_owner, "suggests", &suggests_desc, |state, _, args| {
                let handle = recv_handle(args)?;
                let provider = args.get(1).copied().unwrap_or(JValue::Null);
                lock(state)
                    .object_props
                    .entry(handle.0)
                    .or_default()
                    .insert("suggestion_provider".to_owned(), provider);
                Ok(Some(JValue::Ref(handle)))
            });
        }
        reg(loader, state, count, builder_owner, "getName", "()Ljava/lang/String;", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(object_prop_get(&lock(state), handle, "name")))
        });
        reg(loader, state, count, builder_owner, "getType", "()Lcom/mojang/brigadier/arguments/ArgumentType;", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(object_prop_get(&lock(state), handle, "argument_type")))
        });
        reg(loader, state, count, builder_owner, "getRequirement", "()Ljava/util/function/Predicate;", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(object_prop_get(&lock(state), handle, "requirement")))
        });
        reg(loader, state, count, builder_owner, "getCommand", "()Lcom/mojang/brigadier/Command;", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(object_prop_get(&lock(state), handle, "command")))
        });
        reg(loader, state, count, builder_owner, "getArguments", "()Ljava/util/Collection;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let existing = object_prop_get(&lock(state), handle, "children");
            if !is_null_value(existing) {
                return Ok(Some(existing));
            }
            let list = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
            let mut st = lock(state);
            st.lists.insert(list.0, Vec::new());
            set_object_prop(&mut st, handle, "children", JValue::Ref(list));
            Ok(Some(JValue::Ref(list)))
        });
        reg(loader, state, count, builder_owner, "getSuggestionsProvider", "()Lcom/mojang/brigadier/suggestion/SuggestionProvider;", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(object_prop_get(&lock(state), handle, "suggestion_provider")))
        });
    }

    // Player / Entity / LivingEntity / Inventory host boundary.
    for owner in [
        "net/minecraft/world/entity/Entity",
        "net/minecraft/world/entity/player/Player",
        "net/minecraft/world/entity/LivingEntity",
        "net/minecraft/server/level/ServerPlayer",
        "net/minecraft/world/entity/item/ItemEntity",
    ] {
        reg(loader, state, count, owner, "blockPosition", "()Lnet/minecraft/core/BlockPos;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let st = lock(state);
            let coords = (
                entity_coord(&st, handle, "x").floor() as i32,
                entity_coord(&st, handle, "y").floor() as i32,
                entity_coord(&st, handle, "z").floor() as i32,
            );
            drop(st);
            let mut st = lock(state);
            Ok(Some(JValue::Ref(alloc_block_pos(rt, &mut st, coords))))
        });
        reg(loader, state, count, owner, "position", "()Lnet/minecraft/world/phys/Vec3;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let (x, y, z) = {
                let st = lock(state);
                (
                    entity_coord(&st, handle, "x"),
                    entity_coord(&st, handle, "y"),
                    entity_coord(&st, handle, "z"),
                )
            };
            let pos = rt.heap.alloc_instance(SHIM_CLASS_VEC3, 0);
            lock(state).vec3s.insert(pos.0, (x, y, z));
            Ok(Some(JValue::Ref(pos)))
        });
        reg(loader, state, count, owner, "isRemoved", "()Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let removed = object_prop_int(&lock(state), handle, "removed", 0) != 0;
            Ok(Some(JValue::I32(i32::from(removed))))
        });
        reg(loader, state, count, owner, "discard", "()V", |state, _, args| {
            let handle = recv_handle(args)?;
            set_object_prop(&mut lock(state), handle, "removed", JValue::I32(1));
            Ok(None)
        });
        reg(loader, state, count, owner, "getUUID", "()Ljava/util/UUID;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let existing = object_prop_get(&lock(state), handle, "uuid");
            if !is_null_value(existing) {
                return Ok(Some(existing));
            }
            let mut st = lock(state);
            let (msb, lsb) = next_uuid_bits(&mut st);
            let uuid = alloc_uuid(rt, &mut st, msb, lsb);
            set_object_prop(&mut st, handle, "uuid", uuid);
            Ok(Some(uuid))
        });
        reg(loader, state, count, owner, "getId", "()I", |state, _, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            let id = entity_id_value(&mut st, handle);
            Ok(Some(JValue::I32(id)))
        });
    }

    for owner in [
        "net/minecraft/world/entity/player/Player",
        "net/minecraft/world/entity/LivingEntity",
        "net/minecraft/server/level/ServerPlayer",
    ] {
        reg(loader, state, count, owner, "getItemInHand", "(Lnet/minecraft/world/InteractionHand;)Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let hand = args.get(1).copied().unwrap_or(JValue::Null);
            let key = {
                let st = lock(state);
                interaction_hand_key(&st, hand)
            };
            let stored = {
                let st = lock(state);
                object_prop_get(&st, handle, &format!("hand:{key}"))
            };
            if !is_null_value(stored) {
                return Ok(Some(stored));
            }
            let mut st = lock(state);
            Ok(Some(empty_item_stack(rt, &mut st)))
        });
        reg(loader, state, count, owner, "setItemInHand", "(Lnet/minecraft/world/InteractionHand;Lnet/minecraft/world/item/ItemStack;)V", |state, _, args| {
            let handle = recv_handle(args)?;
            let hand = args.get(1).copied().unwrap_or(JValue::Null);
            let stack = args.get(2).copied().unwrap_or(JValue::Null);
            let key = {
                let st = lock(state);
                interaction_hand_key(&st, hand)
            };
            lock(state)
                .object_props
                .entry(handle.0)
                .or_default()
                .insert(format!("hand:{key}"), stack);
            Ok(None)
        });
        reg(loader, state, count, owner, "getMainHandItem", "()Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            Ok(Some(entity_hand_stack(rt, &mut st, handle, "MAIN_HAND")))
        });
        reg(loader, state, count, owner, "getOffhandItem", "()Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            Ok(Some(entity_hand_stack(rt, &mut st, handle, "OFF_HAND")))
        });
    }

    reg(loader, state, count, "net/minecraft/world/entity/player/Inventory", "getItem", "(I)Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let index = i32_arg(args, 1)?.max(0) as usize;
        let existing = lock(state)
            .containers
            .get(&handle.0)
            .and_then(|slots| slots.get(index))
            .copied();
        if let Some(stack) = existing
            && !is_null_value(stack)
        {
            return Ok(Some(stack));
        }
        let mut st = lock(state);
        Ok(Some(empty_item_stack(rt, &mut st)))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Inventory", "setItem", "(ILnet/minecraft/world/item/ItemStack;)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let index = i32_arg(args, 1)?.max(0) as usize;
        let value = args.get(2).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let mut slots = st.containers.get(&handle.0).cloned().unwrap_or_default();
        if slots.len() <= index {
            let empty = empty_item_stack(rt, &mut st);
            slots.resize(index + 1, empty);
        }
        slots[index] = value;
        st.containers.insert(handle.0, slots);
        Ok(None)
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Inventory", "getContainerSize", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        let size = lock(state).containers.get(&handle.0).map_or(0, |slots| slots.len() as i32);
        Ok(Some(JValue::I32(size)))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Inventory", "add", "(Lnet/minecraft/world/item/ItemStack;)Z", |state, rt, args| {
        let handle = recv_handle(args)?;
        let stack = args.get(1).copied().unwrap_or(JValue::Null);
        let Some(stack_handle) = stack.as_ref().filter(|handle| !handle.is_null()) else {
            return Ok(Some(JValue::I32(0)));
        };
        let mut st = lock(state);
        if item_count(rt, &st, stack_handle) <= 0 {
            return Ok(Some(JValue::I32(0)));
        }
        let mut slots = st.containers.get(&handle.0).cloned().unwrap_or_default();
        let mut placed = false;
        for slot in slots.iter_mut() {
            let empty = slot.as_ref().is_none_or(|handle| {
                st.item_stacks.get(&handle.0).copied().unwrap_or(0) <= 0
            });
            if empty {
                *slot = stack;
                placed = true;
                break;
            }
        }
        if !placed && slots.len() < 36 {
            slots.push(stack);
            placed = true;
        }
        st.containers.insert(handle.0, slots);
        Ok(Some(JValue::I32(i32::from(placed))))
    });
    reg(loader, state, count, "net/minecraft/world/entity/player/Inventory", "removeItem", "(II)Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let index = i32_arg(args, 1)?.max(0) as usize;
        let amount = i32_arg(args, 2)?.max(0);
        let mut st = lock(state);
        let existing = st
            .containers
            .get(&handle.0)
            .and_then(|slots| slots.get(index))
            .copied();
        let Some(existing_handle) = existing
            .and_then(|value| value.as_ref())
            .filter(|handle| !handle.is_null())
        else {
            return Ok(Some(empty_item_stack(rt, &mut st)));
        };
        let count = item_count(rt, &st, existing_handle);
        let removed = count.min(amount);
        if removed <= 0 {
            return Ok(Some(empty_item_stack(rt, &mut st)));
        }
        let copy = item_stack_copy(rt, &mut st, existing_handle);
        if let Some(copy_handle) = copy.as_ref() {
            set_item_count(rt, &mut st, copy_handle, removed);
        }
        let remaining = count - removed;
        if remaining <= 0 {
            let empty = empty_item_stack(rt, &mut st);
            if let Some(slots) = st.containers.get_mut(&handle.0)
                && index < slots.len()
            {
                slots[index] = empty;
            }
        } else {
            set_item_count(rt, &mut st, existing_handle, remaining);
        }
        Ok(Some(copy))
    });

    for owner in [
        "net/minecraft/world/entity/LivingEntity",
        "net/minecraft/world/entity/player/Player",
        "net/minecraft/server/level/ServerPlayer",
    ] {
        reg(loader, state, count, owner, "getHealth", "()F", |state, _, args| {
            let handle = recv_handle(args)?;
            let health = lock(state)
                .object_props
                .get(&handle.0)
                .and_then(|props| props.get("health"))
                .and_then(|value| value.as_f64())
                .unwrap_or(20.0);
            Ok(Some(JValue::F64(health)))
        });
        reg(loader, state, count, owner, "setHealth", "(F)V", |state, _, args| {
            let handle = recv_handle(args)?;
            let value = f64::from(f32_arg(args, 1)?);
            let mut st = lock(state);
            let max_health = st
                .object_props
                .get(&handle.0)
                .and_then(|props| props.get("max_health"))
                .and_then(|value| value.as_f64())
                .unwrap_or(20.0);
            let clamped = value.clamp(0.0, max_health);
            set_object_prop(&mut st, handle, "health", JValue::F64(clamped));
            Ok(None)
        });
        reg(loader, state, count, owner, "heal", "(F)V", |state, _, args| {
            let handle = recv_handle(args)?;
            let amount = f64::from(f32_arg(args, 1)?);
            let mut st = lock(state);
            let props = st.object_props.get(&handle.0).cloned().unwrap_or_default();
            let current = props
                .get("health")
                .and_then(|value| value.as_f64())
                .unwrap_or(20.0);
            let max_health = props
                .get("max_health")
                .and_then(|value| value.as_f64())
                .unwrap_or(20.0);
            if current > 0.0 {
                let healed = (current + amount).min(max_health);
                set_object_prop(&mut st, handle, "health", JValue::F64(healed));
            }
            Ok(None)
        });
        reg(loader, state, count, owner, "hurt", "(Lnet/minecraft/world/damagesource/DamageSource;F)Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let source = args.get(1).copied().unwrap_or(JValue::Null);
            let amount = f64::from(f32_arg(args, 2)?);
            let mut st = lock(state);
            let current = st
                .object_props
                .get(&handle.0)
                .and_then(|props| props.get("health"))
                .and_then(|value| value.as_f64())
                .unwrap_or(20.0);
            if current <= 0.0 || amount <= 0.0 {
                return Ok(Some(JValue::I32(0)));
            }
            let new_health = (current - amount).max(0.0);
            let props = st.object_props.entry(handle.0).or_default();
            props.insert("health".to_owned(), JValue::F64(new_health));
            props.insert("last_damage_source".to_owned(), source);
            props.insert("last_damage".to_owned(), JValue::F64(amount));
            Ok(Some(JValue::I32(1)))
        });
    }

    reg(loader, state, count, "net/minecraft/server/level/ServerPlayer", "sendSystemMessage", "(Lnet/minecraft/network/chat/Component;)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let message = args.get(1).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let props = st.object_props.entry(handle.0).or_default();
        props.insert("chat_message".to_owned(), message);
        let count = props
            .get("chat_message_count")
            .and_then(|value| value.as_i32())
            .unwrap_or(0)
            + 1;
        props.insert("chat_message_count".to_owned(), JValue::I32(count));
        Ok(None)
    });
    for owner in [
        "net/minecraft/world/entity/player/Player",
        "net/minecraft/server/level/ServerPlayer",
    ] {
        reg(loader, state, count, owner, "displayClientMessage", "(Lnet/minecraft/network/chat/Component;Z)V", |state, _, args| {
            let handle = recv_handle(args)?;
            let message = args.get(1).copied().unwrap_or(JValue::Null);
            let action_bar = bool_arg(args, 2);
            let mut st = lock(state);
            let props = st.object_props.entry(handle.0).or_default();
            if action_bar {
                props.insert("action_bar_message".to_owned(), message);
                let count = props
                    .get("action_bar_count")
                    .and_then(|value| value.as_i32())
                    .unwrap_or(0)
                    + 1;
                props.insert("action_bar_count".to_owned(), JValue::I32(count));
            } else {
                props.insert("chat_message".to_owned(), message);
                let count = props
                    .get("chat_message_count")
                    .and_then(|value| value.as_i32())
                    .unwrap_or(0)
                    + 1;
                props.insert("chat_message_count".to_owned(), JValue::I32(count));
            }
            Ok(None)
        });
    }

    reg(loader, state, count, "net/minecraft/world/entity/EntityType", "create", "(Lnet/minecraft/world/level/Level;)Lnet/minecraft/world/entity/Entity;", |state, rt, args| {
        let entity_type = recv_handle(args)?;
        let level = args.get(1).copied().unwrap_or(JValue::Null);
        let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let mut st = lock(state);
        let _ = entity_id_value(&mut st, handle);
        let props = st.object_props.entry(handle.0).or_default();
        props.insert("level".to_owned(), level);
        props.insert("entityType".to_owned(), JValue::Ref(entity_type));
        props.insert("entity_type".to_owned(), JValue::Ref(entity_type));
        props.insert("removed".to_owned(), JValue::I32(0));
        props.insert("x".to_owned(), JValue::F64(0.0));
        props.insert("y".to_owned(), JValue::F64(0.0));
        props.insert("z".to_owned(), JValue::F64(0.0));
        Ok(Some(JValue::Ref(handle)))
    });

    // World / chunk / random host boundary.
    for owner in [
        "net/minecraft/world/level/Level",
        "net/minecraft/server/level/ServerLevel",
    ] {
        reg(loader, state, count, owner, "getRandom", "()Lnet/minecraft/util/RandomSource;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            Ok(Some(level_random_value(rt, &mut st, handle)))
        });
        reg(loader, state, count, owner, "isLoaded", "(Lnet/minecraft/core/BlockPos;)Z", |state, rt, args| {
            let handle = recv_handle(args)?;
            let pos_handle = args
                .get(1)
                .and_then(|value| value.as_ref())
                .ok_or_else(|| "Level.isLoaded pos missing".to_owned())?;
            let st = lock(state);
            let coords = pos_of(rt, &st, pos_handle)
                .ok_or_else(|| "Level.isLoaded pos not BlockPos".to_owned())?;
            let chunk = (coords.0.div_euclid(16), coords.2.div_euclid(16));
            let loaded = st
                .levels
                .get(&handle.0)
                .is_some_and(|level| level.loaded_chunks.contains(&chunk));
            Ok(Some(JValue::I32(i32::from(loaded))))
        });
        reg(loader, state, count, owner, "hasChunk", "(II)Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let chunk_x = i32_arg(args, 1)?;
            let chunk_z = i32_arg(args, 2)?;
            let loaded = lock(state)
                .levels
                .get(&handle.0)
                .is_some_and(|level| level.loaded_chunks.contains(&(chunk_x, chunk_z)));
            Ok(Some(JValue::I32(i32::from(loaded))))
        });
        reg(loader, state, count, owner, "setBlockAndUpdate", "(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;)Z", |state, rt, args| {
            let level_handle = recv_handle(args)?;
            let pos_handle = args
                .get(1)
                .and_then(|value| value.as_ref())
                .ok_or_else(|| "Level.setBlockAndUpdate pos missing".to_owned())?;
            let block_state = args.get(2).copied().unwrap_or(JValue::Null);
            let mut st = lock(state);
            let coords = pos_of(rt, &st, pos_handle)
                .ok_or_else(|| "Level.setBlockAndUpdate pos not BlockPos".to_owned())?;
            let level = st.levels.entry(level_handle.0).or_default();
            level.blocks.insert(coords, block_state);
            level
                .loaded_chunks
                .insert((coords.0.div_euclid(16), coords.2.div_euclid(16)));
            Ok(Some(JValue::I32(1)))
        });
        reg(loader, state, count, owner, "removeBlock", "(Lnet/minecraft/core/BlockPos;Z)Z", |state, rt, args| {
            let level_handle = recv_handle(args)?;
            let pos_handle = args
                .get(1)
                .and_then(|value| value.as_ref())
                .ok_or_else(|| "Level.removeBlock pos missing".to_owned())?;
            let mut st = lock(state);
            let coords = pos_of(rt, &st, pos_handle)
                .ok_or_else(|| "Level.removeBlock pos not BlockPos".to_owned())?;
            let removed = st
                .levels
                .get_mut(&level_handle.0)
                .and_then(|level| level.blocks.remove(&coords))
                .is_some();
            Ok(Some(JValue::I32(i32::from(removed))))
        });
    }
    reg(loader, state, count, "net/minecraft/world/level/Level", "getChunkSource", "()Lnet/minecraft/world/level/chunk/ChunkSource;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let mut st = lock(state);
        Ok(Some(level_chunk_source_value(rt, &mut st, handle)))
    });
    for desc in [
        "()Lnet/minecraft/server/level/ServerChunkCache;",
        "()Lnet/minecraft/world/level/chunk/ChunkSource;",
    ] {
        reg(loader, state, count, "net/minecraft/server/level/ServerLevel", "getChunkSource", desc, |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            Ok(Some(level_chunk_source_value(rt, &mut st, handle)))
        });
    }

    // ByteBufCodecs operations / map / registry codecs.
    reg(loader, state, count, "net/minecraft/network/codec/ByteBufCodecs", "list", "()Lnet/minecraft/network/codec/StreamCodec$CodecOperation;", |state, rt, _| {
        let mut st = lock(state);
        Ok(Some(alloc_codec_operation(rt, &mut st, "list", JValue::Null, i32::MAX)))
    });
    reg(loader, state, count, "net/minecraft/network/codec/ByteBufCodecs", "list", "(I)Lnet/minecraft/network/codec/StreamCodec$CodecOperation;", |state, rt, args| {
        let max = i32_arg(args, 0)?.max(0);
        let mut st = lock(state);
        Ok(Some(alloc_codec_operation(rt, &mut st, "list", JValue::Null, max)))
    });
    reg(loader, state, count, "net/minecraft/network/codec/ByteBufCodecs", "collection", "(Ljava/util/function/IntFunction;)Lnet/minecraft/network/codec/StreamCodec$CodecOperation;", |state, rt, args| {
        let factory = args.first().copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        Ok(Some(alloc_codec_operation(rt, &mut st, "collection", factory, i32::MAX)))
    });
    reg(loader, state, count, "net/minecraft/network/codec/ByteBufCodecs", "map", "(Ljava/util/function/IntFunction;Lnet/minecraft/network/codec/StreamCodec;Lnet/minecraft/network/codec/StreamCodec;)Lnet/minecraft/network/codec/StreamCodec;", |state, rt, args| {
        let factory = args.first().copied().unwrap_or(JValue::Null);
        let key_codec = args
            .get(1)
            .and_then(|value| value.as_ref())
            .ok_or_else(|| "ByteBufCodecs.map key codec missing".to_owned())?;
        let value_codec = args
            .get(2)
            .and_then(|value| value.as_ref())
            .ok_or_else(|| "ByteBufCodecs.map value codec missing".to_owned())?;
        let mut st = lock(state);
        let codec = alloc_stream_codec(
            rt,
            &mut st,
            StreamCodecData::MapOf {
                key_codec: key_codec.0,
                value_codec: value_codec.0,
                _factory: factory,
            },
        );
        if let Some(handle) = codec.as_ref() {
            st.object_props
                .entry(handle.0)
                .or_default()
                .insert("factory".to_owned(), factory);
        }
        Ok(Some(codec))
    });
    reg(loader, state, count, "net/minecraft/network/codec/ByteBufCodecs", "fromCodecWithRegistries", "(Lcom/mojang/serialization/Codec;)Lnet/minecraft/network/codec/StreamCodec;", |state, rt, args| {
        let codec_handle = args.first().and_then(|value| value.as_ref()).map_or(0, |handle| handle.0);
        let mut st = lock(state);
        let codec = alloc_stream_codec(rt, &mut st, StreamCodecData::FromCodec(codec_handle));
        if let Some(handle) = codec.as_ref() {
            st.object_props
                .entry(handle.0)
                .or_default()
                .insert("with_registries".to_owned(), JValue::I32(1));
        }
        Ok(Some(codec))
    });
    reg(loader, state, count, "net/minecraft/network/codec/ByteBufCodecs", "registry", "(Lnet/minecraft/resources/ResourceKey;)Lnet/minecraft/network/codec/StreamCodec;", |state, rt, args| {
        let key = args.first().copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        let codec = alloc_stream_codec(rt, &mut st, StreamCodecData::Unit(JValue::Null));
        if let Some(handle) = codec.as_ref() {
            st.object_props
                .entry(handle.0)
                .or_default()
                .insert("registry_key".to_owned(), key);
        }
        Ok(Some(codec))
    });

    // Pack #4 continuation: end of pack 4.
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classloader::{ModClassLoader, SHIM_CLASS_BYTE_BUF};
    use crate::heap::CLASS_ITEM_STACK;
    use crate::mc_thunks::McRuntime;

    // ---------- minimal .class assembler for real lambda/enum/record bytecode ----------

    #[derive(Clone, PartialEq)]
    enum Cp {
        Utf8(String),
        Class(u16),
        Str(u16),
        Fieldref(u16, u16),
        Methodref(u16, u16),
        InterfaceMethodref(u16, u16),
        NameAndType(u16, u16),
        MethodHandle(u8, u16),
        MethodType(u16),
        InvokeDynamic(u16, u16),
    }

    #[derive(Default)]
    struct CpBuilder {
        entries: Vec<Option<Cp>>,
    }

    impl CpBuilder {
        fn new() -> Self {
            Self { entries: vec![None] }
        }

        fn push(&mut self, entry: Cp) -> u16 {
            if let Some(pos) = self
                .entries
                .iter()
                .position(|existing| existing.as_ref() == Some(&entry))
            {
                return pos as u16;
            }
            self.entries.push(Some(entry));
            (self.entries.len() - 1) as u16
        }

        fn utf8(&mut self, text: &str) -> u16 {
            self.push(Cp::Utf8(text.to_owned()))
        }

        fn class(&mut self, name: &str) -> u16 {
            let name_index = self.utf8(name);
            self.push(Cp::Class(name_index))
        }

        fn string(&mut self, text: &str) -> u16 {
            let utf8_index = self.utf8(text);
            self.push(Cp::Str(utf8_index))
        }

        fn nat(&mut self, name: &str, descriptor: &str) -> u16 {
            let name_index = self.utf8(name);
            let descriptor_index = self.utf8(descriptor);
            self.push(Cp::NameAndType(name_index, descriptor_index))
        }

        fn fieldref(&mut self, owner: &str, name: &str, descriptor: &str) -> u16 {
            let class_index = self.class(owner);
            let nat_index = self.nat(name, descriptor);
            self.push(Cp::Fieldref(class_index, nat_index))
        }

        fn methodref(&mut self, owner: &str, name: &str, descriptor: &str) -> u16 {
            let class_index = self.class(owner);
            let nat_index = self.nat(name, descriptor);
            self.push(Cp::Methodref(class_index, nat_index))
        }

        fn interface_methodref(&mut self, owner: &str, name: &str, descriptor: &str) -> u16 {
            let class_index = self.class(owner);
            let nat_index = self.nat(name, descriptor);
            self.push(Cp::InterfaceMethodref(class_index, nat_index))
        }

        fn method_handle(&mut self, kind: u8, methodref: u16) -> u16 {
            self.push(Cp::MethodHandle(kind, methodref))
        }

        fn method_type(&mut self, descriptor: &str) -> u16 {
            let descriptor_index = self.utf8(descriptor);
            self.push(Cp::MethodType(descriptor_index))
        }

        fn encode_table(&self, out: &mut Vec<u8>) {
            push_u2(out, self.entries.len() as u16);
            for entry in self.entries.iter().skip(1).flatten() {
                match entry {
                    Cp::Utf8(text) => {
                        out.push(1);
                        push_u2(out, text.len() as u16);
                        out.extend_from_slice(text.as_bytes());
                    }
                    Cp::Class(index) => {
                        out.push(7);
                        push_u2(out, *index);
                    }
                    Cp::Str(index) => {
                        out.push(8);
                        push_u2(out, *index);
                    }
                    Cp::Fieldref(class_index, nat_index) => {
                        out.push(9);
                        push_u2(out, *class_index);
                        push_u2(out, *nat_index);
                    }
                    Cp::Methodref(class_index, nat_index) => {
                        out.push(10);
                        push_u2(out, *class_index);
                        push_u2(out, *nat_index);
                    }
                    Cp::InterfaceMethodref(class_index, nat_index) => {
                        out.push(11);
                        push_u2(out, *class_index);
                        push_u2(out, *nat_index);
                    }
                    Cp::NameAndType(name_index, descriptor_index) => {
                        out.push(12);
                        push_u2(out, *name_index);
                        push_u2(out, *descriptor_index);
                    }
                    Cp::MethodHandle(kind, index) => {
                        out.push(15);
                        out.push(*kind);
                        push_u2(out, *index);
                    }
                    Cp::MethodType(index) => {
                        out.push(16);
                        push_u2(out, *index);
                    }
                    Cp::InvokeDynamic(bootstrap, nat_index) => {
                        out.push(18);
                        push_u2(out, *bootstrap);
                        push_u2(out, *nat_index);
                    }
                }
            }
        }
    }

    struct FieldSpec {
        access: u16,
        name: &'static str,
        descriptor: &'static str,
    }

    struct MethodSpec {
        access: u16,
        name: &'static str,
        descriptor: &'static str,
        max_stack: u16,
        max_locals: u16,
        code: Vec<u8>,
    }

    fn push_u2(out: &mut Vec<u8>, value: u16) {
        out.extend_from_slice(&value.to_be_bytes());
    }

    fn push_u4(out: &mut Vec<u8>, value: [u8; 4]) {
        out.extend_from_slice(&value);
    }

    fn ref_code(op: u8, index: u16) -> Vec<u8> {
        vec![op, (index >> 8) as u8, (index & 0xFF) as u8]
    }

    fn iface_code(index: u16, count: u8) -> Vec<u8> {
        vec![0xB9, (index >> 8) as u8, (index & 0xFF) as u8, count, 0]
    }

    fn ldc_code(index: u16) -> Vec<u8> {
        if index < 256 {
            vec![0x12, index as u8]
        } else {
            vec![0x13, (index >> 8) as u8, (index & 0xFF) as u8]
        }
    }

    fn invokedy_code(index: u16) -> Vec<u8> {
        vec![0xBA, (index >> 8) as u8, (index & 0xFF) as u8, 0, 0]
    }

    fn cat(parts: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        for part in parts {
            out.extend_from_slice(part);
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn build_class(
        cp: &mut CpBuilder,
        name: &str,
        super_name: &str,
        fields: Vec<FieldSpec>,
        methods: Vec<MethodSpec>,
        bootstraps: Vec<(u16, Vec<u16>)>,
    ) -> Vec<u8> {
        let this_index = cp.class(name);
        let super_index = cp.class(super_name);
        let code_index = cp.utf8("Code");
        let field_refs: Vec<(u16, u16, u16)> = fields
            .iter()
            .map(|field| (field.access, cp.utf8(field.name), cp.utf8(field.descriptor)))
            .collect();
        let method_refs: Vec<(u16, u16, u16)> = methods
            .iter()
            .map(|method| {
                (
                    method.access,
                    cp.utf8(method.name),
                    cp.utf8(method.descriptor),
                )
            })
            .collect();
        let bootstrap_name_index = if bootstraps.is_empty() {
            0
        } else {
            cp.utf8("BootstrapMethods")
        };
        let mut out: Vec<u8> = Vec::new();
        push_u4(&mut out, [0xCA, 0xFE, 0xBA, 0xBE]);
        push_u2(&mut out, 0);
        push_u2(&mut out, 65);
        cp.encode_table(&mut out);
        push_u2(&mut out, 0x0021);
        push_u2(&mut out, this_index);
        push_u2(&mut out, super_index);
        push_u2(&mut out, 0);
        push_u2(&mut out, field_refs.len() as u16);
        for (access, name_index, descriptor_index) in &field_refs {
            push_u2(&mut out, *access);
            push_u2(&mut out, *name_index);
            push_u2(&mut out, *descriptor_index);
            push_u2(&mut out, 0);
        }
        push_u2(&mut out, method_refs.len() as u16);
        for (method, (access, name_index, descriptor_index)) in methods.iter().zip(&method_refs) {
            push_u2(&mut out, *access);
            push_u2(&mut out, *name_index);
            push_u2(&mut out, *descriptor_index);
            push_u2(&mut out, 1);
            push_u2(&mut out, code_index);
            push_u4(&mut out, (12 + method.code.len() as u32).to_be_bytes());
            push_u2(&mut out, method.max_stack);
            push_u2(&mut out, method.max_locals);
            push_u4(&mut out, (method.code.len() as u32).to_be_bytes());
            out.extend_from_slice(&method.code);
            push_u2(&mut out, 0);
            push_u2(&mut out, 0);
        }
        if bootstraps.is_empty() {
            push_u2(&mut out, 0);
        } else {
            push_u2(&mut out, 1);
            push_u2(&mut out, bootstrap_name_index);
            let payload_len: u32 = bootstraps
                .iter()
                .map(|(_, args)| 4 + 2 * args.len() as u32)
                .sum::<u32>()
                + 2;
            push_u4(&mut out, payload_len.to_be_bytes());
            push_u2(&mut out, bootstraps.len() as u16);
            for (handle_index, args) in &bootstraps {
                push_u2(&mut out, *handle_index);
                push_u2(&mut out, args.len() as u16);
                for arg in args {
                    push_u2(&mut out, *arg);
                }
            }
        }
        out
    }

    // ---------- demo class builders ----------

    fn stream_probe_bytes() -> Vec<u8> {
        let mut cp = CpBuilder::new();
        let list_class = cp.class("java/util/ArrayList");
        let list_init = cp.methodref("java/util/ArrayList", "<init>", "()V");
        let list_add = cp.methodref(
            "java/util/ArrayList",
            "add",
            "(Ljava/lang/Object;)Z",
        );
        let list_stream = cp.methodref(
            "java/util/ArrayList",
            "stream",
            "()Ljava/util/stream/Stream;",
        );
        let list_get = cp.interface_methodref(
            "java/util/List",
            "get",
            "(I)Ljava/lang/Object;",
        );
        let list_iface_class = cp.class("java/util/List");
        let integer_class = cp.class("java/lang/Integer");
        let integer_value_of = cp.methodref(
            "java/lang/Integer",
            "valueOf",
            "(I)Ljava/lang/Integer;",
        );
        let integer_int_value = cp.methodref("java/lang/Integer", "intValue", "()I");
        let stream_map = cp.methodref(
            "java/util/stream/Stream",
            "map",
            "(Ljava/util/function/Function;)Ljava/util/stream/Stream;",
        );
        let stream_filter = cp.methodref(
            "java/util/stream/Stream",
            "filter",
            "(Ljava/util/function/Predicate;)Ljava/util/stream/Stream;",
        );
        let stream_collect = cp.methodref(
            "java/util/stream/Stream",
            "collect",
            "(Ljava/util/stream/Collector;)Ljava/lang/Object;",
        );
        let collectors_to_list = cp.methodref(
            "java/util/stream/Collectors",
            "toList",
            "()Ljava/util/stream/Collector;",
        );
        let collectors_joining = cp.methodref(
            "java/util/stream/Collectors",
            "joining",
            "(Ljava/lang/CharSequence;)Ljava/util/stream/Collector;",
        );
        let string_concat = cp.methodref(
            "java/lang/String",
            "concat",
            "(Ljava/lang/String;)Ljava/lang/String;",
        );
        let str_bang = cp.string("!");
        let str_comma = cp.string(",");
        let str_a = cp.string("a");
        let str_b = cp.string("b");
        let lambdameta = cp.methodref(
            "java/lang/invoke/LambdaMetafactory",
            "metafactory",
            "(Ljava/lang/invoke/MethodHandles$Lookup;Ljava/lang/String;Ljava/lang/invoke/MethodType;Ljava/lang/invoke/MethodType;Ljava/lang/invoke/MethodHandle;Ljava/lang/invoke/MethodType;)Ljava/lang/invoke/CallSite;",
        );
        let lambda_meta_handle = cp.method_handle(6, lambdameta);
        let interface_obj_obj = cp.method_type("(Ljava/lang/Object;)Ljava/lang/Object;");
        let interface_obj_z = cp.method_type("(Ljava/lang/Object;)Z");
        let double_target = cp.methodref(
            "demo/StreamProbe",
            "lambda$double",
            "(Ljava/lang/Integer;)Ljava/lang/Integer;",
        );
        let double_handle = cp.method_handle(6, double_target);
        let double_type = cp.method_type("(Ljava/lang/Integer;)Ljava/lang/Integer;");
        let gt4_target = cp.methodref(
            "demo/StreamProbe",
            "lambda$gt4",
            "(Ljava/lang/Integer;)Z",
        );
        let gt4_handle = cp.method_handle(6, gt4_target);
        let gt4_type = cp.method_type("(Ljava/lang/Integer;)Z");
        let bang_target = cp.methodref(
            "demo/StreamProbe",
            "lambda$bang",
            "(Ljava/lang/String;)Ljava/lang/String;",
        );
        let bang_handle = cp.method_handle(6, bang_target);
        let bang_type = cp.method_type("(Ljava/lang/String;)Ljava/lang/String;");
        let map_nat = cp.nat("apply", "()Ljava/util/function/Function;");
        let map_idy = cp.push(Cp::InvokeDynamic(0, map_nat));
        let filter_nat = cp.nat("test", "()Ljava/util/function/Predicate;");
        let filter_idy = cp.push(Cp::InvokeDynamic(1, filter_nat));
        let bang_nat = cp.nat("apply", "()Ljava/util/function/Function;");
        let bang_idy = cp.push(Cp::InvokeDynamic(2, bang_nat));

        let lambda_double = cat(&[
            vec![0x2A],
            ref_code(0xB6, integer_int_value),
            vec![0x05, 0x68], // iconst_2, imul
            ref_code(0xB8, integer_value_of),
            vec![0xB0],
        ]);
        let mut lambda_gt4 = cat(&[
            vec![0x2A],
            ref_code(0xB6, integer_int_value),
            vec![0x07], // iconst_4
        ]);
        let branch_pc = lambda_gt4.len();
        lambda_gt4.extend([0xA4, 0, 0]); // if_icmple
        lambda_gt4.extend([0x04, 0xAC]); // iconst_1, ireturn
        let false_pc = lambda_gt4.len();
        lambda_gt4.extend([0x03, 0xAC]); // iconst_0, ireturn
        let offset = (false_pc as i32 - branch_pc as i32) as i16;
        lambda_gt4[branch_pc + 1] = (offset >> 8) as u8;
        lambda_gt4[branch_pc + 2] = (offset & 0xFF) as u8;
        let lambda_bang = cat(&[
            vec![0x2A],
            ldc_code(str_bang),
            ref_code(0xB6, string_concat),
            vec![0xB0],
        ]);

        let mut probe = cat(&[
            ref_code(0xBB, list_class),
            vec![0x59],
            ref_code(0xB7, list_init),
            vec![0x4B], // astore_0
        ]);
        for value in 1..=4_i32 {
            probe.extend(cat(&[
                vec![0x2A],
                if value <= 5 {
                    vec![0x03 + value as u8]
                } else {
                    vec![0x10, value as u8]
                },
                ref_code(0xB8, integer_value_of),
                ref_code(0xB6, list_add),
                vec![0x57],
            ]));
        }
        probe.extend(cat(&[
            vec![0x2A],
            ref_code(0xB6, list_stream),
            invokedy_code(map_idy),
            ref_code(0xB6, stream_map),
            invokedy_code(filter_idy),
            ref_code(0xB6, stream_filter),
            ref_code(0xB8, collectors_to_list),
            ref_code(0xB6, stream_collect),
            ref_code(0xC0, list_iface_class),
            vec![0x4C], // astore_1
            vec![0x2B, 0x03],
            iface_code(list_get, 2),
            ref_code(0xC0, integer_class),
            ref_code(0xB6, integer_int_value),
            vec![0x2B, 0x04],
            iface_code(list_get, 2),
            ref_code(0xC0, integer_class),
            ref_code(0xB6, integer_int_value),
            vec![0x60, 0xAC],
        ]));

        let probe_join = cat(&[
            ref_code(0xBB, list_class),
            vec![0x59],
            ref_code(0xB7, list_init),
            vec![0x4B],
            vec![0x2A],
            ldc_code(str_a),
            ref_code(0xB6, list_add),
            vec![0x57],
            vec![0x2A],
            ldc_code(str_b),
            ref_code(0xB6, list_add),
            vec![0x57],
            vec![0x2A],
            ref_code(0xB6, list_stream),
            invokedy_code(bang_idy),
            ref_code(0xB6, stream_map),
            ldc_code(str_comma),
            ref_code(0xB8, collectors_joining),
            ref_code(0xB6, stream_collect),
            vec![0xB0],
        ]);

        build_class(
            &mut cp,
            "demo/StreamProbe",
            "java/lang/Object",
            Vec::new(),
            vec![
                MethodSpec {
                    access: 0x0009,
                    name: "lambda$double",
                    descriptor: "(Ljava/lang/Integer;)Ljava/lang/Integer;",
                    max_stack: 2,
                    max_locals: 1,
                    code: lambda_double,
                },
                MethodSpec {
                    access: 0x0009,
                    name: "lambda$gt4",
                    descriptor: "(Ljava/lang/Integer;)Z",
                    max_stack: 2,
                    max_locals: 1,
                    code: lambda_gt4,
                },
                MethodSpec {
                    access: 0x0009,
                    name: "lambda$bang",
                    descriptor: "(Ljava/lang/String;)Ljava/lang/String;",
                    max_stack: 2,
                    max_locals: 1,
                    code: lambda_bang,
                },
                MethodSpec {
                    access: 0x0009,
                    name: "probe",
                    descriptor: "()I",
                    max_stack: 5,
                    max_locals: 2,
                    code: probe,
                },
                MethodSpec {
                    access: 0x0009,
                    name: "probeJoin",
                    descriptor: "()Ljava/lang/String;",
                    max_stack: 4,
                    max_locals: 1,
                    code: probe_join,
                },
            ],
            vec![
                (
                    lambda_meta_handle,
                    vec![interface_obj_obj, double_handle, double_type],
                ),
                (
                    lambda_meta_handle,
                    vec![interface_obj_z, gt4_handle, gt4_type],
                ),
                (
                    lambda_meta_handle,
                    vec![interface_obj_obj, bang_handle, bang_type],
                ),
            ],
        )
    }

    fn counting_supplier_bytes() -> Vec<u8> {
        let mut cp = CpBuilder::new();
        let calls = cp.fieldref("demo/CountingSupplier", "CALLS", "I");
        let integer_value_of = cp.methodref(
            "java/lang/Integer",
            "valueOf",
            "(I)Ljava/lang/Integer;",
        );
        let get_code = cat(&[
            ref_code(0xB2, calls),
            vec![0x04, 0x60, 0x59],
            ref_code(0xB3, calls),
            ref_code(0xB8, integer_value_of),
            vec![0xB0],
        ]);
        build_class(
            &mut cp,
            "demo/CountingSupplier",
            "java/lang/Object",
            vec![FieldSpec {
                access: 0x0009,
                name: "CALLS",
                descriptor: "I",
            }],
            vec![
                MethodSpec {
                    access: 0x0001,
                    name: "<init>",
                    descriptor: "()V",
                    max_stack: 1,
                    max_locals: 1,
                    code: vec![0xB1],
                },
                MethodSpec {
                    access: 0x0001,
                    name: "get",
                    descriptor: "()Ljava/lang/Object;",
                    max_stack: 3,
                    max_locals: 1,
                    code: get_code,
                },
            ],
            Vec::new(),
        )
    }

    fn const_supplier_bytes() -> Vec<u8> {
        let mut cp = CpBuilder::new();
        let value_field = cp.fieldref("demo/ConstSupplier", "VALUE", "Ljava/lang/Object;");
        let str_comp = cp.string("comp");
        let clinit = cat(&[
            ldc_code(str_comp),
            ref_code(0xB3, value_field),
            vec![0xB1],
        ]);
        let get = cat(&[ref_code(0xB2, value_field), vec![0xB0]]);
        build_class(
            &mut cp,
            "demo/ConstSupplier",
            "java/lang/Object",
            vec![FieldSpec {
                access: 0x0009,
                name: "VALUE",
                descriptor: "Ljava/lang/Object;",
            }],
            vec![
                MethodSpec {
                    access: 0x0008,
                    name: "<clinit>",
                    descriptor: "()V",
                    max_stack: 1,
                    max_locals: 0,
                    code: clinit,
                },
                MethodSpec {
                    access: 0x0001,
                    name: "get",
                    descriptor: "()Ljava/lang/Object;",
                    max_stack: 1,
                    max_locals: 1,
                    code: get,
                },
            ],
            Vec::new(),
        )
    }

    fn enum_probe_bytes() -> Vec<u8> {
        let mut cp = CpBuilder::new();
        let self_class = cp.class("demo/Color");
        let enum_init = cp.methodref("java/lang/Enum", "<init>", "(Ljava/lang/String;I)V");
        let own_init = cp.methodref("demo/Color", "<init>", "(Ljava/lang/String;I)V");
        let red_field = cp.fieldref("demo/Color", "RED", "Ldemo/Color;");
        let green_field = cp.fieldref("demo/Color", "GREEN", "Ldemo/Color;");
        let str_red = cp.string("RED");
        let str_green = cp.string("GREEN");
        let enum_value_of = cp.methodref(
            "java/lang/Enum",
            "valueOf",
            "(Ljava/lang/Class;Ljava/lang/String;)Ljava/lang/Enum;",
        );
        let enum_name = cp.methodref("java/lang/Enum", "name", "()Ljava/lang/String;");
        let class_get_name = cp.methodref("java/lang/Class", "getName", "()Ljava/lang/String;");
        let class_get_simple = cp.methodref("java/lang/Class", "getSimpleName", "()Ljava/lang/String;");
        let class_self = cp.class("demo/Color");
        let ctor = cat(&[
            vec![0x2A, 0x2B, 0x1C],
            ref_code(0xB7, enum_init),
            vec![0xB1],
        ]);
        let make = |field: u16, label: u16, ordinal: u8| -> Vec<u8> {
            cat(&[
                ref_code(0xBB, self_class),
                vec![0x59],
                ldc_code(label),
                vec![0x03 + ordinal],
                ref_code(0xB7, own_init),
                ref_code(0xB3, field),
            ])
        };
        let mut clinit = make(red_field, str_red, 0);
        clinit.extend(make(green_field, str_green, 1));
        clinit.push(0xB1);
        let probe = cat(&[
            ldc_code(class_self),
            ldc_code(str_green),
            ref_code(0xB8, enum_value_of),
            ref_code(0xB6, enum_name),
            vec![0xB0],
        ]);
        let class_name = cat(&[
            ldc_code(class_self),
            ref_code(0xB6, class_get_name),
            vec![0xB0],
        ]);
        let simple_name = cat(&[
            ldc_code(class_self),
            ref_code(0xB6, class_get_simple),
            vec![0xB0],
        ]);
        build_class(
            &mut cp,
            "demo/Color",
            "java/lang/Enum",
            vec![
                FieldSpec {
                    access: 0x0009,
                    name: "RED",
                    descriptor: "Ldemo/Color;",
                },
                FieldSpec {
                    access: 0x0009,
                    name: "GREEN",
                    descriptor: "Ldemo/Color;",
                },
            ],
            vec![
                MethodSpec {
                    access: 0x0001,
                    name: "<init>",
                    descriptor: "(Ljava/lang/String;I)V",
                    max_stack: 3,
                    max_locals: 3,
                    code: ctor,
                },
                MethodSpec {
                    access: 0x0008,
                    name: "<clinit>",
                    descriptor: "()V",
                    max_stack: 4,
                    max_locals: 0,
                    code: clinit,
                },
                MethodSpec {
                    access: 0x0009,
                    name: "probe",
                    descriptor: "()Ljava/lang/String;",
                    max_stack: 3,
                    max_locals: 0,
                    code: probe,
                },
                MethodSpec {
                    access: 0x0009,
                    name: "className",
                    descriptor: "()Ljava/lang/String;",
                    max_stack: 1,
                    max_locals: 0,
                    code: class_name,
                },
                MethodSpec {
                    access: 0x0009,
                    name: "simpleName",
                    descriptor: "()Ljava/lang/String;",
                    max_stack: 1,
                    max_locals: 0,
                    code: simple_name,
                },
            ],
            Vec::new(),
        )
    }

    fn record_probe_bytes() -> Vec<u8> {
        let mut cp = CpBuilder::new();
        let record_class = cp.class("demo/Rec");
        let record_init = cp.methodref("java/lang/Record", "<init>", "()V");
        let x_field = cp.fieldref("demo/Rec", "x", "I");
        let object_methods = cp.methodref(
            "java/lang/runtime/ObjectMethods",
            "bootstrap",
            "(Ljava/lang/invoke/MethodHandles$Lookup;Ljava/lang/String;Ljava/lang/invoke/TypeDescriptor;Ljava/lang/Class;Ljava/lang/String;[Ljava/lang/invoke/MethodHandle;)Ljava/lang/Object;",
        );
        let object_methods_handle = cp.method_handle(6, object_methods);
        let names = cp.string("x");
        let to_string_nat = cp.nat("toString", "(Ldemo/Rec;)Ljava/lang/String;");
        let to_string_idy = cp.push(Cp::InvokeDynamic(0, to_string_nat));
        let hash_nat = cp.nat("hashCode", "(Ldemo/Rec;)I");
        let hash_idy = cp.push(Cp::InvokeDynamic(0, hash_nat));
        let equals_nat = cp.nat("equals", "(Ldemo/Rec;Ljava/lang/Object;)Z");
        let equals_idy = cp.push(Cp::InvokeDynamic(0, equals_nat));
        let ctor = cat(&[
            vec![0x2A],
            ref_code(0xB7, record_init),
            vec![0x2A, 0x1B],
            ref_code(0xB5, x_field),
            vec![0xB1],
        ]);
        let to_string = cat(&[
            vec![0x2A],
            invokedy_code(to_string_idy),
            vec![0xB0],
        ]);
        let hash = cat(&[vec![0x2A], invokedy_code(hash_idy), vec![0xAC]]);
        let equals = cat(&[
            vec![0x2A, 0x2B],
            invokedy_code(equals_idy),
            vec![0xAC],
        ]);
        build_class(
            &mut cp,
            "demo/Rec",
            "java/lang/Record",
            vec![FieldSpec {
                access: 0x0001,
                name: "x",
                descriptor: "I",
            }],
            vec![
                MethodSpec {
                    access: 0x0001,
                    name: "<init>",
                    descriptor: "(I)V",
                    max_stack: 2,
                    max_locals: 2,
                    code: ctor,
                },
                MethodSpec {
                    access: 0x0001,
                    name: "toString",
                    descriptor: "()Ljava/lang/String;",
                    max_stack: 2,
                    max_locals: 1,
                    code: to_string,
                },
                MethodSpec {
                    access: 0x0001,
                    name: "hashCode",
                    descriptor: "()I",
                    max_stack: 2,
                    max_locals: 1,
                    code: hash,
                },
                MethodSpec {
                    access: 0x0001,
                    name: "equals",
                    descriptor: "(Ljava/lang/Object;)Z",
                    max_stack: 3,
                    max_locals: 2,
                    code: equals,
                },
            ],
            vec![(object_methods_handle, vec![record_class, names])],
        )
    }

    // ---------- shim call helpers ----------

    fn jstr(rt: &mut McRuntime, text: &str) -> JValue {
        JValue::Ref(rt.heap.alloc_string(text))
    }

    fn call_shim(
        loader: &mut ModClassLoader,
        rt: &mut McRuntime,
        owner: &str,
        name: &str,
        descriptor: &str,
        args: &[JValue],
    ) -> Option<JValue> {
        loader
            .invoke_static(owner, name, descriptor, args, rt)
            .unwrap_or_else(|err| panic!("{owner}.{name}{descriptor}: {err}"))
    }

    fn str_value(rt: &McRuntime, value: Option<JValue>) -> String {
        match value {
            Some(JValue::Ref(handle)) => rt.heap.java_string(handle).expect("string").to_owned(),
            other => panic!("not a string: {other:?}"),
        }
    }

    fn call_str(
        loader: &mut ModClassLoader,
        rt: &mut McRuntime,
        owner: &str,
        name: &str,
        descriptor: &str,
        args: &[JValue],
    ) -> String {
        let value = call_shim(loader, rt, owner, name, descriptor, args);
        str_value(rt, value)
    }

    #[test]
    fn stream_map_filter_collect_runs_real_bytecode_lambdas() {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        loader
            .define_class_bytes(&stream_probe_bytes())
            .expect("define demo/StreamProbe");
        let mut rt = McRuntime::new();
        let sum = loader
            .invoke_static("demo/StreamProbe", "probe", "()I", &[], &mut rt)
            .expect("probe stream sum");
        // [1,2,3,4] -> map *2 => [2,4,6,8] -> filter >4 => [6,8] -> sum 14.
        assert_eq!(sum, Some(JValue::I32(14)));
        let joined = loader
            .invoke_static("demo/StreamProbe", "probeJoin", "()Ljava/lang/String;", &[], &mut rt)
            .expect("probe stream join");
        assert_eq!(str_value(&rt, joined), "a!,b!");
    }

    #[test]
    fn stock_tags_round_trip_through_registry_and_location_without_descriptor_fallback() {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        let mut rt = McRuntime::new();
        let mut fields = std::collections::BTreeSet::new();
        let mut identities = std::collections::BTreeMap::new();
        let ty = "net/minecraft/tags/TagKey";
        let desc = "Lnet/minecraft/tags/TagKey;";
        let create = "(Lnet/minecraft/resources/ResourceKey;Lnet/minecraft/resources/ResourceLocation;)Lnet/minecraft/tags/TagKey;";
        for row in include_str!("tag_fields_1_21_1.tsv").lines() {
            let parts: Vec<_> = row.split('\t').collect();
            let &[owner, field, registry, id] = parts.as_slice() else { panic!("bad tag row") };
            assert!(fields.insert((owner, field)));
            let tag = loader.resolve_static_field_shim(owner, field, desc, &mut rt).unwrap();
            let key = call_shim(&mut loader, &mut rt, ty, "registry", "()Lnet/minecraft/resources/ResourceKey;", &[tag]).unwrap();
            let key_id = call_shim(&mut loader, &mut rt, "net/minecraft/resources/ResourceKey", "location", "()Lnet/minecraft/resources/ResourceLocation;", &[key]).unwrap();
            let location = call_shim(&mut loader, &mut rt, ty, "location", "()Lnet/minecraft/resources/ResourceLocation;", &[tag]).unwrap();
            for (value, expected) in [(location, id), (key_id, registry)] {
                let text = call_shim(&mut loader, &mut rt, "net/minecraft/resources/ResourceLocation", "toString", "()Ljava/lang/String;", &[value]);
                assert_eq!(str_value(&rt, text), expected);
            }
            assert_eq!(call_shim(&mut loader, &mut rt, ty, "create", create, &[key, location]), Some(tag));
            if let Some(previous) = identities.insert(tag.as_ref().unwrap().0, (registry, id)) {
                assert_eq!(previous, (registry, id));
            }
            assert!(loader.resolve_static_field_shim(owner, field, "Ljava/lang/Object;", &mut rt).is_none());
        }
        assert_eq!(fields.len(), 552);
        assert!(loader.resolve_static_field_shim("net/minecraft/tags/BlockTags", "NO_SUCH_TAG", desc, &mut rt).is_none());
        // This real loader field is c:nuggets/iron. Without a loader the
        // runtime cannot derive either the namespace or path from its name.
        assert!(loader.resolve_static_field_shim("net/neoforged/neoforge/common/Tags$Items", "NUGGETS_IRON", desc, &mut rt).is_none());
        let invalid = JValue::Ref(rt.heap.alloc_string("minecraft:block".to_owned()));
        assert!(loader.invoke_static(ty, "create", create, &[invalid, invalid], &mut rt).is_err());
    }

    #[test]
    fn registry_fields_preserve_aliases_paths_and_lookup_identity() {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        let mut rt = McRuntime::new();
        let mut keys = std::collections::BTreeMap::new();
        for row in include_str!("registry_keys_1_21_1.tsv").lines() {
            let (name, _) = row.split_once('\t').unwrap();
            let key = loader.resolve_static_field_shim(
                "net/minecraft/core/registries/Registries", name,
                "Lnet/minecraft/resources/ResourceKey;", &mut rt,
            ).unwrap();
            assert!(keys.insert(name, key).is_none());
        }
        assert_eq!(keys["DIMENSION"], keys["LEVEL_STEM"]);
        assert_ne!(keys["BIOME"], keys["BIOME_SOURCE"]);
        let biome = call_shim(&mut loader, &mut rt, "net/minecraft/resources/ResourceKey",
            "location", "()Lnet/minecraft/resources/ResourceLocation;", &[keys["BIOME"]]).unwrap();
        let text = call_shim(&mut loader, &mut rt, "net/minecraft/resources/ResourceLocation",
            "toString", "()Ljava/lang/String;", &[biome]).unwrap();
        assert_eq!(str_value(&rt, Some(text)), "minecraft:worldgen/biome");
        let restored = call_shim(&mut loader, &mut rt, "net/minecraft/resources/ResourceKey",
            "createRegistryKey", "(Lnet/minecraft/resources/ResourceLocation;)Lnet/minecraft/resources/ResourceKey;",
            &[biome]).unwrap();
        assert_eq!(restored, keys["BIOME"]);
        assert_eq!(loader.resolve_static_field_shim(
            "net/minecraft/core/registries/Registries", "UNDECLARED_REGISTRY",
            "Lnet/minecraft/resources/ResourceKey;", &mut rt,
        ), None);
    }

    #[test]
    fn stock_root_and_creative_tab_keys_share_the_published_identities() {
        let mut loader = ModClassLoader::new();
        let (_, state) = register_default_mod_shims_with_state(&mut loader);
        let mut rt = McRuntime::new();
        let owner = "net/minecraft/core/registries/BuiltInRegistries";
        let root = loader.resolve_static_field_shim(owner, "WRITABLE_REGISTRY",
            "Lnet/minecraft/core/WritableRegistry;", &mut rt).unwrap();
        assert_eq!(Some(root), loader.resolve_static_field_shim(owner, "REGISTRY",
            "Lnet/minecraft/core/Registry;", &mut rt));
        for row in include_str!("builtin_registries_1_21_1.tsv").lines() {
            let (field, rest) = row.split_once('\t').unwrap();
            let (desc, id) = rest.split_once('\t').unwrap();
            let value = loader.resolve_static_field_shim(owner, field, desc, &mut rt).unwrap();
            let st = lock(&state);
            let root = &st.registries[&root.as_ref().unwrap().0];
            if id == "minecraft:root" {
                assert!(!root.entries.contains_key(id));
            } else {
                assert_eq!(root.entries[id], value);
                assert_eq!(root.by_value[&value.as_ref().unwrap().0], id);
            }
        }
        for row in include_str!("creative_tabs_1_21_1.tsv").lines() {
            let (field, rest) = row.split_once('\t').unwrap();
            let (desc, id) = rest.split_once('\t').unwrap();
            let key = loader.resolve_static_field_shim("net/minecraft/world/item/CreativeModeTabs",
                field, desc, &mut rt).unwrap();
            let (ns, path) = parse_location(id);
            let expected = alloc_resource_key(&mut rt, &mut lock(&state),
                "minecraft:creative_mode_tab".to_owned(), ns, path);
            assert_eq!(key, expected);
        }
    }

    #[test]
    fn game_queries_require_the_provider_and_preserve_its_answer() {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        let mut rt = McRuntime::new();
        let stack = "net/minecraft/world/item/ItemStack";
        let entities = "(Ljava/lang/Class;Lnet/minecraft/world/phys/AABB;)Ljava/util/List;";
        // The default table is consulted even before lazy platform loading.
        for (owner, name, desc) in [
            (stack, "hasFoil", "()Z"),
            (stack, "isEnchantable", "()Z"),
            ("net/minecraft/world/level/chunk/ChunkSource", "getChunkNow", "(II)Lnet/minecraft/world/level/chunk/LevelChunk;"),
            ("net/minecraft/world/level/Level", "getEntitiesOfClass", entities),
            ("net/minecraft/server/level/ServerLevel", "getEntitiesOfClass", entities),
        ] {
            assert!(!loader.registered_shim_keys().contains(&(owner.into(), name.into(), desc.into())));
            assert!(matches!(loader.new_instance(owner, &mut rt), Err(ClassLoadError::ClassNotFound(_))));
        }
        let mut cp = CpBuilder::new();
        let bytes = build_class(&mut cp, stack, "java/lang/Object", vec![], vec![
            MethodSpec { access: 1, name: "hasFoil", descriptor: "()Z", max_stack: 1,
                max_locals: 1, code: vec![0x04, 0xac] },
            MethodSpec { access: 1, name: "isEnchantable", descriptor: "()Z", max_stack: 1,
                max_locals: 1, code: vec![0x03, 0xac] },
        ], vec![]);
        loader.define_class_bytes(&bytes).unwrap();
        let handle = loader.new_instance(stack, &mut rt).unwrap();
        for (method, expected) in [("hasFoil", 1), ("isEnchantable", 0)] {
            assert_eq!(loader.invoke_virtual(handle, method, "()Z", &[], &mut rt).unwrap(),
                Some(JValue::I32(expected)));
        }
    }

    #[test]
    fn immutable_table_copy_uses_the_loaded_iteration_direction_and_checks_pairs() {
        let mut loader = ModClassLoader::new();
        let mut rt = McRuntime::new();
        let owner = "java/util/ImmutableCollections$MapN";
        let statics = "java/util/ImmutableCollections";
        let bytes = build_class(&mut CpBuilder::new(), owner, "java/lang/Object", vec![
            FieldSpec { access: 0x10, name: "size", descriptor: "I" },
            FieldSpec { access: 0x10, name: "table", descriptor: "[Ljava/lang/Object;" },
        ], vec![], vec![]);
        loader.define_class_bytes(&bytes).unwrap();
        let map = loader.new_instance(owner, &mut rt).unwrap();
        let x = jstr(&mut rt, "x");
        let y = jstr(&mut rt, "y");
        let empty = JValue::Null;
        let table = alloc_object_array(&mut rt, &[x, y, y, x, empty, empty, empty, empty]);
        assert!(loader.set_instance_field_by_name(map, "table", table, &mut rt));
        assert!(loader.set_instance_field_by_name(map, "size", JValue::I32(2), &mut rt));
        loader.set_static(statics, "SALT32L", JValue::I64(1 << 31));
        loader.set_static(statics, "REVERSE", JValue::I32(1));
        assert_eq!(immutable_map_entries(&loader, &rt, map).unwrap(), [(x, y), (y, x)]);
        loader.set_static(statics, "REVERSE", JValue::I32(0));
        assert_eq!(immutable_map_entries(&loader, &rt, map).unwrap(), [(y, x), (x, y)]);
        rt.heap.set_field(table.as_ref().unwrap(), 1, JValue::Null).unwrap();
        assert!(immutable_map_entries(&loader, &rt, map).is_err());
    }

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

    #[test]
    fn stock_block_fields_share_registry_order_and_reverse_lookup() {
        let mut loader = ModClassLoader::new();
        let (_, state) = register_default_mod_shims_with_state(&mut loader);
        let mut rt = McRuntime::new();
        let owner = "net/minecraft/world/level/block/Blocks";
        let registry = loader.resolve_static_field_shim("net/minecraft/core/registries/BuiltInRegistries",
            "BLOCK", "Lnet/minecraft/core/DefaultedRegistry;", &mut rt).unwrap().as_ref().unwrap();
        let mut handles = std::collections::HashSet::new();
        for (index, (field, descriptor, id, air)) in stock_blocks().enumerate() {
            let value = loader.resolve_static_field_shim(owner, field, descriptor, &mut rt).unwrap();
            let handle = value.as_ref().unwrap().0;
            assert!(handles.insert(handle));
            let st = lock(&state);
            let data = &st.registries[&registry.0];
            assert_eq!(data.order[index], id);
            assert_eq!(data.entries[id], value);
            assert_eq!(data.by_value[&handle], id);
            assert_eq!(st.blocks_air[&handle], air);
        }
        assert_eq!(handles.len(), 1060);
        assert_eq!(loader.resolve_static_field_shim(owner, "WHEAT", "Ljava/lang/Object;", &mut rt), None);
        assert_eq!(loader.resolve_static_field_shim(owner, "UNDECLARED", "Lnet/minecraft/world/level/block/Block;", &mut rt), None);
        assert!(rt.registered_mod_entries.is_empty());
    }

    #[test]
    fn stock_item_fields_are_distinct_and_stable() {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        let mut rt = McRuntime::new();
        let mut item = |name| loader.resolve_static_field_shim(
            "net/minecraft/world/item/Items",
            name,
            "Lnet/minecraft/world/item/Item;",
            &mut rt,
        );
        let mut identities = std::collections::HashSet::new();
        for field in include_str!("item_fields_1_21_1.txt").lines() {
            let value = item(field).unwrap();
            assert!(identities.insert(value.as_ref().unwrap().0), "{field}");
            assert_eq!(item(field), Some(value));
        }
        assert_ne!(item("BOOK"), item("ENCHANTED_BOOK"));
        assert_eq!(item("UNDECLARED_ITEM"), None);
    }

    #[test]
    fn mapped_registry_retains_its_own_key_sync_and_entries() {
        let mut loader = ModClassLoader::new();
        let (_, state) = register_default_mod_shims_with_state(&mut loader);
        let mut rt = McRuntime::new();
        let mapped = "net/minecraft/core/MappedRegistry";
        let base = "net/neoforged/neoforge/registries/BaseMappedRegistry";
        let key = alloc_resource_key(&mut rt, &mut lock(&state),
            "minecraft:root".into(), "test".into(), "things".into());
        let first = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_REGISTRY, 0));
        let other = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_REGISTRY, 0));
        for receiver in [first, other] {
            call_shim(&mut loader, &mut rt, mapped, "<init>",
                "(Lnet/minecraft/resources/ResourceKey;Lcom/mojang/serialization/Lifecycle;Z)V",
                &[receiver, key, JValue::Null, JValue::I32(0)]);
        }
        call_shim(&mut loader, &mut rt, base, "setSync", "(Z)V", &[first, JValue::I32(1)]);
        let id = alloc_location(&mut rt, &mut lock(&state), "demo".into(), "entry".into());
        let value = jstr(&mut rt, "unique");
        let saved = call_shim(&mut loader, &mut rt, "net/minecraft/core/Registry", "register",
            "(Lnet/minecraft/core/Registry;Lnet/minecraft/resources/ResourceLocation;Ljava/lang/Object;)Ljava/lang/Object;",
            &[first, id, value]);
        assert_eq!(saved, Some(value));
        assert_eq!(rt.registry_writes, vec![("test:things".to_owned(), "demo:entry".to_owned())]);
        for (receiver, sync, expected) in [(first, 1, value), (other, 0, JValue::Null)] {
            assert_eq!(call_shim(&mut loader, &mut rt, base, "doesSync", "()Z", &[receiver]),
                Some(JValue::I32(sync)));
            assert_eq!(call_shim(&mut loader, &mut rt, base, "key",
                "()Lnet/minecraft/resources/ResourceKey;", &[receiver]), Some(key));
            assert_eq!(call_shim(&mut loader, &mut rt, mapped, "get",
                "(Lnet/minecraft/resources/ResourceLocation;)Ljava/lang/Object;", &[receiver, id]), Some(expected));
        }
    }

    #[test]
    fn deferred_register_and_holder_are_stateful() {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        loader
            .define_class_bytes(&counting_supplier_bytes())
            .expect("define demo/CountingSupplier");
        let mut rt = McRuntime::new();
        let registry = loader
            .resolve_static_field_shim(
                "net/minecraft/core/registries/BuiltInRegistries",
                "ITEM",
                "Lnet/minecraft/core/DefaultedRegistry;",
                &mut rt,
            )
            .expect("BuiltInRegistries.ITEM");
        let mod_id = jstr(&mut rt, "demo");
        let register = call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/registries/DeferredRegister",
            "create",
            "(Lnet/minecraft/core/Registry;Ljava/lang/String;)Lnet/neoforged/neoforge/registries/DeferredRegister;",
            &[registry, mod_id],
        )
        .expect("create register");
        let supplier = JValue::Ref(
            loader
                .new_instance("demo/CountingSupplier", &mut rt)
                .expect("new supplier"),
        );
        let thing = jstr(&mut rt, "thing");
        let holder = call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/registries/DeferredRegister",
            "register",
            "(Ljava/lang/String;Ljava/util/function/Supplier;)Lnet/neoforged/neoforge/registries/DeferredHolder;",
            &[register, thing, supplier],
        )
        .expect("register holder");
        assert_eq!(
            rt.registered_mod_entries,
            vec![(
                "minecraft:item".to_owned(),
                "demo".to_owned(),
                "thing".to_owned()
            )]
        );
        let bound = call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/registries/DeferredHolder",
            "isBound",
            "()Z",
            &[holder],
        );
        assert_eq!(bound, Some(JValue::I32(1)));
        let id = call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/registries/DeferredHolder",
            "getId",
            "()Lnet/minecraft/resources/ResourceLocation;",
            &[holder],
        )
        .expect("id handle");
        let id_text = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/resources/ResourceLocation",
            "toString",
            "()Ljava/lang/String;",
            &[id],
        );
        assert_eq!(str_value(&rt, id_text), "demo:thing");
        let first = call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/registries/DeferredHolder",
            "get",
            "()Ljava/lang/Object;",
            &[holder],
        );
        let second = call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/registries/DeferredHolder",
            "get",
            "()Ljava/lang/Object;",
            &[holder],
        );
        let mut value_of = |value: Option<JValue>| -> i32 {
            match value {
                Some(JValue::Ref(handle)) => call_shim(
                    &mut loader,
                    &mut rt,
                    "java/lang/Integer",
                    "intValue",
                    "()I",
                    &[JValue::Ref(handle)],
                )
                .and_then(|v| v.as_i32())
                .expect("intValue"),
                other => panic!("not boxed int: {other:?}"),
            }
        };
        let first_value = value_of(first);
        let second_value = value_of(second);
        assert_eq!((first_value, second_value), (1, 1));
        // Supplier invoked exactly once for two get() calls (cached).
        assert_eq!(
            loader.get_static("demo/CountingSupplier", "CALLS"),
            Some(JValue::I32(1))
        );
        let entries = call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/registries/DeferredRegister",
            "getEntries",
            "()Ljava/util/Collection;",
            &[register],
        )
        .expect("getEntries");
        let entries_handle = entries.as_ref().expect("entries handle");
        let size = call_shim(
            &mut loader,
            &mut rt,
            "java/util/ArrayList",
            "size",
            "()I",
            &[JValue::Ref(entries_handle)],
        );
        assert_eq!(size, Some(JValue::I32(1)));
    }

    #[test]
    fn nonnull_list_is_stateful() {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        let mut rt = McRuntime::new();
        let initial = jstr(&mut rt, "seed");
        let list = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/core/NonNullList",
            "withSize",
            "(ILjava/lang/Object;)Lnet/minecraft/core/NonNullList;",
            &[JValue::I32(3), initial],
        )
        .expect("withSize");
        let handle = list.as_ref().expect("list handle");
        assert_eq!(
            call_shim(&mut loader, &mut rt, "net/minecraft/core/NonNullList", "size", "()I", &[list]),
            Some(JValue::I32(3))
        );
        let replacement = jstr(&mut rt, "replaced");
        let old = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/core/NonNullList",
            "set",
            "(ILjava/lang/Object;)Ljava/lang/Object;",
            &[list, JValue::I32(1), replacement],
        );
        assert_eq!(str_value(&rt, old), "seed");
        let fetched = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/core/NonNullList",
            "get",
            "(I)Ljava/lang/Object;",
            &[list, JValue::I32(1)],
        );
        assert_eq!(str_value(&rt, fetched), "replaced");
        let extra = jstr(&mut rt, "extra");
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/core/NonNullList",
            "add",
            "(Ljava/lang/Object;)Z",
            &[list, extra],
        );
        let stream = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/core/NonNullList",
            "stream",
            "()Ljava/util/stream/Stream;",
            &[list],
        )
        .expect("stream");
        let count = call_shim(
            &mut loader,
            &mut rt,
            "java/util/stream/Stream",
            "count",
            "()J",
            &[stream],
        );
        assert_eq!(count, Some(JValue::I64(4)));
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/core/NonNullList",
            "clear",
            "()V",
            &[list],
        );
        assert_eq!(
            call_shim(&mut loader, &mut rt, "net/minecraft/core/NonNullList", "isEmpty", "()Z", &[list]),
            Some(JValue::I32(1))
        );
        let _ = handle;
    }

    #[test]
    fn item_handler_inserts_and_extracts_stacks() {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        let mut rt = McRuntime::new();
        let handler = JValue::Ref(
            rt.heap
                .alloc_instance(crate::classloader::SHIM_CLASS_INVENTORY_HANDLER, 0),
        );
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/items/ItemStackHandler",
            "<init>",
            "(I)V",
            &[handler, JValue::I32(2)],
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/items/IItemHandler",
                "getSlots",
                "()I",
                &[handler],
            ),
            Some(JValue::I32(2))
        );
        let item = jstr(&mut rt, "demo:ingot");
        let incoming = JValue::Ref(rt.heap.alloc_instance(CLASS_ITEM_STACK, 2));
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/item/ItemStack",
            "<init>",
            "(Lnet/minecraft/world/item/Item;I)V",
            &[incoming, item, JValue::I32(10)],
        );
        let remainder = call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/items/IItemHandler",
            "insertItem",
            "(ILnet/minecraft/world/item/ItemStack;Z)Lnet/minecraft/world/item/ItemStack;",
            &[handler, JValue::I32(0), incoming, JValue::I32(0)],
        )
        .expect("insertItem");
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/world/item/ItemStack",
                "isEmpty",
                "()Z",
                &[remainder],
            ),
            Some(JValue::I32(1))
        );
        let stored = call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/items/IItemHandler",
            "getStackInSlot",
            "(I)Lnet/minecraft/world/item/ItemStack;",
            &[handler, JValue::I32(0)],
        )
        .expect("getStackInSlot");
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/world/item/ItemStack",
                "getCount",
                "()I",
                &[stored],
            ),
            Some(JValue::I32(10))
        );
        let extracted = call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/items/IItemHandler",
            "extractItem",
            "(IIZ)Lnet/minecraft/world/item/ItemStack;",
            &[handler, JValue::I32(0), JValue::I32(4), JValue::I32(0)],
        )
        .expect("extractItem");
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/world/item/ItemStack",
                "getCount",
                "()I",
                &[extracted],
            ),
            Some(JValue::I32(4))
        );
        let remaining = call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/items/IItemHandler",
            "getStackInSlot",
            "(I)Lnet/minecraft/world/item/ItemStack;",
            &[handler, JValue::I32(0)],
        )
        .expect("remaining");
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/world/item/ItemStack",
                "getCount",
                "()I",
                &[remaining],
            ),
            Some(JValue::I32(6))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/items/IItemHandler",
                "getSlotLimit",
                "(I)I",
                &[handler, JValue::I32(0)],
            ),
            Some(JValue::I32(64))
        );
    }

    #[test]
    fn item_stack_components_and_copy_are_independent() {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        let mut rt = McRuntime::new();
        let item = jstr(&mut rt, "demo:item");
        let stack_handle = rt.heap.alloc_instance(CLASS_ITEM_STACK, 2);
        let stack = JValue::Ref(stack_handle);
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/item/ItemStack",
            "<init>",
            "(Lnet/minecraft/world/item/Item;I)V",
            &[stack, item, JValue::I32(2)],
        );
        assert_eq!(
            call_shim(&mut loader, &mut rt, "net/minecraft/world/item/ItemStack", "getCount", "()I", &[stack]),
            Some(JValue::I32(2))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/world/item/ItemStack",
                "getItem",
                "()Lnet/minecraft/world/item/Item;",
                &[stack],
            ),
            Some(item)
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/world/item/ItemStack",
                "is",
                "(Lnet/minecraft/world/item/Item;)Z",
                &[stack, item],
            ),
            Some(JValue::I32(1))
        );
        let component = loader
            .resolve_static_field_shim(
                "net/minecraft/core/component/DataComponents",
                "CUSTOM_NAME",
                "Lnet/minecraft/core/component/DataComponentType;",
                &mut rt,
            )
            .expect("DataComponents.CUSTOM_NAME");
        let name_value = jstr(&mut rt, "Name");
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/item/ItemStack",
            "set",
            "(Lnet/minecraft/core/component/DataComponentType;Ljava/lang/Object;)Ljava/lang/Object;",
            &[stack, component, name_value],
        );
        let copy = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/item/ItemStack",
            "copy",
            "()Lnet/minecraft/world/item/ItemStack;",
            &[stack],
        )
        .expect("copy");
        let changed_value = jstr(&mut rt, "Changed");
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/item/ItemStack",
            "set",
            "(Lnet/minecraft/core/component/DataComponentType;Ljava/lang/Object;)Ljava/lang/Object;",
            &[stack, component, changed_value],
        );
        let copy_value = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/item/ItemStack",
            "get",
            "(Lnet/minecraft/core/component/DataComponentType;)Ljava/lang/Object;",
            &[copy, component],
        );
        assert_eq!(str_value(&rt, copy_value), "Name");
        let original_value = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/item/ItemStack",
            "get",
            "(Lnet/minecraft/core/component/DataComponentType;)Ljava/lang/Object;",
            &[stack, component],
        );
        assert_eq!(str_value(&rt, original_value), "Changed");
        // Supplier overload routes through a real loaded Supplier class.
        loader
            .define_class_bytes(&const_supplier_bytes())
            .expect("define demo/ConstSupplier");
        let supplier = JValue::Ref(
            loader
                .new_instance("demo/ConstSupplier", &mut rt)
                .expect("new ConstSupplier"),
        );
        let from_supplier = jstr(&mut rt, "FromSupplier");
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/item/ItemStack",
            "set",
            "(Ljava/util/function/Supplier;Ljava/lang/Object;)Ljava/lang/Object;",
            &[stack, supplier, from_supplier],
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/world/item/ItemStack",
                "has",
                "(Ljava/util/function/Supplier;)Z",
                &[stack, supplier],
            ),
            Some(JValue::I32(1))
        );
        let via_supplier = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/item/ItemStack",
            "get",
            "(Ljava/util/function/Supplier;)Ljava/lang/Object;",
            &[stack, supplier],
        );
        assert_eq!(str_value(&rt, via_supplier), "FromSupplier");
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/item/ItemStack",
            "grow",
            "(I)V",
            &[stack, JValue::I32(3)],
        );
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/item/ItemStack",
            "shrink",
            "(I)V",
            &[stack, JValue::I32(1)],
        );
        assert_eq!(
            call_shim(&mut loader, &mut rt, "net/minecraft/world/item/ItemStack", "getCount", "()I", &[stack]),
            Some(JValue::I32(4))
        );
    }

    #[test]
    fn blockpos_relative_uses_direction_offsets() {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        let mut rt = McRuntime::new();
        let pos = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_BLOCK_POS, 3));
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/core/BlockPos",
            "<init>",
            "(III)V",
            &[pos, JValue::I32(10), JValue::I32(64), JValue::I32(2)],
        );
        let north = loader
            .resolve_static_field_shim(
                "net/minecraft/core/Direction",
                "NORTH",
                "Lnet/minecraft/core/Direction;",
                &mut rt,
            )
            .expect("Direction.NORTH");
        let up = loader
            .resolve_static_field_shim(
                "net/minecraft/core/Direction",
                "UP",
                "Lnet/minecraft/core/Direction;",
                &mut rt,
            )
            .expect("Direction.UP");
        for (value, label) in [(north, "north"), (up, "up")] {
            let mut read = |method| loader.invoke_virtual(
                value.as_ref().unwrap(), method, "()Ljava/lang/String;", &[], &mut rt,
            ).unwrap();
            let name = read("getName");
            assert_eq!(read("getSerializedName"), name);
            assert_eq!(str_value(&rt, name), label);
        }
        let moved = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/core/BlockPos",
            "relative",
            "(Lnet/minecraft/core/Direction;)Lnet/minecraft/core/BlockPos;",
            &[pos, north],
        )
        .expect("relative north");
        let moved_up = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/core/BlockPos",
            "relative",
            "(Lnet/minecraft/core/Direction;I)Lnet/minecraft/core/BlockPos;",
            &[moved, up, JValue::I32(3)],
        )
        .expect("relative up 3");
        let mut coords = |value: JValue| -> (i32, i32, i32) {
            let get = |method: &str, loader: &mut ModClassLoader, rt: &mut McRuntime| {
                call_shim(
                    loader,
                    rt,
                    "net/minecraft/core/BlockPos",
                    method,
                    "()I",
                    &[value],
                )
                .and_then(|v| v.as_i32())
                .expect("coord")
            };
            (
                get("getX", &mut loader, &mut rt),
                get("getY", &mut loader, &mut rt),
                get("getZ", &mut loader, &mut rt),
            )
        };
        assert_eq!(coords(moved), (10, 64, 1));
        assert_eq!(coords(moved_up), (10, 67, 1));
    }

    #[test]
    fn friendly_byte_buf_round_trips_values() {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        let mut rt = McRuntime::new();
        let buf = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_BYTE_BUF, 0));
        let write_int = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/network/FriendlyByteBuf",
            "writeInt",
            "(I)Lnet/minecraft/network/FriendlyByteBuf;",
            &[buf, JValue::I32(0x1234_5678)],
        );
        assert_eq!(write_int, Some(buf));
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/network/RegistryFriendlyByteBuf",
            "writeVarInt",
            "(I)Lnet/minecraft/network/FriendlyByteBuf;",
            &[buf, JValue::I32(300)],
        );
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/network/FriendlyByteBuf",
            "writeLong",
            "(J)Lnet/minecraft/network/FriendlyByteBuf;",
            &[buf, JValue::I64(-1_234_567_890_123)],
        );
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/network/RegistryFriendlyByteBuf",
            "writeBoolean",
            "(Z)Lnet/minecraft/network/FriendlyByteBuf;",
            &[buf, JValue::I32(1)],
        );
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/network/FriendlyByteBuf",
            "writeByte",
            "(I)Lnet/minecraft/network/FriendlyByteBuf;",
            &[buf, JValue::I32(-5)],
        );
        let hello = jstr(&mut rt, "hello");
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/network/RegistryFriendlyByteBuf",
            "writeUtf",
            "(Ljava/lang/String;)Lnet/minecraft/network/FriendlyByteBuf;",
            &[buf, hello],
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/network/RegistryFriendlyByteBuf",
                "readInt",
                "()I",
                &[buf],
            ),
            Some(JValue::I32(0x1234_5678))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/network/FriendlyByteBuf",
                "readVarInt",
                "()I",
                &[buf],
            ),
            Some(JValue::I32(300))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/network/RegistryFriendlyByteBuf",
                "readLong",
                "()J",
                &[buf],
            ),
            Some(JValue::I64(-1_234_567_890_123))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/network/FriendlyByteBuf",
                "readBoolean",
                "()Z",
                &[buf],
            ),
            Some(JValue::I32(1))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/network/RegistryFriendlyByteBuf",
                "readByte",
                "()B",
                &[buf],
            ),
            Some(JValue::I32(-5))
        );
        let utf = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/network/FriendlyByteBuf",
            "readUtf",
            "()Ljava/lang/String;",
            &[buf],
        );
        assert_eq!(str_value(&rt, utf), "hello");
        let eof = loader.invoke_static(
            "net/minecraft/network/FriendlyByteBuf",
            "readInt",
            "()I",
            &[buf],
            &mut rt,
        );
        assert!(eof.is_err(), "reading past end must fail closed: {eof:?}");
    }

    #[test]
    fn record_character_enum_and_class_shims_work() {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        loader
            .define_class_bytes(&enum_probe_bytes())
            .expect("define demo/Color");
        loader
            .define_class_bytes(&record_probe_bytes())
            .expect("define demo/Rec");
        let mut rt = McRuntime::new();

        call_shim(
            &mut loader,
            &mut rt,
            "java/lang/Record",
            "<init>",
            "()V",
            &[],
        );

        let char_a = call_shim(
            &mut loader,
            &mut rt,
            "java/lang/Character",
            "valueOf",
            "(C)Ljava/lang/Character;",
            &[JValue::I32(65)],
        );
        let char_code = call_shim(
            &mut loader,
            &mut rt,
            "java/lang/Character",
            "charValue",
            "()C",
            &[char_a.expect("char handle")],
        );
        assert_eq!(char_code, Some(JValue::I32(65)));
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "java/lang/Character",
                "isDigit",
                "(I)Z",
                &[JValue::I32(55)],
            ),
            Some(JValue::I32(1))
        );

        let enum_value = loader
            .invoke_static("demo/Color", "probe", "()Ljava/lang/String;", &[], &mut rt)
            .expect("enum valueOf probe");
        assert_eq!(str_value(&rt, enum_value), "GREEN");
        let class_name = loader
            .invoke_static("demo/Color", "className", "()Ljava/lang/String;", &[], &mut rt)
            .expect("class name probe");
        assert_eq!(str_value(&rt, class_name), "demo.Color");
        let simple_name = loader
            .invoke_static("demo/Color", "simpleName", "()Ljava/lang/String;", &[], &mut rt)
            .expect("simple name probe");
        assert_eq!(str_value(&rt, simple_name), "Color");

        let first = JValue::Ref(loader.new_instance("demo/Rec", &mut rt).expect("rec 1"));
        loader
            .invoke_virtual(first.as_ref().expect("handle"), "<init>", "(I)V", &[JValue::I32(7)], &mut rt)
            .expect("init rec 1");
        let second = JValue::Ref(loader.new_instance("demo/Rec", &mut rt).expect("rec 2"));
        loader
            .invoke_virtual(second.as_ref().expect("handle"), "<init>", "(I)V", &[JValue::I32(7)], &mut rt)
            .expect("init rec 2");
        let third = JValue::Ref(loader.new_instance("demo/Rec", &mut rt).expect("rec 3"));
        loader
            .invoke_virtual(third.as_ref().expect("handle"), "<init>", "(I)V", &[JValue::I32(8)], &mut rt)
            .expect("init rec 3");
        let text = loader
            .invoke_virtual(first.as_ref().expect("handle"), "toString", "()Ljava/lang/String;", &[], &mut rt)
            .expect("record toString");
        assert_eq!(str_value(&rt, text), "Rec[x=7]");
        let hash = loader
            .invoke_virtual(first.as_ref().expect("handle"), "hashCode", "()I", &[], &mut rt)
            .expect("record hashCode");
        assert_eq!(hash, Some(JValue::I32(7)));
        let equal_same = loader
            .invoke_virtual(
                first.as_ref().expect("handle"),
                "equals",
                "(Ljava/lang/Object;)Z",
                &[second],
                &mut rt,
            )
            .expect("record equals same");
        assert_eq!(equal_same, Some(JValue::I32(1)));
        let equal_diff = loader
            .invoke_virtual(
                first.as_ref().expect("handle"),
                "equals",
                "(Ljava/lang/Object;)Z",
                &[third],
                &mut rt,
            )
            .expect("record equals diff");
        assert_eq!(equal_diff, Some(JValue::I32(0)));
    }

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

    #[test]
    fn block_state_and_level_state_mutate_and_read_back() {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        let mut rt = McRuntime::new();
        let block = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_BLOCK, 0));
        let state = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/level/block/Block",
            "defaultBlockState",
            "()Lnet/minecraft/world/level/block/state/BlockState;",
            &[block],
        )
        .expect("defaultBlockState");
        let lit_name = jstr(&mut rt, "lit");
        let property = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/level/block/state/properties/BooleanProperty",
            "create",
            "(Ljava/lang/String;)Lnet/minecraft/world/level/block/state/properties/BooleanProperty;",
            &[lit_name],
        )
        .expect("BooleanProperty.create");
        let lit_value = jstr(&mut rt, "true");
        let updated = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/level/block/state/BlockState",
            "setValue",
            "(Lnet/minecraft/world/level/block/state/properties/Property;Ljava/lang/Comparable;)Ljava/lang/Object;",
            &[state, property, lit_value],
        )
        .expect("setValue");
        let old_value = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/level/block/state/BlockState",
            "getValue",
            "(Lnet/minecraft/world/level/block/state/properties/Property;)Ljava/lang/Comparable;",
            &[state, property],
        );
        assert_eq!(old_value, Some(JValue::Null));
        let new_value = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/level/block/state/BlockState",
            "getValue",
            "(Lnet/minecraft/world/level/block/state/properties/Property;)Ljava/lang/Comparable;",
            &[updated, property],
        );
        assert_eq!(str_value(&rt, new_value), "true");
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/world/level/block/state/BlockState",
                "getBlock",
                "()Lnet/minecraft/world/level/block/Block;",
                &[state],
            ),
            Some(block)
        );
        let level = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
        let pos = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_BLOCK_POS, 3));
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/core/BlockPos",
            "<init>",
            "(III)V",
            &[pos, JValue::I32(1), JValue::I32(2), JValue::I32(3)],
        );
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/level/Level",
            "setBlockAndUpdate",
            "(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;)Z",
            &[level, pos, updated],
        );
        let got_state = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/level/Level",
            "getBlockState",
            "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/block/state/BlockState;",
            &[level, pos],
        );
        assert_eq!(got_state, Some(updated));
        let be1 = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/level/Level",
            "getBlockEntity",
            "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/block/entity/BlockEntity;",
            &[level, pos],
        );
        let be2 = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/level/Level",
            "getBlockEntity",
            "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/block/entity/BlockEntity;",
            &[level, pos],
        );
        assert_eq!(be1, be2);
        assert!(be1.is_some());
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/world/level/Level",
                "isClientSide",
                "()Z",
                &[level],
            ),
            Some(JValue::I32(0))
        );
    }

    #[test]
    fn nbt_compound_and_list_tags_are_stateful_and_round_trip() {
        let mut loader = ModClassLoader::new();
        let (registered, _state) = register_default_mod_shims_with_state(&mut loader);
        assert!(registered > 1000);
        let mut rt = McRuntime::new();

        let tag = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_COMPOUND_TAG, 0));
        call_shim(&mut loader, &mut rt, "net/minecraft/nbt/CompoundTag", "<init>", "()V", &[tag]);
        let count_key = jstr(&mut rt, "count");
        let name_key = jstr(&mut rt, "name");
        let open_key = jstr(&mut rt, "open");
        let nested_key = jstr(&mut rt, "nested");
        let list_key = jstr(&mut rt, "items");
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/nbt/CompoundTag",
            "putInt",
            "(Ljava/lang/String;I)V",
            &[tag, count_key, JValue::I32(42)],
        );
        let drawer_text = jstr(&mut rt, "drawer");
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/nbt/CompoundTag",
            "putString",
            "(Ljava/lang/String;Ljava/lang/String;)V",
            &[tag, name_key, drawer_text],
        );
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/nbt/CompoundTag",
            "putBoolean",
            "(Ljava/lang/String;Z)V",
            &[tag, open_key, JValue::I32(1)],
        );

        let nested = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/nbt/CompoundTag",
            "getCompound",
            "(Ljava/lang/String;)Lnet/minecraft/nbt/CompoundTag;",
            &[tag, nested_key],
        )
        .expect("getCompound");
        let x_key = jstr(&mut rt, "x");
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/nbt/CompoundTag",
            "putInt",
            "(Ljava/lang/String;I)V",
            &[nested, x_key, JValue::I32(7)],
        );

        let list = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/nbt/CompoundTag",
            "getList",
            "(Ljava/lang/String;I)Lnet/minecraft/nbt/ListTag;",
            &[tag, list_key, JValue::I32(8)],
        )
        .expect("getList");
        let str_a = jstr(&mut rt, "a");
        let str_b = jstr(&mut rt, "b");
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/nbt/ListTag",
                "add",
                "(Ljava/lang/Object;)Z",
                &[list, str_a],
            ),
            Some(JValue::I32(1))
        );
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/nbt/ListTag",
            "add",
            "(Ljava/lang/Object;)Z",
            &[list, str_b],
        );
        let item0 = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_COMPOUND_TAG, 0));
        call_shim(&mut loader, &mut rt, "net/minecraft/nbt/CompoundTag", "<init>", "()V", &[item0]);
        let slot_key = jstr(&mut rt, "slot");
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/nbt/CompoundTag",
            "putInt",
            "(Ljava/lang/String;I)V",
            &[item0, slot_key, JValue::I32(9)],
        );
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/nbt/ListTag",
            "add",
            "(Ljava/lang/Object;)Z",
            &[list, item0],
        );

        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/nbt/CompoundTag",
                "getInt",
                "(Ljava/lang/String;)I",
                &[tag, count_key],
            ),
            Some(JValue::I32(42))
        );
        assert_eq!(
            call_str(
                &mut loader,
                &mut rt,
                "net/minecraft/nbt/CompoundTag",
                "getString",
                "(Ljava/lang/String;)Ljava/lang/String;",
                &[tag, name_key],
            ),
            "drawer"
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/nbt/CompoundTag",
                "getBoolean",
                "(Ljava/lang/String;)Z",
                &[tag, open_key],
            ),
            Some(JValue::I32(1))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/nbt/CompoundTag",
                "size",
                "()I",
                &[tag],
            ),
            Some(JValue::I32(5))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/nbt/CompoundTag",
                "contains",
                "(Ljava/lang/String;I)Z",
                &[tag, count_key, JValue::I32(3)],
            ),
            Some(JValue::I32(1))
        );
        let count_tag = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/nbt/CompoundTag",
            "get",
            "(Ljava/lang/String;)Lnet/minecraft/nbt/Tag;",
            &[tag, count_key],
        )
        .expect("get count tag");
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/nbt/IntTag",
                "getAsInt",
                "()I",
                &[count_tag],
            ),
            Some(JValue::I32(42))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/nbt/Tag",
                "getId",
                "()B",
                &[count_tag],
            ),
            Some(JValue::I32(3))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/nbt/ListTag",
                "size",
                "()I",
                &[list],
            ),
            Some(JValue::I32(3))
        );
        assert_eq!(
            call_str(
                &mut loader,
                &mut rt,
                "net/minecraft/nbt/ListTag",
                "getString",
                "(I)Ljava/lang/String;",
                &[list, JValue::I32(0)],
            ),
            "a"
        );
        let list_item0 = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/nbt/ListTag",
            "getCompound",
            "(I)Lnet/minecraft/nbt/CompoundTag;",
            &[list, JValue::I32(2)],
        )
        .expect("ListTag.getCompound");
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/nbt/CompoundTag",
                "getInt",
                "(Ljava/lang/String;)I",
                &[list_item0, slot_key],
            ),
            Some(JValue::I32(9))
        );

        let copied = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/nbt/CompoundTag",
            "copy",
            "()Lnet/minecraft/nbt/CompoundTag;",
            &[tag],
        )
        .expect("CompoundTag.copy");
        assert_ne!(copied, tag);
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/nbt/Tag",
                "equals",
                "(Ljava/lang/Object;)Z",
                &[copied, tag],
            ),
            Some(JValue::I32(1))
        );
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/nbt/CompoundTag",
            "putInt",
            "(Ljava/lang/String;I)V",
            &[tag, count_key, JValue::I32(99)],
        );
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/nbt/CompoundTag",
            "putInt",
            "(Ljava/lang/String;I)V",
            &[nested, x_key, JValue::I32(8)],
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/nbt/CompoundTag",
                "getInt",
                "(Ljava/lang/String;)I",
                &[copied, count_key],
            ),
            Some(JValue::I32(42))
        );
        let copied_nested = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/nbt/CompoundTag",
            "getCompound",
            "(Ljava/lang/String;)Lnet/minecraft/nbt/CompoundTag;",
            &[copied, nested_key],
        )
        .expect("copied nested");
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/nbt/CompoundTag",
                "getInt",
                "(Ljava/lang/String;)I",
                &[copied_nested, x_key],
            ),
            Some(JValue::I32(7))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/nbt/Tag",
                "equals",
                "(Ljava/lang/Object;)Z",
                &[copied, tag],
            ),
            Some(JValue::I32(0))
        );

        let overlay = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_COMPOUND_TAG, 0));
        call_shim(&mut loader, &mut rt, "net/minecraft/nbt/CompoundTag", "<init>", "()V", &[overlay]);
        let extra_key = jstr(&mut rt, "extra");
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/nbt/CompoundTag",
            "putInt",
            "(Ljava/lang/String;I)V",
            &[overlay, count_key, JValue::I32(5)],
        );
        let yes_text = jstr(&mut rt, "yes");
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/nbt/CompoundTag",
            "putString",
            "(Ljava/lang/String;Ljava/lang/String;)V",
            &[overlay, extra_key, yes_text],
        );
        let merged = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/nbt/CompoundTag",
            "merge",
            "(Lnet/minecraft/nbt/CompoundTag;)Lnet/minecraft/nbt/CompoundTag;",
            &[tag, overlay],
        )
        .expect("merge");
        assert_eq!(merged, tag);
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/nbt/CompoundTag",
                "getInt",
                "(Ljava/lang/String;)I",
                &[tag, count_key],
            ),
            Some(JValue::I32(5))
        );
        let keys = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/nbt/CompoundTag",
            "getAllKeys",
            "()Ljava/util/Set;",
            &[tag],
        )
        .expect("getAllKeys");
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "size",
                "()I",
                &[keys],
            ),
            Some(JValue::I32(6))
        );
        let removed = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/nbt/CompoundTag",
            "remove",
            "(Ljava/lang/String;)Lnet/minecraft/nbt/Tag;",
            &[tag, extra_key],
        )
        .expect("remove extra");
        assert_eq!(
            call_str(
                &mut loader,
                &mut rt,
                "net/minecraft/nbt/Tag",
                "toString",
                "()Ljava/lang/String;",
                &[removed],
            ),
            "\"yes\""
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/nbt/CompoundTag",
                "contains",
                "(Ljava/lang/String;)Z",
                &[tag, extra_key],
            ),
            Some(JValue::I32(0))
        );

        let snbt = call_str(
            &mut loader,
            &mut rt,
            "net/minecraft/nbt/CompoundTag",
            "toString",
            "()Ljava/lang/String;",
            &[tag],
        );
        assert!(snbt.contains("count:5"), "snbt: {snbt}");
        assert!(snbt.contains("name:\"drawer\""), "snbt: {snbt}");
        let snbt_text = jstr(&mut rt, &snbt);
        let parsed = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/nbt/TagParser",
            "parseTag",
            "(Ljava/lang/String;)Lnet/minecraft/nbt/CompoundTag;",
            &[snbt_text],
        )
        .expect("parseTag");
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/nbt/CompoundTag",
                "getInt",
                "(Ljava/lang/String;)I",
                &[parsed, count_key],
            ),
            Some(JValue::I32(5))
        );
        assert_eq!(
            call_str(
                &mut loader,
                &mut rt,
                "net/minecraft/nbt/CompoundTag",
                "getString",
                "(Ljava/lang/String;)Ljava/lang/String;",
                &[parsed, name_key],
            ),
            "drawer"
        );
        let parsed_nested = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/nbt/CompoundTag",
            "getCompound",
            "(Ljava/lang/String;)Lnet/minecraft/nbt/CompoundTag;",
            &[parsed, nested_key],
        )
        .expect("parsed nested");
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/nbt/CompoundTag",
                "getInt",
                "(Ljava/lang/String;)I",
                &[parsed_nested, x_key],
            ),
            Some(JValue::I32(8))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/nbt/Tag",
                "equals",
                "(Ljava/lang/Object;)Z",
                &[parsed, tag],
            ),
            Some(JValue::I32(1))
        );

        let list_copy = call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/nbt/ListTag",
            "copy",
            "()Lnet/minecraft/nbt/ListTag;",
            &[list],
        )
        .expect("ListTag.copy");
        let c_text = jstr(&mut rt, "c");
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/nbt/ListTag",
            "add",
            "(Ljava/lang/Object;)Z",
            &[list_copy, c_text],
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/nbt/ListTag",
                "size",
                "()I",
                &[list_copy],
            ),
            Some(JValue::I32(4))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/nbt/ListTag",
                "size",
                "()I",
                &[list],
            ),
            Some(JValue::I32(3))
        );
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/nbt/ListTag",
            "clear",
            "()V",
            &[list_copy],
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/nbt/ListTag",
                "isEmpty",
                "()Z",
                &[list_copy],
            ),
            Some(JValue::I32(1))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/minecraft/nbt/ListTag",
                "size",
                "()I",
                &[list],
            ),
            Some(JValue::I32(3))
        );
    }

    #[test]
    fn fluid_stack_and_energy_storage_are_stateful() {
        let mut loader = ModClassLoader::new();
        let (registered, _state) = register_default_mod_shims_with_state(&mut loader);
        assert!(registered > 1000);
        let mut rt = McRuntime::new();

        let fluid = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_FLUID, 0));
        let stack = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0));
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/fluids/FluidStack",
            "<init>",
            "(Lnet/minecraft/world/level/material/Fluid;I)V",
            &[stack, fluid, JValue::I32(500)],
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/fluids/FluidStack",
                "getFluid",
                "()Lnet/minecraft/world/level/material/Fluid;",
                &[stack],
            ),
            Some(fluid)
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/fluids/FluidStack",
                "getAmount",
                "()I",
                &[stack],
            ),
            Some(JValue::I32(500))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/fluids/FluidStack",
                "isEmpty",
                "()Z",
                &[stack],
            ),
            Some(JValue::I32(0))
        );
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/fluids/FluidStack",
            "setAmount",
            "(I)V",
            &[stack, JValue::I32(250)],
        );
        let grown = call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/fluids/FluidStack",
            "grow",
            "(I)Lnet/neoforged/neoforge/fluids/FluidStack;",
            &[stack, JValue::I32(100)],
        )
        .expect("grow");
        assert_eq!(grown, stack);
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/fluids/FluidStack",
                "getAmount",
                "()I",
                &[stack],
            ),
            Some(JValue::I32(350))
        );
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/fluids/FluidStack",
            "shrink",
            "(I)V",
            &[stack, JValue::I32(50)],
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/fluids/FluidStack",
                "getAmount",
                "()I",
                &[stack],
            ),
            Some(JValue::I32(300))
        );
        let copy = call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/fluids/FluidStack",
            "copy",
            "()Lnet/neoforged/neoforge/fluids/FluidStack;",
            &[stack],
        )
        .expect("copy");
        assert_ne!(copy, stack);
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/fluids/FluidStack",
                "equals",
                "(Ljava/lang/Object;)Z",
                &[stack, copy],
            ),
            Some(JValue::I32(1))
        );
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/fluids/FluidStack",
            "setAmount",
            "(I)V",
            &[copy, JValue::I32(10)],
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/fluids/FluidStack",
                "equals",
                "(Ljava/lang/Object;)Z",
                &[stack, copy],
            ),
            Some(JValue::I32(0))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/fluids/FluidStack",
                "isSameFluid",
                "(Lnet/neoforged/neoforge/fluids/FluidStack;)Z",
                &[stack, copy],
            ),
            Some(JValue::I32(1))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/fluids/FluidStack",
                "is",
                "(Lnet/minecraft/world/level/material/Fluid;)Z",
                &[stack, fluid],
            ),
            Some(JValue::I32(1))
        );
        let other_fluid = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_FLUID, 0));
        let other_stack = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0));
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/fluids/FluidStack",
            "<init>",
            "(Lnet/minecraft/world/level/material/Fluid;I)V",
            &[other_stack, other_fluid, JValue::I32(300)],
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/fluids/FluidStack",
                "isSameFluid",
                "(Lnet/neoforged/neoforge/fluids/FluidStack;)Z",
                &[stack, other_stack],
            ),
            Some(JValue::I32(0))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/fluids/FluidStack",
                "is",
                "(Lnet/minecraft/world/level/material/Fluid;)Z",
                &[stack, other_fluid],
            ),
            Some(JValue::I32(0))
        );

        let storage = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/energy/EnergyStorage",
            "<init>",
            "(IIII)V",
            &[storage, JValue::I32(1000), JValue::I32(200), JValue::I32(150), JValue::I32(50)],
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/energy/EnergyStorage",
                "getEnergyStored",
                "()I",
                &[storage],
            ),
            Some(JValue::I32(50))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/energy/EnergyStorage",
                "getMaxEnergyStored",
                "()I",
                &[storage],
            ),
            Some(JValue::I32(1000))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/energy/EnergyStorage",
                "canReceive",
                "()Z",
                &[storage],
            ),
            Some(JValue::I32(1))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/energy/EnergyStorage",
                "receiveEnergy",
                "(IZ)I",
                &[storage, JValue::I32(300), JValue::I32(1)],
            ),
            Some(JValue::I32(200))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/energy/EnergyStorage",
                "getEnergyStored",
                "()I",
                &[storage],
            ),
            Some(JValue::I32(50))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/energy/EnergyStorage",
                "receiveEnergy",
                "(IZ)I",
                &[storage, JValue::I32(300), JValue::I32(0)],
            ),
            Some(JValue::I32(200))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/energy/EnergyStorage",
                "getEnergyStored",
                "()I",
                &[storage],
            ),
            Some(JValue::I32(250))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/energy/EnergyStorage",
                "extractEnergy",
                "(IZ)I",
                &[storage, JValue::I32(100), JValue::I32(1)],
            ),
            Some(JValue::I32(100))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/energy/EnergyStorage",
                "getEnergyStored",
                "()I",
                &[storage],
            ),
            Some(JValue::I32(250))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/energy/EnergyStorage",
                "extractEnergy",
                "(IZ)I",
                &[storage, JValue::I32(500), JValue::I32(0)],
            ),
            Some(JValue::I32(150))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/energy/EnergyStorage",
                "getEnergyStored",
                "()I",
                &[storage],
            ),
            Some(JValue::I32(100))
        );
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/energy/EnergyStorage",
            "setEnergy",
            "(I)V",
            &[storage, JValue::I32(950)],
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/energy/EnergyStorage",
                "receiveEnergy",
                "(IZ)I",
                &[storage, JValue::I32(1000), JValue::I32(0)],
            ),
            Some(JValue::I32(50))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/energy/EnergyStorage",
                "getEnergyStored",
                "()I",
                &[storage],
            ),
            Some(JValue::I32(1000))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/energy/EnergyStorage",
                "receiveEnergy",
                "(IZ)I",
                &[storage, JValue::I32(1), JValue::I32(0)],
            ),
            Some(JValue::I32(0))
        );

        let iface = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/energy/IEnergyStorage",
            "<init>",
            "(III)V",
            &[iface, JValue::I32(100), JValue::I32(50), JValue::I32(25)],
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/energy/IEnergyStorage",
                "getEnergyStored",
                "()I",
                &[iface],
            ),
            Some(JValue::I32(0))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/energy/IEnergyStorage",
                "receiveEnergy",
                "(IZ)I",
                &[iface, JValue::I32(60), JValue::I32(0)],
            ),
            Some(JValue::I32(50))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/energy/IEnergyStorage",
                "extractEnergy",
                "(IZ)I",
                &[iface, JValue::I32(100), JValue::I32(0)],
            ),
            Some(JValue::I32(25))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "net/neoforged/neoforge/energy/IEnergyStorage",
                "getEnergyStored",
                "()I",
                &[iface],
            ),
            Some(JValue::I32(25))
        );
    }

    #[test]
    fn uuid_arrays_and_collections_are_stateful() {
        let mut loader = ModClassLoader::new();
        let (registered, _state) = register_default_mod_shims_with_state(&mut loader);
        assert!(registered > 1000);
        let mut rt = McRuntime::new();

        let text = "123e4567-e89b-12d3-a456-426614174000";
        let uuid_text = jstr(&mut rt, text);
        let uuid = call_shim(
            &mut loader,
            &mut rt,
            "java/util/UUID",
            "fromString",
            "(Ljava/lang/String;)Ljava/util/UUID;",
            &[uuid_text],
        )
        .expect("UUID.fromString");
        assert_eq!(
            call_str(
                &mut loader,
                &mut rt,
                "java/util/UUID",
                "toString",
                "()Ljava/lang/String;",
                &[uuid],
            ),
            text
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "java/util/UUID",
                "getMostSignificantBits",
                "()J",
                &[uuid],
            ),
            Some(JValue::I64(0x123e_4567_e89b_12d3_u64 as i64))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "java/util/UUID",
                "getLeastSignificantBits",
                "()J",
                &[uuid],
            ),
            Some(JValue::I64(0xa456_4266_1417_4000_u64 as i64))
        );
        let same_uuid = call_shim(
            &mut loader,
            &mut rt,
            "java/util/UUID",
            "fromString",
            "(Ljava/lang/String;)Ljava/util/UUID;",
            &[uuid_text],
        )
        .expect("UUID.fromString same");
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "java/util/UUID",
                "equals",
                "(Ljava/lang/Object;)Z",
                &[uuid, same_uuid],
            ),
            Some(JValue::I32(1))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "java/util/UUID",
                "hashCode",
                "()I",
                &[uuid],
            ),
            call_shim(
                &mut loader,
                &mut rt,
                "java/util/UUID",
                "hashCode",
                "()I",
                &[same_uuid],
            )
        );
        let random_a = call_shim(&mut loader, &mut rt, "java/util/UUID", "randomUUID", "()Ljava/util/UUID;", &[])
            .expect("randomUUID");
        let random_b = call_shim(&mut loader, &mut rt, "java/util/UUID", "randomUUID", "()Ljava/util/UUID;", &[])
            .expect("randomUUID");
        assert_ne!(random_a, random_b);
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "java/util/UUID",
                "equals",
                "(Ljava/lang/Object;)Z",
                &[random_a, random_b],
            ),
            Some(JValue::I32(0))
        );
        let name_bytes = alloc_object_array(
            &mut rt,
            &[JValue::I32(1), JValue::I32(2), JValue::I32(3)],
        );
        let named_a = call_shim(
            &mut loader,
            &mut rt,
            "java/util/UUID",
            "nameUUIDFromBytes",
            "([B)Ljava/util/UUID;",
            &[name_bytes],
        )
        .expect("nameUUIDFromBytes");
        let named_b = call_shim(
            &mut loader,
            &mut rt,
            "java/util/UUID",
            "nameUUIDFromBytes",
            "([B)Ljava/util/UUID;",
            &[name_bytes],
        )
        .expect("nameUUIDFromBytes repeat");
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "java/util/UUID",
                "equals",
                "(Ljava/lang/Object;)Z",
                &[named_a, named_b],
            ),
            Some(JValue::I32(1))
        );

        let array = rt.heap.alloc_int_array(5);
        for (index, value) in [5, 1, 4, 2, 3].into_iter().enumerate() {
            rt.heap.int_array_set(array, index, value).expect("set array");
        }
        let array_value = JValue::Ref(array);
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/Arrays",
            "sort",
            "([I)V",
            &[array_value],
        );
        let sorted: Vec<i32> = (0..5)
            .map(|index| rt.heap.int_array_get(array, index).expect("get sorted"))
            .collect();
        assert_eq!(sorted, vec![1, 2, 3, 4, 5]);
        assert_eq!(
            call_str(
                &mut loader,
                &mut rt,
                "java/util/Arrays",
                "toString",
                "([I)Ljava/lang/String;",
                &[array_value],
            ),
            "[1, 2, 3, 4, 5]"
        );
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/Arrays",
            "fill",
            "([II)V",
            &[array_value, JValue::I32(7)],
        );
        assert_eq!(
            call_str(
                &mut loader,
                &mut rt,
                "java/util/Arrays",
                "toString",
                "([I)Ljava/lang/String;",
                &[array_value],
            ),
            "[7, 7, 7, 7, 7]"
        );
        let other_array = rt.heap.alloc_int_array(5);
        for index in 0..5 {
            rt.heap.int_array_set(other_array, index, 7).expect("set other array");
        }
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "java/util/Arrays",
                "equals",
                "([I[I)Z",
                &[array_value, JValue::Ref(other_array)],
            ),
            Some(JValue::I32(1))
        );
        rt.heap.int_array_set(other_array, 2, 8).expect("change other array");
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "java/util/Arrays",
                "equals",
                "([I[I)Z",
                &[array_value, JValue::Ref(other_array)],
            ),
            Some(JValue::I32(0))
        );
        let x_text = jstr(&mut rt, "x");
        let y_text = jstr(&mut rt, "y");
        let object_array = alloc_object_array(&mut rt, &[x_text, y_text]);
        let as_list = call_shim(
            &mut loader,
            &mut rt,
            "java/util/Arrays",
            "asList",
            "([Ljava/lang/Object;)Ljava/util/List;",
            &[object_array],
        )
        .expect("Arrays.asList");
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "java/util/List",
                "get",
                "(I)Ljava/lang/Object;",
                &[as_list, JValue::I32(1)],
            )
            .and_then(|value| heap_string(&rt, value)),
            Some("y".to_owned())
        );

        let list = JValue::Ref(rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0));
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/ArrayList",
            "<init>",
            "()V",
            &[list],
        );
        for value in [10, 2, 33] {
            call_shim(
                &mut loader,
                &mut rt,
                "java/util/ArrayList",
                "add",
                "(Ljava/lang/Object;)Z",
                &[list, JValue::I32(value)],
            );
        }
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/Collections",
            "sort",
            "(Ljava/util/List;)V",
            &[list],
        );
        let first = call_shim(
            &mut loader,
            &mut rt,
            "java/util/List",
            "get",
            "(I)Ljava/lang/Object;",
            &[list, JValue::I32(0)],
        );
        assert_eq!(first, Some(JValue::I32(2)));
        let last = call_shim(
            &mut loader,
            &mut rt,
            "java/util/List",
            "get",
            "(I)Ljava/lang/Object;",
            &[list, JValue::I32(2)],
        );
        assert_eq!(last, Some(JValue::I32(33)));
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "java/util/Collections",
                "max",
                "(Ljava/util/Collection;)Ljava/lang/Object;",
                &[list],
            ),
            Some(JValue::I32(33))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "java/util/Collections",
                "min",
                "(Ljava/util/Collection;)Ljava/lang/Object;",
                &[list],
            ),
            Some(JValue::I32(2))
        );
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/Collections",
            "reverse",
            "(Ljava/util/List;)V",
            &[list],
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "java/util/List",
                "get",
                "(I)Ljava/lang/Object;",
                &[list, JValue::I32(0)],
            ),
            Some(JValue::I32(33))
        );
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/Collections",
            "swap",
            "(Ljava/util/List;II)V",
            &[list, JValue::I32(0), JValue::I32(2)],
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "java/util/List",
                "get",
                "(I)Ljava/lang/Object;",
                &[list, JValue::I32(0)],
            ),
            Some(JValue::I32(2))
        );
        let snapshot = call_shim(
            &mut loader,
            &mut rt,
            "java/util/Collections",
            "unmodifiableList",
            "(Ljava/util/List;)Ljava/util/List;",
            &[list],
        )
        .expect("unmodifiableList");
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/ArrayList",
            "add",
            "(Ljava/lang/Object;)Z",
            &[list, JValue::I32(99)],
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "java/util/List",
                "size",
                "()I",
                &[snapshot],
            ),
            Some(JValue::I32(3))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "java/util/List",
                "size",
                "()I",
                &[list],
            ),
            Some(JValue::I32(4))
        );
        let only_text = jstr(&mut rt, "only");
        let singleton = call_shim(
            &mut loader,
            &mut rt,
            "java/util/Collections",
            "singletonList",
            "(Ljava/lang/Object;)Ljava/util/List;",
            &[only_text],
        )
        .expect("singletonList");
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "java/util/List",
                "size",
                "()I",
                &[singleton],
            ),
            Some(JValue::I32(1))
        );
        let empty = call_shim(
            &mut loader,
            &mut rt,
            "java/util/Collections",
            "emptyList",
            "()Ljava/util/List;",
            &[],
        )
        .expect("emptyList");
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "java/util/List",
                "isEmpty",
                "()Z",
                &[empty],
            ),
            Some(JValue::I32(1))
        );
        let set = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_HASH_SET, 0));
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/HashSet",
            "<init>",
            "()V",
            &[set],
        );
        let set_a = jstr(&mut rt, "a");
        let set_b = jstr(&mut rt, "b");
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "java/util/HashSet",
                "add",
                "(Ljava/lang/Object;)Z",
                &[set, set_a],
            ),
            Some(JValue::I32(1))
        );
        call_shim(
            &mut loader,
            &mut rt,
            "java/util/HashSet",
            "add",
            "(Ljava/lang/Object;)Z",
            &[set, set_b],
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "java/util/HashSet",
                "add",
                "(Ljava/lang/Object;)Z",
                &[set, set_a],
            ),
            Some(JValue::I32(0))
        );
        let unmodifiable_set = call_shim(
            &mut loader,
            &mut rt,
            "java/util/Collections",
            "unmodifiableSet",
            "(Ljava/util/Set;)Ljava/util/Set;",
            &[set],
        )
        .expect("unmodifiableSet");
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "size",
                "()I",
                &[unmodifiable_set],
            ),
            Some(JValue::I32(2))
        );
        assert_eq!(
            call_shim(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "contains",
                "(Ljava/lang/Object;)Z",
                &[unmodifiable_set, set_b],
            ),
            Some(JValue::I32(1))
        );
    }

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
}
