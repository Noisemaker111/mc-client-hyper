//! Shims standing in for Brigadier builders, `Commands` and `CommandSourceStack`.

use super::*;

pub(super) fn alloc_literal_builder(
    rt: &mut McRuntime,
    state: &mut ShimState,
    literal: JValue,
) -> JValue {
    let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
    let children = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
    state.collections.lists.insert(children.0, Vec::new());
    let props = state.object_props.entry(handle.0).or_default();
    props.insert("literal".to_owned(), literal);
    props.insert("children".to_owned(), JValue::Ref(children));
    JValue::Ref(handle)
}

pub(super) fn alloc_argument_builder(
    rt: &mut McRuntime,
    state: &mut ShimState,
    name: JValue,
    argument_type: JValue,
) -> JValue {
    let handle = rt.heap.alloc_instance(ClassId::OBJECT, 0);
    let children = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
    state.collections.lists.insert(children.0, Vec::new());
    let props = state.object_props.entry(handle.0).or_default();
    props.insert("literal".to_owned(), name);
    props.insert("name".to_owned(), name);
    props.insert("argument_type".to_owned(), argument_type);
    props.insert("children".to_owned(), JValue::Ref(children));
    JValue::Ref(handle)
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {


    // ---- Thin Native Host-Boundary: commands / server / loader lifecycle ----
    reg(loader, state, count, "net/minecraft/commands/Commands", "literal", "(Ljava/lang/String;)Lcom/mojang/brigadier/builder/LiteralArgumentBuilder;", |state, rt, args| {
        let literal = args.first().copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        Ok(Some(alloc_literal_builder(rt, &mut st, literal)))
    });
    for owner in [
        "com/mojang/brigadier/builder/LiteralArgumentBuilder",
        "com/mojang/brigadier/builder/ArgumentBuilder",
    ] {
        for desc in [
            "(Ljava/util/function/Predicate;)Lcom/mojang/brigadier/builder/LiteralArgumentBuilder;",
            "(Ljava/util/function/Predicate;)Lcom/mojang/brigadier/builder/ArgumentBuilder;",
        ] {
            reg(loader, state, count, owner, "requires", desc, |state, _, args| {
                let handle = recv_handle(args)?;
                let requirement = args.get(1).copied().unwrap_or(JValue::Null);
                lock(state).object_props.entry(handle.0).or_default().insert("requirement".to_owned(), requirement);
                Ok(Some(JValue::Ref(handle)))
            });
        }
        for desc in [
            "(Lcom/mojang/brigadier/builder/ArgumentBuilder;)Lcom/mojang/brigadier/builder/LiteralArgumentBuilder;",
            "(Lcom/mojang/brigadier/builder/ArgumentBuilder;)Lcom/mojang/brigadier/builder/ArgumentBuilder;",
        ] {
            reg(loader, state, count, owner, "then", desc, |state, _, args| {
                let handle = recv_handle(args)?;
                let child = args.get(1).copied().unwrap_or(JValue::Null);
                let mut st = lock(state);
                let children = st.object_props.get(&handle.0).and_then(|props| props.get("children")).and_then(|value| value.as_ref());
                if let Some(children) = children {
                    st.collections.lists.entry(children.0).or_default().push(child);
                }
                Ok(Some(JValue::Ref(handle)))
            });
        }
        for desc in [
            "(Lcom/mojang/brigadier/Command;)Lcom/mojang/brigadier/builder/LiteralArgumentBuilder;",
            "(Lcom/mojang/brigadier/Command;)Lcom/mojang/brigadier/builder/ArgumentBuilder;",
        ] {
            reg(loader, state, count, owner, "executes", desc, |state, _, args| {
                let handle = recv_handle(args)?;
                let command = args.get(1).copied().unwrap_or(JValue::Null);
                lock(state).object_props.entry(handle.0).or_default().insert("command".to_owned(), command);
                Ok(Some(JValue::Ref(handle)))
            });
        }
        reg(loader, state, count, owner, "getRequirement", "()Ljava/util/function/Predicate;", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(object_prop_get(&lock(state), handle, "requirement")))
        });
        reg(loader, state, count, owner, "getCommand", "()Lcom/mojang/brigadier/Command;", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(object_prop_get(&lock(state), handle, "command")))
        });
        reg(loader, state, count, owner, "getArguments", "()Ljava/util/Collection;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let existing = object_prop_get(&lock(state), handle, "children");
            if !is_null_value(existing) {
                return Ok(Some(existing));
            }
            let list = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
            let mut st = lock(state);
            st.collections.lists.insert(list.0, Vec::new());
            set_object_prop(&mut st, handle, "children", JValue::Ref(list));
            Ok(Some(JValue::Ref(list)))
        });
    }
    for owner in [
        "com/mojang/brigadier/builder/LiteralArgumentBuilder",
        "com/mojang/brigadier/builder/ArgumentBuilder",
    ] {
        reg(loader, state, count, owner, "getLiteral", "()Ljava/lang/String;", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(object_prop_get(&lock(state), handle, "literal")))
        });
    }
    reg(loader, state, count, "net/minecraft/commands/CommandSourceStack", "hasPermission", "(I)Z", |state, _, args| {
        let handle = recv_handle(args)?;
        let required = i32_arg(args, 1)?;
        let st = lock(state);
        let props = st.object_props.get(&handle.0);
        let level = props
            .and_then(|props| props.get("permission_level").or_else(|| props.get("permissionLevel")))
            .and_then(|value| value.as_i32())
            .unwrap_or(4);
        Ok(Some(JValue::I32(i32::from(level >= required))))
    });
    reg(loader, state, count, "net/minecraft/commands/CommandSourceStack", "withPermission", "(I)Lnet/minecraft/commands/CommandSourceStack;", |state, _, args| {
        let handle = recv_handle(args)?;
        let level = i32_arg(args, 1)?;
        lock(state).object_props.entry(handle.0).or_default().insert("permission_level".to_owned(), JValue::I32(level));
        Ok(Some(JValue::Ref(handle)))
    });

    // ---- Wave #3: top Pareto thin native host-boundary bridges ----
    // Commands / Brigadier argument builders.
    reg(loader, state, count, "net/minecraft/commands/Commands", "argument", "(Ljava/lang/String;Lcom/mojang/brigadier/arguments/ArgumentType;)Lcom/mojang/brigadier/builder/RequiredArgumentBuilder;", |state, rt, args| {
        let name = args.first().copied().unwrap_or(JValue::Null);
        let argument_type = args.get(1).copied().unwrap_or(JValue::Null);
        let mut st = lock(state);
        Ok(Some(alloc_argument_builder(rt, &mut st, name, argument_type)))
    });
    {
        let builder_owner = "com/mojang/brigadier/builder/RequiredArgumentBuilder";
        for return_owner in [
            "com/mojang/brigadier/builder/RequiredArgumentBuilder",
            "com/mojang/brigadier/builder/ArgumentBuilder",
        ] {
            let requires_desc = format!("(Ljava/util/function/Predicate;)L{return_owner};");
            reg(loader, state, count, builder_owner, "requires", &requires_desc, |state, _, args| {
                let handle = recv_handle(args)?;
                let requirement = args.get(1).copied().unwrap_or(JValue::Null);
                lock(state)
                    .object_props
                    .entry(handle.0)
                    .or_default()
                    .insert("requirement".to_owned(), requirement);
                Ok(Some(JValue::Ref(handle)))
            });
            let then_desc = format!("(Lcom/mojang/brigadier/builder/ArgumentBuilder;)L{return_owner};");
            reg(loader, state, count, builder_owner, "then", &then_desc, |state, rt, args| {
                let handle = recv_handle(args)?;
                let child = args.get(1).copied().unwrap_or(JValue::Null);
                let mut st = lock(state);
                let children = st
                    .object_props
                    .get(&handle.0)
                    .and_then(|props| props.get("children"))
                    .and_then(|value| value.as_ref())
                    .map(|children| children.0);
                if let Some(children) = children {
                    st.collections.lists.entry(children).or_default().push(child);
                } else {
                    let list = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
                    st.collections.lists.insert(list.0, vec![child]);
                    set_object_prop(&mut st, handle, "children", JValue::Ref(list));
                }
                Ok(Some(JValue::Ref(handle)))
            });
            let executes_desc = format!("(Lcom/mojang/brigadier/Command;)L{return_owner};");
            reg(loader, state, count, builder_owner, "executes", &executes_desc, |state, _, args| {
                let handle = recv_handle(args)?;
                let command = args.get(1).copied().unwrap_or(JValue::Null);
                lock(state)
                    .object_props
                    .entry(handle.0)
                    .or_default()
                    .insert("command".to_owned(), command);
                Ok(Some(JValue::Ref(handle)))
            });
            let suggests_desc = format!("(Lcom/mojang/brigadier/suggestion/SuggestionProvider;)L{return_owner};");
            reg(loader, state, count, builder_owner, "suggests", &suggests_desc, |state, _, args| {
                let handle = recv_handle(args)?;
                let provider = args.get(1).copied().unwrap_or(JValue::Null);
                lock(state)
                    .object_props
                    .entry(handle.0)
                    .or_default()
                    .insert("suggestion_provider".to_owned(), provider);
                Ok(Some(JValue::Ref(handle)))
            });
        }
        reg(loader, state, count, builder_owner, "getName", "()Ljava/lang/String;", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(object_prop_get(&lock(state), handle, "name")))
        });
        reg(loader, state, count, builder_owner, "getType", "()Lcom/mojang/brigadier/arguments/ArgumentType;", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(object_prop_get(&lock(state), handle, "argument_type")))
        });
        reg(loader, state, count, builder_owner, "getRequirement", "()Ljava/util/function/Predicate;", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(object_prop_get(&lock(state), handle, "requirement")))
        });
        reg(loader, state, count, builder_owner, "getCommand", "()Lcom/mojang/brigadier/Command;", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(object_prop_get(&lock(state), handle, "command")))
        });
        reg(loader, state, count, builder_owner, "getArguments", "()Ljava/util/Collection;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let existing = object_prop_get(&lock(state), handle, "children");
            if !is_null_value(existing) {
                return Ok(Some(existing));
            }
            let list = rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
            let mut st = lock(state);
            st.collections.lists.insert(list.0, Vec::new());
            set_object_prop(&mut st, handle, "children", JValue::Ref(list));
            Ok(Some(JValue::Ref(list)))
        });
        reg(loader, state, count, builder_owner, "getSuggestionsProvider", "()Lcom/mojang/brigadier/suggestion/SuggestionProvider;", |state, _, args| {
            let handle = recv_handle(args)?;
            Ok(Some(object_prop_get(&lock(state), handle, "suggestion_provider")))
        });
    }

    reg_ctx(
        loader,
        state,
        count,
        "net/minecraft/commands/CommandSourceStack",
        "sendSuccess",
        "(Ljava/util/function/Supplier;Z)V",
        |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let supplier = args.get(1).copied().unwrap_or(JValue::Null);
            let broadcast = bool_arg(args, 2);
            let message = if is_null_value(supplier) {
                JValue::Null
            } else {
                let supplier_handle = supplier.as_ref();
                match invoke_supplier(loader, rt, supplier) {
                    Ok(value) => value,
                    Err(err) => {
                        if supplier_handle.is_some_and(|handle| loader.lambda_of(handle).is_some()) {
                            return Err(err);
                        }
                        let st = lock(state);
                        let mut message = JValue::Null;
                        if let Some(handle) = supplier_handle {
                            let value = object_prop_get(&st, handle, "value");
                            let message_prop = object_prop_get(&st, handle, "message");
                            if !is_null_value(value) {
                                message = value;
                            } else if !is_null_value(message_prop) {
                                message = message_prop;
                            } else {
                                message = supplier;
                            }
                        }
                        message
                    }
                }
            };
            let mut st = lock(state);
            let props = st.object_props.entry(handle.0).or_default();
            props.insert("feedback".to_owned(), message);
            props.insert("last_feedback".to_owned(), message);
            props.insert("last_success".to_owned(), message);
            props.insert("last_broadcast".to_owned(), JValue::I32(i32::from(broadcast)));
            props.insert("has_feedback".to_owned(), JValue::I32(1));
            let success_count = props
                .get("success_count")
                .and_then(|value| value.as_i32())
                .unwrap_or(0)
                + 1;
            props.insert("success_count".to_owned(), JValue::I32(success_count));
            let feedback_count = props
                .get("feedback_count")
                .and_then(|value| value.as_i32())
                .unwrap_or(0)
                + 1;
            props.insert("feedback_count".to_owned(), JValue::I32(feedback_count));
            Ok(None)
        },
    );
    reg(
        loader,
        state,
        count,
        "net/minecraft/commands/CommandSourceStack",
        "sendFailure",
        "(Lnet/minecraft/network/chat/Component;)V",
        |state, _, args| {
            let handle = recv_handle(args)?;
            let message = args.get(1).copied().unwrap_or(JValue::Null);
            let mut st = lock(state);
            let props = st.object_props.entry(handle.0).or_default();
            props.insert("feedback".to_owned(), message);
            props.insert("last_feedback".to_owned(), message);
            props.insert("last_failure".to_owned(), message);
            props.insert("has_feedback".to_owned(), JValue::I32(1));
            let failure_count = props
                .get("failure_count")
                .and_then(|value| value.as_i32())
                .unwrap_or(0)
                + 1;
            props.insert("failure_count".to_owned(), JValue::I32(failure_count));
            let feedback_count = props
                .get("feedback_count")
                .and_then(|value| value.as_i32())
                .unwrap_or(0)
                + 1;
            props.insert("feedback_count".to_owned(), JValue::I32(feedback_count));
            Ok(None)
        },
    );

    reg(
        loader,
        state,
        count,
        "net/neoforged/neoforge/event/RegisterCommandsEvent",
        "getDispatcher",
        "()Lcom/mojang/brigadier/CommandDispatcher;",
        |state, rt, args| {
            let event = recv_handle(args)?;
            let existing = object_prop_get(&lock(state), event, "dispatcher");
            if !is_null_value(existing) {
                return Ok(Some(existing));
            }
            let dispatcher = rt.heap.alloc_instance(ClassId::OBJECT, 0);
            let commands = rt
                .heap
                .alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0);
            let mut st = lock(state);
            st.collections.lists.entry(commands.0).or_default();
            let props = st.object_props.entry(dispatcher.0).or_default();
            props.insert("event".to_owned(), JValue::Ref(event));
            props.insert("commands".to_owned(), JValue::Ref(commands));
            props.insert("registered_commands".to_owned(), JValue::Ref(commands));
            props.insert("command_names".to_owned(), JValue::Ref(commands));
            props.insert("registered_command_names".to_owned(), JValue::Ref(commands));
            props.insert("command_count".to_owned(), JValue::I32(0));
            set_object_prop(&mut st, event, "dispatcher", JValue::Ref(dispatcher));
            Ok(Some(JValue::Ref(dispatcher)))
        },
    );
    reg(
        loader,
        state,
        count,
        "com/mojang/brigadier/CommandDispatcher",
        "register",
        "(Lcom/mojang/brigadier/builder/LiteralArgumentBuilder;)Lcom/mojang/brigadier/tree/LiteralCommandNode;",
        |state, rt, args| {
            let dispatcher = recv_handle(args)?;
            let builder = args
                .get(1)
                .and_then(|value| value.as_ref())
                .ok_or_else(|| "CommandDispatcher.register builder missing".to_owned())?;
            let builder_props = {
                let st = lock(state);
                let literal = {
                    let direct = object_prop_get(&st, builder, "literal");
                    if !is_null_value(direct) {
                        direct
                    } else {
                        object_prop_get(&st, builder, "name")
                    }
                };
                let mut props = st.object_props.get(&builder.0).cloned().unwrap_or_default();
                props.insert("literal".to_owned(), literal);
                props
            };
            let literal = builder_props
                .get("literal")
                .copied()
                .unwrap_or(JValue::Null);
            let _name_text = heap_string(rt, literal).unwrap_or_default();
            let existing_list = {
                let st = lock(state);
                object_prop_get(&st, dispatcher, "commands").as_ref()
            };
            let list_handle = match existing_list {
                Some(handle) => handle,
                None => rt.heap.alloc_instance(crate::heap::CLASS_ARRAY_LIST, 0),
            };
            let node = rt.heap.alloc_instance(ClassId::OBJECT, 0);
            let mut st = lock(state);
            let list = st.collections.lists.entry(list_handle.0).or_default();
            list.push(literal);
            let command_count = list.len() as i32;
            let dispatcher_props = st.object_props.entry(dispatcher.0).or_default();
            for key in [
                "commands",
                "registered_commands",
                "command_names",
                "registered_command_names",
            ] {
                dispatcher_props.insert(key.to_owned(), JValue::Ref(list_handle));
            }
            dispatcher_props.insert("command_count".to_owned(), JValue::I32(command_count));
            dispatcher_props.insert("last_command".to_owned(), literal);
            dispatcher_props.insert("last_node".to_owned(), JValue::Ref(node));
            let node_props = st.object_props.entry(node.0).or_default();
            node_props.insert("literal".to_owned(), literal);
            node_props.insert("name".to_owned(), literal);
            node_props.insert("dispatcher".to_owned(), JValue::Ref(dispatcher));
            for key in ["command", "requirement", "children"] {
                if let Some(value) = builder_props.get(key).copied() {
                    node_props.insert(key.to_owned(), value);
                }
            }
            Ok(Some(JValue::Ref(node)))
        },
    );
    for owner in [
        "com/mojang/brigadier/tree/LiteralCommandNode",
        "com/mojang/brigadier/tree/CommandNode",
    ] {
        for (method, desc, key) in [
            ("getName", "()Ljava/lang/String;", "name"),
            ("getLiteral", "()Ljava/lang/String;", "literal"),
            ("getCommand", "()Lcom/mojang/brigadier/Command;", "command"),
            ("getRequirement", "()Ljava/util/function/Predicate;", "requirement"),
            ("getDispatcher", "()Lcom/mojang/brigadier/CommandDispatcher;", "dispatcher"),
        ] {
            reg(
                loader,
                state,
                count,
                owner,
                method,
                desc,
                move |state, _, args| {
                    let handle = recv_handle(args)?;
                    let st = lock(state);
                    let value = object_prop_get(&st, handle, key);
                    if key == "name" && is_null_value(value) {
                        Ok(Some(object_prop_get(&st, handle, "literal")))
                    } else {
                        Ok(Some(value))
                    }
                },
            );
        }
    }
}
