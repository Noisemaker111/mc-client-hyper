//! Run the installed block's factory and save callback against the selected state.

use super::*;
use mchyper_core::BlockPos;

const BLOCK_ENTITY: &str = "net/minecraft/world/level/block/entity/BlockEntity";
const ENTITY_BLOCK: &str = "net/minecraft/world/level/block/EntityBlock";
const POS: &str = "net/minecraft/core/BlockPos";
const COMPOUND: &str = "net/minecraft/nbt/CompoundTag";
const REGISTRY_ACCESS: &str = "net/minecraft/core/RegistryAccess";

pub use super::nbt_bridge::SavedTag;

impl HostBoundaryProbe {
    /// Save the initial state of an EntityBlock via the registered object's
    /// factory. Registry-dependent serialization must have its own provider.
    pub fn initial_block_entity_tag(
        &self,
        loader: &mut ModClassLoader,
        rt: &mut McRuntime,
        block: ObjHandle,
        state: Option<ObjHandle>,
        pos: BlockPos,
    ) -> Result<Option<SavedTag>, ClassLoadError> {
        let class = loader
            .class_name_of_handle(block, rt)
            .ok_or_else(|| "missing registered block class".to_owned())?;
        if !loader.is_assignable_from(ENTITY_BLOCK, &class) {
            return Ok(None);
        }
        let block_state = match state {
            Some(state) => JValue::Ref(state),
            None => loader
                .invoke_virtual(
                    block,
                    "defaultBlockState",
                    "()Lnet/minecraft/world/level/block/state/BlockState;",
                    &[],
                    rt,
                )?
                .filter(|value| !is_null_value(*value))
                .ok_or_else(|| "missing default block state".to_owned())?,
        };
        let position = loader.new_instance(POS, rt)?;
        loader.invoke_constructor(
            position,
            POS,
            "(III)V",
            &[JValue::I32(pos.x), JValue::I32(pos.y), JValue::I32(pos.z)],
            rt,
        )?;
        let entity = loader.invoke_virtual(block, "newBlockEntity",
            "(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;)Lnet/minecraft/world/level/block/entity/BlockEntity;",
            &[JValue::Ref(position), block_state], rt)?
            .ok_or_else(|| "the EntityBlock factory returned no value".to_owned())?;
        if is_null_value(entity) {
            return Ok(None);
        }
        let entity = entity
            .as_ref()
            .ok_or_else(|| "the EntityBlock factory returned a non-reference".to_owned())?;
        let class = loader
            .class_name_of_handle(entity, rt)
            .ok_or_else(|| "missing block entity class".to_owned())?;
        if !loader.is_assignable_from(BLOCK_ENTITY, &class) {
            return Err("the EntityBlock factory returned an incompatible object"
                .to_owned()
                .into());
        }

        let type_handle = self
            .object_prop(entity, "block_entity_type")
            .as_ref()
            .ok_or_else(|| "block entity has no type handle".to_owned())?;
        let id = {
            let st = lock(&self.state);
            st.registries.builtins
                .get("minecraft:block_entity_type")
                .and_then(|value| value.as_ref())
                .and_then(|registry| st.registries.registries.get(&registry.0))
                .and_then(|registry| registry.by_value.get(&type_handle.0))
                .cloned()
                .ok_or_else(|| "block entity type was never registered".to_owned())?
        };
        let tag = loader.new_instance(COMPOUND, rt)?;
        loader.invoke_constructor(tag, COMPOUND, "()V", &[], rt)?;
        let registries = loader.read_platform_static(
            REGISTRY_ACCESS,
            "EMPTY",
            "Lnet/minecraft/core/RegistryAccess$Frozen;",
            rt,
        )?;
        if is_null_value(registries) {
            return Err("stock RegistryAccess.EMPTY is missing".to_owned().into());
        }
        loader.invoke_virtual(
            entity,
            "saveAdditional",
            "(Lnet/minecraft/nbt/CompoundTag;Lnet/minecraft/core/HolderLookup$Provider;)V",
            &[JValue::Ref(tag), registries],
            rt,
        )?;
        let SavedTag::Compound(mut contents) = super::nbt_bridge::saved_tag(loader, rt, JValue::Ref(tag))?
        else {
            return Err("block entity save returned a non-compound tag"
                .to_owned()
                .into());
        };
        contents.retain(|(name, _)| !matches!(name.as_str(), "id" | "x" | "y" | "z"));
        contents.extend([
            ("id".into(), SavedTag::String(id)),
            ("x".into(), SavedTag::Int(pos.x)),
            ("y".into(), SavedTag::Int(pos.y)),
            ("z".into(), SavedTag::Int(pos.z)),
        ]);
        Ok(Some(SavedTag::Compound(contents)))
    }
}
