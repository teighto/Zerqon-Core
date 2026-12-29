//! Java 26.3 protocol 777. The index is the minecraft:potion registry ID.
//! Each tuple is (minecraft:mob_effect registry ID, amplifier, duration in ticks).
//! The Java oracle below checks the public registries and network codecs.

const POTIONS: [&[(u8, u8, i32)]; 46] = [
    &[],                          // 0 water
    &[],                          // 1 mundane
    &[],                          // 2 thick
    &[],                          // 3 awkward
    &[(15, 0, 3600)],             // 4 night_vision
    &[(15, 0, 9600)],             // 5 long_night_vision
    &[(13, 0, 3600)],             // 6 invisibility
    &[(13, 0, 9600)],             // 7 long_invisibility
    &[(7, 0, 3600)],              // 8 leaping
    &[(7, 0, 9600)],              // 9 long_leaping
    &[(7, 1, 1800)],              // 10 strong_leaping
    &[(11, 0, 3600)],             // 11 fire_resistance
    &[(11, 0, 9600)],             // 12 long_fire_resistance
    &[(0, 0, 3600)],              // 13 swiftness
    &[(0, 0, 9600)],              // 14 long_swiftness
    &[(0, 1, 1800)],              // 15 strong_swiftness
    &[(1, 0, 1800)],              // 16 slowness
    &[(1, 0, 4800)],              // 17 long_slowness
    &[(1, 3, 400)],               // 18 strong_slowness
    &[(1, 3, 400), (10, 2, 400)], // 19 turtle_master
    &[(1, 3, 800), (10, 2, 800)], // 20 long_turtle_master
    &[(1, 5, 400), (10, 3, 400)], // 21 strong_turtle_master
    &[(12, 0, 3600)],             // 22 water_breathing
    &[(12, 0, 9600)],             // 23 long_water_breathing
    &[(5, 0, 1)],                 // 24 healing
    &[(5, 1, 1)],                 // 25 strong_healing
    &[(6, 0, 1)],                 // 26 harming
    &[(6, 1, 1)],                 // 27 strong_harming
    &[(18, 0, 900)],              // 28 poison
    &[(18, 0, 1800)],             // 29 long_poison
    &[(18, 1, 432)],              // 30 strong_poison
    &[(9, 0, 900)],               // 31 regeneration
    &[(9, 0, 1800)],              // 32 long_regeneration
    &[(9, 1, 450)],               // 33 strong_regeneration
    &[(4, 0, 3600)],              // 34 strength
    &[(4, 0, 9600)],              // 35 long_strength
    &[(4, 1, 1800)],              // 36 strong_strength
    &[(17, 0, 1800)],             // 37 weakness
    &[(17, 0, 4800)],             // 38 long_weakness
    &[(25, 0, 6000)],             // 39 luck
    &[(27, 0, 1800)],             // 40 slow_falling
    &[(27, 0, 4800)],             // 41 long_slow_falling
    &[(35, 0, 3600)],             // 42 wind_charged
    &[(36, 0, 3600)],             // 43 weaving
    &[(37, 0, 3600)],             // 44 oozing
    &[(38, 0, 3600)],             // 45 infested
];

pub(crate) fn effects(potion_id: u8) -> &'static [(u8, u8, i32)] {
    POTIONS
        .get(usize::from(potion_id))
        .copied()
        .unwrap_or_default()
}

#[cfg(test)]
#[path = "../tests/fixtures/vanilla_java.rs"]
mod vanilla_java;

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path};
    use zerqon_inventory::{
        ComponentValue, EffectDetails, ItemCatalog, ItemStack, PotionContents, PotionEffect,
        ValidatedPatch, decode_server_stack, encode_server_stack,
    };
    use zerqon_protocol::codec::get_varint;

    fn component(catalog: &ItemCatalog, contents: PotionContents) -> String {
        let id = catalog.component_id("minecraft:potion_contents").unwrap();
        let item = catalog.item_id("minecraft:potion").unwrap();
        let patch = ValidatedPatch::new(
            [(id, ComponentValue::PotionContents(contents))].into(),
            Default::default(),
            catalog,
        )
        .unwrap();
        let stack = Some(ItemStack::new(item, 1, patch).unwrap());
        let mut bytes = vec![];
        encode_server_stack(&stack, catalog, &mut bytes).unwrap();
        assert_eq!(
            decode_server_stack(&bytes, catalog, Default::default()).unwrap(),
            stack
        );
        let mut payload = bytes.as_slice();
        for value in [1, item.0, 1, 0, id.0] {
            assert_eq!(get_varint(&mut payload).unwrap(), value as i32);
        }
        payload.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn potion_table_handles_unknown_ids_and_multi_effect_potions() {
        assert!(effects(0).is_empty());
        assert!(effects(46).is_empty());
        assert!(effects(255).is_empty());
        assert_eq!(effects(21), &[(1, 5, 400), (10, 3, 400)]);
        assert_eq!(effects(30), &[(18, 1, 432)]);
    }

    #[test]
    #[ignore = "requires prepared official Minecraft 26.3 data and Java 25"]
    fn potion_table_and_rust_components_match_java_26_3() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let data = root.join(".cache/vanilla/26.3");
        let catalog = ItemCatalog::load(&data).unwrap();
        let registry: serde_json::Value = serde_json::from_slice(
            &fs::read(data.join("generated/reports/registries.json")).unwrap(),
        )
        .unwrap();
        let mut samples = (0..46)
            .map(|id| {
                component(
                    &catalog,
                    PotionContents {
                        potion: Some(id),
                        color: None,
                        effects: vec![],
                        custom_name: None,
                    },
                )
            })
            .collect::<Vec<_>>();
        for hidden in [false, true] {
            samples.push(component(
                &catalog,
                PotionContents {
                    potion: None,
                    color: Some(0x123456),
                    custom_name: Some("custom".into()),
                    effects: vec![PotionEffect {
                        id: 18,
                        details: EffectDetails {
                            amplifier: 1,
                            duration: 40,
                            ambient: false,
                            particles: true,
                            icon: false,
                            hidden: hidden.then(|| {
                                Box::new(EffectDetails {
                                    amplifier: 0,
                                    duration: 60,
                                    ambient: true,
                                    particles: false,
                                    icon: true,
                                    hidden: None,
                                })
                            }),
                        },
                    }],
                },
            ));
        }
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join("samples.txt"), samples.join("\n")).unwrap();
        let status = vanilla_java::oracle(&data, directory.path(), "PotionOracle.java")
            .args(["report.json", "samples.txt"])
            .status()
            .unwrap();
        assert!(status.success());
        let report: serde_json::Value =
            serde_json::from_slice(&fs::read(directory.path().join("report.json")).unwrap())
                .unwrap();
        let potions = &registry["minecraft:potion"]["entries"];
        assert_eq!(potions.as_object().unwrap().len(), POTIONS.len());
        let rows = report["potions"].as_array().unwrap();
        assert_eq!(rows.len(), POTIONS.len());
        let mut seen = [false; 46];
        for row in rows {
            let id = row["id"].as_u64().unwrap() as usize;
            assert!(!std::mem::replace(&mut seen[id], true));
            let name = row["key"].as_str().unwrap();
            assert_eq!(potions[name]["protocol_id"], id);
            assert_eq!(row["wire"], samples[id]);
            assert_eq!(
                row["effects"],
                serde_json::json!(effects(id as u8)),
                "{name}"
            );
        }
        let known = registry["minecraft:mob_effect"]["entries"]
            .as_object()
            .unwrap();
        assert_eq!(known.len(), 40);
        assert_eq!(report["effects"].as_object().unwrap().len(), known.len());
        for (name, entry) in known {
            assert_eq!(report["effects"][name], entry["protocol_id"]);
        }
        // The Java potion codec consumes hidden effect data, but exports only
        // the current effect when it builds the immutable component.
        assert_eq!(report["custom"], samples[46]);
        assert_eq!(report["hidden"], samples[46]);
    }
}
