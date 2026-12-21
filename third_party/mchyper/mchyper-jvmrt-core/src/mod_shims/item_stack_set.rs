//! ItemStackLinkedSet has insertion order and a strategy specific to this
//! factory. Keep its elements and identity in the same loader as other sets.
use super::*;
use crate::mod_shims::collections::alloc_hash_set;
use crate::mod_shims::item_stack::item_count;

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) stack_sets: std::collections::HashSet<i32>,
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    reg(
        loader,
        state,
        count,
        "net/minecraft/world/item/ItemStackLinkedSet",
        "createTypeAndComponentsSet",
        "()Ljava/util/Set;",
        |state, rt, _| {
            let mut st = lock(state);
            let set = alloc_hash_set(rt, &mut st, Vec::new());
            st.item_stack_set.stack_sets.insert(set.as_ref().unwrap().0);
            Ok(Some(set))
        },
    );
}

pub(super) fn same_stack(rt: &McRuntime, st: &ShimState, a: ObjHandle, b: ObjHandle) -> bool {
    if a == b {
        return true;
    }
    let (Some(left), Some(right)) = (st.item_stack.item_ids.get(&a.0), st.item_stack.item_ids.get(&b.0)) else {
        return false;
    };
    // getItem() maps every empty stack to AIR; empty stacks ignore components.
    if item_count(rt, st, a) == 0 || item_count(rt, st, b) == 0 {
        return item_count(rt, st, a) == 0 && item_count(rt, st, b) == 0;
    }
    if left != right {
        return false;
    }
    let lhs = st.item_stack.item_components.get(&a.0);
    let rhs = st.item_stack.item_components.get(&b.0);
    lhs.map_or(0, HashMap::len) == rhs.map_or(0, HashMap::len)
        && lhs.into_iter().flatten().all(|(k, v)| {
            rhs.and_then(|m| m.get(k))
                .is_some_and(|other| values_equal(rt, st, *v, *other))
        })
}

pub(super) fn equals(rt: &McRuntime, st: &ShimState, set: ObjHandle, a: JValue, b: JValue) -> bool {
    if !st.item_stack_set.stack_sets.contains(&set.0) {
        return values_equal(rt, st, a, b);
    }
    match (a, b) {
        (JValue::Null, JValue::Null) => true,
        (JValue::Ref(a), JValue::Ref(b)) => same_stack(rt, st, a, b),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::super::{lock as lock_state, register_default_mod_shims_with_state};
    use crate::mod_shims::item_stack::alloc_item_stack_with;
    use super::*;
    use crate::classloader::ModClassLoader;
    use crate::mc_thunks::McRuntime;

    fn jstr(rt: &mut McRuntime, text: &str) -> JValue {
        JValue::Ref(rt.heap.alloc_string(text.to_owned()))
    }

    fn call(
        loader: &mut ModClassLoader,
        rt: &mut McRuntime,
        owner: &str,
        name: &str,
        desc: &str,
        args: &[JValue],
    ) -> Option<JValue> {
        loader
            .invoke_static(owner, name, desc, args, rt)
            .unwrap_or_else(|e| panic!("{owner}.{name}{desc}: {e}"))
    }

    fn call_int(
        loader: &mut ModClassLoader,
        rt: &mut McRuntime,
        owner: &str,
        name: &str,
        desc: &str,
        args: &[JValue],
    ) -> i32 {
        match call(loader, rt, owner, name, desc, args) {
            Some(JValue::I32(v)) => v,
            other => panic!("{owner}.{name}{desc} -> {other:?}"),
        }
    }

    fn make_stack(
        rt: &mut McRuntime,
        state: &Arc<Mutex<ShimState>>,
        item: JValue,
        count: i32,
    ) -> JValue {
        let mut st = lock_state(state);
        alloc_item_stack_with(rt, &mut st, item, count)
    }

    fn set_component(
        _rt: &mut McRuntime,
        state: &Arc<Mutex<ShimState>>,
        stack: JValue,
        key: &str,
        value: JValue,
    ) {
        let handle = stack.as_ref().expect("stack handle");
        let mut st = lock_state(state);
        st.item_stack.item_components
            .entry(handle.0)
            .or_default()
            .insert(key.to_owned(), value);
    }

    #[test]
    fn type_and_components_set_contract() {
        let mut loader = ModClassLoader::new();
        let (_count, state) = register_default_mod_shims_with_state(&mut loader);
        let mut rt = McRuntime::new();

        let diamond = jstr(&mut rt, "minecraft:diamond");
        let apple = jstr(&mut rt, "minecraft:apple");

        let set_a = call(
            &mut loader,
            &mut rt,
            "net/minecraft/world/item/ItemStackLinkedSet",
            "createTypeAndComponentsSet",
            "()Ljava/util/Set;",
            &[],
        )
        .expect("set a");
        let set_b = call(
            &mut loader,
            &mut rt,
            "net/minecraft/world/item/ItemStackLinkedSet",
            "createTypeAndComponentsSet",
            "()Ljava/util/Set;",
            &[],
        )
        .expect("set b");

        // Independent callers / empty set.
        assert_eq!(
            call_int(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "size",
                "()I",
                &[set_a]
            ),
            0
        );
        assert_eq!(
            call_int(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "isEmpty",
                "()Z",
                &[set_a]
            ),
            1
        );
        assert_eq!(
            call_int(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "size",
                "()I",
                &[set_b]
            ),
            0
        );

        let d1 = make_stack(&mut rt, &state, diamond, 1);
        let d2 = make_stack(&mut rt, &state, diamond, 64); // changed count, same type/components
        let d3 = make_stack(&mut rt, &state, diamond, 2);
        let a1 = make_stack(&mut rt, &state, apple, 1);

        // Add + repeated item (same type+components, different count/object).
        assert_eq!(
            call_int(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "add",
                "(Ljava/lang/Object;)Z",
                &[set_a, d1]
            ),
            1
        );
        assert_eq!(
            call_int(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "add",
                "(Ljava/lang/Object;)Z",
                &[set_a, d2]
            ),
            0
        );
        assert_eq!(
            call_int(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "size",
                "()I",
                &[set_a]
            ),
            1
        );
        assert_eq!(
            call_int(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "contains",
                "(Ljava/lang/Object;)Z",
                &[set_a, d3]
            ),
            1
        );

        // Different item type.
        assert_eq!(
            call_int(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "contains",
                "(Ljava/lang/Object;)Z",
                &[set_a, a1]
            ),
            0
        );
        assert_eq!(
            call_int(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "add",
                "(Ljava/lang/Object;)Z",
                &[set_a, a1]
            ),
            1
        );
        assert_eq!(
            call_int(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "size",
                "()I",
                &[set_a]
            ),
            2
        );

        // Ordering preserved (diamond first, apple second).
        let it = call(
            &mut loader,
            &mut rt,
            "java/util/Set",
            "iterator",
            "()Ljava/util/Iterator;",
            &[set_a],
        )
        .expect("iter");
        let first = call(
            &mut loader,
            &mut rt,
            "java/util/Iterator",
            "next",
            "()Ljava/lang/Object;",
            &[it],
        )
        .expect("first");
        let second = call(
            &mut loader,
            &mut rt,
            "java/util/Iterator",
            "next",
            "()Ljava/lang/Object;",
            &[it],
        )
        .expect("second");
        assert_eq!(first, d1);
        assert_eq!(second, a1);

        // Independent set is unaffected.
        assert_eq!(
            call_int(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "contains",
                "(Ljava/lang/Object;)Z",
                &[set_b, d1]
            ),
            0
        );
        assert_eq!(
            call_int(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "add",
                "(Ljava/lang/Object;)Z",
                &[set_b, d2]
            ),
            1
        );
        assert_eq!(
            call_int(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "size",
                "()I",
                &[set_b]
            ),
            1
        );

        // Removal.
        assert_eq!(
            call_int(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "remove",
                "(Ljava/lang/Object;)Z",
                &[set_a, d3]
            ),
            1
        );
        assert_eq!(
            call_int(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "contains",
                "(Ljava/lang/Object;)Z",
                &[set_a, d1]
            ),
            0
        );
        assert_eq!(
            call_int(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "size",
                "()I",
                &[set_a]
            ),
            1
        );

        // Changed components => different key.
        let enchanted = make_stack(&mut rt, &state, diamond, 1);
        set_component(
            &mut rt,
            &state,
            enchanted,
            "minecraft:enchantments",
            JValue::I32(7),
        );
        let plain = make_stack(&mut rt, &state, diamond, 1);
        assert_eq!(
            call_int(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "add",
                "(Ljava/lang/Object;)Z",
                &[set_b, enchanted]
            ),
            1
        ); // different components
        assert_eq!(
            call_int(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "contains",
                "(Ljava/lang/Object;)Z",
                &[set_b, plain]
            ),
            1
        ); // same type+components as d2
        assert_eq!(
            call_int(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "add",
                "(Ljava/lang/Object;)Z",
                &[set_b, plain]
            ),
            0
        ); // repeated type+components
        assert_eq!(
            call_int(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "size",
                "()I",
                &[set_b]
            ),
            2
        ); // d2 + enchanted

        // Invalid controls: null and empty-vs-non-empty mismatch.
        assert_eq!(
            call_int(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "contains",
                "(Ljava/lang/Object;)Z",
                &[set_b, JValue::Null]
            ),
            0
        );
        assert_eq!(
            call_int(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "remove",
                "(Ljava/lang/Object;)Z",
                &[set_b, JValue::Null]
            ),
            0
        );
        let empty_diamond = make_stack(&mut rt, &state, diamond, 0);
        assert_eq!(
            call_int(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "contains",
                "(Ljava/lang/Object;)Z",
                &[set_b, empty_diamond]
            ),
            0
        );
        assert_eq!(
            call_int(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "add",
                "(Ljava/lang/Object;)Z",
                &[set_b, empty_diamond]
            ),
            1
        );
        assert_eq!(
            call_int(
                &mut loader,
                &mut rt,
                "java/util/Set",
                "contains",
                "(Ljava/lang/Object;)Z",
                &[set_b, plain]
            ),
            1
        ); // non-empty still present

        // Numeric handles can recur in another runtime. An ordinary set
        // with the same handle still uses ordinary object identity.
        let mut ordinary = ShimState::default();
        let set_handle = set_a.as_ref().unwrap();
        ordinary.collections.sets.insert(set_handle.0, vec![d1]);
        assert!(!equals(&rt, &ordinary, set_handle, d1, d2));
        assert!(equals(&rt, &lock_state(&state), set_handle, d1, d2));
    }
}
