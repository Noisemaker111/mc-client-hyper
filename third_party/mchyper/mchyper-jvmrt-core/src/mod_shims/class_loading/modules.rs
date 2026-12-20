//! Module identity for the indexed JDK and the flat application classpath.
//! Module layers and descriptors are owned by the Java module system.
use super::*;

#[cfg(test)]
mod tests;

const MODULE: &str = "java/lang/Module";
const MODULE_LOOKUP: &str = "(Ljava/lang/Module;Ljava/lang/String;)Ljava/lang/Class;";

fn module_name(loader: &ModClassLoader, name: &str) -> Option<String> {
    let element = name.trim_start_matches('[');
    let name = if element.len() != name.len() {
        match element
            .strip_prefix('L')
            .and_then(|name| name.strip_suffix(';'))
        {
            Some(name) => name,
            None => return Some("java.base".into()),
        }
    } else {
        name
    };
    if matches!(
        name,
        "boolean" | "byte" | "char" | "short" | "int" | "long" | "float" | "double" | "void"
    ) {
        return Some("java.base".into());
    }
    loader.jdk_module(name).map(str::to_owned)
}

fn class_module(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    args: &[JValue],
) -> Result<Option<JValue>, ClassLoadError> {
    let name = loader
        .class_name_of_object(recv_handle(args)?)
        .ok_or_else(|| "getModule requires a Class mirror".to_owned())?;
    let module = module_name(loader, name);
    if let Some(&object) = lock(state).class_loaders.modules.get(&module) {
        return Ok(Some(JValue::Ref(object)));
    }
    let element = name.trim_start_matches('[');
    let owner = element
        .strip_prefix('L')
        .and_then(|s| s.strip_suffix(';'))
        .unwrap_or(element);
    let scope = match module.as_deref() {
        Some("java.base") => Scope::Boot,
        Some(_) => defining(loader, owner),
        None => Scope::App,
    };
    let defining_loader = handle(loader, state, rt, scope)?
        .ok_or_else(|| "missing module class loader".to_owned())?;
    let object = loader.new_instance(MODULE, rt)?;
    loader.invoke_constructor(
        object,
        MODULE,
        "(Ljava/lang/ClassLoader;)V",
        &[defining_loader],
        rt,
    )?;
    if let Some(name) = &module {
        let value = JValue::Ref(rt.heap.alloc_string(name.clone()));
        if !loader.set_instance_field_by_name(object, "name", value, rt) {
            return Err(ClassLoadError::FieldNotFound(
                "java/lang/Module.name:Ljava/lang/String;".into(),
            ));
        }
    }
    lock(state).class_loaders.modules.insert(module, object);
    Ok(Some(JValue::Ref(object)))
}

fn load_from_module(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    receiver: JValue,
    module: JValue,
    binary: JValue,
) -> Result<Option<JValue>, ClassLoadError> {
    let name = str_arg(rt, &[binary], 0)?;
    if name.is_empty() || name.contains(['/', '[', ';']) {
        return Ok(Some(JValue::Null));
    }
    let internal = name.replace('.', "/");
    let expected = loader.jdk_module(&internal).map(str::to_owned);
    let actual = lock(state).class_loaders.modules.get(&expected).copied();
    if actual.is_none()
        || actual != module.as_ref()
        || defining(loader, &internal) != scope_of(state, receiver)?
        || !loader.ensure_class_loaded(&internal)
    {
        return Ok(Some(JValue::Null));
    }
    Ok(Some(loader.class_object_for_name(&internal, rt)))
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
        "getModule",
        "()Ljava/lang/Module;",
        class_module,
    );
    reg_ctx(
        loader,
        state,
        count,
        "jdk/internal/loader/BootLoader",
        "loadClass",
        MODULE_LOOKUP,
        |l, s, r, a| load_from_module(l, s, r, JValue::Null, a[0], a[1]),
    );
    reg_ctx(
        loader,
        state,
        count,
        LOADER,
        "loadClass",
        MODULE_LOOKUP,
        |l, s, r, a| load_from_module(l, s, r, a[0], a[1], a[2]),
    );
}
