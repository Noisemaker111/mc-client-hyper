//! Shims standing in for `UUID` and `UUIDUtil`.

use super::*;
use crate::mod_shims::codecs::{StreamCodecData, alloc_stream_codec};

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) uuids: HashMap<i32, (i64, i64)>,
    pub(super) uuid_counter: u64,
}

pub(super) fn alloc_uuid(rt: &mut McRuntime, state: &mut ShimState, msb: i64, lsb: i64) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_UUID, 0);
    state.uuid.uuids.insert(handle.0, (msb, lsb));
    JValue::Ref(handle)
}

pub(super) fn uuid_bits(state: &ShimState, handle: ObjHandle) -> Option<(i64, i64)> {
    state.uuid.uuids.get(&handle.0).copied()
}

pub(super) fn parse_uuid_text(text: &str) -> Result<(i64, i64), String> {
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

pub(super) fn uuid_to_string_text(msb: i64, lsb: i64) -> String {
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

pub(super) fn next_uuid_bits(state: &mut ShimState) -> (i64, i64) {
    state.uuid.uuid_counter = state.uuid.uuid_counter.wrapping_add(1);
    let mut seed = state.uuid.uuid_counter.wrapping_mul(0x9E37_79B9_7F4A_7C15)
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

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    // ---- Pack #4: java/util/UUID ----
    reg(loader, state, count, "java/util/UUID", "<init>", "(JJ)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let msb = i64_arg(args, 1)?;
        let lsb = i64_arg(args, 2)?;
        lock(state).uuid.uuids.insert(handle.0, (msb, lsb));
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
    {
        let captured = state.clone();
        loader.register_static_field_factory("net/minecraft/core/UUIDUtil", "STREAM_CODEC", "Lnet/minecraft/network/codec/StreamCodec;", Arc::new(move |rt| {
            let mut st = lock(&captured);
            alloc_stream_codec(rt, &mut st, StreamCodecData::Primitive("UUID".to_owned()))
        }));
    }
}

#[cfg(test)]
mod tests;
