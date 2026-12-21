//! Shims standing in for `Minecraft` client singleton and `Util`.

use super::*;

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) minecraft_singleton: Option<JValue>,
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {

    // Util.make invokes the supplied code exactly once. Keep exceptions and
    // partial mutations visible, including those from a captured lambda.
    reg_ctx(loader, state, count, "net/minecraft/Util", "make", "(Ljava/util/function/Supplier;)Ljava/lang/Object;", |loader, _, rt, args| {
        let [supplier] = args else { return Err("Util.make requires a supplier".to_owned().into()); };
        let Some(handle) = supplier.as_ref().filter(|h| !h.is_null()) else {
            return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
        };
        loader.invoke_virtual(handle, "get", "()Ljava/lang/Object;", &[], rt)
    });
    reg_ctx(loader, state, count, "net/minecraft/Util", "make", "(Ljava/lang/Object;Ljava/util/function/Consumer;)Ljava/lang/Object;", |loader, _, rt, args| {
        let [value, consumer] = args else { return Err("Util.make requires an object and consumer".to_owned().into()); };
        if is_null_value(*consumer) {
            return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
        }
        invoke_consumer(loader, rt, *consumer, *value)?;
        Ok(Some(*value))
    });
    reg(loader, state, count, "net/minecraft/client/Minecraft", "getInstance", "()Lnet/minecraft/client/Minecraft;", |state, rt, _| {
        let mut st = lock(state);
        if st.game_singletons.minecraft_singleton.is_none() {
            st.game_singletons.minecraft_singleton = Some(JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0)));
        }
        Ok(Some(st.game_singletons.minecraft_singleton.unwrap_or(JValue::Null)))
    });
    for (method, desc) in [
        ("font", "()Lnet/minecraft/client/gui/Font;"),
        ("getModelManager", "()Lnet/minecraft/client/resources/model/ModelManager;"),
        ("getBlockEntityRenderDispatcher", "()Lnet/minecraft/client/renderer/blockentity/BlockEntityRenderDispatcher;"),
        ("getEntityRenderDispatcher", "()Lnet/minecraft/client/renderer/entity/EntityRenderDispatcher;"),
        ("getTextureManager", "()Lnet/minecraft/client/renderer/texture/TextureManager;"),
        ("getWindow", "()Lcom/mojang/blaze3d/platform/Window;"),
    ] {
        reg(loader, state, count, "net/minecraft/client/Minecraft", method, desc, move |state, rt, _| {
            let mut st = lock(state);
            if let Some(value) = st.mod_loading.minecraft_objects.get(method) {
                return Ok(Some(*value));
            }
            let value = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
            st.mod_loading.minecraft_objects.insert(method.to_owned(), value);
            Ok(Some(value))
        });
    }
}
