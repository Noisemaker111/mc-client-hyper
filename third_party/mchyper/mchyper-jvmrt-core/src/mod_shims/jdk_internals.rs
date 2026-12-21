//! Shims standing in for `jdk.internal` (`Unsafe`, `CDS`, `VM`, `SharedSecrets`), `AccessController` and references.

use super::*;
use crate::mod_shims::system::system_properties;

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    reg(loader, state, count, "java/security/AccessController", "ensureMaterializedForStackWalk", "(Ljava/lang/Object;)V", |_, _, _| Ok(None));
    reg(loader, state, count, "java/security/AccessController", "getStackAccessControlContext", "()Ljava/security/AccessControlContext;", |_, _, _| Ok(Some(JValue::Null)));
    reg(loader, state, count, "java/security/AccessController", "getInheritedAccessControlContext", "()Ljava/security/AccessControlContext;", |_, _, _| Ok(Some(JValue::Null)));
    for desc in [
        "(Ljava/security/PrivilegedAction;)Ljava/lang/Object;",
        "(Ljava/security/PrivilegedExceptionAction;)Ljava/lang/Object;",
    ] {
        reg_ctx(loader, state, count, "java/security/AccessController", "doPrivileged", desc, |loader, _, rt, args| {
            let Some(action) = args.first().and_then(|v| v.as_ref()) else {
                return Ok(Some(JValue::Null));
            };
            loader
                .invoke_virtual(action, "run", "()Ljava/lang/Object;", &[], rt)
                .map(|opt| Some(opt.unwrap_or(JValue::Null)))
        });
    }
    reg_ctx(loader, state, count, "jdk/internal/misc/Unsafe", "getUnsafe", "()Ljdk/internal/misc/Unsafe;", |loader, state, rt, _| {
        let existing = lock(state)
            .object_props
            .get(&0)
            .and_then(|p| p.get("jdk_unsafe"))
            .copied();
        if let Some(val) = existing {
            return Ok(Some(val));
        }
        let handle = loader
            .new_instance("jdk/internal/misc/Unsafe", rt)
            .unwrap_or_else(|_| rt.heap.alloc_instance(ClassId::OBJECT, 0));
        lock(state)
            .object_props
            .entry(0)
            .or_default()
            .insert("jdk_unsafe".to_owned(), JValue::Ref(handle));
        Ok(Some(JValue::Ref(handle)))
    });
    reg_ctx(loader, state, count, "jdk/internal/misc/Unsafe", "objectFieldOffset0", "(Ljava/lang/reflect/Field;)J", |loader, _, rt, args| {
        let field = recv_handle(&args[1..])?;
        let (owner, name) = reflected_fields::identity(loader, rt, field)?;
        let Some(meta) = loader.loaded_class(&owner).and_then(|c| c.fields.iter().find(|f| f.name == name)) else {
            return Err(ClassLoadError::FieldNotFound(format!("{owner}.{name}")));
        };
        if meta.is_static {
            return Err(loader.implicit_exception("java/lang/IllegalArgumentException", rt));
        }
        let slot = loader.field_slot(&owner, &name, &meta.descriptor)
            .ok_or_else(|| ClassLoadError::FieldNotFound(format!("{owner}.{name}")))?;
        Ok(Some(JValue::I64(slot as i64)))
    });
    reg_ctx(loader, state, count, "jdk/internal/misc/Unsafe", "objectFieldOffset", "(Ljava/lang/Class;Ljava/lang/String;)J", |loader, _, rt, args| {
        let cls = args.get(1).and_then(|v| v.as_ref());
        let field_name = str_arg(rt, args, 2).unwrap_or_default();
        let slot = cls
            .and_then(|h| loader.class_name_of_object(h).map(str::to_owned))
            .and_then(|cn| loader.field_slot_by_name(&cn, &field_name))
            .unwrap_or(0);
        Ok(Some(JValue::I64(slot as i64)))
    });
    reg(loader, state, count, "jdk/internal/misc/Unsafe", "compareAndSetReference", "(Ljava/lang/Object;JLjava/lang/Object;Ljava/lang/Object;)Z", |_, rt, args| {
        let Some(obj) = args.get(1).and_then(|v| v.as_ref()) else {
            return Ok(Some(JValue::I32(0)));
        };
        let slot = i64_arg(args, 2)?.max(0) as usize;
        let expected = args.get(3).copied().unwrap_or(JValue::Null);
        let new_val = args.get(4).copied().unwrap_or(JValue::Null);
        let current = rt.heap.get_field(obj, slot).unwrap_or(JValue::Null);
        if current == expected {
            let _ = rt.heap.set_field(obj, slot, new_val);
            Ok(Some(JValue::I32(1)))
        } else {
            Ok(Some(JValue::I32(0)))
        }
    });
    reg(loader, state, count, "jdk/internal/misc/Unsafe", "compareAndSetInt", "(Ljava/lang/Object;JII)Z", |_, rt, args| {
        let Some(obj) = args.get(1).and_then(|v| v.as_ref()) else {
            return Ok(Some(JValue::I32(0)));
        };
        let slot = i64_arg(args, 2)?.max(0) as usize;
        let expected = i32_arg(args, 3)?;
        let new_val = i32_arg(args, 4)?;
        let current = rt.heap.get_field(obj, slot).ok().and_then(|v| v.as_i32()).unwrap_or(0);
        if current == expected {
            let _ = rt.heap.set_field(obj, slot, JValue::I32(new_val));
            Ok(Some(JValue::I32(1)))
        } else {
            Ok(Some(JValue::I32(0)))
        }
    });
    reg(loader, state, count, "jdk/internal/misc/Unsafe", "compareAndSetLong", "(Ljava/lang/Object;JJJ)Z", |_, rt, args| {
        let Some(obj) = args.get(1).and_then(|v| v.as_ref()) else {
            return Ok(Some(JValue::I32(0)));
        };
        let slot = i64_arg(args, 2)?.max(0) as usize;
        let expected = i64_arg(args, 3)?;
        let new_val = i64_arg(args, 4)?;
        let current = rt.heap.get_field(obj, slot).ok().and_then(|v| v.as_i64()).unwrap_or(0);
        if current == expected {
            let _ = rt.heap.set_field(obj, slot, JValue::I64(new_val));
            Ok(Some(JValue::I32(1)))
        } else {
            Ok(Some(JValue::I32(0)))
        }
    });
    for method in ["getReferenceVolatile", "getReferenceAcquire", "getReference"] {
        reg(loader, state, count, "jdk/internal/misc/Unsafe", method, "(Ljava/lang/Object;J)Ljava/lang/Object;", |_, rt, args| {
            let Some(obj) = args.get(1).and_then(|v| v.as_ref()) else {
                return Ok(Some(JValue::Null));
            };
            let slot = i64_arg(args, 2)?.max(0) as usize;
            Ok(Some(rt.heap.get_field(obj, slot).unwrap_or(JValue::Null)))
        });
    }
    for method in ["putReferenceVolatile", "putReferenceRelease", "putReference"] {
        reg(loader, state, count, "jdk/internal/misc/Unsafe", method, "(Ljava/lang/Object;JLjava/lang/Object;)V", |_, rt, args| {
            if let Some(obj) = args.get(1).and_then(|v| v.as_ref()) {
                let slot = i64_arg(args, 2)?.max(0) as usize;
                let val = args.get(3).copied().unwrap_or(JValue::Null);
                let _ = rt.heap.set_field(obj, slot, val);
            }
            Ok(None)
        });
    }
    // This runtime enters through mod code without System.initPhase1. At
    // the VM's native bootstrap boundary publish its private property map
    // for the original VM.getSavedProperty/getSavedProperties bytecode.
    reg_ctx(loader, state, count, "jdk/internal/misc/VM", "initialize", "()V", |loader, state, rt, _| {
        let mut st = lock(state);
        system_properties(loader, &mut st, rt)?;
        let saved = st.system.boot_properties.ok_or_else(|| "missing VM startup properties".to_owned())?;
        loader.set_static("jdk/internal/misc/VM", "savedProps", JValue::Ref(saved));
        Ok(None)
    });
    for method in ["getIntVolatile", "getIntAcquire", "getInt"] {
        reg(loader, state, count, "jdk/internal/misc/Unsafe", method, "(Ljava/lang/Object;J)I", |_, rt, args| {
            let Some(obj) = args.get(1).and_then(|v| v.as_ref()) else {
                return Ok(Some(JValue::I32(0)));
            };
            let slot = i64_arg(args, 2)?.max(0) as usize;
            let val = rt.heap.get_field(obj, slot).ok().and_then(|v| v.as_i32()).unwrap_or(0);
            Ok(Some(JValue::I32(val)))
        });
    }
    for method in ["putIntVolatile", "putIntRelease", "putInt"] {
        reg(loader, state, count, "jdk/internal/misc/Unsafe", method, "(Ljava/lang/Object;JI)V", |_, rt, args| {
            if let Some(obj) = args.get(1).and_then(|v| v.as_ref()) {
                let slot = i64_arg(args, 2)?.max(0) as usize;
                let val = i32_arg(args, 3)?;
                let _ = rt.heap.set_field(obj, slot, JValue::I32(val));
            }
            Ok(None)
        });
    }
    for method in ["getLongVolatile", "getLongAcquire", "getLong"] {
        reg(loader, state, count, "jdk/internal/misc/Unsafe", method, "(Ljava/lang/Object;J)J", |_, rt, args| {
            let Some(obj) = args.get(1).and_then(|v| v.as_ref()) else {
                return Ok(Some(JValue::I64(0)));
            };
            let slot = i64_arg(args, 2)?.max(0) as usize;
            let val = rt.heap.get_field(obj, slot).ok().and_then(|v| v.as_i64()).unwrap_or(0);
            Ok(Some(JValue::I64(val)))
        });
    }
    for method in ["putLongVolatile", "putLongRelease", "putLong"] {
        reg(loader, state, count, "jdk/internal/misc/Unsafe", method, "(Ljava/lang/Object;JJ)V", |_, rt, args| {
            if let Some(obj) = args.get(1).and_then(|v| v.as_ref()) {
                let slot = i64_arg(args, 2)?.max(0) as usize;
                let val = i64_arg(args, 3)?;
                let _ = rt.heap.set_field(obj, slot, JValue::I64(val));
            }
            Ok(None)
        });
    }
    for fence in ["fullFence", "loadFence", "storeFence"] {
        reg(loader, state, count, "jdk/internal/misc/Unsafe", fence, "()V", |_, _, _| {
            Ok(None)
        });
    }
    reg(loader, state, count, "jdk/internal/misc/Unsafe", "park", "(ZJ)V", |_, _, _| {
        Ok(None)
    });
    reg(loader, state, count, "jdk/internal/misc/Unsafe", "unpark", "(Ljava/lang/Object;)V", |_, _, _| {
        Ok(None)
    });
    reg_ctx(loader, state, count, "jdk/internal/misc/PreviewFeatures", "isPreviewEnabled", "()Z", |loader, _, _, _| {
        Ok(Some(JValue::I32(i32::from(loader.preview_enabled()))))
    });
    reg(loader, state, count, "jdk/internal/misc/Unsafe", "registerNatives", "()V", |_, _, _| {
        Ok(None)
    });
    reg(loader, state, count, "jdk/internal/misc/CDS", "isDumpingClassList0", "()Z", |_, _, _| {
        Ok(Some(JValue::I32(0)))
    });
    reg(loader, state, count, "jdk/internal/misc/CDS", "isDumpingArchive0", "()Z", |_, _, _| {
        Ok(Some(JValue::I32(0)))
    });
    reg(loader, state, count, "jdk/internal/misc/CDS", "isSharingEnabled0", "()Z", |_, _, _| {
        Ok(Some(JValue::I32(0)))
    });
    reg(loader, state, count, "jdk/internal/misc/CDS", "initializeFromArchive", "(Ljava/lang/Class;)V", |_, _, _| {
        Ok(None)
    });
    reg(loader, state, count, "jdk/internal/misc/CDS", "getRandomSeedForDumping", "()J", |_, _, _| {
        Ok(Some(JValue::I64(0)))
    });
    // HotSpot initializes Reference at VM startup. For a lazy JDK index,
    // run its original initializer before the first shared-service read.
    // The embedded VM starts after System.initPhase1. Install the JDK's own
    // accessor lazily, preserving an already installed provider.
    reg_ctx(loader, state, count, "jdk/internal/access/SharedSecrets", "getJavaLangAccess", "()Ljdk/internal/access/JavaLangAccess;", |loader, _, rt, _| {
        let owner = "jdk/internal/access/SharedSecrets";
        loader.ensure_initialized(owner, rt)?;
        if loader.get_static(owner, "javaLangAccess").is_none_or(is_null_value) {
            loader.invoke_static("java/lang/System", "setJavaLangAccess", "()V", &[], rt)?;
        }
        let access = loader.get_static(owner, "javaLangAccess").filter(|v| !is_null_value(*v))
            .ok_or_else(|| "System.setJavaLangAccess did not install a provider".to_owned())?;
        Ok(Some(access))
    });
    reg_ctx(loader, state, count, "jdk/internal/access/SharedSecrets", "getJavaLangRefAccess", "()Ljdk/internal/access/JavaLangRefAccess;", |loader, _, rt, _| {
        loader.ensure_initialized("jdk/internal/access/SharedSecrets", rt)?;
        loader.ensure_initialized("java/lang/ref/Reference", rt)?;
        let access = loader.get_static("jdk/internal/access/SharedSecrets", "javaLangRefAccess")
            .filter(|v| v.as_ref().is_some())
            .ok_or_else(|| "Reference did not install JavaLangRefAccess".to_owned())?;
        Ok(Some(access))
    });
    reg_ctx(loader, state, count, "java/lang/ref/Reference", "get0", "()Ljava/lang/Object;", |loader, _, rt, args| {
        let handle = recv_handle(args)?;
        let slot = loader
            .field_slot("java/lang/ref/Reference", "referent", "Ljava/lang/Object;")
            .unwrap_or(0);
        Ok(Some(rt.heap.get_field(handle, slot).unwrap_or(JValue::Null)))
    });
    reg_ctx(loader, state, count, "java/lang/ref/Reference", "refersTo0", "(Ljava/lang/Object;)Z", |loader, _, rt, args| {
        let handle = recv_handle(args)?;
        let target = args.get(1).copied().unwrap_or(JValue::Null);
        let slot = loader
            .field_slot("java/lang/ref/Reference", "referent", "Ljava/lang/Object;")
            .unwrap_or(0);
        let referent = rt.heap.get_field(handle, slot).unwrap_or(JValue::Null);
        Ok(Some(JValue::I32(i32::from(referent == target))))
    });
    reg_ctx(loader, state, count, "java/lang/ref/Reference", "clear0", "()V", |loader, _, rt, args| {
        let handle = recv_handle(args)?;
        let slot = loader
            .field_slot("java/lang/ref/Reference", "referent", "Ljava/lang/Object;")
            .unwrap_or(0);
        let _ = rt.heap.set_field(handle, slot, JValue::Null);
        Ok(None)
    });
    reg(loader, state, count, "jdk/internal/misc/Unsafe", "getAndAddInt", "(Ljava/lang/Object;JI)I", |_, rt, args| {
        let Some(obj) = args.get(1).and_then(|v| v.as_ref()) else {
            return Ok(Some(JValue::I32(0)));
        };
        let slot = i64_arg(args, 2)?.max(0) as usize;
        let delta = i32_arg(args, 3)?;
        let old = rt.heap.get_field(obj, slot).ok().and_then(|v| v.as_i32()).unwrap_or(0);
        let _ = rt.heap.set_field(obj, slot, JValue::I32(old.wrapping_add(delta)));
        Ok(Some(JValue::I32(old)))
    });
    reg(loader, state, count, "jdk/internal/misc/Unsafe", "getAndAddLong", "(Ljava/lang/Object;JJ)J", |state, rt, args| {
        let offset = i64_arg(args, 2)?;
        let delta = i64_arg(args, 3)?;
        if matches!(args.get(1), Some(JValue::Null)) {
            return thread_groups::atomic_add(state, offset, delta).map_err(|e|e.to_string());
        }
        let obj = recv_handle(&args[1..])?;
        let slot = usize::try_from(offset).map_err(|_| "invalid atomic field offset".to_owned())?;
        let old = rt.heap.get_field(obj, slot).ok().and_then(|v| v.as_i64()).unwrap_or(0);
        let _ = rt.heap.set_field(obj, slot, JValue::I64(old.wrapping_add(delta)));
        Ok(Some(JValue::I64(old)))
    });
    reg(loader, state, count, "jdk/internal/misc/Unsafe", "getAndSetInt", "(Ljava/lang/Object;JI)I", |_, rt, args| {
        let Some(obj) = args.get(1).and_then(|v| v.as_ref()) else {
            return Ok(Some(JValue::I32(0)));
        };
        let slot = i64_arg(args, 2)?.max(0) as usize;
        let new_val = i32_arg(args, 3)?;
        let old = rt.heap.get_field(obj, slot).ok().and_then(|v| v.as_i32()).unwrap_or(0);
        let _ = rt.heap.set_field(obj, slot, JValue::I32(new_val));
        Ok(Some(JValue::I32(old)))
    });
    reg(loader, state, count, "jdk/internal/misc/Unsafe", "getAndSetLong", "(Ljava/lang/Object;JJ)J", |_, rt, args| {
        let Some(obj) = args.get(1).and_then(|v| v.as_ref()) else {
            return Ok(Some(JValue::I64(0)));
        };
        let slot = i64_arg(args, 2)?.max(0) as usize;
        let new_val = i64_arg(args, 3)?;
        let old = rt.heap.get_field(obj, slot).ok().and_then(|v| v.as_i64()).unwrap_or(0);
        let _ = rt.heap.set_field(obj, slot, JValue::I64(new_val));
        Ok(Some(JValue::I64(old)))
    });
    reg(loader, state, count, "jdk/internal/misc/Unsafe", "getAndSetReference", "(Ljava/lang/Object;JLjava/lang/Object;)Ljava/lang/Object;", |_, rt, args| {
        let Some(obj) = args.get(1).and_then(|v| v.as_ref()) else {
            return Ok(Some(JValue::Null));
        };
        let slot = i64_arg(args, 2)?.max(0) as usize;
        let new_val = args.get(3).copied().unwrap_or(JValue::Null);
        let old = rt.heap.get_field(obj, slot).ok().unwrap_or(JValue::Null);
        let _ = rt.heap.set_field(obj, slot, new_val);
        Ok(Some(old))
    });
    reg(loader, state, count, "jdk/internal/misc/Unsafe", "arrayBaseOffset0", "(Ljava/lang/Class;)I", |_, _, _| {
        Ok(Some(JValue::I32(0)))
    });
    reg_ctx(loader, state, count, "jdk/internal/misc/Unsafe", "arrayIndexScale0", "(Ljava/lang/Class;)I", |loader, _, rt, args| {
        // ArraysSupport derives its vector width from long[]. A unit stride
        // for every primitive made the JDK attempt overlapping 8-byte reads.
        // References still use one slot in the interpreter's reference heap.
        let mirror = args.get(1).and_then(|v| v.as_ref())
            .ok_or_else(|| loader.implicit_exception("java/lang/NullPointerException", rt))?;
        let width = match loader.class_name_of_object(mirror) {
            Some("[Z" | "[B") => 1,
            Some("[S" | "[C") => 2,
            Some("[I" | "[F") => 4,
            Some("[J" | "[D") => 8,
            Some(name) if name.starts_with("[L") || name.starts_with("[[") => 1,
            // This HotSpot build attempts to throw java/lang/InvalidClassException
            // for non-arrays. The class does not exist in java.lang.
            _ => return Err(loader.implicit_exception("java/lang/NoClassDefFoundError", rt)),
        };
        Ok(Some(JValue::I32(width)))
    });
    reg_ctx(loader, state, count, "jdk/internal/misc/Unsafe", "allocateUninitializedArray", "(Ljava/lang/Class;I)Ljava/lang/Object;", |loader, _, rt, args| {
        let cls = args.get(1).and_then(|v| v.as_ref());
        let len = i32_arg(args, 2)?.max(0) as usize;
        let default = match cls.and_then(|h| loader.class_name_of_object(h)) {
            Some("long" | "J") => JValue::I64(0),
            Some("float" | "double" | "F" | "D") => JValue::F64(0.0),
            Some("boolean" | "byte" | "char" | "short" | "int" | "Z" | "B" | "C" | "S" | "I") => JValue::I32(0),
            _ => JValue::I32(0),
        };
        let elems = vec![default; len];
        Ok(Some(alloc_object_array(rt, &elems)))
    });
}

#[cfg(test)]
mod tests;
