//! Reconcile executed registrations with the art mounted for an installed session.
use crate::PerJarContentMod;
use std::collections::BTreeSet;

/// Keep asset inspection independent of execution. Validate the entire batch
/// before changing the declarations consumed by Horizon's content provider.
/// A block model and its inventory model live in independent registries.
pub fn apply(
    jars: &mut [PerJarContentMod],
    managed: &BTreeSet<String>,
    writes: &[(String, String)],
) -> Result<(), String> {
    apply_with_runtime(jars, managed, writes, |blocks, items| {
        for (kind, missing) in [("block", blocks), ("item", items)] {
            if let Some(id) = missing.first() {
                return Err(format!("registered {kind} {id} has no supported content declaration"));
            }
        }
        Ok(())
    })
}

/// Ask the installed runtime for entries that have a registry write and no
/// asset declaration. The callback must supply the declaration or fail.
pub fn apply_with_runtime(
    jars: &mut [PerJarContentMod],
    managed: &BTreeSet<String>,
    writes: &[(String, String)],
    resolve: impl FnOnce(&BTreeSet<&str>, &BTreeSet<&str>) -> Result<(), String>,
) -> Result<(), String> {
    if managed.is_empty() && writes.is_empty() {
        return Ok(());
    }
    let mut blocks = BTreeSet::new();
    let mut items = BTreeSet::new();
    let mut owners: BTreeSet<_> = managed.iter().map(String::as_str).collect();
    for (registry, id) in writes {
        let target = match registry.as_str() {
            "minecraft:block" => &mut blocks,
            "minecraft:item" => &mut items,
            _ => continue,
        };
        let (ns, _) = id
            .split_once(':')
            .ok_or_else(|| format!("invalid registered key {id}"))?;
        owners.insert(ns);
        target.insert(id.as_str());
    }

    let mut missing_blocks = blocks.clone();
    let mut missing_items = items.clone();
    for jar in jars.iter() {
        for block in &jar.blocks {
            missing_blocks.remove(block.id.as_str());
            if block.item && blocks.contains(block.id.as_str()) {
                missing_items.remove(block.id.as_str());
            }
        }
        for item in &jar.items {
            missing_items.remove(item.id.as_str());
        }
    }
    resolve(&missing_blocks, &missing_items)?;

    let controlled = |id: &str| {
        id.split_once(':')
            .is_some_and(|(ns, _)| owners.contains(ns))
    };
    for jar in jars {
        jar.blocks.retain_mut(|block| {
            if !controlled(&block.id) {
                return true;
            }
            block.item &= items.contains(block.id.as_str());
            blocks.contains(block.id.as_str())
        });
        jar.items
            .retain(|item| !controlled(&item.id) || items.contains(item.id.as_str()));
    }
    Ok(())
}
