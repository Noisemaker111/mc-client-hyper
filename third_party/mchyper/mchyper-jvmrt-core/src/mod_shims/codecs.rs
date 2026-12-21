//! Shims standing in for Mojang `Codec`/`DataResult`, `StreamCodec`, `ByteBufCodecs` and packet payloads.

use super::*;
use crate::mod_shims::byte_buf::ByteBufState;
use crate::mod_shims::collections::list_values;
use crate::mod_shims::uuid::{alloc_uuid, uuid_bits};

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) codecs: HashMap<i32, CodecData>,
    pub(super) stream_codecs: HashMap<i32, StreamCodecData>,
    pub(super) data_results: HashMap<i32, Option<JValue>>,
}

#[derive(Clone)]
pub(super) enum CodecData {
    Primitive(String),
}

#[derive(Clone)]
pub(super) enum StreamCodecData {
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

pub(super) fn alloc_codec(rt: &mut McRuntime, state: &mut ShimState, data: CodecData) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_CODEC, 0);
    state.codecs.codecs.insert(handle.0, data);
    JValue::Ref(handle)
}

pub(super) fn alloc_stream_codec(
    rt: &mut McRuntime,
    state: &mut ShimState,
    data: StreamCodecData,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_STREAM_CODEC, 0);
    state.codecs.stream_codecs.insert(handle.0, data);
    JValue::Ref(handle)
}

pub(super) fn alloc_data_result_ok(rt: &mut McRuntime, state: &mut ShimState, value: JValue) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_DATA_RESULT, 0);
    state.codecs.data_results.insert(handle.0, Some(value));
    JValue::Ref(handle)
}

pub(super) fn stream_write_primitive(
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

pub(super) fn stream_read_primitive(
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

pub(super) fn stream_encode(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    codec: JValue,
    buf_handle: ObjHandle,
    value: JValue,
) -> Result<(), ClassLoadError> {
    let handle = codec.as_ref().ok_or_else(|| "StreamCodec receiver missing".to_owned())?;
    let data = lock(state)
        .codecs.stream_codecs
        .get(&handle.0)
        .cloned()
        .ok_or_else(|| "unknown StreamCodec".to_owned())?;
    match data {
        StreamCodecData::Primitive(kind) => {
            if kind == "COMPOUND_TAG" || kind == "NBT" {
                let text = if is_null_value(value) { "null".to_owned() } else { nbt_bridge::snbt(loader, rt, value)? };
                let mut st = lock(state);
                let buf = st.byte_buf.byte_bufs.entry(buf_handle.0).or_default();
                buf.write_utf(&text);
                return Ok(());
            }
            if kind == "UUID" {
                let bits = value.as_ref().and_then(|h| uuid_bits(&lock(state), h));
                let (msb, lsb) = bits.ok_or_else(|| "StreamCodec UUID value not UUID".to_owned())?;
                let mut st = lock(state);
                let buf = st.byte_buf.byte_bufs.entry(buf_handle.0).or_default();
                buf.data.extend_from_slice(&msb.to_be_bytes());
                buf.data.extend_from_slice(&lsb.to_be_bytes());
                return Ok(());
            }
            let mut st = lock(state);
            let unboxed = value
                .as_ref()
                .and_then(|h| st.boxed_numbers.boxed.get(&h.0).copied())
                .unwrap_or(value);
            let buf = st.byte_buf.byte_bufs.entry(buf_handle.0).or_default();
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
                    .and_then(|handle| st.collections.maps.get(&handle.0).cloned())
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
                let buf = st.byte_buf.byte_bufs.entry(buf_handle.0).or_default();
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
                let buf = st.byte_buf.byte_bufs.entry(buf_handle.0).or_default();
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
                let buf = st.byte_buf.byte_bufs.entry(buf_handle.0).or_default();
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
                .and_then(|rh| lock(state).codecs.data_results.get(&rh.0).copied().flatten())
                .unwrap_or(value);
            let text = {
                let st = lock(state);
                stringify(rt, &st, encoded)
            };
            let mut st = lock(state);
            let buf = st.byte_buf.byte_bufs.entry(buf_handle.0).or_default();
            buf.write_utf(&text);
            Ok(())
        }
        StreamCodecData::Applied { inner, .. } => {
            let inner_value = JValue::Ref(ObjHandle(inner));
            stream_encode(loader, state, rt, inner_value, buf_handle, value)
        }
    }
}

pub(super) fn stream_decode(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    codec: JValue,
    buf_handle: ObjHandle,
) -> Result<JValue, ClassLoadError> {
    let handle = codec.as_ref().ok_or_else(|| "StreamCodec receiver missing".to_owned())?;
    let data = lock(state)
        .codecs.stream_codecs
        .get(&handle.0)
        .cloned()
        .ok_or_else(|| "unknown StreamCodec".to_owned())?;
    match data {
        StreamCodecData::Primitive(kind) => {
            if kind == "COMPOUND_TAG" || kind == "NBT" {
                let text = {
                    let mut st = lock(state);
                    let buf = st.byte_buf.byte_bufs.entry(buf_handle.0).or_default();
                    buf.read_utf()?
                };
                if text == "null" {
                    return Ok(JValue::Null);
                }
                return nbt_bridge::parse_snbt(loader, rt, &text);
            }
            if kind == "UUID" {
                let (msb, lsb) = {
                    let mut st = lock(state);
                    let buf = st.byte_buf.byte_bufs.entry(buf_handle.0).or_default();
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
                    let buf = st.byte_buf.byte_bufs.entry(buf_handle.0).or_default();
                    buf.read_utf()?
                };
                return Ok(JValue::Ref(rt.heap.alloc_string(text)));
            }
            let mut st = lock(state);
            let buf = st.byte_buf.byte_bufs.entry(buf_handle.0).or_default();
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
                let buf = st.byte_buf.byte_bufs.entry(buf_handle.0).or_default();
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
            st.collections.maps.insert(map_handle.0, map);
            Ok(JValue::Ref(map_handle))
        }
        StreamCodecData::Unit(unit) => Ok(unit),
        StreamCodecData::Collection { inner, factory } => {
            let count = {
                let mut st = lock(state);
                let buf = st.byte_buf.byte_bufs.entry(buf_handle.0).or_default();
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
            st.collections.lists.insert(list_handle.0, items);
            Ok(JValue::Ref(list_handle))
        }
        StreamCodecData::Optional { inner } => {
            let present = {
                let mut st = lock(state);
                let buf = st.byte_buf.byte_bufs.entry(buf_handle.0).or_default();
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
                let buf = st.byte_buf.byte_bufs.entry(buf_handle.0).or_default();
                buf.read_utf()?
            };
            let input = JValue::Ref(rt.heap.alloc_string(text));
            let codec_handle = JValue::Ref(ObjHandle(inner));
            let result = codec_decode_value(loader, state, rt, codec_handle, input)?;
            let decoded = result
                .as_ref()
                .and_then(|rh| lock(state).codecs.data_results.get(&rh.0).copied().flatten());
            Ok(decoded.unwrap_or(input))
        }
        StreamCodecData::Applied { inner, .. } => {
            let inner_value = JValue::Ref(ObjHandle(inner));
            stream_decode(loader, state, rt, inner_value, buf_handle)
        }
    }
}

pub(super) fn codec_encode_value(
    _loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    codec: JValue,
    value: JValue,
) -> Result<JValue, String> {
    let handle = codec.as_ref().ok_or_else(|| "Codec receiver missing".to_owned())?;
    let data = lock(state)
        .codecs.codecs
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

pub(super) fn codec_decode_value(
    _loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    codec: JValue,
    input: JValue,
) -> Result<JValue, String> {
    let handle = codec.as_ref().ok_or_else(|| "Codec receiver missing".to_owned())?;
    let data = lock(state)
        .codecs.codecs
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

pub(super) fn alloc_codec_operation(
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

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {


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
    for (owner, field, kind) in [
        ("net/minecraft/core/UUIDUtil", "CODEC", "STRING"),
        ("net/minecraft/resources/ResourceLocation", "CODEC", "STRING"),
        ("net/minecraft/core/BlockPos", "CODEC", "INT"),
        ("net/minecraft/core/Direction", "CODEC", "STRING"),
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
    {
        let captured = state.clone();
        loader.register_static_field_factory("net/minecraft/util/Unit", "INSTANCE", "Lnet/minecraft/util/Unit;", Arc::new(move |rt| {
            let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
            lock(&captured).object_props.entry(handle.0).or_default();
            JValue::Ref(handle)
        }));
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
}
