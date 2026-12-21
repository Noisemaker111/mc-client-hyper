//! Shims standing in for NeoForge fluids, energy, item handlers and capabilities.

use super::*;
use crate::mod_shims::components::alloc_component;
use crate::mod_shims::item_stack::{alloc_item_stack_with, empty_item_stack, item_identity, item_stack_copy, set_item_count};

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) item_handlers: HashMap<i32, Vec<JValue>>,
    pub(super) fluid_stacks: HashMap<i32, (JValue, i32)>,
    pub(super) fluid_handlers: HashMap<i32, Vec<(JValue, i32, i32)>>,
    pub(super) energy: HashMap<i32, EnergyData>,
}

#[derive(Clone, Default)]
pub(super) struct EnergyData {
    pub(super) energy: i32,
    pub(super) capacity: i32,
    pub(super) max_receive: i32,
    pub(super) max_extract: i32,
    pub(super) can_receive: bool,
    pub(super) can_extract: bool,
}

pub(super) fn action_name(state: &Arc<Mutex<ShimState>>, handle: Option<ObjHandle>) -> String {
    let Some(handle) = handle else {
        return String::new();
    };
    let st = lock(state);
    if let Some((name, _)) = st.objects.enums.get(&handle.0) {
        return name.clone();
    }
    st.object_props
        .get(&handle.0)
        .and_then(|props| props.get("enum_name"))
        .and_then(|value| value.as_ref())
        .map(|h| h.0.to_string())
        .unwrap_or_default()
}

pub(super) fn handler_slot_limit(_slot: i32) -> i32 {
    64
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {

    // ---- Shim Pack #3: IItemHandler / ItemStackHandler ----
    for owner in [
        "net/neoforged/neoforge/items/IItemHandler",
        "net/neoforged/neoforge/items/IItemHandlerModifiable",
        "net/neoforged/neoforge/items/ItemStackHandler",
    ] {
        reg(loader, state, count, owner, "<init>", "()V", |state, rt, args| {
            let handle = recv_handle(args)?;
            let mut st = lock(state);
            let empty = empty_item_stack(rt, &mut st);
            st.fluids.item_handlers.insert(handle.0, vec![empty; 9]);
            Ok(None)
        });
        reg(loader, state, count, owner, "<init>", "(I)V", |state, rt, args| {
            let handle = recv_handle(args)?;
            let size = i32_arg(args, 1)?.max(0) as usize;
            let mut st = lock(state);
            let empty = empty_item_stack(rt, &mut st);
            st.fluids.item_handlers.insert(handle.0, vec![empty; size]);
            Ok(None)
        });
        reg(loader, state, count, owner, "<init>", "(Lnet/minecraft/core/NonNullList;)V", |state, rt, args| {
            let handle = recv_handle(args)?;
            let source = args.get(1).and_then(|v| v.as_ref()).ok_or_else(|| "ItemStackHandler nonnull list missing".to_owned())?;
            let mut slots = lock(state).collections.lists.get(&source.0).cloned().unwrap_or_default();
            let empty = {
                let mut st = lock(state);
                empty_item_stack(rt, &mut st)
            };
            if slots.is_empty() {
                slots = vec![empty; 9];
            }
            lock(state).fluids.item_handlers.insert(handle.0, slots);
            Ok(None)
        });
        reg(loader, state, count, owner, "getSlots", "()I", |state, _, args| {
            let handle = recv_handle(args)?;
            let slots = lock(state).fluids.item_handlers.get(&handle.0).map_or(0, Vec::len);
            Ok(Some(JValue::I32(slots as i32)))
        });
        reg(loader, state, count, owner, "getSlotLimit", "(I)I", |state, _, args| {
            let handle = recv_handle(args)?;
            let slot = i32_arg(args, 1)?;
            let limit = if slot >= 0 && lock(state).fluids.item_handlers.get(&handle.0).is_some_and(|slots| (slot as usize) < slots.len()) {
                handler_slot_limit(slot)
            } else {
                0
            };
            Ok(Some(JValue::I32(limit)))
        });
        reg(loader, state, count, owner, "getStackInSlot", "(I)Lnet/minecraft/world/item/ItemStack;", |state, _rt, args| {
            let handle = recv_handle(args)?;
            let slot = i32_arg(args, 1)?;
            if slot < 0 {
                return Err("getStackInSlot negative slot".to_owned());
            }
            let st = lock(state);
            let stack = st.fluids.item_handlers.get(&handle.0).and_then(|slots| slots.get(slot as usize).copied());
            Ok(Some(stack.unwrap_or(JValue::Null)))
        });
        reg(loader, state, count, owner, "setStackInSlot", "(ILnet/minecraft/world/item/ItemStack;)V", |state, _, args| {
            let handle = recv_handle(args)?;
            let slot = i32_arg(args, 1)?;
            let stack = args.get(2).copied().unwrap_or(JValue::Null);
            let mut st = lock(state);
            let slots = st.fluids.item_handlers.get_mut(&handle.0).ok_or_else(|| "setStackInSlot on non-handler".to_owned())?;
            if slot < 0 || slot as usize >= slots.len() {
                return Err(format!("setStackInSlot slot {slot} out of bounds"));
            }
            slots[slot as usize] = stack;
            Ok(None)
        });
        reg(loader, state, count, owner, "isItemValid", "(ILnet/minecraft/world/item/ItemStack;)Z", |state, rt, args| {
            let handle = recv_handle(args)?;
            let slot = i32_arg(args, 1)?;
            let stack = args.get(2).copied().unwrap_or(JValue::Null);
            let st = lock(state);
            let in_range = st.fluids.item_handlers.get(&handle.0).is_some_and(|slots| slot >= 0 && (slot as usize) < slots.len());
            let non_empty = stack.as_ref().is_some_and(|h| st.item_stack.item_stacks.get(&h.0).copied().unwrap_or(0) > 0);
            let _ = rt;
            Ok(Some(JValue::I32(i32::from(in_range && non_empty))))
        });
        reg(loader, state, count, owner, "insertItem", "(ILnet/minecraft/world/item/ItemStack;Z)Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let slot = i32_arg(args, 1)?;
            let incoming = args.get(2).copied().unwrap_or(JValue::Null);
            let simulate = i32_arg(args, 3)? != 0;
            let incoming_handle = incoming.as_ref().ok_or_else(|| "insertItem stack missing".to_owned())?;
            let mut st = lock(state);
            let incoming_count = st.item_stack.item_stacks.get(&incoming_handle.0).copied().unwrap_or(0);
            if incoming_count <= 0 {
                let empty = empty_item_stack(rt, &mut st);
                return Ok(Some(empty));
            }
            let incoming_item = st.item_stack.item_ids.get(&incoming_handle.0).copied().unwrap_or(JValue::Null);
            let slots = st.fluids.item_handlers.get(&handle.0).cloned().ok_or_else(|| "insertItem on non-handler".to_owned())?;
            if slot < 0 || slot as usize >= slots.len() {
                return Err(format!("insertItem slot {slot} out of bounds"));
            }
            let existing = slots[slot as usize];
            let existing_handle = existing.as_ref();
            let existing_count = existing_handle.and_then(|h| st.item_stack.item_stacks.get(&h.0).copied()).unwrap_or(0);
            let existing_item = existing_handle.and_then(|h| st.item_stack.item_ids.get(&h.0).copied()).unwrap_or(JValue::Null);
            if existing_count > 0 && item_identity(rt, &st, existing_item) != item_identity(rt, &st, incoming_item) {
                let remainder = item_stack_copy(rt, &mut st, incoming_handle);
                return Ok(Some(remainder));
            }
            let limit = handler_slot_limit(slot);
            let capacity = (limit - existing_count).max(0);
            let moved = incoming_count.min(capacity);
            let remainder_count = incoming_count - moved;
            if !simulate && moved > 0 {
                if existing_count > 0 {
                    if let Some(existing_handle) = existing_handle {
                        set_item_count(rt, &mut st, existing_handle, existing_count + moved);
                    }
                } else {
                    let replacement = alloc_item_stack_with(rt, &mut st, incoming_item, moved);
                    if let Some(slots) = st.fluids.item_handlers.get_mut(&handle.0) {
                        slots[slot as usize] = replacement;
                    }
                }
                set_item_count(rt, &mut st, incoming_handle, remainder_count);
            }
            let remainder = item_stack_copy(rt, &mut st, incoming_handle);
            if let Some(rem_handle) = remainder.as_ref() {
                set_item_count(rt, &mut st, rem_handle, remainder_count);
            }
            Ok(Some(remainder))
        });
        reg(loader, state, count, owner, "extractItem", "(IIZ)Lnet/minecraft/world/item/ItemStack;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let slot = i32_arg(args, 1)?;
            let amount = i32_arg(args, 2)?;
            let simulate = i32_arg(args, 3)? != 0;
            let mut st = lock(state);
            let slots = st.fluids.item_handlers.get(&handle.0).cloned().ok_or_else(|| "extractItem on non-handler".to_owned())?;
            if slot < 0 || slot as usize >= slots.len() {
                return Err(format!("extractItem slot {slot} out of bounds"));
            }
            let Some(existing) = slots[slot as usize].as_ref() else {
                let empty = empty_item_stack(rt, &mut st);
                return Ok(Some(empty));
            };
            let existing_count = st.item_stack.item_stacks.get(&existing.0).copied().unwrap_or(0);
            let extracted = existing_count.min(amount.max(0));
            if extracted <= 0 {
                let empty = empty_item_stack(rt, &mut st);
                return Ok(Some(empty));
            }
            let extracted_stack = item_stack_copy(rt, &mut st, existing);
            if let Some(extracted_handle) = extracted_stack.as_ref() {
                set_item_count(rt, &mut st, extracted_handle, extracted);
            }
            if !simulate {
                let remaining = existing_count - extracted;
                set_item_count(rt, &mut st, existing, remaining);
                if remaining == 0 {
                    let empty = empty_item_stack(rt, &mut st);
                    if let Some(slots) = st.fluids.item_handlers.get_mut(&handle.0) {
                        slots[slot as usize] = empty;
                    }
                }
            }
            Ok(Some(extracted_stack))
        });
    }
    // ---- Pack #4: NeoForge fluids / energy / capabilities / network / config / events ----
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "<init>", "(Lnet/minecraft/world/level/material/Fluid;I)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let fluid = args.get(1).copied().unwrap_or(JValue::Null);
        let amount = i32_arg(args, 2)?.max(0);
        lock(state).fluids.fluid_stacks.insert(handle.0, (fluid, amount));
        Ok(None)
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "<init>", "(Lnet/minecraft/world/level/material/Fluid;ILnet/minecraft/core/component/DataComponentPatch;)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let fluid = args.get(1).copied().unwrap_or(JValue::Null);
        let amount = i32_arg(args, 2)?.max(0);
        let patch = args.get(3).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        st.fluids.fluid_stacks.insert(handle.0, (fluid, amount));
        st.object_props.entry(handle.0).or_default().insert("components_patch".to_owned(), patch);
        Ok(None)
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "getFluid", "()Lnet/minecraft/world/level/material/Fluid;", |state, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(lock(state).fluids.fluid_stacks.get(&handle.0).map_or(JValue::Null, |fs| fs.0)))
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "getAmount", "()I", |state, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(JValue::I32(lock(state).fluids.fluid_stacks.get(&handle.0).map_or(0, |fs| fs.1))))
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "setAmount", "(I)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let amount = i32_arg(args, 1)?.max(0);
        if let Some(fs) = lock(state).fluids.fluid_stacks.get_mut(&handle.0) { fs.1 = amount; }
        Ok(None)
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "isEmpty", "()Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let empty = lock(state).fluids.fluid_stacks.get(&handle.0).is_none_or(|fs| fs.1 <= 0 || is_null_value(fs.0));
        Ok(Some(JValue::I32(i32::from(empty))))
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "copy", "()Lnet/neoforged/neoforge/fluids/FluidStack;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let (fluid, amount) = lock(state).fluids.fluid_stacks.get(&handle.0).copied().unwrap_or((JValue::Null, 0));
        let out = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
        let mut st = lock(state);
        st.fluids.fluid_stacks.insert(out.0, (fluid, amount));
        let patch = st.object_props.get(&handle.0).and_then(|p| p.get("components_patch")).copied();
        if let Some(patch) = patch { st.object_props.entry(out.0).or_default().insert("components_patch".to_owned(), patch); }
        Ok(Some(JValue::Ref(out)))
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "grow", "(I)Lnet/neoforged/neoforge/fluids/FluidStack;", |state, _, args| {
        let handle = recv_handle(args)?;
        let delta = i32_arg(args, 1)?;
        if let Some(fs) = lock(state).fluids.fluid_stacks.get_mut(&handle.0) { fs.1 = (fs.1 + delta).max(0); }
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "shrink", "(I)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let delta = i32_arg(args, 1)?;
        if let Some(fs) = lock(state).fluids.fluid_stacks.get_mut(&handle.0) { fs.1 = (fs.1 - delta).max(0); }
        Ok(None)
    });
    for (method, desc) in [
        ("is", "(Lnet/minecraft/world/level/material/Fluid;)Z"),
        ("is", "(Lnet/minecraft/tags/TagKey;)Z"),
    ] {
        reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", method, desc, move |state, _, args| {
            let handle = recv_handle(args)?;
            let other = args.get(1).copied().unwrap_or(JValue::Null);
            let st = lock(state);
            let fluid = st.fluids.fluid_stacks.get(&handle.0).map_or(JValue::Null, |fs| fs.0);
            let matches = if desc.contains("TagKey") {
                false
            } else {
                other.as_ref().is_some_and(|h| fluid.as_ref() == Some(h))
            };
            Ok(Some(JValue::I32(i32::from(matches))))
        });
    }
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "isSameFluid", "(Lnet/neoforged/neoforge/fluids/FluidStack;)Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let other = args.get(1).and_then(|v| v.as_ref());
        let st = lock(state);
        let lhs = st.fluids.fluid_stacks.get(&handle.0).map(|fs| fs.0);
        let rhs = other.and_then(|h| st.fluids.fluid_stacks.get(&h.0).map(|fs| fs.0));
        Ok(Some(JValue::I32(i32::from(lhs.is_some() && lhs == rhs))))
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "isSameFluidSameComponents", "(Lnet/neoforged/neoforge/fluids/FluidStack;Lnet/neoforged/neoforge/fluids/FluidStack;)Z", |state, _, args| {
        let lhs = args.first().and_then(|v| v.as_ref());
        let rhs = args.get(1).and_then(|v| v.as_ref());
        let st = lock(state);
        let same = lhs.and_then(|h| st.fluids.fluid_stacks.get(&h.0).map(|fs| fs.0)) == rhs.and_then(|h| st.fluids.fluid_stacks.get(&h.0).map(|fs| fs.0));
        Ok(Some(JValue::I32(i32::from(same && lhs.is_some()))))
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "getComponentsPatch", "()Lnet/minecraft/core/component/DataComponentPatch;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let existing = object_prop_get(&lock(state), handle, "components_patch");
        if !is_null_value(existing) { return Ok(Some(existing)); }
        let patch = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let mut st = lock(state);
        st.collections.maps.insert(patch.0, HashMap::new());
        st.object_props.entry(handle.0).or_default().insert("components_patch".to_owned(), JValue::Ref(patch));
        Ok(Some(JValue::Ref(patch)))
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "getHoverName", "()Lnet/minecraft/network/chat/Component;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let fluid = lock(state).fluids.fluid_stacks.get(&handle.0).map_or(JValue::Null, |fs| fs.0);
        let mut st = lock(state);
        Ok(Some(alloc_component(rt, format!("fluid#{}", fluid.as_ref().map_or(0, |h| h.0)), &mut st)))
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "equals", "(Ljava/lang/Object;)Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let other = args.get(1).and_then(|v| v.as_ref());
        let st = lock(state);
        let lhs = st.fluids.fluid_stacks.get(&handle.0).map(|fs| (fs.0, fs.1));
        let rhs = other.and_then(|h| st.fluids.fluid_stacks.get(&h.0).map(|fs| (fs.0, fs.1)));
        Ok(Some(JValue::I32(i32::from(lhs.is_some() && lhs == rhs))))
    });
    // Fluid handler / FluidTank
    for owner in [
        "net/neoforged/neoforge/fluids/FluidTank",
        "net/neoforged/neoforge/fluids/capability/IFluidHandler",
    ] {
        reg(loader, state, count, owner, "<init>", "(I)V", |state, rt, args| {
            let handle = recv_handle(args)?;
            let capacity = i32_arg(args, 1)?.max(0);
            let fluid = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
            lock(state).fluids.fluid_stacks.insert(fluid.0, (JValue::Null, 0));
            lock(state).fluids.fluid_handlers.insert(handle.0, vec![(JValue::Ref(fluid), 0, capacity)]);
            Ok(None)
        });
        reg(loader, state, count, owner, "getTanks", "()I", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(JValue::I32(lock(state).fluids.fluid_handlers.get(&handle.0).map_or(0, |t| t.len() as i32))))
        });
        reg(loader, state, count, owner, "getFluidInTank", "(I)Lnet/neoforged/neoforge/fluids/FluidStack;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let index = i32_arg(args, 1)?.max(0) as usize;
            let tank = lock(state).fluids.fluid_handlers.get(&handle.0).and_then(|t| t.get(index)).cloned();
            let Some((fluid_stack_handle, amount, _capacity)) = tank else {
                let mut st = lock(state);
                let out = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
                st.fluids.fluid_stacks.insert(out.0, (JValue::Null, 0));
                return Ok(Some(JValue::Ref(out)));
            };
            let fluid = fluid_stack_handle.as_ref().and_then(|h| lock(state).fluids.fluid_stacks.get(&h.0).map(|fs| fs.0)).unwrap_or(JValue::Null);
            let out = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
            lock(state).fluids.fluid_stacks.insert(out.0, (fluid, amount));
            Ok(Some(JValue::Ref(out)))
        });
        reg(loader, state, count, owner, "getTankCapacity", "(I)I", |state, _, args| {
            let handle = recv_handle(args)?;
            let index = i32_arg(args, 1)?.max(0) as usize;
            Ok(Some(JValue::I32(lock(state).fluids.fluid_handlers.get(&handle.0).and_then(|t| t.get(index)).map_or(0, |t| t.2))))
        });
        reg_ctx(loader, state, count, owner, "fill", "(Lnet/neoforged/neoforge/fluids/FluidStack;Lnet/neoforged/neoforge/fluids/capability/IFluidHandler$FluidAction;)I", |_, state, rt, args| {
            let handle = recv_handle(args)?;
            let stack = args.get(1).and_then(|v| v.as_ref());
            let action = args.get(2).and_then(|v| v.as_ref());
            let (incoming_fluid, incoming_amount) = stack.and_then(|h| lock(state).fluids.fluid_stacks.get(&h.0).copied()).unwrap_or((JValue::Null, 0));
            let simulate = action_name(state, action).contains("SIMULATE");
            let (mut tanks, fluids) = {
                let st = lock(state);
                let tanks = st.fluids.fluid_handlers.get(&handle.0).cloned().unwrap_or_default();
                (tanks, st.fluids.fluid_stacks.clone())
            };
            if tanks.is_empty() {
                let fluid_stack = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
                let mut st = lock(state);
                st.fluids.fluid_stacks.insert(fluid_stack.0, (JValue::Null, 0));
                tanks.push((JValue::Ref(fluid_stack), 0, 0));
            }
            let mut accepted = 0_i32;
            for (fluid_handle, amount, capacity) in tanks.iter_mut() {
                let fluid = fluid_handle.as_ref().and_then(|h| fluids.get(&h.0).map(|fs| fs.0)).unwrap_or(JValue::Null);
                let matches = (is_null_value(fluid) || fluid.as_ref() == incoming_fluid.as_ref()) && *amount < *capacity;
                if matches {
                    accepted = incoming_amount.max(0).min((*capacity - *amount).max(0));
                    if !simulate && accepted > 0 {
                        *amount += accepted;
                        if let Some(h) = fluid_handle.as_ref()
                            && let Some(fs) = fluids.get(&h.0) {
                                let _ = fs;
                            }
                    }
                    break;
                }
            }
            let mut st = lock(state);
            if !simulate && accepted > 0 {
                for (index, (fluid_handle, amount, _capacity)) in tanks.iter().enumerate() {
                    if let Some(h) = fluid_handle.as_ref()
                        && let Some(fs) = st.fluids.fluid_stacks.get_mut(&h.0)
                            && (fs.1 != *amount || *amount > 0) {
                                fs.0 = incoming_fluid;
                                fs.1 = *amount;
                            }
                    let _ = index;
                }
            }
            st.fluids.fluid_handlers.insert(handle.0, tanks);
            Ok(Some(JValue::I32(accepted)))
        });
        reg_ctx(loader, state, count, owner, "drain", "(Lnet/neoforged/neoforge/fluids/FluidStack;Lnet/neoforged/neoforge/fluids/capability/IFluidHandler$FluidAction;)Lnet/neoforged/neoforge/fluids/FluidStack;", |_, state, rt, args| {
            let handle = recv_handle(args)?;
            let requested = args.get(1).and_then(|v| v.as_ref()).and_then(|h| lock(state).fluids.fluid_stacks.get(&h.0).map(|fs| fs.1)).unwrap_or(0);
            let action = args.get(2).and_then(|v| v.as_ref());
            let simulate = action_name(state, action).contains("SIMULATE");
            let mut drained = (JValue::Null, 0);
            {
                let mut st = lock(state);
                let mut tanks = st.fluids.fluid_handlers.get(&handle.0).cloned().unwrap_or_default();
                if let Some((fluid_handle, amount, _capacity)) = tanks.first_mut() {
                    let take = requested.max(0).min(*amount);
                    let fluid = fluid_handle.as_ref().and_then(|h| st.fluids.fluid_stacks.get(&h.0).map(|fs| fs.0)).unwrap_or(JValue::Null);
                    if !simulate {
                        *amount -= take;
                        if let Some(h) = fluid_handle.as_ref()
                            && let Some(fs) = st.fluids.fluid_stacks.get_mut(&h.0) { fs.1 = *amount; }
                    }
                    drained = (fluid, take);
                }
                st.fluids.fluid_handlers.insert(handle.0, tanks);
            }
            let out = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
            lock(state).fluids.fluid_stacks.insert(out.0, drained);
            Ok(Some(JValue::Ref(out)))
        });
        reg_ctx(loader, state, count, owner, "drain", "(ILnet/neoforged/neoforge/fluids/capability/IFluidHandler$FluidAction;)Lnet/neoforged/neoforge/fluids/FluidStack;", |_, state, rt, args| {
            let handle = recv_handle(args)?;
            let requested = i32_arg(args, 1)?.max(0);
            let action = args.get(2).and_then(|v| v.as_ref());
            let simulate = action_name(state, action).contains("SIMULATE");
            let mut drained = (JValue::Null, 0);
            {
                let mut st = lock(state);
                let mut tanks = st.fluids.fluid_handlers.get(&handle.0).cloned().unwrap_or_default();
                if let Some((fluid_handle, amount, _capacity)) = tanks.first_mut() {
                    let take = requested.min(*amount);
                    let fluid = fluid_handle.as_ref().and_then(|h| st.fluids.fluid_stacks.get(&h.0).map(|fs| fs.0)).unwrap_or(JValue::Null);
                    if !simulate {
                        *amount -= take;
                        if let Some(h) = fluid_handle.as_ref()
                            && let Some(fs) = st.fluids.fluid_stacks.get_mut(&h.0) { fs.1 = *amount; }
                    }
                    drained = (fluid, take);
                }
                st.fluids.fluid_handlers.insert(handle.0, tanks);
            }
            let out = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
            lock(state).fluids.fluid_stacks.insert(out.0, drained);
            Ok(Some(JValue::Ref(out)))
        });
        reg(loader, state, count, owner, "isFluidValid", "(ILnet/neoforged/neoforge/fluids/FluidStack;)Z", |_, _, _| Ok(Some(JValue::I32(1))));
    }
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidActionResult", "success", "(Lnet/minecraft/world/item/ItemStack;)Lnet/neoforged/neoforge/fluids/FluidActionResult;", |state, rt, args| {
        let result = args.first().copied().unwrap_or(JValue::Null);
        let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
        let mut st = lock(state);
        let props = st.object_props.entry(handle.0).or_default();
        props.insert("success".to_owned(), JValue::I32(1));
        props.insert("result".to_owned(), result);
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidActionResult", "isSuccess", "()Z", |state, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(JValue::I32(i32::from(object_prop_int(&lock(state), handle, "success", 0) != 0))))
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidActionResult", "getResult", "()Lnet/minecraft/world/item/ItemStack;", |state, _, args| {
        let handle = recv_handle(args)?;
        Ok(Some(object_prop_get(&lock(state), handle, "result")))
    });
    // EnergyStorage / IEnergyStorage
    for owner in [
        "net/neoforged/neoforge/energy/EnergyStorage",
        "net/neoforged/neoforge/energy/IEnergyStorage",
    ] {
        for (desc, arity) in [("(I)V", 1_usize), ("(II)V", 2), ("(III)V", 3), ("(IIII)V", 4)] {
            reg(loader, state, count, owner, "<init>", desc, move |state, _, args| {
                let handle = recv_handle(args)?;
                let capacity = i32_arg(args, 1)?.max(0);
                let max_receive = if arity >= 2 { i32_arg(args, 2)? } else { capacity };
                let max_extract = if arity >= 3 { i32_arg(args, 3)? } else { capacity };
                let energy = if arity >= 4 { i32_arg(args, 4)? } else { 0 };
                let mut st = lock(state);
                st.fluids.energy.insert(handle.0, EnergyData {
                    energy: energy.min(capacity),
                    capacity,
                    max_receive,
                    max_extract,
                    can_receive: true,
                    can_extract: true,
                });
                Ok(None)
            });
        }
        reg(loader, state, count, owner, "receiveEnergy", "(IZ)I", |state, _, args| {
            let handle = recv_handle(args)?;
            let amount = i32_arg(args, 1)?.max(0);
            let simulate = bool_arg(args, 2);
            let mut st = lock(state);
            let data = st.fluids.energy.entry(handle.0).or_default();
            let accepted = if data.can_receive { amount.min(data.max_receive.min((data.capacity - data.energy).max(0))).max(0) } else { 0 };
            if !simulate { data.energy += accepted; }
            Ok(Some(JValue::I32(accepted)))
        });
        reg(loader, state, count, owner, "extractEnergy", "(IZ)I", |state, _, args| {
            let handle = recv_handle(args)?;
            let amount = i32_arg(args, 1)?.max(0);
            let simulate = bool_arg(args, 2);
            let mut st = lock(state);
            let data = st.fluids.energy.entry(handle.0).or_default();
            let extracted = if data.can_extract { amount.min(data.max_extract).min(data.energy).max(0) } else { 0 };
            if !simulate { data.energy -= extracted; }
            Ok(Some(JValue::I32(extracted)))
        });
        reg(loader, state, count, owner, "getEnergyStored", "()I", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(JValue::I32(lock(state).fluids.energy.get(&handle.0).map_or(0, |e| e.energy))))
        });
        reg(loader, state, count, owner, "getMaxEnergyStored", "()I", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(JValue::I32(lock(state).fluids.energy.get(&handle.0).map_or(0, |e| e.capacity))))
        });
        reg(loader, state, count, owner, "canExtract", "()Z", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(JValue::I32(i32::from(lock(state).fluids.energy.get(&handle.0).is_some_and(|e| e.can_extract)))))
        });
        reg(loader, state, count, owner, "canReceive", "()Z", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(JValue::I32(i32::from(lock(state).fluids.energy.get(&handle.0).is_some_and(|e| e.can_receive)))))
        });
    }
    reg(loader, state, count, "net/neoforged/neoforge/energy/EnergyStorage", "setEnergy", "(I)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let value = i32_arg(args, 1)?;
        if let Some(data) = lock(state).fluids.energy.get_mut(&handle.0) {
            data.energy = value.clamp(0, data.capacity);
        }
        Ok(None)
    });
    // Capabilities
    for (owner, capability_kind) in [
        ("net/neoforged/neoforge/capabilities/BlockCapability", "block"),
        ("net/neoforged/neoforge/capabilities/ItemCapability", "item"),
    ] {
        reg(loader, state, count, owner, "createSided", "(Lnet/minecraft/resources/ResourceLocation;Ljava/lang/Class;)Lnet/neoforged/neoforge/capabilities/BlockCapability;", move |state, rt, args| {
            let location = args.first().copied().unwrap_or(JValue::Null);
            let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
            let mut st = lock(state);
            let props = st.object_props.entry(handle.0).or_default();
            props.insert("location".to_owned(), location);
            props.insert("kind".to_owned(), JValue::Ref(rt.heap.alloc_string(capability_kind.to_owned())));
            Ok(Some(JValue::Ref(handle)))
        });
    }
    for owner in [
        "net/neoforged/neoforge/capabilities/RegisterCapabilitiesEvent",
        "net/neoforged/bus/api/Event",
        "net/neoforged/fml/event/config/ModConfigEvent$Loading",
        "net/neoforged/fml/event/config/ModConfigEvent$Reloading",
    ] {
        if owner.ends_with("Loading") || owner.ends_with("Reloading") {
            reg(loader, state, count, owner, "getConfig", "()Lnet/neoforged/fml/config/ModConfig;", |state, _, args| {
                let handle = recv_handle(args)?;
                let existing = object_prop_get(&lock(state), handle, "config");
                if !is_null_value(existing) { return Ok(Some(existing)); }
                Ok(Some(JValue::Null))
            });
        }
    }
    loader.register_static_field_factory("net/neoforged/neoforge/capabilities/Capabilities$ItemHandler", "BLOCK", "Lnet/neoforged/neoforge/capabilities/ItemCapability;", {
        let captured = state.clone();
        Arc::new(move |rt| {
            let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
            lock(&captured).object_props.entry(handle.0).or_default().insert("kind".to_owned(), JValue::Ref(rt.heap.alloc_string("item_handler:block".to_owned())));
            JValue::Ref(handle)
        })
    });
    loader.register_static_field_factory("net/neoforged/neoforge/capabilities/Capabilities$FluidHandler", "BLOCK", "Lnet/neoforged/neoforge/capabilities/BlockCapability;", {
        let captured = state.clone();
        Arc::new(move |rt| {
            let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
            lock(&captured).object_props.entry(handle.0).or_default().insert("kind".to_owned(), JValue::Ref(rt.heap.alloc_string("fluid_handler:block".to_owned())));
            JValue::Ref(handle)
        })
    });
    loader.register_static_field_factory("net/neoforged/neoforge/capabilities/Capabilities$EnergyStorage", "BLOCK", "Lnet/neoforged/neoforge/capabilities/BlockCapability;", {
        let captured = state.clone();
        Arc::new(move |rt| {
            let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
            lock(&captured).object_props.entry(handle.0).or_default().insert("kind".to_owned(), JValue::Ref(rt.heap.alloc_string("energy:block".to_owned())));
            JValue::Ref(handle)
        })
    });
    for (owner, fields) in [
        ("net/neoforged/neoforge/capabilities/Capabilities$ItemHandler", &["ITEM", "ENTITY"][..]),
        ("net/neoforged/neoforge/capabilities/Capabilities$FluidHandler", &["ITEM", "ENTITY"][..]),
        ("net/neoforged/neoforge/capabilities/Capabilities$EnergyStorage", &["ITEM", "ENTITY"][..]),
    ] {
        for field in fields {
            let captured = state.clone();
            let field_owned = (*field).to_owned();
            let owner_kind = owner.rsplit('$').next().unwrap_or("capability").to_owned();
            loader.register_static_field_factory(owner, field, "Lnet/neoforged/neoforge/capabilities/BlockCapability;", Arc::new(move |rt| {
                let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
                lock(&captured).object_props.entry(handle.0).or_default().insert("kind".to_owned(), JValue::Ref(rt.heap.alloc_string(format!("{owner_kind}:{field_owned}"))));
                JValue::Ref(handle)
            }));
        }
    }

    // ---- Pack #4: key static fields for NeoForge/MC enums & fluid stacks ----
    loader.register_static_field_factory(
        "net/neoforged/neoforge/fluids/FluidStack",
        "EMPTY",
        "Lnet/neoforged/neoforge/fluids/FluidStack;",
        Arc::new({
            let captured = state.clone();
            move |rt| {
                let handle = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
                lock(&captured).fluids.fluid_stacks.insert(handle.0, (JValue::Null, 0));
                JValue::Ref(handle)
            }
        }),
    );
    for fluid_name in ["WATER", "LAVA", "EMPTY", "FLOWING_WATER", "FLOWING_LAVA"] {
        let captured = state.clone();
        let name_owned = fluid_name.to_owned();
        loader.register_static_field_factory("net/minecraft/world/level/material/Fluids", fluid_name, "Lnet/minecraft/world/level/material/Fluid;", Arc::new(move |rt| {
            let handle = rt.heap.alloc_instance(SHIM_CLASS_FLUID, 0);
            lock(&captured).object_props.entry(handle.0).or_default().insert("fluid_name".to_owned(), JValue::Ref(rt.heap.alloc_string(name_owned.clone())));
            JValue::Ref(handle)
        }));
    }
    // Fluid tank templates + fluid stack residuals
    for owner in [
        "net/neoforged/neoforge/fluids/capability/templates/FluidTank",
        "net/neoforged/neoforge/fluids/FluidTank",
    ] {
        reg(loader, state, count, owner, "<init>", "(I)V", |state, rt, args| {
            let handle = recv_handle(args)?;
            let capacity = i32_arg(args, 1)?.max(0);
            let fluid_handle = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
            let mut st = lock(state);
            st.fluids.fluid_stacks.insert(fluid_handle.0, (JValue::Null, 0));
            st.fluids.fluid_handlers.insert(handle.0, vec![(JValue::Ref(fluid_handle), 0, capacity)]);
            Ok(None)
        });
        reg(loader, state, count, owner, "<init>", "(ILjava/util/function/Predicate;)V", |state, rt, args| {
            let handle = recv_handle(args)?;
            let capacity = i32_arg(args, 1)?.max(0);
            let predicate = args.get(2).copied().unwrap_or(JValue::Null);
            let fluid_handle = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
            let mut st = lock(state);
            st.fluids.fluid_stacks.insert(fluid_handle.0, (JValue::Null, 0));
            st.fluids.fluid_handlers.insert(handle.0, vec![(JValue::Ref(fluid_handle), 0, capacity)]);
            st.object_props.entry(handle.0).or_default().insert("validator".to_owned(), predicate);
            Ok(None)
        });
        reg(loader, state, count, owner, "getCapacity", "()I", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(JValue::I32(lock(state).fluids.fluid_handlers.get(&handle.0).and_then(|t| t.first()).map_or(0, |t| t.2))))
        });
        reg(loader, state, count, owner, "getFluid", "()Lnet/neoforged/neoforge/fluids/FluidStack;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let tank = lock(state).fluids.fluid_handlers.get(&handle.0).and_then(|t| t.first()).cloned();
            let (fluid_handle, amount) = tank.map_or((None, 0), |(fh, amount, _)| (fh.as_ref(), amount));
            let fluid = fluid_handle.and_then(|h| lock(state).fluids.fluid_stacks.get(&h.0).map(|fs| fs.0)).unwrap_or(JValue::Null);
            let out = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
            lock(state).fluids.fluid_stacks.insert(out.0, (fluid, amount));
            Ok(Some(JValue::Ref(out)))
        });
        reg(loader, state, count, owner, "getFluidAmount", "()I", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(JValue::I32(lock(state).fluids.fluid_handlers.get(&handle.0).and_then(|t| t.first()).map_or(0, |t| t.1))))
        });
        reg_ctx(loader, state, count, owner, "fill", "(Lnet/neoforged/neoforge/fluids/FluidStack;Lnet/neoforged/neoforge/fluids/capability/IFluidHandler$FluidAction;)I", |_, state, _rt, args| {
            let handle = recv_handle(args)?;
            let incoming_fluid = args.get(1).and_then(|v| v.as_ref()).and_then(|h| lock(state).fluids.fluid_stacks.get(&h.0).map(|fs| fs.0)).unwrap_or(JValue::Null);
            let incoming_amount = args.get(1).and_then(|v| v.as_ref()).and_then(|h| lock(state).fluids.fluid_stacks.get(&h.0).map(|fs| fs.1)).unwrap_or(0);
            let simulate = action_name(state, args.get(2).and_then(|v| v.as_ref())).contains("SIMULATE");
            let mut st = lock(state);
            let (capacity, current, tank_fluid) = {
                let tanks = st.fluids.fluid_handlers.entry(handle.0).or_default();
                let first = tanks.first().cloned();
                first.map_or((0, 0, None), |(fh, amount, cap)| (cap, amount, fh.as_ref()))
            };
            let accepted = incoming_amount.max(0).min((capacity - current).max(0));
            if !simulate && accepted > 0 {
                if let Some(tanks) = st.fluids.fluid_handlers.get_mut(&handle.0)
                    && let Some(tank) = tanks.first_mut() {
                        tank.1 += accepted;
                    }
                if let Some(h) = tank_fluid
                    && let Some(fs) = st.fluids.fluid_stacks.get_mut(&h.0) { fs.0 = incoming_fluid; fs.1 = current + accepted; }
            }
            Ok(Some(JValue::I32(accepted)))
        });
        for drain_desc in [
            "(ILnet/neoforged/neoforge/fluids/capability/IFluidHandler$FluidAction;)Lnet/neoforged/neoforge/fluids/FluidStack;",
            "(Lnet/neoforged/neoforge/fluids/FluidStack;Lnet/neoforged/neoforge/fluids/capability/IFluidHandler$FluidAction;)Lnet/neoforged/neoforge/fluids/FluidStack;",
        ] {
            reg_ctx(loader, state, count, owner, "drain", drain_desc, |_, state, rt, args| {
                let handle = recv_handle(args)?;
                let requested = if drain_desc.starts_with("(I") {
                    i32_arg(args, 1)?.max(0)
                } else {
                    args.get(1).and_then(|v| v.as_ref()).and_then(|h| lock(state).fluids.fluid_stacks.get(&h.0).map(|fs| fs.1)).unwrap_or(0)
                };
                let simulate = action_name(state, args.get(2).and_then(|v| v.as_ref())).contains("SIMULATE");
                let mut st = lock(state);
                let mut drained = (JValue::Null, 0);
                let tank_info = {
                    let tanks = st.fluids.fluid_handlers.entry(handle.0).or_default();
                    tanks.first().cloned()
                };
                if let Some((fh, amount, _)) = tank_info {
                    let take = requested.min(amount);
                    let fluid = fh.as_ref().and_then(|h| st.fluids.fluid_stacks.get(&h.0).map(|fs| fs.0)).unwrap_or(JValue::Null);
                    if !simulate {
                        if let Some(tanks) = st.fluids.fluid_handlers.get_mut(&handle.0)
                            && let Some(tank) = tanks.first_mut() {
                                tank.1 -= take;
                            }
                        if let Some(h) = fh.as_ref()
                            && let Some(fs) = st.fluids.fluid_stacks.get_mut(&h.0) { fs.1 = amount - take; }
                    }
                    drained = (fluid, take);
                }
                let out = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
                st.fluids.fluid_stacks.insert(out.0, drained);
                Ok(Some(JValue::Ref(out)))
            });
        }
        for (method, desc) in [
            ("getFluidInTank", "(I)Lnet/neoforged/neoforge/fluids/FluidStack;"),
            ("getTankCapacity", "(I)I"),
        ] {
            reg(loader, state, count, owner, method, desc, move |state, rt, args| {
                let handle = recv_handle(args)?;
                let index = i32_arg(args, 1)?.max(0) as usize;
                let tank = lock(state).fluids.fluid_handlers.get(&handle.0).and_then(|t| t.get(index)).cloned();
                if method == "getTankCapacity" {
                    return Ok(Some(JValue::I32(tank.map_or(0, |t| t.2))));
                }
                let (fluid_handle, amount) = tank.map_or((None, 0), |(fh, amount, _)| (fh.as_ref(), amount));
                let fluid = fluid_handle.and_then(|h| lock(state).fluids.fluid_stacks.get(&h.0).map(|fs| fs.0)).unwrap_or(JValue::Null);
                let out = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
                lock(state).fluids.fluid_stacks.insert(out.0, (fluid, amount));
                Ok(Some(JValue::Ref(out)))
            });
        }
    }
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "applyComponents", "(Lnet/minecraft/core/component/DataComponentPatch;)V", |state, _, args| {
        let handle = recv_handle(args)?;
        let patch = args.get(1).copied().unwrap_or(JValue::Null);
        lock(state).object_props.entry(handle.0).or_default().insert("components_patch".to_owned(), patch);
        Ok(None)
    });
    reg(loader, state, count, "net/neoforged/neoforge/fluids/FluidStack", "copyWithAmount", "(I)Lnet/neoforged/neoforge/fluids/FluidStack;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let fluid = lock(state).fluids.fluid_stacks.get(&handle.0).map_or(JValue::Null, |fs| fs.0);
        let amount = i32_arg(args, 1)?.max(0);
        let out = rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0);
        lock(state).fluids.fluid_stacks.insert(out.0, (fluid, amount));
        Ok(Some(JValue::Ref(out)))
    });
}

#[cfg(test)]
mod tests;
