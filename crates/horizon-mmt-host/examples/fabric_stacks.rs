//! Run the same slot proof through the game client's item decoder.
#[path = "../../horizon-mmt-net/examples/support/fabric.rs"]
mod fabric;

fn main() {
    let dir = std::env::args_os().nth(1).expect("registry-calls run");
    #[cfg(feature = "inventory-probe")]
    if let Some(provider) = std::env::args().nth(2) {
        std::thread::Builder::new()
            .stack_size(32 * 1024 * 1024)
            .spawn(move || inventory(std::path::Path::new(&dir), &provider).unwrap())
            .unwrap()
            .join()
            .unwrap();
        return;
    }
    fabric::verify(std::path::Path::new(&dir), |stack, builtin, key| {
        let synced = horizon_protocol::registry::Dynamic::default();
        assert!(
            horizon_protocol::item::custom::permitted(stack, synced.custom_components).unwrap()
        );
        let item = horizon_client::item_sync::from_network(stack, builtin, &synced);
        assert_eq!((&*item.item, item.count), (key, 3));
    });
    println!("Client item decoder preserved both names and counts on both connections");
}

#[cfg(feature = "inventory-probe")]
fn inventory(dir: &std::path::Path, provider: &str) -> Result<(), String> {
    use horizon_mmt_assets::{JarRef, PerJarContentMod, registrations};
    use std::{
        collections::{BTreeMap, BTreeSet},
        path::PathBuf,
        sync::OnceLock,
    };
    #[derive(serde::Deserialize)]
    struct Batch {
        owners: BTreeSet<String>,
        writes: Vec<(String, String)>,
    }
    static JAR: OnceLock<PerJarContentMod> = OnceLock::new();
    assert!(matches!(provider, "full" | "reduced"));
    let batches: BTreeMap<String, Batch> =
        serde_json::from_slice(&std::fs::read(dir.join("registrations.json")).unwrap()).unwrap();
    let batch = &batches[provider];
    let path = dir.join(format!("{provider}.jar"));
    let mut jar = PerJarContentMod::mount(JarRef::from_path(&path)?, None, "1.21.1")?;
    assert!(jar.item_ids().iter().any(|item| item == "probe:decoy"));
    registrations::apply(std::slice::from_mut(&mut jar), &batch.owners, &batch.writes)?;
    JAR.set(jar).unwrap();
    horizon_client::mod_content::register_extra_content_mods(|base| {
        horizon_mmt_host::seams::content_for_jars(base, std::slice::from_ref(JAR.get().unwrap()))
    });
    let base = PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let work = std::env::current_dir().unwrap();
    horizon_client::set_derived_cache(work.join("derived"));
    horizon_client::game::inventory_probe::run(&base, &work, |root, apply| {
        let builtin =
            horizon_protocol::registry::Builtin::load(&root.join("registries.json")).unwrap();
        let items = builtin.get("minecraft:item").unwrap();
        assert!(items.id("probe:decoy").is_none());
        assert!(items.id("probe:other").is_some());
        assert_eq!(
            builtin
                .get("minecraft:block")
                .unwrap()
                .id("probe:switch")
                .is_some(),
            provider == "full"
        );
        println!(
            "{provider} generated switch={:?} other={:?}",
            items.id("probe:switch"),
            items.id("probe:other")
        );
        fabric::verify_provider(dir, root, provider, |generation, update, _, key| {
            Some(apply(generation, update, key))
        });
    })
    .map_err(|err| err.to_string())
}
