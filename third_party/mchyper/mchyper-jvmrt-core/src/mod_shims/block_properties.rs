//! Stateful BlockBehaviour.Properties setters for packs without game bytecode.

use super::*;
use crate::classloader::{CapturedLambda, SHIM_CLASS_BLOCK_PROPERTIES};

const OWNER: &str = "net/minecraft/world/level/block/state/BlockBehaviour$Properties";
const ONE: &str = "(F)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const TWO: &str = "(FF)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const SOUND: &str = "(Lnet/minecraft/world/level/block/SoundType;)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const COLOR: &str = "(Lnet/minecraft/world/level/material/MapColor;)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const FUNCTION: &str = "(Ljava/util/function/Function;)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const LIGHT: &str = "(Ljava/util/function/ToIntFunction;)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const PREDICATE: &str = "(Lnet/minecraft/world/level/block/state/BlockBehaviour$StatePredicate;)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const SPAWN: &str = "(Lnet/minecraft/world/level/block/state/BlockBehaviour$StateArgumentPredicate;)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const CALLBACKS: [(&str, &str, &str); 7] = [
    ("emissiveRendering", PREDICATE, "emissiveRendering"),
    ("hasPostProcess", PREDICATE, "hasPostProcess"),
    ("isRedstoneConductor", PREDICATE, "isRedstoneConductor"),
    ("isSuffocating", PREDICATE, "isSuffocating"),
    ("isValidSpawn", SPAWN, "isValidSpawn"),
    ("isViewBlocking", PREDICATE, "isViewBlocking"),
    ("lightLevel", LIGHT, "lightEmission"),
];
const APPLY: &str = "(Ljava/lang/Object;)Ljava/lang/Object;";
const FLAG: &str = "()Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const PUSH: &str = "(Lnet/minecraft/world/level/material/PushReaction;)Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;";
const CONSTANT: &str = "mchyper/runtime/ConstantFunction";
const CONSTANT_APPLY: &str = "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;";

fn write(
    loader: &ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    receiver: ObjHandle,
    field: &str,
    value: JValue,
) -> Result<(), ClassLoadError> {
    // Properties.of() uses a zero-slot handle only when the class is absent.
    // Compiled consumers of a loaded class read the actual instance layout.
    if rt.heap.class_id_of(receiver) == Some(SHIM_CLASS_BLOCK_PROPERTIES) {
        set_object_prop(&mut lock(state), receiver, field, value);
    } else if !loader.set_instance_field_by_name(receiver, field, value, rt) {
        return Err(format!("missing {OWNER}.{field} on {receiver:?}").into());
    }
    Ok(())
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    for (method, field, enabled) in [
        ("noOcclusion", "canOcclude", false),
        ("noCollission", "hasCollision", false),
        (
            "requiresCorrectToolForDrops",
            "requiresCorrectToolForDrops",
            true,
        ),
        ("randomTicks", "isRandomlyTicking", true),
        ("forceSolidOn", "forceSolidOn", true),
        ("forceSolidOff", "forceSolidOff", true),
        ("air", "isAir", true),
        ("noTerrainParticles", "spawnTerrainParticles", false),
        ("dynamicShape", "dynamicShape", true),
        ("ignitedByLava", "ignitedByLava", true),
        ("replaceable", "replaceable", true),
    ] {
        reg_ctx(
            loader,
            state,
            count,
            OWNER,
            method,
            FLAG,
            move |loader, state, rt, args| {
                let receiver = recv_handle(args)?;
                write(
                    loader,
                    state,
                    rt,
                    receiver,
                    field,
                    JValue::I32(i32::from(enabled)),
                )?;
                if method == "noCollission" {
                    write(loader, state, rt, receiver, "canOcclude", JValue::I32(0))?;
                }
                Ok(Some(JValue::Ref(receiver)))
            },
        );
    }
    for field in [
        "friction",
        "speedFactor",
        "jumpFactor",
        "destroyTime",
        "explosionResistance",
    ] {
        reg_ctx(
            loader,
            state,
            count,
            OWNER,
            field,
            ONE,
            move |loader, state, rt, args| {
                let receiver = recv_handle(args)?;
                let mut value = f32_arg(args, 1)?;
                if field == "explosionResistance" && value <= 0.0 {
                    value = 0.0;
                }
                write(
                    loader,
                    state,
                    rt,
                    receiver,
                    field,
                    JValue::F64(value.into()),
                )?;
                Ok(Some(JValue::Ref(receiver)))
            },
        );
    }
    reg_ctx(
        loader,
        state,
        count,
        OWNER,
        "instabreak",
        FLAG,
        |loader, _, rt, args| {
            loader.invoke_virtual(recv_handle(args)?, "strength", ONE, &[JValue::F64(0.0)], rt)
        },
    );
    for (descriptor, resistance_index) in [(ONE, 1), (TWO, 2)] {
        reg_ctx(
            loader,
            state,
            count,
            OWNER,
            "strength",
            descriptor,
            move |loader, state, rt, args| {
                let receiver = recv_handle(args)?;
                if args.len() != resistance_index + 1 {
                    return Err(
                        format!("wrong argument count for {OWNER}.strength{descriptor}").into(),
                    );
                }
                let time = f32_arg(args, 1)?;
                let resistance = f32_arg(args, resistance_index)?;
                // Math.max(0.0F, resistance) propagates NaN and maps -0 to +0.
                let resistance = if resistance <= 0.0 { 0.0 } else { resistance };
                write(
                    loader,
                    state,
                    rt,
                    receiver,
                    "destroyTime",
                    JValue::F64(time.into()),
                )?;
                write(
                    loader,
                    state,
                    rt,
                    receiver,
                    "explosionResistance",
                    JValue::F64(resistance.into()),
                )?;
                Ok(Some(JValue::Ref(receiver)))
            },
        );
    }

    // Keep the capture on the callback. A caller can retain and invoke an
    // earlier function after replacing the color on this same builder.
    reg(
        loader,
        state,
        count,
        CONSTANT,
        "apply",
        CONSTANT_APPLY,
        |_, _, args| {
            let [color, _block_state] = args else {
                return Err("constant function requires a capture and an argument".into());
            };
            Ok(Some(*color))
        },
    );
    // Register both overloads so descriptor-tolerant lookup cannot interpret
    // the unrelated DyeColor overload as a constant MapColor.
    for (method, descriptor, field) in [
        ("mapColor", COLOR, "mapColor"),
        ("mapColor", FUNCTION, "mapColor"),
        ("sound", SOUND, "soundType"),
        ("pushReaction", PUSH, "pushReaction"),
    ]
    .into_iter()
    .chain(CALLBACKS)
    {
        reg_ctx(
            loader,
            state,
            count,
            OWNER,
            method,
            descriptor,
            move |loader, state, rt, args| {
                let receiver = recv_handle(args)?;
                let [_, value @ (JValue::Ref(_) | JValue::Null)] = args else {
                    return Err(format!("{OWNER}.{method} requires one reference").into());
                };
                let stored = if descriptor == COLOR {
                    let lambda = CapturedLambda {
                        owner: CONSTANT.into(),
                        name: "apply".into(),
                        descriptor: CONSTANT_APPLY.into(),
                        sam_name: "apply".into(),
                        sam_descriptor: APPLY.into(),
                        interface_name: "java/util/function/Function".into(),
                        ref_kind: 6, // REF_invokeStatic
                        captured: vec![*value],
                    };
                    JValue::Ref(loader.capture_lambda(lambda, rt))
                } else {
                    *value
                };
                write(loader, state, rt, receiver, field, stored)?;
                Ok(Some(JValue::Ref(receiver)))
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn properties(loader: &mut ModClassLoader, rt: &mut McRuntime) -> ObjHandle {
        loader
            .invoke_static(OWNER, "of", &format!("()L{OWNER};"), &[], rt)
            .unwrap()
            .and_then(JValue::as_ref)
            .unwrap()
    }

    #[test]
    #[ignore = "requires MCHYPER_MAPPED_SERVER_JAR with Minecraft 1.21.1 mapped classes"]
    fn mapped_properties_expose_mutations_to_compiled_field_reads() {
        use crate::platform_loader::PlatformClassIndex;

        let jar = std::env::var_os("MCHYPER_MAPPED_SERVER_JAR").unwrap();
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        loader.set_platform_index(Arc::new(PlatformClassIndex::from_jars(vec![jar.into()])));
        let mut rt = McRuntime::new();
        let p = properties(&mut loader, &mut rt);
        let wood = loader
            .resolve_static_field_shim(
                "net/minecraft/world/level/block/SoundType",
                "WOOD",
                "Lnet/minecraft/world/level/block/SoundType;",
                &mut rt,
            )
            .unwrap();
        assert!(wood.as_ref().is_some());
        let strength = [JValue::F64(-2.0), JValue::F64(5.0)];
        assert_eq!(
            loader.invoke_virtual(p, "strength", TWO, &strength, &mut rt),
            Ok(Some(JValue::Ref(p)))
        );
        assert_eq!(
            loader.invoke_virtual(p, "sound", SOUND, &[wood], &mut rt),
            Ok(Some(JValue::Ref(p)))
        );
        for (field, value) in [
            ("destroyTime", strength[0]),
            ("explosionResistance", strength[1]),
            ("soundType", wood),
        ] {
            assert_eq!(
                loader.get_instance_field_by_name(p, field, &rt),
                Some(value),
                "{field}"
            );
        }
    }

    #[test]
    #[ignore = "requires MCHYPER_MAPPED_SERVER_JAR and MCHYPER_CONSTRUCTOR_RUN"]
    fn callback_setters_match_original_field_writes() {
        use crate::platform_loader::PlatformClassIndex;
        let jar = std::env::var_os("MCHYPER_MAPPED_SERVER_JAR").unwrap();
        let index = PlatformClassIndex::from_jars(vec![jar.into()]);
        let run = std::path::PathBuf::from(std::env::var_os("MCHYPER_CONSTRUCTOR_RUN").unwrap());
        let libraries = std::fs::read_to_string(run.join("libraries.tsv")).unwrap();
        let platform = Arc::new(PlatformClassIndex::from_jars(
            libraries
                .lines()
                .map(|row| std::path::PathBuf::from(row.split_once('\t').unwrap().1))
                .collect::<Vec<_>>(),
        ));
        for original in [true, false] {
            let mut loader = ModClassLoader::new();
            let (_, probe) = register_default_mod_shims_with_probe(&mut loader);
            let mut rt = McRuntime::new();
            loader.set_platform_index(platform.clone());
            let p = if original {
                // Explicit definitions execute the original methods. Allocate
                // only the receiver so construction cannot mask a setter error.
                loader
                    .define_class_bytes(&index.load_class_bytes(OWNER).unwrap())
                    .unwrap();
                loader.new_instance(OWNER, &mut rt).unwrap()
            } else {
                properties(&mut loader, &mut rt)
            };
            let read = |loader: &ModClassLoader, rt: &McRuntime, field: &str| {
                if original {
                    loader.get_instance_field_by_name(p, field, rt).unwrap()
                } else {
                    probe.object_prop(p, field)
                }
            };
            let mut stored = Vec::new();
            for (method, desc, field) in CALLBACKS {
                let callback = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
                assert_eq!(
                    loader.invoke_virtual(p, method, desc, &[callback], &mut rt),
                    Ok(Some(JValue::Ref(p)))
                );
                stored.push((field, callback));
            }
            loader
                .invoke_virtual(p, "strength", ONE, &[JValue::F64(7.0)], &mut rt)
                .unwrap();
            assert_eq!(read(&loader, &rt, "explosionResistance"), JValue::F64(7.0));
            assert_eq!(
                loader.invoke_virtual(p, "instabreak", FLAG, &[], &mut rt),
                Ok(Some(JValue::Ref(p)))
            );
            for (field, value) in stored {
                assert_eq!(
                    read(&loader, &rt, field),
                    value,
                    "{field} original={original}"
                );
            }
            for field in ["explosionResistance", "destroyTime"] {
                assert_eq!(read(&loader, &rt, field), JValue::F64(0.0));
            }
        }
    }

    #[test]
    fn chained_flags_and_scalar_setters_update_the_same_receiver() {
        let mut loader = ModClassLoader::new();
        let (_, probe) = register_default_mod_shims_with_probe(&mut loader);
        let mut rt = McRuntime::new();
        let p = properties(&mut loader, &mut rt);
        let other = properties(&mut loader, &mut rt);
        for (method, field, value) in [
            ("noOcclusion", "canOcclude", 0),
            ("noCollission", "hasCollision", 0),
            ("randomTicks", "isRandomlyTicking", 1),
            ("forceSolidOn", "forceSolidOn", 1),
            (
                "requiresCorrectToolForDrops",
                "requiresCorrectToolForDrops",
                1,
            ),
            ("dynamicShape", "dynamicShape", 1),
            ("ignitedByLava", "ignitedByLava", 1),
            ("forceSolidOff", "forceSolidOff", 1),
            ("noTerrainParticles", "spawnTerrainParticles", 0),
            ("air", "isAir", 1),
            ("replaceable", "replaceable", 1),
        ] {
            assert_eq!(
                loader
                    .invoke_virtual(p, method, FLAG, &[], &mut rt)
                    .unwrap(),
                Some(JValue::Ref(p))
            );
            assert_eq!(probe.object_prop(p, field), JValue::I32(value));
            assert_eq!(probe.object_prop(other, field), JValue::Null);
        }
        let reaction = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
        loader
            .invoke_virtual(p, "pushReaction", PUSH, &[reaction], &mut rt)
            .unwrap();
        assert_eq!(probe.object_prop(p, "pushReaction"), reaction);
        for field in [
            "friction",
            "speedFactor",
            "jumpFactor",
            "destroyTime",
            "explosionResistance",
        ] {
            loader
                .invoke_virtual(p, field, ONE, &[JValue::F64(-2.5)], &mut rt)
                .unwrap();
            let expected = if field == "explosionResistance" {
                0.0
            } else {
                -2.5
            };
            assert_eq!(probe.object_prop(p, field), JValue::F64(expected));
        }
    }

    #[test]
    fn strength_clamps_only_resistance_and_keeps_prior_writes_on_bad_input() {
        let mut loader = ModClassLoader::new();
        let (_, probe) = register_default_mod_shims_with_probe(&mut loader);
        let mut rt = McRuntime::new();
        let p = properties(&mut loader, &mut rt);
        let other = properties(&mut loader, &mut rt);
        for (time, second, expected) in [
            (3.5, Some(7.25), 7.25_f64),
            (-2.0, Some(5.0), 5.0),
            (2.0, Some(-5.0), 0.0),
            (4.75, None, 4.75),
            (-3.0, None, 0.0),
            (-0.0, None, 0.0),
            (2.0, Some(f64::NAN), f64::NAN),
        ] {
            let mut args = vec![JValue::F64(time)];
            args.extend(second.map(JValue::F64));
            let desc = if second.is_some() { TWO } else { ONE };
            assert_eq!(
                loader.invoke_virtual(p, "strength", desc, &args, &mut rt),
                Ok(Some(JValue::Ref(p)))
            );
            let JValue::F64(destroy) = probe.object_prop(p, "destroyTime") else {
                panic!()
            };
            let JValue::F64(resistance) = probe.object_prop(p, "explosionResistance") else {
                panic!()
            };
            assert_eq!(destroy.to_bits(), time.to_bits());
            if expected.is_nan() {
                assert!(resistance.is_nan());
            } else {
                assert_eq!(resistance.to_bits(), expected.to_bits());
            }
        }
        assert!(
            loader
                .invoke_virtual(
                    p,
                    "strength",
                    TWO,
                    &[JValue::F64(77.0), JValue::Null],
                    &mut rt
                )
                .is_err()
        );
        assert_eq!(probe.object_prop(p, "destroyTime"), JValue::F64(2.0));
        assert_eq!(probe.object_prop(other, "destroyTime"), JValue::Null);
    }

    #[test]
    fn map_color_captures_survive_replacement_and_sound_preserves_identity() {
        let mut loader = ModClassLoader::new();
        let (_, probe) = register_default_mod_shims_with_probe(&mut loader);
        let mut rt = McRuntime::new();
        let p = properties(&mut loader, &mut rt);
        let other = properties(&mut loader, &mut rt);
        let red = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
        let blue = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
        let wood = JValue::Ref(rt.heap.alloc_instance(ClassId::OBJECT, 0));
        let mut captures = Vec::new();
        for color in [red, blue, JValue::Null] {
            assert_eq!(
                loader.invoke_virtual(p, "mapColor", COLOR, &[color], &mut rt),
                Ok(Some(JValue::Ref(p)))
            );
            captures.push((probe.object_prop(p, "mapColor"), color));
        }
        for &(function, color) in &captures {
            assert_eq!(
                invoke_function(&mut loader, &mut rt, function, JValue::Null).unwrap(),
                color
            );
        }
        let first = captures[0].0;
        assert_eq!(
            loader.invoke_virtual(p, "mapColor", FUNCTION, &[first], &mut rt),
            Ok(Some(JValue::Ref(p)))
        );
        let dye = format!("(Lnet/minecraft/world/item/DyeColor;)L{OWNER};");
        assert!(
            loader
                .invoke_virtual(p, "mapColor", &dye, &[JValue::Null], &mut rt)
                .is_err()
        );
        for sound in [wood, JValue::Null] {
            assert_eq!(
                loader.invoke_virtual(p, "sound", SOUND, &[sound], &mut rt),
                Ok(Some(JValue::Ref(p)))
            );
            assert_eq!(probe.object_prop(p, "soundType"), sound);
        }
        assert_eq!(probe.object_prop(p, "mapColor"), first);
        assert_eq!(probe.object_prop(other, "mapColor"), JValue::Null);
    }
}
