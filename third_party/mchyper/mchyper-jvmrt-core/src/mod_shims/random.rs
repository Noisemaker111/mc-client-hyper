//! Shims standing in for `Random`, `RandomSource` and atomics.

use super::*;

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) random_seed: HashMap<i32, u64>,
}

pub(super) fn next_random(state: &mut ShimState, handle: i32) -> u64 {
    let mut x = state.random.random_seed.get(&handle).copied().unwrap_or(0x9E37_79B9_7F4A_7C15);
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    state.random.random_seed.insert(handle, x);
    x
}

/// SplitMix64 draw for `java.util.Random` seeded state.
pub(super) fn next_splitmix64(state: &mut ShimState, handle: i32) -> u64 {
    let entry = state
        .random.random_seed
        .entry(handle)
        .or_insert(0x1234_5678_9ABC_DEF0);
    *entry = entry.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *entry;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    reg(loader, state, count, "java/util/concurrent/atomic/AtomicLong", "VMSupportsCS8", "()Z", |_, _, _| {
        Ok(Some(JValue::I32(1)))
    });
    // RandomSource
    for owner in ["net/minecraft/util/RandomSource", "net/minecraft/world/level/levelgen/GenerationPiece"] {
        let _ = owner;
    }
    reg(loader, state, count, "net/minecraft/util/RandomSource", "create", "()Lnet/minecraft/util/RandomSource;", |state, rt, _| {
        let handle = rt.heap.alloc_instance(SHIM_CLASS_RANDOM_SOURCE, 0);
        lock(state).random.random_seed.insert(handle.0, 0x9E37_79B9_7F4A_7C15);
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "net/minecraft/util/RandomSource", "create", "(J)Lnet/minecraft/util/RandomSource;", |state, rt, args| {
        let handle = rt.heap.alloc_instance(SHIM_CLASS_RANDOM_SOURCE, 0);
        lock(state).random.random_seed.insert(handle.0, i64_arg(args, 0)? as u64);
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
        lock(state).random.random_seed.insert(handle.0, i64_arg(args, 1)? as u64);
        Ok(None)
    });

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
                .random.random_seed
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
            lock(state).random.random_seed.insert(handle.0, seed);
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
            lock(state).random.random_seed.insert(handle.0, seed);
            Ok(None)
        },
    );
}
