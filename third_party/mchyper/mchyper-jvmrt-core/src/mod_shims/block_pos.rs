//! Shims standing in for `BlockPos`.

use super::*;
use crate::mod_shims::direction::direction_of;

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) block_positions: HashMap<i32, (i32, i32, i32)>,
}

pub(super) fn pos_of(rt: &McRuntime, state: &ShimState, handle: ObjHandle) -> Option<(i32, i32, i32)> {
    if let Some(coords) = state.block_pos.block_positions.get(&handle.0) {
        return Some(*coords);
    }
    let x = rt.heap.get_field(handle, 0).ok()?.as_i32()?;
    let y = rt.heap.get_field(handle, 1).ok()?.as_i32()?;
    let z = rt.heap.get_field(handle, 2).ok()?.as_i32()?;
    Some((x, y, z))
}

pub(super) fn block_pos_hash(x: i32, y: i32, z: i32) -> i32 {
    let mut hash = x;
    hash = hash.wrapping_mul(31).wrapping_add(y);
    hash.wrapping_mul(31).wrapping_add(z)
}

pub(super) fn alloc_block_pos(
    rt: &mut McRuntime,
    state: &mut ShimState,
    coords: (i32, i32, i32),
) -> ObjHandle {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_BLOCK_POS, 3);
    state.block_pos.block_positions.insert(handle.0, coords);
    mirror_field(rt, handle, 0, JValue::I32(coords.0));
    mirror_field(rt, handle, 1, JValue::I32(coords.1));
    mirror_field(rt, handle, 2, JValue::I32(coords.2));
    handle
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {

    // ---- net/minecraft/core/BlockPos ----
    reg(loader, state, count, "net/minecraft/core/BlockPos", "<init>", "(III)V", |state, rt, args| {
        let handle = recv_handle(args)?;
        let coords = (i32_arg(args, 1)?, i32_arg(args, 2)?, i32_arg(args, 3)?);
        let mut st = lock(state);
        st.block_pos.block_positions.insert(handle.0, coords);
        mirror_field(rt, handle, 0, JValue::I32(coords.0));
        mirror_field(rt, handle, 1, JValue::I32(coords.1));
        mirror_field(rt, handle, 2, JValue::I32(coords.2));
        Ok(None)
    });
    for (name, slot) in [("getX", 0_usize), ("getY", 1_usize), ("getZ", 2_usize)] {
        reg(loader, state, count, "net/minecraft/core/BlockPos", name, "()I", move |state, rt, args| {
            let handle = recv_handle(args)?;
            let st = lock(state);
            let coords = pos_of(rt, &st, handle).ok_or_else(|| format!("{name} on non-BlockPos"))?;
            let value = [coords.0, coords.1, coords.2][slot];
            Ok(Some(JValue::I32(value)))
        });
    }
    let blockpos_move = |loader: &mut ModClassLoader, count: &mut usize, name: &str, dx: i32, dy: i32, dz: i32| {
        let name_owned = name.to_owned();
        reg(loader, state, count, "net/minecraft/core/BlockPos", name, "()Lnet/minecraft/core/BlockPos;", move |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            let (x, y, z) = pos_of(rt, &st, handle).ok_or_else(|| format!("{name_owned} on non-BlockPos"))?;
            let moved = alloc_block_pos(rt, &mut st, (x.wrapping_add(dx), y.wrapping_add(dy), z.wrapping_add(dz)));
            Ok(Some(JValue::Ref(moved)))
        });
    };
    blockpos_move(loader, count, "above", 0, 1, 0);
    blockpos_move(loader, count, "below", 0, -1, 0);
    blockpos_move(loader, count, "north", 0, 0, -1);
    blockpos_move(loader, count, "south", 0, 0, 1);
    blockpos_move(loader, count, "east", 1, 0, 0);
    blockpos_move(loader, count, "west", -1, 0, 0);
    reg(loader, state, count, "net/minecraft/core/BlockPos", "offset", "(III)Lnet/minecraft/core/BlockPos;", |state, rt, args| {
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
    reg(loader, state, count, "net/minecraft/core/BlockPos", "relative", "(Lnet/minecraft/core/Direction;)Lnet/minecraft/core/BlockPos;", |state, rt, args| {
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
    reg(loader, state, count, "net/minecraft/core/BlockPos", "relative", "(Lnet/minecraft/core/Direction;I)Lnet/minecraft/core/BlockPos;", |state, rt, args| {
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
    reg(loader, state, count, "net/minecraft/core/BlockPos", "offset", "(Lnet/minecraft/core/Direction;)Lnet/minecraft/core/BlockPos;", |state, rt, args| {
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
    reg(loader, state, count, "net/minecraft/core/BlockPos", "offset", "(Lnet/minecraft/core/Direction;I)Lnet/minecraft/core/BlockPos;", |state, rt, args| {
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
    reg(loader, state, count, "net/minecraft/core/BlockPos", "equals", "(Ljava/lang/Object;)Z", |state, rt, args| {
        let handle = recv_handle(args)?;
        let other = args.get(1).and_then(|value| value.as_ref());
        let st = lock(state);
        let equal = match (pos_of(rt, &st, handle), other.and_then(|h| pos_of(rt, &st, h))) {
            (Some(a), Some(b)) => a == b,
            _ => other == Some(handle),
        };
        Ok(Some(JValue::I32(i32::from(equal))))
    });
    reg(loader, state, count, "net/minecraft/core/BlockPos", "hashCode", "()I", |state, rt, args| {
        let handle = recv_handle(args)?;
        let st = lock(state);
        let (x, y, z) = pos_of(rt, &st, handle).ok_or_else(|| "hashCode on non-BlockPos".to_owned())?;
        Ok(Some(JValue::I32(block_pos_hash(x, y, z))))
    });
}

#[cfg(test)]
mod tests;
