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
use mchyper_jvmrt_core::mod_shims::{HostBoundaryProbe, register_default_mod_shims_with_probe};
use mchyper_jvmrt_core::platform_loader::{
    FabricProviderReport, FabricSide, PlatformClassIndex, discover_jmods_dir,
};
use serde::Deserialize;

mod registered_content;
pub use registered_content::{PlainBlock, RegisteredItem};

struct Machine {
    loader: ModClassLoader,
    runtime: McRuntime,
    host: HostBoundaryProbe,
}

impl Machine {
    fn new(jars: Vec<PathBuf>) -> Self {
        Self::new_with_index(PlatformClassIndex::from_jars(jars))
    }

    fn new_with_index(index: PlatformClassIndex) -> Self {
        let mut loader = ModClassLoader::new();
        loader.set_application_index(Arc::new(index));
        let (_, host) = register_default_mod_shims_with_probe(&mut loader);
        loader.set_native_executor(Box::new(CraneliftClassloaderExecutor::new()));
        Self {
            loader,
            runtime: McRuntime::new(),
            host,
        }
    }
}

/// Reads nothing until an actual invocation. Dropping a session discards its
/// handles, static fields, exception objects and generated native code together.
pub struct ClientMethods {
    jars: Vec<PathBuf>,
    managed: BTreeSet<String>,
    fabric_report: Option<FabricProviderReport>,
    machine: Option<Box<Machine>>,
}

impl ClientMethods {
    pub fn new(jars: Vec<PathBuf>) -> Self {
        Self {
            jars,
            managed: BTreeSet::new(),
            fabric_report: None,
            machine: None,
        }
    }

    /// Resolution report for Fabric `jars[].file` providers, including
    /// embedded entrypoints that were indexed as classes but not executed.
    pub fn fabric_report(&self) -> Option<&FabricProviderReport> {
        self.fabric_report.as_ref()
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
        let Machine { loader, runtime, .. } = self.machine();
        loader.invoke_static(owner, name, descriptor, args, runtime)
    }

    pub fn construct(
        &mut self,
        owner: &str,
        descriptor: &str,
        args: &[JValue],
    ) -> Result<ObjHandle, ClassLoadError> {
        let Machine { loader, runtime, .. } = self.machine();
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
        let Machine { loader, runtime, .. } = self.machine();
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
        Self::start_inner(loader, version, None, jars)
    }

    /// Install a profile with its original loader libraries available to
    /// the classpath and its game directory available to loader entrypoints.
    pub fn start_profile<'a>(
        loader: &str,
        version: &str,
        game_dir: &Path,
        jars: impl IntoIterator<Item = (&'a Path, Option<&'a str>)>,
    ) -> Result<Self, String> {
        Self::start_inner(loader, version, Some(game_dir), jars)
    }

    fn start_inner<'a>(
        loader: &str,
        version: &str,
        game_dir: Option<&Path>,
        jars: impl IntoIterator<Item = (&'a Path, Option<&'a str>)>,
    ) -> Result<Self, String> {
        let is_fabric = loader.eq_ignore_ascii_case("fabric");
        let mut paths = Vec::new();
        let mut fabric_inputs = Vec::new();
        let mut managed = BTreeSet::new();
        let mut main = Vec::new();
        let mut client = Vec::new();
        for (path, metadata) in jars {
            if is_fabric && let Some(json) = metadata {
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
            if is_fabric {
                fabric_inputs.push((path.to_owned(), metadata.map(str::to_owned)));
            }
            paths.push(path.to_owned());
        }
        let mut methods = Self::new(paths);
        methods.managed = managed;
        if is_fabric && !fabric_inputs.is_empty() {
            let (index, report) = PlatformClassIndex::from_fabric_jars_with_metadata(
                fabric_inputs,
                FabricSide::Client,
            )?;
            let unexecuted: Vec<&str> = report
                .unexecuted_entrypoints()
                .map(|provider| provider.id.as_str())
                .collect();
            if !unexecuted.is_empty() {
                eprintln!(
                    "fabric embedded lifecycle not executed for {} provider(s) (classes indexed only): {}",
                    unexecuted.len(),
                    unexecuted.join(", ")
                );
            }
            methods.jars.clear();
            methods.fabric_report = Some(report);
            methods.machine = Some(Box::new(Machine::new_with_index(index)));
        }
        if (!main.is_empty() || !client.is_empty())
            && let Some(table) = crate::names::load(version)?
        {
            methods.machine().loader.set_intermediary(Arc::new(table));
        }
        if is_fabric && let Some(game_dir) = game_dir {
            let libraries = game_dir.join("libraries");
            if libraries.is_dir() {
                let jmods = discover_jmods_dir();
                let dirs: Vec<&Path> = std::iter::once(libraries.as_path())
                    .chain(jmods.as_deref())
                    .collect();
                let Machine { loader, runtime, host } = methods.machine();
                loader.set_platform_index(Arc::new(PlatformClassIndex::from_dirs(&dirs)));
                host.bind_fabric_profile(loader, runtime, game_dir, FabricSide::Client)
                    .map_err(|error| error.to_string())?;
            }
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
    let Machine { loader, runtime, .. } = methods.machine();
    compare::calls(loader, runtime, &cases);
    let (compiled, hits, misses) = methods.stats();
    println!("compiled methods={compiled}, native hits={hits}, fallback requests={misses}");
    assert!(hits > 0 && misses > 0, "mixed dispatch was not exercised");
}
