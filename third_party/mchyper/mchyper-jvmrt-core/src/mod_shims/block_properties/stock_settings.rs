//! Materialize the property snapshots captured by MMT from the stock registry.
use super::*;

const ADAPTER: &str = "mchyper/runtime/StockBlockProperties";
const TEST: &str = "(Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/world/level/BlockGetter;Lnet/minecraft/core/BlockPos;)Z";
const TEST_SPAWN: &str = "(Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/world/level/BlockGetter;Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/entity/EntityType;)Z";
const SHAPE_ARGS: &str = "(Lnet/minecraft/world/level/BlockGetter;Lnet/minecraft/core/BlockPos;)Z";
const FACE_ARGS: &str = "(Lnet/minecraft/world/level/BlockGetter;Lnet/minecraft/core/BlockPos;Lnet/minecraft/core/Direction;)Z";
const LIGHT_VALUE: &str = "(ILjava/lang/Object;)I";

fn static_value(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    member: &str,
) -> Result<JValue, ClassLoadError> {
    let mut parts = member.splitn(3, ' ');
    let (Some(owner), Some(name), Some(descriptor)) = (parts.next(), parts.next(), parts.next())
    else {
        return Err(format!("invalid stock field {member}").into());
    };
    if let Some(value) = loader.resolve_static_field_shim(owner, name, descriptor, rt) {
        return Ok(value);
    }
    loader.ensure_initialized(owner, rt)?;
    loader
        .get_static(owner, name)
        .ok_or_else(|| format!("missing stock field {member}").into())
}

fn callback(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    target: (&str, &str, &str, &str),
    sam_descriptor: &str,
    captured: Vec<JValue>,
) -> JValue {
    let (owner, name, descriptor, interface) = target;
    JValue::Ref(
        loader.capture_lambda(
            CapturedLambda {
                owner: owner.into(),
                name: name.into(),
                descriptor: descriptor.into(),
                ref_kind: 6,
                interface_name: interface.into(),
                sam_name: if interface.ends_with("Predicate") {
                    "test"
                } else {
                    name
                }
                .into(),
                sam_descriptor: sam_descriptor.into(),
                captured,
            },
            rt,
        ),
    )
}

fn predicate(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    field: &'static str,
) -> JValue {
    // The stock constructor assigns its suffocation predicate to both fields.
    let name = if field == "isViewBlocking" {
        "isSuffocating"
    } else {
        field
    };
    let mut st = lock(state);
    *st.block_properties.stock_block_predicates.entry(name).or_insert_with(|| {
        let (interface, descriptor) = if name == "isValidSpawn" {
            (
                "net/minecraft/world/level/block/state/BlockBehaviour$StateArgumentPredicate",
                TEST_SPAWN,
            )
        } else {
            (
                "net/minecraft/world/level/block/state/BlockBehaviour$StatePredicate",
                TEST,
            )
        };
        callback(
            loader,
            rt,
            (ADAPTER, name, descriptor, interface),
            descriptor,
            Vec::new(),
        )
    })
}

pub(super) fn load(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    block: ObjHandle,
) -> Result<bool, ClassLoadError> {
    let id = {
        let st = lock(state);
        st.registries.builtins
            .get("minecraft:block")
            .and_then(|value| value.as_ref())
            .and_then(|registry| st.registries.registries.get(&registry.0))
            .and_then(|registry| registry.by_value.get(&block.0))
            .cloned()
    };
    let Some(id) = id else { return Ok(false) };
    let mut values = HashMap::new();
    for row in include_str!("../../block_settings_1_21_1.tsv").lines() {
        let (key, entry) = row.split_once('\t').expect("stock block id");
        if key != id {
            continue;
        }
        let (field, value) = entry.split_once('\t').expect("stock block settings field");
        let (kind, data) = value.split_once(' ').unwrap_or((value, ""));
        let value = match kind {
            "null" => JValue::Null,
            "bool" => JValue::I32(i32::from(data.parse::<bool>().expect("stock boolean"))),
            "float" => JValue::F64(f64::from(data.parse::<f32>().expect("stock float"))),
            "static" => static_value(loader, rt, data)?,
            "predicate" => predicate(loader, state, rt, field),
            "color" => {
                let color = static_value(loader, rt, data)?;
                callback(
                    loader,
                    rt,
                    (
                        CONSTANT,
                        "apply",
                        CONSTANT_APPLY,
                        "java/util/function/Function",
                    ),
                    APPLY,
                    vec![color],
                )
            }
            "light" => {
                let level = JValue::I32(data.parse().expect("stock light level"));
                callback(
                    loader,
                    rt,
                    (
                        ADAPTER,
                        "applyAsInt",
                        LIGHT_VALUE,
                        "java/util/function/ToIntFunction",
                    ),
                    "(Ljava/lang/Object;)I",
                    vec![level],
                )
            }
            _ => return Err(format!("unsupported stock setting {field} {value}").into()),
        };
        values.insert(field.to_owned(), value);
    }
    if values.is_empty() {
        return Ok(false);
    }
    lock(state)
        .object_props
        .entry(block.0)
        .or_default()
        .extend(values);
    Ok(true)
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    let instrument = "net/minecraft/world/level/block/state/properties/NoteBlockInstrument";
    let class = loader.ensure_class_id(instrument);
    let shared = state.clone();
    loader.register_static_field_factory(
        instrument,
        "BASEDRUM",
        "Lnet/minecraft/world/level/block/state/properties/NoteBlockInstrument;",
        Arc::new(move |rt| {
            let handle = rt.heap.alloc_instance(class, 0);
            lock(&shared).objects.enums.insert(handle.0, ("BASEDRUM".into(), 1));
            JValue::Ref(handle)
        }),
    );
    let flags = loader.ensure_class_id("net/minecraft/world/flag/FeatureFlagSet");
    loader.register_static_field_factory(
        "net/minecraft/world/flag/FeatureFlags",
        "VANILLA_SET",
        "Lnet/minecraft/world/flag/FeatureFlagSet;",
        Arc::new(move |rt| JValue::Ref(rt.heap.alloc_instance(flags, 0))),
    );
    reg(
        loader,
        state,
        count,
        ADAPTER,
        "applyAsInt",
        LIGHT_VALUE,
        |_, _, args| Ok(Some(args[0])),
    );
    for name in ["emissiveRendering", "hasPostProcess"] {
        reg(loader, state, count, ADAPTER, name, TEST, |_, _, _| {
            Ok(Some(JValue::I32(0)))
        });
    }
    for name in ["isRedstoneConductor", "isSuffocating"] {
        reg_ctx(
            loader,
            state,
            count,
            ADAPTER,
            name,
            TEST,
            move |loader, _, rt, args| {
                let receiver = args[0].as_ref().filter(|h| !h.is_null()).ok_or_else(|| {
                    loader.implicit_exception("java/lang/NullPointerException", rt)
                })?;
                if name == "isSuffocating"
                    && loader.invoke_virtual(receiver, "blocksMotion", "()Z", &[], rt)?
                        == Some(JValue::I32(0))
                {
                    return Ok(Some(JValue::I32(0)));
                }
                loader.invoke_virtual(
                    receiver,
                    "isCollisionShapeFullBlock",
                    SHAPE_ARGS,
                    &args[1..],
                    rt,
                )
            },
        );
    }
    reg_ctx(
        loader,
        state,
        count,
        ADAPTER,
        "isValidSpawn",
        TEST_SPAWN,
        |loader, _, rt, args| {
            let receiver = args[0]
                .as_ref()
                .filter(|h| !h.is_null())
                .ok_or_else(|| loader.implicit_exception("java/lang/NullPointerException", rt))?;
            let up = static_value(
                loader,
                rt,
                "net/minecraft/core/Direction UP Lnet/minecraft/core/Direction;",
            )?;
            if loader.invoke_virtual(
                receiver,
                "isFaceSturdy",
                FACE_ARGS,
                &[args[1], args[2], up],
                rt,
            )? == Some(JValue::I32(0))
            {
                return Ok(Some(JValue::I32(0)));
            }
            let light = loader
                .invoke_virtual(receiver, "getLightEmission", "()I", &[], rt)?
                .and_then(|value| value.as_i32())
                .ok_or_else(|| "missing block light emission".to_owned())?;
            Ok(Some(JValue::I32(i32::from(light < 14))))
        },
    );
}
