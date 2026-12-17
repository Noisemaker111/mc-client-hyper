//! Pure-Rust C-ABI proofs for deep mod gameplay thunks (`570..=596`):
//! Entity AI (`F9` spatial hash grid + `F10` trapped-mob exponential
//! backoff), Crafting Stations (`F11` O(1) recipe index + item/FE
//! conservation), and Multiblock Controllers (O(1) `world_version`-cached
//! validation + fuel/FE conservation), driven exclusively through
//! `extern "C" fn(*mut (), i32, i32) -> i32` function pointers.

use mchyper_jvmrt_core::capability_thunks::{
    HOOK_CAP_ATTACH_HANDLER, HOOK_CAP_INSERT_ITEM, HOOK_CAP_TOTAL_ITEMS, HOOK_WORLD_SET_BLOCK,
    register_all_extended_hooks as cap_register_all_extended_hooks,
};
use mchyper_jvmrt_core::energy_fluid_thunks::{
    HOOK_ENERGY_ATTACH, HOOK_ENERGY_GET_STORED, HOOK_ENERGY_RECEIVE, HOOK_FLUID_ATTACH,
    HOOK_FLUID_FILL, HOOK_FLUID_GET_AMOUNT, register_all_extended_hooks,
};
use mchyper_jvmrt_core::gameplay_thunks::{
    HOOK_CRAFT_MATCH_INPUT, HOOK_CRAFT_REGISTER_RECIPE, HOOK_CRAFT_SET_RECIPE_COST,
    HOOK_CRAFT_STATION_COMPLETED, HOOK_CRAFT_STATION_NEW, HOOK_CRAFT_STATION_PROGRESS,
    HOOK_CRAFT_STATION_TICK, HOOK_ENTITY_GET_BACKOFF_TICKS, HOOK_ENTITY_GET_X, HOOK_ENTITY_GET_Y,
    HOOK_ENTITY_GET_Z, HOOK_ENTITY_PATH_STEP_F10, HOOK_ENTITY_QUERY_NEARBY,
    HOOK_ENTITY_SET_HEALTH, HOOK_ENTITY_SKIPPED_PATH_EVALS, HOOK_ENTITY_SPAWN,
    HOOK_ENTITY_STEP_MOVE, HOOK_MULTIBLOCK_ATTACH_PORTS, HOOK_MULTIBLOCK_IS_FORMED,
    HOOK_MULTIBLOCK_NEW, HOOK_MULTIBLOCK_TICK, HOOK_MULTIBLOCK_TOTAL_FE,
    HOOK_MULTIBLOCK_VALIDATE, HOOK_MULTIBLOCK_VALIDATIONS, gameplay_hook, gameplay_thunk_hooks,
    pack_xz, register_all_gameplay_hooks,
};
use mchyper_jvmrt_core::host_abi::HostHookFn;
use mchyper_jvmrt_core::mc_thunks::{
    HOOK_BLOCKPOS_NEW, HOOK_BLOCKPOS_SET_Y, McRuntime, mc_hook,
    register_all_extended_hooks as mc_register_all_extended_hooks,
};
use std::collections::HashMap;
use std::ptr;

fn raw(runtime: &mut McRuntime) -> *mut () {
    ptr::from_mut(runtime).cast::<()>()
}

fn hook_map() -> HashMap<u32, HostHookFn> {
    let mut map: HashMap<u32, HostHookFn> = register_all_extended_hooks().into_iter().collect();
    assert_eq!(map.len(), 37, "existing extended hooks must stay 37");
    assert_eq!(cap_register_all_extended_hooks().len(), 21);
    assert_eq!(mc_register_all_extended_hooks().len(), 37);

    let gameplay_vec = gameplay_thunk_hooks();
    assert_eq!(gameplay_vec.len(), 24, "24 gameplay hooks in 570..=596");
    register_all_gameplay_hooks(&mut map);
    assert_eq!(map.len(), 37 + 24, "gameplay hooks must be disjoint");

    for (id, func) in gameplay_vec {
        assert_eq!(
            gameplay_hook(id).map(|f| f as usize),
            Some(func as usize),
            "hook {id} must resolve via gameplay_hook"
        );
    }
    for id in [HOOK_BLOCKPOS_NEW, HOOK_BLOCKPOS_SET_Y] {
        map.insert(id, mc_hook(id).expect("mc_hook must resolve"));
    }
    map
}

fn hook(map: &HashMap<u32, HostHookFn>, id: u32) -> HostHookFn {
    *map.get(&id).expect("hook id must be registered")
}

fn set_block(
    runtime: &mut McRuntime,
    hooks: &HashMap<u32, HostHookFn>,
    x: i32,
    y: i32,
    z: i32,
    state: i32,
) {
    let p = raw(runtime);
    let pos_new = hook(hooks, HOOK_BLOCKPOS_NEW);
    let pos_set_y = hook(hooks, HOOK_BLOCKPOS_SET_Y);
    let world_set = hook(hooks, HOOK_WORLD_SET_BLOCK);
    let pos = pos_new(p, x, z);
    assert!(pos >= 1);
    assert_eq!(pos_set_y(p, pos, y), y);
    world_set(p, pos, state);
}

#[test]
fn entity_ai_spatial_grid_and_f10_trapped_backoff_wakes_on_wall_break() {
    let mut runtime = McRuntime::new();
    let hooks = hook_map();
    let null: *mut () = ptr::null_mut();

    assert_eq!(runtime.extended_hooks().len(), 37);
    for (id, func) in gameplay_thunk_hooks() {
        assert_eq!(func(null, 1, 1), -1, "hook {id} must fail closed on null ctx");
    }

    let p = raw(&mut runtime);
    let spawn = hook(&hooks, HOOK_ENTITY_SPAWN);
    let get_x = hook(&hooks, HOOK_ENTITY_GET_X);
    let get_y = hook(&hooks, HOOK_ENTITY_GET_Y);
    let get_z = hook(&hooks, HOOK_ENTITY_GET_Z);
    let step_move = hook(&hooks, HOOK_ENTITY_STEP_MOVE);
    let query_nearby = hook(&hooks, HOOK_ENTITY_QUERY_NEARBY);
    let path_step = hook(&hooks, HOOK_ENTITY_PATH_STEP_F10);
    let get_backoff = hook(&hooks, HOOK_ENTITY_GET_BACKOFF_TICKS);
    let get_skipped = hook(&hooks, HOOK_ENTITY_SKIPPED_PATH_EVALS);
    let set_health = hook(&hooks, HOOK_ENTITY_SET_HEALTH);

    for bad in [0, -1, 9999] {
        assert_eq!(get_x(p, bad, 0), -1);
        assert_eq!(get_y(p, bad, 0), -1);
        assert_eq!(get_z(p, bad, 0), -1);
        assert_eq!(step_move(p, bad, pack_xz(1, 0)), -1);
        assert_eq!(query_nearby(p, bad, 10), -1);
        assert_eq!(path_step(p, bad, pack_xz(5, 0)), -1);
        assert_eq!(get_backoff(p, bad, 0), -1);
        assert_eq!(get_skipped(p, bad, 0), -1);
        assert_eq!(set_health(p, bad, 100), -1);
    }

    // Spawn 64 ambient entities across multiple 16x16x16 spatial grid cells.
    let mut positions: Vec<(i32, i32, i32, i32, bool)> = Vec::new();
    for i in 0..64_i32 {
        let ex = ((i % 8) - 4) * 5 + 10;
        let ez = ((i / 8) - 4) * 5;
        let ey = 64 + (i % 3);
        runtime.set_pending_value(ey);
        let eh = spawn(p, 100 + i, pack_xz(ex, ez));
        assert!(eh >= 1);
        assert_eq!(get_x(p, eh, 0), ex);
        assert_eq!(get_y(p, eh, 0), ey);
        assert_eq!(get_z(p, eh, 0), ez);
        positions.push((eh, ex, ey, ez, true));
    }

    // Box in the trapped mob at (0, 64, 0) on all 4 cardinal walls + floor/ceiling.
    for (wx, wy, wz) in [
        (1, 64, 0),
        (-1, 64, 0),
        (0, 64, 1),
        (0, 64, -1),
        (0, 65, 0),
        (0, 63, 0),
    ] {
        set_block(&mut runtime, &hooks, wx, wy, wz, 1);
    }
    runtime.set_pending_value(0); // defaults Y to 64
    let trapped = spawn(p, 999, pack_xz(0, 0));
    assert_eq!(get_y(p, trapped, 0), 64);

    // Direct step_move fails (0) into wall and succeeds (1) for valid move on free mob.
    runtime.set_pending_value(0);
    assert_eq!(step_move(p, trapped, pack_xz(1, 0)), 0);
    let mover = positions[0].0;
    assert_eq!(step_move(p, mover, pack_xz(1, 0)), 1);
    positions[0].1 += 1;
    assert_eq!(get_x(p, mover, 0), positions[0].1);

    // Kill one ambient entity and verify spatial grid removes it from nearby queries.
    let killed_idx = 10;
    let prev_hp = set_health(p, positions[killed_idx].0, 0);
    assert_eq!(prev_hp, 2000);
    positions[killed_idx].4 = false;

    // Verify F9 spatial query matches brute-force Euclidean scan across radii.
    let brute_force_nearby = |radius: i32| -> i32 {
        let tx = get_x(p, trapped, 0);
        let ty = get_y(p, trapped, 0);
        let tz = get_z(p, trapped, 0);
        positions
            .iter()
            .filter(|&&(eh, ex, ey, ez, alive)| {
                if !alive || eh == trapped {
                    return false;
                }
                let dx = i64::from(ex - tx);
                let dy = i64::from(ey - ty);
                let dz = i64::from(ez - tz);
                dx * dx + dy * dy + dz * dz <= i64::from(radius) * i64::from(radius)
            })
            .count() as i32
    };
    for radius in [8, 16, 48] {
        let expected = brute_force_nearby(radius);
        assert_eq!(
            query_nearby(p, trapped, radius),
            expected,
            "F9 spatial query must equal brute-force for radius {radius}"
        );
    }

    // Tick 200 times while boxed in toward goal (5, 64, 0).
    let expected_r16 = brute_force_nearby(16);
    let goal_xz = pack_xz(5, 0);
    for _tick in 0..200 {
        runtime.set_pending_value(64);
        let res = path_step(p, trapped, goal_xz);
        assert_eq!(res, -1, "boxed-in mob must remain blocked/sleeping");
        assert_eq!(query_nearby(p, trapped, 16), expected_r16);
    }

    let skipped = get_skipped(p, trapped, 0);
    assert!(
        skipped >= 180,
        "expected >= 180 skipped path evals (>= 90%) over 200 ticks, got {skipped}"
    );
    assert_eq!(get_backoff(p, trapped, 0), 64);
    assert_eq!(get_x(p, trapped, 0), 0);
    assert_eq!(get_z(p, trapped, 0), 0);

    // Break the east wall at (1, 64, 0) via HOOK_WORLD_SET_BLOCK (521 / HOOK_LEVEL_SET_BLOCK).
    set_block(&mut runtime, &hooks, 1, 64, 0, 0);

    // Very next tick wakes immediately, resets backoff to 0, and steps toward goal.
    runtime.set_pending_value(64);
    assert_eq!(path_step(p, trapped, goal_xz), 1);
    assert_eq!(get_backoff(p, trapped, 0), 0);
    assert_eq!(get_x(p, trapped, 0), 1);

    for expected_x in 2..=5 {
        runtime.set_pending_value(64);
        assert_eq!(path_step(p, trapped, goal_xz), 1);
        assert_eq!(get_x(p, trapped, 0), expected_x);
    }
    runtime.set_pending_value(64);
    assert_eq!(path_step(p, trapped, goal_xz), 0, "at goal");
}

#[test]
fn crafting_station_conserves_items_and_fe_over_200_ticks() {
    let mut runtime = McRuntime::new();
    let hooks = hook_map();
    let p = raw(&mut runtime);

    let pos_new = hook(&hooks, HOOK_BLOCKPOS_NEW);
    let attach_cap = hook(&hooks, HOOK_CAP_ATTACH_HANDLER);
    let insert_item = hook(&hooks, HOOK_CAP_INSERT_ITEM);
    let total_items = hook(&hooks, HOOK_CAP_TOTAL_ITEMS);
    let energy_attach = hook(&hooks, HOOK_ENERGY_ATTACH);
    let energy_stored = hook(&hooks, HOOK_ENERGY_GET_STORED);
    let energy_receive = hook(&hooks, HOOK_ENERGY_RECEIVE);

    let reg_recipe = hook(&hooks, HOOK_CRAFT_REGISTER_RECIPE);
    let set_cost = hook(&hooks, HOOK_CRAFT_SET_RECIPE_COST);
    let match_input = hook(&hooks, HOOK_CRAFT_MATCH_INPUT);
    let station_new = hook(&hooks, HOOK_CRAFT_STATION_NEW);
    let station_tick = hook(&hooks, HOOK_CRAFT_STATION_TICK);
    let station_progress = hook(&hooks, HOOK_CRAFT_STATION_PROGRESS);
    let station_completed = hook(&hooks, HOOK_CRAFT_STATION_COMPLETED);

    // Register 256 recipes (F11 O(1) index).
    let mut target_recipe_id = -1;
    for i in 0..256_i32 {
        let in_item = 1000 + i;
        let out_item = 2000 + i;
        runtime.set_pending_slot(1);
        runtime.set_pending_value(1);
        let rid = reg_recipe(p, in_item, out_item);
        assert_eq!(rid, i + 1);
        if i == 42 {
            runtime.set_pending_value(4);
            assert_eq!(set_cost(p, rid, 100), 1);
            target_recipe_id = rid;
        }
    }
    assert_eq!(match_input(p, 1042, 1), target_recipe_id);
    assert_eq!(match_input(p, 1042, 0), -1);
    assert_eq!(match_input(p, 9999, 64), -1);

    // Attach input (2 slots), output (1 slot, max 64), and FE storage (5,000 cap).
    let in_pos = pos_new(p, 1, 1);
    let out_pos = pos_new(p, 2, 1);
    let eng_pos = pos_new(p, 3, 1);
    let in_inv = attach_cap(p, in_pos, 2);
    let out_inv = attach_cap(p, out_pos, 1);
    runtime.set_pending_value(5000);
    let energy_h = energy_attach(p, eng_pos, 5000);
    assert!(in_inv >= 1 && out_inv >= 1 && energy_h >= 1);

    // Stock 100 ore (64 + 36) + 5,000 FE.
    runtime.set_pending_slot(0);
    runtime.set_pending_key(1042);
    runtime.set_pending_value(64);
    assert_eq!(insert_item(p, in_inv, 0), 0);
    runtime.set_pending_value(36);
    assert_eq!(insert_item(p, in_inv, 1), 0);
    assert_eq!(total_items(p, in_inv, 0), 100);
    assert_eq!(energy_receive(p, energy_h, 5000), 5000);

    runtime.set_pending_value(energy_h);
    let station = station_new(p, in_inv, out_inv);
    assert!(station >= 1);

    // 200 ticks at 4 ticks/craft & 100 FE/craft -> exactly 50 crafts, 0 FE left.
    for t in 0..200 {
        let status = station_tick(p, station, 0);
        let expected_status = if (t + 1) % 4 == 0 { 2 } else { 1 };
        assert_eq!(status, expected_status, "tick {t} status");
    }

    assert_eq!(station_completed(p, station, 0), 50);
    assert_eq!(station_progress(p, station, 0), 0);
    assert_eq!(total_items(p, in_inv, 0), 50);
    assert_eq!(total_items(p, out_inv, 0), 50);
    assert_eq!(energy_stored(p, energy_h, 0), 0);

    // Add 5,000 more FE and tick 200 more times: output fills at 64 (14 more crafts),
    // remaining 36 ore and 3,600 FE are strictly conserved with zero dupes/losses.
    assert_eq!(energy_receive(p, energy_h, 5000), 5000);
    for t in 0..200 {
        let status = station_tick(p, station, 0);
        let expected = if t < 56 {
            if (t + 1) % 4 == 0 { 2 } else { 1 }
        } else {
            0
        };
        assert_eq!(status, expected, "overflow phase tick {t} status");
    }
    assert_eq!(station_completed(p, station, 0), 64);
    assert_eq!(total_items(p, in_inv, 0), 36);
    assert_eq!(total_items(p, out_inv, 0), 64);
    assert_eq!(
        total_items(p, in_inv, 0) + total_items(p, out_inv, 0),
        100,
        "strict item conservation"
    );
    assert_eq!(energy_stored(p, energy_h, 0), 3600, "strict FE conservation");
}

#[test]
fn multiblock_reactor_cached_validation_conserves_fuel_and_breaks_on_wall_removal() {
    let mut runtime = McRuntime::new();
    let hooks = hook_map();
    let p = raw(&mut runtime);

    let pos_new = hook(&hooks, HOOK_BLOCKPOS_NEW);
    let fluid_attach = hook(&hooks, HOOK_FLUID_ATTACH);
    let fluid_fill = hook(&hooks, HOOK_FLUID_FILL);
    let fluid_amount = hook(&hooks, HOOK_FLUID_GET_AMOUNT);
    let energy_attach = hook(&hooks, HOOK_ENERGY_ATTACH);
    let energy_stored = hook(&hooks, HOOK_ENERGY_GET_STORED);

    let mb_new = hook(&hooks, HOOK_MULTIBLOCK_NEW);
    let mb_validate = hook(&hooks, HOOK_MULTIBLOCK_VALIDATE);
    let mb_attach_ports = hook(&hooks, HOOK_MULTIBLOCK_ATTACH_PORTS);
    let mb_tick = hook(&hooks, HOOK_MULTIBLOCK_TICK);
    let mb_is_formed = hook(&hooks, HOOK_MULTIBLOCK_IS_FORMED);
    let mb_total_fe = hook(&hooks, HOOK_MULTIBLOCK_TOTAL_FE);
    let mb_validations = hook(&hooks, HOOK_MULTIBLOCK_VALIDATIONS);

    // Build 3x3x3 reactor at (10..=12, 64..=66, 10..=12): shell = 7, core = 9.
    for x in 10..=12 {
        for y in 64..=66 {
            for z in 10..=12 {
                let is_shell = x == 10 || x == 12 || y == 64 || y == 66 || z == 10 || z == 12;
                let state = if is_shell { 7 } else { 9 };
                set_block(&mut runtime, &hooks, x, y, z, state);
            }
        }
    }

    runtime.set_pending_slot(64);
    runtime.set_pending_value(66);
    let mb = mb_new(p, pack_xz(10, 10), pack_xz(12, 12));
    assert!(mb >= 1);

    let port_pos = pos_new(p, 10, 10);
    let fuel_h = fluid_attach(p, port_pos, 10_000);
    runtime.set_pending_value(10_000);
    let energy_h = energy_attach(p, port_pos, 100_000);
    assert!(fuel_h >= 1 && energy_h >= 1);

    runtime.set_pending_slot(0);
    runtime.set_pending_key(3);
    assert_eq!(fluid_fill(p, fuel_h, 2_000), 2_000);

    runtime.set_pending_value(energy_h);
    assert_eq!(mb_attach_ports(p, mb, fuel_h), 1);

    runtime.set_pending_value(9);
    assert_eq!(mb_validate(p, mb, 7), 1);
    assert_eq!(mb_validations(p, mb, 0), 1);
    assert_eq!(mb_is_formed(p, mb, 0), 1);

    // 200 ticks @ 5 mB/tick = 1,000 mB burned -> 40,000 FE; validations stays 1 (O(1) cached).
    for _ in 0..200 {
        let fe = mb_tick(p, mb, 5);
        assert_eq!(fe, 200);
    }
    assert_eq!(mb_validations(p, mb, 0), 1);
    assert_eq!(mb_is_formed(p, mb, 0), 1);
    let fuel_remaining = fluid_amount(p, fuel_h, 0);
    let fuel_drained = 2_000 - fuel_remaining;
    assert_eq!(fuel_drained, 1_000);
    assert_eq!(mb_total_fe(p, mb, 0), fuel_drained * 40);
    assert_eq!(energy_stored(p, energy_h, 0), 40_000);

    // Break 1 frame block -> very next tick re-validates (validations == 2), unforms, 0 FE.
    set_block(&mut runtime, &hooks, 10, 65, 11, 0);
    assert_eq!(mb_tick(p, mb, 5), 0);
    assert_eq!(mb_validations(p, mb, 0), 2);
    assert_eq!(mb_is_formed(p, mb, 0), 0);
    assert_eq!(fluid_amount(p, fuel_h, 0), 1_000);
    assert_eq!(energy_stored(p, energy_h, 0), 40_000);
    assert_eq!(mb_total_fe(p, mb, 0), 40_000);
}
