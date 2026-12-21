//! Log4j/SLF4J logger identity and `getName` for the shim loggers.
//!
//! Verified against the pinned jars (log4j-api/core/slf4j2-impl 2.22.1,
//! slf4j-api 2.0.9, mojang logging 1.2.7) on JDK 21:
//! - Log4j caches by name string; `getLogger(Class)` uses the canonical
//!   name (`getCanonicalName`, falling back to `getName` when null), so
//!   nested classes read `Outer.Inner` and arrays `java.lang.String[]`.
//!   Null/no-arg/Object forms fall back to the caller class.
//! - SLF4J (via log4j-slf4j2-impl) caches separately, so an SLF4J logger
//!   is never `==` the Log4j logger of the same name. Its `getLogger(Class)`
//!   uses `Class.getName()` verbatim (`Outer$Inner`, `[Ljava.lang.String;`)
//!   and null arguments throw NullPointerException.
//! - `LogUtils.getLogger()` is the SLF4J logger for the caller class.
//!
//! Java calls use the defining class of the current frame. Direct host
//! invocations have no Java frame and retain the Object fallback. no-patch-to-pass: ok (restored verbatim after accidental deletion in e6755b6; the file is deleted on shim/logging-original)

use super::*;
use crate::classloader::{SHIM_CLASS_LOGGER, SHIM_CLASS_SLF4J_LOGGER};
use std::collections::HashMap;

const LOG4J_LOGGER: &str = "org/apache/logging/log4j/Logger";
const SLF4J_LOGGER: &str = "org/slf4j/Logger";
const FALLBACK_CLASS: &str = "java/lang/Object";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Log4j,
    Slf4j,
}

#[derive(Default)]
pub(super) struct Loggers {
    by_name: [HashMap<String, ObjHandle>; 2],
    // A bounded, per-runtime host appender. Retain values, not heap handles.
    events: std::collections::VecDeque<(String, String, String)>,
    /// Stored `getName()` value per shim logger. The String overload keeps
    /// the caller's original string object, as the real factories do.
    names: HashMap<ObjHandle, JValue>,
}

impl HostBoundaryProbe {
    /// Drain explicit Logger.log(Level,String) calls in delivery order.
    /// This host sink does not configure third-party Log4j appenders.
    pub fn drain_log4j_events(&self) -> Vec<(String, String, String)> {
        lock(&self.state).logger_identity.events.drain(..).collect()
    }
}

impl Loggers {
    fn named(
        &mut self,
        rt: &mut McRuntime,
        kind: Kind,
        name: &str,
        original: Option<JValue>,
    ) -> ObjHandle {
        let cache = &mut self.by_name[kind as usize];
        if let Some(&handle) = cache.get(name) {
            return handle;
        }
        let class = match kind {
            Kind::Log4j => SHIM_CLASS_LOGGER,
            Kind::Slf4j => SHIM_CLASS_SLF4J_LOGGER,
        };
        let handle = rt.heap.alloc_instance(class, 0);
        let stored = original.unwrap_or_else(|| JValue::Ref(rt.heap.alloc_string(name.to_owned())));
        self.names.insert(handle, stored);
        cache.insert(name.to_owned(), handle);
        handle
    }

    fn name_of(&self, handle: ObjHandle) -> Result<JValue, String> {
        self.names
            .get(&handle)
            .copied()
            .ok_or_else(|| "unknown Logger".to_owned())
    }
}

fn primitive_name(internal: &str) -> Option<&'static str> {
    Some(match internal {
        "Z" | "boolean" => "boolean",
        "B" | "byte" => "byte",
        "C" | "char" => "char",
        "S" | "short" => "short",
        "I" | "int" => "int",
        "J" | "long" => "long",
        "F" | "float" => "float",
        "D" | "double" => "double",
        "V" | "void" => "void",
        _ => return None,
    })
}

/// `Class.getName()` for an internal class name (SLF4J class overload).
fn java_name(internal: &str) -> String {
    if let Some(name) = primitive_name(internal) {
        return name.to_owned();
    }
    internal.replace('/', ".")
}

/// `Class.getCanonicalName()`, or `None` for anonymous/local classes.
fn canonical_name_opt(internal: &str) -> Option<String> {
    if let Some(name) = primitive_name(internal) {
        return Some(name.to_owned());
    }
    if internal.starts_with('[') {
        let dims = internal.chars().take_while(|c| *c == '[').count();
        let rest = &internal[dims..];
        let component = rest
            .strip_prefix('L')
            .and_then(|name| name.strip_suffix(';'))
            .unwrap_or(rest);
        let base = canonical_name_opt(component)?;
        return Some(format!("{base}{}", "[]".repeat(dims)));
    }
    // A `$` segment starting with a digit marks an anonymous/local class,
    // whose canonical name is null; Log4j then falls back to getName().
    let simple = internal.rsplit('/').next().unwrap_or(internal);
    if simple
        .split('$')
        .skip(1)
        .any(|segment| segment.as_bytes().first().is_some_and(u8::is_ascii_digit))
    {
        return None;
    }
    Some(internal.replace(['/', '$'], "."))
}

/// Name Log4j derives from a class: canonical name, else `getName()`.
fn log4j_class_name(internal: &str) -> String {
    canonical_name_opt(internal).unwrap_or_else(|| java_name(internal))
}

fn from_name(
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    kind: Kind,
    name: String,
    original: Option<JValue>,
) -> JValue {
    JValue::Ref(lock(state).logger_identity.named(rt, kind, &name, original))
}

fn from_internal_class(
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    kind: Kind,
    internal: &str,
) -> JValue {
    let name = match kind {
        Kind::Log4j => log4j_class_name(internal),
        Kind::Slf4j => java_name(internal),
    };
    from_name(state, rt, kind, name, None)
}

fn from_caller(
    loader: &ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    kind: Kind,
) -> JValue {
    from_internal_class(
        state,
        rt,
        kind,
        loader.caller_class().unwrap_or(FALLBACK_CLASS),
    )
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    // Log4j 2.22 declares fixed arities through ten, with and without a
    // Marker. Disabled levels do not format parameters or invoke toString.
    for (method, check) in [("trace", "isTraceEnabled"), ("debug", "isDebugEnabled")] {
        for marked in [false, true] {
            let marker = if marked { "Lorg/apache/logging/log4j/Marker;" } else { "" };
            for arity in 3..=10 {
                let desc = format!("({marker}Ljava/lang/String;{})V", "Ljava/lang/Object;".repeat(arity));
                reg_ctx(loader, state, count, LOG4J_LOGGER, method, &desc, move |loader, state, rt, args| {
                    let receiver = recv_handle(args)?;
                    let pattern = 1 + usize::from(marked);
                    if args.len() != pattern + 1 + arity
                        || rt.heap.class_id_of(receiver) != Some(SHIM_CLASS_LOGGER)
                        || marked && !is_null_value(args[1])
                            && !args[1].as_ref().is_some_and(|h| loader.is_instance_of_name(h, "org/apache/logging/log4j/Marker", rt))
                        || !is_null_value(args[pattern]) && heap_string(rt, args[pattern]).is_none()
                        || args[pattern+1..].iter().any(|v| !is_null_value(*v) && v.as_ref().is_none())
                    {
                        return Err("invalid Log4j receiver or parameters".to_owned().into());
                    }
                    lock(state).logger_identity.name_of(receiver)?;
                    if loader.invoke_virtual(receiver, check, "()Z", &[], rt)? != Some(JValue::I32(0)) {
                        return Err("enabled Log4j parameterized appender unavailable".to_owned().into());
                    }
                    Ok(None)
                });
            }
        }
    }
    reg_ctx(
        loader,
        state,
        count,
        "org/apache/logging/log4j/LogManager",
        "getRootLogger",
        "()Lorg/apache/logging/log4j/Logger;",
        |_, state, rt, _| {
            let empty = JValue::Ref(rt.heap.intern_string(String::new(), None));
            Ok(Some(from_name(
                state,
                rt,
                Kind::Log4j,
                String::new(),
                Some(empty),
            )))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        LOG4J_LOGGER,
        "log",
        "(Lorg/apache/logging/log4j/Level;Ljava/lang/String;)V",
        |loader, state, rt, args| {
            let receiver = recv_handle(args)?;
            let mut st = lock(state);
            let logger = &mut st.logger_identity;
            let name = heap_string(rt, logger.name_of(receiver)?)
                .ok_or_else(|| "invalid logger name".to_owned())?;
            if logger.by_name[Kind::Log4j as usize].get(&name) != Some(&receiver) {
                return Err("Log4j log requires a Log4j receiver".to_owned().into());
            }
            let level = *args.get(1).ok_or_else(|| "missing log level".to_owned())?;
            if is_null_value(level) {
                return Ok(None);
            }
            let handle = level
                .as_ref()
                .filter(|h| {
                    loader.class_name_of_handle(*h, rt).as_deref()
                        == Some("org/apache/logging/log4j/Level")
                })
                .ok_or_else(|| "log level is not a Log4j Level".to_owned())?;
            let severity = loader
                .get_instance_field_by_name(handle, "name", rt)
                .and_then(|v| heap_string(rt, v))
                .ok_or_else(|| "uninitialized Log4j level".to_owned())?;
            let value = *args
                .get(2)
                .ok_or_else(|| "missing log message".to_owned())?;
            let message = if is_null_value(value) {
                "null".to_owned()
            } else {
                heap_string(rt, value).ok_or_else(|| "log message is not a String".to_owned())?
            };
            if logger.events.len() == 256 {
                logger.events.pop_front();
            }
            logger.events.push_back((name, severity, message));
            Ok(None)
        },
    );
    // The installed provider skips parameter conversion when debug is off.
    // Never route this overload to the Log4j marker API.
    reg_ctx(
        loader,
        state,
        count,
        SLF4J_LOGGER,
        "debug",
        "(Lorg/slf4j/Marker;Ljava/lang/String;Ljava/lang/Object;Ljava/lang/Object;)V",
        |loader, state, rt, args| {
            let receiver = recv_handle(args)?;
            let [_, marker, pattern, _, _] = args else {
                return Err("invalid SLF4J debug arguments".to_owned().into());
            };
            if rt.heap.class_id_of(receiver) != Some(SHIM_CLASS_SLF4J_LOGGER)
                || !is_null_value(*marker)
                    && !marker
                        .as_ref()
                        .is_some_and(|h| loader.is_instance_of_name(h, "org/slf4j/Marker", rt))
                || !is_null_value(*pattern) && heap_string(rt, *pattern).is_none()
            {
                return Err("invalid SLF4J debug receiver, marker or pattern"
                    .to_owned()
                    .into());
            }
            lock(state).logger_identity.name_of(receiver)?;
            let enabled = loader.invoke_virtual(receiver, "isDebugEnabled", "()Z", &[], rt)?;
            if enabled != Some(JValue::I32(0)) {
                return Err("enabled SLF4J marker appender unavailable"
                    .to_owned()
                    .into());
            }
            Ok(None)
        },
    );
    // ---- Log4j: LogManager.getLogger overloads ----
    reg_ctx(
        loader,
        state,
        count,
        "org/apache/logging/log4j/LogManager",
        "getLogger",
        "()Lorg/apache/logging/log4j/Logger;",
        |loader, state, rt, _| Ok(Some(from_caller(loader, state, rt, Kind::Log4j))),
    );
    reg_ctx(
        loader,
        state,
        count,
        "org/apache/logging/log4j/LogManager",
        "getLogger",
        "(Ljava/lang/String;)Lorg/apache/logging/log4j/Logger;",
        |loader, state, rt, args| {
            let value = args.first().copied().unwrap_or(JValue::Null);
            if is_null_value(value) {
                return Ok(Some(from_caller(loader, state, rt, Kind::Log4j)));
            }
            let name = heap_string(rt, value).ok_or_else(|| {
                "LogManager.getLogger(String) argument is not a String".to_owned()
            })?;
            Ok(Some(from_name(state, rt, Kind::Log4j, name, Some(value))))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        "org/apache/logging/log4j/LogManager",
        "getLogger",
        "(Ljava/lang/Class;)Lorg/apache/logging/log4j/Logger;",
        |loader, state, rt, args| {
            let value = args.first().copied().unwrap_or(JValue::Null);
            if is_null_value(value) {
                return Ok(Some(from_caller(loader, state, rt, Kind::Log4j)));
            }
            let handle = value
                .as_ref()
                .ok_or_else(|| "LogManager.getLogger(Class) argument is not a Class".to_owned())?;
            let internal = loader
                .class_name_of_object(handle)
                .ok_or_else(|| "LogManager.getLogger(Class) argument is not a Class".to_owned())?
                .to_owned();
            Ok(Some(from_internal_class(state, rt, Kind::Log4j, &internal)))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        "org/apache/logging/log4j/LogManager",
        "getLogger",
        "(Ljava/lang/Object;)Lorg/apache/logging/log4j/Logger;",
        |loader, state, rt, args| {
            let value = args.first().copied().unwrap_or(JValue::Null);
            if is_null_value(value) {
                return Ok(Some(from_caller(loader, state, rt, Kind::Log4j)));
            }
            let handle = value.as_ref().ok_or_else(|| {
                "LogManager.getLogger(Object) argument is not an Object".to_owned()
            })?;
            // Object.getClass(): a Class object itself reports java.lang.Class.
            let internal = if loader.class_name_of_object(handle).is_some() {
                "java/lang/Class".to_owned()
            } else {
                loader.class_name_of_handle(handle, rt).ok_or_else(|| {
                    "LogManager.getLogger(Object) argument class is unsupported".to_owned()
                })?
            };
            Ok(Some(from_internal_class(state, rt, Kind::Log4j, &internal)))
        },
    );

    // ---- SLF4J: LoggerFactory.getLogger overloads (null throws NPE) ----
    for (desc, is_class) in [
        ("(Ljava/lang/String;)Lorg/slf4j/Logger;", false),
        ("(Ljava/lang/Class;)Lorg/slf4j/Logger;", true),
    ] {
        reg_ctx(
            loader,
            state,
            count,
            "org/slf4j/LoggerFactory",
            "getLogger",
            desc,
            move |loader, state, rt, args| {
                let value = args.first().copied().unwrap_or(JValue::Null);
                if is_null_value(value) {
                    return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
                }
                if is_class {
                    let handle = value.as_ref().ok_or_else(|| {
                        "LoggerFactory.getLogger(Class) argument is not a Class".to_owned()
                    })?;
                    let internal = loader
                        .class_name_of_object(handle)
                        .ok_or_else(|| {
                            "LoggerFactory.getLogger(Class) argument is not a Class".to_owned()
                        })?
                        .to_owned();
                    Ok(Some(from_internal_class(state, rt, Kind::Slf4j, &internal)))
                } else {
                    let name = heap_string(rt, value).ok_or_else(|| {
                        "LoggerFactory.getLogger(String) argument is not a String".to_owned()
                    })?;
                    Ok(Some(from_name(state, rt, Kind::Slf4j, name, Some(value))))
                }
            },
        );
    }
    // Mojang LogUtils: the SLF4J logger for the caller class.
    reg_ctx(
        loader,
        state,
        count,
        "com/mojang/logging/LogUtils",
        "getLogger",
        "()Lorg/slf4j/Logger;",
        |loader, state, rt, _| Ok(Some(from_caller(loader, state, rt, Kind::Slf4j))),
    );

    // ---- Logger.getName on both interfaces ----
    for owner in [LOG4J_LOGGER, SLF4J_LOGGER] {
        reg_ctx(
            loader,
            state,
            count,
            owner,
            "getName",
            "()Ljava/lang/String;",
            |loader, state, rt, args| {
                let Some(handle) = args
                    .first()
                    .and_then(|value| value.as_ref())
                    .filter(|h| !h.is_null())
                else {
                    return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
                };
                Ok(Some(lock(state).logger_identity.name_of(handle)?))
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(
        loader: &mut ModClassLoader,
        rt: &mut McRuntime,
        owner: &str,
        desc: &str,
        arg: JValue,
    ) -> ObjHandle {
        loader
            .invoke_static(owner, "getLogger", desc, &[arg], rt)
            .unwrap_or_else(|err| panic!("{owner}{desc}: {err:?}"))
            .unwrap()
            .as_ref()
            .unwrap()
    }

    fn name_value(loader: &mut ModClassLoader, rt: &mut McRuntime, handle: ObjHandle) -> JValue {
        loader
            .invoke_virtual(handle, "getName", "()Ljava/lang/String;", &[], rt)
            .unwrap_or_else(|err| panic!("getName({handle:?}): {err:?}"))
            .unwrap()
    }

    fn logger_name(loader: &mut ModClassLoader, rt: &mut McRuntime, handle: ObjHandle) -> String {
        let value = name_value(loader, rt, handle);
        heap_string(rt, value).unwrap()
    }

    const LOG4J: &str = "org/apache/logging/log4j/LogManager";
    const LOG4J_STR: &str = "(Ljava/lang/String;)Lorg/apache/logging/log4j/Logger;";
    const LOG4J_CLS: &str = "(Ljava/lang/Class;)Lorg/apache/logging/log4j/Logger;";
    const LOG4J_OBJ: &str = "(Ljava/lang/Object;)Lorg/apache/logging/log4j/Logger;";
    const SLF4J: &str = "org/slf4j/LoggerFactory";
    const SLF4J_STR: &str = "(Ljava/lang/String;)Lorg/slf4j/Logger;";
    const SLF4J_CLS: &str = "(Ljava/lang/Class;)Lorg/slf4j/Logger;";

    #[test]
    fn fixed_arity_logging_is_lazy_and_keeps_factory_and_descriptor_boundaries() {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        let mut rt = McRuntime::new();
        let name = JValue::Ref(rt.heap.alloc_string("registry"));
        let log = call(&mut loader, &mut rt, LOG4J, LOG4J_STR, name);
        let wrong = call(&mut loader, &mut rt, SLF4J, SLF4J_STR, name);
        for arity in [3, 10, 11] {
            let desc = format!("(Lorg/apache/logging/log4j/Marker;Ljava/lang/String;{})V", "Ljava/lang/Object;".repeat(arity));
            let mut args = vec![name; arity + 2];
            args[0] = JValue::Null;
            assert_eq!(loader.invoke_virtual(log, "trace", &desc, &args, &mut rt).is_ok(), arity <= 10);
            assert!(loader.invoke_virtual(wrong, "trace", &desc, &args, &mut rt).is_err());
            args[0] = name;
            assert!(loader.invoke_virtual(log, "trace", &desc, &args, &mut rt).is_err());
        }
    }

    #[test]
    fn marker_debug_rejects_other_factories_and_unknown_markers() {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        let mut rt = McRuntime::new();
        let name = JValue::Ref(rt.heap.alloc_string("inventory"));
        let adapted = call(&mut loader, &mut rt, SLF4J, SLF4J_STR, name);
        let original = call(&mut loader, &mut rt, LOG4J, LOG4J_STR, name);
        assert!(!loader.is_instance_of_name(adapted, LOG4J_LOGGER, &rt));
        assert!(!loader.is_instance_of_name(original, SLF4J_LOGGER, &rt));
        let desc = "(Lorg/slf4j/Marker;Ljava/lang/String;Ljava/lang/Object;Ljava/lang/Object;)V";
        let args = [JValue::Null, name, name, name];
        assert!(
            loader
                .invoke_virtual(original, "debug", desc, &args, &mut rt)
                .is_err()
        );
        assert!(
            loader
                .invoke_virtual(adapted, "debug", desc, &[name; 4], &mut rt)
                .is_err()
        );
        assert_eq!(
            loader
                .invoke_virtual(adapted, "debug", desc, &args, &mut rt)
                .unwrap(),
            None
        );
    }

    #[test]
    #[ignore = "requires MCHYPER_CONSTRUCTOR_RUN, MMT_ROOT and MCHYPER_JDK"]
    fn marker_debug_matches_selected_provider() {
        use std::{fs, path::PathBuf, process::Command};
        let run = PathBuf::from(std::env::var_os("MCHYPER_CONSTRUCTOR_RUN").unwrap());
        let home = PathBuf::from(std::env::var_os("MCHYPER_JDK").unwrap());
        let libs = fs::read_to_string(run.join("libraries.tsv")).unwrap();
        let jars: Vec<_> = libs
            .lines()
            .map(|l| PathBuf::from(l.split_once('\t').unwrap().1))
            .filter(|p| {
                p.file_name()
                    .unwrap()
                    .to_str()
                    .is_some_and(|s| s.starts_with("log4j-") || s.starts_with("slf4j-api-"))
            })
            .collect();
        let dir = std::env::temp_dir().join(format!(
            "mchyper-marker-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        fs::write(
            dir.join("MarkerLoggerCalls.java"),
            oracle_source("MarkerLoggerCalls"),
        )
        .unwrap();
        let cp = std::env::join_paths(jars.iter().chain([&dir])).unwrap();
        let exec = |tool: &str, args: &[&str]| {
            let out = Command::new(
                home.join("bin")
                    .join(format!("{tool}{}", std::env::consts::EXE_SUFFIX)),
            )
            .current_dir(&dir)
            .arg("-cp")
            .arg(&cp)
            .args(args)
            .output()
            .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap()
        };
        exec("javac", &["-proc:none", "MarkerLoggerCalls.java"]);
        let stock: i32 = exec("java", &["MarkerLoggerCalls"]).trim().parse().unwrap();
        assert_eq!(stock, 1);
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        loader
            .define_class_bytes(&fs::read(dir.join("MarkerLoggerCalls.class")).unwrap())
            .unwrap();
        fs::remove_dir_all(dir).unwrap();
        let mut rt = McRuntime::new();
        assert_eq!(
            loader
                .invoke_static("MarkerLoggerCalls", "check", "()I", &[], &mut rt)
                .unwrap(),
            Some(JValue::I32(stock))
        );
    }

    #[test]
    fn root_logger_aliases_only_the_empty_log4j_name() {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        let mut rt = McRuntime::new();
        let root = loader
            .invoke_static(
                LOG4J,
                "getRootLogger",
                "()Lorg/apache/logging/log4j/Logger;",
                &[],
                &mut rt,
            )
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap();
        let empty = JValue::Ref(rt.heap.alloc_string(""));
        let upper = JValue::Ref(rt.heap.alloc_string("ROOT"));
        assert_eq!(logger_name(&mut loader, &mut rt, root), "");
        assert_eq!(root, call(&mut loader, &mut rt, LOG4J, LOG4J_STR, empty));
        assert_ne!(root, call(&mut loader, &mut rt, LOG4J, LOG4J_STR, upper));
        assert_ne!(root, call(&mut loader, &mut rt, SLF4J, SLF4J_STR, empty));
    }

    #[test]
    #[ignore = "requires MCHYPER_CONSTRUCTOR_RUN with Log4j 2.22.1 and JDK 21"]
    fn captures_level_and_string_from_the_installed_log4j_api() {
        use crate::platform_loader::PlatformClassIndex;
        use std::path::PathBuf;
        let dir = PathBuf::from(std::env::var_os("MCHYPER_CONSTRUCTOR_RUN").unwrap());
        let libraries = std::fs::read_to_string(dir.join("libraries.tsv")).unwrap();
        let mut loader = ModClassLoader::new();
        let (_, probe) = register_default_mod_shims_with_probe(&mut loader);
        loader.set_platform_index(Arc::new(PlatformClassIndex::from_jars(
            libraries
                .lines()
                .map(|line| PathBuf::from(line.split_once('\t').unwrap().1))
                .collect(),
        )));
        let mut rt = McRuntime::new();
        const LEVEL: &str = "org/apache/logging/log4j/Level";
        const LOG: &str = "(Lorg/apache/logging/log4j/Level;Ljava/lang/String;)V";
        loader.capture_platform_init_errors();
        loader.ensure_initialized(LEVEL, &mut rt).unwrap();
        let alpha = JValue::Ref(rt.heap.alloc_string("alpha"));
        let log = call(&mut loader, &mut rt, LOG4J, LOG4J_STR, alpha);
        // Pinned core with an ALL-level appender. Both calls must be delivered once.
        for (level, message) in [("INFO", "one"), ("TRACE", "two")] {
            let value = loader.get_static(LEVEL, level).unwrap();
            let text = JValue::Ref(rt.heap.alloc_string(message));
            loader
                .invoke_virtual(log, "log", LOG, &[value, text], &mut rt)
                .unwrap();
        }
        let other = call(&mut loader, &mut rt, SLF4J, SLF4J_STR, alpha);
        let level = loader.get_static(LEVEL, "ERROR").unwrap();
        assert!(
            loader
                .invoke_virtual(other, "log", LOG, &[level, alpha], &mut rt)
                .is_err()
        );
        assert!(
            loader
                .invoke_virtual(log, "log", LOG, &[alpha, alpha], &mut rt)
                .is_err()
        );
        assert_eq!(
            probe.drain_log4j_events(),
            vec![
                ("alpha".into(), "INFO".into(), "one".into()),
                ("alpha".into(), "TRACE".into(), "two".into()),
            ]
        );
        assert!(probe.drain_log4j_events().is_empty());
        assert!(
            loader.platform_init_errors().is_empty(),
            "{:?}",
            loader.platform_init_errors()
        );
    }

    #[test]
    fn class_name_transforms_match_pinned_jars() {
        assert_eq!(
            java_name("com/example/Outer$Inner"),
            "com.example.Outer$Inner"
        );
        assert_eq!(java_name("[Ljava/lang/String;"), "[Ljava.lang.String;");
        assert_eq!(java_name("[I"), "[I");
        assert_eq!(java_name("int"), "int");
        assert_eq!(
            log4j_class_name("com/example/Outer$Inner$Deep"),
            "com.example.Outer.Inner.Deep"
        );
        assert_eq!(
            log4j_class_name("[Ljava/lang/String;"),
            "java.lang.String[]"
        );
        assert_eq!(
            log4j_class_name("[[Ljava/lang/String;"),
            "java.lang.String[][]"
        );
        assert_eq!(log4j_class_name("[I"), "int[]");
        assert_eq!(
            log4j_class_name("com/example/Outer$1"),
            "com.example.Outer$1"
        );
        assert_eq!(
            log4j_class_name("com/example/Outer$1Local$Inner"),
            "com.example.Outer$1Local$Inner"
        );
        assert_eq!(log4j_class_name("void"), "void");
    }

    #[test]
    fn string_and_class_identity_and_get_name() {
        let mut rt = McRuntime::new();
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);

        let s1 = JValue::Ref(rt.heap.alloc_string("com.example.X"));
        let s2 = JValue::Ref(rt.heap.alloc_string("com.example.X"));
        let log4j_a = call(&mut loader, &mut rt, LOG4J, LOG4J_STR, s1);
        let log4j_b = call(&mut loader, &mut rt, LOG4J, LOG4J_STR, s2);
        assert_eq!(log4j_a, log4j_b);
        // String overload stores the caller's original string object.
        assert_eq!(name_value(&mut loader, &mut rt, log4j_a), s1);
        assert_eq!(name_value(&mut loader, &mut rt, log4j_a), s1);

        let slf = call(&mut loader, &mut rt, SLF4J, SLF4J_STR, s1);
        assert_ne!(slf, log4j_a, "factories cache separately");
        assert_eq!(logger_name(&mut loader, &mut rt, slf), "com.example.X");
        assert_eq!(call(&mut loader, &mut rt, SLF4J, SLF4J_STR, s2), slf);

        let inner = loader.class_object_for_name("com/example/Outer$Inner", &mut rt);
        let by_class = call(&mut loader, &mut rt, LOG4J, LOG4J_CLS, inner);
        assert_eq!(
            logger_name(&mut loader, &mut rt, by_class),
            "com.example.Outer.Inner"
        );
        let dotted = JValue::Ref(rt.heap.alloc_string("com.example.Outer.Inner"));
        assert_eq!(
            by_class,
            call(&mut loader, &mut rt, LOG4J, LOG4J_STR, dotted)
        );
        // Repeated getName on a class-created logger returns the same string.
        let first = name_value(&mut loader, &mut rt, by_class);
        let second = name_value(&mut loader, &mut rt, by_class);
        assert_eq!(first, second);

        let slf_class = call(&mut loader, &mut rt, SLF4J, SLF4J_CLS, inner);
        assert_eq!(
            logger_name(&mut loader, &mut rt, slf_class),
            "com.example.Outer$Inner"
        );
        assert_ne!(slf_class, by_class);

        let array = loader.class_object_for_name("[Ljava/lang/String;", &mut rt);
        let arr_log4j = call(&mut loader, &mut rt, LOG4J, LOG4J_CLS, array);
        assert_eq!(
            logger_name(&mut loader, &mut rt, arr_log4j),
            "java.lang.String[]"
        );
        let arr_slf4j = call(&mut loader, &mut rt, SLF4J, SLF4J_CLS, array);
        assert_eq!(
            logger_name(&mut loader, &mut rt, arr_slf4j),
            "[Ljava.lang.String;"
        );

        let prim = loader.class_object_for_name("int", &mut rt);
        let prim_logger = call(&mut loader, &mut rt, LOG4J, LOG4J_CLS, prim);
        assert_eq!(logger_name(&mut loader, &mut rt, prim_logger), "int");

        // Object overload uses the argument's class.
        let text = JValue::Ref(rt.heap.alloc_string("hi"));
        let by_obj = call(&mut loader, &mut rt, LOG4J, LOG4J_OBJ, text);
        assert_eq!(
            logger_name(&mut loader, &mut rt, by_obj),
            "java.lang.String"
        );
    }

    #[test]
    fn null_and_caller_forms() {
        let mut rt = McRuntime::new();
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);

        let no_arg = loader
            .invoke_static(
                LOG4J,
                "getLogger",
                "()Lorg/apache/logging/log4j/Logger;",
                &[],
                &mut rt,
            )
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap();
        assert_eq!(
            no_arg,
            call(&mut loader, &mut rt, LOG4J, LOG4J_STR, JValue::Null)
        );
        assert_eq!(
            no_arg,
            call(&mut loader, &mut rt, LOG4J, LOG4J_CLS, JValue::Null)
        );
        assert_eq!(
            no_arg,
            call(&mut loader, &mut rt, LOG4J, LOG4J_OBJ, JValue::Null)
        );
        assert_eq!(
            logger_name(&mut loader, &mut rt, no_arg),
            "java.lang.Object"
        );

        let utils = loader
            .invoke_static(
                "com/mojang/logging/LogUtils",
                "getLogger",
                "()Lorg/slf4j/Logger;",
                &[],
                &mut rt,
            )
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap();
        assert_ne!(utils, no_arg);
        let object_name = JValue::Ref(rt.heap.alloc_string("java.lang.Object"));
        assert_eq!(
            utils,
            call(&mut loader, &mut rt, SLF4J, SLF4J_STR, object_name)
        );
        assert_eq!(logger_name(&mut loader, &mut rt, utils), "java.lang.Object");

        // SLF4J nulls throw instead of falling back.
        assert!(
            loader
                .invoke_static(SLF4J, "getLogger", SLF4J_STR, &[JValue::Null], &mut rt)
                .is_err()
        );
        assert!(
            loader
                .invoke_static(SLF4J, "getLogger", SLF4J_CLS, &[JValue::Null], &mut rt)
                .is_err()
        );
    }

    #[test]
    fn failures_stay_failures_and_loaders_are_separate() {
        let mut rt = McRuntime::new();
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        let name = JValue::Ref(rt.heap.alloc_string("com.example.Z"));

        // Wrong argument kinds fail rather than fabricating a logger.
        assert!(
            loader
                .invoke_static(LOG4J, "getLogger", LOG4J_STR, &[JValue::I32(3)], &mut rt)
                .is_err()
        );
        assert!(
            loader
                .invoke_static(LOG4J, "getLogger", LOG4J_CLS, &[name], &mut rt)
                .is_err()
        );
        assert!(
            loader
                .invoke_static(SLF4J, "getLogger", SLF4J_CLS, &[name], &mut rt)
                .is_err()
        );
        // Unsupported overloads (MessageFactory forms) stay unsupported.
        assert!(loader
            .invoke_static(LOG4J, "getLogger", "(Ljava/lang/String;Lorg/apache/logging/log4j/message/MessageFactory;)Lorg/apache/logging/log4j/Logger;", &[name, JValue::Null], &mut rt)
            .is_err());
        // getName on a logger this factory never created fails.
        let stranger = rt.heap.alloc_instance(SHIM_CLASS_LOGGER, 0);
        assert!(
            loader
                .invoke_virtual(stranger, "getName", "()Ljava/lang/String;", &[], &mut rt)
                .is_err()
        );

        let mut other = ModClassLoader::new();
        register_default_mod_shims(&mut other);
        let mine = call(&mut loader, &mut rt, LOG4J, LOG4J_STR, name);
        let theirs = call(&mut other, &mut rt, LOG4J, LOG4J_STR, name);
        assert_ne!(mine, theirs);
    }
}
