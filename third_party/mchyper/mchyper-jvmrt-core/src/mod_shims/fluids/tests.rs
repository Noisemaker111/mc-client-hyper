use super::*;
use crate::mod_shims::test_support::*;
use crate::classloader::ModClassLoader;
use crate::heap::CLASS_ITEM_STACK;
use crate::mc_thunks::McRuntime;

#[test]
fn item_handler_inserts_and_extracts_stacks() {
    let mut loader = ModClassLoader::new();
    register_default_mod_shims(&mut loader);
    let mut rt = McRuntime::new();
    let handler = JValue::Ref(
        rt.heap
            .alloc_instance(crate::classloader::SHIM_CLASS_INVENTORY_HANDLER, 0),
    );
    call_shim(
        &mut loader,
        &mut rt,
        "net/neoforged/neoforge/items/ItemStackHandler",
        "<init>",
        "(I)V",
        &[handler, JValue::I32(2)],
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/items/IItemHandler",
            "getSlots",
            "()I",
            &[handler],
        ),
        Some(JValue::I32(2))
    );
    let item = jstr(&mut rt, "demo:ingot");
    let incoming = JValue::Ref(rt.heap.alloc_instance(CLASS_ITEM_STACK, 2));
    call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/world/item/ItemStack",
        "<init>",
        "(Lnet/minecraft/world/item/Item;I)V",
        &[incoming, item, JValue::I32(10)],
    );
    let remainder = call_shim(
        &mut loader,
        &mut rt,
        "net/neoforged/neoforge/items/IItemHandler",
        "insertItem",
        "(ILnet/minecraft/world/item/ItemStack;Z)Lnet/minecraft/world/item/ItemStack;",
        &[handler, JValue::I32(0), incoming, JValue::I32(0)],
    )
    .expect("insertItem");
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/item/ItemStack",
            "isEmpty",
            "()Z",
            &[remainder],
        ),
        Some(JValue::I32(1))
    );
    let stored = call_shim(
        &mut loader,
        &mut rt,
        "net/neoforged/neoforge/items/IItemHandler",
        "getStackInSlot",
        "(I)Lnet/minecraft/world/item/ItemStack;",
        &[handler, JValue::I32(0)],
    )
    .expect("getStackInSlot");
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/item/ItemStack",
            "getCount",
            "()I",
            &[stored],
        ),
        Some(JValue::I32(10))
    );
    let extracted = call_shim(
        &mut loader,
        &mut rt,
        "net/neoforged/neoforge/items/IItemHandler",
        "extractItem",
        "(IIZ)Lnet/minecraft/world/item/ItemStack;",
        &[handler, JValue::I32(0), JValue::I32(4), JValue::I32(0)],
    )
    .expect("extractItem");
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/item/ItemStack",
            "getCount",
            "()I",
            &[extracted],
        ),
        Some(JValue::I32(4))
    );
    let remaining = call_shim(
        &mut loader,
        &mut rt,
        "net/neoforged/neoforge/items/IItemHandler",
        "getStackInSlot",
        "(I)Lnet/minecraft/world/item/ItemStack;",
        &[handler, JValue::I32(0)],
    )
    .expect("remaining");
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/item/ItemStack",
            "getCount",
            "()I",
            &[remaining],
        ),
        Some(JValue::I32(6))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/items/IItemHandler",
            "getSlotLimit",
            "(I)I",
            &[handler, JValue::I32(0)],
        ),
        Some(JValue::I32(64))
    );
}

#[test]
fn fluid_stack_and_energy_storage_are_stateful() {
    let mut loader = ModClassLoader::new();
    let (registered, _state) = register_default_mod_shims_with_state(&mut loader);
    assert!(registered > 1000);
    let mut rt = McRuntime::new();

    let fluid = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_FLUID, 0));
    let stack = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0));
    call_shim(
        &mut loader,
        &mut rt,
        "net/neoforged/neoforge/fluids/FluidStack",
        "<init>",
        "(Lnet/minecraft/world/level/material/Fluid;I)V",
        &[stack, fluid, JValue::I32(500)],
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/fluids/FluidStack",
            "getFluid",
            "()Lnet/minecraft/world/level/material/Fluid;",
            &[stack],
        ),
        Some(fluid)
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/fluids/FluidStack",
            "getAmount",
            "()I",
            &[stack],
        ),
        Some(JValue::I32(500))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/fluids/FluidStack",
            "isEmpty",
            "()Z",
            &[stack],
        ),
        Some(JValue::I32(0))
    );
    call_shim(
        &mut loader,
        &mut rt,
        "net/neoforged/neoforge/fluids/FluidStack",
        "setAmount",
        "(I)V",
        &[stack, JValue::I32(250)],
    );
    let grown = call_shim(
        &mut loader,
        &mut rt,
        "net/neoforged/neoforge/fluids/FluidStack",
        "grow",
        "(I)Lnet/neoforged/neoforge/fluids/FluidStack;",
        &[stack, JValue::I32(100)],
    )
    .expect("grow");
    assert_eq!(grown, stack);
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/fluids/FluidStack",
            "getAmount",
            "()I",
            &[stack],
        ),
        Some(JValue::I32(350))
    );
    call_shim(
        &mut loader,
        &mut rt,
        "net/neoforged/neoforge/fluids/FluidStack",
        "shrink",
        "(I)V",
        &[stack, JValue::I32(50)],
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/fluids/FluidStack",
            "getAmount",
            "()I",
            &[stack],
        ),
        Some(JValue::I32(300))
    );
    let copy = call_shim(
        &mut loader,
        &mut rt,
        "net/neoforged/neoforge/fluids/FluidStack",
        "copy",
        "()Lnet/neoforged/neoforge/fluids/FluidStack;",
        &[stack],
    )
    .expect("copy");
    assert_ne!(copy, stack);
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/fluids/FluidStack",
            "equals",
            "(Ljava/lang/Object;)Z",
            &[stack, copy],
        ),
        Some(JValue::I32(1))
    );
    call_shim(
        &mut loader,
        &mut rt,
        "net/neoforged/neoforge/fluids/FluidStack",
        "setAmount",
        "(I)V",
        &[copy, JValue::I32(10)],
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/fluids/FluidStack",
            "equals",
            "(Ljava/lang/Object;)Z",
            &[stack, copy],
        ),
        Some(JValue::I32(0))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/fluids/FluidStack",
            "isSameFluid",
            "(Lnet/neoforged/neoforge/fluids/FluidStack;)Z",
            &[stack, copy],
        ),
        Some(JValue::I32(1))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/fluids/FluidStack",
            "is",
            "(Lnet/minecraft/world/level/material/Fluid;)Z",
            &[stack, fluid],
        ),
        Some(JValue::I32(1))
    );
    let other_fluid = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_FLUID, 0));
    let other_stack = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_FLUID_STACK, 0));
    call_shim(
        &mut loader,
        &mut rt,
        "net/neoforged/neoforge/fluids/FluidStack",
        "<init>",
        "(Lnet/minecraft/world/level/material/Fluid;I)V",
        &[other_stack, other_fluid, JValue::I32(300)],
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/fluids/FluidStack",
            "isSameFluid",
            "(Lnet/neoforged/neoforge/fluids/FluidStack;)Z",
            &[stack, other_stack],
        ),
        Some(JValue::I32(0))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/fluids/FluidStack",
            "is",
            "(Lnet/minecraft/world/level/material/Fluid;)Z",
            &[stack, other_fluid],
        ),
        Some(JValue::I32(0))
    );

    let storage = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
    call_shim(
        &mut loader,
        &mut rt,
        "net/neoforged/neoforge/energy/EnergyStorage",
        "<init>",
        "(IIII)V",
        &[storage, JValue::I32(1000), JValue::I32(200), JValue::I32(150), JValue::I32(50)],
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/energy/EnergyStorage",
            "getEnergyStored",
            "()I",
            &[storage],
        ),
        Some(JValue::I32(50))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/energy/EnergyStorage",
            "getMaxEnergyStored",
            "()I",
            &[storage],
        ),
        Some(JValue::I32(1000))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/energy/EnergyStorage",
            "canReceive",
            "()Z",
            &[storage],
        ),
        Some(JValue::I32(1))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/energy/EnergyStorage",
            "receiveEnergy",
            "(IZ)I",
            &[storage, JValue::I32(300), JValue::I32(1)],
        ),
        Some(JValue::I32(200))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/energy/EnergyStorage",
            "getEnergyStored",
            "()I",
            &[storage],
        ),
        Some(JValue::I32(50))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/energy/EnergyStorage",
            "receiveEnergy",
            "(IZ)I",
            &[storage, JValue::I32(300), JValue::I32(0)],
        ),
        Some(JValue::I32(200))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/energy/EnergyStorage",
            "getEnergyStored",
            "()I",
            &[storage],
        ),
        Some(JValue::I32(250))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/energy/EnergyStorage",
            "extractEnergy",
            "(IZ)I",
            &[storage, JValue::I32(100), JValue::I32(1)],
        ),
        Some(JValue::I32(100))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/energy/EnergyStorage",
            "getEnergyStored",
            "()I",
            &[storage],
        ),
        Some(JValue::I32(250))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/energy/EnergyStorage",
            "extractEnergy",
            "(IZ)I",
            &[storage, JValue::I32(500), JValue::I32(0)],
        ),
        Some(JValue::I32(150))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/energy/EnergyStorage",
            "getEnergyStored",
            "()I",
            &[storage],
        ),
        Some(JValue::I32(100))
    );
    call_shim(
        &mut loader,
        &mut rt,
        "net/neoforged/neoforge/energy/EnergyStorage",
        "setEnergy",
        "(I)V",
        &[storage, JValue::I32(950)],
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/energy/EnergyStorage",
            "receiveEnergy",
            "(IZ)I",
            &[storage, JValue::I32(1000), JValue::I32(0)],
        ),
        Some(JValue::I32(50))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/energy/EnergyStorage",
            "getEnergyStored",
            "()I",
            &[storage],
        ),
        Some(JValue::I32(1000))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/energy/EnergyStorage",
            "receiveEnergy",
            "(IZ)I",
            &[storage, JValue::I32(1), JValue::I32(0)],
        ),
        Some(JValue::I32(0))
    );

    let iface = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
    call_shim(
        &mut loader,
        &mut rt,
        "net/neoforged/neoforge/energy/IEnergyStorage",
        "<init>",
        "(III)V",
        &[iface, JValue::I32(100), JValue::I32(50), JValue::I32(25)],
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/energy/IEnergyStorage",
            "getEnergyStored",
            "()I",
            &[iface],
        ),
        Some(JValue::I32(0))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/energy/IEnergyStorage",
            "receiveEnergy",
            "(IZ)I",
            &[iface, JValue::I32(60), JValue::I32(0)],
        ),
        Some(JValue::I32(50))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/energy/IEnergyStorage",
            "extractEnergy",
            "(IZ)I",
            &[iface, JValue::I32(100), JValue::I32(0)],
        ),
        Some(JValue::I32(25))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/neoforged/neoforge/energy/IEnergyStorage",
            "getEnergyStored",
            "()I",
            &[iface],
        ),
        Some(JValue::I32(25))
    );
}
