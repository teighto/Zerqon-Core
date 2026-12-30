use crate::{ItemCatalog, ItemError, ItemId, ItemStack, Slot, ValidatedPatch};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use zerqon_protocol::codec::put_varint;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResultStack {
    id: String,
    #[serde(default = "one")]
    count: u8,
}

fn one() -> u8 {
    1
}

/// The button index is relative to the recipes for the current input.
/// Keep display and output generation on the exact same ordered rows.
#[derive(Default)]
pub struct StonecuttingBook {
    by_input: BTreeMap<ItemId, Vec<(String, ItemStack)>>,
    packet: Vec<u8>,
}

impl StonecuttingBook {
    pub fn from_json(
        catalog: &ItemCatalog,
        recipes: &BTreeMap<String, Value>,
    ) -> Result<Self, ItemError> {
        let mut book = Self::default();
        let mut count = 0;
        for (key, recipe) in recipes {
            if recipe["type"] != "minecraft:stonecutting" {
                continue;
            }
            count += 1;
            if count > 4096 {
                return Err(ItemError::Limit("stonecutting recipes"));
            }
            let input = recipe["ingredient"]
                .as_str()
                .and_then(|name| catalog.item_id(name))
                .filter(|id| id.0 != 0)
                .ok_or(ItemError::Invalid("invalid stonecutting input"))?;
            let output: ResultStack = serde_json::from_value(recipe["result"].clone())?;
            let id = catalog
                .item_id(&output.id)
                .filter(|id| id.0 != 0)
                .ok_or(ItemError::Invalid("invalid stonecutting output"))?;
            let stack = ItemStack::new(id, output.count, ValidatedPatch::default())?;
            catalog.validate_stack(&stack)?;
            book.by_input
                .entry(input)
                .or_default()
                .push((key.clone(), stack));
        }
        book.encode_packet(None);
        Ok(book)
    }

    pub fn include_workstations(&mut self, workstations: &crate::WorkstationBook) {
        self.encode_packet(Some(workstations));
    }

    fn encode_packet(&mut self, workstations: Option<&crate::WorkstationBook>) {
        // Protocol 777 Update Recipes: property sets, then the stonecutter SingleInputSet.
        self.packet.clear();
        put_varint(136, &mut self.packet);
        if let Some(workstations) = workstations {
            workstations.properties(&mut self.packet);
        } else {
            put_varint(0, &mut self.packet);
        }
        let count = self.by_input.values().map(Vec::len).sum::<usize>();
        put_varint(count as i32, &mut self.packet);
        for (input, entries) in &self.by_input {
            for (_, result) in entries {
                // Direct holder list (size + 1), minecraft:item_stack display,
                // ItemStackTemplate (item before count), empty component patch.
                for value in [
                    2,
                    input.0 as i32,
                    5,
                    result.item().0 as i32,
                    i32::from(result.count()),
                    0,
                    0,
                ] {
                    put_varint(value, &mut self.packet);
                }
            }
        }
    }

    pub fn packet(&self) -> &[u8] {
        &self.packet
    }

    pub fn recipe_ids(&self) -> impl Iterator<Item = &str> {
        self.by_input
            .values()
            .flatten()
            .map(|(key, _)| key.as_str())
    }

    pub(crate) fn name(&self, input: &Slot, selected: Option<usize>) -> Option<&str> {
        let recipes = self.by_input.get(&input.as_ref()?.item())?;
        Some(&recipes.get(selected?)?.0)
    }

    pub fn output(&self, input: &Slot, selected: Option<usize>) -> Option<&ItemStack> {
        let recipes = self.by_input.get(&input.as_ref()?.item())?;
        Some(&recipes.get(selected?)?.1)
    }
}
