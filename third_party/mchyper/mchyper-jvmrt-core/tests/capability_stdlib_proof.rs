//! Java stdlib + `IItemHandler` capability C-ABI proofs: exact
//! Java `String.hashCode()` values, `HashSet` dedup semantics, and
//! a 500-step pipe transfer of exactly 1,000 items driven only
//! through `extern "C"` hook function pointers, asserting strict
//! conservation (`src + dst == 1000`) on every step.

use mchyper_jvmrt_core::capability_thunks::{
    extended_hook, register_all_extended_hooks, register_capability_hooks,
    HOOK_CAP_ATTACH_HANDLER, HOOK_CAP_EXTRACT_ITEM, HOOK_CAP_GET_HANDLER, HOOK_CAP_GET_SLOTS,
    HOOK_CAP_GET_SLOT_COUNT, HOOK_CAP_GET_SLOT_ITEM, HOOK_CAP_INSERT_ITEM, HOOK_CAP_TOTAL_ITEMS,
    HOOK_WORLD_GET_BLOCK, HOOK_WORLD_SET_BLOCK,
};
use mchyper_jvmrt_core::host_abi::HostHookFn;
use mchyper_jvmrt_core::mc_thunks::{mc_hook, McRuntime, HOOK_BLOCKPOS_NEW};
use mchyper_jvmrt_core::stdlib_thunks::{
    register_stdlib_hooks, HOOK_HASHSET_ADD, HOOK_HASHSET_CLEAR, HOOK_HASHSET_CONTAINS,
    HOOK_HASHSET_LEN, HOOK_HASHSET_NEW, HOOK_HASHSET_REMOVE, HOOK_STR_CONCAT, HOOK_STR_CONTAINS,
    HOOK_STR_EQUALS, HOOK_STR_HASH, HOOK_STR_LEN,
};
use std::collections::HashMap;
use std::ptr;

fn raw(runtime: &mut McRuntime) -> *mut () {
    ptr::from_mut(runtime).cast::<()>()
}

fn hook_map() -> HashMap<u32, HostHookFn> {
    let mut map: HashMap<u32, HostHookFn> =
        register_all_extended_hooks().into_iter().collect();
    for (id, func) in register_stdlib_hooks() {
        assert_eq!(
            extended_hook(id).map(|resolved| resolved as usize),
            Some(func as usize),
            "hook {id} must resolve"
        );
        map.insert(id, func);
    }
    for (id, func) in register_capability_hooks() {
        assert_eq!(
            extended_hook(id).map(|resolved| resolved as usize),
            Some(func as usize),
            "hook {id} must resolve"
        );
        map.insert(id, func);
    }
    assert_eq!(map.len(), 21, "11 stdlib + 10 capability hooks");
    map.insert(HOOK_BLOCKPOS_NEW, mc_hook(HOOK_BLOCKPOS_NEW).expect("blockpos_new"));
    map
}

fn hook(map: &HashMap<u32, HostHookFn>, id: u32) -> HostHookFn {
    *map.get(&id).expect("hook id must be registered")
}

#[test]
fn java_string_hashcode_and_hashset_parity() {
    let mut runtime = McRuntime::new();
    let p = raw(&mut runtime);
    let null: *mut () = ptr::null_mut();
    let hooks = hook_map();

    for id in [
        HOOK_STR_LEN,
        HOOK_STR_EQUALS,
        HOOK_STR_HASH,
        HOOK_STR_CONCAT,
        HOOK_STR_CONTAINS,
        HOOK_HASHSET_NEW,
        HOOK_HASHSET_ADD,
        HOOK_HASHSET_CONTAINS,
        HOOK_HASHSET_REMOVE,
        HOOK_HASHSET_LEN,
        HOOK_HASHSET_CLEAR,
    ] {
        assert!((501..=519).contains(&id), "stdlib hook {id} outside 501..=519");
    }

    // Interning dedups: the same text returns the same handle.
    let stone = runtime.string_pool.intern("minecraft:stone");
    let empty = runtime.string_pool.intern("");
    let pipe = runtime.string_pool.intern("pipez:item_pipe");
    let dirt = runtime.string_pool.intern("minecraft:dirt");
    assert!(stone >= 1 && empty >= 1 && pipe >= 1 && dirt >= 1);
    assert_eq!(runtime.string_pool.intern("minecraft:stone"), stone);
    assert_eq!(runtime.string_pool.get(stone), Some("minecraft:stone"));
    assert_eq!(runtime.string_pool.get(99999), None);
    assert_eq!(runtime.string_pool.get(0), None);

    let str_len = hook(&hooks, HOOK_STR_LEN);
    let str_equals = hook(&hooks, HOOK_STR_EQUALS);
    let str_hash = hook(&hooks, HOOK_STR_HASH);
    let str_concat = hook(&hooks, HOOK_STR_CONCAT);
    let str_contains = hook(&hooks, HOOK_STR_CONTAINS);

    // Exact Java String.hashCode() values (signed 32-bit).
    assert_eq!(str_hash(p, stone, 0), -1_133_948_840, "minecraft:stone");
    assert_eq!(str_hash(p, empty, 0), 0, "empty string");
    assert_eq!(str_hash(p, pipe, 0), 610_191_852, "pipez:item_pipe");

    assert_eq!(str_len(p, stone, 0), 15);
    assert_eq!(str_len(p, empty, 0), 0);
    assert_eq!(str_len(p, pipe, 0), 15);

    assert_eq!(str_equals(p, stone, stone), 1);
    assert_eq!(str_equals(p, stone, pipe), 0);
    assert_eq!(str_equals(p, empty, empty), 1);

    let joined = str_concat(p, stone, pipe);
    assert!(joined >= 1 && joined != stone && joined != pipe);
    assert_eq!(
        runtime.string_pool.get(joined),
        Some("minecraft:stonepipez:item_pipe")
    );
    assert_eq!(str_hash(p, joined, 0), 139_443_860);
    assert_eq!(str_len(p, joined, 0), 30);
    assert_eq!(str_concat(p, stone, dirt), str_concat(p, stone, dirt));

    assert_eq!(str_contains(p, joined, stone), 1);
    assert_eq!(str_contains(p, joined, pipe), 1);
    assert_eq!(str_contains(p, joined, dirt), 0);
    assert_eq!(str_contains(p, stone, empty), 1);

    // Fail-closed on null context and null/invalid handles.
    assert_eq!(str_len(null, stone, 0), -1);
    assert_eq!(str_hash(null, stone, 0), -1);
    assert_eq!(str_len(p, 0, 0), -1);
    assert_eq!(str_len(p, 99999, 0), -1);
    assert_eq!(str_equals(p, stone, 99999), -1);
    assert_eq!(str_equals(p, 0, stone), -1);
    assert_eq!(str_hash(p, -3, 0), -1);
    assert_eq!(str_concat(p, stone, 0), -1);
    assert_eq!(str_contains(p, 99999, stone), -1);

    // HashSet: insert / dedup / contains / remove / clear via hooks.
    let set_new = hook(&hooks, HOOK_HASHSET_NEW);
    let set_add = hook(&hooks, HOOK_HASHSET_ADD);
    let set_contains = hook(&hooks, HOOK_HASHSET_CONTAINS);
    let set_remove = hook(&hooks, HOOK_HASHSET_REMOVE);
    let set_len = hook(&hooks, HOOK_HASHSET_LEN);
    let set_clear = hook(&hooks, HOOK_HASHSET_CLEAR);

    let set = set_new(p, 0, 0);
    assert!(set >= 1);
    assert_eq!(set_len(p, set, 0), 0);
    assert_eq!(set_add(p, set, 42), 1);
    assert_eq!(set_add(p, set, 42), 0, "duplicate insert must dedup");
    assert_eq!(set_add(p, set, -7), 1);
    assert_eq!(set_len(p, set, 0), 2);
    assert_eq!(set_contains(p, set, 42), 1);
    assert_eq!(set_contains(p, set, 7), 0);
    assert_eq!(set_remove(p, set, 42), 1);
    assert_eq!(set_remove(p, set, 42), 0);
    assert_eq!(set_contains(p, set, 42), 0);
    assert_eq!(set_len(p, set, 0), 1);
    assert_eq!(set_clear(p, set, 0), 0);
    assert_eq!(set_len(p, set, 0), 0);
    assert_eq!(set_contains(p, set, -7), 0);

    assert_eq!(set_add(p, 0, 1), -1);
    assert_eq!(set_add(p, 99999, 1), -1);
    assert_eq!(set_contains(p, 0, 1), -1);
    assert_eq!(set_remove(null, set, 1), -1);
    assert_eq!(set_len(p, 0, 0), -1);
    assert_eq!(set_clear(p, 99999, 0), -1);
    assert_eq!(set_new(null, 0, 0), -1);
}

#[test]
fn real_pipe_transfer_conservation_proof() {
    const ITEM: i32 = 1001;
    const WRONG_ITEM: i32 = 2002;
    const SLOTS: i32 = 16;
    const TOTAL: i32 = 1000;

    let mut runtime = McRuntime::new();
    let p = raw(&mut runtime);
    let null: *mut () = ptr::null_mut();
    let hooks = hook_map();

    let blockpos_new = hook(&hooks, HOOK_BLOCKPOS_NEW);
    let world_get = hook(&hooks, HOOK_WORLD_GET_BLOCK);
    let world_set = hook(&hooks, HOOK_WORLD_SET_BLOCK);
    let attach = hook(&hooks, HOOK_CAP_ATTACH_HANDLER);
    let get_handler = hook(&hooks, HOOK_CAP_GET_HANDLER);
    let get_slots = hook(&hooks, HOOK_CAP_GET_SLOTS);
    let get_slot_item = hook(&hooks, HOOK_CAP_GET_SLOT_ITEM);
    let get_slot_count = hook(&hooks, HOOK_CAP_GET_SLOT_COUNT);
    let insert_item = hook(&hooks, HOOK_CAP_INSERT_ITEM);
    let extract_item = hook(&hooks, HOOK_CAP_EXTRACT_ITEM);
    let total_items = hook(&hooks, HOOK_CAP_TOTAL_ITEMS);
    let set_new = hook(&hooks, HOOK_HASHSET_NEW);
    let set_add = hook(&hooks, HOOK_HASHSET_ADD);
    let set_len = hook(&hooks, HOOK_HASHSET_LEN);

    // Two BlockPos objects + world block states via C-ABI only.
    let src_pos = blockpos_new(p, 0, 0);
    let dst_pos = blockpos_new(p, 5, 0);
    assert!(src_pos >= 1 && dst_pos >= 1 && src_pos != dst_pos);
    assert_eq!(world_get(p, src_pos, 0), 0, "unset block is air");
    assert_eq!(world_set(p, src_pos, 101), 0);
    assert_eq!(world_set(p, dst_pos, 202), 0);
    assert_eq!(world_get(p, src_pos, 0), 101);
    assert_eq!(world_get(p, dst_pos, 0), 202);
    assert_eq!(world_set(p, src_pos, 103), 101, "set returns previous");
    assert_eq!(world_get(p, src_pos, 0), 103);
    assert_eq!(world_get(p, 0, 0), -1);
    assert_eq!(world_set(p, 99999, 1), -1);
    assert_eq!(world_get(null, src_pos, 0), -1);
    assert_eq!(get_handler(p, src_pos, 0), 0, "no handler attached yet");

    // Attach fails closed outside 1..=4096 slots, then attaches.
    assert_eq!(attach(p, src_pos, 0), -1);
    assert_eq!(attach(p, src_pos, -1), -1);
    assert_eq!(attach(p, src_pos, 4097), -1);
    assert_eq!(attach(p, 0, 16), -1);
    let src = attach(p, src_pos, SLOTS);
    let dst = attach(p, dst_pos, SLOTS);
    assert!(src >= 1 && dst >= 1 && src != dst);
    assert_eq!(attach(p, src_pos, 16), src, "re-attach returns existing handler");
    assert_eq!(get_handler(p, src_pos, 0), src);
    assert_eq!(get_handler(p, dst_pos, 0), dst);
    assert_eq!(get_handler(p, 99999, 0), -1);
    assert_eq!(get_slots(p, src, 0), SLOTS);
    assert_eq!(get_slots(p, dst, 0), SLOTS);
    assert_eq!(get_slots(p, 0, 0), -1);
    assert_eq!(total_items(p, src, 0), 0);
    assert_eq!(total_items(p, dst, 0), 0);

    // Seed exactly 1,000 items: 15 slots of 64 + one slot of 40.
    for slot in 0..SLOTS {
        let count = if slot < 15 { 64 } else { 40 };
        runtime.set_pending_key(ITEM);
        runtime.set_pending_value(count);
        runtime.set_pending_slot(0);
        assert_eq!(insert_item(p, src, slot), 0, "seed slot {slot} must fit");
        assert_eq!(get_slot_item(p, src, slot), ITEM);
        assert_eq!(get_slot_count(p, src, slot), count);
    }
    assert_eq!(total_items(p, src, 0), TOTAL);
    assert_eq!(total_items(p, dst, 0), 0);
    assert_eq!(get_slot_item(p, src, SLOTS), -1, "slot out of bounds");
    assert_eq!(get_slot_count(p, src, -1), -1);

    // Simulate extract: predicts 10, writes the item id, mutates nothing.
    runtime.set_pending_value(10);
    runtime.set_pending_slot(1);
    assert_eq!(extract_item(p, src, 0), 10);
    assert_eq!(runtime.pending_key, ITEM);
    assert_eq!(get_slot_count(p, src, 0), 64);
    assert_eq!(total_items(p, src, 0), TOTAL);

    // Simulate insert: room for all 10, and 100 into an empty slot
    // leaves a remainder of 36 (64 cap); neither mutates state.
    runtime.set_pending_key(ITEM);
    runtime.set_pending_value(10);
    runtime.set_pending_slot(1);
    assert_eq!(insert_item(p, dst, 0), 0);
    runtime.set_pending_value(100);
    assert_eq!(insert_item(p, dst, 0), 36);
    assert_eq!(total_items(p, dst, 0), 0);
    assert_eq!(get_slot_item(p, dst, 0), 0);
    assert_eq!(get_slot_count(p, dst, 0), 0);

    // Negative counts fail closed and mutate nothing.
    runtime.set_pending_key(ITEM);
    runtime.set_pending_value(-5);
    runtime.set_pending_slot(0);
    assert_eq!(insert_item(p, src, 0), -1);
    runtime.set_pending_value(-1);
    assert_eq!(extract_item(p, src, 0), -1);
    assert_eq!(total_items(p, src, 0), TOTAL);

    // Negative control: wrong item into an occupied slot returns the
    // full remainder and never overwrites the occupant.
    runtime.set_pending_key(WRONG_ITEM);
    runtime.set_pending_value(10);
    runtime.set_pending_slot(0);
    assert_eq!(insert_item(p, src, 0), 10);
    assert_eq!(get_slot_item(p, src, 0), ITEM);
    assert_eq!(get_slot_count(p, src, 0), 64);
    assert_eq!(total_items(p, src, 0), TOTAL);
    assert_eq!(total_items(p, dst, 0), 0);

    // Invalid handler / slot fail closed through the same hooks.
    assert_eq!(insert_item(p, 99999, 0), -1);
    assert_eq!(extract_item(p, src, 999), -1);
    assert_eq!(total_items(p, 0, 0), -1);

    // 500-step deterministic pipe loop: extract 2, visited-check,
    // insert 2 — every step through raw function pointers only.
    let visited = set_new(p, 0, 0);
    assert!(visited >= 1);
    let mut moved: i32 = 0;
    let mut dupes: i32 = 0;
    let mut losses: i32 = 0;

    for _step in 0..500 {
        let before = total_items(p, src, 0);
        assert!(before > 0, "source must still hold items mid-loop");

        // First non-empty source slot.
        let mut src_slot = -1;
        for slot in 0..SLOTS {
            if get_slot_count(p, src, slot) > 0 {
                src_slot = slot;
                break;
            }
        }
        assert!(src_slot >= 0, "a source slot must hold items");

        // Real extraction of 2; the item id lands in pending_key.
        runtime.set_pending_value(2);
        runtime.set_pending_slot(0);
        let extracted = extract_item(p, src, src_slot);
        assert_eq!(extracted, 2);
        let extracted_item = runtime.pending_key;
        assert_eq!(extracted_item, ITEM);
        // Conservation while the 2 items are in flight in the pipe.
        assert_eq!(total_items(p, src, 0) + total_items(p, dst, 0) + extracted, TOTAL);

        // Visited check: the pre-extraction total strictly drops by
        // 2 each step, so it is a unique per-step visit key.
        if set_add(p, visited, before) == 0 {
            dupes += 1;
        }

        // Insert across destination slots that can accept the item.
        let mut remaining = extracted;
        for slot in 0..SLOTS {
            if remaining == 0 {
                break;
            }
            let occupant = get_slot_item(p, dst, slot);
            let count = get_slot_count(p, dst, slot);
            if count >= 64 || !(occupant == 0 || occupant == extracted_item) {
                continue;
            }
            runtime.set_pending_key(extracted_item);
            runtime.set_pending_value(remaining);
            runtime.set_pending_slot(0);
            remaining = insert_item(p, dst, slot);
            assert!(remaining >= 0, "insert must not fail on a suitable slot");
        }
        if remaining != 0 {
            losses += remaining;
        }
        moved += extracted - remaining;

        // Exact conservation after every completed step.
        assert_eq!(total_items(p, src, 0) + total_items(p, dst, 0), TOTAL);
        assert_eq!(dupes, 0);
        assert_eq!(losses, 0);
    }

    assert_eq!(moved, TOTAL);
    assert_eq!(dupes, 0);
    assert_eq!(losses, 0);
    assert_eq!(set_len(p, visited, 0), 500);
    assert_eq!(total_items(p, src, 0), 0);
    assert_eq!(total_items(p, dst, 0), TOTAL);
    // Destination received the real seeded shape: 15 x 64 + 40.
    for slot in 0..SLOTS {
        let expected = if slot < 15 { 64 } else { 40 };
        assert_eq!(get_slot_item(p, dst, slot), ITEM, "dst slot {slot} item");
        assert_eq!(get_slot_count(p, dst, slot), expected, "dst slot {slot} count");
        assert_eq!(get_slot_count(p, src, slot), 0, "src slot {slot} drained");
    }
    // Extracting from a drained slot yields 0 and item 0.
    runtime.set_pending_value(2);
    runtime.set_pending_slot(0);
    assert_eq!(extract_item(p, src, 0), 0);
    assert_eq!(runtime.pending_key, 0);
}
