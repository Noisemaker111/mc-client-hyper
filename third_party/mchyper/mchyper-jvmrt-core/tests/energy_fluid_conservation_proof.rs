//! Pure-Rust C-ABI proofs for FE/RF energy (`IEnergyStorage`),
//! fluid tanks (`IFluidHandler`), and Redstone / BlockEntity
//! dirty-wake thunks (`540..=563`), driving a 500-tick modded
//! powered fluid-machine simulation exclusively through
//! `extern "C" fn(*mut (), i32, i32) -> i32` function pointers.

use mchyper_jvmrt_core::capability_thunks::{
    HOOK_CAP_ATTACH_HANDLER, HOOK_CAP_GET_SLOT_COUNT, HOOK_CAP_GET_SLOT_ITEM,
    HOOK_CAP_INSERT_ITEM, HOOK_CAP_TOTAL_ITEMS,
};
use mchyper_jvmrt_core::energy_fluid_thunks::{
    HOOK_BE_GET_VERSION, HOOK_BE_MARK_DIRTY, HOOK_ENERGY_ATTACH, HOOK_ENERGY_EXTRACT,
    HOOK_ENERGY_GET_CAPACITY, HOOK_ENERGY_GET_HANDLER, HOOK_ENERGY_GET_STORED,
    HOOK_ENERGY_RECEIVE, HOOK_FLUID_ATTACH, HOOK_FLUID_DRAIN, HOOK_FLUID_FILL,
    HOOK_FLUID_GET_AMOUNT, HOOK_FLUID_GET_HANDLER, HOOK_FLUID_GET_ID, HOOK_REDSTONE_GET,
    HOOK_REDSTONE_SET, extended_hook, register_all_extended_hooks, register_energy_fluid_hooks,
};
use mchyper_jvmrt_core::host_abi::HostHookFn;
use mchyper_jvmrt_core::mc_thunks::{
    HOOK_BLOCKPOS_NEW, HOOK_BLOCKPOS_OFFSET_Y, HOOK_BLOCKPOS_SET_Y, McRuntime, mc_hook,
    register_all_extended_hooks as mc_register_all_extended_hooks,
};
use mchyper_jvmrt_core::stdlib_thunks::{HOOK_HASHSET_ADD, HOOK_HASHSET_LEN, HOOK_HASHSET_NEW};
use std::collections::HashMap;
use std::ptr;

fn raw(runtime: &mut McRuntime) -> *mut () {
    ptr::from_mut(runtime).cast::<()>()
}

fn hook_map() -> HashMap<u32, HostHookFn> {
    let mut map: HashMap<u32, HostHookFn> = register_all_extended_hooks().into_iter().collect();
    assert_eq!(
        map.len(),
        37,
        "11 stdlib + 10 item/world capability + 16 energy/fluid/redstone hooks"
    );
    let mc_extended: HashMap<u32, HostHookFn> =
        mc_register_all_extended_hooks().into_iter().collect();
    assert_eq!(mc_extended.len(), 37);
    for (id, func) in register_energy_fluid_hooks() {
        assert_eq!(
            extended_hook(id).map(|resolved| resolved as usize),
            Some(func as usize),
            "hook {id} must resolve via extended_hook"
        );
        map.insert(id, func);
    }
    for id in [HOOK_BLOCKPOS_NEW, HOOK_BLOCKPOS_SET_Y, HOOK_BLOCKPOS_OFFSET_Y] {
        map.insert(id, mc_hook(id).expect("mc_hook must resolve"));
    }
    map
}

fn hook(map: &HashMap<u32, HostHookFn>, id: u32) -> HostHookFn {
    *map.get(&id).expect("hook id must be registered")
}

#[test]
fn fail_closed_and_redstone_dirty_wake_semantics() {
    let mut runtime = McRuntime::new();
    let p = raw(&mut runtime);
    let null: *mut () = ptr::null_mut();
    let hooks = hook_map();

    assert_eq!(runtime.extended_hooks().len(), 37);

    // Every new hook fails closed with -1 on null context.
    for (id, func) in register_energy_fluid_hooks() {
        assert_eq!(func(null, 1, 1), -1, "hook {id} must fail closed on null ctx");
    }

    let blockpos_new = hook(&hooks, HOOK_BLOCKPOS_NEW);
    let blockpos_offset_y = hook(&hooks, HOOK_BLOCKPOS_OFFSET_Y);
    let energy_attach = hook(&hooks, HOOK_ENERGY_ATTACH);
    let energy_get_handler = hook(&hooks, HOOK_ENERGY_GET_HANDLER);
    let energy_get_stored = hook(&hooks, HOOK_ENERGY_GET_STORED);
    let energy_get_capacity = hook(&hooks, HOOK_ENERGY_GET_CAPACITY);
    let energy_receive = hook(&hooks, HOOK_ENERGY_RECEIVE);
    let energy_extract = hook(&hooks, HOOK_ENERGY_EXTRACT);
    let fluid_attach = hook(&hooks, HOOK_FLUID_ATTACH);
    let fluid_get_handler = hook(&hooks, HOOK_FLUID_GET_HANDLER);
    let fluid_get_id = hook(&hooks, HOOK_FLUID_GET_ID);
    let fluid_get_amount = hook(&hooks, HOOK_FLUID_GET_AMOUNT);
    let fluid_fill = hook(&hooks, HOOK_FLUID_FILL);
    let fluid_drain = hook(&hooks, HOOK_FLUID_DRAIN);
    let redstone_get = hook(&hooks, HOOK_REDSTONE_GET);
    let redstone_set = hook(&hooks, HOOK_REDSTONE_SET);
    let be_mark_dirty = hook(&hooks, HOOK_BE_MARK_DIRTY);
    let be_get_version = hook(&hooks, HOOK_BE_GET_VERSION);

    let center = blockpos_new(p, 10, 20);
    let pos_px = blockpos_new(p, 11, 20);
    let pos_nx = blockpos_new(p, 9, 20);
    let pos_pz = blockpos_new(p, 10, 21);
    let pos_nz = blockpos_new(p, 10, 19);
    let pos_py = blockpos_new(p, 10, 20);
    assert_eq!(blockpos_offset_y(p, pos_py, 1), 65);
    let pos_ny = blockpos_new(p, 10, 20);
    assert_eq!(blockpos_offset_y(p, pos_ny, -1), 63);
    let distant = blockpos_new(p, 50, 50);

    // Invalid handles & bounds fail closed (-1).
    for bad in [0, -1, 99_999] {
        assert_eq!(energy_attach(p, bad, 1000), -1);
        assert_eq!(energy_get_handler(p, bad, 0), -1);
        assert_eq!(energy_get_stored(p, bad, 0), -1);
        assert_eq!(energy_get_capacity(p, bad, 0), -1);
        assert_eq!(energy_receive(p, bad, 10), -1);
        assert_eq!(energy_extract(p, bad, 10), -1);
        assert_eq!(fluid_attach(p, bad, 1000), -1);
        assert_eq!(fluid_get_handler(p, bad, 0), -1);
        assert_eq!(fluid_get_id(p, bad, 0), -1);
        assert_eq!(fluid_get_amount(p, bad, 0), -1);
        runtime.set_pending_key(1);
        assert_eq!(fluid_fill(p, bad, 10), -1);
        assert_eq!(fluid_drain(p, bad, 10), -1);
        assert_eq!(redstone_get(p, bad, 0), -1);
        assert_eq!(redstone_set(p, bad, 15), -1);
        assert_eq!(be_mark_dirty(p, bad, 0), -1);
        assert_eq!(be_get_version(p, bad, 0), -1);
    }

    assert_eq!(energy_get_handler(p, center, 0), 0);
    assert_eq!(fluid_get_handler(p, center, 0), 0);
    assert_eq!(energy_attach(p, center, 0), -1);
    assert_eq!(energy_attach(p, center, -50), -1);
    assert_eq!(fluid_attach(p, center, 0), -1);
    assert_eq!(fluid_attach(p, center, -10), -1);

    // Attach valid energy & fluid handlers; test negative amounts & invalid fluid_id.
    runtime.set_pending_value(250);
    let eh = energy_attach(p, center, 1000);
    assert!(eh >= 1);
    assert_eq!(energy_get_handler(p, center, 0), eh);
    assert_eq!(energy_attach(p, center, 1000), eh, "re-attach keeps existing");
    assert_eq!(energy_get_capacity(p, eh, 0), 1000);
    assert_eq!(energy_get_stored(p, eh, 0), 0);
    assert_eq!(energy_receive(p, eh, -5), -1);
    assert_eq!(energy_extract(p, eh, -1), -1);
    // Max transfer clamps at 250 per call.
    runtime.set_pending_slot(0);
    assert_eq!(energy_receive(p, eh, 600), 250);
    assert_eq!(energy_get_stored(p, eh, 0), 250);

    let fh = fluid_attach(p, center, 4000);
    assert!(fh >= 1);
    assert_eq!(fluid_get_handler(p, center, 0), fh);
    assert_eq!(fluid_attach(p, center, 4000), fh, "re-attach keeps existing");
    assert_eq!(fluid_get_id(p, fh, 0), 0);
    assert_eq!(fluid_get_amount(p, fh, 0), 0);
    runtime.set_pending_key(0);
    assert_eq!(fluid_fill(p, fh, 100), -1, "fluid_id == 0 must fail closed");
    runtime.set_pending_key(-3);
    assert_eq!(fluid_fill(p, fh, 100), -1, "fluid_id < 0 must fail closed");
    runtime.set_pending_key(101);
    assert_eq!(fluid_fill(p, fh, -5), -1, "negative mB must fail closed");
    assert_eq!(fluid_drain(p, fh, -1), -1, "negative drain must fail closed");

    // Redstone defaults to 0, clamps 0..=15, and unchanged writes do not bump versions.
    assert_eq!(redstone_get(p, center, 0), 0);
    for neighbor in [center, pos_px, pos_nx, pos_py, pos_ny, pos_pz, pos_nz, distant] {
        assert_eq!(be_get_version(p, neighbor, 0), 0);
    }
    assert_eq!(redstone_set(p, center, -5), 0);
    assert_eq!(redstone_get(p, center, 0), 0);
    assert_eq!(
        be_get_version(p, center, 0),
        0,
        "clamped no-op 0 -> 0 must not wake neighbors"
    );

    // Changing level 0 -> 99 (clamped to 15) bumps center and all 6 orthogonal neighbors.
    assert_eq!(redstone_set(p, center, 99), 0);
    assert_eq!(redstone_get(p, center, 0), 15);
    for pos in [center, pos_px, pos_nx, pos_py, pos_ny, pos_pz, pos_nz] {
        assert_eq!(be_get_version(p, pos, 0), 1, "orthogonal wake at pos");
    }
    assert_eq!(be_get_version(p, distant, 0), 0, "non-neighbor untouched");

    // Writing same level 15 again bumps nothing.
    assert_eq!(redstone_set(p, center, 15), 15);
    assert_eq!(be_get_version(p, center, 0), 1);
    assert_eq!(be_get_version(p, pos_px, 0), 1);

    // Monotonic mark_dirty.
    assert_eq!(be_mark_dirty(p, distant, 0), 1);
    assert_eq!(be_mark_dirty(p, distant, 0), 2);
    assert_eq!(be_get_version(p, distant, 0), 2);
}

#[test]
fn modded_powered_fluid_machine_500_tick_conservation_proof() {
    const FLUID_WATER: i32 = 101;
    const FLUID_LAVA: i32 = 102;
    const FLUID_STEAM: i32 = 103;
    const ITEM_MINERAL: i32 = 301;

    const GEN_INITIAL_FE: i32 = 100_000;
    const CABLE_CAPACITY_FE: i32 = 1_000;
    const CABLE_MAX_TRANSFER_FE: i32 = 120;
    const MACHINE_CAPACITY_FE: i32 = 10_000;
    const MACHINE_MAX_TRANSFER_FE: i32 = 200;
    const MACHINE_FE_PER_TICK: i32 = 100;

    const TANK_CAPACITY_MB: i32 = 8_000;
    const FLUID_PER_TICK_MB: i32 = 10;
    const DRAWER_SLOTS: i32 = 16;
    const TICKS: i32 = 500;

    let mut runtime = McRuntime::new();
    let p = raw(&mut runtime);
    let hooks = hook_map();

    let blockpos_new = hook(&hooks, HOOK_BLOCKPOS_NEW);
    let energy_attach = hook(&hooks, HOOK_ENERGY_ATTACH);
    let energy_get_stored = hook(&hooks, HOOK_ENERGY_GET_STORED);
    let energy_get_capacity = hook(&hooks, HOOK_ENERGY_GET_CAPACITY);
    let energy_receive = hook(&hooks, HOOK_ENERGY_RECEIVE);
    let energy_extract = hook(&hooks, HOOK_ENERGY_EXTRACT);

    let fluid_attach = hook(&hooks, HOOK_FLUID_ATTACH);
    let fluid_get_id = hook(&hooks, HOOK_FLUID_GET_ID);
    let fluid_get_amount = hook(&hooks, HOOK_FLUID_GET_AMOUNT);
    let fluid_fill = hook(&hooks, HOOK_FLUID_FILL);
    let fluid_drain = hook(&hooks, HOOK_FLUID_DRAIN);

    let redstone_get = hook(&hooks, HOOK_REDSTONE_GET);
    let redstone_set = hook(&hooks, HOOK_REDSTONE_SET);
    let be_mark_dirty = hook(&hooks, HOOK_BE_MARK_DIRTY);
    let be_get_version = hook(&hooks, HOOK_BE_GET_VERSION);

    let cap_attach = hook(&hooks, HOOK_CAP_ATTACH_HANDLER);
    let cap_get_slot_item = hook(&hooks, HOOK_CAP_GET_SLOT_ITEM);
    let cap_get_slot_count = hook(&hooks, HOOK_CAP_GET_SLOT_COUNT);
    let cap_insert_item = hook(&hooks, HOOK_CAP_INSERT_ITEM);
    let cap_total_items = hook(&hooks, HOOK_CAP_TOTAL_ITEMS);

    let set_new = hook(&hooks, HOOK_HASHSET_NEW);
    let set_add = hook(&hooks, HOOK_HASHSET_ADD);
    let set_len = hook(&hooks, HOOK_HASHSET_LEN);

    // Build topology using BlockPos handles over C-ABI only.
    let gen_pos = blockpos_new(p, 0, 0);
    let cable_pos = blockpos_new(p, 1, 0);
    let machine_pos = blockpos_new(p, 2, 0);
    let output_tank_pos = blockpos_new(p, 3, 0);
    let drawer_pos = blockpos_new(p, 4, 0);
    let lever_pos = blockpos_new(p, 2, 1); // orthogonal neighbor of machine_pos

    // Attach Generator (100,000 FE), Cable (1,000 FE, 120/t), Machine (10,000 FE, 200/t).
    runtime.set_pending_value(0);
    let gen_energy = energy_attach(p, gen_pos, GEN_INITIAL_FE);
    runtime.set_pending_value(CABLE_MAX_TRANSFER_FE);
    let cable_energy = energy_attach(p, cable_pos, CABLE_CAPACITY_FE);
    runtime.set_pending_value(MACHINE_MAX_TRANSFER_FE);
    let machine_energy = energy_attach(p, machine_pos, MACHINE_CAPACITY_FE);
    assert!(gen_energy >= 1 && cable_energy >= 1 && machine_energy >= 1);
    assert_eq!(energy_get_capacity(p, gen_energy, 0), GEN_INITIAL_FE);
    assert_eq!(energy_get_capacity(p, machine_energy, 0), MACHINE_CAPACITY_FE);

    // Seed generator with exactly 100,000 FE.
    runtime.set_pending_slot(0);
    assert_eq!(energy_receive(p, gen_energy, GEN_INITIAL_FE), GEN_INITIAL_FE);
    assert_eq!(energy_get_stored(p, gen_energy, 0), GEN_INITIAL_FE);

    // Attach Machine Water Tank (8,000 mB) & Output Steam Tank (8,000 mB) & Output Item Drawer.
    let machine_tank = fluid_attach(p, machine_pos, TANK_CAPACITY_MB);
    let output_tank = fluid_attach(p, output_tank_pos, TANK_CAPACITY_MB);
    let drawer = cap_attach(p, drawer_pos, DRAWER_SLOTS);
    assert!(machine_tank >= 1 && output_tank >= 1 && drawer >= 1);

    runtime.set_pending_key(FLUID_WATER);
    runtime.set_pending_slot(0);
    assert_eq!(fluid_fill(p, machine_tank, TANK_CAPACITY_MB), TANK_CAPACITY_MB);
    assert_eq!(fluid_get_id(p, machine_tank, 0), FLUID_WATER);
    assert_eq!(fluid_get_amount(p, machine_tank, 0), TANK_CAPACITY_MB);

    // Prove simulate=true mutates NOTHING on energy and fluid.
    runtime.set_pending_slot(1);
    assert_eq!(energy_extract(p, gen_energy, 500), 500);
    assert_eq!(energy_get_stored(p, gen_energy, 0), GEN_INITIAL_FE);
    assert_eq!(energy_receive(p, cable_energy, 500), CABLE_MAX_TRANSFER_FE);
    assert_eq!(energy_get_stored(p, cable_energy, 0), 0);

    runtime.set_pending_key(FLUID_STEAM);
    runtime.set_pending_slot(1);
    assert_eq!(fluid_fill(p, output_tank, 1000), 1000);
    assert_eq!(fluid_get_id(p, output_tank, 0), 0);
    assert_eq!(fluid_get_amount(p, output_tank, 0), 0);
    assert_eq!(fluid_drain(p, machine_tank, 250), 250);
    assert_eq!(runtime.pending_key, FLUID_WATER);
    assert_eq!(fluid_get_id(p, machine_tank, 0), FLUID_WATER);
    assert_eq!(fluid_get_amount(p, machine_tank, 0), TANK_CAPACITY_MB);

    // Prove wrong fluid ID fill returns 0 without contaminating tank.
    runtime.set_pending_key(FLUID_LAVA);
    runtime.set_pending_slot(0);
    assert_eq!(fluid_fill(p, machine_tank, 500), 0);
    assert_eq!(fluid_get_id(p, machine_tank, 0), FLUID_WATER);
    assert_eq!(fluid_get_amount(p, machine_tank, 0), TANK_CAPACITY_MB);

    // Redstone-gated sleep check: signal 0 keeps machine sleeping and version unchanged.
    assert_eq!(redstone_get(p, lever_pos, 0), 0);
    let initial_version = be_get_version(p, machine_pos, 0);
    assert_eq!(initial_version, 0);

    for _sleep_tick in 0..10 {
        // Machine checks orthogonal redstone neighbor; 0 -> sleep, no mutation.
        let signal = redstone_get(p, lever_pos, 0);
        assert_eq!(signal, 0);
        assert_eq!(be_get_version(p, machine_pos, 0), initial_version);
        assert_eq!(energy_get_stored(p, gen_energy, 0), GEN_INITIAL_FE);
        assert_eq!(fluid_get_amount(p, machine_tank, 0), TANK_CAPACITY_MB);
        assert_eq!(cap_total_items(p, drawer, 0), 0);
    }

    // Flip neighbor redstone to 15 -> wakes machine same tick (dirty version bumps)!
    assert_eq!(redstone_set(p, lever_pos, 15), 0);
    assert_eq!(redstone_get(p, lever_pos, 0), 15);
    assert_eq!(
        be_get_version(p, machine_pos, 0),
        initial_version + 1,
        "flipping neighbor redstone must wake machine on the same tick"
    );

    // 500 active ticks of FE transfer + fluid pumping + item production.
    let visited = set_new(p, 0, 0);
    assert!(visited >= 1);

    let mut fe_consumed: i32 = 0;
    let mut fe_dupes: i32 = 0;
    let mut fe_losses: i32 = 0;
    let mut fluid_dupes: i32 = 0;
    let mut fluid_losses: i32 = 0;
    let mut items_produced: i32 = 0;
    let mut item_dupes: i32 = 0;
    let mut item_losses: i32 = 0;

    for tick in 0..TICKS {
        // Machine wakes only while neighbor redstone > 0.
        assert!(redstone_get(p, lever_pos, 0) > 0);
        assert_eq!(set_add(p, visited, tick), 1, "each tick must execute once");

        // 1. Cable transfer: simulate how much Machine can receive (capped at 120 FE/t),
        //    pull from Generator into Cable, then push from Cable into Machine.
        runtime.set_pending_slot(1);
        let machine_can_accept = energy_receive(p, machine_energy, CABLE_MAX_TRANSFER_FE);
        assert!(machine_can_accept >= 0);

        runtime.set_pending_slot(0);
        let pulled_from_gen = energy_extract(p, gen_energy, machine_can_accept);
        assert!(pulled_from_gen >= 0);
        let cable_accepted = energy_receive(p, cable_energy, pulled_from_gen);
        assert_eq!(cable_accepted, pulled_from_gen);
        if cable_accepted != pulled_from_gen {
            fe_losses += (pulled_from_gen - cable_accepted).max(0);
        }

        let pulled_from_cable = energy_extract(p, cable_energy, cable_accepted);
        assert_eq!(pulled_from_cable, cable_accepted);
        let pushed_to_machine = energy_receive(p, machine_energy, pulled_from_cable);
        assert_eq!(pushed_to_machine, pulled_from_cable);

        // 2. Machine consumes 100 FE, pumps 10 mB Water -> 10 mB Steam, outputs 1 item.
        runtime.set_pending_slot(1);
        let can_consume_fe = energy_extract(p, machine_energy, MACHINE_FE_PER_TICK);
        let can_drain_water = fluid_drain(p, machine_tank, FLUID_PER_TICK_MB);
        assert_eq!(runtime.pending_key, FLUID_WATER);
        runtime.set_pending_key(FLUID_STEAM);
        let can_fill_steam = fluid_fill(p, output_tank, FLUID_PER_TICK_MB);

        if can_consume_fe == MACHINE_FE_PER_TICK
            && can_drain_water == FLUID_PER_TICK_MB
            && can_fill_steam == FLUID_PER_TICK_MB
        {
            runtime.set_pending_slot(0);
            let used_fe = energy_extract(p, machine_energy, MACHINE_FE_PER_TICK);
            assert_eq!(used_fe, MACHINE_FE_PER_TICK);
            fe_consumed += used_fe;

            let drained_water = fluid_drain(p, machine_tank, FLUID_PER_TICK_MB);
            assert_eq!(drained_water, FLUID_PER_TICK_MB);
            assert_eq!(runtime.pending_key, FLUID_WATER);

            runtime.set_pending_key(FLUID_STEAM);
            let filled_steam = fluid_fill(p, output_tank, drained_water);
            assert_eq!(filled_steam, drained_water);
            if filled_steam != drained_water {
                fluid_losses += (drained_water - filled_steam).max(0);
            }

            // Insert 1 produced item into the first non-full Output Item Drawer slot.
            let mut remaining = 1;
            for slot in 0..DRAWER_SLOTS {
                if remaining == 0 {
                    break;
                }
                let occupant = cap_get_slot_item(p, drawer, slot);
                let count = cap_get_slot_count(p, drawer, slot);
                if count >= 64 || !(occupant == 0 || occupant == ITEM_MINERAL) {
                    continue;
                }
                runtime.set_pending_key(ITEM_MINERAL);
                runtime.set_pending_value(remaining);
                runtime.set_pending_slot(0);
                remaining = cap_insert_item(p, drawer, slot);
                assert!(remaining >= 0);
            }
            if remaining != 0 {
                item_losses += remaining;
            }
            items_produced += 1 - remaining;

            let prev_ver = be_get_version(p, machine_pos, 0);
            let next_ver = be_mark_dirty(p, machine_pos, 0);
            assert_eq!(next_ver, prev_ver + 1);
        }

        // Per-tick exact conservation invariants.
        let total_fe = energy_get_stored(p, gen_energy, 0)
            + energy_get_stored(p, cable_energy, 0)
            + energy_get_stored(p, machine_energy, 0)
            + fe_consumed;
        if total_fe > GEN_INITIAL_FE {
            fe_dupes += total_fe - GEN_INITIAL_FE;
        } else if total_fe < GEN_INITIAL_FE {
            fe_losses += GEN_INITIAL_FE - total_fe;
        }
        assert_eq!(total_fe, GEN_INITIAL_FE, "FE conservation failed at tick {tick}");

        let total_fluid =
            fluid_get_amount(p, machine_tank, 0) + fluid_get_amount(p, output_tank, 0);
        if total_fluid > TANK_CAPACITY_MB {
            fluid_dupes += total_fluid - TANK_CAPACITY_MB;
        } else if total_fluid < TANK_CAPACITY_MB {
            fluid_losses += TANK_CAPACITY_MB - total_fluid;
        }
        assert_eq!(
            total_fluid, TANK_CAPACITY_MB,
            "Fluid conservation failed at tick {tick}"
        );

        let total_items = cap_total_items(p, drawer, 0);
        if total_items > items_produced {
            item_dupes += total_items - items_produced;
        } else if total_items < items_produced {
            item_losses += items_produced - total_items;
        }
        assert_eq!(
            total_items, items_produced,
            "Item conservation failed at tick {tick}"
        );
    }

    assert_eq!(set_len(p, visited, 0), TICKS);
    assert_eq!(fe_dupes, 0);
    assert_eq!(fe_losses, 0);
    assert_eq!(fluid_dupes, 0);
    assert_eq!(fluid_losses, 0);
    assert_eq!(item_dupes, 0);
    assert_eq!(item_losses, 0);

    // Exact end-of-run totals after 500 ticks.
    // On tick 499, machine holds 9,980 / 10,000 FE before consuming 100 FE,
    // so the cable transfers 20 FE and machine ends at 9,900 FE (40,100 left in generator).
    assert_eq!(energy_get_stored(p, gen_energy, 0), 40_100);
    assert_eq!(energy_get_stored(p, cable_energy, 0), 0);
    assert_eq!(energy_get_stored(p, machine_energy, 0), 9_900);
    assert_eq!(fe_consumed, 50_000);
    assert_eq!(fluid_get_id(p, machine_tank, 0), FLUID_WATER);
    assert_eq!(fluid_get_amount(p, machine_tank, 0), 3_000);
    assert_eq!(fluid_get_id(p, output_tank, 0), FLUID_STEAM);
    assert_eq!(fluid_get_amount(p, output_tank, 0), 5_000);
    assert_eq!(items_produced, 500);
    assert_eq!(cap_total_items(p, drawer, 0), 500);
    assert_eq!(be_get_version(p, machine_pos, 0), initial_version + 1 + TICKS);

    // Draining the remaining 3,000 mB resets tank fluid_id to 0.
    runtime.set_pending_slot(0);
    assert_eq!(fluid_drain(p, machine_tank, 10_000), 3_000);
    assert_eq!(runtime.pending_key, FLUID_WATER);
    assert_eq!(fluid_get_amount(p, machine_tank, 0), 0);
    assert_eq!(fluid_get_id(p, machine_tank, 0), 0);
    assert_eq!(fluid_drain(p, machine_tank, 100), 0);
    assert_eq!(runtime.pending_key, 0);
}
