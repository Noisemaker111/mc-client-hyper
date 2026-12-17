//! Compact pre-baked searchable recipe index (replacing per-launch JEI/EMI re-indexing).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BakedRecipeEntry {
    pub id: String,
    pub recipe_type: String,
    pub output_item: String,
    pub inputs: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecipeIndex {
    entries: Vec<BakedRecipeEntry>,
}

impl RecipeIndex {
    pub fn from_entries(mut entries: Vec<BakedRecipeEntry>) -> Self {
        entries.sort_by(|a, b| a.output_item.cmp(&b.output_item).then_with(|| a.id.cmp(&b.id)));
        Self { entries }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn find_by_output(&self, output_item: &str) -> Vec<&BakedRecipeEntry> {
        self.entries
            .iter()
            .filter(|e| e.output_item == output_item)
            .collect()
    }

    pub fn search(&self, query: &str) -> Vec<&BakedRecipeEntry> {
        let q = query.to_ascii_lowercase();
        self.entries
            .iter()
            .filter(|e| {
                e.output_item.to_ascii_lowercase().contains(&q)
                    || e.id.to_ascii_lowercase().contains(&q)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searches_baked_recipes_by_output_and_substring() {
        let idx = RecipeIndex::from_entries(vec![
            BakedRecipeEntry {
                id: "mekanism:pipe_basic".into(),
                recipe_type: "minecraft:crafting_shaped".into(),
                output_item: "mekanism:basic_logistical_transporter".into(),
                inputs: vec!["minecraft:iron_ingot".into()],
            },
            BakedRecipeEntry {
                id: "minecraft:chest".into(),
                recipe_type: "minecraft:crafting_shaped".into(),
                output_item: "minecraft:chest".into(),
                inputs: vec!["minecraft:oak_planks".into()],
            },
        ]);
        assert_eq!(idx.find_by_output("minecraft:chest").len(), 1);
        assert_eq!(idx.search("transporter").len(), 1);
    }
}
