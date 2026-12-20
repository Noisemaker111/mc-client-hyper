//! Block is a shim owner. Both installed NeoForge builds and the named
//! 1.21.1 class divide all six arguments by 16 before calling Shapes.box.
//! Leave validation, canonical instances and all geometry to Minecraft.
use super::*;

const BLOCK: &str = "net/minecraft/world/level/block/Block";
const SHAPES: &str = "net/minecraft/world/phys/shapes/Shapes";
const BOX: &str = "(DDDDDD)Lnet/minecraft/world/phys/shapes/VoxelShape;";

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    reg_ctx(
        loader,
        state,
        count,
        BLOCK,
        "box",
        BOX,
        |loader, _, rt, args| {
            let [
                JValue::F64(x),
                JValue::F64(y),
                JValue::F64(z),
                JValue::F64(u),
                JValue::F64(v),
                JValue::F64(w),
            ] = args
            else {
                return Err("Block.box requires six doubles".to_owned().into());
            };
            let scaled = [x, y, z, u, v, w].map(|value| JValue::F64(*value / 16.0));
            loader.invoke_static(SHAPES, "box", BOX, &scaled, rt)
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_shapes_and_forwards_all_coordinates_once() {
        let mut loader = ModClassLoader::new();
        let (mut count, state) = register_default_mod_shims_with_state(&mut loader);
        let mut rt = McRuntime::new();
        let args = [-4., 0., 2., 13., 16., 24.].map(JValue::F64);
        assert!(
            loader
                .invoke_static(BLOCK, "box", BOX, &args, &mut rt)
                .is_err()
        );
        let expected = rt
            .heap
            .alloc_instance(crate::classloader::SHIM_CLASS_VOXEL_SHAPE, 0);
        reg(
            &mut loader,
            &state,
            &mut count,
            SHAPES,
            "box",
            BOX,
            move |_, _, args| {
                assert_eq!(args, [-0.25, 0., 0.125, 0.8125, 1., 1.5].map(JValue::F64));
                Ok(Some(JValue::Ref(expected)))
            },
        );
        assert_eq!(
            loader
                .invoke_static(BLOCK, "box", BOX, &args, &mut rt)
                .unwrap(),
            Some(JValue::Ref(expected))
        );
        assert!(
            loader
                .invoke_static(BLOCK, "box", BOX, &[JValue::I32(0); 6], &mut rt)
                .is_err()
        );
    }
}
