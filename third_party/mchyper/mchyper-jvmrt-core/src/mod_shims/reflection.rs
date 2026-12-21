//! Shims standing in for `Class`, `java.lang.reflect` and `jdk.internal.reflect`.

use super::*;

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {

    // ---- Shim Pack #2: java/lang/Class ----
    reg_ctx(loader, state, count, "java/lang/Class", "getName", "()Ljava/lang/String;", |loader, _, rt, args| {
        let name = loader.class_name_of_object(recv_handle(args)?)
            .ok_or_else(|| "Class.getName requires a class mirror".to_owned())?;
        Ok(Some(JValue::Ref(rt.heap.alloc_string(name.replace('/', ".")))))
    });
    reg_ctx(loader, state, count, "java/lang/Class", "getSimpleName", "()Ljava/lang/String;", |loader, _, rt, args| {
        let name = loader.class_name_of_object(recv_handle(args)?)
            .ok_or_else(|| "Class.getSimpleName requires a class mirror".to_owned())?;
        let tail = name.rsplit(['/', '.']).next().unwrap_or(name);
        let simple = tail.rsplit(['$']).next().unwrap_or(tail).to_owned();
        Ok(Some(JValue::Ref(rt.heap.alloc_string(simple))))
    });

    // ---- Shim Pack #3: reflection / logging / mod list / event bus / minecraft singleton ----
    reg_ctx(loader, state, count, "java/lang/Class", "getSuperclass", "()Ljava/lang/Class;", |loader, _, rt, args| {
        let class_handle = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Class.getSuperclass receiver missing".to_owned())?;
        let Some(class_name) = loader.class_name_of_object(class_handle).map(str::to_owned) else {
            return Ok(Some(JValue::Null));
        };
        match loader.superclass_of(&class_name) {
            Some(super_name) => Ok(Some(loader.class_object_for_name(&super_name, rt))),
            None => Ok(Some(JValue::Null)),
        }
    });
    reg_ctx(loader, state, count, "java/lang/Class", "getComponentType", "()Ljava/lang/Class;", |loader, _, rt, args| {
        let class_handle = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Class.getComponentType receiver missing".to_owned())?;
        let Some(class_name) = loader.class_name_of_object(class_handle).map(str::to_owned) else {
            return Ok(Some(JValue::Null));
        };
        if let Some(rest) = class_name.strip_prefix('[') {
            let component = rest
                .strip_prefix('L')
                .and_then(|s| s.strip_suffix(';'))
                .unwrap_or(rest);
            return Ok(Some(loader.class_object_for_name(component, rt)));
        }
        Ok(Some(loader.class_object_for_name("java/lang/Object", rt)))
    });
    reg_ctx(loader, state, count, "java/lang/Class", "isPrimitive", "()Z", |loader, _, _, args| {
        let class_handle = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Class.isPrimitive receiver missing".to_owned())?;
        let is_prim = loader
            .class_name_of_object(class_handle)
            .is_some_and(|n| matches!(n, "boolean" | "byte" | "char" | "short" | "int" | "long" | "float" | "double" | "void" | "Z" | "B" | "C" | "S" | "I" | "J" | "F" | "D" | "V"));
        Ok(Some(JValue::I32(i32::from(is_prim))))
    });
    reg_ctx(loader, state, count, "java/lang/Class", "isArray", "()Z", |loader, _, _, args| {
        let class_handle = args.first().and_then(|v| v.as_ref()).ok_or_else(|| "Class.isArray receiver missing".to_owned())?;
        let is_arr = loader
            .class_name_of_object(class_handle)
            .is_some_and(|n| n.starts_with('['));
        Ok(Some(JValue::I32(i32::from(is_arr))))
    });
    reg_ctx(loader, state, count, "java/lang/Class", "isAssignableFrom", "(Ljava/lang/Class;)Z", |loader, _, _, args| {
        let target_h = args.first().and_then(|v| v.as_ref());
        let other_h = args.get(1).and_then(|v| v.as_ref());
        let (Some(th), Some(oh)) = (target_h, other_h) else {
            return Ok(Some(JValue::I32(0)));
        };
        let target = loader.class_name_of_object(th).map(str::to_owned);
        let other = loader.class_name_of_object(oh).map(str::to_owned);
        let ok = match (target, other) {
            (Some(t), Some(o)) => loader.is_assignable_from(&t, &o),
            _ => false,
        };
        Ok(Some(JValue::I32(i32::from(ok))))
    });
    for (method, desc) in [
        ("getDeclaredMethods0", "(Z)[Ljava/lang/reflect/Method;"),
        ("getDeclaredClasses0", "()[Ljava/lang/Class;"),
        ("getNestMembers0", "()[Ljava/lang/Class;"),
        ("getPermittedSubclasses0", "()[Ljava/lang/Class;"),
        ("getRecordComponents0", "()[Ljava/lang/reflect/RecordComponent;"),
    ] {
        reg(loader, state, count, "java/lang/Class", method, desc, |_, rt, _| {
            Ok(Some(alloc_object_array(rt, &[])))
        });
    }
    reg_ctx(loader, state, count, "java/lang/Class", "getInterfaces0", "()[Ljava/lang/Class;", |loader, _, rt, args| {
        let ifaces = args
            .first()
            .and_then(|v| v.as_ref())
            .and_then(|h| loader.class_name_of_object(h).map(str::to_owned))
            .map(|cn| loader.interfaces_of(&cn))
            .unwrap_or_default();
        let elems: Vec<JValue> = ifaces
            .into_iter()
            .map(|name| loader.class_object_for_name(&name, rt))
            .collect();
        Ok(Some(alloc_object_array(rt, &elems)))
    });
    reg_ctx(loader, state, count, "java/lang/Class", "initClassName", "()Ljava/lang/String;", |loader, _, rt, args| {
        let name = args
            .first()
            .and_then(|v| v.as_ref())
            .and_then(|h| loader.class_name_of_object(h).map(str::to_owned))
            .unwrap_or_else(|| "java/lang/Object".to_owned())
            .replace('/', ".");
        Ok(Some(JValue::Ref(rt.heap.alloc_string(name))))
    });
    reg_ctx(loader, state, count, "java/lang/Class", "getPrimitiveClass", "(Ljava/lang/String;)Ljava/lang/Class;", |loader, _, rt, args| {
        let name = str_arg(rt, args, 0).unwrap_or_else(|_| "int".to_owned());
        Ok(Some(loader.class_object_for_name(&name, rt)))
    });
    reg(loader, state, count, "java/lang/Class", "getNestHost0", "()Ljava/lang/Class;", |_, _, args| {
        Ok(Some(args.first().copied().unwrap_or(JValue::Null)))
    });
    reg(loader, state, count, "java/lang/Class", "registerNatives", "()V", |_, _, _| Ok(None));
    for (method, desc) in [
        ("getEnclosingMethod0", "()[Ljava/lang/Object;"),
        ("getDeclaringClass0", "()Ljava/lang/Class;"),
        ("getSimpleBinaryName0", "()Ljava/lang/String;"),
        ("getGenericSignature0", "()Ljava/lang/String;"),
    ] {
        reg(loader, state, count, "java/lang/Class", method, desc, |_, _, _| Ok(Some(JValue::Null)));
    }
    for (method, desc) in [
        ("isRecord0", "()Z"),
        ("isHidden", "()Z"),
        ("desiredAssertionStatus0", "(Ljava/lang/Class;)Z"),
    ] {
        reg(loader, state, count, "java/lang/Class", method, desc, |_, _, _| Ok(Some(JValue::I32(0))));
    }
    reg(loader, state, count, "java/lang/Class", "getClassFileVersion0", "()I", |_, _, _| Ok(Some(JValue::I32(65))));
    reg(loader, state, count, "java/lang/Class", "getClassAccessFlagsRaw0", "()I", |_, _, _| Ok(Some(JValue::I32(1))));
    reg_ctx(loader, state, count, "jdk/internal/reflect/Reflection", "getCallerClass", "()Ljava/lang/Class;", |loader, _, rt, _| {
        let caller = loader.parent_class().map(str::to_owned);
        Ok(Some(caller.map_or(JValue::Null, |name| loader.class_object_for_name(&name, rt))))
    });
    reg(loader, state, count, "jdk/internal/reflect/Reflection", "getClassAccessFlags", "(Ljava/lang/Class;)I", |_, _, _| Ok(Some(JValue::I32(1))));
    reg(loader, state, count, "jdk/internal/reflect/Reflection", "areNestMates", "(Ljava/lang/Class;Ljava/lang/Class;)Z", |_, _, _| Ok(Some(JValue::I32(1))));
    for method in ["newInstance", "newArray"] {
        reg(loader, state, count, "java/lang/reflect/Array", method, "(Ljava/lang/Class;I)Ljava/lang/Object;", |_, rt, args| {
            let len = i32_arg(args, 1)?.max(0) as usize;
            let elems = vec![JValue::Null; len];
            Ok(Some(alloc_object_array(rt, &elems)))
        });
    }

    // ---- Pack #4 residual coverage: close remaining allowed gaps ----
    // Reflection
    reg_ctx(loader, state, count, "java/lang/Class", "cast", "(Ljava/lang/Object;)Ljava/lang/Object;", |_, _, _, args| Ok(args.get(1).copied()));
    reg_ctx(loader, state, count, "java/lang/Class", "getEnumConstants", "()[Ljava/lang/Object;", |loader, _, rt, args| {
        let mirror = recv_handle(args)?;
        let owner = loader.class_name_of_object(mirror).ok_or_else(|| "invalid Class receiver".to_owned())?.to_owned();
        if !loader.ensure_class_loaded(&owner) || !loader.is_enum(&owner) {
            return Ok(Some(JValue::Null));
        }
        loader.invoke_static(&owner, "values", &format!("()[L{owner};"), &[], rt)
    });
    for owner in ["java/lang/Class", "java/lang/reflect/Field"] {
        for method in ["getAnnotation", "getDeclaredAnnotation", "isAnnotationPresent"] {
            let present = method == "isAnnotationPresent";
            let desc = if present { "(Ljava/lang/Class;)Z" } else { "(Ljava/lang/Class;)Ljava/lang/annotation/Annotation;" };
            reg_ctx(loader, state, count, owner, method, desc, move |loader, _, rt, args| {
                let receiver = recv_handle(args)?;
                let class = recv_handle(&args[1..]).map_err(|_| loader.implicit_exception("java/lang/NullPointerException", rt))?;
                let annotation = loader.class_name_of_object(class).ok_or_else(|| "annotation type is not a class".to_owned())?.to_owned();
                let (target, field) = if owner == "java/lang/reflect/Field" {
                    let (target, name) = reflected_fields::identity(loader, rt, receiver)?;
                    (target, Some(name))
                } else {
                    (loader.class_name_of_object(receiver).ok_or_else(|| "invalid Class receiver".to_owned())?.to_owned(), None)
                };
                let value = loader.reflected_annotation(&target, field.as_deref(), &annotation, method != "getDeclaredAnnotation", rt)?;
                Ok(Some(if present { JValue::I32(i32::from(!is_null_value(value))) } else { value }))
            });
        }
    }
    {
        let owner = "java/lang/reflect/Field";
        reg(loader, state, count, owner, "setAccessible", "(Z)V", |state, _, args| {
            set_object_prop(&mut lock(state), recv_handle(args)?, "accessible", JValue::I32(i32::from(bool_arg(args, 1))));
            Ok(None)
        });
    }

    reg_ctx(
        loader,
        state,
        count,
        "java/lang/Class",
        "isInstance",
        "(Ljava/lang/Object;)Z",
        |loader, state, rt, args| {
            let class_handle = recv_handle(args)?;
            let target = loader.class_name_of_object(class_handle)
                .ok_or_else(|| "Class.isInstance requires a class mirror".to_owned())?.to_owned();
            let value = args.get(1).copied().unwrap_or(JValue::Null);
            if is_null_value(value) {
                return Ok(Some(JValue::I32(0)));
            }
            let JValue::Ref(object_handle) = value else {
                return Ok(Some(JValue::I32(0)));
            };
            let st = lock(state);
            let actual = resolve_object_class_name(loader, rt, &st, object_handle);
            let matched = class_name_is_assignable(loader, &actual, &target);
            Ok(Some(JValue::I32(i32::from(matched))))
        },
    );
    reg(
        loader,
        state,
        count,
        "java/lang/Class",
        "desiredAssertionStatus",
        "()Z",
        |_, _, _| Ok(Some(JValue::I32(0))),
    );
}
