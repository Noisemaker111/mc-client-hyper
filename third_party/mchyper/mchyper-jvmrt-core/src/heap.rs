//! Pure-Rust JVM object heap: generational-free arena storage with
//! typed field slots, built-in `String` / `HashMap` / `ArrayList` /
//! `IntArray` objects, a virtual-dispatch table with superclass
//! fallback, and a deterministic mark-and-sweep collector.
//!
//! Handles are 1-based: `ObjHandle(0)` is null, `ObjHandle(n >= 1)`
//! names slot `n - 1` of the arena. Freed slots go on a freelist and
//! are reused by later allocations. Every accessor fails closed with
//! a [`HeapError`] on null, invalid, or freed handles — the heap never
//! panics on bad input from compiled mod code.

use crate::IndexedVec;
use std::collections::{HashMap, HashSet};

/// Well-known class id for `java.lang.Object`.
pub const CLASS_OBJECT: ClassId = ClassId(1);
/// Well-known class id for `java.lang.String`.
pub const CLASS_STRING: ClassId = ClassId(2);
/// Well-known class id for `java.util.ArrayList`.
pub const CLASS_ARRAY_LIST: ClassId = ClassId(3);
/// Well-known class id for `java.util.HashMap`.
pub const CLASS_HASH_MAP: ClassId = ClassId(4);
/// Well-known class id for Minecraft `BlockPos`.
pub const CLASS_BLOCK_POS: ClassId = ClassId(5);
/// Well-known class id for Minecraft `ItemStack`.
pub const CLASS_ITEM_STACK: ClassId = ClassId(6);
/// Well-known class id for Minecraft `Level`.
pub const CLASS_LEVEL: ClassId = ClassId(7);

/// Opaque class identifier. Well-known ids are 1..=7 (see the
/// `CLASS_*` constants); custom mod classes use ids `>= 100`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ClassId(pub u32);

impl ClassId {
    /// `java.lang.Object`.
    pub const OBJECT: Self = Self(1);
    /// `java.lang.String`.
    pub const STRING: Self = Self(2);
    /// `java.util.ArrayList`.
    pub const ARRAY_LIST: Self = Self(3);
    /// `java.util.HashMap`.
    pub const HASH_MAP: Self = Self(4);
    /// Minecraft `BlockPos`.
    pub const BLOCK_POS: Self = Self(5);
    /// Minecraft `ItemStack`.
    pub const ITEM_STACK: Self = Self(6);
    /// Minecraft `Level`.
    pub const LEVEL: Self = Self(7);
}

/// Heap handle: `0` is null, `>= 1` is a live-or-freed slot index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ObjHandle(pub i32);

impl ObjHandle {
    /// The null handle.
    pub const NULL: Self = Self(0);

    /// Whether this is the null handle.
    pub const fn is_null(self) -> bool {
        self.0 == 0
    }
}

impl Default for ObjHandle {
    fn default() -> Self {
        Self::NULL
    }
}

/// One typed JVM value word.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum JValue {
    /// Java `null` / unset field.
    #[default]
    Null,
    /// 32-bit integer.
    I32(i32),
    /// 64-bit integer.
    I64(i64),
    /// 64-bit float.
    F64(f64),
    /// Reference to another heap object.
    Ref(ObjHandle),
}

impl JValue {
    /// The `i32` payload, if this is an `I32` value.
    pub const fn as_i32(self) -> Option<i32> {
        match self {
            Self::I32(value) => Some(value),
            _ => None,
        }
    }

    /// The `i64` payload, if this is an `I64` value.
    pub const fn as_i64(self) -> Option<i64> {
        match self {
            Self::I64(value) => Some(value),
            _ => None,
        }
    }

    /// The `f64` payload, if this is an `F64` value.
    pub const fn as_f64(self) -> Option<f64> {
        match self {
            Self::F64(value) => Some(value),
            _ => None,
        }
    }

    /// The referenced handle, if this is a `Ref` value.
    pub const fn as_ref(self) -> Option<ObjHandle> {
        match self {
            Self::Ref(handle) => Some(handle),
            _ => None,
        }
    }
}

/// Why a heap access failed. All variants fail closed: no access
/// through a bad handle mutates the heap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeapError {
    /// Handle `0` (null) was dereferenced.
    NullHandle,
    /// Handle names a slot outside the arena (or is negative).
    InvalidHandle(i32),
    /// Handle names a freed slot (collected or never-live reuse gap).
    FreedHandle(i32),
    /// Field/list/array index out of bounds for the object.
    FieldOutOfBounds(i32, usize),
    /// Object is not the kind the accessor needs (e.g. field access
    /// on a `String`).
    WrongObjectKind(i32),
}

/// One allocated heap object.
#[derive(Debug, Clone)]
pub enum HeapObject {
    /// Ordinary instance: a class id plus fixed typed fields.
    Instance {
        /// The object's class.
        class_id: ClassId,
        /// Typed field slots, allocated at `alloc_instance` size.
        fields: Vec<JValue>,
    },
    /// `java.lang.String` payload.
    JavaString(String),
    /// `java.util.HashMap` payload keyed by hash/int key.
    JavaHashMap(HashMap<i64, JValue>),
    /// `java.util.ArrayList` payload backed by [`IndexedVec`].
    JavaArrayList(IndexedVec<i32>),
    /// `int[]` payload. Plain ints — never traced as references.
    IntArray(Vec<i32>),
}

impl HeapObject {
    /// The class id of this object.
    pub const fn class_id(&self) -> ClassId {
        match self {
            Self::Instance { class_id, .. } => *class_id,
            Self::JavaString(_) => CLASS_STRING,
            Self::JavaHashMap(_) => CLASS_HASH_MAP,
            Self::JavaArrayList(_) => CLASS_ARRAY_LIST,
            Self::IntArray(_) => ClassId(8),
        }
    }
}

/// Virtual dispatch table: `(class, method_slot) -> fn_id` with a
/// superclass fallback chain, so `invokevirtual` on a subclass finds
/// an override on the subclass first, then inherited implementations.
#[derive(Debug, Clone, Default)]
pub struct VTable {
    /// Method implementations keyed by (defining class, slot).
    pub methods: HashMap<(ClassId, u32), u32>,
    /// Direct superclass per class; absent means no superclass.
    pub super_class: HashMap<ClassId, ClassId>,
}

impl VTable {
    /// Creates an empty table (no methods, no hierarchy).
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a table with the well-known hierarchy: every built-in
    /// class (`String`, `ArrayList`, `HashMap`, `BlockPos`,
    /// `ItemStack`, `Level`) extends `Object`.
    pub fn with_well_known_hierarchy() -> Self {
        let mut vtable = Self::new();
        for class in [
            CLASS_STRING,
            CLASS_ARRAY_LIST,
            CLASS_HASH_MAP,
            CLASS_BLOCK_POS,
            CLASS_ITEM_STACK,
            CLASS_LEVEL,
        ] {
            vtable.set_super_class(class, CLASS_OBJECT);
        }
        vtable
    }

    /// Registers `fn_id` as class `class_id`'s implementation of
    /// method `method_slot`. Returns any previous implementation.
    pub fn register(&mut self, class_id: ClassId, method_slot: u32, fn_id: u32) -> Option<u32> {
        self.methods.insert((class_id, method_slot), fn_id)
    }

    /// Alias for [`VTable::register`].
    pub fn set_method(&mut self, class_id: ClassId, method_slot: u32, fn_id: u32) -> Option<u32> {
        self.register(class_id, method_slot, fn_id)
    }

    /// Sets the direct superclass of `class_id`.
    pub fn set_super_class(&mut self, class_id: ClassId, super_class: ClassId) {
        self.super_class.insert(class_id, super_class);
    }

    /// The direct superclass of `class_id`, if any.
    pub fn super_class_of(&self, class_id: ClassId) -> Option<ClassId> {
        self.super_class.get(&class_id).copied()
    }

    /// Resolves `method_slot` for instances of `class_id`: the
    /// class's own implementation wins, then each superclass in turn
    /// (`None` when no class in the chain implements the slot, or the
    /// hierarchy cycles).
    pub fn resolve(&self, class_id: ClassId, method_slot: u32) -> Option<u32> {
        let mut current = Some(class_id);
        let mut seen: HashSet<ClassId> = HashSet::new();
        while let Some(class) = current {
            if !seen.insert(class) {
                return None;
            }
            if let Some(fn_id) = self.methods.get(&(class, method_slot)) {
                return Some(*fn_id);
            }
            current = self.super_class.get(&class).copied();
        }
        None
    }

    /// Alias for [`VTable::resolve`].
    pub fn lookup(&self, class_id: ClassId, method_slot: u32) -> Option<u32> {
        self.resolve(class_id, method_slot)
    }

    /// Whether `class_id` is `target` or a (transitive) subclass of
    /// it, walking the superclass chain. Cycles fail closed.
    pub fn is_instance_of(&self, class_id: ClassId, target: ClassId) -> bool {
        let mut current = Some(class_id);
        let mut seen: HashSet<ClassId> = HashSet::new();
        while let Some(class) = current {
            if class == target {
                return true;
            }
            if !seen.insert(class) {
                return false;
            }
            current = self.super_class.get(&class).copied();
        }
        false
    }
}

/// Outcome of one [`ObjectHeap::collect_garbage`] pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GcStats {
    /// Slots freed by this pass.
    pub freed: usize,
    /// Live objects remaining after this pass.
    pub live: usize,
}

/// Arena object heap with a freelist and traceable roots.
///
/// Allocation reuses freed slots (LIFO); the collector is a plain
/// mark-and-sweep traced from explicit roots, so cycles among live
/// objects are safe and cycles among dead objects are reclaimed.
#[derive(Debug, Clone, Default)]
pub struct ObjectHeap {
    slots: Vec<Option<HeapObject>>,
    freelist: Vec<usize>,
    interned_strings: HashMap<String, ObjHandle>,
    live: usize,
}

impl ObjectHeap {
    /// Creates an empty heap.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of currently live objects.
    pub const fn live_count(&self) -> usize {
        self.live
    }

    /// Number of slots in the arena (live + free).
    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    /// Whether `handle` names a live object.
    pub fn is_live(&self, handle: ObjHandle) -> bool {
        self.object(handle).is_ok()
    }

    /// The live object behind `handle`, or the reason it cannot be
    /// served. This is the single fail-closed gate every accessor
    /// funnels through.
    pub fn object(&self, handle: ObjHandle) -> Result<&HeapObject, HeapError> {
        if handle.0 == 0 {
            return Err(HeapError::NullHandle);
        }
        if handle.0 < 0 {
            return Err(HeapError::InvalidHandle(handle.0));
        }
        let index = (handle.0 - 1) as usize;
        match self.slots.get(index) {
            Some(Some(object)) => Ok(object),
            Some(None) => Err(HeapError::FreedHandle(handle.0)),
            None => Err(HeapError::InvalidHandle(handle.0)),
        }
    }

    fn object_mut(&mut self, handle: ObjHandle) -> Result<&mut HeapObject, HeapError> {
        if handle.0 == 0 {
            return Err(HeapError::NullHandle);
        }
        if handle.0 < 0 {
            return Err(HeapError::InvalidHandle(handle.0));
        }
        let index = (handle.0 - 1) as usize;
        match self.slots.get_mut(index) {
            Some(Some(object)) => Ok(object),
            Some(None) => Err(HeapError::FreedHandle(handle.0)),
            None => Err(HeapError::InvalidHandle(handle.0)),
        }
    }

    /// Stores `object` in a reused or fresh slot; returns its handle.
    fn store(&mut self, object: HeapObject) -> ObjHandle {
        self.live += 1;
        if let Some(index) = self.freelist.pop() {
            self.slots[index] = Some(object);
            ObjHandle((index + 1) as i32)
        } else {
            self.slots.push(Some(object));
            ObjHandle(self.slots.len() as i32)
        }
    }

    /// Allocates an instance of `class_id` with `field_count` null
    /// fields (slots `0..field_count`).
    pub fn alloc_instance(&mut self, class_id: ClassId, field_count: usize) -> ObjHandle {
        self.store(HeapObject::Instance {
            class_id,
            fields: vec![JValue::Null; field_count],
        })
    }

    /// Shared by ldc, native constant loads, reflection and String.intern.
    /// Ordinary Java allocations retain distinct identities.
    pub(crate) fn intern_string(&mut self, text: String, existing: Option<ObjHandle>) -> ObjHandle {
        if let Some(handle) = self.interned_strings.get(&text) {
            return *handle;
        }
        let handle = existing.unwrap_or_else(|| self.alloc_string(text.clone()));
        self.interned_strings.insert(text, handle);
        handle
    }

    /// Allocates a `java.lang.String` object.
    pub fn alloc_string(&mut self, value: impl Into<String>) -> ObjHandle {
        self.store(HeapObject::JavaString(value.into()))
    }

    /// Finish a String allocated by JVM new without invalidating dup aliases.
    pub(crate) fn initialize_string(
        &mut self,
        handle: ObjHandle,
        expected: ClassId,
        text: String,
    ) -> Result<(), HeapError> {
        let slot = self.object_mut(handle)?;
        if !matches!(slot, HeapObject::Instance { class_id, .. } if *class_id == expected) {
            return Err(HeapError::WrongObjectKind(handle.0));
        }
        *slot = HeapObject::JavaString(text);
        Ok(())
    }

    /// Allocates an empty `java.util.HashMap` object.
    pub fn alloc_hash_map(&mut self) -> ObjHandle {
        self.store(HeapObject::JavaHashMap(HashMap::new()))
    }

    /// Allocates an empty `java.util.ArrayList` object.
    pub fn alloc_array_list(&mut self) -> ObjHandle {
        self.store(HeapObject::JavaArrayList(IndexedVec::new()))
    }

    /// Allocates an `int[]` of `len` zero entries.
    pub fn alloc_int_array(&mut self, len: usize) -> ObjHandle {
        self.store(HeapObject::IntArray(vec![0; len]))
    }

    /// The class of the live object behind `handle`, if any.
    pub fn class_id_of(&self, handle: ObjHandle) -> Option<ClassId> {
        self.object(handle).ok().map(HeapObject::class_id)
    }

    /// Alias for [`ObjectHeap::class_id_of`].
    pub fn class_id(&self, handle: ObjHandle) -> Option<ClassId> {
        self.class_id_of(handle)
    }

    /// Reads field `slot` of an instance. Fails closed on null,
    /// invalid, or freed handles, on non-instance objects, and on
    /// out-of-bounds slots.
    pub fn get_field(&self, handle: ObjHandle, slot: usize) -> Result<JValue, HeapError> {
        match self.object(handle)? {
            HeapObject::Instance { fields, .. } => fields
                .get(slot)
                .copied()
                .ok_or(HeapError::FieldOutOfBounds(handle.0, slot)),
            _ => Err(HeapError::WrongObjectKind(handle.0)),
        }
    }

    /// Writes field `slot` of an instance. Slots are fixed at
    /// allocation; an out-of-bounds write fails closed and mutates
    /// nothing.
    pub fn set_field(
        &mut self,
        handle: ObjHandle,
        slot: usize,
        value: JValue,
    ) -> Result<(), HeapError> {
        match self.object_mut(handle)? {
            HeapObject::Instance { fields, .. } => match fields.get_mut(slot) {
                Some(field) => {
                    *field = value;
                    Ok(())
                }
                None => Err(HeapError::FieldOutOfBounds(handle.0, slot)),
            },
            _ => Err(HeapError::WrongObjectKind(handle.0)),
        }
    }

    /// The string payload of a `String` object.
    pub fn java_string(&self, handle: ObjHandle) -> Result<&str, HeapError> {
        match self.object(handle)? {
            HeapObject::JavaString(value) => Ok(value),
            _ => Err(HeapError::WrongObjectKind(handle.0)),
        }
    }

    /// Inserts `value` under `key` in a `HashMap` object; returns the
    /// previous value, if any.
    pub fn hash_map_put(
        &mut self,
        handle: ObjHandle,
        key: i64,
        value: JValue,
    ) -> Result<Option<JValue>, HeapError> {
        match self.object_mut(handle)? {
            HeapObject::JavaHashMap(map) => Ok(map.insert(key, value)),
            _ => Err(HeapError::WrongObjectKind(handle.0)),
        }
    }

    /// Looks up `key` in a `HashMap` object.
    pub fn hash_map_get(
        &self,
        handle: ObjHandle,
        key: i64,
    ) -> Result<Option<JValue>, HeapError> {
        match self.object(handle)? {
            HeapObject::JavaHashMap(map) => Ok(map.get(&key).copied()),
            _ => Err(HeapError::WrongObjectKind(handle.0)),
        }
    }

    /// Whether `key` is present in a `HashMap` object.
    pub fn hash_map_contains(&self, handle: ObjHandle, key: i64) -> Result<bool, HeapError> {
        match self.object(handle)? {
            HeapObject::JavaHashMap(map) => Ok(map.contains_key(&key)),
            _ => Err(HeapError::WrongObjectKind(handle.0)),
        }
    }

    /// Entry count of a `HashMap` object.
    pub fn hash_map_len(&self, handle: ObjHandle) -> Result<usize, HeapError> {
        match self.object(handle)? {
            HeapObject::JavaHashMap(map) => Ok(map.len()),
            _ => Err(HeapError::WrongObjectKind(handle.0)),
        }
    }

    /// Appends `value` to an `ArrayList` object; returns the new
    /// length.
    pub fn array_list_push(
        &mut self,
        handle: ObjHandle,
        value: i32,
    ) -> Result<usize, HeapError> {
        match self.object_mut(handle)? {
            HeapObject::JavaArrayList(list) => {
                list.push(value);
                Ok(list.len())
            }
            _ => Err(HeapError::WrongObjectKind(handle.0)),
        }
    }

    /// The entry at `index` in an `ArrayList` object.
    pub fn array_list_get(&self, handle: ObjHandle, index: usize) -> Result<i32, HeapError> {
        match self.object(handle)? {
            HeapObject::JavaArrayList(list) => list
                .get(index)
                .copied()
                .ok_or(HeapError::FieldOutOfBounds(handle.0, index)),
            _ => Err(HeapError::WrongObjectKind(handle.0)),
        }
    }

    /// Entry count of an `ArrayList` object.
    pub fn array_list_len(&self, handle: ObjHandle) -> Result<usize, HeapError> {
        match self.object(handle)? {
            HeapObject::JavaArrayList(list) => Ok(list.len()),
            _ => Err(HeapError::WrongObjectKind(handle.0)),
        }
    }

    /// The entry at `index` in an `int[]` object.
    pub fn int_array_get(&self, handle: ObjHandle, index: usize) -> Result<i32, HeapError> {
        match self.object(handle)? {
            HeapObject::IntArray(values) => values
                .get(index)
                .copied()
                .ok_or(HeapError::FieldOutOfBounds(handle.0, index)),
            _ => Err(HeapError::WrongObjectKind(handle.0)),
        }
    }

    /// Writes `value` at `index` in an `int[]` object.
    pub fn int_array_set(
        &mut self,
        handle: ObjHandle,
        index: usize,
        value: i32,
    ) -> Result<(), HeapError> {
        match self.object_mut(handle)? {
            HeapObject::IntArray(values) => match values.get_mut(index) {
                Some(entry) => {
                    *entry = value;
                    Ok(())
                }
                None => Err(HeapError::FieldOutOfBounds(handle.0, index)),
            },
            _ => Err(HeapError::WrongObjectKind(handle.0)),
        }
    }

    /// Entry count of an `int[]` object.
    pub fn int_array_len(&self, handle: ObjHandle) -> Result<usize, HeapError> {
        match self.object(handle)? {
            HeapObject::IntArray(values) => Ok(values.len()),
            _ => Err(HeapError::WrongObjectKind(handle.0)),
        }
    }

    /// JVM `instanceof`: true iff the live object's class is
    /// `target_class` or a subclass of it per `vtable`. Null,
    /// invalid, and freed handles are never instances of anything.
    pub fn is_instance_of(
        &self,
        handle: ObjHandle,
        target_class: ClassId,
        vtable: &VTable,
    ) -> bool {
        match self.class_id_of(handle) {
            Some(class_id) => vtable.is_instance_of(class_id, target_class),
            None => false,
        }
    }

    /// Deterministic mark-and-sweep: marks every object reachable
    /// from `roots` — transitively through instance `Ref` fields,
    /// `HashMap` `Ref` values, and `ArrayList` entries naming live
    /// handles (`int[]` entries are plain data and never traced) —
    /// then frees every unmarked live slot onto the freelist for
    /// reuse. Null/invalid/freed roots are ignored. Returns how many
    /// slots this pass freed and how many live objects remain.
    pub fn collect_garbage(&mut self, roots: &[ObjHandle]) -> GcStats {
        let mut marked: HashSet<i32> = HashSet::new();
        let mut stack: Vec<ObjHandle> = roots.to_vec();
        while let Some(handle) = stack.pop() {
            if handle.0 < 1 || !marked.insert(handle.0) {
                continue;
            }
            let Ok(object) = self.object(handle) else {
                continue;
            };
            match object {
                HeapObject::Instance { fields, .. } => {
                    for field in fields {
                        if let JValue::Ref(target) = field {
                            stack.push(*target);
                        }
                    }
                }
                HeapObject::JavaHashMap(map) => {
                    for value in map.values() {
                        if let JValue::Ref(target) = value {
                            stack.push(*target);
                        }
                    }
                }
                HeapObject::JavaArrayList(list) => {
                    for entry in list.items() {
                        stack.push(ObjHandle(*entry));
                    }
                }
                HeapObject::JavaString(_) | HeapObject::IntArray(_) => {}
            }
        }
        let mut freed = 0_usize;
        for (index, slot) in self.slots.iter_mut().enumerate() {
            let handle = (index + 1) as i32;
            if slot.is_some() && !marked.contains(&handle) {
                *slot = None;
                self.freelist.push(index);
                freed += 1;
            }
        }
        self.interned_strings.retain(|_, h| marked.contains(&h.0));
        self.live -= freed;
        GcStats {
            freed,
            live: self.live,
        }
    }
}
