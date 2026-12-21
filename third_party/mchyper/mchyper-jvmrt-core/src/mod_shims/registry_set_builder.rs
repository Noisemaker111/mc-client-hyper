//! RegistrySetBuilder collects RegistryStub records. Only a later build
//! applies the bootstraps, so these methods never resolve or run a callback.

use super::*;
use crate::classloader::SHIM_CLASS_REGISTRY_STUB;
use crate::heap::CLASS_ARRAY_LIST;

const OWNER: &str = "net/minecraft/core/RegistrySetBuilder";
const ADD: &str = "(Lnet/minecraft/resources/ResourceKey;Lnet/minecraft/core/RegistrySetBuilder$RegistryBootstrap;)Lnet/minecraft/core/RegistrySetBuilder;";
const ADD_WITH_LIFECYCLE: &str = "(Lnet/minecraft/resources/ResourceKey;Lcom/mojang/serialization/Lifecycle;Lnet/minecraft/core/RegistrySetBuilder$RegistryBootstrap;)Lnet/minecraft/core/RegistrySetBuilder;";
const LIFECYCLE: &str = "com/mojang/serialization/Lifecycle";
const STABLE: &str = "()Lcom/mojang/serialization/Lifecycle;";

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    reg(
        loader,
        state,
        count,
        OWNER,
        "<init>",
        "()V",
        |state, rt, args| {
            let receiver = recv_handle(args)?;
            if args.len() != 1 {
                return Err("RegistrySetBuilder constructor takes no arguments".to_owned());
            }
            let entries = rt.heap.alloc_instance(CLASS_ARRAY_LIST, 0);
            rt.heap
                .set_field(receiver, 0, JValue::Ref(entries))
                .map_err(|e| format!("cannot initialize RegistrySetBuilder.entries: {e:?}"))?;
            lock(state).collections.lists.insert(entries.0, Vec::new());
            Ok(None)
        },
    );
    // Keep both overloads in the same dispatch table. A single entry per
    // table would allow the loader's descriptor fallback to pick the wrong one.
    reg_ctx(
        loader,
        state,
        count,
        OWNER,
        "add",
        ADD_WITH_LIFECYCLE,
        |_, state, rt, args| {
            let receiver = recv_handle(args)?;
            let [_, key, lifecycle, bootstrap] = args else {
                return Err(
                    "RegistrySetBuilder.add requires key, lifecycle and bootstrap"
                        .to_owned()
                        .into(),
                );
            };
            // The record constructor stores even explicit nulls verbatim.
            let fields = [*key, *lifecycle, *bootstrap];
            if !fields
                .iter()
                .all(|v| matches!(v, JValue::Ref(_) | JValue::Null))
            {
                return Err("RegistrySetBuilder.add requires reference arguments"
                    .to_owned()
                    .into());
            }
            let entries = rt
                .heap
                .get_field(receiver, 0)
                .map_err(|e| format!("cannot read RegistrySetBuilder.entries: {e:?}"))?
                .as_ref()
                .ok_or_else(|| "uninitialized RegistrySetBuilder".to_owned())?;
            let mut st = lock(state);
            let list = st
                .collections.lists
                .get_mut(&entries.0)
                .ok_or_else(|| "missing RegistrySetBuilder.entries list".to_owned())?;
            let stub = rt
                .heap
                .alloc_instance(SHIM_CLASS_REGISTRY_STUB, fields.len());
            for (slot, value) in fields.into_iter().enumerate() {
                rt.heap
                    .set_field(stub, slot, value)
                    .map_err(|e| format!("cannot write RegistryStub field {slot}: {e:?}"))?;
            }
            list.push(JValue::Ref(stub));
            Ok(Some(JValue::Ref(receiver)))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        OWNER,
        "add",
        ADD,
        |loader, _, rt, args| {
            let receiver = recv_handle(args)?;
            let [_, key, bootstrap] = args else {
                return Err("RegistrySetBuilder.add requires key and bootstrap"
                    .to_owned()
                    .into());
            };
            // Match the invokestatic followed by invokevirtual in 1.21.1.
            let stable = loader
                .invoke_static(LIFECYCLE, "stable", STABLE, &[], rt)?
                .ok_or_else(|| "Lifecycle.stable returned void".to_owned())?;
            loader.invoke_virtual(
                receiver,
                "add",
                ADD_WITH_LIFECYCLE,
                &[*key, stable, *bootstrap],
                rt,
            )
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classloader::CapturedLambda;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const RUN: &str = "(Lnet/minecraft/data/worldgen/BootstrapContext;)V";

    fn setup() -> (ModClassLoader, McRuntime) {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        // Caller has a CONSTANT_Class for RegistrySetBuilder at #6. The
        // builder itself must be allocatable with no game class installed.
        let mut bytes = vec![0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 65, 0, 7];
        for (index, name) in [(1, "Caller"), (3, "java/lang/Object"), (5, OWNER)] {
            bytes.extend([1, 0, name.len() as u8]);
            bytes.extend(name.as_bytes());
            bytes.extend([7, 0, index]);
        }
        bytes.extend([0, 0x21, 0, 2, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0]);
        loader.define_class_bytes(&bytes).unwrap();
        (loader, McRuntime::new())
    }

    fn builder(loader: &mut ModClassLoader, rt: &mut McRuntime) -> (ObjHandle, ObjHandle) {
        let b = ObjHandle(loader.native_new_obj("Caller", 6, rt).unwrap() as i32);
        loader.invoke_constructor(b, OWNER, "()V", &[], rt).unwrap();
        (b, rt.heap.get_field(b, 0).unwrap().as_ref().unwrap())
    }

    fn callback(loader: &mut ModClassLoader, rt: &mut McRuntime, name: &str) -> JValue {
        JValue::Ref(loader.capture_lambda(
            CapturedLambda {
                owner: "Probe".into(),
                name: name.into(),
                descriptor: RUN.into(),
                sam_name: "run".into(),
                sam_descriptor: RUN.into(),
                interface_name: "net/minecraft/core/RegistrySetBuilder$RegistryBootstrap".into(),
                ref_kind: 6,
                captured: vec![],
            },
            rt,
        ))
    }

    #[test]
    fn add_keeps_order_duplicates_and_deferred_callback_identity() {
        let (mut loader, mut rt) = setup();
        let (b, entries) = builder(&mut loader, &mut rt);
        let (_, other) = builder(&mut loader, &mut rt);
        let first = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_RESOURCE_KEY, 0));
        let second = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_RESOURCE_KEY, 0));
        let stable = JValue::Ref(rt.heap.alloc_instance(crate::heap::CLASS_OBJECT, 0));
        let experimental = JValue::Ref(rt.heap.alloc_instance(crate::heap::CLASS_OBJECT, 0));
        loader.register_native_shim(
            LIFECYCLE,
            "stable",
            STABLE,
            Arc::new(move |_, _| Ok(Some(stable))),
        );
        let calls = Arc::new(AtomicUsize::new(0));
        let observed = calls.clone();
        loader.register_native_shim(
            "Probe",
            "fail",
            RUN,
            Arc::new(move |_, _| {
                observed.fetch_add(1, Ordering::SeqCst);
                Err("control".to_owned())
            }),
        );
        let a = callback(&mut loader, &mut rt, "fail");
        let c = callback(&mut loader, &mut rt, "other");

        // Same sequence as the mapped Java reflection probe. A duplicate
        // makes a fresh stub and an explicit null does not select stable.
        for (desc, args) in [
            (ADD, &[first, a][..]),
            (ADD_WITH_LIFECYCLE, &[second, experimental, c][..]),
            (ADD, &[first, a][..]),
            (ADD_WITH_LIFECYCLE, &[JValue::Null; 3][..]),
        ] {
            assert_eq!(
                loader
                    .invoke_virtual(b, "add", desc, args, &mut rt)
                    .unwrap(),
                Some(JValue::Ref(b))
            );
        }
        for (list, size) in [(entries, 4), (other, 0)] {
            assert_eq!(
                loader
                    .invoke_virtual(list, "size", "()I", &[], &mut rt)
                    .unwrap(),
                Some(JValue::I32(size))
            );
        }
        let expected = [
            [first, stable, a],
            [second, experimental, c],
            [first, stable, a],
            [JValue::Null; 3],
        ];
        let mut stubs = Vec::new();
        for (i, fields) in expected.into_iter().enumerate() {
            let stub = loader
                .invoke_virtual(
                    entries,
                    "get",
                    "(I)Ljava/lang/Object;",
                    &[JValue::I32(i as i32)],
                    &mut rt,
                )
                .unwrap()
                .unwrap()
                .as_ref()
                .unwrap();
            assert_eq!(rt.heap.class_id_of(stub), Some(SHIM_CLASS_REGISTRY_STUB));
            assert_eq!(
                [0, 1, 2].map(|slot| rt.heap.get_field(stub, slot).unwrap()),
                fields
            );
            stubs.push(stub);
        }
        assert_ne!(stubs[0], stubs[2]);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let saved = rt.heap.get_field(stubs[0], 2).unwrap().as_ref().unwrap();
        assert!(matches!(
            loader.invoke_virtual(saved, "run", RUN, &[JValue::Null], &mut rt),
            Err(ClassLoadError::NativeBridgeError(message)) if message == "control"
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn missing_lifecycle_provider_and_bad_arguments_do_not_append() {
        let (mut loader, mut rt) = setup();
        let (b, entries) = builder(&mut loader, &mut rt);
        let key = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_RESOURCE_KEY, 0));
        let cb = callback(&mut loader, &mut rt, "unused");
        loader
            .invoke_virtual(
                b,
                "add",
                ADD_WITH_LIFECYCLE,
                &[key, JValue::Null, cb],
                &mut rt,
            )
            .unwrap();
        assert!(matches!(
            loader.invoke_virtual(b, "add", ADD, &[key, cb], &mut rt),
            Err(ClassLoadError::ClassNotFound(name)) if name == LIFECYCLE
        ));
        for args in [&[key, cb][..], &[key, JValue::I32(7), cb][..]] {
            assert!(matches!(
                loader.invoke_virtual(b, "add", ADD_WITH_LIFECYCLE, args, &mut rt),
                Err(ClassLoadError::NativeBridgeError(_))
            ));
        }
        assert_eq!(
            loader
                .invoke_virtual(entries, "size", "()I", &[], &mut rt)
                .unwrap(),
            Some(JValue::I32(1))
        );
        let build =
            "(Lnet/minecraft/core/RegistryAccess;)Lnet/minecraft/core/HolderLookup$Provider;";
        assert!(
            loader
                .invoke_virtual(b, "build", build, &[JValue::Null], &mut rt)
                .is_err()
        );
    }
}
