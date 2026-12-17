//! Object heap, virtual dispatch, mark-and-sweep GC, and C-ABI
//! Minecraft thunk proofs: every test mutates real heap state
//! through the public API or through raw `*mut ()` `McRuntime`
//! pointers, then reads the mutation back — never just call counts.

use mchyper_core::BlockPos;
use mchyper_jvmrt_core::heap::{
    ClassId, HeapError, JValue, ObjHandle, ObjectHeap, VTable, CLASS_OBJECT, CLASS_STRING,
};
use mchyper_jvmrt_core::host_abi::HostWorld;
use mchyper_jvmrt_core::mc_thunks::{
    mc_hook, mc_thunk_hooks, pack_slot_value, McRuntime, HOOK_BLOCKPOS_GET_X, HOOK_BLOCKPOS_GET_Y,
    HOOK_BLOCKPOS_GET_Z, HOOK_BLOCKPOS_NEW, HOOK_BLOCKPOS_OFFSET_Y, HOOK_BLOCKPOS_SET_Y,
    HOOK_HASHMAP_CONTAINS_I32, HOOK_HASHMAP_GET_I32, HOOK_HASHMAP_LEN, HOOK_HASHMAP_NEW,
    HOOK_HASHMAP_PUT_I32, HOOK_ITEMSTACK_GET_COUNT, HOOK_ITEMSTACK_GROW, HOOK_ITEMSTACK_IS_EMPTY,
    HOOK_ITEMSTACK_NEW, HOOK_OBJ_ALLOC, HOOK_OBJ_GET_FIELD_I32, HOOK_OBJ_SET_FIELD_I32,
};
use std::ptr;

fn raw(runtime: &mut McRuntime) -> *mut () {
    ptr::from_mut(runtime).cast::<()>()
}

#[test]
fn object_heap_virtual_dispatch_and_instanceof() {
    let base = ClassId(100);
    let sub = ClassId(101);
    let sub_sub = ClassId(102);

    let mut vtable = VTable::new();
    vtable.set_super_class(base, CLASS_OBJECT);
    vtable.set_super_class(sub, base);
    vtable.set_super_class(sub_sub, sub);
    vtable.set_super_class(CLASS_STRING, CLASS_OBJECT);
    vtable.register(base, 0, 10);
    vtable.register(base, 1, 11);
    vtable.register(sub, 1, 21);

    // Overridden slot resolves to the subclass implementation;
    // inherited slots fall back up the superclass chain.
    assert_eq!(vtable.resolve(sub_sub, 1), Some(21));
    assert_eq!(vtable.resolve(sub_sub, 0), Some(10));
    assert_eq!(vtable.resolve(base, 1), Some(11));
    assert_eq!(vtable.lookup(sub_sub, 0), Some(10));
    assert_eq!(vtable.resolve(sub_sub, 99), None);

    let mut heap = ObjectHeap::new();
    let base_obj = heap.alloc_instance(base, 4);
    let sub_obj = heap.alloc_instance(sub_sub, 2);
    assert!(base_obj.0 >= 1 && sub_obj.0 >= 1 && base_obj != sub_obj);

    // Typed field round-trips.
    heap.set_field(base_obj, 0, JValue::I32(-7)).expect("set i32");
    heap.set_field(base_obj, 1, JValue::I64(9_000_000_000))
        .expect("set i64");
    heap.set_field(base_obj, 2, JValue::F64(2.5)).expect("set f64");
    heap.set_field(base_obj, 3, JValue::Ref(sub_obj))
        .expect("set ref");
    assert_eq!(heap.get_field(base_obj, 0), Ok(JValue::I32(-7)));
    assert_eq!(heap.get_field(base_obj, 1), Ok(JValue::I64(9_000_000_000)));
    assert_eq!(heap.get_field(base_obj, 2), Ok(JValue::F64(2.5)));
    assert_eq!(heap.get_field(base_obj, 3), Ok(JValue::Ref(sub_obj)));

    // Fail-closed field access: null, invalid, out of bounds.
    assert_eq!(heap.get_field(ObjHandle::NULL, 0), Err(HeapError::NullHandle));
    assert_eq!(
        heap.get_field(ObjHandle(9999), 0),
        Err(HeapError::InvalidHandle(9999))
    );
    assert_eq!(
        heap.get_field(base_obj, 4),
        Err(HeapError::FieldOutOfBounds(base_obj.0, 4))
    );
    assert_eq!(
        heap.set_field(base_obj, 9, JValue::I32(1)),
        Err(HeapError::FieldOutOfBounds(base_obj.0, 9))
    );

    // instanceof walks the inheritance chain; NULL is never an
    // instance of anything.
    assert!(heap.is_instance_of(sub_obj, sub_sub, &vtable));
    assert!(heap.is_instance_of(sub_obj, sub, &vtable));
    assert!(heap.is_instance_of(sub_obj, base, &vtable));
    assert!(heap.is_instance_of(sub_obj, CLASS_OBJECT, &vtable));
    assert!(!heap.is_instance_of(base_obj, sub, &vtable));
    assert!(!heap.is_instance_of(ObjHandle::NULL, base, &vtable));
    assert!(!heap.is_instance_of(ObjHandle(9999), base, &vtable));

    // Built-in object kinds.
    let text = heap.alloc_string("functional storage");
    assert_eq!(heap.java_string(text), Ok("functional storage"));
    assert_eq!(heap.class_id_of(text), Some(CLASS_STRING));
    assert!(heap.is_instance_of(text, CLASS_OBJECT, &vtable));
    assert_eq!(
        heap.get_field(text, 0),
        Err(HeapError::WrongObjectKind(text.0))
    );

    let map = heap.alloc_hash_map();
    heap.hash_map_put(map, 42, JValue::I32(7)).expect("map put");
    assert_eq!(heap.hash_map_get(map, 42), Ok(Some(JValue::I32(7))));
    assert_eq!(heap.hash_map_get(map, 43), Ok(None));
    assert_eq!(heap.hash_map_contains(map, 42), Ok(true));
    assert_eq!(heap.hash_map_len(map), Ok(1));

    let list = heap.alloc_array_list();
    assert_eq!(heap.array_list_push(list, 5), Ok(1));
    assert_eq!(heap.array_list_push(list, 5), Ok(2));
    assert_eq!(heap.array_list_get(list, 1), Ok(5));
    assert_eq!(heap.array_list_len(list), Ok(2));

    let ints = heap.alloc_int_array(3);
    assert_eq!(heap.int_array_len(ints), Ok(3));
    heap.int_array_set(ints, 2, 99).expect("int[] set");
    assert_eq!(heap.int_array_get(ints, 2), Ok(99));
    assert_eq!(
        heap.int_array_get(ints, 3),
        Err(HeapError::FieldOutOfBounds(ints.0, 3))
    );
}

#[test]
fn transitive_mark_and_sweep_gc_with_cycle_and_reuse() {
    let class = ClassId(100);
    let mut heap = ObjectHeap::new();

    // Live cycle A <-> B rooted at A.
    let a = heap.alloc_instance(class, 1);
    let b = heap.alloc_instance(class, 2);
    heap.set_field(a, 0, JValue::Ref(b)).expect("A -> B");
    heap.set_field(b, 0, JValue::Ref(a)).expect("B -> A");
    heap.set_field(b, 1, JValue::I32(77)).expect("B payload");

    // 1,000 unreachable objects.
    let mut dead = Vec::with_capacity(1000);
    for index in 0..1000_i32 {
        let garbage = heap.alloc_instance(class, 1);
        heap.set_field(garbage, 0, JValue::I32(index))
            .expect("garbage payload");
        dead.push(garbage);
    }
    assert_eq!(heap.live_count(), 1002);

    let stats = heap.collect_garbage(&[a]);
    assert_eq!(stats.freed, 1000);
    assert_eq!(stats.live, 2);
    assert_eq!(heap.live_count(), 2);

    // Both cycle members survive intact.
    assert_eq!(heap.get_field(a, 0), Ok(JValue::Ref(b)));
    assert_eq!(heap.get_field(b, 0), Ok(JValue::Ref(a)));
    assert_eq!(heap.get_field(b, 1), Ok(JValue::I32(77)));

    // Garbage is fail-closed and its slots are reused.
    let first_dead = dead[0];
    assert_eq!(
        heap.get_field(first_dead, 0),
        Err(HeapError::FreedHandle(first_dead.0))
    );
    let reused = heap.alloc_instance(class, 1);
    assert!(dead.contains(&reused), "allocation must reuse a freed slot");
    assert_eq!(reused, *dead.last().expect("dead list non-empty"));
    heap.set_field(reused, 0, JValue::I32(1234))
        .expect("reused slot writable");
    assert_eq!(heap.get_field(reused, 0), Ok(JValue::I32(1234)));
    assert_eq!(heap.live_count(), 3);

    // An unreachable cycle is reclaimed too (plus the reused slot,
    // which is no longer rooted).
    let c = heap.alloc_instance(class, 1);
    let d = heap.alloc_instance(class, 1);
    heap.set_field(c, 0, JValue::Ref(d)).expect("C -> D");
    heap.set_field(d, 0, JValue::Ref(c)).expect("D -> C");
    let stats = heap.collect_garbage(&[a]);
    assert_eq!(stats.freed, 3);
    assert_eq!(stats.live, 2);
    assert_eq!(
        heap.get_field(c, 0),
        Err(HeapError::FreedHandle(c.0))
    );
    assert_eq!(heap.get_field(a, 0), Ok(JValue::Ref(b)));
}

#[test]
fn c_abi_blockpos_itemstack_hashmap_thunks() {
    // Registry: exactly the 18 canonical ids, disjoint from
    // host_abi's 1..=203, every id resolves to its pointer.
    let hooks = mc_thunk_hooks();
    assert_eq!(hooks.len(), 18);
    let ids: Vec<u32> = hooks.iter().map(|(id, _)| *id).collect();
    assert_eq!(
        ids,
        vec![
            HOOK_OBJ_ALLOC,
            HOOK_OBJ_GET_FIELD_I32,
            HOOK_OBJ_SET_FIELD_I32,
            HOOK_BLOCKPOS_NEW,
            HOOK_BLOCKPOS_SET_Y,
            HOOK_BLOCKPOS_GET_X,
            HOOK_BLOCKPOS_GET_Y,
            HOOK_BLOCKPOS_GET_Z,
            HOOK_BLOCKPOS_OFFSET_Y,
            HOOK_ITEMSTACK_NEW,
            HOOK_ITEMSTACK_GET_COUNT,
            HOOK_ITEMSTACK_GROW,
            HOOK_ITEMSTACK_IS_EMPTY,
            HOOK_HASHMAP_NEW,
            HOOK_HASHMAP_PUT_I32,
            HOOK_HASHMAP_GET_I32,
            HOOK_HASHMAP_CONTAINS_I32,
            HOOK_HASHMAP_LEN,
        ]
    );
    for (id, ptr) in &hooks {
        assert!(!ptr.is_null(), "hook {id} pointer must be non-null");
        let func = mc_hook(*id).expect("registered id must resolve");
        assert_eq!(*ptr, func as usize as *const u8);
    }
    assert!(mc_hook(0).is_none());
    assert!(mc_hook(204).is_none());

    let mut runtime = McRuntime::new();
    let p = raw(&mut runtime);
    let null: *mut () = ptr::null_mut();

    let obj_alloc = mc_hook(HOOK_OBJ_ALLOC).expect("obj_alloc");
    let obj_get = mc_hook(HOOK_OBJ_GET_FIELD_I32).expect("obj_get");
    let obj_set = mc_hook(HOOK_OBJ_SET_FIELD_I32).expect("obj_set");
    let blockpos_new = mc_hook(HOOK_BLOCKPOS_NEW).expect("blockpos_new");
    let blockpos_set_y = mc_hook(HOOK_BLOCKPOS_SET_Y).expect("blockpos_set_y");
    let blockpos_get_x = mc_hook(HOOK_BLOCKPOS_GET_X).expect("blockpos_get_x");
    let blockpos_get_y = mc_hook(HOOK_BLOCKPOS_GET_Y).expect("blockpos_get_y");
    let blockpos_get_z = mc_hook(HOOK_BLOCKPOS_GET_Z).expect("blockpos_get_z");
    let blockpos_offset_y = mc_hook(HOOK_BLOCKPOS_OFFSET_Y).expect("blockpos_offset_y");
    let itemstack_new = mc_hook(HOOK_ITEMSTACK_NEW).expect("itemstack_new");
    let itemstack_get_count = mc_hook(HOOK_ITEMSTACK_GET_COUNT).expect("itemstack_get_count");
    let itemstack_grow = mc_hook(HOOK_ITEMSTACK_GROW).expect("itemstack_grow");
    let itemstack_is_empty = mc_hook(HOOK_ITEMSTACK_IS_EMPTY).expect("itemstack_is_empty");
    let hashmap_new = mc_hook(HOOK_HASHMAP_NEW).expect("hashmap_new");
    let hashmap_put = mc_hook(HOOK_HASHMAP_PUT_I32).expect("hashmap_put");
    let hashmap_get = mc_hook(HOOK_HASHMAP_GET_I32).expect("hashmap_get");
    let hashmap_contains = mc_hook(HOOK_HASHMAP_CONTAINS_I32).expect("hashmap_contains");
    let hashmap_len = mc_hook(HOOK_HASHMAP_LEN).expect("hashmap_len");

    // BlockPos: new(x, z) defaults y=64; set/offset mutate y.
    let pos = blockpos_new(p, 10, 20);
    assert!(pos >= 1, "blockpos handle must be live");
    assert_eq!(blockpos_get_x(p, pos, 0), 10);
    assert_eq!(blockpos_get_y(p, pos, 0), 64);
    assert_eq!(blockpos_get_z(p, pos, 0), 20);
    assert_eq!(blockpos_set_y(p, pos, 100), 100);
    assert_eq!(blockpos_get_y(p, pos, 0), 100);
    assert_eq!(blockpos_offset_y(p, pos, -5), 95);
    assert_eq!(blockpos_get_y(p, pos, 0), 95);

    // ItemStack: count clamps into 0..=64 on new and on grow.
    let stack = itemstack_new(p, 42, 60);
    assert!(stack >= 1 && stack != pos);
    assert_eq!(itemstack_get_count(p, stack, 0), 60);
    assert_eq!(itemstack_grow(p, stack, 10), 64);
    assert_eq!(itemstack_is_empty(p, stack, 0), 0);
    assert_eq!(itemstack_grow(p, stack, -100), 0);
    assert_eq!(itemstack_is_empty(p, stack, 0), 1);
    assert_eq!(itemstack_grow(p, stack, 5), 5);
    assert_eq!(itemstack_is_empty(p, stack, 0), 0);
    let clamped = itemstack_new(p, 7, 999);
    assert_eq!(itemstack_get_count(p, clamped, 0), 64);

    // HashMap: pending value + arg key; overwrite keeps length.
    let map = hashmap_new(p, 0, 0);
    assert!(map >= 1);
    runtime.set_pending_value(777);
    assert_eq!(hashmap_put(p, map, 12345), 1);
    assert_eq!(hashmap_get(p, map, 12345), 777);
    assert_eq!(hashmap_contains(p, map, 12345), 1);
    assert_eq!(hashmap_contains(p, map, 999), 0);
    assert_eq!(hashmap_get(p, map, 999), -1);
    assert_eq!(hashmap_len(p, map, 0), 1);
    runtime.set_pending_value(888);
    assert_eq!(hashmap_put(p, map, 12345), 1);
    assert_eq!(hashmap_get(p, map, 12345), 888);
    runtime.set_pending_value(55);
    assert_eq!(hashmap_put(p, map, -3), 2);
    assert_eq!(hashmap_get(p, map, -3), 55);
    assert_eq!(hashmap_len(p, map, 0), 2);

    // Generic object alloc + pending/packed field write and read.
    let obj = obj_alloc(p, 100, 2);
    assert!(obj >= 1);
    runtime.set_pending_packed(pack_slot_value(1, 123));
    assert_eq!(runtime.pending_slot, 1);
    assert_eq!(obj_set(p, obj, 0), 123);
    assert_eq!(obj_get(p, obj, 1), 123);
    runtime.set_pending_slot(0);
    runtime.set_pending_value(-42);
    assert_eq!(obj_set(p, obj, 0), -42);
    assert_eq!(obj_get(p, obj, 0), -42);
    assert_eq!(
        runtime.heap.get_field(ObjHandle(obj), 1),
        Ok(JValue::I32(123))
    );

    // The runtime world (Level surface) mutates directly.
    assert_eq!(runtime.world.set_block(BlockPos::new(1, 64, 2), 9), 0);
    assert_eq!(runtime.world.get_block(BlockPos::new(1, 64, 2)), 9);

    // Fail-closed: null context, null/invalid handles, bad allocs.
    assert_eq!(blockpos_new(null, 1, 2), -1);
    assert_eq!(blockpos_get_x(null, pos, 0), -1);
    assert_eq!(hashmap_get(null, map, 1), -1);
    assert_eq!(blockpos_get_x(p, 0, 0), -1);
    assert_eq!(blockpos_get_x(p, 99999, 0), -1);
    assert_eq!(itemstack_grow(p, 0, 1), -1);
    assert_eq!(hashmap_len(p, 99999, 0), -1);
    assert_eq!(obj_alloc(p, 0, 2), -1);
    assert_eq!(obj_alloc(p, 100, -1), -1);
    assert_eq!(obj_get(p, obj, 42), -1);

    // Freed handles fail closed after GC; rooted handles survive.
    let temp = itemstack_new(p, 1, 3);
    assert!(temp >= 1);
    let stats = runtime.heap.collect_garbage(&[
        ObjHandle(pos),
        ObjHandle(stack),
        ObjHandle(map),
        ObjHandle(obj),
    ]);
    assert_eq!(stats.freed, 2);
    assert_eq!(stats.live, 4);
    assert_eq!(itemstack_get_count(p, temp, 0), -1);
    assert_eq!(itemstack_is_empty(p, temp, 0), -1);
    assert_eq!(blockpos_get_y(p, pos, 0), 95);
    assert_eq!(hashmap_get(p, map, 12345), 888);
}
