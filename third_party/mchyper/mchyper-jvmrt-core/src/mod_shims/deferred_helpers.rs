//! Bridge erased DeferredRegister receivers to NeoForge's original factory bodies.

use super::*;
use crate::mod_shims::registries::register_deferred_holder;
use crate::mod_shims::resource_location::alloc_location;
use crate::classloader::{CapturedLambda, SHIM_CLASS_ITEM_PROPERTIES};

const BASE: &str = "net/neoforged/neoforge/registries/DeferredRegister";
const BLOCKS: &str = "net/neoforged/neoforge/registries/DeferredRegister$Blocks";
const ITEMS: &str = "net/neoforged/neoforge/registries/DeferredRegister$Items";
const BLOCK_PROPS: &str = "net/minecraft/world/level/block/state/BlockBehaviour$Properties";
const ITEM_PROPS: &str = "net/minecraft/world/item/Item$Properties";
const GET: &str = "()Ljava/lang/Object;";

fn defaults(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    owner: &str,
) -> Result<JValue, ClassLoadError> {
    if owner == BLOCKS {
        return loader
            .invoke_static(BLOCK_PROPS, "of", &format!("()L{BLOCK_PROPS};"), &[], rt)?
            .ok_or_else(|| {
                "BlockBehaviour.Properties.of returned void"
                    .to_owned()
                    .into()
            });
    }
    let props = if loader.ensure_class_loaded(ITEM_PROPS) {
        loader.new_instance(ITEM_PROPS, rt)?
    } else {
        rt.heap.alloc_instance(SHIM_CLASS_ITEM_PROPERTIES, 0)
    };
    loader.invoke_constructor(props, ITEM_PROPS, "()V", &[], rt)?;
    Ok(JValue::Ref(props))
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    for (owner, method, callback, props, holder, body) in [
        (
            BLOCKS,
            "registerBlock",
            "Function",
            BLOCK_PROPS,
            "DeferredBlock",
            "(Ljava/util/function/Function;Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;)Lnet/minecraft/world/level/block/Block;",
        ),
        (
            ITEMS,
            "registerSimpleBlockItem",
            "Supplier",
            ITEM_PROPS,
            "DeferredItem",
            "(Ljava/util/function/Supplier;Lnet/minecraft/world/item/Item$Properties;Lnet/minecraft/resources/ResourceLocation;)Lnet/minecraft/world/item/BlockItem;",
        ),
    ] {
        for target in [BASE, owner] {
            for extra in [String::new(), format!("L{props};")] {
                let desc = format!(
                    "(Ljava/lang/String;Ljava/util/function/{callback};{extra})Lnet/neoforged/neoforge/registries/{holder};"
                );
                reg_ctx(
                    loader,
                    state,
                    count,
                    target,
                    method,
                    &desc,
                    move |loader, state, rt, args| {
                        let register = recv_handle(args)?;
                        let path = str_arg(rt, args, 1)?;
                        let factory = *args
                            .get(2)
                            .ok_or_else(|| format!("missing {method} callback"))?;
                        // javac's lambda ordinal changes across builds. Require a unique
                        // implementation with the expected captures and return type.
                        loader.ensure_class_loaded(owner);
                        let class = loader
                            .loaded_class(owner)
                            .ok_or_else(|| ClassLoadError::ClassNotFound(owner.into()))?;
                        let prefix = format!("lambda${method}$");
                        let mut bodies = class.methods.iter().filter(|m| {
                            m.is_static
                                && m.descriptor == body
                                && m.name.starts_with(&prefix)
                                && !m.code.is_empty()
                        });
                        let name = bodies
                            .next()
                            .filter(|_| bodies.next().is_none())
                            .ok_or_else(|| {
                                ClassLoadError::MethodNotFound(format!("{owner}.{prefix}*{body}"))
                            })?
                            .name
                            .clone();
                        let properties = match args.get(3) {
                            Some(value) => *value,
                            None => defaults(loader, rt, owner)?,
                        };
                        let mut captured = vec![factory, properties];
                        if owner == ITEMS {
                            // Items.register takes Function<ResourceLocation, I>.
                            // Bind the key here so the holder can call Supplier.get().
                            let mut st = lock(state);
                            let ns = st
                                .registries.deferred_registers
                                .get(&register.0)
                                .ok_or_else(|| "missing item register".to_owned())?
                                .namespace
                                .clone();
                            captured.push(alloc_location(rt, &mut st, ns, path.clone()));
                        }
                        let supplier = loader.capture_lambda(
                            CapturedLambda {
                                owner: owner.into(),
                                name,
                                descriptor: body.into(),
                                sam_name: "get".into(),
                                sam_descriptor: GET.into(),
                                interface_name: "java/util/function/Supplier".into(),
                                ref_kind: 6, // REF_invokeStatic
                                captured,
                            },
                            rt,
                        );
                        Ok(Some(register_deferred_holder(
                            rt,
                            &mut lock(state),
                            register,
                            path,
                            Some(JValue::Ref(supplier)),
                            None,
                        )?))
                    },
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform_loader::PlatformClassIndex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    #[ignore = "requires MCHYPER_NEOFORGE_JAR (21.1.268 universal)"]
    fn original_factories_are_lazy_preserve_identity_and_propagate_throws() {
        let jar = std::env::var_os("MCHYPER_NEOFORGE_JAR").unwrap();
        let mut loader = ModClassLoader::new();
        let (mut count, probe) = register_default_mod_shims_with_probe(&mut loader);
        loader.set_platform_index(Arc::new(PlatformClassIndex::from_jars(vec![jar.into()])));
        let mut rt = McRuntime::new();
        let ns = JValue::Ref(rt.heap.alloc_string("proof".to_owned()));
        let blocks = loader
            .invoke_static(
                BASE,
                "createBlocks",
                &format!("(Ljava/lang/String;)L{BLOCKS};"),
                &[ns],
                &mut rt,
            )
            .unwrap()
            .and_then(JValue::as_ref)
            .unwrap();
        let items = loader
            .invoke_static(
                BASE,
                "createItems",
                &format!("(Ljava/lang/String;)L{ITEMS};"),
                &[ns],
                &mut rt,
            )
            .unwrap()
            .and_then(JValue::as_ref)
            .unwrap();
        let block = rt.heap.alloc_instance(SHIM_CLASS_BLOCK, 0);
        let bp = defaults(&mut loader, &mut rt, BLOCKS).unwrap();
        let ip = defaults(&mut loader, &mut rt, ITEMS).unwrap();
        probe.set_object_prop(ip.as_ref().unwrap(), "max_stack_size", JValue::I32(13));
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let marker = rt.heap.alloc_instance(SHIM_CLASS_ILLEGAL_STATE, 0);
        let apply = "(Ljava/lang/Object;)Ljava/lang/Object;";
        reg_ctx(
            &mut loader,
            &probe.state,
            &mut count,
            "proof/Factory",
            "apply",
            apply,
            move |loader, _, rt, args| {
                seen.fetch_add(1, Ordering::SeqCst);
                if args != [bp] {
                    assert_eq!(args.len(), 1);
                    assert!(!is_null_value(args[0]));
                    return Err(loader.thrown(marker, rt));
                }
                Ok(Some(JValue::Ref(block)))
            },
        );
        let failures = calls.clone();
        reg_ctx(
            &mut loader,
            &probe.state,
            &mut count,
            "proof/Factory",
            "get",
            GET,
            move |loader, _, rt, _| {
                failures.fetch_add(1, Ordering::SeqCst);
                Err(loader.thrown(marker, rt))
            },
        );
        let callback = |name: &str, desc: &str, iface: &str| CapturedLambda {
            owner: "proof/Factory".into(),
            name: name.into(),
            descriptor: desc.into(),
            sam_name: name.into(),
            sam_descriptor: desc.into(),
            interface_name: format!("java/util/function/{iface}"),
            ref_kind: 6,
            captured: vec![],
        };
        let f = JValue::Ref(loader.capture_lambda(callback("apply", apply, "Function"), &mut rt));
        let bad = JValue::Ref(loader.capture_lambda(callback("get", GET, "Supplier"), &mut rt));
        let key = JValue::Ref(rt.heap.alloc_string("stone".to_owned()));
        let other = JValue::Ref(rt.heap.alloc_string("broken".to_owned()));
        let b = loader.invoke_virtual(blocks, "registerBlock",
            &format!("(Ljava/lang/String;Ljava/util/function/Function;L{BLOCK_PROPS};)Lnet/neoforged/neoforge/registries/DeferredBlock;"),
            &[key, f, bp], &mut rt).unwrap().unwrap();
        let i = loader.invoke_virtual(items, "registerSimpleBlockItem",
            &format!("(Ljava/lang/String;Ljava/util/function/Supplier;L{ITEM_PROPS};)Lnet/neoforged/neoforge/registries/DeferredItem;"),
            &[key, b, ip], &mut rt).unwrap().and_then(JValue::as_ref).unwrap();
        let broken = loader.invoke_virtual(items, "registerSimpleBlockItem",
            "(Ljava/lang/String;Ljava/util/function/Supplier;)Lnet/neoforged/neoforge/registries/DeferredItem;",
            &[other, bad], &mut rt).unwrap().and_then(JValue::as_ref).unwrap();
        let broken_block = loader.invoke_virtual(blocks, "registerBlock",
            "(Ljava/lang/String;Ljava/util/function/Function;)Lnet/neoforged/neoforge/registries/DeferredBlock;",
            &[other, f], &mut rt).unwrap().and_then(JValue::as_ref).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(rt.registered_block_suppliers[0].0, "proof:stone");
        let item = loader
            .invoke_virtual(i, "get", GET, &[], &mut rt)
            .unwrap()
            .and_then(JValue::as_ref)
            .unwrap();
        assert_eq!(rt.block_item_targets.get(&item.0), Some(&block.0));
        assert_eq!(probe.object_prop(item, "max_stack_size"), JValue::I32(13));
        assert_eq!(
            loader.invoke_virtual(i, "value", GET, &[], &mut rt),
            Ok(Some(JValue::Ref(item)))
        );
        assert_eq!(
            loader.invoke_virtual(b.as_ref().unwrap(), "get", GET, &[], &mut rt),
            Ok(Some(JValue::Ref(block)))
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        for (expected, holder) in [(2, broken_block), (3, broken)] {
            assert!(
                matches!(loader.invoke_virtual(holder, "get", GET, &[], &mut rt),
                Err(ClassLoadError::JavaException {object, ..}) if object == marker)
            );
            assert_eq!(calls.load(Ordering::SeqCst), expected);
        }
        assert_eq!(rt.block_item_targets.len(), 1);
    }
}
