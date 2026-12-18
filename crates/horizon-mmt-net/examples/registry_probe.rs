fn main() -> Result<(), Box<dyn std::error::Error>> {
    let key = "minecraft:crafting_table";
    use horizon_protocol::adapter::{ServerVersion, pinned_ids, v1_21_1};
    let layer = horizon_mmt::load_client_layer(None)?;
    let version = ServerVersion::from_protocol(v1_21_1::PROTOCOL).ok_or("unsupported protocol")?;
    let protocol = version.protocol();
    let items = version.ids().ok_or("missing remap")?.item;
    let local = pinned_ids::item::CRAFTING_TABLE;
    let wire = items.down(local).ok_or("missing crafting table")?;
    assert_eq!(items.up(wire), Some(local));
    let version = "1.21.1";
    assert!(layer.changes.versions.is_indexed(version));
    let input = std::fs::read(
        std::env::args_os()
            .nth(1)
            .ok_or("missing registry fixture")?,
    )?;
    let fixture: serde_json::Value = serde_json::from_slice(&input)?;
    if fixture["version"] != version
        || fixture["loader"] != "vanilla"
        || fixture["protocol"] != protocol
        || fixture["minecraft:item"][key] != wire
    {
        return Err("registry mismatch".into());
    }
    println!(
        "{}",
        serde_json::json!({
            "mmt": layer.fingerprint.sha256_hex,
            "fixture": horizon_mmt::sha256::sha256_hex(&input),
            "protocol": protocol, "item": key, "wire": wire
        })
    );
    Ok(())
}
