//! Domains come from the bootstrapped game. In particular the same name
//! ("facing", "age", ...) can have different legal values and iteration order.
use super::*;
use crate::mod_shims::block_states::{alloc_block_state, property_value_name};
use crate::mod_shims::boxed_numbers::{alloc_boxed, boolean_constant, boxed_inner};
use crate::mod_shims::collections::alloc_immutable_set;
use crate::mod_shims::optional::alloc_optional;
use crate::classloader::{
    SHIM_CLASS_BLOCK_PLACE_CONTEXT, SHIM_CLASS_BOOLEAN_PROPERTY, SHIM_CLASS_DIRECTION_PROPERTY,
    SHIM_CLASS_ENUM_PROPERTY, SHIM_CLASS_INTEGER_PROPERTY,
};

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) properties: HashMap<i32, String>,
    pub(super) stock_properties: state_properties::Properties,
}

const FIELDS: &str = "net/minecraft/world/level/block/state/properties/BlockStateProperties";
const PROPERTY: &str = "net/minecraft/world/level/block/state/properties/Property";
const BOOLEAN: &str = "net/minecraft/world/level/block/state/properties/BooleanProperty";
const INTEGER: &str = "net/minecraft/world/level/block/state/properties/IntegerProperty";
const ENUM: &str = "net/minecraft/world/level/block/state/properties/EnumProperty";
const DIRECTION: &str = "net/minecraft/world/level/block/state/properties/DirectionProperty";
const BLOCK: &str = "net/minecraft/world/level/block/Block";
const PLACE_CONTEXT: &str = "net/minecraft/world/item/context/BlockPlaceContext";
const USE_CONTEXT: &str = "net/minecraft/world/item/context/UseOnContext";
const PLACEMENT: &str = "(Lnet/minecraft/world/item/context/BlockPlaceContext;)Lnet/minecraft/world/level/block/state/BlockState;";
const HORIZONTAL_DIRECTION: &str = "horizontalDirection";

struct Spec {
    field: &'static str,
    descriptor: &'static str,
    canonical: &'static str,
    name: &'static str,
    domain: Arc<Domain>,
    class_id: ClassId,
}

struct Domain {
    value_type: &'static str,
    values: Vec<(&'static str, &'static str)>,
}

#[derive(Default)]
pub(super) struct Properties {
    by_handle: HashMap<ObjHandle, Arc<Domain>>,
    by_field: HashMap<&'static str, ObjHandle>,
    collections: HashMap<ObjHandle, JValue>,
    labels: HashMap<(ObjHandle, ObjHandle), &'static str>,
}

fn specs() -> &'static [Spec] {
    static TABLE: std::sync::OnceLock<Vec<Spec>> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        include_str!("../property_fields_1_21_1.tsv")
            .lines()
            .map(|row| {
                let parts: Vec<_> = row.split('\t').collect();
                let &[field, descriptor, canonical, name, value_type, domain] = parts.as_slice()
                else {
                    panic!("invalid stock property row")
                };
                let class_id = match &descriptor[1..descriptor.len() - 1] {
                    BOOLEAN => SHIM_CLASS_BOOLEAN_PROPERTY,
                    INTEGER => SHIM_CLASS_INTEGER_PROPERTY,
                    ENUM => SHIM_CLASS_ENUM_PROPERTY,
                    DIRECTION => SHIM_CLASS_DIRECTION_PROPERTY,
                    _ => panic!("unsupported property type {descriptor}"),
                };
                let values = domain
                    .split(',')
                    .map(|v| v.split_once('=').expect("stock property value"))
                    .collect();
                Spec {
                    field,
                    descriptor,
                    canonical,
                    name,
                    domain: Arc::new(Domain { value_type, values }),
                    class_id,
                }
            })
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stock_domains_are_typed_and_invalid_writes_leave_state_intact() {
        let mut loader = ModClassLoader::new();
        let (_, probe) = register_default_mod_shims_with_probe(&mut loader);
        let mut rt = McRuntime::new();
        let mut fields = HashMap::new();
        for p in specs() {
            let field = loader
                .resolve_static_field_shim(FIELDS, p.field, p.descriptor, &mut rt)
                .unwrap();
            let handle = field.as_ref().unwrap();
            assert_eq!(rt.heap.class_id_of(handle), Some(p.class_id));
            assert!(loader.is_instance_of_name(handle, PROPERTY, &rt));
            assert_eq!(
                loader.is_instance_of_name(handle, BOOLEAN, &rt),
                p.class_id == SHIM_CLASS_BOOLEAN_PROPERTY
            );
            assert!(
                loader
                    .resolve_static_field_shim(FIELDS, p.field, "Ljava/lang/Object;", &mut rt)
                    .is_none()
            );
            let (name, values) = &rt.property_possible_values[&handle.0];
            assert_eq!(name, p.name);
            assert_eq!(
                *values,
                p.domain
                    .values
                    .iter()
                    .map(|v| v.0.to_owned())
                    .collect::<Vec<_>>()
            );
            assert!(fields.insert(p.field, field).is_none());
        }
        assert_eq!(fields.len(), 114);
        let mut seen = std::collections::HashSet::new();
        for line in include_str!("../property_aliases_1_21_1.tsv").lines() {
            let parts: Vec<_> = line.split('\t').collect();
            let &[owner, key, descriptor, target] = parts.as_slice() else {
                panic!()
            };
            assert!(seen.insert((owner, key)));
            assert_eq!(
                loader.resolve_static_field_shim(owner, key, descriptor, &mut rt),
                Some(fields[target])
            );
            assert!(
                loader
                    .resolve_static_field_shim(owner, key, "Ljava/lang/Object;", &mut rt)
                    .is_none()
            );
        }
        assert_eq!(seen.len(), 254);
        for p in specs() {
            assert_eq!(fields[p.field], fields[p.canonical]);
        }
        assert_ne!(fields["FACING"], fields["HORIZONTAL_FACING"]);
        assert_ne!(fields["AGE_3"], fields["AGE_7"]);
        let name = JValue::Ref(rt.heap.alloc_string("custom".to_owned()));
        for (owner, params, args) in [
            (BOOLEAN, "Ljava/lang/String;", vec![name]),
            (
                INTEGER,
                "Ljava/lang/String;II",
                vec![name, JValue::I32(0), JValue::I32(3)],
            ),
        ] {
            let desc = format!("({params})L{owner};");
            let custom = loader
                .invoke_static(owner, "create", &desc, &args, &mut rt)
                .unwrap()
                .unwrap()
                .as_ref()
                .unwrap();
            assert!(loader.is_instance_of_name(custom, owner, &rt));
            assert!(loader.is_instance_of_name(custom, PROPERTY, &rt));
            assert!(!loader.is_instance_of_name(custom, DIRECTION, &rt));
        }
        let direction = "net/minecraft/core/Direction";
        let north = loader
            .resolve_static_field_shim(
                direction,
                "NORTH",
                "Lnet/minecraft/core/Direction;",
                &mut rt,
            )
            .unwrap();
        let up = loader
            .resolve_static_field_shim(direction, "UP", "Lnet/minecraft/core/Direction;", &mut rt)
            .unwrap();
        let state = alloc_block_state(
            &mut rt,
            &mut lock(&probe.state),
            JValue::Null,
            false,
            vec![],
        );
        let set = "(Lnet/minecraft/world/level/block/state/properties/Property;Ljava/lang/Comparable;)Ljava/lang/Object;";
        let owner = "net/minecraft/world/level/block/state/BlockState";
        let valid = loader
            .invoke_static(
                owner,
                "setValue",
                set,
                &[state, fields["HORIZONTAL_FACING"], north],
                &mut rt,
            )
            .unwrap()
            .unwrap();
        assert_ne!(valid, state);
        let count = lock(&probe.state).block_states.block_states.len();
        for bad in [up, JValue::Null, fields["AGE_3"]] {
            assert!(
                loader
                    .invoke_static(
                        owner,
                        "setValue",
                        set,
                        &[valid, fields["HORIZONTAL_FACING"], bad],
                        &mut rt
                    )
                    .is_err()
            );
        }
        assert_eq!(lock(&probe.state).block_states.block_states.len(), count);
        assert_eq!(
            lock(&probe.state).block_states.block_states[&valid.as_ref().unwrap().0].props[0].2,
            north
        );
        assert_eq!(
            saved_label(&lock(&probe.state), fields["HORIZONTAL_FACING"], north),
            Some("north")
        );
    }

    #[test]
    fn char_at_returns_utf16_units_and_rejects_out_of_range_indices() {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        let mut rt = McRuntime::new();
        let text = JValue::Ref(rt.heap.alloc_string("a🦀".to_owned()));
        for (i, unit) in [97, 0xd83e, 0xdd80].into_iter().enumerate() {
            assert_eq!(
                loader
                    .invoke_static(
                        "java/lang/String",
                        "charAt",
                        "(I)C",
                        &[text, JValue::I32(i as i32)],
                        &mut rt
                    )
                    .unwrap(),
                Some(JValue::I32(unit))
            );
        }
        for i in [-1, 3] {
            assert!(
                loader
                    .invoke_static(
                        "java/lang/String",
                        "charAt",
                        "(I)C",
                        &[text, JValue::I32(i)],
                        &mut rt
                    )
                    .is_err()
            );
        }
    }
}

fn spec(state: &Arc<Mutex<ShimState>>, handle: ObjHandle) -> Result<Arc<Domain>, ClassLoadError> {
    lock(state)
        .state_properties.stock_properties
        .by_handle
        .get(&handle)
        .cloned()
        .ok_or_else(|| "missing stock property domain".to_owned().into())
}

fn resolve(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    property: &Domain,
    id: &str,
) -> Result<JValue, ClassLoadError> {
    let ty = property.value_type;
    match ty {
        "Ljava/lang/Boolean;" => Ok(boolean_constant(
            rt,
            &mut lock(state),
            id.parse().expect("stock boolean"),
        )),
        "Ljava/lang/Integer;" => Ok(alloc_boxed(
            rt,
            &mut lock(state),
            SHIM_CLASS_INTEGER,
            JValue::I32(id.parse().expect("stock int")),
        )),
        _ => {
            let owner = &ty[1..ty.len() - 1];
            // Keep enum identity aligned with getstatic. Do not hold the state
            // mutex over class initialization or lazy field construction.
            let value = if loader.ensure_class_loaded(owner) && loader.is_enum(owner) {
                loader.ensure_initialized(owner, rt)?;
                loader.get_static(owner, id)
            } else {
                loader.resolve_static_field_shim(owner, id, ty, rt)
            };
            value
                .filter(|v| v.as_ref().is_some_and(|h| !h.is_null()))
                .ok_or_else(|| ClassLoadError::FieldNotFound(format!("{owner}.{id}:{ty}")))
        }
    }
}

pub(super) fn label(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    handle: ObjHandle,
    value: JValue,
) -> Result<Option<&'static str>, ClassLoadError> {
    let Some(prop) = lock(state).state_properties.stock_properties.by_handle.get(&handle).cloned() else {
        return Ok(None);
    };
    let Some(h) = value.as_ref().filter(|h| !h.is_null()) else {
        return Err(loader.implicit_exception("java/lang/IllegalArgumentException", rt));
    };
    if let Some(&text) = lock(state).state_properties.stock_properties.labels.get(&(handle, h)) {
        return Ok(Some(text));
    }
    let primitive = match (prop.value_type, rt.heap.class_id_of(h)) {
        ("Ljava/lang/Boolean;", Some(SHIM_CLASS_BOOLEAN)) => boxed_inner(rt, &lock(state), value)?
            .as_i32()
            .map(|n| (n != 0).to_string()),
        ("Ljava/lang/Integer;", Some(SHIM_CLASS_INTEGER)) => boxed_inner(rt, &lock(state), value)?
            .as_i32()
            .map(|n| n.to_string()),
        _ => None,
    };
    for &(text, id) in &prop.values {
        let matches = if let Some(ref inner) = primitive {
            inner == id
        } else if matches!(
            prop.value_type,
            "Ljava/lang/Boolean;" | "Ljava/lang/Integer;"
        ) {
            false
        } else {
            resolve(loader, state, rt, &prop, id)? == value
        };
        if matches {
            lock(state)
                .state_properties.stock_properties
                .labels
                .insert((handle, h), text);
            return Ok(Some(text));
        }
    }
    Err(loader.implicit_exception("java/lang/IllegalArgumentException", rt))
}

pub(super) fn saved_label(st: &ShimState, prop: JValue, value: JValue) -> Option<&'static str> {
    st.state_properties.stock_properties
        .labels
        .get(&(prop.as_ref()?, value.as_ref()?))
        .copied()
}

pub(super) fn first_value(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    property: ObjHandle,
) -> Result<Option<JValue>, ClassLoadError> {
    let domain = lock(state)
        .state_properties.stock_properties
        .by_handle
        .get(&property)
        .cloned();
    let Some(domain) = domain else {
        return Ok(None);
    };
    let (_, id) = domain
        .values
        .first()
        .ok_or_else(|| "property has no first value".to_owned())?;
    Ok(Some(resolve(loader, state, rt, &domain, id)?))
}

pub(super) fn initialize_block_states(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    block: ObjHandle,
) -> Result<(), ClassLoadError> {
    const DEFINITION: &str = "net/minecraft/world/level/block/state/StateDefinition";
    const BUILDER: &str = "net/minecraft/world/level/block/state/StateDefinition$Builder";
    const CREATE: &str = "(Lnet/minecraft/world/level/block/state/StateDefinition$Builder;)V";
    let builder = rt.heap.alloc_instance(loader.ensure_class_id(BUILDER), 0);
    let class = loader
        .class_name_of_handle(block, rt)
        .ok_or_else(|| "missing block class".to_owned())?;
    // Stock Block.createBlockStateDefinition has an empty body. Run an
    // override once, before assigning either the definition or default state.
    if loader
        .resolve_virtual(&class, "createBlockStateDefinition", CREATE)
        .is_ok()
    {
        loader.invoke_virtual(
            block,
            "createBlockStateDefinition",
            CREATE,
            &[JValue::Ref(builder)],
            rt,
        )?;
    }
    let properties = lock(state)
        .block_states.state_builder_properties
        .remove(&builder.0)
        .unwrap_or_default();
    let mut first = Vec::new();
    for (name, property) in properties {
        let value = match first_value(loader, state, rt, property)? {
            Some(value) => value,
            None => {
                let domain = loader
                    .invoke_virtual(
                        property,
                        "getPossibleValues",
                        "()Ljava/util/Collection;",
                        &[],
                        rt,
                    )?
                    .and_then(JValue::as_ref)
                    .ok_or_else(|| format!("missing domain for {name}"))?;
                let iterator = loader
                    .invoke_virtual(domain, "iterator", "()Ljava/util/Iterator;", &[], rt)?
                    .and_then(JValue::as_ref)
                    .ok_or_else(|| format!("missing iterator for {name}"))?;
                loader
                    .invoke_virtual(iterator, "next", "()Ljava/lang/Object;", &[], rt)?
                    .filter(|v| !is_null_value(*v))
                    .ok_or_else(|| format!("missing initial value for {name}"))?
            }
        };
        first.push((format!("prop:{name}"), JValue::Ref(property), value));
    }
    let definition = rt
        .heap
        .alloc_instance(loader.ensure_class_id(DEFINITION), 0);
    let definition_value = JValue::Ref(definition);
    if !loader.set_instance_field_by_name(block, "stateDefinition", definition_value, rt) {
        loader.set_shim_instance_field(
            block,
            (
                BLOCK,
                "stateDefinition",
                "Lnet/minecraft/world/level/block/state/StateDefinition;",
            ),
            definition_value,
        );
    }
    rt.block_state_builders.insert(block.0, builder.0);
    rt.state_def_builders.entry(builder.0).or_default();
    let mut st = lock(state);
    let initial = alloc_block_state(rt, &mut st, JValue::Ref(block), false, first);
    set_object_prop(&mut st, definition, "first_state", initial);
    set_object_prop(&mut st, block, "default_state", initial);
    Ok(())
}

/// The chosen state object and its persistent property values.
pub struct PlacementState {
    pub object: ObjHandle,
    pub properties: Vec<(String, String)>,
}

impl HostBoundaryProbe {
    /// Execute a registered block's placement override with the player's yaw.
    /// The host context supplies horizontal direction. Other context queries
    /// still require their game bindings.
    pub fn placement_state(
        &self,
        loader: &mut ModClassLoader,
        rt: &mut McRuntime,
        block: ObjHandle,
        yaw: f32,
    ) -> Result<Option<PlacementState>, ClassLoadError> {
        let class = loader
            .class_name_of_handle(block, rt)
            .ok_or_else(|| "missing registered block class".to_owned())?;
        match loader.resolve_virtual(&class, "getStateForPlacement", PLACEMENT) {
            Ok(owner) if owner == BLOCK => return Ok(None),
            Err(ClassLoadError::MethodNotFound(_)) => return Ok(None),
            Err(error) => return Err(error),
            Ok(_) => {}
        }
        let dir = loader
            .invoke_static(
                "net/minecraft/core/Direction",
                "fromYRot",
                "(D)Lnet/minecraft/core/Direction;",
                &[JValue::F64(f64::from(yaw))],
                rt,
            )?
            .filter(|value| !is_null_value(*value))
            .ok_or_else(|| "missing placement direction".to_owned())?;
        let context = rt.heap.alloc_instance(SHIM_CLASS_BLOCK_PLACE_CONTEXT, 0);
        self.set_object_prop(context, HORIZONTAL_DIRECTION, dir);
        let object = loader
            .invoke_virtual(block, "getStateForPlacement", PLACEMENT, &[JValue::Ref(context)], rt)?
            .and_then(JValue::as_ref)
            .ok_or_else(|| "placement returned no state".to_owned())?;
        let st = lock(&self.state);
        let state = st.block_states.block_states.get(&object.0)
            .filter(|state| state.block == JValue::Ref(block))
            .ok_or_else(|| "placement returned an unbound block state".to_owned())?;
        let properties = state.props.iter().map(|(name, property, value)| {
            let name = name.strip_prefix("prop:").unwrap_or(name).to_owned();
            let label = saved_label(&st, *property, *value)
                .map(str::to_owned)
                .unwrap_or_else(|| property_value_name(rt, &st, *value));
            (name, label)
        }).collect();
        Ok(Some(PlacementState { object, properties }))
    }
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    for owner in [PLACE_CONTEXT, USE_CONTEXT] {
        loader.restrict_shim_receiver(owner, &["getHorizontalDirection"], SHIM_CLASS_BLOCK_PLACE_CONTEXT);
        reg(loader, state, count, owner, "getHorizontalDirection", "()Lnet/minecraft/core/Direction;", |state, _, args| {
            let context = recv_handle(args)?;
            let value = object_prop_get(&lock(state), context, HORIZONTAL_DIRECTION);
            if is_null_value(value) {
                return Err("placement context has no bound horizontal direction".to_owned());
            }
            Ok(Some(value))
        });
    }
    loader.require_exact_fields(FIELDS);
    for p in specs() {
        let captured = state.clone();
        loader.register_static_field_factory(
            FIELDS,
            p.field,
            p.descriptor,
            Arc::new(move |rt| {
                let mut st = lock(&captured);
                if let Some(&h) = st.state_properties.stock_properties.by_field.get(p.canonical) {
                    return JValue::Ref(h);
                }
                let h = rt.heap.alloc_instance(p.class_id, 0);
                st.state_properties.stock_properties.by_field.insert(p.canonical, h);
                st.state_properties.stock_properties.by_handle.insert(h, p.domain.clone());
                st.state_properties.properties.insert(h.0, p.name.to_owned());
                rt.property_possible_values.insert(
                    h.0,
                    (
                        p.name.to_owned(),
                        p.domain.values.iter().map(|v| v.0.to_owned()).collect(),
                    ),
                );
                JValue::Ref(h)
            }),
        );
    }
    for line in include_str!("../property_aliases_1_21_1.tsv").lines() {
        let fields: Vec<_> = line.split('\t').collect();
        let &[owner, field, descriptor, canonical] = fields.as_slice() else {
            panic!("invalid stock alias")
        };
        let p = specs()
            .iter()
            .find(|p| p.field == canonical)
            .expect("missing canonical field");
        loader.require_exact_fields(owner);
        loader.register_context_field(
            owner,
            field,
            descriptor,
            Arc::new(move |loader, rt| {
                loader
                    .resolve_static_field_shim(FIELDS, canonical, p.descriptor, rt)
                    .expect("registered property")
            }),
        );
    }
    for (descriptor, filtered) in [
        (
            "(Ljava/lang/String;)Lnet/minecraft/world/level/block/state/properties/DirectionProperty;",
            false,
        ),
        (
            "(Ljava/lang/String;Ljava/util/function/Predicate;)Lnet/minecraft/world/level/block/state/properties/DirectionProperty;",
            true,
        ),
    ] {
        reg_ctx(
            loader,
            state,
            count,
            DIRECTION,
            "create",
            descriptor,
            move |loader, state, rt, args| {
                let name = str_arg(rt, args, 0)?;
                let predicate = if filtered {
                    Some(
                        args.get(1)
                            .and_then(|v| v.as_ref())
                            .filter(|v| !v.is_null())
                            .ok_or_else(|| {
                                loader.implicit_exception("java/lang/NullPointerException", rt)
                            })?,
                    )
                } else {
                    None
                };
                // Direction.values() order differs from BlockStateProperties.FACING.
                // The Java comparison checks callback order, result order and throws.
                let base = &specs()
                    .iter()
                    .find(|p| p.field == "FACING")
                    .expect("direction domain")
                    .domain;
                let mut values = Vec::new();
                for id in ["DOWN", "UP", "NORTH", "SOUTH", "WEST", "EAST"] {
                    let pair = *base
                        .values
                        .iter()
                        .find(|v| v.1 == id)
                        .expect("direction value");
                    if let Some(receiver) = predicate {
                        let dir = resolve(loader, state, rt, base, id)?;
                        match loader.invoke_virtual(
                            receiver,
                            "test",
                            "(Ljava/lang/Object;)Z",
                            &[dir],
                            rt,
                        )? {
                            Some(JValue::I32(0)) => continue,
                            Some(JValue::I32(1)) => {}
                            _ => {
                                return Err("direction predicate did not return a boolean"
                                    .to_owned()
                                    .into());
                            }
                        }
                    }
                    values.push(pair);
                }
                let h = rt.heap.alloc_instance(SHIM_CLASS_DIRECTION_PROPERTY, 0);
                rt.property_possible_values.insert(
                    h.0,
                    (
                        name.clone(),
                        values.iter().map(|v| v.0.to_owned()).collect(),
                    ),
                );
                let mut st = lock(state);
                st.state_properties.properties.insert(h.0, name);
                st.state_properties.stock_properties.by_handle.insert(
                    h,
                    Arc::new(Domain {
                        value_type: base.value_type,
                        values,
                    }),
                );
                Ok(Some(JValue::Ref(h)))
            },
        );
    }
    for owner in [PROPERTY, BOOLEAN, INTEGER, ENUM, DIRECTION] {
        reg_ctx(
            loader,
            state,
            count,
            owner,
            "getName",
            "()Ljava/lang/String;",
            |loader, state, rt, args| {
                let h = recv_handle(args)?;
                if let Some(name) = lock(state).state_properties.properties.get(&h.0).cloned() {
                    return Ok(Some(JValue::Ref(rt.heap.intern_string(name, None))));
                }
                loader
                    .get_instance_field_by_name(h, "name", rt)
                    .filter(|v| heap_string(rt, *v).is_some())
                    .map(Some)
                    .ok_or_else(|| "missing property name".to_owned().into())
            },
        );
        reg_ctx(
            loader,
            state,
            count,
            owner,
            "getValueClass",
            "()Ljava/lang/Class;",
            |loader, state, rt, args| {
                let ty = spec(state, recv_handle(args)?)?.value_type;
                Ok(Some(loader.class_object_for_name(&ty[1..ty.len() - 1], rt)))
            },
        );
        reg_ctx(
            loader,
            state,
            count,
            owner,
            "getValue",
            "(Ljava/lang/String;)Ljava/util/Optional;",
            |loader, state, rt, args| {
                let p = spec(state, recv_handle(args)?)?;
                let mut input = str_arg(rt, args, 1)?;
                if p.value_type == "Ljava/lang/Integer;"
                    && let Ok(n) = input.parse::<i32>()
                {
                    input = n.to_string();
                }
                let value = p
                    .values
                    .iter()
                    .find(|(text, _)| *text == input)
                    .map(|(_, id)| resolve(loader, state, rt, &p, id))
                    .transpose()?;
                Ok(Some(alloc_optional(rt, &mut lock(state), value)))
            },
        );
        reg_ctx(
            loader,
            state,
            count,
            owner,
            "getPossibleValues",
            "()Ljava/util/Collection;",
            |loader, state, rt, args| {
                let h = recv_handle(args)?;
                if let Some(&cached) = lock(state).state_properties.stock_properties.collections.get(&h) {
                    return Ok(Some(cached));
                }
                let p = spec(state, h)?;
                let values = p
                    .values
                    .iter()
                    .map(|(_, id)| resolve(loader, state, rt, &p, id))
                    .collect::<Result<Vec<_>, _>>()?;
                let mut st = lock(state);
                let collection = alloc_immutable_set(rt, &mut st, values);
                st.state_properties.stock_properties.collections.insert(h, collection);
                Ok(Some(collection))
            },
        );
        let typed = match owner {
            BOOLEAN => "java/lang/Boolean",
            INTEGER => "java/lang/Integer",
            ENUM | DIRECTION => "java/lang/Enum",
            _ => "java/lang/Comparable",
        };
        for param in ["java/lang/Comparable", typed]
            .into_iter()
            .take(if owner == PROPERTY { 1 } else { 2 })
        {
            let desc = format!("(L{param};)Ljava/lang/String;");
            reg_ctx(
                loader,
                state,
                count,
                owner,
                "getName",
                &desc,
                |loader, state, rt, args| {
                    let text = label(
                        loader,
                        state,
                        rt,
                        recv_handle(args)?,
                        args.get(1).copied().unwrap_or(JValue::Null),
                    )?
                    .ok_or_else(|| "unbound property serializer".to_owned())?;
                    Ok(Some(JValue::Ref(
                        rt.heap.intern_string(text.to_owned(), None),
                    )))
                },
            );
        }
    }
}
