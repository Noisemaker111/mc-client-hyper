//! Move NBT across the host boundary through Minecraft's own tag classes.
//!
//! Tags inside the runtime are real `net/minecraft/nbt` objects running their
//! original bytecode. The host builds them with the stock factories
//! (`IntTag.valueOf`, `new CompoundTag()` + `put`, ...) and reads them back
//! through the stock accessors (`Tag.getId`, `getAsInt`, `getAllKeys`, ...).

use super::*;

const TAG: &str = "net/minecraft/nbt/Tag";
const COMPOUND: &str = "net/minecraft/nbt/CompoundTag";
const LIST: &str = "net/minecraft/nbt/ListTag";
/// Stock NBT nesting limit: `net/minecraft/nbt/NbtAccounter.create` and
/// `net/minecraft/nbt/NbtAccounter.unlimitedHeap` both pass `sipush 512` as
/// `maxDepth`, and `net/minecraft/nbt/NbtAccounter.pushDepth` throws past it.
const MAX_DEPTH: usize = 512; // net/minecraft/nbt/NbtAccounter.create

/// Owned NBT data on the host side of the runtime boundary.
#[derive(Clone, Debug, PartialEq)]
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

fn returned(value: Option<JValue>, what: &str) -> Result<JValue, ClassLoadError> {
    value.ok_or_else(|| format!("{what} returned no value").into())
}

fn returned_ref(value: Option<JValue>, what: &str) -> Result<ObjHandle, ClassLoadError> {
    returned(value, what)?
        .as_ref()
        .filter(|handle| !handle.is_null())
        .ok_or_else(|| format!("{what} returned null").into())
}

fn returned_int(value: Option<JValue>, what: &str) -> Result<i32, ClassLoadError> {
    returned(value, what)?
        .as_i32()
        .ok_or_else(|| format!("{what} returned a non-int").into())
}

fn returned_long(value: Option<JValue>, what: &str) -> Result<i64, ClassLoadError> {
    returned(value, what)?
        .as_i64()
        .ok_or_else(|| format!("{what} returned a non-long").into())
}

fn returned_f64(value: Option<JValue>, what: &str) -> Result<f64, ClassLoadError> {
    returned(value, what)?
        .as_f64()
        .ok_or_else(|| format!("{what} returned a non-float").into())
}

fn primitive_array(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    descriptor: &str,
    values: Vec<JValue>,
) -> Result<JValue, ClassLoadError> {
    Ok(JValue::Ref(loader.new_primitive_array(rt, descriptor, &values)?))
}

fn read_array(rt: &McRuntime, array: ObjHandle) -> Result<Vec<JValue>, ClassLoadError> {
    let len = array_len_of(rt, array).ok_or_else(|| "NBT array accessor returned a non-array".to_owned())?;
    (0..len)
        .map(|index| {
            array_elem_of(rt, array, index)
                .ok_or_else(|| format!("NBT array element {index} is unreadable").into())
        })
        .collect()
}

/// Build a real Minecraft tag object from host data.
pub fn java_tag(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    tag: &SavedTag,
) -> Result<JValue, ClassLoadError> {
    let value_of = |loader: &mut ModClassLoader, rt: &mut McRuntime, owner: &str, desc: &str, arg: JValue| {
        loader
            .invoke_static(owner, "valueOf", desc, &[arg], rt)
            .and_then(|value| returned(value, &format!("{owner}.valueOf")))
    };
    let construct = |loader: &mut ModClassLoader, rt: &mut McRuntime, owner: &str, desc: &str, args: &[JValue]| {
        let handle = loader.new_instance(owner, rt)?;
        loader.invoke_constructor(handle, owner, desc, args, rt)?;
        Ok::<_, ClassLoadError>(JValue::Ref(handle))
    };
    Ok(match tag {
        SavedTag::Byte(v) => value_of(loader, rt, "net/minecraft/nbt/ByteTag", "(B)Lnet/minecraft/nbt/ByteTag;", JValue::I32(i32::from(*v)))?,
        SavedTag::Short(v) => value_of(loader, rt, "net/minecraft/nbt/ShortTag", "(S)Lnet/minecraft/nbt/ShortTag;", JValue::I32(i32::from(*v)))?,
        SavedTag::Int(v) => value_of(loader, rt, "net/minecraft/nbt/IntTag", "(I)Lnet/minecraft/nbt/IntTag;", JValue::I32(*v))?,
        SavedTag::Long(v) => value_of(loader, rt, "net/minecraft/nbt/LongTag", "(J)Lnet/minecraft/nbt/LongTag;", JValue::I64(*v))?,
        SavedTag::Float(v) => value_of(loader, rt, "net/minecraft/nbt/FloatTag", "(F)Lnet/minecraft/nbt/FloatTag;", JValue::F64(f64::from(*v)))?,
        SavedTag::Double(v) => value_of(loader, rt, "net/minecraft/nbt/DoubleTag", "(D)Lnet/minecraft/nbt/DoubleTag;", JValue::F64(*v))?,
        SavedTag::String(v) => {
            let text = JValue::Ref(rt.heap.alloc_string(v.clone()));
            value_of(loader, rt, "net/minecraft/nbt/StringTag", "(Ljava/lang/String;)Lnet/minecraft/nbt/StringTag;", text)?
        }
        SavedTag::ByteArray(v) => {
            let array = primitive_array(loader, rt, "[B", v.iter().map(|b| JValue::I32(i32::from(*b))).collect())?;
            construct(loader, rt, "net/minecraft/nbt/ByteArrayTag", "([B)V", &[array])?
        }
        SavedTag::IntArray(v) => {
            let array = primitive_array(loader, rt, "[I", v.iter().map(|i| JValue::I32(*i)).collect())?;
            construct(loader, rt, "net/minecraft/nbt/IntArrayTag", "([I)V", &[array])?
        }
        SavedTag::LongArray(v) => {
            let array = primitive_array(loader, rt, "[J", v.iter().map(|l| JValue::I64(*l)).collect())?;
            construct(loader, rt, "net/minecraft/nbt/LongArrayTag", "([J)V", &[array])?
        }
        SavedTag::List(items) => {
            let list = construct(loader, rt, LIST, "()V", &[])?;
            let handle = list.as_ref().expect("constructed list");
            for item in items {
                let child = java_tag(loader, rt, item)?;
                loader.invoke_virtual(handle, "add", "(Ljava/lang/Object;)Z", &[child], rt)?;
            }
            list
        }
        SavedTag::Compound(entries) => {
            let compound = construct(loader, rt, COMPOUND, "()V", &[])?;
            let handle = compound.as_ref().expect("constructed compound");
            for (key, value) in entries {
                let child = java_tag(loader, rt, value)?;
                let key = JValue::Ref(rt.heap.alloc_string(key.clone()));
                loader.invoke_virtual(
                    handle,
                    "put",
                    "(Ljava/lang/String;Lnet/minecraft/nbt/Tag;)Lnet/minecraft/nbt/Tag;",
                    &[key, child],
                    rt,
                )?;
            }
            compound
        }
    })
}

/// Read a real Minecraft tag object into host data. Compound keys come back
/// sorted so host output is deterministic.
pub fn saved_tag(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    value: JValue,
) -> Result<SavedTag, ClassLoadError> {
    read_tag(loader, rt, value, 0)
}

fn read_tag(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    value: JValue,
    depth: usize,
) -> Result<SavedTag, ClassLoadError> {
    if depth > MAX_DEPTH {
        return Err("NBT exceeds the nesting limit".to_owned().into());
    }
    let handle = value
        .as_ref()
        .filter(|handle| !handle.is_null())
        .ok_or_else(|| "NBT value is null".to_owned())?;
    let class = loader
        .class_name_of_handle(handle, rt)
        .ok_or_else(|| "NBT value has no class".to_owned())?;
    if !loader.is_assignable_from(TAG, &class) {
        return Err(format!("{class} is not a net/minecraft/nbt/Tag").into());
    }
    let id = returned_int(loader.invoke_virtual(handle, "getId", "()B", &[], rt)?, "Tag.getId")?;
    let call = |loader: &mut ModClassLoader, rt: &mut McRuntime, name: &str, desc: &str| {
        loader.invoke_virtual(handle, name, desc, &[], rt)
    };
    Ok(match id {
        1 => SavedTag::Byte(returned_int(call(loader, rt, "getAsByte", "()B")?, "getAsByte")? as i8),
        2 => SavedTag::Short(returned_int(call(loader, rt, "getAsShort", "()S")?, "getAsShort")? as i16),
        3 => SavedTag::Int(returned_int(call(loader, rt, "getAsInt", "()I")?, "getAsInt")?),
        4 => SavedTag::Long(returned_long(call(loader, rt, "getAsLong", "()J")?, "getAsLong")?),
        5 => SavedTag::Float(returned_f64(call(loader, rt, "getAsFloat", "()F")?, "getAsFloat")? as f32),
        6 => SavedTag::Double(returned_f64(call(loader, rt, "getAsDouble", "()D")?, "getAsDouble")?),
        7 => {
            let array = returned_ref(call(loader, rt, "getAsByteArray", "()[B")?, "getAsByteArray")?;
            let values = read_array(rt, array)?;
            SavedTag::ByteArray(values.into_iter().map(|v| v.as_i32().map(|b| b as i8).ok_or_else(|| "byte[] element is not an int".to_owned())).collect::<Result<_, _>>()?)
        }
        8 => {
            let text = returned(call(loader, rt, "getAsString", "()Ljava/lang/String;")?, "getAsString")?;
            SavedTag::String(heap_string(rt, text).ok_or_else(|| "StringTag.getAsString returned a non-string".to_owned())?)
        }
        9 => {
            let size = returned_int(call(loader, rt, "size", "()I")?, "ListTag.size")?;
            let mut items = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
            for index in 0..size {
                let item = loader.invoke_virtual(handle, "get", "(I)Lnet/minecraft/nbt/Tag;", &[JValue::I32(index)], rt)?;
                items.push(read_tag(loader, rt, returned(item, "ListTag.get")?, depth + 1)?);
            }
            SavedTag::List(items)
        }
        10 => {
            let keys = returned_ref(call(loader, rt, "getAllKeys", "()Ljava/util/Set;")?, "getAllKeys")?;
            let iterator = returned_ref(loader.invoke_virtual(keys, "iterator", "()Ljava/util/Iterator;", &[], rt)?, "Set.iterator")?;
            let mut names = Vec::new();
            while returned_int(loader.invoke_virtual(iterator, "hasNext", "()Z", &[], rt)?, "Iterator.hasNext")? != 0 {
                let key = returned(loader.invoke_virtual(iterator, "next", "()Ljava/lang/Object;", &[], rt)?, "Iterator.next")?;
                names.push(heap_string(rt, key).ok_or_else(|| "CompoundTag key is not a string".to_owned())?);
            }
            names.sort_unstable();
            let mut entries = Vec::with_capacity(names.len());
            for name in names {
                let key = JValue::Ref(rt.heap.alloc_string(name.clone()));
                let child = loader.invoke_virtual(handle, "get", "(Ljava/lang/String;)Lnet/minecraft/nbt/Tag;", &[key], rt)?;
                entries.push((name, read_tag(loader, rt, returned(child, "CompoundTag.get")?, depth + 1)?));
            }
            SavedTag::Compound(entries)
        }
        11 => {
            let array = returned_ref(call(loader, rt, "getAsIntArray", "()[I")?, "getAsIntArray")?;
            let values = read_array(rt, array)?;
            SavedTag::IntArray(values.into_iter().map(|v| v.as_i32().ok_or_else(|| "int[] element is not an int".to_owned())).collect::<Result<_, _>>()?)
        }
        12 => {
            let array = returned_ref(call(loader, rt, "getAsLongArray", "()[J")?, "getAsLongArray")?;
            let values = read_array(rt, array)?;
            SavedTag::LongArray(values.into_iter().map(|v| v.as_i64().ok_or_else(|| "long[] element is not a long".to_owned())).collect::<Result<_, _>>()?)
        }
        0 => return Err("NBT contains an End tag".to_owned().into()),
        other => return Err(format!("Tag.getId returned unknown type {other}").into()),
    })
}

/// True when `value` is a real Minecraft tag object.
pub(super) fn is_tag(loader: &mut ModClassLoader, rt: &McRuntime, value: JValue) -> bool {
    value
        .as_ref()
        .filter(|handle| !handle.is_null())
        .and_then(|handle| loader.class_name_of_handle(handle, rt))
        .is_some_and(|class| loader.is_assignable_from(TAG, &class))
}

/// `Tag.toString()` through the original `StringTagVisitor`.
pub(super) fn snbt(loader: &mut ModClassLoader, rt: &mut McRuntime, value: JValue) -> Result<String, ClassLoadError> {
    let handle = value
        .as_ref()
        .filter(|handle| !handle.is_null())
        .ok_or_else(|| "NBT value is null".to_owned())?;
    let text = returned(loader.invoke_virtual(handle, "toString", "()Ljava/lang/String;", &[], rt)?, "Tag.toString")?;
    heap_string(rt, text).ok_or_else(|| "Tag.toString returned a non-string".to_owned().into())
}

/// `TagParser.parseTag(String)` through the original parser.
pub(super) fn parse_snbt(loader: &mut ModClassLoader, rt: &mut McRuntime, text: &str) -> Result<JValue, ClassLoadError> {
    let text = JValue::Ref(rt.heap.alloc_string(text.to_owned()));
    let value = loader.invoke_static(
        "net/minecraft/nbt/TagParser",
        "parseTag",
        "(Ljava/lang/String;)Lnet/minecraft/nbt/CompoundTag;",
        &[text],
        rt,
    )?;
    returned(value, "TagParser.parseTag")
}

/// `new CompoundTag()` through the original constructor.
pub(super) fn new_compound(loader: &mut ModClassLoader, rt: &mut McRuntime) -> Result<JValue, ClassLoadError> {
    java_tag(loader, rt, &SavedTag::Compound(Vec::new()))
}
