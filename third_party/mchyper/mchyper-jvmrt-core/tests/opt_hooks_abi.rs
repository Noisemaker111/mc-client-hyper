//! C-ABI proof for the unified F2–F11 optimization hooks (402–411):
//! every pointer from `opt_host_hooks()` is invoked through a raw
//! `extern "C" fn(*mut (), i32, i32) -> i32` against a live
//! `OptHostContext`, asserting wake-on-change, coalescing, bitmask
//! skips, grid totals, and hash hits as real state mutations — plus
//! fail-closed `-1` on null context and negative IDs.

use mchyper_jvmrt_core::opt_hooks::{
    HOOK_F2_DIRTY_WALK, HOOK_F3_COALESCE_NOTIFY, HOOK_F4_ROUTE_SLOT, HOOK_F5_SHOULD_POLL,
    HOOK_F6_SCAN_SECTION, HOOK_F7_GRID_DELTA, HOOK_F8_TICK_BELTS, HOOK_F9_QUERY_AABB,
    HOOK_F10_PATH_STEP, HOOK_F11_MATCH_RECIPE, OptHookFn, OptHostContext, opt_host_hook,
    opt_host_hooks,
};
use std::collections::BTreeMap;
use std::ptr;

fn raw(ctx: &mut OptHostContext) -> *mut () {
    ptr::from_mut(ctx).cast::<()>()
}

/// Resolves every hook by raw-transmuting its `opt_host_hooks()`
/// pointer into the uniform C-ABI fn type, exactly as a native
/// codegen consumer would.
fn hooks_by_id() -> BTreeMap<u32, OptHookFn> {
    opt_host_hooks()
        .into_iter()
        .map(|(id, raw_ptr)| {
            assert!(!raw_ptr.is_null(), "hook {id} pointer must be non-null");
            // SAFETY: opt_host_hooks() stores `func as usize as
            // *const u8` for real OptHookFn values; transmuting back
            // to the same fn-pointer type restores them.
            let func: OptHookFn = unsafe { std::mem::transmute(raw_ptr) };
            (id, func)
        })
        .collect()
}

#[test]
fn all_ten_f2_to_f11_c_abi_hooks_roundtrip_via_raw_fn_ptrs() {
    let hooks = hooks_by_id();
    assert_eq!(hooks.len(), 10);
    assert_eq!(
        hooks.keys().copied().collect::<Vec<_>>(),
        vec![
            HOOK_F2_DIRTY_WALK,
            HOOK_F3_COALESCE_NOTIFY,
            HOOK_F4_ROUTE_SLOT,
            HOOK_F5_SHOULD_POLL,
            HOOK_F6_SCAN_SECTION,
            HOOK_F7_GRID_DELTA,
            HOOK_F8_TICK_BELTS,
            HOOK_F9_QUERY_AABB,
            HOOK_F10_PATH_STEP,
            HOOK_F11_MATCH_RECIPE,
        ]
    );
    assert_eq!(
        hooks.keys().copied().collect::<Vec<_>>(),
        vec![402, 403, 404, 405, 406, 407, 408, 409, 410, 411]
    );
    for (id, func) in &hooks {
        let resolved = opt_host_hook(*id).expect("hook id must resolve");
        assert_eq!(resolved as usize, *func as usize, "hook {id} must match");
    }
    assert!(opt_host_hook(401).is_none());
    assert!(opt_host_hook(412).is_none());

    let mut ctx = OptHostContext::new();
    let p = raw(&mut ctx);

    // F2: clean skips, dirty walks & clears (flag-set and seeded).
    let f2 = hooks[&HOOK_F2_DIRTY_WALK];
    assert_eq!(f2(p, 7, 0), 0);
    assert_eq!(f2(p, 7, 1), 1);
    assert!(!ctx.is_dirty(7));
    assert_eq!(f2(p, 7, 0), 0);
    ctx.mark_dirty(7);
    assert!(ctx.is_dirty(7));
    assert_eq!(f2(p, 7, 0), 1);
    assert!(!ctx.is_dirty(7));

    // F3: 50 raw pushes over 2 packed positions coalesce to 2.
    let f3 = hooks[&HOOK_F3_COALESCE_NOTIFY];
    let mut newly = 0;
    let mut coalesced = 0;
    for i in 0..50_i32 {
        let packed_pos = if i % 2 == 0 { 100 } else { 200 };
        match f3(p, packed_pos, i) {
            1 => newly += 1,
            0 => coalesced += 1,
            other => panic!("unexpected F3 result {other}"),
        }
    }
    assert_eq!(newly, 2);
    assert_eq!(coalesced, 48);
    assert_eq!(ctx.pending_notify_count(), 2);
    assert_eq!(ctx.flush_notifies(), vec![(100, 0), (200, 1)]);
    assert!(ctx.flush_notifies().is_empty());
    assert_eq!(f3(p, 100, 9), 1, "post-flush notify dirties anew");
    assert_eq!(ctx.flush_notifies(), vec![(100, 9)]);

    // F4: first sight registers the hint, later calls reuse it.
    let f4 = hooks[&HOOK_F4_ROUTE_SLOT];
    assert_eq!(f4(p, 10, 3), 3);
    assert_eq!(f4(p, 10, 99), 3);
    assert_eq!(f4(p, 11, 4), 4);
    assert_eq!(ctx.slot_for(10), Some(3));
    assert_eq!(ctx.register_slot(12, 9), 9);
    assert_eq!(f4(p, 12, 0), 9);
    let allocated = f4(p, 13, -1);
    assert!(allocated >= 0 && allocated != 3 && allocated != 4 && allocated != 9);
    assert_eq!(ctx.slot_for(13), Some(allocated));

    // F5: wake-on-change against the inventory version.
    let f5 = hooks[&HOOK_F5_SHOULD_POLL];
    assert_eq!(f5(p, 7, 9), 1, "first sight wakes");
    assert_eq!(f5(p, 7, 9), 0, "unchanged sleeps");
    assert_eq!(ctx.bump_inv_version(9), 1);
    assert_eq!(f5(p, 7, 9), 1);
    assert_eq!(f5(p, 7, 9), 0);
    assert_eq!(ctx.bump_inv_version(9), 2);
    assert_eq!(ctx.inv_version(9), 2);
    assert_eq!(f5(p, 7, 9), 1);
    assert_eq!(f5(p, 8, 9), 1, "a second pipe wakes on first sight");

    // F6: bitmask presence/absence per section.
    let f6 = hooks[&HOOK_F6_SCAN_SECTION];
    ctx.set_section_mask(3, (1u64 << 5) | (1u64 << 9));
    assert_eq!(ctx.section_mask(3), (1u64 << 5) | (1u64 << 9));
    assert_eq!(f6(p, 3, 5), 1);
    assert_eq!(f6(p, 3, 9), 1);
    assert_eq!(f6(p, 3, 6), 0);
    assert_eq!(f6(p, 99, 5), 0);

    // F7: incremental totals, clamped non-negative.
    let f7 = hooks[&HOOK_F7_GRID_DELTA];
    assert_eq!(f7(p, 20, 5), 5);
    assert_eq!(f7(p, 20, 3), 8);
    assert_eq!(f7(p, 20, -10), 0);
    assert_eq!(f7(p, 20, -1), 0);
    assert_eq!(f7(p, 20, 2), 2);
    assert_eq!(ctx.grid_count(20), 2);

    // F8: active lanes advance, idle lanes skip.
    let f8 = hooks[&HOOK_F8_TICK_BELTS];
    assert_eq!(f8(p, 4, 1), 1);
    assert!(ctx.belt_active(4));
    assert_eq!(f8(p, 4, 0), 0);
    assert!(!ctx.belt_active(4));
    ctx.set_belt_active(4, true);
    assert_eq!(f8(p, 4, 1), 1);

    // F9: entity counts per hashed cell.
    let f9 = hooks[&HOOK_F9_QUERY_AABB];
    ctx.set_cell_entity_count(2, 3, 7);
    assert_eq!(f9(p, 2, 3), 7);
    assert_eq!(f9(p, 2, 4), 0);
    assert_eq!(ctx.add_entity_to_cell(2, 3), 8);
    assert_eq!(f9(p, 2, 3), 8);
    assert_eq!(ctx.cell_entity_count(2, 3), 8);

    // F10: trapped-mob topology-version gate.
    let f10 = hooks[&HOOK_F10_PATH_STEP];
    assert_eq!(f10(p, 5, 10), 1, "first sight wakes");
    assert_eq!(f10(p, 5, 10), 0, "unchanged topology skips A*");
    assert_eq!(f10(p, 5, 11), 1);
    assert_eq!(f10(p, 5, 11), 0);
    assert_eq!(ctx.mob_topo_version(5), Some(11));

    // F11: hash-indexed recipe hit/miss.
    let f11 = hooks[&HOOK_F11_MATCH_RECIPE];
    ctx.register_recipe(12_345, 777);
    assert_eq!(ctx.recipe_output(12_345), Some(777));
    assert_eq!(f11(p, 12_345, 0), 777);
    assert_eq!(f11(p, 999, 0), -1);

    let metrics = ctx.metrics();
    assert!(
        metrics.calls > 40,
        "every hook invocation counted: {metrics:?}"
    );
    assert!(metrics.skips > 0, "skip paths counted: {metrics:?}");
    assert_eq!(metrics.wakes, 6, "4 F5 wakes + 2 F10 wakes: {metrics:?}");
    assert_eq!(metrics.hits, 3, "2 F6 hits + 1 F11 hit: {metrics:?}");
}

#[test]
fn null_ctx_and_negative_ids_fail_closed() {
    let hooks = hooks_by_id();
    let null: *mut () = ptr::null_mut();
    for (id, func) in &hooks {
        assert_eq!(func(null, 1, 2), -1, "hook {id} null ctx");
        assert_eq!(func(null, -1, -1), -1, "hook {id} null ctx, negative args");
    }

    let mut ctx = OptHostContext::new();
    let p = raw(&mut ctx);
    let f2 = hooks[&HOOK_F2_DIRTY_WALK];
    let f3 = hooks[&HOOK_F3_COALESCE_NOTIFY];
    let f4 = hooks[&HOOK_F4_ROUTE_SLOT];
    let f5 = hooks[&HOOK_F5_SHOULD_POLL];
    let f6 = hooks[&HOOK_F6_SCAN_SECTION];
    let f7 = hooks[&HOOK_F7_GRID_DELTA];
    let f8 = hooks[&HOOK_F8_TICK_BELTS];
    let f9 = hooks[&HOOK_F9_QUERY_AABB];
    let f10 = hooks[&HOOK_F10_PATH_STEP];
    let f11 = hooks[&HOOK_F11_MATCH_RECIPE];

    assert_eq!(f2(p, -1, 1), -1);
    assert_eq!(f3(p, -1, 1), -1);
    assert_eq!(f4(p, -1, 3), -1);
    assert_eq!(f5(p, -1, 9), -1);
    assert_eq!(f5(p, 7, -1), -1);
    assert_eq!(f6(p, -1, 5), -1);
    assert_eq!(f6(p, 3, -1), -1);
    assert_eq!(f6(p, 3, 64), -1);
    assert_eq!(f7(p, -1, 5), -1);
    assert_eq!(f8(p, -1, 1), -1);
    assert_eq!(f9(p, -1, 3), -1);
    assert_eq!(f9(p, 2, -1), -1);
    assert_eq!(f10(p, -1, 5), -1);
    assert_eq!(f10(p, 5, -1), -1);
    assert_eq!(f11(p, -1, 0), -1);

    // Fail-closed calls mutated nothing and counted nothing.
    assert_eq!(ctx.metrics(), Default::default());
    assert_eq!(ctx.pending_notify_count(), 0);
    assert!(!ctx.is_dirty(-1));
    assert_eq!(ctx.slot_for(-1), None);
    assert_eq!(ctx.inv_version(-1), 0);
    assert_eq!(ctx.bump_inv_version(-1), -1);
    assert_eq!(ctx.grid_count(-1), 0);
    assert_eq!(ctx.cell_entity_count(-1, -1), 0);
    assert_eq!(ctx.mob_topo_version(-1), None);
    assert_eq!(ctx.recipe_output(-1), None);
}
