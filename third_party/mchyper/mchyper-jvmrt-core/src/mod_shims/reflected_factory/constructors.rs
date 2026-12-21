//! Reflective access to constructors in loaded bytecode.
//!
//! Lookup and enumeration (`Class.getConstructor`, `Class.getDeclaredConstructor`,
//! `Class.getConstructors`, `Class.getDeclaredConstructors`,
//! `Class.getDeclaredConstructors0`) resolve the declaring class without
//! running `<clinit>` and return fresh `Constructor` mirrors so `setAccessible`
//! changes stay local to the copy. `Constructor.newInstance` checks access,
//! rejects enum and abstract/interface types, validates and converts arguments
//! (unboxing with JLS widening primitive conversion and reference assignability),
//! initializes the class, allocates the instance, and invokes the exact `<init>`
//! descriptor while wrapping constructor exceptions in
//! `InvocationTargetException`.
use super::super::reflected_fields::field_type;
use super::super::*;
use super::{
    collect_invoke_args, convert_argument, descriptor_params, descriptor_return, requested_params,
    wrap_invocation_target,
};
use crate::classloader::{SHIM_CLASS_CONSTRUCTOR, SHIM_CLASS_FIELD};

const CLASS: &str = "java/lang/Class";
const CONSTRUCTOR: &str = "java/lang/reflect/Constructor";
const ACCESSIBLE_OBJECT: &str = "java/lang/reflect/AccessibleObject";
const GET_CTOR_DESC: &str = "([Ljava/lang/Class;)Ljava/lang/reflect/Constructor;";
const ALL_CTORS_DESC: &str = "()[Ljava/lang/reflect/Constructor;";
const DECLARED_CTORS0_DESC: &str = "(Z)[Ljava/lang/reflect/Constructor;";
const NEW_INSTANCE_DESC: &str = "([Ljava/lang/Object;)Ljava/lang/Object;";

const ACC_PUBLIC: u16 = 0x0001;
const ACC_PRIVATE: u16 = 0x0002;
const ACC_INTERFACE: u16 = 0x0200;
const ACC_ABSTRACT: u16 = 0x0400;
const ACC_ENUM: u16 = 0x4000;

#[derive(Clone)]
pub(in crate::mod_shims) struct Constructor {
    owner: String,
    desc: String,
    modifiers: u16,
    accessible: bool,
    shared_params: Option<JValue>,
}

fn is_constructor_less_type(name: &str) -> bool {
    name.starts_with('[')
        || matches!(
            name,
            "boolean" | "byte" | "char" | "short" | "int" | "long" | "float" | "double" | "void"
        )
}

fn alloc_constructor(
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    owner: String,
    desc: String,
    modifiers: u16,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_CONSTRUCTOR, 0);
    lock(state).reflected_factory.constructors.insert(
        handle.0,
        Constructor {
            owner,
            desc,
            modifiers,
            accessible: false,
            shared_params: None,
        },
    );
    JValue::Ref(handle)
}

fn declared_constructors(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    class_handle: ObjHandle,
    public_only: bool,
) -> Result<Vec<JValue>, ClassLoadError> {
    let owner = loader
        .class_name_of_object(class_handle)
        .ok_or_else(|| "constructor enumeration requires a class mirror".to_owned())?
        .to_owned();
    if is_constructor_less_type(&owner) {
        return Ok(Vec::new());
    }
    if !loader.ensure_class_loaded(&owner) {
        return Err(ClassLoadError::ClassNotFound(owner));
    }
    let Some(class) = loader.loaded_class(&owner) else {
        return Err(format!("unsupported reflective constructor target {owner}: no loaded class").into());
    };
    if class.access_flags & ACC_INTERFACE != 0 {
        return Ok(Vec::new());
    }
    let found: Vec<(String, u16)> = class
        .methods
        .iter()
        .filter(|m| !m.is_static && m.name == "<init>" && (!public_only || m.is_public))
        .map(|m| {
            if descriptor_params(&m.descriptor).is_none()
                || descriptor_return(&m.descriptor).as_deref() != Some("V")
            {
                return Err(ClassLoadError::InvalidBytecode(format!(
                    "invalid constructor descriptor {owner}.<init>{}",
                    m.descriptor
                )));
            }
            Ok((m.descriptor.clone(), m.access_flags))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(found
        .into_iter()
        .map(|(desc, flags)| alloc_constructor(state, rt, owner.clone(), desc, flags))
        .collect())
}

fn lookup_constructor(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    args: &[JValue],
    public_only: bool,
    caller: &str,
) -> Result<Option<JValue>, ClassLoadError> {
    if args.len() != 2 {
        return Err(format!("parameterized reflective constructor lookup unsupported: bad arity ({caller})").into());
    }
    let class_handle = recv_handle(args)?;
    let owner = loader
        .class_name_of_object(class_handle)
        .ok_or_else(|| format!("{caller} requires a class mirror"))?
        .to_owned();
    let Some(params) = requested_params(loader, rt, args[1], caller)? else {
        return Err(loader.implicit_exception("java/lang/NoSuchMethodException", rt));
    };
    if is_constructor_less_type(&owner) {
        return Err(loader.implicit_exception("java/lang/NoSuchMethodException", rt));
    }
    if !loader.ensure_class_loaded(&owner) {
        return Err(ClassLoadError::ClassNotFound(owner));
    }
    let Some(class) = loader.loaded_class(&owner) else {
        return Err(format!("unsupported reflective constructor target {owner}: no loaded class").into());
    };
    if class.access_flags & ACC_INTERFACE != 0 {
        return Err(loader.implicit_exception("java/lang/NoSuchMethodException", rt));
    }
    let mut matches = class.methods.iter().filter(|m| {
        !m.is_static
            && m.name == "<init>"
            && (!public_only || m.is_public)
            && descriptor_params(&m.descriptor).as_deref() == Some(params.as_slice())
            && descriptor_return(&m.descriptor).as_deref() == Some("V")
    });
    let Some(ctor) = matches.next() else {
        return Err(loader.implicit_exception("java/lang/NoSuchMethodException", rt));
    };
    if matches.next().is_some() {
        return Err(format!(
            "unsupported reflective constructor target {owner}.<init>{}",
            ctor.descriptor
        )
        .into());
    }
    let desc = ctor.descriptor.clone();
    let flags = ctor.access_flags;
    Ok(Some(alloc_constructor(state, rt, owner, desc, flags)))
}

fn constructor_of(state: &Arc<Mutex<ShimState>>, handle: ObjHandle) -> Result<Constructor, String> {
    lock(state)
        .reflected_factory.constructors
        .get(&handle.0)
        .cloned()
        .ok_or_else(|| "unknown reflected constructor".to_owned())
}

fn parameter_type_mirrors(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    desc: &str,
) -> Result<Vec<JValue>, ClassLoadError> {
    let Some(params) = descriptor_params(desc) else {
        return Err(ClassLoadError::InvalidBytecode(format!(
            "invalid constructor descriptor {desc}"
        )));
    };
    params
        .iter()
        .map(|param| {
            let (ty, _) = field_type(param)?;
            Ok(loader.class_object_for_name(ty, rt))
        })
        .collect()
}

fn type_name_for_descriptor(desc: &str) -> Result<String, ClassLoadError> {
    let dims = desc.bytes().take_while(|&b| b == b'[').count();
    let base = &desc[dims..];
    let core = match base {
        "Z" => "boolean".to_owned(),
        "B" => "byte".to_owned(),
        "C" => "char".to_owned(),
        "S" => "short".to_owned(),
        "I" => "int".to_owned(),
        "J" => "long".to_owned(),
        "F" => "float".to_owned(),
        "D" => "double".to_owned(),
        _ => base
            .strip_prefix('L')
            .and_then(|s| s.strip_suffix(';'))
            .filter(|s| !s.is_empty())
            .map(|s| s.replace('/', "."))
            .ok_or_else(|| ClassLoadError::InvalidBytecode(format!("invalid parameter type {desc}")))?,
    };
    if dims == 0 {
        Ok(core)
    } else {
        Ok(format!("{core}{}", "[]".repeat(dims)))
    }
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    // ---- Class constructor enumeration & lookup ----
    reg_ctx(
        loader,
        state,
        count,
        CLASS,
        "getDeclaredConstructors0",
        DECLARED_CTORS0_DESC,
        |loader, state, rt, args| {
            let owner = recv_handle(args)?;
            let public_only = bool_arg(args, 1);
            let ctors = declared_constructors(loader, state, rt, owner, public_only)?;
            Ok(Some(alloc_object_array(rt, &ctors)))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        CLASS,
        "getDeclaredConstructors",
        ALL_CTORS_DESC,
        |loader, state, rt, args| {
            let owner = recv_handle(args)?;
            let ctors = declared_constructors(loader, state, rt, owner, false)?;
            Ok(Some(alloc_object_array(rt, &ctors)))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        CLASS,
        "getConstructors",
        ALL_CTORS_DESC,
        |loader, state, rt, args| {
            let owner = recv_handle(args)?;
            let ctors = declared_constructors(loader, state, rt, owner, true)?;
            Ok(Some(alloc_object_array(rt, &ctors)))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        CLASS,
        "getDeclaredConstructor",
        GET_CTOR_DESC,
        |loader, state, rt, args| {
            lookup_constructor(loader, state, rt, args, false, "getDeclaredConstructor")
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        CLASS,
        "getConstructor",
        GET_CTOR_DESC,
        |loader, state, rt, args| {
            lookup_constructor(loader, state, rt, args, true, "getConstructor")
        },
    );

    // The Java ReflectionFactory caches this provider at construction. Bootstrap
    // AccessibleObject before the first lookup, as the VM does during startup.
    reg_ctx(loader, state, count, "jdk/internal/access/SharedSecrets", "getJavaLangReflectAccess",
        "()Ljdk/internal/access/JavaLangReflectAccess;", |loader, _, rt, _| {
            let secrets = "jdk/internal/access/SharedSecrets";
            loader.ensure_initialized(secrets, rt)?;
            if loader.get_static(secrets, "javaLangReflectAccess").is_none_or(is_null_value) {
                loader.ensure_initialized(ACCESSIBLE_OBJECT, rt)?;
            }
            let access = loader.get_static(secrets, "javaLangReflectAccess")
                .filter(|v| v.as_ref().is_some())
                .ok_or_else(|| "AccessibleObject did not install JavaLangReflectAccess".to_owned())?;
            Ok(Some(access))
        });

    for (name, descriptor, explicit) in [
        ("newInstance", NEW_INSTANCE_DESC, false),
        ("newInstanceWithCaller", "([Ljava/lang/Object;ZLjava/lang/Class;)Ljava/lang/Object;", true),
    ] {
        reg_ctx(loader, state, count, CONSTRUCTOR, name, descriptor, move |loader, state, rt, args| {
            let ctor = constructor_of(state, recv_handle(args)?)?;
            let arity = if explicit { 4 } else { 2 };
            if args.len() != arity {
                return Err(loader.implicit_exception("java/lang/IllegalArgumentException", rt));
            }
            let caller = if explicit && i32_arg(args, 2)? != 0 {
                Some(args[3].as_ref().and_then(|h| loader.class_name_of_object(h))
                    .ok_or_else(|| "checked constructor call requires a caller class".to_owned())?.to_owned())
            } else {
                None
            };
            if !loader.ensure_class_loaded(&ctor.owner) {
                return Err(ClassLoadError::ClassNotFound(ctor.owner));
            }
            let Some(class) = loader.loaded_class(&ctor.owner) else {
                return Err(format!(
                    "unsupported reflective constructor target {}.<init>{}: no loaded class",
                    ctor.owner, ctor.desc
                )
                .into());
            };
            if let Some(caller) = caller {
                let same_class = caller == ctor.owner;
                fn package(name: &str) -> &str { name.rsplit_once('/').map_or("", |(p, _)| p) }
                let same_package = package(&caller) == package(&ctor.owner);
                // ReflectAccess requests a fresh access check even on an overridden mirror.
                if !same_class && (ctor.modifiers & ACC_PRIVATE != 0 ||
                    (!same_package && (ctor.modifiers & ACC_PUBLIC == 0 || class.access_flags & ACC_PUBLIC == 0))) {
                    return Err(loader.implicit_exception("java/lang/IllegalAccessException", rt));
                }
            } else if !explicit && ctor.modifiers & ACC_PUBLIC == 0 && !ctor.accessible {
                return Err(loader.implicit_exception("java/lang/IllegalAccessException", rt));
            }
            if class.access_flags & ACC_ENUM != 0 {
                return Err(loader.implicit_exception("java/lang/IllegalArgumentException", rt));
            }
            if class.access_flags & (ACC_ABSTRACT | ACC_INTERFACE) != 0 {
                return Err(loader.implicit_exception("java/lang/InstantiationException", rt));
            }
            let Some(formals) = descriptor_params(&ctor.desc) else {
                return Err(format!(
                    "unsupported reflective constructor target {}.<init>{}",
                    ctor.owner, ctor.desc
                )
                .into());
            };
            let raw_args = collect_invoke_args(rt, args[1], "Constructor.newInstance")?;
            if raw_args.len() != formals.len() {
                return Err(loader.implicit_exception("java/lang/IllegalArgumentException", rt));
            }
            let mut call_args = Vec::with_capacity(formals.len());
            for (formal, arg) in formals.iter().zip(raw_args.iter().copied()) {
                let Some(converted) = convert_argument(loader, state, rt, formal, arg)? else {
                    return Err(loader.implicit_exception("java/lang/IllegalArgumentException", rt));
                };
                call_args.push(converted);
            }
            let instance = loader.new_instance(&ctor.owner, rt)?;
            match loader.invoke_constructor(instance, &ctor.owner, &ctor.desc, &call_args, rt) {
                Ok(()) => Ok(Some(JValue::Ref(instance))),
                Err(ClassLoadError::JavaException { object, .. }) => {
                    Err(wrap_invocation_target(loader, state, rt, object))
                }
                Err(other) => Err(other),
            }
        });
    }


    // ---- Constructor accessibility & mirror methods ----
    reg(
        loader,
        state,
        count,
        CONSTRUCTOR,
        "setAccessible",
        "(Z)V",
        |state, _, args| {
            let receiver = recv_handle(args)?;
            let mut st = lock(state);
            let ctor = st
                .reflected_factory.constructors
                .get_mut(&receiver.0)
                .ok_or_else(|| "unknown reflected constructor".to_owned())?;
            ctor.accessible = i32_arg(args, 1)? != 0;
            Ok(None)
        },
    );
    reg(
        loader,
        state,
        count,
        CONSTRUCTOR,
        "trySetAccessible",
        "()Z",
        |state, _, args| {
            let receiver = recv_handle(args)?;
            let mut st = lock(state);
            let ctor = st
                .reflected_factory.constructors
                .get_mut(&receiver.0)
                .ok_or_else(|| "unknown reflected constructor".to_owned())?;
            ctor.accessible = true;
            Ok(Some(JValue::I32(1)))
        },
    );
    reg(
        loader,
        state,
        count,
        CONSTRUCTOR,
        "isAccessible",
        "()Z",
        |state, _, args| {
            let ctor = constructor_of(state, recv_handle(args)?)?;
            Ok(Some(JValue::I32(i32::from(ctor.accessible))))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        CONSTRUCTOR,
        "canAccess",
        "(Ljava/lang/Object;)Z",
        |loader, state, rt, args| {
            let ctor = constructor_of(state, recv_handle(args)?)?;
            let obj = args.get(1).copied().unwrap_or(JValue::Null);
            if !is_null_value(obj) {
                return Err(loader.implicit_exception("java/lang/IllegalArgumentException", rt));
            }
            Ok(Some(JValue::I32(i32::from(ctor.accessible || ctor.modifiers & ACC_PUBLIC != 0))))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        CONSTRUCTOR,
        "getDeclaringClass",
        "()Ljava/lang/Class;",
        |loader, state, rt, args| {
            let ctor = constructor_of(state, recv_handle(args)?)?;
            Ok(Some(loader.class_object_for_name(&ctor.owner, rt)))
        },
    );
    reg(
        loader,
        state,
        count,
        CONSTRUCTOR,
        "getName",
        "()Ljava/lang/String;",
        |state, rt, args| {
            let ctor = constructor_of(state, recv_handle(args)?)?;
            let name = rt.heap.alloc_string(ctor.owner.replace('/', "."));
            Ok(Some(JValue::Ref(name)))
        },
    );
    reg(
        loader,
        state,
        count,
        CONSTRUCTOR,
        "getModifiers",
        "()I",
        |state, _, args| {
            let ctor = constructor_of(state, recv_handle(args)?)?;
            Ok(Some(JValue::I32(i32::from(ctor.modifiers))))
        },
    );
    for (method, flag) in [("isVarArgs", 0x0080), ("isSynthetic", 0x1000)] {
        reg(loader, state, count, CONSTRUCTOR, method, "()Z", move |state, _, args| {
            let ctor = constructor_of(state, recv_handle(args)?)?;
            Ok(Some(JValue::I32(i32::from(ctor.modifiers & flag != 0))))
        });
    }
    reg_ctx(
        loader,
        state,
        count,
        CONSTRUCTOR,
        "getSharedParameterTypes",
        "()[Ljava/lang/Class;",
        |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let ctor = constructor_of(state, handle)?;
            if let Some(params) = ctor.shared_params {
                return Ok(Some(params));
            }
            let mirrors = parameter_type_mirrors(loader, rt, &ctor.desc)?;
            let params = alloc_object_array(rt, &mirrors);
            lock(state).reflected_factory.constructors.get_mut(&handle.0)
                .ok_or_else(|| "unknown reflected constructor".to_owned())?
                .shared_params = Some(params);
            Ok(Some(params))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        CONSTRUCTOR,
        "getParameterTypes",
        "()[Ljava/lang/Class;",
        |loader, state, rt, args| {
            let ctor = constructor_of(state, recv_handle(args)?)?;
            let mirrors = parameter_type_mirrors(loader, rt, &ctor.desc)?;
            Ok(Some(alloc_object_array(rt, &mirrors)))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        CONSTRUCTOR,
        "getParameterCount",
        "()I",
        |_loader, state, _rt, args| {
            let ctor = constructor_of(state, recv_handle(args)?)?;
            let Some(params) = descriptor_params(&ctor.desc) else {
                return Err(ClassLoadError::InvalidBytecode(format!(
                    "invalid constructor descriptor {}",
                    ctor.desc
                )));
            };
            Ok(Some(JValue::I32(params.len() as i32)))
        },
    );
    reg(
        loader,
        state,
        count,
        CONSTRUCTOR,
        "equals",
        "(Ljava/lang/Object;)Z",
        |state, _, args| {
            let lhs = constructor_of(state, recv_handle(args)?)?;
            let rhs = args
                .get(1)
                .and_then(|v| v.as_ref())
                .and_then(|h| lock(state).reflected_factory.constructors.get(&h.0).cloned());
            let eq = rhs.is_some_and(|r| lhs.owner == r.owner && lhs.desc == r.desc);
            Ok(Some(JValue::I32(i32::from(eq))))
        },
    );
    reg(
        loader,
        state,
        count,
        CONSTRUCTOR,
        "hashCode",
        "()I",
        |state, _, args| {
            let ctor = constructor_of(state, recv_handle(args)?)?;
            Ok(Some(JValue::I32(java_hash(&ctor.owner.replace('/', ".")))))
        },
    );
    reg(
        loader,
        state,
        count,
        CONSTRUCTOR,
        "copy",
        "()Ljava/lang/reflect/Constructor;",
        |state, rt, args| {
            let ctor = constructor_of(state, recv_handle(args)?)?;
            Ok(Some(alloc_constructor(
                state,
                rt,
                ctor.owner,
                ctor.desc,
                ctor.modifiers,
            )))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        CONSTRUCTOR,
        "toString",
        "()Ljava/lang/String;",
        |_loader, state, rt, args| {
            let ctor = constructor_of(state, recv_handle(args)?)?;
            let Some(params) = descriptor_params(&ctor.desc) else {
                return Err(ClassLoadError::InvalidBytecode(format!(
                    "invalid constructor descriptor {}",
                    ctor.desc
                )));
            };
            let param_names = params
                .iter()
                .map(|p| type_name_for_descriptor(p))
                .collect::<Result<Vec<_>, _>>()?;
            let prefix = match ctor.modifiers & 7 {
                ACC_PUBLIC => "public ",
                2 => "private ",
                4 => "protected ",
                _ => "",
            };
            let text = format!(
                "{prefix}{}({})",
                ctor.owner.replace('/', "."),
                param_names.join(",")
            );
            Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
        },
    );

    // ---- Polymorphic AccessibleObject dispatch for Constructor / Method / Field ----
    reg(
        loader,
        state,
        count,
        ACCESSIBLE_OBJECT,
        "setAccessible",
        "(Z)V",
        |state, rt, args| {
            let receiver = recv_handle(args)?;
            let flag = i32_arg(args, 1)? != 0;
            let mut st = lock(state);
            if let Some(ctor) = st.reflected_factory.constructors.get_mut(&receiver.0) {
                ctor.accessible = flag;
                return Ok(None);
            }
            if let Some(method) = st.reflected_factory.methods.get_mut(&receiver.0) {
                method.accessible = flag;
                return Ok(None);
            }
            if rt.heap.class_id_of(receiver) == Some(SHIM_CLASS_FIELD) {
                set_object_prop(&mut st, receiver, "accessible", JValue::I32(i32::from(flag)));
                return Ok(None);
            }
            Err("unknown AccessibleObject".to_owned())
        },
    );
    reg(
        loader,
        state,
        count,
        ACCESSIBLE_OBJECT,
        "trySetAccessible",
        "()Z",
        |state, rt, args| {
            let receiver = recv_handle(args)?;
            let mut st = lock(state);
            if let Some(ctor) = st.reflected_factory.constructors.get_mut(&receiver.0) {
                ctor.accessible = true;
                return Ok(Some(JValue::I32(1)));
            }
            if let Some(method) = st.reflected_factory.methods.get_mut(&receiver.0) {
                method.accessible = true;
                return Ok(Some(JValue::I32(1)));
            }
            if rt.heap.class_id_of(receiver) == Some(SHIM_CLASS_FIELD) {
                set_object_prop(&mut st, receiver, "accessible", JValue::I32(1));
                return Ok(Some(JValue::I32(1)));
            }
            Err("unknown AccessibleObject".to_owned())
        },
    );
    reg(
        loader,
        state,
        count,
        ACCESSIBLE_OBJECT,
        "isAccessible",
        "()Z",
        |state, rt, args| {
            let receiver = recv_handle(args)?;
            let st = lock(state);
            if let Some(ctor) = st.reflected_factory.constructors.get(&receiver.0) {
                return Ok(Some(JValue::I32(i32::from(ctor.accessible))));
            }
            if let Some(method) = st.reflected_factory.methods.get(&receiver.0) {
                return Ok(Some(JValue::I32(i32::from(method.accessible))));
            }
            if rt.heap.class_id_of(receiver) == Some(SHIM_CLASS_FIELD) {
                let flag = matches!(
                    object_prop_get(&st, receiver, "accessible"),
                    JValue::I32(v) if v != 0
                );
                return Ok(Some(JValue::I32(i32::from(flag))));
            }
            Err("unknown AccessibleObject".to_owned())
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        ACCESSIBLE_OBJECT,
        "canAccess",
        "(Ljava/lang/Object;)Z",
        |loader, state, rt, args| {
            let receiver = recv_handle(args)?;
            let obj = args.get(1).copied().unwrap_or(JValue::Null);
            let st = lock(state);
            if let Some(ctor) = st.reflected_factory.constructors.get(&receiver.0) {
                let allowed = ctor.accessible || ctor.modifiers & ACC_PUBLIC != 0;
                drop(st);
                if !is_null_value(obj) {
                    return Err(loader.implicit_exception("java/lang/IllegalArgumentException", rt));
                }
                return Ok(Some(JValue::I32(i32::from(allowed))));
            }
            if let Some(method) = st.reflected_factory.methods.get(&receiver.0) {
                let (is_static, allowed) = (method.is_static, method.accessible || method.public);
                drop(st);
                if is_static && !is_null_value(obj) {
                    return Err(loader.implicit_exception("java/lang/IllegalArgumentException", rt));
                }
                if !is_static && is_null_value(obj) {
                    return Err(loader.implicit_exception("java/lang/IllegalArgumentException", rt));
                }
                return Ok(Some(JValue::I32(i32::from(allowed))));
            }
            if rt.heap.class_id_of(receiver) == Some(SHIM_CLASS_FIELD) {
                let accessible = matches!(
                    object_prop_get(&st, receiver, "accessible"),
                    JValue::I32(v) if v != 0
                );
                let is_public = matches!(
                    rt.heap.get_field(receiver, 3),
                    Ok(JValue::I32(mods)) if mods & i32::from(ACC_PUBLIC) != 0
                );
                return Ok(Some(JValue::I32(i32::from(accessible || is_public))));
            }
            Err("unknown AccessibleObject".to_owned().into())
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform_loader::PlatformClassIndex;
    use std::{fs, path::PathBuf, process::Command};

    // ----- minimal independent class-file builder -----

    #[derive(Clone, PartialEq)]
    enum CpE {
        Utf8(String),
        Class(u16),
        String(u16),
        Nat(u16, u16),
        Field(u16, u16),
        Method(u16, u16),
    }

    struct CpB {
        entries: Vec<CpE>,
        code_attr: u16,
    }

    impl CpB {
        fn new() -> Self {
            let mut b = Self {
                entries: Vec::new(),
                code_attr: 0,
            };
            b.code_attr = b.utf8("Code");
            b
        }
        fn push(&mut self, e: CpE) -> u16 {
            if let Some(i) = self.entries.iter().position(|x| *x == e) {
                return (i + 1) as u16;
            }
            self.entries.push(e);
            self.entries.len() as u16
        }
        fn utf8(&mut self, s: &str) -> u16 {
            self.push(CpE::Utf8(s.to_owned()))
        }
        fn class(&mut self, name: &str) -> u16 {
            let n = self.utf8(name);
            self.push(CpE::Class(n))
        }
        fn string(&mut self, s: &str) -> u16 {
            let n = self.utf8(s);
            self.push(CpE::String(n))
        }
        fn nat(&mut self, name: &str, desc: &str) -> u16 {
            let (n, d) = (self.utf8(name), self.utf8(desc));
            self.push(CpE::Nat(n, d))
        }
        fn field(&mut self, owner: &str, name: &str, desc: &str) -> u16 {
            let c = self.class(owner);
            let n = self.nat(name, desc);
            self.push(CpE::Field(c, n))
        }
        fn method(&mut self, owner: &str, name: &str, desc: &str) -> u16 {
            let c = self.class(owner);
            let n = self.nat(name, desc);
            self.push(CpE::Method(c, n))
        }
        fn encode(&self, out: &mut Vec<u8>) {
            out.extend_from_slice(&((self.entries.len() + 1) as u16).to_be_bytes());
            for e in &self.entries {
                match e {
                    CpE::Utf8(s) => {
                        out.push(1);
                        out.extend_from_slice(&(s.len() as u16).to_be_bytes());
                        out.extend_from_slice(s.as_bytes());
                    }
                    CpE::Class(n) => {
                        out.push(7);
                        out.extend_from_slice(&n.to_be_bytes());
                    }
                    CpE::String(n) => {
                        out.push(8);
                        out.extend_from_slice(&n.to_be_bytes());
                    }
                    CpE::Nat(a, b) => {
                        out.push(12);
                        out.extend_from_slice(&a.to_be_bytes());
                        out.extend_from_slice(&b.to_be_bytes());
                    }
                    CpE::Field(a, b) => {
                        out.push(9);
                        out.extend_from_slice(&a.to_be_bytes());
                        out.extend_from_slice(&b.to_be_bytes());
                    }
                    CpE::Method(a, b) => {
                        out.push(10);
                        out.extend_from_slice(&a.to_be_bytes());
                        out.extend_from_slice(&b.to_be_bytes());
                    }
                }
            }
        }
    }

    struct M {
        access: u16,
        name: &'static str,
        desc: &'static str,
        code: Vec<u8>,
        stack: u16,
        locals: u16,
    }

    struct F {
        access: u16,
        name: &'static str,
        desc: &'static str,
    }

    fn ldc(idx: u16) -> Vec<u8> {
        if idx < 256 {
            vec![0x12, idx as u8]
        } else {
            let mut v = vec![0x13];
            v.extend_from_slice(&idx.to_be_bytes());
            v
        }
    }

    fn cat(parts: &[Vec<u8>]) -> Vec<u8> {
        parts.iter().flatten().copied().collect()
    }

    fn refc(op: u8, idx: u16) -> Vec<u8> {
        let mut v = vec![op];
        v.extend_from_slice(&idx.to_be_bytes());
        v
    }

    fn build_class(
        access_flags: u16,
        name: &str,
        super_name: &str,
        mut cp: CpB,
        fields: Vec<F>,
        methods: Vec<M>,
    ) -> Vec<u8> {
        let this_class = cp.class(name);
        let super_class = cp.class(super_name);
        let f_names: Vec<u16> = fields.iter().map(|f| cp.utf8(f.name)).collect();
        let f_descs: Vec<u16> = fields.iter().map(|f| cp.utf8(f.desc)).collect();
        let m_names: Vec<u16> = methods.iter().map(|m| cp.utf8(m.name)).collect();
        let m_descs: Vec<u16> = methods.iter().map(|m| cp.utf8(m.desc)).collect();
        let mut out = Vec::new();
        out.extend_from_slice(&[0xCA, 0xFE, 0xBA, 0xBE]);
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&52u16.to_be_bytes());
        cp.encode(&mut out);
        out.extend_from_slice(&access_flags.to_be_bytes());
        out.extend_from_slice(&this_class.to_be_bytes());
        out.extend_from_slice(&super_class.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&(fields.len() as u16).to_be_bytes());
        for (i, f) in fields.iter().enumerate() {
            out.extend_from_slice(&f.access.to_be_bytes());
            out.extend_from_slice(&f_names[i].to_be_bytes());
            out.extend_from_slice(&f_descs[i].to_be_bytes());
            out.extend_from_slice(&0u16.to_be_bytes());
        }
        out.extend_from_slice(&(methods.len() as u16).to_be_bytes());
        for (i, m) in methods.iter().enumerate() {
            out.extend_from_slice(&m.access.to_be_bytes());
            out.extend_from_slice(&m_names[i].to_be_bytes());
            out.extend_from_slice(&m_descs[i].to_be_bytes());
            out.extend_from_slice(&1u16.to_be_bytes());
            out.extend_from_slice(&cp.code_attr.to_be_bytes());
            out.extend_from_slice(&(12 + m.code.len() as u32).to_be_bytes());
            out.extend_from_slice(&m.stack.to_be_bytes());
            out.extend_from_slice(&m.locals.to_be_bytes());
            out.extend_from_slice(&(m.code.len() as u32).to_be_bytes());
            out.extend_from_slice(&m.code);
            out.extend_from_slice(&0u16.to_be_bytes());
            out.extend_from_slice(&0u16.to_be_bytes());
        }
        out.extend_from_slice(&0u16.to_be_bytes());
        out
    }

    fn ctor_target_bytes() -> Vec<u8> {
        let mut cp = CpB::new();
        let object_init = cp.method("java/lang/Object", "<init>", "()V");
        let clinit_field = cp.field("demo/CtorTarget", "CLINIT", "I");
        let calls_field = cp.field("demo/CtorTarget", "CALLS", "I");
        let tag_field = cp.field("demo/CtorTarget", "tag", "Ljava/lang/String;");
        let num_field = cp.field("demo/CtorTarget", "num", "J");
        let str_default = cp.string("default");
        let str_boom = cp.string("ctor-boom");
        let ise_class = cp.class("java/lang/IllegalStateException");
        let ise_init = cp.method(
            "java/lang/IllegalStateException",
            "<init>",
            "(Ljava/lang/String;)V",
        );

        let inc_calls = cat(&[
            refc(0xB2, calls_field),
            vec![0x04, 0x60], // iconst_1; iadd
            refc(0xB3, calls_field),
        ]);

        let fields = vec![
            F { access: 0x0009, name: "CLINIT", desc: "I" },
            F { access: 0x0009, name: "CALLS", desc: "I" },
            F { access: 0x0001, name: "tag", desc: "Ljava/lang/String;" },
            F { access: 0x0001, name: "num", desc: "J" },
        ];
        let methods = vec![
            // <clinit>: CLINIT = 77
            M {
                access: 0x0008,
                name: "<clinit>",
                desc: "()V",
                code: cat(&[vec![0x10, 77], refc(0xB3, clinit_field), vec![0xB1]]),
                stack: 1,
                locals: 0,
            },
            // public <init>()V -> tag = "default", CALLS++
            M {
                access: 0x0001,
                name: "<init>",
                desc: "()V",
                code: cat(&[
                    vec![0x2A],
                    refc(0xB7, object_init),
                    inc_calls.clone(),
                    vec![0x2A],
                    ldc(str_default),
                    refc(0xB5, tag_field),
                    vec![0xB1],
                ]),
                stack: 2,
                locals: 1,
            },
            // public <init>(Ljava/lang/String;)V -> tag = arg1, CALLS++
            M {
                access: 0x0001,
                name: "<init>",
                desc: "(Ljava/lang/String;)V",
                code: cat(&[
                    vec![0x2A],
                    refc(0xB7, object_init),
                    inc_calls.clone(),
                    vec![0x2A, 0x2B],
                    refc(0xB5, tag_field),
                    vec![0xB1],
                ]),
                stack: 2,
                locals: 2,
            },
            // public <init>(Ljava/lang/String;J)V -> tag = arg1, num = arg2, CALLS++
            M {
                access: 0x0001,
                name: "<init>",
                desc: "(Ljava/lang/String;J)V",
                code: cat(&[
                    vec![0x2A],
                    refc(0xB7, object_init),
                    inc_calls.clone(),
                    vec![0x2A, 0x2B],
                    refc(0xB5, tag_field),
                    vec![0x2A, 0x20], // aload_0; lload_2
                    refc(0xB5, num_field),
                    vec![0xB1],
                ]),
                stack: 3,
                locals: 4,
            },
            // private <init>(I)V -> num = (long)arg1, CALLS++
            M {
                access: 0x0002,
                name: "<init>",
                desc: "(I)V",
                code: cat(&[
                    vec![0x2A],
                    refc(0xB7, object_init),
                    inc_calls.clone(),
                    vec![0x2A, 0x1B, 0x85], // aload_0; iload_1; i2l
                    refc(0xB5, num_field),
                    vec![0xB1],
                ]),
                stack: 3,
                locals: 2,
            },
            // public <init>(Z)V -> CALLS++, throws IllegalStateException("ctor-boom")
            M {
                access: 0x0001,
                name: "<init>",
                desc: "(Z)V",
                code: cat(&[
                    vec![0x2A],
                    refc(0xB7, object_init),
                    inc_calls,
                    refc(0xBB, ise_class),
                    vec![0x59],
                    ldc(str_boom),
                    refc(0xB7, ise_init),
                    vec![0xBF],
                ]),
                stack: 3,
                locals: 2,
            },
        ];
        build_class(0x0021, "demo/CtorTarget", "java/lang/Object", cp, fields, methods)
    }

    fn abstract_class_bytes() -> Vec<u8> {
        let mut cp = CpB::new();
        let object_init = cp.method("java/lang/Object", "<init>", "()V");
        let methods = vec![M {
            access: 0x0001,
            name: "<init>",
            desc: "()V",
            code: cat(&[vec![0x2A], refc(0xB7, object_init), vec![0xB1]]),
            stack: 1,
            locals: 1,
        }];
        build_class(
            0x0421, // ACC_PUBLIC | ACC_SUPER | ACC_ABSTRACT
            "demo/AbstractTarget",
            "java/lang/Object",
            cp,
            vec![],
            methods,
        )
    }

    fn interface_bytes() -> Vec<u8> {
        let cp = CpB::new();
        build_class(
            0x0601, // ACC_PUBLIC | ACC_INTERFACE | ACC_ABSTRACT
            "demo/IfaceTarget",
            "java/lang/Object",
            cp,
            vec![],
            vec![],
        )
    }

    fn enum_bytes() -> Vec<u8> {
        let mut cp = CpB::new();
        let object_init = cp.method("java/lang/Object", "<init>", "()V");
        let methods = vec![M {
            access: 0x0002,
            name: "<init>",
            desc: "(Ljava/lang/String;I)V",
            code: cat(&[vec![0x2A], refc(0xB7, object_init), vec![0xB1]]),
            stack: 1,
            locals: 3,
        }];
        build_class(
            0x4031, // ACC_PUBLIC | ACC_FINAL | ACC_SUPER | ACC_ENUM
            "demo/EnumTarget",
            "java/lang/Enum",
            cp,
            vec![],
            methods,
        )
    }

    fn setup() -> (ModClassLoader, McRuntime) {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        loader.define_class_bytes(&ctor_target_bytes()).unwrap();
        loader.define_class_bytes(&abstract_class_bytes()).unwrap();
        loader.define_class_bytes(&interface_bytes()).unwrap();
        loader.define_class_bytes(&enum_bytes()).unwrap();
        (loader, McRuntime::new())
    }

    fn mirror(loader: &mut ModClassLoader, rt: &mut McRuntime, name: &str) -> JValue {
        loader.class_object_for_name(name, rt)
    }

    fn lookup_ctor(
        loader: &mut ModClassLoader,
        rt: &mut McRuntime,
        owner: &str,
        declared: bool,
        params: &[&str],
    ) -> Result<JValue, ClassLoadError> {
        let cls = mirror(loader, rt, owner);
        let elems: Vec<JValue> = params.iter().map(|p| mirror(loader, rt, p)).collect();
        let array = alloc_object_array(rt, &elems);
        let method = if declared {
            "getDeclaredConstructor"
        } else {
            "getConstructor"
        };
        loader
            .invoke_static(CLASS, method, GET_CTOR_DESC, &[cls, array], rt)
            .map(|v| v.unwrap_or(JValue::Null))
    }

    fn new_instance(
        loader: &mut ModClassLoader,
        rt: &mut McRuntime,
        ctor: JValue,
        args: &[JValue],
    ) -> Result<JValue, ClassLoadError> {
        let array = alloc_object_array(rt, args);
        loader
            .invoke_static(CONSTRUCTOR, "newInstance", NEW_INSTANCE_DESC, &[ctor, array], rt)
            .map(|v| v.unwrap_or(JValue::Null))
    }

    fn boxed_int(loader: &mut ModClassLoader, rt: &mut McRuntime, v: i32) -> JValue {
        loader
            .invoke_static("java/lang/Integer", "valueOf", "(I)Ljava/lang/Integer;", &[JValue::I32(v)], rt)
            .unwrap()
            .unwrap()
    }

    fn boxed_bool(loader: &mut ModClassLoader, rt: &mut McRuntime, v: bool) -> JValue {
        loader
            .invoke_static(
                "java/lang/Boolean",
                "valueOf",
                "(Z)Ljava/lang/Boolean;",
                &[JValue::I32(i32::from(v))],
                rt,
            )
            .unwrap()
            .unwrap()
    }

    fn exc_class(err: &ClassLoadError) -> &str {
        match err {
            ClassLoadError::JavaException { class, .. } => class,
            other => panic!("expected java exception, got {other:?}"),
        }
    }

    #[test]
    fn constructor_lookup_enumeration_mirrors_and_exact_invocation() {
        let (mut loader, mut rt) = setup();
        let owner = mirror(&mut loader, &mut rt, "demo/CtorTarget");

        // Enumeration does not initialize the class.
        let pub_arr = loader
            .invoke_static(CLASS, "getConstructors", ALL_CTORS_DESC, &[owner], &mut rt)
            .unwrap()
            .unwrap();
        let decl_arr = loader
            .invoke_static(CLASS, "getDeclaredConstructors", ALL_CTORS_DESC, &[owner], &mut rt)
            .unwrap()
            .unwrap();
        assert_eq!(loader.get_static("demo/CtorTarget", "CLINIT"), Some(JValue::I32(0)));
        assert_eq!(array_len_of(&rt, pub_arr.as_ref().unwrap()), Some(4));
        assert_eq!(array_len_of(&rt, decl_arr.as_ref().unwrap()), Some(5));

        // getDeclaredConstructors0 matches publicOnly flag.
        let raw_pub = loader
            .invoke_static(
                CLASS,
                "getDeclaredConstructors0",
                DECLARED_CTORS0_DESC,
                &[owner, JValue::I32(1)],
                &mut rt,
            )
            .unwrap()
            .unwrap();
        assert_eq!(array_len_of(&rt, raw_pub.as_ref().unwrap()), Some(4));

        // Fresh mirrors on repeated calls; equals/hashCode/getDeclaringClass/getParameterTypes/getParameterCount/getModifiers.
        let c1 = lookup_ctor(&mut loader, &mut rt, "demo/CtorTarget", false, &["java/lang/String", "long"]).unwrap();
        let c2 = lookup_ctor(&mut loader, &mut rt, "demo/CtorTarget", false, &["java/lang/String", "J"]).unwrap();
        assert_ne!(c1, c2);
        assert_eq!(
            loader.invoke_static(CONSTRUCTOR, "equals", "(Ljava/lang/Object;)Z", &[c1, c2], &mut rt).unwrap(),
            Some(JValue::I32(1))
        );
        assert_eq!(
            loader.invoke_static(CONSTRUCTOR, "hashCode", "()I", &[c1], &mut rt).unwrap(),
            loader.invoke_static(CONSTRUCTOR, "hashCode", "()I", &[c2], &mut rt).unwrap()
        );
        assert_eq!(
            loader.invoke_static(CONSTRUCTOR, "getDeclaringClass", "()Ljava/lang/Class;", &[c1], &mut rt).unwrap(),
            Some(owner)
        );
        assert_eq!(
            loader.invoke_static(CONSTRUCTOR, "getModifiers", "()I", &[c1], &mut rt).unwrap(),
            Some(JValue::I32(1))
        );
        assert_eq!(
            loader.invoke_static(CONSTRUCTOR, "getParameterCount", "()I", &[c1], &mut rt).unwrap(),
            Some(JValue::I32(2))
        );
        let ptypes = loader
            .invoke_static(CONSTRUCTOR, "getParameterTypes", "()[Ljava/lang/Class;", &[c1], &mut rt)
            .unwrap()
            .unwrap();
        let p_arr = ptypes.as_ref().unwrap();
        assert_eq!(array_len_of(&rt, p_arr), Some(2));
        assert_eq!(
            array_elem_of(&rt, p_arr, 0),
            Some(mirror(&mut loader, &mut rt, "java/lang/String"))
        );
        assert_eq!(
            array_elem_of(&rt, p_arr, 1),
            Some(mirror(&mut loader, &mut rt, "long"))
        );

        // Actual invocation with String + widened int->long runs <clinit> and <init> once.
        let s = JValue::Ref(rt.heap.alloc_string("hello".to_owned()));
        let five = boxed_int(&mut loader, &mut rt, 5);
        let inst = new_instance(&mut loader, &mut rt, c1, &[s, five]).unwrap();
        let inst_h = inst.as_ref().unwrap();
        assert_eq!(loader.get_static("demo/CtorTarget", "CLINIT"), Some(JValue::I32(77)));
        assert_eq!(loader.get_static("demo/CtorTarget", "CALLS"), Some(JValue::I32(1)));
        let tag = loader.get_instance_field_by_name(inst_h, "tag", &rt).unwrap();
        assert_eq!(rt.heap.java_string(tag.as_ref().unwrap()).unwrap(), "hello");
        assert_eq!(
            loader.get_instance_field_by_name(inst_h, "num", &rt),
            Some(JValue::I64(5))
        );

        // Null parameterTypes array -> 0-arg constructor, null initargs -> 0-arg invocation.
        let c0 = loader
            .invoke_static(CLASS, "getConstructor", GET_CTOR_DESC, &[owner, JValue::Null], &mut rt)
            .unwrap()
            .unwrap();
        let inst0 = loader
            .invoke_static(CONSTRUCTOR, "newInstance", NEW_INSTANCE_DESC, &[c0, JValue::Null], &mut rt)
            .unwrap()
            .unwrap();
        let tag0 = loader.get_instance_field_by_name(inst0.as_ref().unwrap(), "tag", &rt).unwrap();
        assert_eq!(rt.heap.java_string(tag0.as_ref().unwrap()).unwrap(), "default");
        assert_eq!(loader.get_static("demo/CtorTarget", "CALLS"), Some(JValue::I32(2)));
    }

    #[test]
    fn constructor_negative_controls_access_exceptions_and_once() {
        let (mut loader, mut rt) = setup();

        // Missing overloads (including supertype-only and widening-only lookup) -> NoSuchMethodException.
        for (declared, params) in [
            (false, vec!["java/lang/Object"]),
            (false, vec!["long"]),
            (false, vec!["int"]), // private constructor invisible to getConstructor
            (true, vec!["java/lang/Object"]),
            (true, vec!["double"]),
        ] {
            let err = lookup_ctor(&mut loader, &mut rt, "demo/CtorTarget", declared, &params).unwrap_err();
            assert_eq!(exc_class(&err), "java/lang/NoSuchMethodException", "{declared} {params:?}");
        }

        // Unsupported types: primitive, array, interface -> empty enumeration & NoSuchMethodException.
        for ty in ["int", "[Ljava/lang/String;", "demo/IfaceTarget"] {
            let m = mirror(&mut loader, &mut rt, ty);
            let arr = loader
                .invoke_static(CLASS, "getDeclaredConstructors", ALL_CTORS_DESC, &[m], &mut rt)
                .unwrap()
                .unwrap();
            assert_eq!(array_len_of(&rt, arr.as_ref().unwrap()), Some(0), "{ty}");
            let err = lookup_ctor(&mut loader, &mut rt, ty, true, &[]).unwrap_err();
            assert_eq!(exc_class(&err), "java/lang/NoSuchMethodException", "{ty}");
        }

        // Missing/unloaded class fails explicitly with ClassNotFound (no fabricated constructor).
        let missing = lookup_ctor(&mut loader, &mut rt, "demo/DoesNotExist", true, &[]).unwrap_err();
        assert!(matches!(missing, ClassLoadError::ClassNotFound(ref n) if n == "demo/DoesNotExist"));

        // Non-Class element in parameterTypes fails explicitly.
        let owner = mirror(&mut loader, &mut rt, "demo/CtorTarget");
        let not_a_class = JValue::Ref(rt.heap.alloc_string("not-a-class".to_owned()));
        let bad_params = alloc_object_array(&mut rt, &[not_a_class]);
        let err = loader
            .invoke_static(CLASS, "getConstructor", GET_CTOR_DESC, &[owner, bad_params], &mut rt)
            .unwrap_err();
        assert!(matches!(err, ClassLoadError::NativeBridgeError(_)));

        // Private constructor: getDeclaredConstructor succeeds; newInstance throws IllegalAccessException
        // without running <clinit> or <init>.
        let priv_a = lookup_ctor(&mut loader, &mut rt, "demo/CtorTarget", true, &["int"]).unwrap();
        let priv_b = lookup_ctor(&mut loader, &mut rt, "demo/CtorTarget", true, &["int"]).unwrap();
        let nine = boxed_int(&mut loader, &mut rt, 9);
        let err = new_instance(&mut loader, &mut rt, priv_a, &[nine]).unwrap_err();
        assert_eq!(exc_class(&err), "java/lang/IllegalAccessException");
        assert_eq!(loader.get_static("demo/CtorTarget", "CLINIT"), Some(JValue::I32(0)));
        assert_eq!(loader.get_static("demo/CtorTarget", "CALLS"), Some(JValue::I32(0)));

        // setAccessible(true) on priv_a enables priv_a only, not priv_b!
        loader
            .invoke_static(CONSTRUCTOR, "setAccessible", "(Z)V", &[priv_a, JValue::I32(1)], &mut rt)
            .unwrap();
        let inst = new_instance(&mut loader, &mut rt, priv_a, &[nine]).unwrap();
        assert_eq!(
            loader.get_instance_field_by_name(inst.as_ref().unwrap(), "num", &rt),
            Some(JValue::I64(9))
        );
        assert_eq!(loader.get_static("demo/CtorTarget", "CALLS"), Some(JValue::I32(1)));
        let err_b = new_instance(&mut loader, &mut rt, priv_b, &[nine]).unwrap_err();
        assert_eq!(exc_class(&err_b), "java/lang/IllegalAccessException");
        assert_eq!(loader.get_static("demo/CtorTarget", "CALLS"), Some(JValue::I32(1)));

        // Abstract class -> lookup succeeds, newInstance throws InstantiationException.
        let abs_ctor = lookup_ctor(&mut loader, &mut rt, "demo/AbstractTarget", false, &[]).unwrap();
        let err = new_instance(&mut loader, &mut rt, abs_ctor, &[]).unwrap_err();
        assert_eq!(exc_class(&err), "java/lang/InstantiationException");

        // Enum class -> private constructor found, setAccessible(true) + newInstance -> IllegalArgumentException.
        let enum_ctor = lookup_ctor(
            &mut loader,
            &mut rt,
            "demo/EnumTarget",
            true,
            &["java/lang/String", "int"],
        )
        .unwrap();
        loader
            .invoke_static(CONSTRUCTOR, "setAccessible", "(Z)V", &[enum_ctor, JValue::I32(1)], &mut rt)
            .unwrap();
        let ename = JValue::Ref(rt.heap.alloc_string("A".to_owned()));
        let zero = boxed_int(&mut loader, &mut rt, 0);
        let err = new_instance(&mut loader, &mut rt, enum_ctor, &[ename, zero]).unwrap_err();
        assert_eq!(exc_class(&err), "java/lang/IllegalArgumentException");

        // Throwing constructor -> InvocationTargetException carrying cause, invoked exactly once.
        let boom_ctor = lookup_ctor(&mut loader, &mut rt, "demo/CtorTarget", false, &["boolean"]).unwrap();
        let t = boxed_bool(&mut loader, &mut rt, true);
        let err = new_instance(&mut loader, &mut rt, boom_ctor, &[t]).unwrap_err();
        assert_eq!(exc_class(&err), "java/lang/reflect/InvocationTargetException");
        assert_eq!(loader.get_static("demo/CtorTarget", "CALLS"), Some(JValue::I32(2)));
        let ClassLoadError::JavaException { object: wrapper, .. } = err else {
            panic!("wrapper expected");
        };
        for getter in ["getCause", "getTargetException"] {
            let cause = loader
                .invoke_static(
                    "java/lang/reflect/InvocationTargetException",
                    getter,
                    "()Ljava/lang/Throwable;",
                    &[JValue::Ref(wrapper)],
                    &mut rt,
                )
                .unwrap()
                .unwrap();
            assert_eq!(
                loader.class_name_of_handle(cause.as_ref().unwrap(), &rt).as_deref(),
                Some("java/lang/IllegalStateException")
            );
        }

        // Wrong argument types (null for primitive, wrong ref type, wrong arity) -> IllegalArgumentException.
        let str_ctor = lookup_ctor(&mut loader, &mut rt, "demo/CtorTarget", false, &["java/lang/String"]).unwrap();
        let err = new_instance(&mut loader, &mut rt, str_ctor, &[nine]).unwrap_err();
        assert_eq!(exc_class(&err), "java/lang/IllegalArgumentException");
        let err = new_instance(&mut loader, &mut rt, boom_ctor, &[JValue::Null]).unwrap_err();
        assert_eq!(exc_class(&err), "java/lang/IllegalArgumentException");
        let err = new_instance(&mut loader, &mut rt, str_ctor, &[]).unwrap_err();
        assert_eq!(exc_class(&err), "java/lang/IllegalArgumentException");
        assert_eq!(loader.get_static("demo/CtorTarget", "CALLS"), Some(JValue::I32(2)));
    }

    #[test]
    #[ignore = "set MCHYPER_JDK to the JDK 21 used by the pack probe"]
    fn constructors_match_selected_jdk() {
        let home = PathBuf::from(std::env::var_os("MCHYPER_JDK").expect("MCHYPER_JDK"));
        let dir = std::env::temp_dir().join(format!("mchyper-ctors-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let run = |tool: &str, args: &[&str]| {
            let output = Command::new(
                home.join("bin")
                    .join(format!("{tool}{}", std::env::consts::EXE_SUFFIX)),
            )
            .current_dir(&dir)
            .args(args)
            .output()
            .unwrap();
            assert!(
                output.status.success(),
                "{tool} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap()
        };
        fs::write(dir.join("CtorProbe.java"), oracle_source("CtorProbe")).unwrap();
        fs::write(dir.join("ReflectAccessCalls.java"), oracle_source("ReflectAccessCalls")).unwrap();
        let export = "--add-exports=java.base/jdk.internal.reflect=ALL-UNNAMED";
        run("javac", &[export, "-proc:none", "CtorProbe.java", "ReflectAccessCalls.java"]);
        let factory: i32 = run("java", &[export, "-cp", ".", "ReflectAccessCalls"]).trim().parse().unwrap();
        assert_eq!(factory, 42);
        let stock: i32 = run("java", &["-cp", ".", "CtorProbe"])
            .trim()
            .parse()
            .unwrap();
        assert_eq!(stock, 423);

        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        loader.set_platform_index(Arc::new(PlatformClassIndex::from_jars(vec![
            home.join("jmods/java.base.jmod"),
        ])));
        for name in [
            "CtorLog",
            "CtorIface",
            "CtorAbstract",
            "CtorEnum",
            "CtorSample",
            "CtorProbe",
            "ReflectAccessCalls",
            "ReflectAccessCalls$Cached",
        ] {
            let bytes = fs::read(dir.join(format!("{name}.class"))).unwrap();
            loader.define_class_bytes(&bytes).unwrap();
        }
        let mut rt = McRuntime::new();
        loader.capture_platform_init_errors();
        let via_factory = loader.invoke_static("ReflectAccessCalls", "probe", "()I", &[], &mut rt);
        assert_eq!(via_factory.unwrap(), Some(JValue::I32(factory)), "{:?}", loader.platform_init_errors());
        assert!(loader.platform_init_errors().is_empty(), "{:?}", loader.platform_init_errors());
        let actual = loader
            .invoke_static("CtorProbe", "probe", "()I", &[], &mut rt)
            .expect("CtorProbe.probe");
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(actual, Some(JValue::I32(stock)));
    }
}
