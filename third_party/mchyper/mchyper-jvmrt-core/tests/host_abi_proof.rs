//! C-ABI proof for the pure-Rust host hooks: bit-identical parity
//! between the stock linear lists and the F1 indexed lists over a
//! seeded operation stream, world-hook round-trips, fail-closed
//! safety on null/invalid handles, and a head-to-head visited-list
//! speedup measurement. Every test drives the hooks through a raw
//! `*mut ()` context pointer and asserts non-zero state mutations,
//! never just call counts.

use mchyper_core::{BlockPos, SplitMix64};
use mchyper_jvmrt_core::host_abi::{
    default_host_hooks, host_hook, mchyper_indexed_list_contains, mchyper_indexed_list_index_of,
    mchyper_indexed_list_len, mchyper_indexed_list_new, mchyper_indexed_list_push,
    mchyper_list_contains,
    mchyper_list_index_of, mchyper_list_len, mchyper_list_new, mchyper_list_push,
    mchyper_tick_count, mchyper_world_get_block, mchyper_world_set_block, MemoryHostWorld,
    RuntimeContext, HOOK_INDEXED_LIST_CONTAINS, HOOK_LIST_CONTAINS, HOOK_TICK_COUNT,
    HOOK_WORLD_GET_BLOCK, HOOK_WORLD_SET_BLOCK,
};
use std::ptr;
use std::time::Instant;

fn raw(ctx: &mut RuntimeContext) -> *mut () {
    ptr::from_mut(ctx).cast::<()>()
}

#[test]
fn linear_vs_indexed_c_abi_parity_2000_ops() {
    let mut ctx = RuntimeContext::new();
    let p = raw(&mut ctx);

    let list_new = host_hook(1).expect("list_new hook");
    let list_push = host_hook(2).expect("list_push hook");
    let list_contains = host_hook(HOOK_LIST_CONTAINS).expect("list_contains hook");
    let list_index_of = host_hook(4).expect("list_index_of hook");
    let list_len = host_hook(5).expect("list_len hook");
    let indexed_new = host_hook(101).expect("indexed_new hook");
    let indexed_push = host_hook(102).expect("indexed_push hook");
    let indexed_contains = host_hook(HOOK_INDEXED_LIST_CONTAINS).expect("indexed_contains hook");
    let indexed_index_of = host_hook(104).expect("indexed_index_of hook");
    let indexed_len = host_hook(105).expect("indexed_len hook");

    let mut linear = list_new(p, 0, 0);
    let mut indexed = indexed_new(p, 0, 0);
    assert_eq!(linear, indexed);
    assert!(linear >= 1, "handles are 1-based");

    let mut rng = SplitMix64::new(0x3A_2026);
    let mut contains_ops: u64 = 0;
    let mut extra_linear_contains: u64 = 0;
    let mut pushes: u64 = 0;

    for step in 0..2_000_i32 {
        // Small signed domain (-16..16) forces heavy duplicates.
        let value = (rng.next_below(32) as i32) - 16;
        match rng.next_below(5) {
            0 => {
                let a = list_push(p, linear, value);
                let b = indexed_push(p, indexed, value);
                assert_eq!(a, b, "push diverged at step {step}");
                assert!(a >= 1, "push must report new length");
                pushes += 1;
            }
            1 => {
                let a = list_contains(p, linear, value);
                let b = indexed_contains(p, indexed, value);
                assert!(a == 0 || a == 1, "contains must be 0/1");
                assert_eq!(a, b, "contains diverged at step {step}");
                contains_ops += 1;
            }
            2 => {
                let a = list_index_of(p, linear, value);
                let b = indexed_index_of(p, indexed, value);
                assert_eq!(a, b, "index_of diverged at step {step}");
                if a >= 0 {
                    assert_eq!(list_contains(p, linear, value), 1);
                    extra_linear_contains += 1;
                }
            }
            3 => {
                let a = list_len(p, linear, 0);
                let b = indexed_len(p, indexed, 0);
                assert_eq!(a, b, "len diverged at step {step}");
                assert_eq!(a as u64, pushes, "len must track pushes");
            }
            _ => {
                linear = list_new(p, 0, 0);
                indexed = indexed_new(p, 0, 0);
                assert_eq!(linear, indexed, "new diverged at step {step}");
                assert!(linear >= 1);
                pushes = 0;
            }
        }
        // Full cross-family state agreement after every single call.
        assert_eq!(
            list_len(p, linear, 0),
            indexed_len(p, indexed, 0),
            "post-step len diverged at step {step}"
        );
        assert_eq!(list_len(p, linear, 0), i32::try_from(pushes).unwrap());
    }

    // Non-zero results really landed in state, in both families.
    assert!(pushes > 0);
    assert_eq!(list_push(p, linear, 777), indexed_push(p, indexed, 777));
    assert_eq!(list_contains(p, linear, 777), 1);
    assert_eq!(indexed_contains(p, indexed, 777), 1);
    assert_eq!(list_index_of(p, linear, 777), list_len(p, linear, 0) - 1);
    assert_eq!(ctx.linear_lists.last().expect("linear list").last(), Some(&777));
    assert_eq!(ctx.indexed_lists.last().expect("indexed list").items().last(), Some(&777));
    assert!(ctx.linear_contains_calls > 0);
    assert_eq!(ctx.linear_contains_calls, contains_ops + extra_linear_contains + 1);
    assert_eq!(ctx.indexed_contains_calls, contains_ops + 1);
    assert_eq!(ctx.linear_lists.len(), ctx.indexed_lists.len());
}

#[test]
fn world_hook_c_abi_round_trip() {
    let mut ctx = RuntimeContext::with_world(MemoryHostWorld::with_tick(12_345));
    let p = raw(&mut ctx);
    assert_eq!(ctx.cursor(), BlockPos::new(0, 64, 0));

    // Default cursor: set writes at (x, 64, 0) and reports previous (air).
    assert_eq!(mchyper_world_set_block(p, 10, 42), 0);
    assert_eq!(mchyper_world_get_block(p, 10, 0), 42);
    // Overwrite reports the previous non-zero state and replaces it.
    assert_eq!(mchyper_world_set_block(p, 10, 99), 42);
    assert_eq!(mchyper_world_get_block(p, 10, 0), 99);
    // A different slot is untouched air.
    assert_eq!(mchyper_world_get_block(p, 11, 0), 0);

    // Moved cursor: y comes from the cursor, z from arg1 on reads and
    // from the cursor on writes.
    ctx.set_cursor(BlockPos::new(-4, 200, 7));
    assert_eq!(ctx.cursor_y(), 200);
    assert_eq!(ctx.cursor_z(), 7);
    assert_eq!(mchyper_world_set_block(p, 3, 7), 0);
    assert_eq!(mchyper_world_get_block(p, 3, 7), 7);
    let world = ctx.world.as_deref().expect("world attached");
    assert_eq!(world.get_block(BlockPos::new(3, 200, 7)), 7);
    assert_eq!(world.get_block(BlockPos::new(3, 64, 7)), 0);
    assert_eq!(world.get_block(BlockPos::new(10, 64, 0)), 99);
    assert_eq!(world.current_tick(), 12_345);

    assert_eq!(mchyper_tick_count(p, 0, 0), 12_345);
    assert_eq!(ctx.world_mut_calls, 3);

    // The registry resolves to the same callable functions.
    let set_block = host_hook(HOOK_WORLD_SET_BLOCK).expect("set_block hook");
    let get_block = host_hook(HOOK_WORLD_GET_BLOCK).expect("get_block hook");
    let tick_count = host_hook(HOOK_TICK_COUNT).expect("tick_count hook");
    ctx.set_cursor(BlockPos::new(0, 64, 0));
    assert_eq!(set_block(p, 10, 5), 99);
    assert_eq!(get_block(p, 10, 0), 5);
    assert_eq!(tick_count(p, 0, 0), 12_345);
    assert_eq!(ctx.world_mut_calls, 4);
    assert_eq!(default_host_hooks().len(), 13);

    // No world attached: fail closed, tick reads 0, nothing mutates.
    let mut bare = RuntimeContext::new();
    let bp = raw(&mut bare);
    assert_eq!(mchyper_world_get_block(bp, 1, 2), -1);
    assert_eq!(mchyper_world_set_block(bp, 1, 2), -1);
    assert_eq!(mchyper_tick_count(bp, 0, 0), 0);
    assert_eq!(bare.world_mut_calls, 0);
}

#[test]
fn fail_closed_on_null_and_invalid_handles() {
    let null: *mut () = ptr::null_mut();
    for func in [
        mchyper_list_new,
        mchyper_list_push,
        mchyper_list_contains,
        mchyper_list_index_of,
        mchyper_list_len,
        mchyper_indexed_list_new,
        mchyper_indexed_list_push,
        mchyper_indexed_list_contains,
        mchyper_indexed_list_index_of,
        mchyper_indexed_list_len,
        mchyper_world_get_block,
        mchyper_world_set_block,
        mchyper_tick_count,
    ] {
        assert_eq!(func(null, 1, 2), -1, "null ctx must fail closed");
    }

    let mut ctx = RuntimeContext::new();
    let p = raw(&mut ctx);
    let linear = mchyper_list_new(p, 0, 0);
    let indexed = mchyper_indexed_list_new(p, 0, 0);
    assert_eq!(mchyper_list_push(p, linear, 5), 1);
    assert_eq!(mchyper_indexed_list_push(p, indexed, 5), 1);

    for bad in [0_i32, -5, 9999] {
        assert_eq!(mchyper_list_push(p, bad, 1), -1);
        assert_eq!(mchyper_list_contains(p, bad, 5), -1);
        assert_eq!(mchyper_list_index_of(p, bad, 5), -1);
        assert_eq!(mchyper_list_len(p, bad, 0), -1);
        assert_eq!(mchyper_indexed_list_push(p, bad, 1), -1);
        assert_eq!(mchyper_indexed_list_contains(p, bad, 5), -1);
        assert_eq!(mchyper_indexed_list_index_of(p, bad, 5), -1);
        assert_eq!(mchyper_indexed_list_len(p, bad, 0), -1);
    }

    // Invalid calls mutated nothing and recorded no contains calls.
    assert_eq!(mchyper_list_len(p, linear, 0), 1);
    assert_eq!(mchyper_indexed_list_len(p, indexed, 0), 1);
    assert_eq!(mchyper_list_contains(p, linear, 5), 1);
    assert_eq!(mchyper_indexed_list_contains(p, indexed, 5), 1);
    assert_eq!(ctx.linear_contains_calls, 1);
    assert_eq!(ctx.indexed_contains_calls, 1);
    assert_eq!(ctx.linear_lists[0], vec![5]);
    assert_eq!(ctx.indexed_lists[0].items(), &[5]);
}

#[test]
fn f1_indexed_visited_loop_beats_linear() {
    const N: i32 = 4_000;

    fn visited_loop(
        new: mchyper_jvmrt_core::host_abi::HostHookFn,
        push: mchyper_jvmrt_core::host_abi::HostHookFn,
        contains: mchyper_jvmrt_core::host_abi::HostHookFn,
        len: mchyper_jvmrt_core::host_abi::HostHookFn,
        ctx: &mut RuntimeContext,
        n: i32,
        timed: bool,
    ) -> (i32, u128) {
        let p = raw(ctx);
        let start = Instant::now();
        let handle = new(p, 0, 0);
        for i in 0..n {
            if contains(p, handle, i) == 0 {
                assert!(push(p, handle, i) >= 1);
            }
        }
        let micros = start.elapsed().as_micros();
        let final_len = len(p, handle, 0);
        (final_len, if timed { micros } else { 0 })
    }

    // Untimed warmup so allocator/hash-seed costs do not skew the race.
    let mut warm = RuntimeContext::new();
    let (warm_len, _) = visited_loop(
        mchyper_list_new,
        mchyper_list_push,
        mchyper_list_contains,
        mchyper_list_len,
        &mut warm,
        512,
        false,
    );
    assert_eq!(warm_len, 512);
    let mut warm = RuntimeContext::new();
    let (warm_len, _) = visited_loop(
        mchyper_indexed_list_new,
        mchyper_indexed_list_push,
        mchyper_indexed_list_contains,
        mchyper_indexed_list_len,
        &mut warm,
        512,
        false,
    );
    assert_eq!(warm_len, 512);

    // Timed at N=4,000 and N=10,000 so release runs show the true
    // asymptotic gap (linear contains is O(N^2) overall; the indexed
    // visited loop is O(N) with zero per-key allocations).
    for n in [N, 10_000] {
        // Best of 3 attempts: at release scale both loops finish in
        // hundreds of µs, so a single shot is dominated by scheduler
        // noise. Every attempt still asserts full correctness.
        let mut linear_us = u128::MAX;
        let mut indexed_us = u128::MAX;
        for _attempt in 0..3 {
            let mut linear_ctx = RuntimeContext::new();
            let (linear_len, attempt_linear_us) = visited_loop(
                mchyper_list_new,
                mchyper_list_push,
                mchyper_list_contains,
                mchyper_list_len,
                &mut linear_ctx,
                n,
                true,
            );
            let mut indexed_ctx = RuntimeContext::new();
            let (indexed_len, attempt_indexed_us) = visited_loop(
                mchyper_indexed_list_new,
                mchyper_indexed_list_push,
                mchyper_indexed_list_contains,
                mchyper_indexed_list_len,
                &mut indexed_ctx,
                n,
                true,
            );

            assert_eq!(linear_len, n);
            assert_eq!(indexed_len, n);
            assert_eq!(
                linear_ctx.linear_contains_calls,
                u64::try_from(n).unwrap()
            );
            assert_eq!(
                indexed_ctx.indexed_contains_calls,
                u64::try_from(n).unwrap()
            );
            assert_eq!(linear_ctx.linear_lists[0], indexed_ctx.indexed_lists[0].items());

            linear_us = linear_us.min(attempt_linear_us);
            indexed_us = indexed_us.min(attempt_indexed_us);
        }

        let speedup_x = linear_us as f64 / indexed_us.max(1) as f64;
        println!(
            "linear_us={linear_us} indexed_us={indexed_us} speedup_x={speedup_x:.2} n={n}"
        );
        assert!(
            indexed_us < linear_us,
            "F1 indexed loop must beat linear at n={n}: linear_us={linear_us} indexed_us={indexed_us}"
        );
        assert!(speedup_x > 1.0);
    }
}
