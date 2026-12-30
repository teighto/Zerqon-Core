use super::*;
use zerqon_inventory::{ArmorDef, ItemDef, ItemId, ItemStack};

fn catalog() -> ItemCatalog {
    let names = [
        "stone",
        "compass",
        "iron_helmet",
        "iron_boots",
        "iron_sword",
    ];
    let items = names.iter().zip(1..).map(|(name, id)| ItemDef {
        id: ItemId(id),
        key: format!("minecraft:{name}"),
        max_stack: 64,
        max_damage: None,
    });
    let mut catalog = ItemCatalog::from_definitions(items.collect(), Vec::new()).unwrap();
    for (name, slot) in [
        ("iron_helmet", EquipSlot::Head),
        ("iron_boots", EquipSlot::Feet),
    ] {
        let armor = ArmorDef {
            slot,
            defense: 2.0,
            toughness: 0.0,
            knockback_resistance: 0.0,
            wears: true,
            swappable: true,
            equip_sound: None,
        };
        let id = catalog.item_id(&format!("minecraft:{name}")).unwrap();
        catalog.set_armor(id, armor);
    }
    catalog
}

fn stack(catalog: &ItemCatalog, name: &str, count: u8) -> Slot {
    let id = catalog.item_id(&format!("minecraft:{name}")).unwrap();
    Some(ItemStack::new(id, count, Default::default()).unwrap())
}

#[test]
fn a_record_keeps_everything_that_belongs_to_an_entity() {
    let catalog = catalog();
    let world = Uuid::new_v4();
    let key = DropKey::new(Uuid::new_v4());
    let mut stand = Prop::new(Body::Stand, [3.5, 64.0, -20.5], -45.0);
    stand.slots[5] = stack(&catalog, "iron_helmet", 1);
    stand.extra.insert("ShowArms".into(), Nbt::Byte(1));
    let mut frame = Prop::hung(Body::GlowFrame, [-17, 70, 4], Direction::West);
    frame.slots[0] = stack(&catalog, "compass", 1);
    frame.turn = 5;
    for prop in [stand, frame] {
        let data = prop.encode(world, key, &catalog).unwrap();
        assert!(is_prop(&data.data));
        assert!(!crate::vehicles::is_vehicle(&data.data));
        assert_eq!(Prop::decode(&data, world, key, &catalog).unwrap(), prop);
        // The record of another world is never taken over.
        assert!(Prop::decode(&data, Uuid::new_v4(), key, &catalog).is_err());
    }
}

#[test]
fn every_body_has_the_name_at_its_place() {
    for (index, (body, name)) in BODIES.into_iter().enumerate() {
        assert_eq!(body as usize, index);
        assert_eq!(Body::named(name), Some(body));
        assert_eq!(body.key(), name);
    }
    assert_eq!(BODIES.map(|(_, name)| name), zerqon_entities::PROPS);
    assert_eq!(Body::named("minecraft:pig"), None);
}

#[test]
fn hanging_entities_touch_the_wall_behind_them() {
    for id in 0..6 {
        let facing = Direction::from_id(id).unwrap();
        let frame = Prop::hung(Body::Frame, [10, 20, 30], facing);
        let ahead = way(facing);
        for (axis, step) in ahead.into_iter().enumerate() {
            let middle = [10.5, 20.5, 30.5][axis];
            assert_eq!(frame.position[axis], middle - DEPTH * f64::from(step));
        }
    }
    assert_eq!(turned(Direction::North), [180.0, 0.0]);
    assert_eq!(turned(Direction::Up), [0.0, -90.0]);
    // A painting of four by two blocks reaches one block to its right.
    let mut painting = Prop::hung(Body::Painting, [0, 64, 0], Direction::South);
    painting.hang([4, 2]);
    assert_eq!(painting.position, [1.0, 65.0, 0.03125]);
}

#[test]
fn a_frame_takes_one_item_and_turns_it() {
    let catalog = catalog();
    let mut frame = Prop::hung(Body::Frame, [0, 64, 0], Direction::North);
    assert_eq!(frame.signal(), Some(0));
    assert_eq!(frame.present(&None).unwrap(), None);
    let held = stack(&catalog, "stone", 12);
    assert_eq!(frame.present(&held).unwrap(), Some(true));
    assert_eq!(frame.slots[0].as_ref().unwrap().count(), 1);
    assert_eq!(frame.signal(), Some(1));
    for turn in [1, 2, 3, 4, 5, 6, 7, 0] {
        assert_eq!(frame.present(&held).unwrap(), Some(false));
        assert_eq!(frame.signal(), Some(turn + 1));
    }
    frame.extra.insert("Fixed".into(), Nbt::Byte(1));
    assert_eq!(frame.present(&held).unwrap(), None);
}

#[test]
fn a_stand_is_dressed_and_undressed_by_clicks() {
    let catalog = catalog();
    let mut stand = Prop::new(Body::Stand, [0.5, 64.0, 0.5], 0.0);
    let helmet = stack(&catalog, "iron_helmet", 1);
    let boots = stack(&catalog, "iron_boots", 1);
    let sword = stack(&catalog, "iron_sword", 1);
    let dress = |stand: &mut Prop, height, held: &Slot, creative| {
        stand.dress(height, held, creative, &catalog).unwrap()
    };
    assert_eq!(dress(&mut stand, 1.0, &helmet, false), Some(None));
    assert_eq!(dress(&mut stand, 1.0, &boots, true), Some(boots.clone()));
    assert_eq!((&stand.slots[5], &stand.slots[2]), (&helmet, &boots));
    // Without arms there is nothing that could hold a sword.
    assert_eq!(dress(&mut stand, 1.0, &sword, false), None);
    stand.extra.insert("ShowArms".into(), Nbt::Byte(1));
    assert_eq!(dress(&mut stand, 1.0, &sword, false), Some(None));
    // An empty hand takes what it points at.
    assert_eq!(dress(&mut stand, 0.2, &None, false), Some(boots));
    assert_eq!(dress(&mut stand, 1.8, &None, false), Some(helmet.clone()));
    assert_eq!(dress(&mut stand, 1.0, &None, false), Some(sword));
    assert_eq!(dress(&mut stand, 1.0, &None, false), None);
    // The bits close the head for giving and later for everything.
    let head = |shift: u32| Nbt::Int(1 << (4 + shift));
    stand.extra.insert("DisabledSlots".into(), head(16));
    assert_eq!(dress(&mut stand, 1.0, &helmet, false), None);
    stand.extra.insert("DisabledSlots".into(), head(8));
    assert_eq!(dress(&mut stand, 1.0, &helmet, false), Some(None));
    assert_eq!(dress(&mut stand, 1.8, &None, false), None);
}
