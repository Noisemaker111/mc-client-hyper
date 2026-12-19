//! Named java.util.logging loggers and standard levels for a single loader.
//! Delivery requires real handlers. Leave log(), warning(), etc. unresolved.
use super::*;
use crate::classloader::{SHIM_CLASS_JAVA_LOGGER, SHIM_CLASS_LOG_LEVEL};
use std::collections::BTreeMap;

const LOGGER: &str = "java/util/logging/Logger";
const LEVEL: &str = "java/util/logging/Level";
const GET_LOGGER: &str = "(Ljava/lang/String;)Ljava/util/logging/Logger;";
const INFO: (&str, i32) = ("INFO", 800);
const LEVELS: &[(&str, i32)] = &[
    ("ALL", i32::MIN),
    ("FINEST", 300),
    ("FINER", 400),
    ("FINE", 500),
    ("CONFIG", 700),
    INFO,
    ("WARNING", 900),
    ("SEVERE", 1000),
    ("OFF", i32::MAX),
];

#[derive(Default)]
pub(super) struct Logging {
    names: BTreeMap<String, ObjHandle>,
    loggers: HashMap<ObjHandle, Logger>,
    levels: HashMap<ObjHandle, (&'static str, i32)>,
}

struct Logger {
    name: JValue,
    parent: Option<ObjHandle>,
    level: Option<ObjHandle>,
}

impl Logging {
    // Root creation can precede the first getstatic Level.INFO.
    fn standard(&mut self, rt: &mut McRuntime, level: (&'static str, i32)) -> ObjHandle {
        if let Some((&handle, _)) = self.levels.iter().find(|(_, entry)| **entry == level) {
            return handle;
        }
        let handle = rt.heap.alloc_instance(SHIM_CLASS_LOG_LEVEL, 0);
        self.levels.insert(handle, level);
        handle
    }

    fn nearest(&self, name: &str) -> ObjHandle {
        name.rmatch_indices('.')
            .find_map(|(i, _)| self.names.get(&name[..i]).copied())
            .unwrap_or(self.names[""])
    }

    fn named(&mut self, rt: &mut McRuntime, name: String, original: JValue) -> ObjHandle {
        if let Some(&handle) = self.names.get(&name) {
            return handle;
        }
        if !name.is_empty() && self.names.is_empty() {
            let empty = JValue::Ref(rt.heap.alloc_string(""));
            self.named(rt, String::new(), empty);
        }
        let handle = rt.heap.alloc_instance(SHIM_CLASS_JAVA_LOGGER, 0);
        let logger = Logger {
            name: original,
            parent: (!name.is_empty()).then(|| self.nearest(&name)),
            level: name.is_empty().then(|| self.standard(rt, INFO)),
        };
        self.loggers.insert(handle, logger);
        let prefix = format!("{name}.");
        self.names.insert(name, handle);
        // LogManager reparents existing descendants only as far as the next
        // registered node. A dotted prefix excludes siblings like "a.bc".
        for (child, id) in self.names.range(prefix.clone()..) {
            if !child.starts_with(&prefix) {
                break;
            }
            if self.nearest(child) == handle {
                self.loggers.get_mut(id).unwrap().parent = Some(handle);
            }
        }
        handle
    }

    fn logger(&self, id: ObjHandle) -> Result<&Logger, String> {
        self.loggers
            .get(&id)
            .ok_or_else(|| "unknown Logger".to_owned())
    }

    fn level(&self, id: ObjHandle) -> Result<(&'static str, i32), String> {
        self.levels
            .get(&id)
            .copied()
            .ok_or_else(|| "unsupported logging Level".to_owned())
    }

    fn threshold(&self, mut id: ObjHandle) -> Result<i32, String> {
        // Explicit setParent calls can introduce cycles. Never spin or infer
        // a threshold when there is no root or explicit level to inherit.
        for _ in 0..self.loggers.len() {
            let logger = self.logger(id)?;
            if let Some(level) = logger.level {
                return Ok(self.level(level)?.1);
            }
            let Some(parent) = logger.parent else {
                return Ok(INFO.1);
            };
            id = parent;
        }
        Err("cyclic Logger parents without an effective level".to_owned())
    }
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    for &level in LEVELS {
        let captured = state.clone();
        loader.register_static_field_factory(
            LEVEL,
            level.0,
            "Ljava/util/logging/Level;",
            Arc::new(move |rt| JValue::Ref(lock(&captured).logging.standard(rt, level))),
        );
    }

    reg_ctx(
        loader,
        state,
        count,
        LOGGER,
        "getLogger",
        GET_LOGGER,
        |loader, state, rt, args| {
            // The dispatcher's single-symbol fallback can pass the bundle overload.
            let [name] = args else {
                return Err("unsupported Logger.getLogger overload".to_owned().into());
            };
            if is_null_value(*name) {
                return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
            }
            let key = str_arg(rt, args, 0)?;
            Ok(Some(JValue::Ref(lock(state).logging.named(rt, key, *name))))
        },
    );
    reg(
        loader,
        state,
        count,
        LOGGER,
        "getName",
        "()Ljava/lang/String;",
        |state, _, args| Ok(Some(lock(state).logging.logger(recv_handle(args)?)?.name)),
    );
    reg(
        loader,
        state,
        count,
        LOGGER,
        "getParent",
        "()Ljava/util/logging/Logger;",
        |state, _, args| {
            Ok(Some(
                lock(state)
                    .logging
                    .logger(recv_handle(args)?)?
                    .parent
                    .map_or(JValue::Null, JValue::Ref),
            ))
        },
    );
    reg(
        loader,
        state,
        count,
        LOGGER,
        "getLevel",
        "()Ljava/util/logging/Level;",
        |state, _, args| {
            Ok(Some(
                lock(state)
                    .logging
                    .logger(recv_handle(args)?)?
                    .level
                    .map_or(JValue::Null, JValue::Ref),
            ))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        LOGGER,
        "setParent",
        "(Ljava/util/logging/Logger;)V",
        |loader, state, rt, args| {
            let [_, parent] = args else {
                return Err("Logger.setParent requires a parent".to_owned().into());
            };
            if is_null_value(*parent) {
                return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
            }
            let parent = recv_handle(&args[1..])?;
            let logging = &mut lock(state).logging;
            logging.logger(parent)?;
            logging
                .loggers
                .get_mut(&recv_handle(args)?)
                .ok_or_else(|| "unknown Logger".to_owned())?
                .parent = Some(parent);
            Ok(None)
        },
    );
    reg(
        loader,
        state,
        count,
        LOGGER,
        "setLevel",
        "(Ljava/util/logging/Level;)V",
        |state, _, args| {
            let [_, value] = args else {
                return Err("Logger.setLevel requires a level".to_owned());
            };
            let logging = &mut lock(state).logging;
            let level = if is_null_value(*value) {
                None
            } else {
                let id = recv_handle(&args[1..])?;
                logging.level(id)?;
                Some(id)
            };
            logging
                .loggers
                .get_mut(&recv_handle(args)?)
                .ok_or_else(|| "unknown Logger".to_owned())?
                .level = level;
            Ok(None)
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        LOGGER,
        "isLoggable",
        "(Ljava/util/logging/Level;)Z",
        |loader, state, rt, args| {
            let [_, value] = args else {
                return Err("Logger.isLoggable requires a level".to_owned().into());
            };
            if is_null_value(*value) {
                return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
            }
            let logging = &lock(state).logging;
            let requested = logging.level(recv_handle(&args[1..])?)?.1;
            let threshold = logging.threshold(recv_handle(args)?)?;
            Ok(Some(JValue::I32(i32::from(
                threshold != i32::MAX && requested >= threshold,
            ))))
        },
    );
    reg(
        loader,
        state,
        count,
        LEVEL,
        "intValue",
        "()I",
        |state, _, args| {
            Ok(Some(JValue::I32(
                lock(state).logging.level(recv_handle(args)?)?.1,
            )))
        },
    );
    for method in ["getName", "toString"] {
        reg(
            loader,
            state,
            count,
            LEVEL,
            method,
            "()Ljava/lang/String;",
            |state, rt, args| {
                let name = lock(state).logging.level(recv_handle(args)?)?.0;
                Ok(Some(JValue::Ref(rt.heap.alloc_string(name))))
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform_loader::PlatformClassIndex;
    use std::{fs, path::PathBuf, process::Command};

    #[test]
    fn separate_loaders_do_not_share_levels_or_claim_log_delivery() {
        let mut rt = McRuntime::new();
        let mut first = ModClassLoader::new();
        let mut second = ModClassLoader::new();
        register_default_mod_shims(&mut first);
        register_default_mod_shims(&mut second);
        let name = JValue::Ref(rt.heap.alloc_string("shared.name"));
        let named = |loader: &mut ModClassLoader, rt: &mut McRuntime| {
            loader
                .invoke_static(LOGGER, "getLogger", GET_LOGGER, &[name], rt)
                .unwrap()
                .unwrap()
                .as_ref()
                .unwrap()
        };
        let a = named(&mut first, &mut rt);
        let b = named(&mut second, &mut rt);
        assert_ne!(a, b);
        let off = first
            .resolve_static_field_shim(LEVEL, "OFF", "Ljava/util/logging/Level;", &mut rt)
            .unwrap();
        first
            .invoke_virtual(
                a,
                "setLevel",
                "(Ljava/util/logging/Level;)V",
                &[off],
                &mut rt,
            )
            .unwrap();
        for (loader, id, expected) in [(&mut first, a, off), (&mut second, b, JValue::Null)] {
            assert_eq!(named(loader, &mut rt), id);
            assert_eq!(
                loader.invoke_virtual(id, "getLevel", "()Ljava/util/logging/Level;", &[], &mut rt),
                Ok(Some(expected))
            );
        }
        assert!(
            first
                .invoke_static(
                    LOGGER,
                    "getLogger",
                    "(Ljava/lang/String;Ljava/lang/String;)Ljava/util/logging/Logger;",
                    &[name, name],
                    &mut rt
                )
                .is_err()
        );
        assert!(
            second
                .invoke_virtual(b, "info", "(Ljava/lang/String;)V", &[name], &mut rt)
                .is_err()
        );
    }

    const SOURCE: &str = r#"
import java.util.logging.Level;
import java.util.logging.Logger;

public class LoggingCalls {
    static Logger initialized(String owner) throws Exception {
        var field = Class.forName(owner).getDeclaredField("logger");
        field.setAccessible(true);
        return (Logger) field.get(null);
    }

    public static int probe(Logger first, Logger second, Logger third) {
        if (first == second || second == third || first == third) return -1;
        if (first != Logger.getLogger("com.google.common.collect.Platform")
                || second != Logger.getLogger("com.google.common.base.Platform")
                || third != Logger.getLogger("com.google.common.cache.LocalCache")) return -2;
        if (!first.getName().equals("com.google.common.collect.Platform")) return -3;
        Logger root = Logger.getLogger("");
        if (root.getParent() != null || root.getLevel() != Level.INFO
                || first.getParent() != root || first.getLevel() != null
                || first.isLoggable(Level.CONFIG) || !first.isLoggable(Level.INFO)) return -4;
        Logger near = Logger.getLogger("com.google.common.collect");
        Logger group = Logger.getLogger("com.google.common");
        if (first.getParent() != near || near.getParent() != group
                || second.getParent() != group || third.getParent() != group) return -5;
        group.setLevel(Level.WARNING);
        if (first.isLoggable(Level.INFO) || !second.isLoggable(Level.WARNING)) return -6;
        near.setLevel(Level.FINE);
        if (!first.isLoggable(Level.FINE) || second.isLoggable(Level.FINE)) return -7;
        Logger.getLogger(first.getName()).setLevel(Level.OFF);
        if (first.getLevel() != Level.OFF || first.isLoggable(Level.OFF)) return -8;
        first.setLevel(null);
        if (!first.isLoggable(Level.FINE) || first.getLevel() != null) return -9;
        first.setParent(second);
        if (first.getParent() != second || first.isLoggable(Level.INFO)) return -10;
        try { Logger.getLogger(null); return -11; } catch (NullPointerException expected) {}
        try { first.isLoggable(null); return -12; } catch (NullPointerException expected) {}
        try { first.setParent(null); return -13; } catch (NullPointerException expected) {}
        if (first.getParent() != second || !first.isLoggable(Level.SEVERE)) return -14;
        return group.getLevel().intValue();
    }

    public static void main(String[] args) throws Exception {
        Logger a = initialized("com.google.common.collect.Platform");
        Logger b = initialized("com.google.common.base.Platform");
        Logger c = initialized("com.google.common.cache.LocalCache");
        System.out.println(probe(b, a, c));
        System.out.println(probe(a, b, c));
    }
}
"#;

    #[test]
    #[ignore = "set MCHYPER_JDK and MCHYPER_GUAVA to the pack's JDK 21 and guava-32.1.2-jre.jar"]
    fn guava_loggers_match_selected_jdk() {
        let home = PathBuf::from(std::env::var_os("MCHYPER_JDK").unwrap());
        let guava = std::path::absolute(std::env::var_os("MCHYPER_GUAVA").unwrap()).unwrap();
        let dir = std::env::temp_dir().join(format!("mchyper-logging-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let tool = |name: &str| {
            let mut command = Command::new(
                home.join("bin")
                    .join(format!("{name}{}", std::env::consts::EXE_SUFFIX)),
            );
            command.current_dir(&dir);
            command
        };
        fs::write(dir.join("LoggingCalls.java"), SOURCE).unwrap();
        assert!(
            tool("javac")
                .arg("LoggingCalls.java")
                .status()
                .unwrap()
                .success()
        );
        let classpath = std::env::join_paths([&dir, &guava]).unwrap();
        let output = tool("java")
            .arg("-cp")
            .arg(classpath)
            .arg("LoggingCalls")
            .output()
            .unwrap();
        let bytes = fs::read(dir.join("LoggingCalls.class")).unwrap();
        fs::remove_dir_all(dir).unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stock: Vec<i32> = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|line| line.parse().unwrap())
            .collect();
        assert_eq!(stock, [-2, 900]);

        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        // Match the constructor replay: java.base and Guava, no java.logging.jmod.
        loader.set_platform_index(Arc::new(PlatformClassIndex::from_jars(vec![
            home.join("jmods/java.base.jmod"),
            guava,
        ])));
        loader.capture_platform_init_errors();
        loader.define_class_bytes(&bytes).unwrap();
        let mut rt = McRuntime::new();
        let [a, b, c] = [
            "com/google/common/collect/Platform",
            "com/google/common/base/Platform",
            "com/google/common/cache/LocalCache",
        ]
        .map(|owner| {
            loader.ensure_initialized(owner, &mut rt).unwrap();
            let logger = loader.get_static(owner, "logger").unwrap();
            assert!(
                !is_null_value(logger),
                "{owner}: {:?}",
                loader.platform_init_errors()
            );
            logger
        });
        for (args, expected) in [[b, a, c], [a, b, c]].into_iter().zip(stock) {
            let actual = loader
                .invoke_static(
                    "LoggingCalls",
                    "probe",
                    "(Ljava/util/logging/Logger;Ljava/util/logging/Logger;Ljava/util/logging/Logger;)I",
                    &args,
                    &mut rt,
                )
                .unwrap();
            assert_eq!(actual, Some(JValue::I32(expected)));
        }
        assert!(
            loader.platform_init_errors().is_empty(),
            "{:?}",
            loader.platform_init_errors()
        );
    }
}
