//! Run the installed block's factory and save callback against the selected state.

use super::*;
use mchyper_core::BlockPos;

const BLOCK_ENTITY: &str = "net/minecraft/world/level/block/entity/BlockEntity";
const ENTITY_BLOCK: &str = "net/minecraft/world/level/block/EntityBlock";
const POS: &str = "net/minecraft/core/BlockPos";
const COMPOUND: &str = "net/minecraft/nbt/CompoundTag";
const REGISTRY_ACCESS: &str = "net/minecraft/core/RegistryAccess";

/// Owned NBT data returned across the runtime boundary.
#[derive(Debug)]
pub enum SavedTag {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<i8>),
    String(String),
    List(Vec<SavedTag>),
    Compound(Vec<(String, SavedTag)>),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

fn snapshot(state: &ShimState, value: JValue, depth: usize) -> Result<SavedTag, ClassLoadError> {
    if depth > 512 {
        return Err("block entity NBT exceeds the nesting limit"
            .to_owned()
            .into());
    }
    let tag = value
        .as_ref()
        .and_then(|h| state.nbt_tags.get(&h.0))
        .ok_or_else(|| "block entity NBT contains an unbacked tag".to_owned())?;
    Ok(match tag {
        NbtTag::End => return Err("Block entity NBT contains an End tag".to_owned().into()),
        NbtTag::Byte(v) => SavedTag::Byte(*v),
        NbtTag::Short(v) => SavedTag::Short(*v),
        NbtTag::Int(v) => SavedTag::Int(*v),
        NbtTag::Long(v) => SavedTag::Long(*v),
        NbtTag::Float(v) => SavedTag::Float(*v),
        NbtTag::Double(v) => SavedTag::Double(*v),
        NbtTag::ByteArray(v) => SavedTag::ByteArray(v.clone()),
        NbtTag::String(v) => SavedTag::String(v.clone()),
        NbtTag::List(items) => SavedTag::List(
            items
                .iter()
                .map(|v| snapshot(state, *v, depth + 1))
                .collect::<Result<_, _>>()?,
        ),
        NbtTag::Compound(entries) => {
            let mut entries: Vec<_> = entries.iter().collect();
            entries.sort_unstable_by_key(|(key, _)| *key);
            SavedTag::Compound(
                entries
                    .into_iter()
                    .map(|(key, value)| Ok((key.clone(), snapshot(state, *value, depth + 1)?)))
                    .collect::<Result<_, ClassLoadError>>()?,
            )
        }
        NbtTag::IntArray(v) => SavedTag::IntArray(v.clone()),
        NbtTag::LongArray(v) => SavedTag::LongArray(v.clone()),
    })
}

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
            st.builtins
                .get("minecraft:block_entity_type")
                .and_then(|value| value.as_ref())
                .and_then(|registry| st.registries.get(&registry.0))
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
        let SavedTag::Compound(mut contents) = snapshot(&lock(&self.state), JValue::Ref(tag), 0)?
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
