use super::*;
use crate::mod_shims::test_support::*;
use crate::classloader::ModClassLoader;
use crate::heap::CLASS_ITEM_STACK;
use crate::mc_thunks::McRuntime;

fn const_supplier_bytes() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let value_field = cp.fieldref("demo/ConstSupplier", "VALUE", "Ljava/lang/Object;");
    let str_comp = cp.string("comp");
    let clinit = cat(&[
        ldc_code(str_comp),
        ref_code(0xB3, value_field),
        vec![0xB1],
    ]);
    let get = cat(&[ref_code(0xB2, value_field), vec![0xB0]]);
    build_class(
        &mut cp,
        "demo/ConstSupplier",
        "java/lang/Object",
        vec![FieldSpec {
            access: 0x0009,
            name: "VALUE",
            descriptor: "Ljava/lang/Object;",
        }],
        vec![
            MethodSpec {
                access: 0x0008,
                name: "<clinit>",
                descriptor: "()V",
                max_stack: 1,
                max_locals: 0,
                code: clinit,
            },
            MethodSpec {
                access: 0x0001,
                name: "get",
                descriptor: "()Ljava/lang/Object;",
                max_stack: 1,
                max_locals: 1,
                code: get,
            },
        ],
        Vec::new(),
    )
}

#[test]
fn nonnull_list_is_stateful() {
    let mut loader = ModClassLoader::new();
    register_default_mod_shims(&mut loader);
    let mut rt = McRuntime::new();
    let initial = jstr(&mut rt, "seed");
    let list = call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/core/NonNullList",
        "withSize",
        "(ILjava/lang/Object;)Lnet/minecraft/core/NonNullList;",
        &[JValue::I32(3), initial],
    )
    .expect("withSize");
    let handle = list.as_ref().expect("list handle");
    assert_eq!(
        call_shim(&mut loader, &mut rt, "net/minecraft/core/NonNullList", "size", "()I", &[list]),
        Some(JValue::I32(3))
    );
    let replacement = jstr(&mut rt, "replaced");
    let old = call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/core/NonNullList",
        "set",
        "(ILjava/lang/Object;)Ljava/lang/Object;",
        &[list, JValue::I32(1), replacement],
    );
    assert_eq!(str_value(&rt, old), "seed");
    let fetched = call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/core/NonNullList",
        "get",
        "(I)Ljava/lang/Object;",
        &[list, JValue::I32(1)],
    );
    assert_eq!(str_value(&rt, fetched), "replaced");
    let extra = jstr(&mut rt, "extra");
    call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/core/NonNullList",
        "add",
        "(Ljava/lang/Object;)Z",
        &[list, extra],
    );
    let stream = call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/core/NonNullList",
        "stream",
        "()Ljava/util/stream/Stream;",
        &[list],
    )
    .expect("stream");
    let count = call_shim(
        &mut loader,
        &mut rt,
        "java/util/stream/Stream",
        "count",
        "()J",
        &[stream],
    );
    assert_eq!(count, Some(JValue::I64(4)));
    call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/core/NonNullList",
        "clear",
        "()V",
        &[list],
    );
    assert_eq!(
        call_shim(&mut loader, &mut rt, "net/minecraft/core/NonNullList", "isEmpty", "()Z", &[list]),
        Some(JValue::I32(1))
    );
    let _ = handle;
}

#[test]
fn item_stack_components_and_copy_are_independent() {
    let mut loader = ModClassLoader::new();
    register_default_mod_shims(&mut loader);
    let mut rt = McRuntime::new();
    let item = jstr(&mut rt, "demo:item");
    let stack_handle = rt.heap.alloc_instance(CLASS_ITEM_STACK, 2);
    let stack = JValue::Ref(stack_handle);
    call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/world/item/ItemStack",
        "<init>",
        "(Lnet/minecraft/world/item/Item;I)V",
        &[stack, item, JValue::I32(2)],
    );
    assert_eq!(
        call_shim(&mut loader, &mut rt, "net/minecraft/world/item/ItemStack", "getCount", "()I", &[stack]),
        Some(JValue::I32(2))
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/item/ItemStack",
            "getItem",
            "()Lnet/minecraft/world/item/Item;",
            &[stack],
        ),
        Some(item)
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/item/ItemStack",
            "is",
            "(Lnet/minecraft/world/item/Item;)Z",
            &[stack, item],
        ),
        Some(JValue::I32(1))
    );
    let component = loader
        .resolve_static_field_shim(
            "net/minecraft/core/component/DataComponents",
            "CUSTOM_NAME",
            "Lnet/minecraft/core/component/DataComponentType;",
            &mut rt,
        )
        .expect("DataComponents.CUSTOM_NAME");
    let name_value = jstr(&mut rt, "Name");
    call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/world/item/ItemStack",
        "set",
        "(Lnet/minecraft/core/component/DataComponentType;Ljava/lang/Object;)Ljava/lang/Object;",
        &[stack, component, name_value],
    );
    let copy = call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/world/item/ItemStack",
        "copy",
        "()Lnet/minecraft/world/item/ItemStack;",
        &[stack],
    )
    .expect("copy");
    let changed_value = jstr(&mut rt, "Changed");
    call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/world/item/ItemStack",
        "set",
        "(Lnet/minecraft/core/component/DataComponentType;Ljava/lang/Object;)Ljava/lang/Object;",
        &[stack, component, changed_value],
    );
    let copy_value = call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/world/item/ItemStack",
        "get",
        "(Lnet/minecraft/core/component/DataComponentType;)Ljava/lang/Object;",
        &[copy, component],
    );
    assert_eq!(str_value(&rt, copy_value), "Name");
    let original_value = call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/world/item/ItemStack",
        "get",
        "(Lnet/minecraft/core/component/DataComponentType;)Ljava/lang/Object;",
        &[stack, component],
    );
    assert_eq!(str_value(&rt, original_value), "Changed");
    // Supplier overload routes through a real loaded Supplier class.
    loader
        .define_class_bytes(&const_supplier_bytes())
        .expect("define demo/ConstSupplier");
    let supplier = JValue::Ref(
        loader
            .new_instance("demo/ConstSupplier", &mut rt)
            .expect("new ConstSupplier"),
    );
    let from_supplier = jstr(&mut rt, "FromSupplier");
    call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/world/item/ItemStack",
        "set",
        "(Ljava/util/function/Supplier;Ljava/lang/Object;)Ljava/lang/Object;",
        &[stack, supplier, from_supplier],
    );
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "net/minecraft/world/item/ItemStack",
            "has",
            "(Ljava/util/function/Supplier;)Z",
            &[stack, supplier],
        ),
        Some(JValue::I32(1))
    );
    let via_supplier = call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/world/item/ItemStack",
        "get",
        "(Ljava/util/function/Supplier;)Ljava/lang/Object;",
        &[stack, supplier],
    );
    assert_eq!(str_value(&rt, via_supplier), "FromSupplier");
    call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/world/item/ItemStack",
        "grow",
        "(I)V",
        &[stack, JValue::I32(3)],
    );
    call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/world/item/ItemStack",
        "shrink",
        "(I)V",
        &[stack, JValue::I32(1)],
    );
    assert_eq!(
        call_shim(&mut loader, &mut rt, "net/minecraft/world/item/ItemStack", "getCount", "()I", &[stack]),
        Some(JValue::I32(4))
    );
}
