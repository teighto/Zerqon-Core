use serde_json::json;
use std::collections::BTreeMap;
use zerqon_inventory::*;

#[test]
fn cooking_consumes_once_respects_output_capacity_and_preserves_bucket_remainders() {
    let names = [
        "raw_iron",
        "iron_ingot",
        "coal",
        "lava_bucket",
        "bucket",
        "wet_sponge",
        "sponge",
        "water_bucket",
    ];
    let catalog = ItemCatalog::from_definitions(
        names
            .iter()
            .enumerate()
            .map(|(i, key)| ItemDef {
                id: ItemId(i as u32 + 1),
                key: format!("minecraft:{key}"),
                max_stack: if matches!(*key, "lava_bucket" | "water_bucket") {
                    1
                } else {
                    64
                },
                max_damage: None,
            })
            .collect(),
        Vec::new(),
    )
    .unwrap();
    let stack =
        |id, count| Some(ItemStack::new(ItemId(id), count, ValidatedPatch::default()).unwrap());
    let recipes = BTreeMap::from([
        (
            "minecraft:iron".into(),
            json!({"type":"minecraft:smelting","ingredient":"minecraft:raw_iron","result":{"id":"minecraft:iron_ingot"},"cookingtime":200,"experience":0.7}),
        ),
        (
            "minecraft:sponge".into(),
            json!({"type":"minecraft:smelting","ingredient":"minecraft:wet_sponge","result":{"id":"minecraft:sponge"},"cookingtime":200,"experience":0.15}),
        ),
    ]);
    let fuel = CookingFuel {
        ticks: 1600,
        speed: 1.0,
    };
    let lava = CookingFuel {
        ticks: 20000,
        speed: 1.0,
    };
    let book = CookingBook::from_json(
        &catalog,
        &recipes,
        &BTreeMap::new(),
        BTreeMap::from([(ItemId(3), [fuel, fuel]), (ItemId(4), [lava, lava])]),
    )
    .unwrap();
    let remainders = CraftingRemainders::from_definitions(
        &catalog,
        BTreeMap::from([(ItemId(4), stack(5, 1).unwrap())]),
    )
    .unwrap();
    let context = CookingContext {
        catalog: &catalog,
        book: &book,
        remainders: &remainders,
        kind: CookingKind::Furnace,
    };
    let mut progress = CookingProgress::default();
    let mut slots = vec![stack(1, 3), stack(3, 2), stack(2, 64)];
    progress.advance(&mut slots, &context, 20).unwrap();
    assert_eq!(slots[1], stack(3, 2));
    assert_eq!(progress.fuel_left, 0);
    slots[2] = None;
    for _ in 0..10 {
        assert!(
            progress
                .advance(&mut slots, &context, 20)
                .unwrap()
                .is_empty()
        );
    }
    assert_eq!(slots, vec![stack(1, 2), stack(3, 1), stack(2, 1)]);
    assert_eq!(progress.fuel_left, 1401);
    let saved = serde_json::to_vec(&progress).unwrap();
    let mut restored: CookingProgress = serde_json::from_slice(&saved).unwrap();
    assert_eq!(restored, progress);
    assert!(restored.claim_experience(&book, 17).unwrap() <= 1);
    assert_eq!(restored.claim_experience(&book, 17).unwrap(), 0);
    progress = CookingProgress::default();
    slots = vec![stack(6, 1), stack(4, 1), None];
    for _ in 0..10 {
        progress.advance(&mut slots, &context, 20).unwrap();
    }
    assert_eq!(slots, vec![None, stack(8, 1), stack(7, 1)]);

    let mut inventory = PlayerInventory::new();
    inventory.set_slot(&catalog, 36, stack(5, 16)).unwrap();
    let mut contents = vec![None, stack(3, 5), None];
    let mut view = MenuViewState::default();
    let policy = InventoryPolicy {
        creative: false,
        can_interact: true,
        allow_drops: true,
    };
    let mut request = ClickRequest {
        container_id: 1,
        state_id: 0,
        slot: 1,
        button: 0,
        mode: ClickMode::Swap,
        changed_slots: Vec::new(),
        carried: HashedStack::Empty,
    };
    let effects = inventory
        .click_menu(
            MenuSlots {
                contents: &mut contents,
                view: &mut view,
                layout: MenuLayout::Cooking,
            },
            &catalog,
            &request,
            policy,
            book.recipes(CookingKind::Furnace),
            &remainders,
        )
        .unwrap();
    assert!(effects.drops.is_empty());
    assert_eq!(contents[1], stack(5, 1));
    assert_eq!(inventory.slots()[36], stack(5, 15));
    contents[0] = stack(3, 2);
    contents[2] = stack(3, 4);
    inventory.set_slot(&catalog, 9, stack(3, 3)).unwrap();
    inventory.set_cursor(&catalog, stack(3, 1)).unwrap();
    request.mode = ClickMode::PickupAll;
    request.slot = 4;
    inventory
        .click_menu(
            MenuSlots {
                contents: &mut contents,
                view: &mut view,
                layout: MenuLayout::Cooking,
            },
            &catalog,
            &request,
            policy,
            book.recipes(CookingKind::Furnace),
            &remainders,
        )
        .unwrap();
    assert_eq!(*inventory.cursor(), stack(3, 15));
    assert!(contents[0].is_none() && contents[2].is_none());
}
