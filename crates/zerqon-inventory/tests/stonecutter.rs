use serde_json::json;
use std::collections::BTreeMap;
use zerqon_inventory::*;

fn catalog() -> ItemCatalog {
    let items = ["stone", "stone_slab", "dirt"]
        .iter()
        .enumerate()
        .map(|(i, name)| ItemDef {
            id: ItemId(i as u32 + 1),
            key: format!("minecraft:{name}"),
            max_stack: 64,
            max_damage: None,
        })
        .collect();
    ItemCatalog::from_definitions(items, Vec::new()).unwrap()
}

fn stack(id: u32, count: u8) -> Slot {
    Some(ItemStack::new(ItemId(id), count, ValidatedPatch::default()).unwrap())
}

fn recipe() -> serde_json::Value {
    json!({"type":"minecraft:stonecutting","ingredient":"minecraft:stone",
        "result":{"id":"minecraft:stone_slab","count":2}})
}

fn click(slot: i16, mode: ClickMode, state_id: i32) -> ClickRequest {
    ClickRequest {
        container_id: 1,
        slot,
        button: 0,
        state_id,
        mode,
        changed_slots: Vec::new(),
        carried: HashedStack::Empty,
    }
}

#[test]
fn malformed_recipe_data_cannot_grant_a_replacement_item() {
    let catalog = catalog();
    for (field, invalid) in [
        ("ingredient", json!("minecraft:missing")),
        ("ingredient", json!(["minecraft:stone"])),
        ("result", json!({"id":"minecraft:missing"})),
        ("result", json!({"id":"minecraft:stone_slab","count":0})),
        ("result", json!({"id":"minecraft:stone_slab","count":65})),
        (
            "result",
            json!({"id":"minecraft:stone_slab","components":{"custom":true}}),
        ),
    ] {
        let mut row = recipe();
        row[field] = invalid;
        assert!(
            StonecuttingBook::from_json(
                &catalog,
                &BTreeMap::from([("minecraft:slabs".into(), row)])
            )
            .is_err()
        );
    }
}

#[test]
fn shift_takes_only_complete_recipes_including_when_two_slots_have_one_space_each() {
    let catalog = catalog();
    let recipes = StonecuttingBook::from_json(
        &catalog,
        &BTreeMap::from([("minecraft:slabs".into(), recipe())]),
    )
    .unwrap();
    for (space1, space2, takes) in [
        (0, 0, 0),
        (1, 0, 0),
        (1, 1, 1),
        (3, 0, 1),
        (4, 1, 2),
        (4, 2, 3),
    ] {
        let mut inv = PlayerInventory::default();
        for i in 9..45 {
            inv.set_slot(&catalog, i, stack(3, 64)).unwrap();
        }
        inv.set_slot(&catalog, 43, stack(2, 64 - space1)).unwrap();
        inv.set_slot(&catalog, 44, stack(2, 64 - space2)).unwrap();
        let mut input = [stack(1, 3)];
        let mut view = MenuViewState::default();
        let mut selected = Some(0);
        let menu = MenuSlots {
            contents: &mut input,
            view: &mut view,
            layout: MenuLayout::Stonecutter,
        };
        inv.click_stonecutter(
            menu,
            &catalog,
            &click(1, ClickMode::QuickMove, 0),
            InventoryPolicy::default(),
            &recipes,
            &mut selected,
        )
        .unwrap();
        assert_eq!(input[0].as_ref().map_or(0, ItemStack::count), 3 - takes);
        assert_eq!(selected, (takes < 3).then_some(0));
        let slabs = inv.slots()[43..=44]
            .iter()
            .flatten()
            .map(ItemStack::count)
            .sum::<u8>();
        assert_eq!(slabs, 128 - space1 - space2 + 2 * takes);
    }
}

#[test]
fn blocked_cursor_stale_state_and_input_swap_never_materialize_a_preview() {
    let catalog = catalog();
    let recipes = StonecuttingBook::from_json(
        &catalog,
        &BTreeMap::from([("minecraft:slabs".into(), recipe())]),
    )
    .unwrap();
    let mut inv = PlayerInventory::default();
    inv.set_cursor(&catalog, stack(2, 63)).unwrap();
    let mut input = [stack(1, 2)];
    let mut view = MenuViewState::default();
    let mut selected = Some(0);
    let unchanged = inv.clone();
    for request in [
        click(1, ClickMode::Pickup, 0),
        click(1, ClickMode::QuickMove, 1),
        click(1, ClickMode::Throw, 0),
    ] {
        let menu = MenuSlots {
            contents: &mut input,
            view: &mut view,
            layout: MenuLayout::Stonecutter,
        };
        assert!(
            inv.click_stonecutter(
                menu,
                &catalog,
                &request,
                InventoryPolicy::default(),
                &recipes,
                &mut selected
            )
            .is_err()
        );
        assert_eq!(inv, unchanged);
        assert_eq!(selected, Some(0));
        assert_eq!(input[0], stack(1, 2));
    }
    inv.set_cursor(&catalog, stack(3, 1)).unwrap();
    let menu = MenuSlots {
        contents: &mut input,
        view: &mut view,
        layout: MenuLayout::Stonecutter,
    };
    inv.click_stonecutter(
        menu,
        &catalog,
        &click(0, ClickMode::Pickup, 0),
        InventoryPolicy::default(),
        &recipes,
        &mut selected,
    )
    .unwrap();
    assert_eq!(input[0], stack(3, 1));
    assert_eq!(selected, None);
    assert_eq!(inv.cursor(), &stack(1, 2));
    assert!(recipes.output(&input[0], Some(0)).is_none());
}
