//! Decides whether something that happened is what a criterion asks for.
//! What the server does not know is never fulfilled.
use super::names;
use crate::deeds::{Being, Blow};
use serde_json::Value;
use std::collections::BTreeMap;
use zerqon_blocks::State;
use zerqon_inventory::{ItemCatalog, ItemStack};
use zerqon_world::Dimension;

/// The surroundings that conditions can ask about.
pub(crate) struct Judge<'a> {
    pub items: &'a ItemCatalog,
    /// The names in a tag: the registry, such as `item`, and the tag itself.
    pub tag: &'a dyn Fn(&str, &str) -> Vec<String>,
    pub block: &'a dyn Fn([i32; 3]) -> Option<State<'a>>,
    pub biome: &'a dyn Fn([i32; 3]) -> Option<String>,
    /// The structures that have a room here.
    pub structures: &'a dyn Fn([i32; 3]) -> Vec<String>,
    pub dimension: Dimension,
    pub player: [f64; 3],
    /// The armor and the hands of the player: `feet`, `mainhand` and so on.
    pub gear: &'a BTreeMap<&'static str, ItemStack>,
}

/// Whom or what a condition is about.
#[derive(Clone, Copy, Default)]
pub(crate) struct Subject<'a> {
    /// Without it the player is meant.
    pub being: Option<&'a Being>,
    /// Where it happened, for conditions about a place.
    pub at: Option<[i32; 3]>,
    pub tool: Option<&'a ItemStack>,
}

/// The damage types behind the tags that criteria use.
const PROJECTILES: [&str; 9] = [
    "minecraft:arrow",
    "minecraft:trident",
    "minecraft:mob_projectile",
    "minecraft:fireball",
    "minecraft:unattributed_fireball",
    "minecraft:wither_skull",
    "minecraft:thrown",
    "minecraft:wind_charge",
    "minecraft:spit",
];

fn short(kind: &str) -> &str {
    kind.trim_start_matches("minecraft:")
}

pub(crate) fn within(range: &Value, value: f64) -> bool {
    if range.is_null() {
        return true;
    }
    if let Some(exact) = range.as_f64() {
        return value == exact;
    }
    range["min"].as_f64().is_none_or(|min| value >= min)
        && range["max"].as_f64().is_none_or(|max| value <= max)
}

/// How far two points are apart: `x`, `y`, `z`, `horizontal` and `absolute`.
pub(crate) fn distance(wanted: &Value, from: [f64; 3], to: [f64; 3]) -> bool {
    let [x, y, z] = std::array::from_fn(|axis| (to[axis] - from[axis]).abs());
    within(&wanted["x"], x)
        && within(&wanted["y"], y)
        && within(&wanted["z"], z)
        && within(&wanted["horizontal"], x.hypot(z))
        && within(&wanted["absolute"], (x * x + y * y + z * z).sqrt())
}

impl Judge<'_> {
    fn among(&self, wanted: &Value, registry: &str, name: &str) -> bool {
        names(wanted, &|tag| (self.tag)(registry, tag))
            .iter()
            .any(|known| known == name)
    }

    pub(crate) fn item(&self, wanted: &Value, stack: Option<&ItemStack>) -> bool {
        let Some(fields) = wanted.as_object() else {
            return wanted.is_null();
        };
        let Some(stack) = stack else {
            return false;
        };
        let Ok(item) = self.items.item(stack.item()) else {
            return false;
        };
        fields.iter().all(|(key, value)| match key.as_str() {
            "items" => self.among(value, "item", &item.key),
            "count" => within(value, f64::from(stack.count())),
            "components" => value.as_object().is_some_and(|wanted| {
                wanted.iter().all(|(name, value)| {
                    let found = self.items.effective_component(stack, &super::named(name));
                    found.ok().flatten().as_ref() == Some(value)
                })
            }),
            "predicates" => value.as_object().is_some_and(|wanted| {
                wanted.iter().all(|(name, value)| match short(name) {
                    "enchantments" | "stored_enchantments" => value
                        .as_array()
                        .is_some_and(|list| list.iter().all(|one| self.enchanted(one, stack))),
                    _ => value.as_object().is_some_and(|value| {
                        let name = super::named(name);
                        let found = self.items.effective_component(stack, &name);
                        value.is_empty() && matches!(found, Ok(Some(_)))
                    }),
                })
            }),
            _ => false,
        })
    }

    fn enchanted(&self, wanted: &Value, stack: &ItemStack) -> bool {
        let chosen = names(&wanted["enchantments"], &|tag| {
            (self.tag)("enchantment", tag)
        });
        let any = wanted["enchantments"].is_null();
        stack.patch().added().values().any(|value| match value {
            zerqon_inventory::ComponentValue::Enchantments(levels) => {
                levels.iter().any(|(name, level)| {
                    (any || chosen.contains(name)) && within(&wanted["levels"], f64::from(*level))
                })
            }
            _ => false,
        })
    }

    /// A condition, a list of conditions that all have to hold, or nothing.
    pub(crate) fn holds(&self, condition: &Value, about: Subject<'_>) -> bool {
        if condition.is_null() {
            return true;
        }
        if let Some(list) = condition.as_array() {
            return list.iter().all(|one| self.holds(one, about));
        }
        let Some(kind) = condition["type"].as_str() else {
            // An old form: the predicate of the entity itself.
            return self.entity(condition, about);
        };
        let terms = condition["terms"].as_array().map_or(&[][..], Vec::as_slice);
        match short(kind) {
            "all_of" => terms.iter().all(|one| self.holds(one, about)),
            "any_of" => terms.iter().any(|one| self.holds(one, about)),
            "inverted" => !self.holds(&condition["term"], about),
            "entity_properties" => {
                condition["entity"] == "this" && self.entity(&condition["predicate"], about)
            }
            "match_tool" => self.item(&condition["predicate"], about.tool),
            "match_block" => about
                .at
                .and_then(self.block)
                .is_some_and(|block| self.fits(condition, block)),
            "location_check" => {
                let Some(at) = about.at else {
                    return false;
                };
                let step = |name: &str| condition[name].as_i64().unwrap_or(0) as i32;
                let offset = [step("offsetX"), step("offsetY"), step("offsetZ")];
                let at: [i32; 3] =
                    std::array::from_fn(|axis| at[axis].saturating_add(offset[axis]));
                self.place(&condition["predicate"], at.map(f64::from), at)
            }
            _ => false,
        }
    }

    fn fits(&self, wanted: &Value, block: State<'_>) -> bool {
        let named =
            wanted["blocks"].is_null() || self.among(&wanted["blocks"], "block", block.key());
        named
            && wanted["state"].as_object().is_none_or(|state| {
                state.iter().all(|(name, value)| {
                    let found = block.property(name);
                    match value.as_str() {
                        Some(value) => found == Some(value),
                        None => found
                            .and_then(|found| found.parse::<f64>().ok())
                            .is_some_and(|found| {
                                let side = |name: &str| {
                                    value[name]
                                        .as_str()
                                        .and_then(|side| side.parse::<f64>().ok())
                                };
                                side("min").is_none_or(|min| found >= min)
                                    && side("max").is_none_or(|max| found <= max)
                            }),
                    }
                })
            })
    }

    pub(crate) fn place(&self, wanted: &Value, exact: [f64; 3], at: [i32; 3]) -> bool {
        let Some(fields) = wanted.as_object() else {
            return wanted.is_null();
        };
        fields.iter().all(|(key, value)| match key.as_str() {
            "position" => ["x", "y", "z"]
                .iter()
                .zip(exact)
                .all(|(axis, place)| within(&value[*axis], place)),
            "dimension" => {
                value.as_str().map(super::named).as_deref() == Some(self.dimension.key())
            }
            "biomes" => {
                (self.biome)(at).is_some_and(|biome| self.among(value, "worldgen/biome", &biome))
            }
            "structures" => {
                let mut here = (self.structures)(at).into_iter();
                here.any(|name| self.among(value, "worldgen/structure", &name))
            }
            "block" => (self.block)(at).is_some_and(|block| self.fits(value, block)),
            // Smoke rises from a campfire up to five blocks below.
            "smokey" => {
                let smoked = (1..=5).any(|down| {
                    let below = (self.block)([at[0], at[1] - down, at[2]]);
                    below.is_some_and(|block| {
                        block.key().ends_with("campfire") && block.property("lit") == Some("true")
                    })
                });
                value.as_bool() == Some(smoked)
            }
            _ => false,
        })
    }

    fn entity(&self, wanted: &Value, about: Subject<'_>) -> bool {
        let Some(fields) = wanted.as_object() else {
            return wanted.is_null();
        };
        let at = about.being.map_or(self.player, |being| being.at);
        let floor = at.map(|axis| axis.floor() as i32);
        fields.iter().all(|(key, value)| match short(key) {
            "entity_type" => {
                let kind = about.being.map_or("minecraft:player", |being| &being.kind);
                self.among(value, "entity_type", kind)
            }
            "location" => self.place(value, at, floor),
            "stepping_on" => {
                let below = [at[0], at[1] - 0.2, at[2]].map(|axis| axis.floor() as i32);
                self.place(value, below.map(f64::from), below)
            }
            "distance" => distance(value, self.player, at),
            "flags" => value.as_object().is_some_and(|flags| {
                flags.iter().all(|(flag, wanted)| match flag.as_str() {
                    "is_baby" => {
                        let baby = about.being.is_some_and(|being| being.baby);
                        wanted.as_bool() == Some(baby)
                    }
                    _ => false,
                })
            }),
            "components" => value.as_object().is_some_and(|parts| {
                let variant = about.being.and_then(|being| being.variant.as_ref());
                parts.iter().all(|(name, wanted)| {
                    variant.is_some_and(|(known, value)| {
                        super::named(name) == *known && wanted.as_str() == Some(value)
                    })
                })
            }),
            "equipment"
                if about
                    .being
                    .is_none_or(|being| being.kind == "minecraft:player") =>
            {
                value.as_object().is_some_and(|slots| {
                    slots
                        .iter()
                        .all(|(slot, wanted)| self.item(wanted, self.gear.get(slot.as_str())))
                })
            }
            _ => false,
        })
    }

    pub(crate) fn blow(&self, wanted: &Value, blow: &Blow) -> bool {
        let Some(fields) = wanted.as_object() else {
            return wanted.is_null();
        };
        let being = |wanted: &Value, being: &Option<Being>| {
            being.as_ref().is_some_and(|being| {
                let about = Subject {
                    being: Some(being),
                    ..Subject::default()
                };
                self.entity(wanted, about)
            })
        };
        fields.iter().all(|(key, value)| match key.as_str() {
            "type" => self.blow(value, blow),
            "tags" => value.as_array().is_some_and(|tags| {
                tags.iter().all(|tag| {
                    let inside = match tag["id"].as_str().map(|id| id.trim_start_matches('#')) {
                        Some("minecraft:is_projectile") => {
                            PROJECTILES.contains(&blow.cause.as_str())
                        }
                        Some("minecraft:mace_smash") => blow.cause == "minecraft:mace_smash",
                        _ => return false,
                    };
                    tag["expected"].as_bool().unwrap_or(true) == inside
                })
            }),
            "direct_entity" => being(value, &blow.direct),
            "source_entity" => being(value, &blow.source),
            "dealt" => within(value, f64::from(blow.dealt)),
            "taken" => within(value, f64::from(blow.taken)),
            "blocked" => value.as_bool() == Some(blow.blocked),
            _ => false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use zerqon_inventory::{ItemDef, ItemId};

    fn with_judge(work: impl FnOnce(&Judge<'_>, ItemStack)) {
        let stick = ItemDef {
            id: ItemId(1),
            key: "minecraft:stick".into(),
            max_stack: 64,
            max_damage: None,
        };
        let items = ItemCatalog::from_definitions(vec![stick], Vec::new()).unwrap();
        let stack = ItemStack::new(ItemId(1), 3, Default::default()).unwrap();
        let gear = BTreeMap::from([("mainhand", stack.clone())]);
        let judge = Judge {
            items: &items,
            tag: &|registry, name| match (registry, name) {
                ("item", "minecraft:sticks") => vec!["minecraft:stick".to_owned()],
                _ => Vec::new(),
            },
            block: &|_| None,
            biome: &|at| (at[0] < 100).then(|| "minecraft:plains".to_owned()),
            structures: &|at| match at[1] {
                0 => vec!["minecraft:stronghold".to_owned()],
                _ => Vec::new(),
            },
            dimension: Dimension::Overworld,
            player: [0.5, 64.0, 0.5],
            gear: &gear,
        };
        work(&judge, stack);
    }

    #[test]
    fn a_place_can_be_inside_of_a_structure() {
        with_judge(|judge, _| {
            let wanted = json!({"structures": "minecraft:stronghold"});
            let inside = |at: [i32; 3]| judge.place(&wanted, at.map(f64::from), at);
            assert!(inside([5, 0, 5]) && !inside([5, 1, 5]));
            let other = json!({"structures": "minecraft:fortress"});
            assert!(!judge.place(&other, [5.0, 0.0, 5.0], [5, 0, 5]));
        });
    }

    #[test]
    fn items_are_told_by_name_tag_and_count() {
        with_judge(|judge, stack| {
            let fits = |wanted: Value| judge.item(&wanted, Some(&stack));
            assert!(fits(json!({"items": "minecraft:stick"})));
            assert!(fits(
                json!({"items": "#minecraft:sticks", "count": {"min": 3}})
            ));
            assert!(fits(json!({"items": ["minecraft:stone", "stick"]})));
            assert!(!fits(json!({"items": "minecraft:stone"})));
            assert!(!fits(json!({"count": {"max": 2}})));
            assert!(!fits(json!({"unknown": 1})));
            assert!(judge.item(&Value::Null, None));
            assert!(!judge.item(&json!({}), None));
        });
    }

    #[test]
    fn entities_and_places_are_told_apart() {
        with_judge(|judge, _| {
            let pig = Being {
                kind: "minecraft:pig".into(),
                baby: true,
                variant: Some(("minecraft:pig/variant", "minecraft:cold".into())),
                at: [0.5, 64.0, 31.5],
            };
            let holds = |predicate: Value, being: Option<&Being>| {
                let condition = json!({
                    "type": "minecraft:entity_properties", "entity": "this",
                    "predicate": predicate
                });
                let about = Subject {
                    being,
                    ..Subject::default()
                };
                judge.holds(&condition, about)
            };
            assert!(holds(
                json!({"minecraft:entity_type": "minecraft:pig"}),
                Some(&pig)
            ));
            assert!(holds(
                json!({"minecraft:entity_type": "minecraft:player"}),
                None
            ));
            assert!(holds(
                json!({"minecraft:flags": {"is_baby": true}}),
                Some(&pig)
            ));
            assert!(!holds(
                json!({"minecraft:flags": {"is_baby": false}}),
                Some(&pig)
            ));
            let cold = json!({"minecraft:components": {"minecraft:pig/variant": "minecraft:cold"}});
            assert!(holds(cold.clone(), Some(&pig)) && !holds(cold, None));
            let far = json!({"minecraft:distance": {"horizontal": {"min": 30.0}}});
            assert!(holds(far.clone(), Some(&pig)) && !holds(far, None));
            let plains = json!({"minecraft:location": {"biomes": "minecraft:plains"}});
            assert!(holds(plains, None));
            let high = json!({"minecraft:location": {"position": {"y": {"min": 319.0}}}});
            assert!(!holds(high, None));
            let armed = json!({"minecraft:equipment": {"mainhand": {"items": "minecraft:stick"}}});
            assert!(holds(armed, None));
            // What the server does not know is never true.
            assert!(!holds(json!({"minecraft:vehicle": {}}), None));
        });
    }

    #[test]
    fn blows_are_told_by_their_kind() {
        with_judge(|judge, _| {
            let arrow = Blow {
                cause: "minecraft:arrow".into(),
                direct: Some(Being {
                    kind: "minecraft:arrow".into(),
                    ..Being::default()
                }),
                dealt: 7.0,
                blocked: true,
                ..Blow::default()
            };
            let shot = json!({
                "type": {
                    "direct_entity": {"minecraft:entity_type": "minecraft:arrow"},
                    "tags": [{"expected": true, "id": "#minecraft:is_projectile"}],
                },
                "blocked": true,
            });
            assert!(judge.blow(&shot, &arrow));
            assert!(!judge.blow(&shot, &Blow::default()));
            assert!(!judge.blow(&json!({"dealt": {"min": 100.0}}), &arrow));
        });
    }
}
