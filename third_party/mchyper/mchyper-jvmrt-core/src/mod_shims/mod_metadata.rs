//! NeoForge keeps a single ModContainer, ModInfo and ArtifactVersion per
//! installed mod. Bind the constructor receiver once, before the active mod
//! changes. Only the loader's resolved metadata can supply a version.

use super::*;
use crate::mod_shims::boxed_numbers::alloc_boxed;
use crate::mod_shims::optional::alloc_optional;
use crate::classloader::{SHIM_CLASS_ARTIFACT_VERSION, SHIM_CLASS_MOD_INFO};

const LIST: &str = "net/neoforged/fml/ModList";
const CONTEXT: &str = "net/neoforged/fml/ModLoadingContext";
const CONTAINER: &str = "net/neoforged/fml/ModContainer";
const FML_CONTAINER: &str = "net/neoforged/fml/javafmlmod/FMLModContainer";
const INFO: &str = "net/neoforged/neoforgespi/language/IModInfo";
const MOD_INFO: &str = "net/neoforged/fml/loading/moddiscovery/ModInfo";
const VERSION: &str = "org/apache/maven/artifact/versioning/ArtifactVersion";
const DEFAULT_VERSION: &str = "org/apache/maven/artifact/versioning/DefaultArtifactVersion";
const GET_INFO: &str = "()Lnet/neoforged/neoforgespi/language/IModInfo;";
const GET_VERSION: &str = "()Lorg/apache/maven/artifact/versioning/ArtifactVersion;";
const STRING: &str = "()Ljava/lang/String;";
const BY_ID: &str = "(Ljava/lang/String;)Ljava/util/Optional;";

fn property(st: &ShimState, handle: ObjHandle, key: &str) -> Result<JValue, String> {
    let value = object_prop_get(st, handle, key);
    if is_null_value(value) {
        return Err(format!("missing mod metadata property {key}"));
    }
    Ok(value)
}

// Maven 3.8 DefaultArtifactVersion.parseVersion treats a numeric fourth
// segment, empty segment or leading zero as an opaque qualifier. The
// comparison hierarchy is separate and is not synthesized here.
fn version_parts(text: &str) -> ([Option<i32>; 4], Option<&str>) {
    let (base, suffix) = text
        .split_once('-')
        .map_or((text, None), |(a, b)| (a, Some(b)));
    let number = |s: &str| {
        if s.is_empty()
            || (s.len() > 1 && s.starts_with('0'))
            || !s.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        s.parse::<i32>().ok()
    };
    let mut values = [None; 4];
    values[3] = suffix.and_then(number);
    let mut qualifier = suffix.filter(|_| values[3].is_none());
    let mut invalid = base.starts_with('.') || base.ends_with('.') || base.contains("..");
    let mut tokens = base.split('.').filter(|s| !s.is_empty());
    for (i, slot) in values[..3].iter_mut().enumerate() {
        let Some(token) = tokens.next() else {
            invalid |= i == 0;
            break;
        };
        *slot = number(token);
        invalid |= slot.is_none();
    }
    if let Some(tail) = tokens.next() {
        qualifier = Some(tail);
        invalid = tail.bytes().all(|b| b.is_ascii_digit())
            || base.starts_with('.')
            || base.ends_with('.')
            || base.contains("..");
    }
    if invalid {
        ([None; 4], Some(text))
    } else {
        (values, qualifier)
    }
}

// Use the installed layout and run the library's actual getter bytecode.
// Without the library only the existing text bridge is available.
fn version_handle(
    loader: &mut ModClassLoader,
    st: &mut ShimState,
    rt: &mut McRuntime,
    text: &str,
) -> Result<ObjHandle, String> {
    if !loader.ensure_class_loaded(DEFAULT_VERSION) || !text.is_ascii() {
        return Ok(rt.heap.alloc_instance(SHIM_CLASS_ARTIFACT_VERSION, 0));
    }
    let fields = [
        "majorVersion",
        "minorVersion",
        "incrementalVersion",
        "buildNumber",
        "qualifier",
    ];
    let slots = fields
        .map(|key| loader.field_slot_by_name(DEFAULT_VERSION, key))
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| "unknown Maven version layout".to_owned())?;
    let handle = rt
        .heap
        .alloc_instance(SHIM_CLASS_ARTIFACT_VERSION, 1 + slots.iter().max().unwrap());
    let (numbers, qualifier) = version_parts(text);
    for (slot, value) in slots.iter().zip(numbers) {
        if let Some(n) = value {
            let boxed = alloc_boxed(rt, st, SHIM_CLASS_INTEGER, JValue::I32(n));
            mirror_field(rt, handle, *slot, boxed);
        }
    }
    if let Some(label) = qualifier {
        let label = rt.heap.alloc_string(label);
        mirror_field(rt, handle, slots[4], JValue::Ref(label));
    }
    Ok(handle)
}

fn container(
    loader: &mut ModClassLoader,
    st: &mut ShimState,
    rt: &mut McRuntime,
    id: &str,
    injected: Option<ObjHandle>,
) -> Result<ObjHandle, String> {
    let handle = match injected {
        Some(h) => *loader.mod_containers.entry(id.to_owned()).or_insert(h),
        None => loader.mod_container_for(id, rt),
    };
    if !is_null_value(object_prop_get(st, handle, "mod_info")) {
        return Ok(handle);
    }
    let text = loader
        .mod_versions
        .get(id)
        .filter(|s| !s.trim().is_empty() && !s.contains("${"))
        .cloned()
        .ok_or_else(|| format!("no resolved version for installed mod {id}"))?;
    let info = rt.heap.alloc_instance(SHIM_CLASS_MOD_INFO, 0);
    let version = version_handle(loader, st, rt, &text)?;
    let name = JValue::Ref(rt.heap.alloc_string(id));
    set_object_prop(
        st,
        version,
        "version_text",
        JValue::Ref(rt.heap.alloc_string(text.as_str())),
    );
    set_object_prop(st, info, "version", JValue::Ref(version));
    set_object_prop(st, info, "mod_id", name);
    set_object_prop(st, handle, "mod_info", JValue::Ref(info));
    set_object_prop(st, handle, "mod_id", name);
    Ok(handle)
}

fn bound_container(
    loader: &mut ModClassLoader,
    st: &mut ShimState,
    rt: &mut McRuntime,
    handle: ObjHandle,
) -> Result<ObjHandle, String> {
    let id = match object_prop_get(st, handle, "mod_id") {
        JValue::Null => loader
            .mod_containers
            .iter()
            .find_map(|(id, h)| (*h == handle).then(|| id.clone()))
            .or_else(|| rt.active_mod_id.clone())
            .ok_or_else(|| "unbound mod container".to_owned())?,
        value => {
            heap_string(rt, value).ok_or_else(|| "invalid mod container identity".to_owned())?
        }
    };
    let bound = container(loader, st, rt, &id, Some(handle))?;
    if bound != handle {
        // The host injected a second reference after an earlier ModList lookup.
        let name = property(st, bound, "mod_id")?;
        set_object_prop(st, handle, "mod_id", name);
    }
    Ok(bound)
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
        LIST,
        "isLoaded",
        "(Ljava/lang/String;)Z",
        |loader, _, rt, args| {
            let id = str_arg(rt, args, 1)?;
            Ok(Some(JValue::I32(i32::from(
                loader.mod_versions.contains_key(&id),
            ))))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        LIST,
        "getModContainerById",
        BY_ID,
        |loader, state, rt, args| {
            let id = str_arg(rt, args, 1)?;
            let mut st = lock(state);
            let value = if loader.mod_versions.contains_key(&id) {
                Some(JValue::Ref(container(loader, &mut st, rt, &id, None)?))
            } else {
                None
            };
            Ok(Some(alloc_optional(rt, &mut st, value)))
        },
    );
    for (method, desc) in [
        ("getActiveContainer", "()Lnet/neoforged/fml/ModContainer;"),
        ("getActiveNamespace", STRING),
    ] {
        reg_ctx(
            loader,
            state,
            count,
            CONTEXT,
            method,
            desc,
            move |loader, state, rt, _| {
                // NeoForge ModLoadingContext outside a mod callback reads
                // the game container from ModList. The namespace is a
                // literal even when the container is unavailable.
                let id = match rt.active_mod_id.clone() {
                    Some(id) => id,
                    None if method == "getActiveNamespace" => {
                        return Ok(Some(JValue::Ref(
                            rt.heap.intern_string("minecraft".into(), None),
                        )));
                    }
                    None if loader.mod_versions.contains_key("minecraft") => "minecraft".to_owned(),
                    None => {
                        return Err(reflected_fields::exception(
                            loader,
                            state,
                            rt,
                            "java/lang/RuntimeException",
                            "Where is minecraft???!",
                        ));
                    }
                };
                let mut st = lock(state);
                let handle = container(loader, &mut st, rt, &id, None)?;
                Ok(Some(if method == "getActiveContainer" {
                    JValue::Ref(handle)
                } else {
                    property(&st, handle, "mod_id")?
                }))
            },
        );
    }
    for owner in [CONTAINER, FML_CONTAINER] {
        for (method, desc, key) in [
            ("getModId", STRING, "mod_id"),
            ("getModInfo", GET_INFO, "mod_info"),
            ("getNamespace", STRING, "mod_id"),
        ] {
            reg_ctx(
                loader,
                state,
                count,
                owner,
                method,
                desc,
                move |loader, state, rt, args| {
                    let mut st = lock(state);
                    let handle = bound_container(loader, &mut st, rt, recv_handle(args)?)?;
                    Ok(Some(property(&st, handle, key)?))
                },
            );
        }
    }
    for owner in [INFO, MOD_INFO] {
        for (method, desc, key) in [
            ("getModId", STRING, "mod_id"),
            ("getVersion", GET_VERSION, "version"),
        ] {
            reg(
                loader,
                state,
                count,
                owner,
                method,
                desc,
                move |state, _, args| property(&lock(state), recv_handle(args)?, key).map(Some),
            );
        }
    }
    for owner in [VERSION, DEFAULT_VERSION] {
        reg(
            loader,
            state,
            count,
            owner,
            "toString",
            STRING,
            |state, _, args| property(&lock(state), recv_handle(args)?, "version_text").map(Some),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classloader::SHIM_CLASS_MOD_CONTAINER;
    use crate::platform_loader::PlatformClassIndex;
    use std::{env, fs, path::PathBuf, process::Command};

    fn get(
        loader: &mut ModClassLoader,
        rt: &mut McRuntime,
        handle: ObjHandle,
        method: &str,
        desc: &str,
    ) -> ObjHandle {
        loader
            .invoke_virtual(handle, method, desc, &[], rt)
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap()
    }

    #[test]
    fn loading_context_uses_the_installed_game_outside_mod_callbacks() {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        let mut rt = McRuntime::new();
        let context = loader
            .invoke_static(
                CONTEXT,
                "get",
                "()Lnet/neoforged/fml/ModLoadingContext;",
                &[],
                &mut rt,
            )
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap();
        let namespace = get(&mut loader, &mut rt, context, "getActiveNamespace", STRING);
        assert_eq!(rt.heap.java_string(namespace).unwrap(), "minecraft");
        let desc = "()Lnet/neoforged/fml/ModContainer;";
        let absent = loader.invoke_virtual(context, "getActiveContainer", desc, &[], &mut rt);
        assert!(
            matches!(absent, Err(ClassLoadError::JavaException { class, description, .. })
            if class == "java/lang/RuntimeException" && description.ends_with("Where is minecraft???!"))
        );
        loader.install_mod_versions([
            ("minecraft".into(), "1.21.1".into()),
            ("other".into(), "2.3".into()),
        ]);
        let game = get(&mut loader, &mut rt, context, "getActiveContainer", desc);
        assert_eq!(game, loader.mod_container_for("minecraft", &mut rt));
        let info = get(&mut loader, &mut rt, game, "getModInfo", GET_INFO);
        let version = get(&mut loader, &mut rt, info, "getVersion", GET_VERSION);
        let text = get(&mut loader, &mut rt, version, "toString", STRING);
        assert_eq!(rt.heap.java_string(text).unwrap(), "1.21.1");
        rt.active_mod_id = Some("other".into());
        let other = get(&mut loader, &mut rt, context, "getActiveContainer", desc);
        assert_ne!(game, other);
        let namespace = get(&mut loader, &mut rt, context, "getActiveNamespace", STRING);
        assert_eq!(rt.heap.java_string(namespace).unwrap(), "other");
        rt.active_mod_id = None;
        assert_eq!(
            game,
            get(&mut loader, &mut rt, context, "getActiveContainer", desc)
        );
    }

    #[test]
    fn container_identity_survives_active_mod_changes() {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        let mut rt = McRuntime::new();
        loader
            .mod_versions
            .insert("first".into(), "4.2.7-rc1".into());
        loader.mod_versions.insert("second".into(), "3.1.9".into());
        rt.active_mod_id = Some("first".into());
        let injected = rt.heap.alloc_instance(SHIM_CLASS_MOD_CONTAINER, 0);
        let info = get(&mut loader, &mut rt, injected, "getModInfo", GET_INFO);
        assert_eq!(rt.heap.class_id_of(info), Some(SHIM_CLASS_MOD_INFO));
        let version = get(&mut loader, &mut rt, info, "getVersion", GET_VERSION);
        assert_eq!(
            rt.heap.class_id_of(version),
            Some(SHIM_CLASS_ARTIFACT_VERSION)
        );
        rt.active_mod_id = Some("second".into());
        let other = rt.heap.alloc_instance(SHIM_CLASS_MOD_CONTAINER, 0);
        let other_info = get(&mut loader, &mut rt, other, "getModInfo", GET_INFO);
        assert_ne!(info, other_info);
        let other_version = get(&mut loader, &mut rt, other_info, "getVersion", GET_VERSION);
        let text = get(&mut loader, &mut rt, other_version, "toString", STRING);
        assert_eq!(rt.heap.java_string(text).unwrap(), "3.1.9");
        assert_eq!(
            get(&mut loader, &mut rt, injected, "getModInfo", GET_INFO),
            info
        );
        assert_eq!(
            get(&mut loader, &mut rt, info, "getVersion", GET_VERSION),
            version
        );
        let id = get(&mut loader, &mut rt, info, "getModId", STRING);
        assert_eq!(rt.heap.java_string(id).unwrap(), "first");
        let text = get(&mut loader, &mut rt, version, "toString", STRING);
        assert_eq!(rt.heap.java_string(text).unwrap(), "4.2.7-rc1");
        let list = loader
            .invoke_static(LIST, "get", "()Lnet/neoforged/fml/ModList;", &[], &mut rt)
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap();
        let optional = loader
            .invoke_virtual(
                list,
                "getModContainerById",
                BY_ID,
                &[JValue::Ref(id)],
                &mut rt,
            )
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap();
        assert_eq!(
            get(
                &mut loader,
                &mut rt,
                optional,
                "get",
                "()Ljava/lang/Object;"
            ),
            injected
        );
    }

    #[test]
    fn deferred_first_access_keeps_injected_identity_and_rejects_duplicates() {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        let mut rt = McRuntime::new();
        loader.install_mod_versions([("first".into(), "1".into()), ("second".into(), "2".into())]);
        let saved = loader.mod_container_for("first", &mut rt);
        rt.active_mod_id = Some("second".into());
        let id = get(&mut loader, &mut rt, saved, "getModId", STRING);
        assert_eq!(rt.heap.java_string(id).unwrap(), "first");
        loader.install_mod_versions([("second".into(), "3".into()), ("second".into(), "4".into())]);
        assert!(!loader.mod_versions.contains_key("second"));
    }

    #[test]
    fn absent_provider_cannot_borrow_the_active_version() {
        let mut loader = ModClassLoader::new();
        let (_, probe) = register_default_mod_shims_with_probe(&mut loader);
        let mut rt = McRuntime::new();
        loader.mod_versions.insert("active".into(), "2.3.5".into());
        rt.active_mod_id = Some("active".into());
        let missing = JValue::Ref(rt.heap.alloc_string("missing_provider"));
        let list = loader
            .invoke_static(LIST, "get", "()Lnet/neoforged/fml/ModList;", &[], &mut rt)
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap();
        assert_eq!(
            loader
                .invoke_virtual(
                    list,
                    "isLoaded",
                    "(Ljava/lang/String;)Z",
                    &[missing],
                    &mut rt
                )
                .unwrap(),
            Some(JValue::I32(0))
        );
        let optional = loader
            .invoke_virtual(list, "getModContainerById", BY_ID, &[missing], &mut rt)
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap();
        assert!(matches!(
            loader.invoke_virtual(optional, "get", "()Ljava/lang/Object;", &[], &mut rt),
            Err(ClassLoadError::JavaException { class, .. }) if class == "java/util/NoSuchElementException"
        ));
        let injected = rt.heap.alloc_instance(SHIM_CLASS_MOD_CONTAINER, 0);
        probe.set_object_prop(injected, "mod_id", missing);
        assert!(matches!(
            loader.invoke_virtual(injected, "getModInfo", GET_INFO, &[], &mut rt),
            Err(ClassLoadError::NativeBridgeError(message)) if message.contains("missing_provider")
        ));
    }

    // Only main sets up the stock loader. Both runtimes execute the same
    // injected, byId and loaded bytecode, including Optional.get on a miss.
    const SOURCE: &str = r#"
import java.io.*;
import java.util.*;
import java.util.jar.JarFile;
import com.electronwill.nightconfig.toml.TomlParser;
import com.electronwill.nightconfig.core.Config;
import net.neoforged.fml.*;
import net.neoforged.fml.loading.moddiscovery.*;
import net.neoforged.bus.api.IEventBus;

public class MetadataCalls {
    static String injected(ModContainer container) {
        return container.getModInfo().getVersion().toString();
    }
    static String byId(String id) {
        return ModList.get().getModContainerById(id).get().getModInfo().getVersion().toString();
    }
    static boolean loaded(String id) {
        return ModList.get().isLoaded(id);
    }
    static String parts(org.apache.maven.artifact.versioning.ArtifactVersion version) {
        return version.getMajorVersion() + "/" + version.getMinorVersion() + "/" +
            version.getIncrementalVersion() + "/" + version.getBuildNumber() + "/" + version.getQualifier();
    }
    public static void main(String[] jars) throws Exception {
        for (String raw : List.of("10.7.17", "1.2.3-98", "4.2.7-rc1", "0.0.1", "2.04.6", "2.3.4.5",
            "1.2.beta", "4.5.6.release", "2..1", "5.3-01", "2147483648", "12", "17.2", "v3-12")) {
            System.out.println("parts\t" + raw + "\t" + parts(new org.apache.maven.artifact.versioning.DefaultArtifactVersion(raw)));
        }
        List<ModInfo> infos = new ArrayList<>();
        List<ModContainer> containers = new ArrayList<>();
        for (String path : jars) {
            try (var jar = new JarFile(path);
                 var in = jar.getInputStream(jar.getJarEntry("META-INF/neoforge.mods.toml"))) {
                List<Config> mods = new TomlParser().parse(in).get("mods");
                if (mods.size() != 1) throw new IllegalArgumentException(path);
                Config mod = mods.getFirst();
                String id = mod.get("modId"), version = mod.get("version");
                if (version == null || version.contains("${")) throw new IllegalArgumentException(path);
                System.out.println("input\t" + id + "\t" + version);
                var info = new ModInfo(null, new NightConfigWrapper(mod));
                infos.add(info);
                containers.add(new ModContainer(info) {
                    public IEventBus getEventBus() { throw new UnsupportedOperationException(); }
                });
            }
        }
        var list = ModList.of(List.of(), infos);
        var set = ModList.class.getDeclaredMethod("setLoadedMods", List.class);
        set.setAccessible(true);
        set.invoke(list, containers);
        for (var c : containers) {
            String id = c.getModInfo().getModId();
            if (!loaded(id) || !byId(id).equals(injected(c))) throw new AssertionError(id);
            System.out.println("mod\t" + id + "\t" + injected(c));
            System.out.println("parts\t" + injected(c) + "\t" + parts(c.getModInfo().getVersion()));
        }
        if (loaded("missing_provider")) throw new AssertionError();
        try {
            byId("missing_provider");
            throw new AssertionError();
        } catch (NoSuchElementException expected) {
            System.out.println("absent\t" + expected.getClass().getName());
        }
    }
}
"#;

    #[test]
    #[ignore = "set MCHYPER_JDK, MCHYPER_METADATA_RUN and MCHYPER_METADATA_INPUTS (two comma-separated input indices)"]
    fn installed_metadata_matches_loader() {
        let home = PathBuf::from(env::var_os("MCHYPER_JDK").unwrap());
        let run = PathBuf::from(env::var_os("MCHYPER_METADATA_RUN").unwrap());
        let inputs = fs::read_to_string(run.join("inputs.tsv")).unwrap();
        let indices = env::var("MCHYPER_METADATA_INPUTS").unwrap();
        let jars: Vec<_> = indices
            .split(',')
            .map(|index| {
                inputs
                    .lines()
                    .find_map(|row| {
                        let (i, entry) = row.split_once('\t')?;
                        (i == index).then(|| entry.split_once('\t').unwrap().1)
                    })
                    .unwrap()
            })
            .collect();
        assert_eq!(jars.len(), 2);
        let libs: Vec<_> = fs::read_to_string(run.join("libraries.tsv"))
            .unwrap()
            .lines()
            .map(|s| PathBuf::from(s.split_once('\t').unwrap().1))
            .collect();
        let dir = env::temp_dir().join(format!("mchyper-metadata-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let cp = env::join_paths(std::iter::once(&dir).chain(&libs)).unwrap();
        let tool = |name: &str| {
            let mut cmd = Command::new(
                home.join("bin")
                    .join(format!("{name}{}", env::consts::EXE_SUFFIX)),
            );
            cmd.current_dir(&dir).arg("-cp").arg(&cp);
            cmd
        };
        fs::write(dir.join("MetadataCalls.java"), SOURCE).unwrap();
        assert!(
            tool("javac")
                .args(["-proc:none", "MetadataCalls.java"])
                .status()
                .unwrap()
                .success()
        );
        let output = tool("java")
            .arg("MetadataCalls")
            .args(&jars)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stock = String::from_utf8(output.stdout).unwrap();
        assert!(
            stock
                .lines()
                .any(|line| line == "absent\tjava.util.NoSuchElementException")
        );
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        loader.set_platform_index(Arc::new(PlatformClassIndex::from_jars(libs)));
        loader
            .define_class_bytes(&fs::read(dir.join("MetadataCalls.class")).unwrap())
            .unwrap();
        fs::remove_dir_all(dir).unwrap();
        for line in stock.lines().filter_map(|s| s.strip_prefix("input\t")) {
            let (id, version) = line.split_once('\t').unwrap();
            assert!(!version.is_empty());
            loader
                .mod_versions
                .insert(id.to_owned(), version.to_owned());
        }
        assert_eq!(loader.mod_versions.len(), 2);
        let mut rt = McRuntime::new();
        let parts: Vec<_> = stock
            .lines()
            .filter_map(|s| s.strip_prefix("parts\t"))
            .collect();
        assert_eq!(parts.len(), 16);
        for (i, line) in parts.into_iter().enumerate() {
            let (raw, expected) = line.split_once('\t').unwrap();
            let id = format!("version_{i}");
            loader.install_mod_versions([(id.clone(), raw.to_owned())]);
            let handle = loader.mod_container_for(&id, &mut rt);
            let info = get(&mut loader, &mut rt, handle, "getModInfo", GET_INFO);
            let version = get(&mut loader, &mut rt, info, "getVersion", GET_VERSION);
            let result = loader
                .invoke_static(
                    "MetadataCalls",
                    "parts",
                    "(Lorg/apache/maven/artifact/versioning/ArtifactVersion;)Ljava/lang/String;",
                    &[JValue::Ref(version)],
                    &mut rt,
                )
                .unwrap()
                .unwrap();
            assert_eq!(heap_string(&rt, result).as_deref(), Some(expected), "{raw}");
        }
        let results: Vec<_> = stock
            .lines()
            .filter_map(|s| s.strip_prefix("mod\t"))
            .collect();
        assert_eq!(results.len(), 2);
        for line in results {
            let (id, expected) = line.split_once('\t').unwrap();
            rt.active_mod_id = Some(id.to_owned());
            let injected = JValue::Ref(rt.heap.alloc_instance(SHIM_CLASS_MOD_CONTAINER, 0));
            let name = JValue::Ref(rt.heap.alloc_string(id));
            for (method, desc, arg) in [
                (
                    "injected",
                    "(Lnet/neoforged/fml/ModContainer;)Ljava/lang/String;",
                    injected,
                ),
                ("byId", "(Ljava/lang/String;)Ljava/lang/String;", name),
            ] {
                let result = loader
                    .invoke_static("MetadataCalls", method, desc, &[arg], &mut rt)
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    heap_string(&rt, result).as_deref(),
                    Some(expected),
                    "{method} {id}"
                );
            }
            assert_eq!(
                loader
                    .invoke_static(
                        "MetadataCalls",
                        "loaded",
                        "(Ljava/lang/String;)Z",
                        &[name],
                        &mut rt
                    )
                    .unwrap(),
                Some(JValue::I32(1))
            );
        }
        let missing = JValue::Ref(rt.heap.alloc_string("missing_provider"));
        assert_eq!(
            loader
                .invoke_static(
                    "MetadataCalls",
                    "loaded",
                    "(Ljava/lang/String;)Z",
                    &[missing],
                    &mut rt
                )
                .unwrap(),
            Some(JValue::I32(0))
        );
        assert!(matches!(
            loader.invoke_static("MetadataCalls", "byId", "(Ljava/lang/String;)Ljava/lang/String;", &[missing], &mut rt),
            Err(ClassLoadError::JavaException { class, .. }) if class == "java/util/NoSuchElementException"
        ));
    }
}
