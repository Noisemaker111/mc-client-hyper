use super::*;
use mchyper_jvmrt_core::mc_thunks::ModdedBlockStateLayout;

const BLOCK: &str = "net/minecraft/world/level/block/Block";
const ITEM: &str = "net/minecraft/world/item/Item";
const BLOCK_ITEM: &str = "net/minecraft/world/item/BlockItem";

/// Properties Horizon can project for a registered, full-cube base Block.
pub struct PlainBlock {
    pub hardness: f32,
    pub resistance: f32,
    pub friction: f32,
    pub occludes: bool,
    pub requires_tool: bool,
    pub random_ticks: bool,
    pub ignited_by_lava: bool,
    pub replaceable: bool,
}

pub struct RegisteredItem {
    pub block: Option<String>,
    pub stack_size: u8,
    pub rarity: String,
}

impl ClientMethods {
    pub fn registered_block_layouts(&mut self) -> std::collections::BTreeMap<String, ModdedBlockStateLayout> {
        self.machine().runtime.registered_block_states.clone()
    }

    pub fn plain_block(&mut self, id: &str) -> Result<PlainBlock, String> {
        let Machine { loader, runtime, host } = self.machine();
        let object = runtime.direct_blocks.iter()
            .find_map(|(&handle, name)| (name == id).then_some(ObjHandle(handle)))
            .ok_or_else(|| format!("no executed block registration for {id}"))?;
        if loader.class_name_of_handle(object, runtime).as_deref() != Some(BLOCK)
            || runtime.registered_block_states.get(id) != Some(&ModdedBlockStateLayout::default())
        {
            return Err(format!("registered block {id} has no supported runtime geometry"));
        }
        let properties = host.object_prop(object, "properties").as_ref()
            .filter(|handle| !handle.is_null())
            .ok_or_else(|| format!("registered block {id} has no properties"))?;
        let read = |key| loader.get_instance_field_by_name(properties, key, runtime)
            .unwrap_or_else(|| host.object_prop(properties, key));
        let flag = |key| match read(key) {
            JValue::I32(value) => Ok(value != 0),
            _ => Err(format!("registered block {id} lacks boolean property {key}")),
        };
        if !flag("hasCollision")? || flag("isAir")? || flag("liquid")? || flag("dynamicShape")? {
            return Err(format!("registered block {id} is outside the full-cube projection"));
        }
        let occludes = flag("canOcclude")?;
        let requires_tool = flag("requiresCorrectToolForDrops")?;
        let random_ticks = flag("isRandomlyTicking")?;
        let ignited_by_lava = flag("ignitedByLava")?;
        let replaceable = flag("replaceable")?;
        let number = |key| match read(key) {
            JValue::F64(value) if (value as f32).is_finite() => Ok(value as f32),
            _ => Err(format!("registered block {id} lacks numeric property {key}")),
        };
        Ok(PlainBlock {
            hardness: number("destroyTime")?,
            resistance: number("explosionResistance")?,
            friction: number("friction")?,
            occludes,
            requires_tool,
            random_ticks,
            ignited_by_lava,
            replaceable,
        })
    }

    pub fn registered_item(&mut self, id: &str) -> Result<RegisteredItem, String> {
        let Machine { loader, runtime, .. } = self.machine();
        let object = runtime.direct_items.get(id).copied().map(ObjHandle)
            .ok_or_else(|| format!("no executed item registration for {id}"))?;
        let class = loader.class_name_of_handle(object, runtime);
        let block = match class.as_deref() {
            Some(BLOCK_ITEM) => {
                let block = runtime.block_item_targets.get(&object.0)
                    .and_then(|handle| runtime.direct_blocks.get(handle)).cloned()
                    .ok_or_else(|| format!("registered item {id} has no registered block target"))?;
                Some(block)
            }
            Some(ITEM) => None,
            _ => return Err(format!("registered item {id} has no supported runtime representation")),
        };
        let failure = |error: ClassLoadError| format!("registered item {id}: {error}");
        let stack_size = loader.invoke_virtual(object, "getDefaultMaxStackSize", "()I", &[], runtime)
            .map_err(failure)?.and_then(JValue::as_i32)
            .ok_or_else(|| format!("registered item {id} has no maximum stack size"))?;
        let components = loader.invoke_virtual(
            object, "components", "()Lnet/minecraft/core/component/DataComponentMap;", &[], runtime,
        ).map_err(failure)?.and_then(JValue::as_ref).filter(|handle| !handle.is_null())
            .ok_or_else(|| format!("registered item {id} has no default components"))?;
        let rarity_type = loader.resolve_static_field_shim(
            "net/minecraft/core/component/DataComponents", "RARITY",
            "Lnet/minecraft/core/component/DataComponentType;", runtime,
        ).ok_or_else(|| "No registered RARITY component type".to_owned())?;
        let common = loader.resolve_static_field_shim(
            "net/minecraft/world/item/Rarity", "COMMON", "Lnet/minecraft/world/item/Rarity;", runtime,
        ).ok_or_else(|| "No COMMON rarity constant".to_owned())?;
        let rarity = loader.invoke_virtual(
            components, "getOrDefault",
            "(Lnet/minecraft/core/component/DataComponentType;Ljava/lang/Object;)Ljava/lang/Object;",
            &[rarity_type, common], runtime,
        ).map_err(failure)?.and_then(JValue::as_ref).filter(|handle| !handle.is_null())
            .ok_or_else(|| format!("registered item {id} has no rarity"))?;
        let rarity = loader.invoke_virtual(rarity, "name", "()Ljava/lang/String;", &[], runtime)
            .map_err(failure)?.and_then(JValue::as_ref).and_then(|handle| runtime.heap.java_string(handle).ok())
            .ok_or_else(|| format!("registered item {id} has no named rarity"))?.to_owned();
        Ok(RegisteredItem {
            block,
            stack_size: u8::try_from(stack_size).ok().filter(|size| *size > 0)
                .ok_or_else(|| format!("registered item {id} has invalid stack size {stack_size}"))?,
            rarity,
        })
    }
}
