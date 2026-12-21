//! Class-path service descriptors are discovered in loader order. Stream
//! providers are factories. Only the service iterator caches their products.
use super::*;
use crate::mod_shims::optional::alloc_optional;
use crate::mod_shims::streams::alloc_stream;
use crate::classloader::{SHIM_CLASS_SERVICE_LOADER, SHIM_CLASS_SERVICE_PROVIDER};

const LOADER: &str = "java/util/ServiceLoader";
const PROVIDER: &str = "java/util/ServiceLoader$Provider";
const ERROR: &str = "java/util/ServiceConfigurationError";

#[derive(Default)]
pub(super) struct Services {
    loaders: HashMap<i32, Vec<JValue>>,
    providers: HashMap<i32, (String, String)>,
    instances: HashMap<i32, JValue>,
    pub(super) iterators: HashSet<i32>,
}

fn items(state: &Arc<Mutex<ShimState>>, args: &[JValue]) -> Result<Vec<JValue>, String> {
    let loader = recv_handle(args)?;
    lock(state)
        .services
        .loaders
        .get(&loader.0)
        .cloned()
        .ok_or_else(|| "unknown service loader".to_owned())
}

fn provider_type(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    handle: ObjHandle,
) -> Result<String, ClassLoadError> {
    let (service, name) = lock(state)
        .services
        .providers
        .get(&handle.0)
        .cloned()
        .ok_or_else(|| "unknown service provider".to_owned())?;
    if !loader.ensure_class_loaded(&name)
        || !loader.is_assignable_from(&service, &name)
        || !loader.loaded_class(&name).is_some_and(|c| {
            c.methods
                .iter()
                .any(|m| m.name == "<init>" && m.descriptor == "()V" && m.is_public)
        })
    {
        return Err(loader.implicit_exception(ERROR, rt));
    }
    Ok(name)
}

fn create(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    handle: ObjHandle,
) -> Result<JValue, ClassLoadError> {
    let name = provider_type(loader, state, rt, handle)?;
    // A constructor can re-enter any shim, including another service loader.
    let result = loader.new_instance(&name, rt).and_then(|object| {
        loader.invoke_constructor(object, &name, "()V", &[], rt)?;
        Ok(JValue::Ref(object))
    });
    match result {
        Err(ClassLoadError::JavaException { object, .. }) => {
            let error = loader.implicit_exception(ERROR, rt);
            if let ClassLoadError::JavaException {
                object: wrapper, ..
            } = &error
            {
                set_object_prop(&mut lock(state), *wrapper, "cause", JValue::Ref(object));
            }
            Err(error)
        }
        other => other,
    }
}

pub(super) fn cached(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    provider: JValue,
) -> Result<JValue, ClassLoadError> {
    let handle = recv_handle(&[provider])?;
    if let Some(value) = lock(state).services.instances.get(&handle.0).copied() {
        return Ok(value);
    }
    let value = create(loader, state, rt, handle)?;
    lock(state).services.instances.insert(handle.0, value);
    Ok(value)
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    for (method, desc) in [
        ("load", "(Ljava/lang/Class;)Ljava/util/ServiceLoader;"),
        (
            "load",
            "(Ljava/lang/Class;Ljava/lang/ClassLoader;)Ljava/util/ServiceLoader;",
        ),
        (
            "loadInstalled",
            "(Ljava/lang/Class;)Ljava/util/ServiceLoader;",
        ),
    ] {
        reg_ctx(
            loader,
            state,
            count,
            LOADER,
            method,
            desc,
            move |loader, state, rt, args| {
                let class = recv_handle(args)
                    .map_err(|_| loader.implicit_exception("java/lang/NullPointerException", rt))?;
                let service = loader
                    .class_name_of_object(class)
                    .ok_or_else(|| "service requires a class mirror".to_owned())?
                    .to_owned();
                let names = if method == "loadInstalled" {
                    loader.installed_providers(&service)?
                } else {
                    loader.service_providers(&service.replace('/', "."))
                };
                let handle = rt.heap.alloc_instance(SHIM_CLASS_SERVICE_LOADER, 0);
                let mut st = lock(state);
                let mut providers = Vec::with_capacity(names.len());
                for name in names {
                    let p = rt.heap.alloc_instance(SHIM_CLASS_SERVICE_PROVIDER, 0);
                    st.services.providers.insert(p.0, (service.clone(), name));
                    providers.push(JValue::Ref(p));
                }
                st.services.loaders.insert(handle.0, providers);
                Ok(Some(JValue::Ref(handle)))
            },
        );
    }
    reg_ctx(
        loader,
        state,
        count,
        PROVIDER,
        "get",
        "()Ljava/lang/Object;",
        |loader, state, rt, args| create(loader, state, rt, recv_handle(args)?).map(Some),
    );
    reg_ctx(
        loader,
        state,
        count,
        PROVIDER,
        "type",
        "()Ljava/lang/Class;",
        |loader, state, rt, args| {
            let name = provider_type(loader, state, rt, recv_handle(args)?)?;
            Ok(Some(loader.class_object_for_name(&name, rt)))
        },
    );
    reg(
        loader,
        state,
        count,
        LOADER,
        "iterator",
        "()Ljava/util/Iterator;",
        |state, rt, args| {
            let providers = items(state, args)?;
            let it = rt.heap.alloc_instance(SHIM_CLASS_ITERATOR, 0);
            let mut st = lock(state);
            st.services.iterators.insert(it.0);
            st.collections.iterators.insert(it.0, (providers, 0));
            Ok(Some(JValue::Ref(it)))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        LOADER,
        "findFirst",
        "()Ljava/util/Optional;",
        |loader, state, rt, args| {
            let first = items(state, args)?
                .first()
                .copied()
                .map(|p| cached(loader, state, rt, p))
                .transpose()?;
            Ok(Some(alloc_optional(rt, &mut lock(state), first)))
        },
    );
    reg(
        loader,
        state,
        count,
        LOADER,
        "stream",
        "()Ljava/util/stream/Stream;",
        |state, rt, args| {
            let providers = items(state, args)?;
            Ok(Some(alloc_stream(rt, &mut lock(state), providers)))
        },
    );
}
