//! Reflective access to no-argument static factories in loaded bytecode.
//! Resolve the declaring class without initialization. Only invoke initializes it.
use super::*;
use crate::classloader::SHIM_CLASS_METHOD;

const METHOD: &str = "java/lang/reflect/Method";

#[derive(Clone)]
pub(super) struct Method {
    owner: String,
    name: String,
    desc: String,
    public: bool,
    accessible: bool,
}

fn empty_args(rt: &McRuntime, arg: JValue) -> bool {
    is_null_value(arg) || arg.as_ref().and_then(|h| array_len_of(rt, h)) == Some(0)
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    reg_ctx(
        loader,
        state,
        count,
        "java/lang/Class",
        "getDeclaredMethod",
        "(Ljava/lang/String;[Ljava/lang/Class;)Ljava/lang/reflect/Method;",
        |loader, state, rt, args| {
            let class = recv_handle(args)?;
            let owner = loader
                .class_name_of_object(class)
                .ok_or("getDeclaredMethod requires a class mirror".to_owned())?
                .to_owned();
            if args.len() != 3 || !empty_args(rt, args[2]) {
                return Err("parameterized reflective lookup unsupported"
                    .to_owned()
                    .into());
            }
            if is_null_value(args[1]) {
                return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
            }
            let name = str_arg(rt, args, 1)?;
            if !loader.ensure_class_loaded(&owner) {
                return Err(ClassLoadError::ClassNotFound(owner));
            }
            let class = loader.loaded_class(&owner).unwrap();
            let mut candidates = class.methods.iter().filter(|m| {
                m.name == name && !name.starts_with('<') && m.descriptor.starts_with("()")
            });
            let Some(method) = candidates.next() else {
                return Err(loader.implicit_exception("java/lang/NoSuchMethodException", rt));
            };
            if candidates.next().is_some()
                || !method.is_static
                || !matches!(
                    method.descriptor.as_bytes().get(2),
                    Some(b'L' | b'[' | b'V')
                )
            {
                return Err(format!(
                    "unsupported reflective target {owner}.{name}{}",
                    method.descriptor
                )
                .into());
            }
            let handle = rt.heap.alloc_instance(SHIM_CLASS_METHOD, 0);
            lock(state).methods.insert(
                handle.0,
                Method {
                    owner,
                    name,
                    desc: method.descriptor.clone(),
                    public: method.is_public,
                    accessible: false,
                },
            );
            Ok(Some(JValue::Ref(handle)))
        },
    );
    reg(
        loader,
        state,
        count,
        METHOD,
        "setAccessible",
        "(Z)V",
        |state, _, args| {
            let receiver = recv_handle(args)?;
            let mut st = lock(state);
            let method = st
                .methods
                .get_mut(&receiver.0)
                .ok_or("unknown reflected method".to_owned())?;
            method.accessible = i32_arg(args, 1)? != 0;
            Ok(None)
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        METHOD,
        "invoke",
        "(Ljava/lang/Object;[Ljava/lang/Object;)Ljava/lang/Object;",
        |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let method = lock(state)
                .methods
                .get(&handle.0)
                .cloned()
                .ok_or("unknown reflected method".to_owned())?;
            if !method.public && !method.accessible {
                return Err(loader.implicit_exception("java/lang/IllegalAccessException", rt));
            }
            if args.len() != 3 || !empty_args(rt, args[2]) {
                return Err(loader.implicit_exception("java/lang/IllegalArgumentException", rt));
            }
            loader.ensure_initialized(&method.owner, rt)?;
            match loader.invoke_static(&method.owner, &method.name, &method.desc, &[], rt) {
                Ok(value) => Ok(Some(value.unwrap_or(JValue::Null))),
                Err(ClassLoadError::JavaException { object, .. }) => {
                    let error = loader
                        .implicit_exception("java/lang/reflect/InvocationTargetException", rt);
                    if let ClassLoadError::JavaException {
                        object: wrapper, ..
                    } = &error
                    {
                        set_object_prop(&mut lock(state), *wrapper, "cause", JValue::Ref(object));
                    }
                    Err(error)
                }
                Err(other) => Err(other),
            }
        },
    );
    reg(
        loader,
        state,
        count,
        "java/lang/reflect/InvocationTargetException",
        "getCause",
        "()Ljava/lang/Throwable;",
        |state, _, args| {
            Ok(Some(object_prop_get(
                &lock(state),
                recv_handle(args)?,
                "cause",
            )))
        },
    );
}
