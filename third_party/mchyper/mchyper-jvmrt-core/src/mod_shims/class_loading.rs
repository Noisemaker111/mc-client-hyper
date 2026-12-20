//! JDK 21 built-in loader identities. Loading a definition and running its
//! initializer are separate operations, including for reflective callers.
use super::*;
use crate::classloader::SHIM_CLASS_CLASS_LOADER;

mod resources;
mod modules;
mod value_map;

const LOADER: &str = "java/lang/ClassLoader";
const LOOKUP: &str = "(Ljava/lang/String;)Ljava/lang/Class;";
const GET: &str = "()Ljava/lang/ClassLoader;";

#[derive(Default)]
pub(super) struct Loaders {
    app: Option<ObjHandle>,
    platform: Option<ObjHandle>,
    initiated: HashSet<(ObjHandle, String)>,
    urls: HashMap<ObjHandle, resources::Location>,
    value_maps: HashMap<ObjHandle, ObjHandle>,
    modules: HashMap<Option<String>, ObjHandle>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Scope {
    Boot,
    Platform,
    App,
}

// JDK 21 jdk.internal.module.ModuleLoaderMap$Modules. A supporting jar
// indexed alongside the jmods still belongs to the application.
fn defining(loader: &ModClassLoader, name: &str) -> Scope {
    match loader.jdk_module(name) {
        Some(
            "java.base"
            | "java.datatransfer"
            | "java.desktop"
            | "java.instrument"
            | "java.logging"
            | "java.management"
            | "java.management.rmi"
            | "java.naming"
            | "java.prefs"
            | "java.rmi"
            | "java.security.sasl"
            | "java.xml"
            | "jdk.incubator.vector"
            | "jdk.internal.vm.ci"
            | "jdk.jfr"
            | "jdk.management"
            | "jdk.management.agent"
            | "jdk.management.jfr"
            | "jdk.naming.rmi"
            | "jdk.net"
            | "jdk.nio.mapmode"
            | "jdk.sctp"
            | "jdk.unsupported",
        ) => Scope::Boot,
        Some(
            "java.compiler"
            | "java.net.http"
            | "java.scripting"
            | "java.se"
            | "java.security.jgss"
            | "java.smartcardio"
            | "java.sql"
            | "java.sql.rowset"
            | "java.transaction.xa"
            | "java.xml.crypto"
            | "jdk.accessibility"
            | "jdk.charsets"
            | "jdk.crypto.cryptoki"
            | "jdk.crypto.ec"
            | "jdk.crypto.mscapi"
            | "jdk.dynalink"
            | "jdk.httpserver"
            | "jdk.internal.vm.compiler"
            | "jdk.internal.vm.compiler.management"
            | "jdk.jsobject"
            | "jdk.localedata"
            | "jdk.naming.dns"
            | "jdk.security.auth"
            | "jdk.security.jgss"
            | "jdk.xml.dom"
            | "jdk.zipfs",
        ) => Scope::Platform,
        _ => Scope::App,
    }
}

fn handle(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    scope: Scope,
) -> Result<Option<JValue>, ClassLoadError> {
    if scope == Scope::Boot {
        return Ok(Some(JValue::Null));
    }
    if loader.jdk_module(LOADER).is_some() {
        loader.ensure_initialized(LOADER, rt)?;
        if let Some((_, error)) = loader
            .platform_init_errors()
            .iter()
            .find(|(name, _)| name == LOADER)
        {
            return Err(format!("{LOADER}.<clinit>: {error}").into());
        }
    }
    let mut st = lock(state);
    let slot = if scope == Scope::App {
        &mut st.class_loaders.app
    } else {
        &mut st.class_loaders.platform
    };
    Ok(Some(JValue::Ref(*slot.get_or_insert_with(|| {
        rt.heap.alloc_instance(SHIM_CLASS_CLASS_LOADER, 0)
    }))))
}

fn scope_of(state: &Arc<Mutex<ShimState>>, value: JValue) -> Result<Scope, ClassLoadError> {
    if is_null_value(value) {
        return Ok(Scope::Boot);
    }
    let st = lock(state);
    let h = recv_handle(&[value])?;
    if st.class_loaders.app == Some(h) {
        Ok(Scope::App)
    } else if st.class_loaders.platform == Some(h) {
        Ok(Scope::Platform)
    } else {
        Err("unsupported custom ClassLoader".to_owned().into())
    }
}

#[derive(Clone, Copy)]
enum Lookup {
    Loaded,
    Bootstrap,
    Load,
    Reflect(bool),
}

fn lookup(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    receiver: JValue,
    text: JValue,
    mode: Lookup,
) -> Result<Option<JValue>, ClassLoadError> {
    if is_null_value(text) {
        return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
    }
    let binary = str_arg(rt, &[text], 0)?;
    let name = binary.replace('.', "/");
    let scope = scope_of(state, receiver)?;
    let miss = |loader: &mut ModClassLoader, rt: &mut McRuntime| match mode {
        Lookup::Loaded | Lookup::Bootstrap => Ok(Some(JValue::Null)),
        _ => Err(reflected_fields::exception(
            loader,
            state,
            rt,
            "java/lang/ClassNotFoundException",
            &binary,
        )),
    };
    if binary.contains('/') || binary.is_empty() {
        return miss(loader, rt);
    }
    let array = name.starts_with('[');
    let target = if array {
        if !matches!(mode, Lookup::Reflect(_)) || !class_initialization::array_descriptor(&name) {
            return miss(loader, rt);
        }
        let element = name.trim_start_matches('[');
        if element.len() == 1 {
            return Ok(Some(loader.class_object_for_name(&name, rt)));
        }
        &element[1..element.len() - 1]
    } else {
        &name
    };
    let owner = defining(loader, target);
    if owner > scope {
        return miss(loader, rt);
    }
    if matches!(mode, Lookup::Loaded) {
        if loader.loaded_class(target).is_none()
            || (owner != scope
                && !lock(state)
                    .class_loaders
                    .initiated
                    .contains(&(recv_handle(&[receiver])?, name.clone())))
        {
            return miss(loader, rt);
        }
    } else if !loader.ensure_class_loaded(target) {
        return miss(loader, rt);
    }
    if owner != scope
        && let Some(h) = receiver.as_ref()
    {
        lock(state)
            .class_loaders
            .initiated
            .insert((h, name.clone()));
    }
    if !array && matches!(mode, Lookup::Reflect(true)) {
        class_initialization::initialize_once(loader, state, rt, target.to_owned())?;
    }
    Ok(Some(loader.class_object_for_name(&name, rt)))
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    resources::register(loader, state, count);
    modules::register(loader, state, count);
    value_map::register(loader, state, count);
    // Bind lookup natives only when the real ClassLoader initializer reaches
    // registerNatives. Dynamic class definition remains unsupported.
    reg_ctx(
        loader,
        state,
        count,
        LOADER,
        "registerNatives",
        "()V",
        |loader, state, _, _| {
            let mut installed = 0;
            reg_ctx(
                loader,
                state,
                &mut installed,
                LOADER,
                "findBootstrapClass",
                LOOKUP,
                |l, s, r, a| lookup(l, s, r, JValue::Null, a[0], Lookup::Bootstrap),
            );
            reg_ctx(
                loader,
                state,
                &mut installed,
                LOADER,
                "findLoadedClass0",
                LOOKUP,
                |l, s, r, a| lookup(l, s, r, a[0], a[1], Lookup::Loaded),
            );
            Ok(None)
        },
    );
    for (owner, method, desc, scope) in [
        (LOADER, "getSystemClassLoader", GET, Scope::App),
        (LOADER, "getPlatformClassLoader", GET, Scope::Platform),
        ("java/lang/Thread", "getContextClassLoader", GET, Scope::App),
        (
            "org/apache/logging/log4j/util/StackLocatorUtil",
            "getCallerClassLoader",
            "(I)Ljava/lang/ClassLoader;",
            Scope::App,
        ),
    ] {
        reg_ctx(
            loader,
            state,
            count,
            owner,
            method,
            desc,
            move |l, s, r, _| handle(l, s, r, scope),
        );
    }
    reg_ctx(
        loader,
        state,
        count,
        LOADER,
        "getParent",
        GET,
        |l, s, r, a| {
            handle(
                l,
                s,
                r,
                if scope_of(s, a[0])? == Scope::App {
                    Scope::Platform
                } else {
                    Scope::Boot
                },
            )
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        "java/lang/Class",
        "getClassLoader",
        GET,
        |l, s, r, a| {
            let name = l
                .class_name_of_object(recv_handle(a)?)
                .ok_or_else(|| "expected Class mirror".to_owned())?;
            let element = name.trim_start_matches('[');
            let scope = if name.starts_with('[') && element.len() == 1
                || matches!(
                    name,
                    "void"
                        | "boolean"
                        | "char"
                        | "byte"
                        | "short"
                        | "int"
                        | "long"
                        | "float"
                        | "double"
                ) {
                Scope::Boot
            } else {
                defining(
                    l,
                    if name.starts_with('[') {
                        &element[1..element.len() - 1]
                    } else {
                        name
                    },
                )
            };
            handle(l, s, r, scope)
        },
    );
    for desc in [LOOKUP, "(Ljava/lang/String;Z)Ljava/lang/Class;"] {
        reg_ctx(
            loader,
            state,
            count,
            LOADER,
            "loadClass",
            desc,
            |l, s, r, a| lookup(l, s, r, a[0], a[1], Lookup::Load),
        );
    }
    for desc in [
        LOOKUP,
        "(Ljava/lang/String;Ljava/lang/Class;)Ljava/lang/Class;",
    ] {
        reg_ctx(
            loader,
            state,
            count,
            "java/lang/Class",
            "forName",
            desc,
            |l, s, r, a| {
                let scope = match a.get(1).and_then(|v| v.as_ref()) {
                    Some(caller) => defining(
                        l,
                        l.class_name_of_object(caller)
                            .ok_or_else(|| "invalid caller class".to_owned())?,
                    ),
                    None => Scope::App,
                };
                let receiver =
                    handle(l, s, r, scope)?.ok_or_else(|| "missing loader".to_owned())?;
                lookup(l, s, r, receiver, a[0], Lookup::Reflect(true))
            },
        );
    }
    for (method, desc) in [
        (
            "forName",
            "(Ljava/lang/String;ZLjava/lang/ClassLoader;)Ljava/lang/Class;",
        ),
        (
            "forName0",
            "(Ljava/lang/String;ZLjava/lang/ClassLoader;Ljava/lang/Class;)Ljava/lang/Class;",
        ),
    ] {
        reg_ctx(
            loader,
            state,
            count,
            "java/lang/Class",
            method,
            desc,
            |l, s, r, a| lookup(l, s, r, a[2], a[0], Lookup::Reflect(truthy(a[1]))),
        );
    }
}
