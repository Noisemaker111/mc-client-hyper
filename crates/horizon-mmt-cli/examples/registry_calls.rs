//! Compare installed block/item declarations against the offline 1.21.1 registry oracle.
use horizon_mmt_assets::{JarRef, PerJarContentMod, registrations};
use horizon_mmt_net::extract_wire_surface;
use horizon_mmt_runtime::dispatch::{ClientMethods, JValue};
use std::path::PathBuf;

fn main() -> Result<(), String> {
    let dir = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .expect("expected registry-calls run"),
    );
    let oracle = std::fs::read_to_string(dir.join("oracle.txt")).map_err(|e| e.to_string())?;
    let expected = |prefix: &str| {
        let mut ids: Vec<_> = oracle
            .lines()
            .filter_map(|line| line.strip_prefix(prefix))
            .collect();
        ids.sort();
        assert!(!ids.is_empty(), "empty oracle for {prefix}");
        ids
    };
    let mut baseline = None;
    let mut providers = serde_json::Map::new();
    let mut registrations = serde_json::Map::new();
    for name in ["full", "reduced", "broken"] {
        let path = dir.join(format!("{name}.jar"));
        let surface = extract_wire_surface(&path).map_err(|e| e.to_string())?;
        let mut content = [PerJarContentMod::mount(
            JarRef::from_path(&path)?,
            None,
            "1.21.1",
        )?];
        let before = (content[0].block_ids(), content[0].item_ids());
        assert!(before.1.iter().any(|id| id == "probe:decoy"));
        assert_eq!(baseline.get_or_insert_with(|| before.clone()), &before);
        let started = ClientMethods::start_version(
            "fabric",
            "1.21.1",
            [(path.as_path(), surface.fabric_descriptor.as_deref())],
        );
        if name == "broken" {
            assert!(matches!(started, Err(e) if e.contains("IllegalStateException")));
            println!("rejected initializer after a write");
            continue;
        }
        let mut methods = started?;
        let writes = methods.registry_writes();
        assert!(!writes.is_empty());
        let mut invalid = writes.to_owned();
        invalid.push(("minecraft:item".to_owned(), "probe:missing".to_owned()));
        let error =
            registrations::apply(&mut content, methods.managed_namespaces(), &invalid).unwrap_err();
        assert!(error.contains("probe:missing"));
        assert_eq!(before, (content[0].block_ids(), content[0].item_ids()));
        registrations::apply(&mut content, methods.managed_namespaces(), writes)?;
        let blocks = content[0].block_ids();
        let items = content[0].item_ids();
        if name == "full" {
            let trace = expected("TRACE=")[0].parse::<i32>().unwrap();
            assert_eq!(
                methods.invoke_static("RegistryCalls", "snapshot", "()I", &[]),
                Ok(Some(JValue::I32(trace)))
            );
            assert_eq!(blocks, expected("BLOCK="));
            assert_eq!(items, expected("ITEM="));
        } else {
            assert!(blocks.is_empty());
            assert_eq!(items, expected("REDUCED="));
        }
        registrations.insert(
            name.to_owned(),
            serde_json::json!({
                "owners": methods.managed_namespaces(), "writes": methods.registry_writes(),
            }),
        );
        providers.insert(name.to_owned(), serde_json::json!(items));
        println!("{name} blocks={blocks:?} items={items:?}");
    }
    if let Some(output) = std::env::args_os().nth(2) {
        std::fs::write(output, serde_json::to_vec(&providers).unwrap())
            .map_err(|e| e.to_string())?;
    }
    if let Some(output) = std::env::args_os().nth(3) {
        std::fs::write(output, serde_json::to_vec(&registrations).unwrap())
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}
