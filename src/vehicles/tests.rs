use super::*;
use std::{collections::HashMap, sync::Arc};
use zerqon_blocks::Catalog;
use zerqon_world::{Chunk, FlatPalette};

fn items() -> ItemCatalog {
    let stick = zerqon_inventory::ItemDef {
        id: zerqon_inventory::ItemId(1),
        key: "minecraft:stick".into(),
        max_stack: 64,
        max_damage: None,
    };
    ItemCatalog::from_definitions(vec![stick], Vec::new()).unwrap()
}

/// A place, a block and its properties.
type Placed<'a> = ([i32; 3], &'a str, &'a [(&'a str, &'a str)]);

/// Four chunks of flat land with some blocks on it, the ground ends at 64.
fn ground(blocks: &[Placed<'_>]) -> Ground {
    let catalog = Arc::new(Catalog::embedded().unwrap());
    let state = |key: &str, properties: &[(&str, &str)]| {
        let properties = properties
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        let key = format!("minecraft:{key}");
        catalog.resolve(&key, &properties).unwrap().0
    };
    let stone = state("stone", &[]);
    let palette = FlatPalette {
        air: catalog.air().0,
        bedrock: stone,
        stone,
        dirt: stone,
        grass: stone,
    };
    let mut chunks = HashMap::new();
    for x in 0..2 {
        for z in 0..2 {
            chunks.insert((x, z), Chunk::flat(x, z, palette));
        }
    }
    for ([x, y, z], key, properties) in blocks {
        let chunk = chunks
            .get_mut(&(x.div_euclid(16), z.div_euclid(16)))
            .unwrap();
        let id = state(key, properties);
        chunk
            .set_block(x.rem_euclid(16) as u8, *y, z.rem_euclid(16) as u8, id)
            .unwrap();
    }
    Ground {
        chunks: Arc::new(
            chunks
                .into_iter()
                .map(|(key, chunk)| (key, Arc::new(chunk)))
                .collect(),
        ),
        blocks: catalog,
        dimension: zerqon_world::Dimension::Overworld,
    }
}

fn drive(vehicle: &mut Vehicle, ground: &Ground, ticks: usize) {
    for _ in 0..ticks {
        let steering = Steering::default();
        let event = vehicle.step(ground, steering, false, &mut Vec::new());
        assert_eq!(event.unwrap(), Some(Event::default()));
    }
}

#[test]
fn commands_know_every_kind() {
    let names = KINDS.map(|(name, _)| name);
    assert_eq!(names, zerqon_entities::VEHICLES);
    assert_eq!(Kind::CHEST_CART.key(), "minecraft:chest_minecart");
}

#[test]
fn records_keep_a_vehicle_and_belong_to_one_world() {
    let (items, world) = (items(), Uuid::from_u128(1));
    let key = DropKey::new(Uuid::from_u128(2));
    let kind = Kind::named("minecraft:furnace_minecart").unwrap();
    let mut cart = Vehicle::new(kind, [-20.5, 70.25, 3.5], 90.0);
    cart.velocity = [0.1, -0.2, 0.3];
    cart.fuel = 3600;
    cart.push = [0.5, -1.0];
    cart.name = Some(serde_json::json!("Express"));
    let record = cart.encode(world, key, &items).unwrap();
    assert!(is_vehicle(&record.data));
    let back = Vehicle::decode(&record, world, key, &items).unwrap();
    assert_eq!(back, cart);
    let stranger = Uuid::from_u128(3);
    assert!(Vehicle::decode(&record, stranger, key, &items).is_err());
    let other = DropKey::new(stranger);
    assert!(Vehicle::decode(&record, world, other, &items).is_err());
}

#[test]
fn a_cart_keeps_to_its_rails_around_a_corner() {
    let mut rails = Vec::new();
    for x in 4..8 {
        rails.push(([x, 64, 4], "rail", &[("shape", "east_west")][..]));
    }
    rails.push(([8, 64, 4], "rail", &[("shape", "south_west")][..]));
    for z in 5..20 {
        rails.push(([8, 64, z], "rail", &[("shape", "north_south")][..]));
    }
    let ground = ground(&rails);
    let mut cart = Vehicle::new(Kind(0), [5.5, 64.0625, 4.5], 0.0);
    cart.velocity = [0.39, 0.0, 0.0];
    drive(&mut cart, &ground, 60);
    let [x, y, z] = cart.position;
    assert!((x - 8.5).abs() < 1e-6, "{x}");
    assert!((y - 64.0625).abs() < 1e-6, "{y}");
    assert!((8.0..19.0).contains(&z), "{z}");
}

#[test]
fn an_unpowered_booster_brakes_and_a_powered_one_pushes() {
    let line = |powered: &'static [(&'static str, &'static str)]| {
        let rails = (2..30).map(|x| ([x, 64, 4], "powered_rail", powered));
        ground(&rails.collect::<Vec<_>>())
    };
    let on = line(&[("shape", "east_west"), ("powered", "true")]);
    let off = line(&[("shape", "east_west"), ("powered", "false")]);
    let start = || {
        let mut cart = Vehicle::new(Kind(0), [3.5, 64.0625, 4.5], 0.0);
        cart.velocity = [0.2, 0.0, 0.0];
        cart
    };
    let (mut fast, mut slow) = (start(), start());
    drive(&mut fast, &on, 30);
    drive(&mut slow, &off, 30);
    assert!(slow.position[0] < 4.5, "{}", slow.position[0]);
    assert!(fast.position[0] > 12.0, "{}", fast.position[0]);
    // Never more than eight blocks a second.
    let before = fast.position[0];
    drive(&mut fast, &on, 10);
    assert!(fast.position[0] - before <= 4.0 + 1e-6);
}

#[test]
fn boats_rise_to_the_surface_and_float() {
    let mut water = Vec::new();
    for x in 2..14 {
        for z in 2..14 {
            for y in 62..=63 {
                water.push(([x, y, z], "water", &[("level", "0")][..]));
            }
        }
    }
    let ground = ground(&water);
    let kind = Kind::named("minecraft:oak_boat").unwrap();
    let mut boat = Vehicle::new(kind, [8.0, 64.5, 8.0], 0.0);
    drive(&mut boat, &ground, 100);
    let y = boat.position[1];
    assert!((63.2..64.0).contains(&y), "{y}");
    assert!(!boat.on_ground);
}

#[test]
fn a_long_fall_and_strange_numbers_do_no_harm() {
    let ground = ground(&[]);
    let boat = Kind::named("minecraft:oak_boat").unwrap();
    let mut scratch = Vec::new();
    for kind in [boat, Kind::named("minecraft:minecart").unwrap()] {
        let mut vehicle = Vehicle::new(kind, [8.5, 100_000.0, 8.5], 0.0);
        for _ in 0..3000 {
            let event = vehicle.step(&ground, Steering::default(), false, &mut scratch);
            assert_eq!(event.unwrap(), Some(Event::default()));
            assert!(vehicle.velocity[1].abs() <= FASTEST);
        }
        assert!(vehicle.position[1] < 99_000.0);
    }
    let mut vehicle = Vehicle::new(boat, [0.0; 3], f32::INFINITY);
    vehicle.pitch = 725.0;
    vehicle.velocity = [f64::NAN, 80.0, -1.0];
    vehicle.push = [f64::INFINITY, 2.0];
    vehicle.tame();
    assert_eq!((vehicle.yaw, vehicle.pitch), (0.0, 5.0));
    assert_eq!(vehicle.velocity, [0.0, FASTEST, -1.0]);
    assert_eq!(vehicle.push, [0.0, 2.0]);
}
