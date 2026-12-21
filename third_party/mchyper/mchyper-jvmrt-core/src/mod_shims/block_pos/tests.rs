use super::*;
use crate::mod_shims::test_support::*;
use crate::classloader::ModClassLoader;
use crate::mc_thunks::McRuntime;

#[test]
fn blockpos_relative_uses_direction_offsets() {
    let mut loader = ModClassLoader::new();
    register_default_mod_shims(&mut loader);
    let mut rt = McRuntime::new();
    let pos = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_BLOCK_POS, 3));
    call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/core/BlockPos",
        "<init>",
        "(III)V",
        &[pos, JValue::I32(10), JValue::I32(64), JValue::I32(2)],
    );
    let north = loader
        .resolve_static_field_shim(
            "net/minecraft/core/Direction",
            "NORTH",
            "Lnet/minecraft/core/Direction;",
            &mut rt,
        )
        .expect("Direction.NORTH");
    let up = loader
        .resolve_static_field_shim(
            "net/minecraft/core/Direction",
            "UP",
            "Lnet/minecraft/core/Direction;",
            &mut rt,
        )
        .expect("Direction.UP");
    for (value, label) in [(north, "north"), (up, "up")] {
        let mut read = |method| loader.invoke_virtual(
            value.as_ref().unwrap(), method, "()Ljava/lang/String;", &[], &mut rt,
        ).unwrap();
        let name = read("getName");
        assert_eq!(read("getSerializedName"), name);
        assert_eq!(str_value(&rt, name), label);
    }
    let moved = call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/core/BlockPos",
        "relative",
        "(Lnet/minecraft/core/Direction;)Lnet/minecraft/core/BlockPos;",
        &[pos, north],
    )
    .expect("relative north");
    let moved_up = call_shim(
        &mut loader,
        &mut rt,
        "net/minecraft/core/BlockPos",
        "relative",
        "(Lnet/minecraft/core/Direction;I)Lnet/minecraft/core/BlockPos;",
        &[moved, up, JValue::I32(3)],
    )
    .expect("relative up 3");
    let mut coords = |value: JValue| -> (i32, i32, i32) {
        let get = |method: &str, loader: &mut ModClassLoader, rt: &mut McRuntime| {
            call_shim(
                loader,
                rt,
                "net/minecraft/core/BlockPos",
                method,
                "()I",
                &[value],
            )
            .and_then(|v| v.as_i32())
            .expect("coord")
        };
        (
            get("getX", &mut loader, &mut rt),
            get("getY", &mut loader, &mut rt),
            get("getZ", &mut loader, &mut rt),
        )
    };
    assert_eq!(coords(moved), (10, 64, 1));
    assert_eq!(coords(moved_up), (10, 67, 1));
}
