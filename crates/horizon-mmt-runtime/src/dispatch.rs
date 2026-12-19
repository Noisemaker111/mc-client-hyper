//! One Java heap, method cache and loader per installed client session.
//! The executor chooses native code before entering a frame. A throw from
//! an entered frame must never cause it to be retried in the interpreter.
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mchyper_aot::real_mod_aot::CraneliftClassloaderExecutor;
pub use mchyper_jvmrt_core::classloader::ClassLoadError;
use mchyper_jvmrt_core::classloader::ModClassLoader;
pub use mchyper_jvmrt_core::heap::{JValue, ObjHandle};
use mchyper_jvmrt_core::mc_thunks::McRuntime;
use mchyper_jvmrt_core::mod_shims::register_default_mod_shims;
use mchyper_jvmrt_core::platform_loader::PlatformClassIndex;
use serde::Deserialize;

struct Machine {
    loader: ModClassLoader,
    runtime: McRuntime,
}

impl Machine {
    fn new(jars: Vec<PathBuf>) -> Self {
        let mut loader = ModClassLoader::new();
        loader.set_application_index(Arc::new(PlatformClassIndex::from_jars(jars)));
        register_default_mod_shims(&mut loader);
        loader.set_native_executor(Box::new(CraneliftClassloaderExecutor::new()));
        Self {
            loader,
            runtime: McRuntime::new(),
        }
    }
}

/// Reads nothing until an actual invocation. Dropping a session discards its
/// handles, static fields, exception objects and generated native code together.
pub struct ClientMethods {
    jars: Vec<PathBuf>,
    managed: BTreeSet<String>,
    machine: Option<Box<Machine>>,
}

impl ClientMethods {
    pub fn new(jars: Vec<PathBuf>) -> Self {
        Self {
            jars,
            managed: BTreeSet::new(),
            machine: None,
        }
    }

    fn machine(&mut self) -> &mut Machine {
        self.machine
            .get_or_insert_with(|| Box::new(Machine::new(std::mem::take(&mut self.jars))))
    }

    pub fn invoke_static(
        &mut self,
        owner: &str,
        name: &str,
        descriptor: &str,
        args: &[JValue],
    ) -> Result<Option<JValue>, ClassLoadError> {
        let Machine { loader, runtime } = self.machine();
        loader.invoke_static(owner, name, descriptor, args, runtime)
    }

    pub fn construct(
        &mut self,
        owner: &str,
        descriptor: &str,
        args: &[JValue],
    ) -> Result<ObjHandle, ClassLoadError> {
        let Machine { loader, runtime } = self.machine();
        let handle = loader.new_instance(owner, runtime)?;
        loader.invoke_constructor(handle, owner, descriptor, args, runtime)?;
        Ok(handle)
    }

    pub fn invoke_virtual(
        &mut self,
        receiver: ObjHandle,
        name: &str,
        descriptor: &str,
        args: &[JValue],
    ) -> Result<Option<JValue>, ClassLoadError> {
        let Machine { loader, runtime } = self.machine();
        loader.invoke_virtual(receiver, name, descriptor, args, runtime)
    }

    /// Compiled methods, native hits and interpreter requests, including nested calls.
    pub fn stats(&self) -> (u64, u64, u64) {
        self.machine
            .as_ref()
            .map_or((0, 0, 0), |m| m.loader.native_exec_stats())
    }

    /// Namespace owners with executed entrypoints or explicitly server-only code.
    pub fn managed_namespaces(&self) -> &BTreeSet<String> {
        &self.managed
    }

    /// Direct writes only. Discovering a supplier cannot publish a value.
    pub fn registry_writes(&self) -> &[(String, String)] {
        self.machine
            .as_ref()
            .map_or(&[], |m| &m.runtime.registry_writes)
    }

    /// Called once at installation, never by inspection or cache planning.
    /// Validate declarations before running any constructors. A failed launch
    /// drops this entire session, including partially initialized classes.
    pub fn start<'a>(
        loader: &str,
        jars: impl IntoIterator<Item = (&'a Path, Option<&'a str>)>,
    ) -> Result<Self, String> {
        Self::start_version(loader, "", jars)
    }

    pub fn start_version<'a>(
        loader: &str,
        version: &str,
        jars: impl IntoIterator<Item = (&'a Path, Option<&'a str>)>,
    ) -> Result<Self, String> {
        let mut paths = Vec::new();
        let mut managed = BTreeSet::new();
        let mut main = Vec::new();
        let mut client = Vec::new();
        for (path, metadata) in jars {
            if loader.eq_ignore_ascii_case("fabric")
                && let Some(json) = metadata
            {
                let spec: FabricMod =
                    serde_json::from_str(json).map_err(|e| format!("{}: {e}", path.display()))?;
                let server_only = spec.environment.as_deref() == Some("server");
                if (server_only
                    || !spec.entrypoints.main.is_empty()
                    || !spec.entrypoints.client.is_empty())
                    && let Some(id) = spec.id
                {
                    managed.insert(id);
                }
                if server_only {
                    continue;
                }
                for (declarations, targets) in [
                    (spec.entrypoints.main, &mut main),
                    (spec.entrypoints.client, &mut client),
                ] {
                    for entry in declarations {
                        let owner = entry
                            .class()
                            .map_err(|e| format!("{}: {e}", path.display()))?;
                        targets.push(owner);
                    }
                }
            }
            paths.push(path.to_owned());
        }
        let mut methods = Self::new(paths);
        methods.managed = managed;
        if (!main.is_empty() || !client.is_empty())
            && let Some(table) = crate::names::load(version)?
        {
            methods.machine().loader.set_intermediary(Arc::new(table));
        }
        // Fabric invokes all common initializers before any client initializer.
        for (name, owners) in [("onInitialize", main), ("onInitializeClient", client)] {
            for owner in owners {
                methods
                    .construct(&owner, "()V", &[])
                    .and_then(|receiver| methods.invoke_virtual(receiver, name, "()V", &[]))
                    .map_err(|e| format!("{owner}.{name}()V: {e}"))?;
            }
        }
        Ok(methods)
    }
}

#[derive(Deserialize)]
struct FabricMod {
    id: Option<String>,
    environment: Option<String>,
    #[serde(default)]
    entrypoints: Initializers,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Initializers {
    main: Vec<Entry>,
    client: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Entry {
    Name(String),
    Adapted {
        adapter: Option<String>,
        value: String,
    },
}

impl Entry {
    fn class(self) -> Result<String, String> {
        let value = match self {
            Self::Name(value) => value,
            Self::Adapted { adapter, value } => {
                if let Some(adapter) = adapter
                    && adapter != "default"
                {
                    return Err(format!("unsupported Fabric entrypoint adapter {adapter}"));
                }
                value
            }
        };
        if value.is_empty() || value.contains("::") {
            return Err(format!("expected a Fabric entrypoint class, got {value:?}"));
        }
        Ok(value.replace('.', "/"))
    }
}

// Keep the checker out of production and the runtime internals out of the public API.
#[cfg(test)]
#[path = "../../../third_party/mchyper/compare.rs"]
mod compare;

#[test]
#[ignore = "run via bun tools/hyper/dispatch-proof.ts RUN"]
fn compiled_transcript() {
    let jar = PathBuf::from(std::env::var_os("HORIZON_PROBE_JAR").unwrap());
    let cases = std::fs::read_to_string(std::env::var_os("HORIZON_PROBE_CASES").unwrap()).unwrap();
    let mut methods = ClientMethods::new(vec![jar]);
    let Machine { loader, runtime } = methods.machine();
    compare::calls(loader, runtime, &cases);
    let (compiled, hits, misses) = methods.stats();
    println!("compiled methods={compiled}, native hits={hits}, fallback requests={misses}");
    assert!(hits > 0 && misses > 0, "mixed dispatch was not exercised");
}
