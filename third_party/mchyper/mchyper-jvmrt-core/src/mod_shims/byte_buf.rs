//! Shims standing in for `FriendlyByteBuf`.

use super::*;
use crate::mod_shims::block_pos::{alloc_block_pos, pos_of};
use crate::mod_shims::collections::list_values;
use crate::mod_shims::uuid::{alloc_uuid, uuid_bits};

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) byte_bufs: HashMap<i32, ByteBufState>,
}

#[derive(Default)]
pub(super) struct ByteBufState {
    pub(super) data: Vec<u8>,
    pub(super) cursor: usize,
}

impl ByteBufState {
    pub(super) fn write_varint(&mut self, value: i32) {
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

    pub(super) fn read_varint(&mut self) -> Result<i32, String> {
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

    pub(super) fn read_exact(&mut self, count: usize) -> Result<Vec<u8>, String> {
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

    pub(super) fn read_u8(&mut self) -> Result<u8, String> {
        Ok(self.read_exact(1)?[0])
    }

    pub(super) fn write_varlong(&mut self, value: i64) {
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

    pub(super) fn read_varlong(&mut self) -> Result<i64, String> {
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

    pub(super) fn write_utf(&mut self, text: &str) {
        let bytes = text.as_bytes();
        self.write_varint(bytes.len() as i32);
        self.data.extend_from_slice(bytes);
    }

    pub(super) fn read_utf(&mut self) -> Result<String, String> {
        let len = self.read_varint()?.max(0) as usize;
        let bytes = self.read_exact(len)?;
        String::from_utf8(bytes).map_err(|err| format!("bad utf8: {err}"))
    }
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    // ---- Shim Pack #3: FriendlyByteBuf / RegistryFriendlyByteBuf ----
    for owner in [
        "net/minecraft/network/FriendlyByteBuf",
        "net/minecraft/network/RegistryFriendlyByteBuf",
    ] {
        reg(loader, state, count, owner, "<init>", "()V", |state, rt, args| {
            let handle = recv_handle(args)?;
            lock(state).byte_buf.byte_bufs.insert(handle.0, ByteBufState::default());
            let _ = rt;
            Ok(None)
        });
        reg(loader, state, count, owner, "<init>", "(Lio/netty/buffer/ByteBuf;Lnet/minecraft/core/RegistryAccess;)V", |state, _, args| {
            let handle = recv_handle(args)?;
            lock(state).byte_buf.byte_bufs.insert(handle.0, ByteBufState::default());
            Ok(None)
        });
        reg(loader, state, count, owner, "writeInt", "(I)Lnet/minecraft/network/FriendlyByteBuf;", |state, _, args| {
            let handle = recv_handle(args)?;
            let value = i32_arg(args, 1)?;
            lock(state).byte_buf.byte_bufs.entry(handle.0).or_default().data.extend_from_slice(&value.to_be_bytes());
            Ok(Some(JValue::Ref(handle)))
        });
        reg(loader, state, count, owner, "readInt", "()I", |state, _, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            let bytes = st.byte_buf.byte_bufs.entry(handle.0).or_default().read_exact(4)?;
            Ok(Some(JValue::I32(i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))))
        });
        reg(loader, state, count, owner, "writeVarInt", "(I)Lnet/minecraft/network/FriendlyByteBuf;", |state, _, args| {
            let handle = recv_handle(args)?;
            let value = i32_arg(args, 1)?;
            lock(state).byte_buf.byte_bufs.entry(handle.0).or_default().write_varint(value);
            Ok(Some(JValue::Ref(handle)))
        });
        reg(loader, state, count, owner, "readVarInt", "()I", |state, _, args| {
            let handle = recv_handle(args)?;
            let value = lock(state).byte_buf.byte_bufs.entry(handle.0).or_default().read_varint()?;
            Ok(Some(JValue::I32(value)))
        });
        reg(loader, state, count, owner, "writeLong", "(J)Lnet/minecraft/network/FriendlyByteBuf;", |state, _, args| {
            let handle = recv_handle(args)?;
            let value = i64_arg(args, 1)?;
            lock(state).byte_buf.byte_bufs.entry(handle.0).or_default().data.extend_from_slice(&value.to_be_bytes());
            Ok(Some(JValue::Ref(handle)))
        });
        reg(loader, state, count, owner, "readLong", "()J", |state, _, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            let bytes = st.byte_buf.byte_bufs.entry(handle.0).or_default().read_exact(8)?;
            Ok(Some(JValue::I64(i64::from_be_bytes(bytes.try_into().map_err(|_| "bad long bytes".to_owned())?))))
        });
        reg(loader, state, count, owner, "writeBoolean", "(Z)Lnet/minecraft/network/FriendlyByteBuf;", |state, _, args| {
            let handle = recv_handle(args)?;
            let value = if i32_arg(args, 1)? != 0 { 1_u8 } else { 0_u8 };
            lock(state).byte_buf.byte_bufs.entry(handle.0).or_default().data.push(value);
            Ok(Some(JValue::Ref(handle)))
        });
        reg(loader, state, count, owner, "readBoolean", "()Z", |state, _, args| {
            let handle = recv_handle(args)?;
            let value = lock(state).byte_buf.byte_bufs.entry(handle.0).or_default().read_u8()?;
            Ok(Some(JValue::I32(i32::from(value != 0))))
        });
        reg(loader, state, count, owner, "writeByte", "(I)Lnet/minecraft/network/FriendlyByteBuf;", |state, _, args| {
            let handle = recv_handle(args)?;
            let value = i32_arg(args, 1)? as u8;
            lock(state).byte_buf.byte_bufs.entry(handle.0).or_default().data.push(value);
            Ok(Some(JValue::Ref(handle)))
        });
        reg(loader, state, count, owner, "readByte", "()B", |state, _, args| {
            let handle = recv_handle(args)?;
            let value = lock(state).byte_buf.byte_bufs.entry(handle.0).or_default().read_u8()?;
            Ok(Some(JValue::I32(i32::from(value as i8))))
        });
        reg(loader, state, count, owner, "writeUtf", "(Ljava/lang/String;)Lnet/minecraft/network/FriendlyByteBuf;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let text = str_arg(rt, args, 1)?;
            let bytes = text.as_bytes();
            let mut st = lock(state);
            let buf = st.byte_buf.byte_bufs.entry(handle.0).or_default();
            buf.write_varint(bytes.len() as i32);
            buf.data.extend_from_slice(bytes);
            Ok(Some(JValue::Ref(handle)))
        });
        reg(loader, state, count, owner, "readUtf", "()Ljava/lang/String;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let (length, bytes) = {
                let mut st = lock(state);
                let buf = st.byte_buf.byte_bufs.entry(handle.0).or_default();
                let length = buf.read_varint()?.max(0) as usize;
                let bytes = buf.read_exact(length)?;
                (length, bytes)
            };
            let _ = length;
            let text = String::from_utf8(bytes).map_err(|err| format!("readUtf bad utf8: {err}"))?;
            Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
        });
        reg(loader, state, count, owner, "writeBlockPos", "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/network/FriendlyByteBuf;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let pos_handle = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "writeBlockPos pos missing".to_owned())?;
            let coords = {
                let st = lock(state);
                pos_of(rt, &st, pos_handle).ok_or_else(|| "writeBlockPos pos not BlockPos".to_owned())?
            };
            let mut st = lock(state);
            let buf = st.byte_buf.byte_bufs.entry(handle.0).or_default();
            buf.data.extend_from_slice(&(coords.0 as i64).to_be_bytes());
            buf.data.extend_from_slice(&(coords.1 as i64).to_be_bytes());
            buf.data.extend_from_slice(&(coords.2 as i64).to_be_bytes());
            Ok(Some(JValue::Ref(handle)))
        });
        reg(loader, state, count, owner, "readBlockPos", "()Lnet/minecraft/core/BlockPos;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            let coords = {
                let buf = st.byte_buf.byte_bufs.entry(handle.0).or_default();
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
    for owner in ["net/minecraft/network/FriendlyByteBuf", "net/minecraft/network/RegistryFriendlyByteBuf"] {
        reg_ctx(loader, state, count, owner, "writeNbt", "(Lnet/minecraft/nbt/Tag;)Lnet/minecraft/network/FriendlyByteBuf;", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let tag = args.get(1).copied().unwrap_or(JValue::Null);
            let text = if is_null_value(tag) { "null".to_owned() } else { nbt_bridge::snbt(loader, rt, tag)? };
            let mut st = lock(state);
            let buf = st.byte_buf.byte_bufs.entry(handle.0).or_default();
            buf.write_utf(&text);
            Ok(Some(JValue::Ref(handle)))
        });
        reg_ctx(loader, state, count, owner, "readNbt", "()Lnet/minecraft/nbt/CompoundTag;", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let text = {
                let mut st = lock(state);
                let buf = st.byte_buf.byte_bufs.entry(handle.0).or_default();
                buf.read_utf()?
            };
            if text == "null" {
                return Ok(Some(JValue::Null));
            }
            Ok(Some(nbt_bridge::parse_snbt(loader, rt, &text)?))
        });
        reg(loader, state, count, owner, "writeUUID", "(Ljava/util/UUID;)Lnet/minecraft/network/FriendlyByteBuf;", |state, _rt, args| {
            let handle = recv_handle(args)?;
            let uuid = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "writeUUID uuid missing".to_owned())?;
            let (msb, lsb) = uuid_bits(&lock(state), uuid).ok_or_else(|| "writeUUID arg not UUID".to_owned())?;
            let mut st = lock(state);
            let buf = st.byte_buf.byte_bufs.entry(handle.0).or_default();
            buf.data.extend_from_slice(&msb.to_be_bytes());
            buf.data.extend_from_slice(&lsb.to_be_bytes());
            Ok(Some(JValue::Ref(handle)))
        });
        reg(loader, state, count, owner, "readUUID", "()Ljava/util/UUID;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let (msb, lsb) = {
                let mut st = lock(state);
                let buf = st.byte_buf.byte_bufs.entry(handle.0).or_default();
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
            let ordinal = enum_value.as_ref().and_then(|h| lock(state).objects.enums.get(&h.0).map(|e| e.1)).unwrap_or_else(|| {
                let _ = loader.class_name_of_handle(handle, rt);
                0
            });
            let mut st = lock(state);
            st.byte_buf.byte_bufs.entry(handle.0).or_default().write_varint(ordinal);
            Ok(Some(JValue::Ref(handle)))
        });
        reg_ctx(loader, state, count, owner, "readEnum", "(Ljava/lang/Class;)Ljava/lang/Enum;", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let class_handle = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "readEnum class missing".to_owned())?;
            let ordinal = {
                let mut st = lock(state);
                st.byte_buf.byte_bufs.entry(handle.0).or_default().read_varint()?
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
                st.byte_buf.byte_bufs.entry(handle.0).or_default().write_varint(collection.len() as i32);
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
                st.byte_buf.byte_bufs.entry(handle.0).or_default().read_varint()?
            };
            let mut items = Vec::new();
            for _ in 0..count.max(0) {
                let item = invoke_object_method(loader, rt, decoder, "decode", "(Ljava/lang/Object;)Ljava/lang/Object;", &[JValue::Ref(handle)])?.unwrap_or(JValue::Null);
                items.push(item);
            }
            let mut st = lock(state);
            let list_handle = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
            st.collections.lists.insert(list_handle.0, items);
            Ok(Some(JValue::Ref(list_handle)))
        });
    }
}

#[cfg(test)]
mod tests;
