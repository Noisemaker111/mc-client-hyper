//! Live engine seam wiring: plugs the installed [`crate::session::ModpackSession`]
//! into Horizon's Wave 2-2 inversion-of-control hooks:
//! - `horizon_protocol::adapter::session::register_modded_payload_hook` (always enabled)
//! - `horizon_client::mod_content::register_extra_content_mods` (behind `client-seam`)

use std::sync::Arc;

use horizon_protocol::adapter::{
    ServerVersion,
    session::{ModdedPayloadHook, register_modded_payload_hook},
};

use crate::shared;

struct MmtPayloadHook;

impl ModdedPayloadHook for MmtPayloadHook {
    fn connection(
        &self,
        version: ServerVersion,
        root: &std::path::Path,
    ) -> Option<Arc<dyn ModdedPayloadHook>> {
        let state = shared().lock();
        let session = state.session.as_ref()?;
        let mut handshake = session.handshake.clone();
        handshake.server_version = version;
        Some(Arc::new(horizon_mmt_net::connection::ConnectionHook::with_installed_registries(
            handshake, root, session.registered_content.installed.clone(),
        )))
    }
}

// Resource packs can replace existing models in another namespace. Registry
// entries are unique by resource location, independent of the number of jars
// supplying art. Prefer the namespace owner over a compatibility overlay.
#[derive(Default)]
struct Declarations {
    blocks: std::collections::BTreeMap<String, (bool, horizon_mod_package::content::Block)>,
    items: std::collections::BTreeMap<String, (bool, horizon_mod_package::content::Item)>,
}

impl Declarations {
    fn add(
        &mut self,
        owner: &str,
        blocks: &[horizon_mod_package::content::Block],
        items: &[horizon_mod_package::content::Item],
        base: &horizon_protocol::registry::Builtin,
    ) {
        let existing = |kind, key: &str| base.get(kind).and_then(|ids| ids.id(key)).is_some();
        for b in blocks {
            if existing("minecraft:block", &b.id) {
                continue;
            }
            let owned = b.id.split_once(':').is_some_and(|(ns, _)| ns == owner);
            let entry = self
                .blocks
                .entry(b.id.clone())
                .or_insert_with(|| (owned, b.clone()));
            let item = (entry.1.item || b.item) && !existing("minecraft:item", &b.id);
            if owned && !entry.0 {
                *entry = (true, b.clone());
            }
            entry.1.item = item;
        }
        for item in items {
            if existing("minecraft:item", &item.id) {
                continue;
            }
            let owned = item.id.split_once(':').is_some_and(|(ns, _)| ns == owner);
            let entry = self
                .items
                .entry(item.id.clone())
                .or_insert_with(|| (owned, item.clone()));
            if owned && !entry.0 {
                *entry = (true, item.clone());
            }
        }
    }

    fn group(
        mut self,
        runtime_items: &[horizon_mod_package::content::Item],
    ) -> std::collections::BTreeMap<String, horizon_mod_package::content::Content> {
        use horizon_mod_package::content::Content;
        let registered: std::collections::BTreeSet<_> =
            runtime_items.iter().map(|item| item.id.as_str()).collect();
        let mut groups = std::collections::BTreeMap::new();
        for (key, (_, mut block)) in self.blocks {
            let Some((ns, _)) = key.split_once(':') else {
                continue;
            };
            if registered.contains(key.as_str())
                || self.items.get(&key).is_some_and(|(_, item)| item.block.is_some())
            {
                // Keep the registered item's properties and explicit target,
                // including a plain Item with no block target.
                block.item = false;
            } else {
                block.item |= self.items.remove(&key).is_some();
            }
            groups
                .entry(ns.to_owned())
                .or_insert_with(|| Content::declared(ns))
                .blocks
                .push(block);
        }
        for (key, (_, item)) in self.items {
            let Some((ns, _)) = key.split_once(':') else {
                continue;
            };
            groups
                .entry(ns.to_owned())
                .or_insert_with(|| Content::declared(ns))
                .items
                .push(item);
        }
        groups
    }
}

#[cfg(feature = "client-seam")]
fn extra_content_mods_provider(
    base: &std::path::Path,
) -> Result<Vec<horizon_client::mod_content::ContentMod>, String> {
    let state = shared().lock();
    let Some(session) = state.session.as_ref() else {
        return Ok(Vec::new());
    };
    let mut mods = content_with_registrations(base, &session.content_mods, &session.registered_content)?;
    if let Some(methods) = &state.methods {
        let cache = session.cache_root.join("artwork");
        for m in &mut mods {
            if methods.registry_writes().iter().any(|(_, name)| {
                name.split_once(':').is_some_and(|(ns, _)| ns == m.id)
            }) {
                horizon_mmt_assets::artwork::attach(
                    &cache, &session.content_mods, &m.id, &mut m.content,
                )?;
            }
        }
    }
    Ok(mods)
}

/// Group mounted, registration-filtered declarations against this base report.
#[cfg(feature = "client-seam")]
pub fn content_for_jars(
    base: &std::path::Path,
    jars: &[horizon_mmt_assets::PerJarContentMod],
) -> Result<Vec<horizon_client::mod_content::ContentMod>, String> {
    content_with_registrations(base, jars, &Default::default())
}

#[cfg(feature = "client-seam")]
fn content_with_registrations(
    base: &std::path::Path,
    jars: &[horizon_mmt_assets::PerJarContentMod],
    runtime: &crate::registered_content::RuntimeContent,
) -> Result<Vec<horizon_client::mod_content::ContentMod>, String> {
    use horizon_protocol::registry::Builtin;
    let path = Builtin::find(base).ok_or_else(|| format!("missing registry report in {}", base.display()))?;
    let registry = Builtin::load(&path).map_err(|e| format!("registry {}: {e}",path.display()))?;
    let mut entries = Declarations::default();
    for jar in jars {
        entries.add(&jar.info.mod_id, &jar.blocks, &jar.items, &registry);
    }
    entries.add("", &runtime.blocks, &runtime.items, &registry);
    let mut groups = entries.group(&runtime.items);
    if !runtime.installed.layouts.is_empty() {
        use horizon_mod_package::content::StateProperty;
        use serde::de::IgnoredAny;
        use std::collections::{BTreeMap, HashMap};
        #[derive(serde::Deserialize)]
        struct Properties {
            #[serde(default)]
            properties: BTreeMap<String, String>,
        }
        #[derive(serde::Deserialize)]
        struct Facts {
            defaults: HashMap<String, usize>,
            states: Vec<(IgnoredAny, IgnoredAny, IgnoredAny, IgnoredAny, Properties)>,
        }
        let facts: Facts = serde_json::from_slice(&std::fs::read(path.with_file_name("facts.json"))
            .map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        for block in groups.values_mut().flat_map(|content| &mut content.blocks) {
            let Some(layout) = runtime.installed.layouts.get(&block.id) else { continue };
            let template = facts.defaults.get(&block.template).and_then(|&id| facts.states.get(id))
                .ok_or_else(|| format!("No template state for {}", block.template))?;
            let domains = layout.property_domains();
            if template.4.properties.keys().any(|key| !domains.contains_key(key)) {
                return Err(format!("Template {} adds states absent from {}", block.template, block.id));
            }
            block.state_properties = domains.iter().filter(|(key, _)| !template.4.properties.contains_key(*key))
                .map(|(key, values)| (key.clone(), StateProperty::Enum { values: values.clone() })).collect();
            block.default_state = layout.properties_at(layout.default_offset)
                .ok_or_else(|| format!("Missing executed default state for {}", block.id))?.into_iter().collect();
        }
    }
    Ok(groups
        .into_iter()
        .map(|(id, content)| horizon_client::mod_content::ContentMod {
            id,
            content,
            jars: Vec::new(),
        })
        .collect())
}

/// Register MC Client Hyper's live protocol & content-mod providers with Horizon's
/// inversion-of-control engine hooks. Safe to call once before `horizon_game::main()`.
pub fn install_engine_seams() {
    register_modded_payload_hook(Arc::new(MmtPayloadHook));
    #[cfg(feature = "client-seam")]
    horizon_client::mod_content::register_extra_content_mods(extra_content_mods_provider);
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_protocol::adapter::session::modded_payload_hook;

    #[test]
    fn resource_overrides_do_not_create_duplicate_registry_entries() {
        use horizon_mod_package::content::{Block, Item};
        let base = horizon_protocol::registry::Builtin::parse(
            r#"{
            "minecraft:block":{"entries":{"minecraft:brewing_stand":{"protocol_id":1}}},
            "minecraft:item":{"entries":{"minecraft:boots":{"protocol_id":2}}}
        }"#,
        )
        .unwrap();
        for reverse in [false, true] {
            let mut entries = Declarations::default();
            let overlay = [
                Block {
                    id: "minecraft:brewing_stand".into(),
                    ..Default::default()
                },
                Block {
                    id: "demo:block".into(),
                    template: "minecraft:dirt".into(),
                    ..Default::default()
                },
            ];
            let items = [
                Item {
                    id: "minecraft:boots".into(),
                    ..Default::default()
                },
                Item {
                    id: "demo:block".into(),
                    ..Default::default()
                },
                Item {
                    id: "second:gem".into(),
                    ..Default::default()
                },
            ];
            let source = [Block {
                id: "demo:block".into(),
                template: "minecraft:stone".into(),
                ..Default::default()
            }];
            if reverse {
                entries.add("demo", &source, &[], &base);
            }
            entries.add("other", &overlay, &items, &base);
            if !reverse {
                entries.add("demo", &source, &[], &base);
            }
            let groups = entries.group(&[]);
            assert!(!groups.contains_key("minecraft"));
            assert_eq!(groups["demo"].blocks.len(), 1);
            assert_eq!(groups["demo"].blocks[0].template, "minecraft:stone");
            assert!(groups["demo"].blocks[0].item);
            assert!(groups["demo"].items.is_empty());
            assert_eq!(groups["second"].items[0].id, "second:gem");
        }
    }

    #[test]
    fn installed_item_keeps_its_own_identity_when_a_block_shares_its_id() {
        use horizon_mod_package::content::{Block, Item};
        let base = horizon_protocol::registry::Builtin::parse("{}").unwrap();
        for target in [None, Some("demo:other".to_owned())] {
            let mut entries = Declarations::default();
            let block = Block { id: "demo:shared".into(), item: true, ..Default::default() };
            let item = Item {
                id: block.id.clone(), block: target.clone(), max_stack_size: Some(1), ..Default::default()
            };
            entries.add("demo", &[block], std::slice::from_ref(&item), &base);
            let groups = entries.group(std::slice::from_ref(&item));
            let content = &groups["demo"];
            assert!(!content.blocks[0].item);
            assert_eq!(content.items[0].block, target);
            assert_eq!(content.items[0].max_stack_size, Some(1));
        }
    }

    #[test]
    fn install_engine_seams_registers_protocol_hook() {
        install_engine_seams();
        assert!(modded_payload_hook().is_some());
    }
}
