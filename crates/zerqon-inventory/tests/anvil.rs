use std::path::Path;
use zerqon_inventory::*;

#[test]
#[ignore = "requires the prepared 26.3 registry"]
fn anvil_components_match_official_codec() {
    let catalog = ItemCatalog::load(Path::new("../../.cache/vanilla/26.3")).unwrap();
    let fixtures: serde_json::Value =
        serde_json::from_str(include_str!("anvil_fixtures.json")).unwrap();
    for case in fixtures["fixtures"].as_array().unwrap() {
        let wire: Vec<_> = case["body_hex"]
            .as_str()
            .unwrap()
            .as_bytes()
            .chunks_exact(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect();
        if case["kind"] == "server_stack" {
            let item = decode_server_stack(&wire, &catalog, DecodeLimits::default()).unwrap();
            let mut out = vec![];
            encode_server_stack(&item, &catalog, &mut out).unwrap();
            assert_eq!(out, wire);
        } else {
            let request = decode_creative_slot(&wire, &catalog, DecodeLimits::default()).unwrap();
            assert_eq!(encode_creative_slot_body(&request, &catalog).unwrap(), wire);
        }
    }
}

use std::collections::BTreeMap;

fn registry(count: usize) -> Vec<CustomEnchantment> {
    (0..count)
        .map(|i| {
            serde_json::from_value(serde_json::json!({
                "id":format!("example:gem_{i}"),
                "supported-items":["minecraft:diamond_sword"]
            }))
            .unwrap()
        })
        .collect()
}

fn catalog(count: usize) -> ItemCatalog {
    let mut catalog = ItemCatalog::from_definitions(
        vec![
            ItemDef {
                id: ItemId(1),
                key: "minecraft:diamond_sword".into(),
                max_stack: 1,
                max_damage: Some(100),
            },
            ItemDef {
                id: ItemId(2),
                key: "minecraft:enchanted_book".into(),
                max_stack: 1,
                max_damage: None,
            },
            ItemDef {
                id: ItemId(3),
                key: "minecraft:stone".into(),
                max_stack: 64,
                max_damage: None,
            },
        ],
        [
            "damage",
            "repair_cost",
            "custom_name",
            "stored_enchantments",
            "enchantments",
            "custom_data",
            "item_model",
            "max_stack_size",
            "lore",
        ]
        .iter()
        .enumerate()
        .map(|(i, k)| ComponentDef {
            id: ComponentId(i as u32),
            key: format!("minecraft:{k}"),
        })
        .collect(),
    )
    .unwrap();
    catalog
        .register_custom_enchantments(&registry(count))
        .unwrap();
    catalog
}

fn item(c: &ItemCatalog, id: u32, values: Vec<ComponentValue>) -> Slot {
    let patch = ValidatedPatch::new(
        values
            .into_iter()
            .map(|v| (c.component_id(v.key()).unwrap(), v))
            .collect(),
        Default::default(),
        c,
    )
    .unwrap();
    Some(ItemStack::new(ItemId(id), 1, patch).unwrap())
}

fn enchantments(count: usize, level: u8) -> BTreeMap<String, u8> {
    (0..count)
        .map(|i| (format!("example:gem_{i}"), level))
        .collect()
}

fn inputs(c: &ItemCatalog, count: usize) -> [Slot; 2] {
    [
        item(
            c,
            1,
            vec![ComponentValue::CustomData(vec![
                10, 3, 0, 1, b'x', 0, 0, 0, 7, 0,
            ])],
        ),
        item(
            c,
            2,
            vec![ComponentValue::StoredEnchantments(enchantments(count, 1))],
        ),
    ]
}

fn click(inv: &PlayerInventory, slot: i16, mode: ClickMode) -> ClickRequest {
    ClickRequest {
        container_id: 1,
        state_id: i32::from(inv.state_id()),
        slot,
        button: 0,
        mode,
        changed_slots: vec![],
        carried: HashedStack::Empty,
    }
}

fn menu<'a>(slots: &'a mut [Slot; 2], view: &'a mut MenuViewState) -> MenuSlots<'a> {
    MenuSlots {
        contents: slots,
        view,
        layout: MenuLayout::Anvil,
    }
}

#[test]
fn book_level_charge_is_independent_of_display_and_taking_result_is_atomic() {
    let c = catalog(256);
    for count in [10, 25, 39, 40, 50, 100, 150, 256] {
        let mut slots = inputs(&c, count);
        let offer = prepare_anvil(&c, &slots, None, &AnvilSettings::default(), false)
            .unwrap()
            .unwrap();
        assert_eq!(offer.cost, count as u32);
        assert_eq!(offer.display_cost(), count.min(39) as i16);
        assert_eq!(
            offer.output.patch().added()[&ComponentId(4)],
            ComponentValue::Enchantments(enchantments(count, 1))
        );
        assert_eq!(
            offer.output.patch().added()[&ComponentId(5)],
            ComponentValue::CustomData(vec![10, 3, 0, 1, b'x', 0, 0, 0, 7, 0])
        );
        let mut inv = PlayerInventory::new();
        let mut view = MenuViewState::default();
        let request = click(&inv, 2, ClickMode::QuickMove);
        let before = (inv.clone(), slots.clone(), view.clone());
        assert!(
            inv.click_anvil(
                menu(&mut slots, &mut view),
                &c,
                &request,
                InventoryPolicy::default(),
                Some(&offer),
                count as u32 - 1
            )
            .is_err()
        );
        assert_eq!(before, (inv.clone(), slots.clone(), view.clone()));
        let (_, spent) = inv
            .click_anvil(
                menu(&mut slots, &mut view),
                &c,
                &request,
                InventoryPolicy::default(),
                Some(&offer),
                count as u32,
            )
            .unwrap();
        assert_eq!(spent, count as u32);
        assert_eq!(slots, [None, None]);
        assert_eq!(inv.slots()[44].as_ref(), Some(&offer.output));
        assert!(
            inv.click_anvil(
                menu(&mut slots, &mut view),
                &c,
                &request,
                InventoryPolicy::default(),
                Some(&offer),
                5000
            )
            .is_err()
        );
        assert_eq!(inv.slots().iter().flatten().count(), 1);
        let mut wire = vec![];
        encode_server_stack(&inv.slots()[44], &c, &mut wire).unwrap();
        assert_eq!(
            decode_server_stack(&wire, &c, DecodeLimits::default()).unwrap(),
            inv.slots()[44]
        );
    }
}

#[test]
fn plugin_cancel_reprice_and_stale_offer() {
    let c = catalog(100);
    let mut slots = inputs(&c, 100);
    let mut inv = PlayerInventory::new();
    let mut view = MenuViewState::default();
    let mut offer = prepare_anvil(&c, &slots, None, &AnvilSettings::default(), false)
        .unwrap()
        .unwrap();
    let request = click(&inv, 2, ClickMode::Pickup);
    assert!(
        inv.click_anvil(
            menu(&mut slots, &mut view),
            &c,
            &request,
            InventoryPolicy::default(),
            None,
            100
        )
        .is_err()
    );
    slots[1] = None;
    assert!(
        inv.click_anvil(
            menu(&mut slots, &mut view),
            &c,
            &request,
            InventoryPolicy::default(),
            Some(&offer),
            100
        )
        .is_err()
    );
    assert_eq!(inv, PlayerInventory::new());
    slots = inputs(&c, 100);
    offer.cost = 3;
    let (_, spent) = inv
        .click_anvil(
            menu(&mut slots, &mut view),
            &c,
            &request,
            InventoryPolicy::default(),
            Some(&offer),
            3,
        )
        .unwrap();
    assert_eq!(spent, 3);
    assert_eq!(inv.cursor().as_ref(), Some(&offer.output));
}

#[test]
fn creative_ignores_level_charge_and_survival_limit_but_keeps_registry_validation() {
    let c = catalog(50);
    let mut slots = inputs(&c, 50);
    let settings = AnvilSettings {
        remove_too_expensive_limit: false,
        ..Default::default()
    };
    assert!(
        prepare_anvil(&c, &slots, None, &settings, false)
            .unwrap()
            .is_none()
    );
    let offer = prepare_anvil(&c, &slots, None, &settings, true)
        .unwrap()
        .unwrap();
    let mut inv = PlayerInventory::new();
    let mut view = MenuViewState::default();
    let request = click(&inv, 2, ClickMode::Pickup);
    let (_, spent) = inv
        .click_anvil(
            menu(&mut slots, &mut view),
            &c,
            &request,
            InventoryPolicy {
                creative: true,
                ..Default::default()
            },
            Some(&offer),
            0,
        )
        .unwrap();
    assert_eq!(spent, 0);
    assert_eq!(inv.cursor().as_ref(), Some(&offer.output));
}

#[test]
#[ignore = "requires Java 25 and the locally prepared 26.3 server bundle"]
fn custom_entry_decodes_with_official_network_registry_codec() {
    fn jars(path: &Path, result: &mut Vec<std::path::PathBuf>) {
        for entry in path.read_dir().unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                jars(&path, result)
            } else if path.extension().is_some_and(|s| s == "jar") {
                result.push(path);
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let data = root.join("../../.cache/vanilla/26.3");
    let mut cp = vec![data.join("versions/26.3/server-26.3.jar")];
    jars(&data.join("libraries"), &mut cp);
    let mut def = registry(1).remove(0);
    def.description = Some("Свет 💎".into());
    def.anvil_cost = 6;
    def.incompatible.push("minecraft:sharpness".into());
    let mut nbt = vec![];
    def.write_network_nbt(&mut nbt).unwrap();
    let hex: String = nbt.iter().map(|b| format!("{b:02x}")).collect();
    let dir = tempfile::tempdir().unwrap();
    let result = std::process::Command::new("java")
        .current_dir(dir.path())
        .arg("--class-path")
        .arg(std::env::join_paths(cp).unwrap())
        .arg(root.join("tests/AnvilRegistryOracle.java"))
        .arg(hex)
        .status()
        .unwrap();
    assert!(result.success());
}

#[test]
fn material_repair_charges_used_items_only_and_preserves_surplus() {
    // Use a real prepared registry by format, independent of external bundles.
    let directory = tempfile::tempdir().unwrap();
    let reports = directory.path().join("generated/reports");
    let items = reports.join("minecraft/components/item");
    std::fs::create_dir_all(&items).unwrap();
    std::fs::write(
        directory.path().join("prepared.json"),
        r#"{"version":"26.3","protocol":777}"#,
    )
    .unwrap();
    std::fs::write(reports.join("registries.json"),r#"{
        "minecraft:item":{"entries":{"minecraft:diamond_sword":{"protocol_id":1},"minecraft:diamond":{"protocol_id":2}}},
        "minecraft:data_component_type":{"entries":{"minecraft:damage":{"protocol_id":0},"minecraft:repair_cost":{"protocol_id":1},
        "minecraft:max_stack_size":{"protocol_id":2},"minecraft:max_damage":{"protocol_id":3}}}}"#).unwrap();
    std::fs::write(items.join("diamond_sword.json"),r##"{"components":{"minecraft:max_stack_size":1,"minecraft:max_damage":100,"minecraft:repairable":{"items":"#minecraft:diamond_tool_materials"}}}"##).unwrap();
    std::fs::write(
        items.join("diamond.json"),
        r#"{"components":{"minecraft:max_stack_size":64}}"#,
    )
    .unwrap();
    std::fs::write(
        directory.path().join("registries-sync.json"),
        r#"{"registries":[{"name":"minecraft:enchantment","entries":[]}]}"#,
    )
    .unwrap();
    std::fs::write(directory.path().join("tags-sync.json"),r#"{"registries":[{"name":"minecraft:item","tags":[{"name":"minecraft:diamond_tool_materials","ids":[2]}]}]}"#).unwrap();
    let c = ItemCatalog::load(directory.path()).unwrap();
    let mut slots = [
        item(
            &c,
            1,
            vec![ComponentValue::Damage(51), ComponentValue::RepairCost(7)],
        ),
        Some(ItemStack::new(ItemId(2), 9, ValidatedPatch::default()).unwrap()),
    ];
    let cfg = AnvilSettings {
        prior_work_penalty: true,
        ..Default::default()
    };
    let offer = prepare_anvil(&c, &slots, None, &cfg, false)
        .unwrap()
        .unwrap();
    assert_eq!(offer.cost, 10);
    assert_eq!(
        offer.output.patch().added()[&ComponentId(0)],
        ComponentValue::Damage(0)
    );
    assert_eq!(
        offer.output.patch().added()[&ComponentId(1)],
        ComponentValue::RepairCost(15)
    );
    let mut inv = PlayerInventory::new();
    let mut view = MenuViewState::default();
    let request = click(&inv, 2, ClickMode::Pickup);
    let (_, spent) = inv
        .click_anvil(
            menu(&mut slots, &mut view),
            &c,
            &request,
            InventoryPolicy::default(),
            Some(&offer),
            10,
        )
        .unwrap();
    assert_eq!(spent, 10);
    assert_eq!(slots[1].as_ref().unwrap().count(), 6);
    assert!(slots[0].is_none());
}

#[test]
fn item_repair_combines_durability_bonus_and_equal_enchantments() {
    let c = catalog(1);
    let slots = [
        item(
            &c,
            1,
            vec![
                ComponentValue::Damage(80),
                ComponentValue::Enchantments(enchantments(1, 2)),
            ],
        ),
        item(
            &c,
            1,
            vec![
                ComponentValue::Damage(78),
                ComponentValue::Enchantments(enchantments(1, 2)),
            ],
        ),
    ];
    let offer = prepare_anvil(&c, &slots, Some("Клинок"), &AnvilSettings::default(), false)
        .unwrap()
        .unwrap();
    assert_eq!(offer.cost, 6);
    assert_eq!(
        offer.output.patch().added()[&ComponentId(0)],
        ComponentValue::Damage(46)
    );
    assert_eq!(
        offer.output.patch().added()[&ComponentId(2)],
        ComponentValue::CustomName("Клинок".into())
    );
    assert_eq!(
        offer.output.patch().added()[&ComponentId(4)],
        ComponentValue::Enchantments(enchantments(1, 3))
    );
}

#[test]
fn repair_with_maxed_matching_enchantments_still_restores_durability() {
    let c = catalog(1);
    let sword = item(
        &c,
        1,
        vec![
            ComponentValue::Damage(90),
            ComponentValue::Enchantments(enchantments(1, 255)),
        ],
    );
    let slots = [sword.clone(), sword];
    let offer = prepare_anvil(&c, &slots, None, &AnvilSettings::default(), false)
        .unwrap()
        .unwrap();
    assert_eq!(
        offer.output.patch().added()[&ComponentId(0)],
        ComponentValue::Damage(68)
    );
    assert_eq!(
        offer.output.patch().added()[&ComponentId(4)],
        ComponentValue::Enchantments(enchantments(1, 255))
    );
}

#[test]
fn configurations_limit_cost_count_level_custom_data_and_custom_rules() {
    let c = catalog(10);
    let slots = inputs(&c, 10);
    let defaults = AnvilSettings::default();
    for settings in [
        AnvilSettings {
            allow_custom_enchantments: false,
            ..defaults.clone()
        },
        AnvilSettings {
            max_repair_cost: 9,
            ..defaults.clone()
        },
        AnvilSettings {
            max_enchantment_level: 0,
            ..defaults.clone()
        },
        AnvilSettings {
            max_enchantments_per_item: 9,
            ..defaults.clone()
        },
    ] {
        assert!(
            prepare_anvil(&c, &slots, None, &settings, false)
                .unwrap()
                .is_none()
        );
    }
    let settings = AnvilSettings {
        max_repair_cost: 10,
        max_enchantments_per_item: 10,
        preserve_custom_data: false,
        ..defaults.clone()
    };
    let output = prepare_anvil(&c, &slots, None, &settings, false)
        .unwrap()
        .unwrap()
        .output;
    assert!(!output.patch().added().contains_key(&ComponentId(5)));
    let books = [
        item(
            &c,
            2,
            vec![ComponentValue::StoredEnchantments(enchantments(1, 1))],
        ),
        item(
            &c,
            2,
            vec![ComponentValue::StoredEnchantments(enchantments(1, 4))],
        ),
    ];
    let settings = AnvilSettings {
        max_enchantment_level: 2,
        ..defaults
    };
    let output = prepare_anvil(&c, &books, None, &settings, false)
        .unwrap()
        .unwrap()
        .output;
    assert_eq!(
        output.patch().added()[&ComponentId(3)],
        ComponentValue::StoredEnchantments(enchantments(1, 2))
    );
}

#[test]
fn one_sided_conflicts_apply_both_ways_and_can_be_overridden() {
    let mut c = catalog(0);
    let mut custom = registry(2);
    custom[1].incompatible = vec![custom[0].id.clone()];
    c.register_custom_enchantments(&custom).unwrap();
    for (a, b) in [(0, 1), (1, 0)] {
        let slots = [
            item(
                &c,
                1,
                vec![ComponentValue::Enchantments(BTreeMap::from([(
                    custom[a].id.clone(),
                    1,
                )]))],
            ),
            item(
                &c,
                2,
                vec![ComponentValue::StoredEnchantments(BTreeMap::from([(
                    custom[b].id.clone(),
                    1,
                )]))],
            ),
        ];
        assert!(
            prepare_anvil(&c, &slots, None, &AnvilSettings::default(), false)
                .unwrap()
                .is_none()
        );
        let cfg = AnvilSettings {
            allow_incompatible_enchantments: true,
            ..Default::default()
        };
        let result = prepare_anvil(&c, &slots, None, &cfg, false)
            .unwrap()
            .unwrap();
        assert_eq!(
            result.output.patch().added()[&ComponentId(4)],
            ComponentValue::Enchantments(enchantments(2, 1))
        );
    }
}

#[test]
fn rename_rejects_noops_and_long_utf16_and_does_not_increase_prior_work() {
    let c = catalog(0);
    let slots = [
        item(
            &c,
            1,
            vec![
                ComponentValue::CustomName("Клинок".into()),
                ComponentValue::RepairCost(63),
            ],
        ),
        None,
    ];
    let cfg = AnvilSettings::default();
    for name in [
        None,
        Some("Клинок"),
        Some("§e"),
        Some("\n"),
        Some("💎".repeat(26).as_str()),
    ] {
        assert!(
            prepare_anvil(&c, &slots, name, &cfg, false)
                .unwrap()
                .is_none()
        );
    }
    let offer = prepare_anvil(&c, &slots, Some(""), &cfg, false)
        .unwrap()
        .unwrap();
    assert_eq!(offer.cost, 1);
    assert!(!offer.output.patch().added().contains_key(&ComponentId(2)));
    assert_eq!(
        offer.output.patch().added()[&ComponentId(1)],
        ComponentValue::RepairCost(63)
    );
    let cfg = AnvilSettings {
        prior_work_penalty: true,
        remove_too_expensive_limit: false,
        ..cfg
    };
    let offer = prepare_anvil(&c, &slots, Some("💎".repeat(25).as_str()), &cfg, false)
        .unwrap()
        .unwrap();
    assert_eq!(offer.cost, 39);
}

#[test]
fn full_inventory_partial_shift_malformed_predictions_and_stale_renames_roll_back() {
    let c = catalog(0);
    let mut inv = PlayerInventory::new();
    let stack = ItemStack::new(ItemId(3), 64, ValidatedPatch::default()).unwrap();
    for i in 9..45 {
        inv.set_slot(&c, i, Some(stack.clone())).unwrap()
    }
    let mut slots = [Some(stack), None];
    let mut view = MenuViewState::default();
    let offer = prepare_anvil(&c, &slots, Some("Stone"), &AnvilSettings::default(), false)
        .unwrap()
        .unwrap();
    inv.set_slot(&c, 44, Some(offer.output.with_count(63).unwrap()))
        .unwrap();
    let old_click = click(&inv, 2, ClickMode::Pickup);
    inv.advance_state_id();
    let mut predicted = click(&inv, 2, ClickMode::Pickup);
    predicted.changed_slots.push((39, HashedStack::Empty));
    let before = (inv.clone(), slots.clone(), view.clone());
    for req in [
        old_click,
        predicted,
        click(&inv, 2, ClickMode::QuickMove),
        click(&inv, 2, ClickMode::Swap),
        click(&inv, 2, ClickMode::Throw),
    ] {
        assert!(
            inv.click_anvil(
                menu(&mut slots, &mut view),
                &c,
                &req,
                InventoryPolicy::default(),
                Some(&offer),
                1
            )
            .is_err()
        );
        assert_eq!(before, (inv.clone(), slots.clone(), view.clone()));
    }
}

#[test]
fn shift_inputs_and_close_return_real_stacks_once() {
    let c = catalog(25);
    let originals = inputs(&c, 25);
    let mut slots = [None, None];
    let mut inv = PlayerInventory::new();
    let mut view = MenuViewState::default();
    for (i, input) in originals.iter().enumerate() {
        inv.set_slot(&c, 36 + i as i16, input.clone()).unwrap();
        let request = click(&inv, 30 + i as i16, ClickMode::QuickMove);
        let (_, spent) = inv
            .click_anvil(
                menu(&mut slots, &mut view),
                &c,
                &request,
                InventoryPolicy::default(),
                None,
                0,
            )
            .unwrap();
        assert_eq!(spent, 0);
    }
    assert_eq!(slots, originals);
    assert_eq!(inv.slots().iter().flatten().count(), 0);
    let effects = inv
        .close_menu(
            &mut slots,
            &mut view,
            MenuLayout::Anvil,
            &c,
            InventoryPolicy::default(),
        )
        .unwrap();
    assert!(effects.drops.is_empty());
    assert_eq!(inv.slots()[36..38], originals);
    assert_eq!(slots, [None, None]);
}

#[test]
fn custom_registry_rejects_duplicates_and_unknown_items_atomically() {
    let mut c = catalog(0);
    for kind in 0..5 {
        let mut defs = registry(2);
        match kind {
            0 => defs[1].id = defs[0].id.clone(),
            1 => defs[1].supported_items = vec!["example:absent".into()],
            2 => defs[1].incompatible = vec!["example:absent".into()],
            3 => defs[1].id = "minecraft:sharpness".into(),
            _ => defs[1].max_level = 0,
        }
        assert!(c.register_custom_enchantments(&defs).is_err());
        assert_eq!(c.enchantment_id("example:gem_0"), None);
    }
}

#[test]
fn duplicate_unknown_zero_oversized_and_truncated_wire_values_fail_closed() {
    let c = catalog(1);
    for bytes in [
        vec![1, 1, 1, 0, 4, 2, 0, 1, 0, 1],
        vec![1, 1, 1, 0, 4, 1, 1, 1],
        vec![1, 1, 1, 0, 4, 1, 0, 0],
        vec![1, 1, 1, 0, 4, 1, 0, 128, 2],
        vec![1, 1, 1, 0, 4, 129, 8],
        vec![1, 1, 1, 0, 5, 10, 9, 0, 1, b'x', 1, 255, 255, 255, 255, 0],
        vec![1, 1, 1, 0, 5, 10, 1, 0, 0, 1, 1, 0, 0, 1, 0],
        vec![1, 1, 1, 0, 5, 10, 8, 0, 1, b'x', 0, 1, 0, 0],
        vec![1, 1, 1, 0, 5, 10, 7, 0, 1, b'x', 255, 255, 255, 255, 0],
    ] {
        assert!(decode_server_stack(&bytes, &c, DecodeLimits::default()).is_err());
    }
    let item = inputs(&c, 1)[0].clone();
    let mut wire = vec![];
    encode_server_stack(&item, &c, &mut wire).unwrap();
    for i in 0..wire.len() {
        assert!(decode_server_stack(&wire[..i], &c, DecodeLimits::default()).is_err());
    }
    let mut nested = vec![10];
    for _ in 0..32 {
        nested.extend_from_slice(&[10, 0, 0])
    }
    nested.extend([0; 33]);
    assert!(
        ValidatedPatch::new(
            BTreeMap::from([(ComponentId(5), ComponentValue::CustomData(nested))]),
            Default::default(),
            &c
        )
        .is_err()
    );
}

#[test]
fn preview_has_real_price_but_only_original_lore_can_be_taken() {
    let c = catalog(100);
    let mut slots = inputs(&c, 100);
    let lore = ComponentValue::Lore(vec!["Первая 💎".into(), "Вторая".into()]);
    slots[0] = item(&c, 1, vec![lore.clone()]);
    let mut offer = prepare_anvil(&c, &slots, None, &AnvilSettings::default(), false)
        .unwrap()
        .unwrap();
    let preview = offer.client_preview(&c).unwrap();
    assert_eq!(
        preview.patch().added()[&ComponentId(8)],
        ComponentValue::Lore(vec![
            "Anvil cost: 100 levels".into(),
            "Первая 💎".into(),
            "Вторая".into()
        ])
    );
    assert_eq!(preview, offer.client_preview(&c).unwrap());
    assert_eq!(offer.output.patch().added()[&ComponentId(8)], lore);
    let mut wire = vec![];
    encode_server_stack(&Some(preview.clone()), &c, &mut wire).unwrap();
    assert_eq!(
        decode_server_stack(&wire, &c, DecodeLimits::default()).unwrap(),
        Some(preview)
    );
    offer.cost = 39;
    assert_eq!(offer.client_preview(&c).unwrap(), offer.output);
    offer.cost = 40;
    let mut inv = PlayerInventory::new();
    let mut view = MenuViewState::default();
    let request = click(&inv, 2, ClickMode::Pickup);
    let (_, spent) = inv
        .click_anvil(
            menu(&mut slots, &mut view),
            &c,
            &request,
            InventoryPolicy::default(),
            Some(&offer),
            40,
        )
        .unwrap();
    assert_eq!(spent, 40);
    assert_eq!(
        inv.cursor().as_ref().unwrap().patch().added()[&ComponentId(8)],
        lore
    );
}

#[test]
fn preview_handles_absent_full_or_oversized_lore_and_creative_mode() {
    let c = catalog(40);
    let mut slots = inputs(&c, 40);
    let creative = prepare_anvil(&c, &slots, None, &AnvilSettings::default(), true)
        .unwrap()
        .unwrap();
    assert_eq!(creative.client_preview(&c).unwrap(), creative.output);
    let survival = prepare_anvil(&c, &slots, None, &AnvilSettings::default(), false)
        .unwrap()
        .unwrap();
    assert_eq!(
        survival.client_preview(&c).unwrap().patch().added()[&ComponentId(8)],
        ComponentValue::Lore(vec!["Anvil cost: 40 levels".into()])
    );
    assert!(
        !survival
            .output
            .patch()
            .added()
            .contains_key(&ComponentId(8))
    );
    for lines in [vec![String::new(); 256], vec!["\0".repeat(2046); 4]] {
        slots[0] = item(&c, 1, vec![ComponentValue::Lore(lines)]);
        let full = prepare_anvil(&c, &slots, None, &AnvilSettings::default(), false)
            .unwrap()
            .unwrap();
        assert_eq!(full.client_preview(&c).unwrap(), full.output);
    }
    for lines in [
        vec![String::new(); 257],
        vec!["x".repeat(4097)],
        vec!["\0".repeat(2048); 4],
    ] {
        assert!(
            ValidatedPatch::new(
                BTreeMap::from([(ComponentId(8), ComponentValue::Lore(lines))]),
                Default::default(),
                &c
            )
            .is_err()
        );
    }
    for bytes in [
        vec![1, 1, 1, 0, 8, 129, 2],
        vec![1, 1, 1, 0, 8, 1, 10, 0],
        vec![1, 1, 1, 0, 8, 1, 8, 0, 2, b'X'],
    ] {
        assert!(decode_server_stack(&bytes, &c, DecodeLimits::default()).is_err());
    }
}
