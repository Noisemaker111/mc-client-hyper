use horizon_mmt_runtime::dispatch::ClientMethods;
use horizon_mod_package::content::{Block, BlockProperties, Item, RandomTicks, Rarity};
use std::collections::BTreeSet;

/// Entries whose objects exist in the installed Java registry. Artwork is
/// resolved separately, after all layers are mounted.
#[derive(Default)]
pub(crate) struct RuntimeContent {
    pub blocks: Vec<Block>,
    pub items: Vec<Item>,
    pub installed: std::sync::Arc<horizon_mmt_net::connection::InstalledRegistries>,
}

impl RuntimeContent {
    pub fn read(
        methods: &mut ClientMethods,
        blocks: &BTreeSet<&str>,
        items: &BTreeSet<&str>,
    ) -> Result<Self, String> {
        let mut content = Self {
            installed: horizon_mmt_net::connection::InstalledRegistries {
                layouts: methods.registered_block_layouts(),
                entries: methods.registry_writes().iter().cloned().collect(),
            }.into(),
            ..Default::default()
        };
        for &id in blocks {
            let facts = methods.plain_block(id)?;
            // The host expands a template into registry rows. Stone supplies
            // one full-cube row. The asset layer supplies its independent model.
            content.blocks.push(Block {
                id: id.to_owned(),
                template: "minecraft:stone".to_owned(),
                properties: BlockProperties {
                    hardness: Some(facts.hardness),
                    explosion_resistance: Some(facts.resistance),
                    friction: Some(facts.friction),
                    requires_tool: Some(facts.requires_tool),
                    random_ticks: Some(RandomTicks::All(facts.random_ticks)),
                    occludes: Some(facts.occludes),
                    ignited_by_lava: Some(facts.ignited_by_lava),
                    replaceable: Some(facts.replaceable),
                    ..Default::default()
                },
                ..Default::default()
            });
        }
        for &id in items {
            let facts = methods.registered_item(id)?;
            let rarity = match facts.rarity.as_str() {
                "COMMON" => Rarity::Common,
                "UNCOMMON" => Rarity::Uncommon,
                "RARE" => Rarity::Rare,
                "EPIC" => Rarity::Epic,
                value => return Err(format!("registered item {id} has unsupported rarity {value}")),
            };
            content.items.push(Item {
                id: id.to_owned(),
                template: "minecraft:paper".to_owned(),
                block: facts.block,
                max_stack_size: Some(facts.stack_size),
                rarity: Some(rarity),
                ..Default::default()
            });
        }
        Ok(content)
    }
}

#[test]
#[ignore = "requires the pinned original Fabric profile and an isolated cache"]
fn installed_profile_keeps_the_executed_content_without_assets() {
    use std::path::PathBuf;
    let profile = PathBuf::from(std::env::var_os("HORIZON_TEST_PROFILE").unwrap());
    let cache = PathBuf::from(std::env::var_os("HORIZON_TEST_CACHE").unwrap());
    crate::prepare_and_install_session(&profile, &cache, "1.21.1", "fabric").unwrap();
    let host = crate::shared().lock();
    let content = &host.session.as_ref().unwrap().registered_content;
    let block = content.blocks.iter().find(|v| v.id == "monolib:debug_block").unwrap();
    assert!(block.state_properties.is_empty());
    assert_eq!(block.properties.hardness, Some(0.0));
    let item = content.items.iter().find(|v| v.id == block.id).unwrap();
    assert_eq!(item.block.as_deref(), Some(block.id.as_str()));
    assert_eq!(item.max_stack_size, Some(1));
    let item = content.items.iter().find(|v| v.id == "monolib:debug_item").unwrap();
    assert!(item.block.is_none());
    assert_eq!(item.max_stack_size, Some(1));
    let table = &content.installed.layouts["disenchanting_table:disenchanting_table"];
    let facings: BTreeSet<_> = table.property_domains()["facing"].iter().map(String::as_str).collect();
    assert_eq!(facings, BTreeSet::from(["east", "north", "south", "west"]));
    assert_eq!(table.state_count, 4);
    for (registry, path) in [
        ("block_entity_type", "disenchanting_table"),
        ("menu", "disenchanting_table"),
        ("menu", "disenchanting_menu"),
    ] {
        assert!(content.installed.entries.contains(&(format!("minecraft:{registry}"), format!("disenchanting_table:{path}"))));
    }
    println!("registered blocks without artwork: {} | items without artwork: {}",
        content.blocks.len(), content.items.len());
}
