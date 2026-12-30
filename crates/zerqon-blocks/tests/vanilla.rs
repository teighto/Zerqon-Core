//! Compares block placement with facts recorded on the original server by
//! `tools/block-data/generate-placement.py`. The repository keeps a part of
//! them; `ZERQON_FACTS` names a complete recording and `ZERQON_ONLY` some items.
use std::{collections::BTreeMap, io::Read};
use zerqon_blocks::*;

const TARGET: Position = Position { x: 8, y: 100, z: 8 };

/// Vanilla removes these a tick after they lose their hold, we do it at once.
const LATE: [&str; 21] = [
    "bamboo",
    "big_dripleaf",
    "big_dripleaf_stem",
    "cactus",
    "cave_vines",
    "cave_vines_plant",
    "chorus_flower",
    "chorus_plant",
    "dirt_path",
    "farmland",
    "kelp",
    "kelp_plant",
    "pale_hanging_moss",
    "pointed_dripstone",
    "scaffolding",
    "sugar_cane",
    "sulfur_spike",
    "twisting_vines",
    "twisting_vines_plant",
    "weeping_vines",
    "weeping_vines_plant",
];

/// The state without what the circuit simulation decides.
fn calm(catalog: &Catalog, id: StateId) -> StateId {
    let state = catalog.state(id).unwrap();
    let mut id = id;
    if state.property("powered").is_some() && state.property("open").is_some() {
        id = catalog.with_properties(id, [("open", "false")]).unwrap();
    }
    for (name, value) in [
        ("powered", "false"),
        ("triggered", "false"),
        ("power", "0"),
        ("enabled", "true"),
        ("extended", "false"),
    ] {
        id = catalog.with_properties(id, [(name, value)]).unwrap_or(id);
    }
    match state.key() {
        "minecraft:redstone_ore"
        | "minecraft:deepslate_redstone_ore"
        | "minecraft:redstone_lamp" => catalog.with_properties(id, [("lit", "false")]).unwrap(),
        key if key.ends_with("copper_bulb") => {
            catalog.with_properties(id, [("lit", "false")]).unwrap()
        }
        "minecraft:redstone_torch" | "minecraft:redstone_wall_torch" => {
            catalog.with_properties(id, [("lit", "true")]).unwrap()
        }
        "minecraft:redstone_wire" => catalog.resolve(state.key(), &BTreeMap::new()).unwrap(),
        // These lengths are random.
        "minecraft:kelp"
        | "minecraft:weeping_vines"
        | "minecraft:twisting_vines"
        | "minecraft:cave_vines" => catalog.with_properties(id, [("age", "0")]).unwrap(),
        _ => id,
    }
}

struct Scene<'a> {
    catalog: &'a Catalog,
    blocks: BTreeMap<Position, StateId>,
}

impl Scene<'_> {
    fn use_item(
        &mut self,
        item: u32,
        clicked: Position,
        face: Direction,
        look: [f32; 2],
        hit: [f32; 3],
    ) -> Option<String> {
        let actor = Interaction {
            eye: [8.5, 101.62, 11.9],
            block_range: 8.0,
            creative: true,
            operator: false,
            bounds: Bounds::default(),
            blockers: &[],
        };
        let properties = BTreeMap::new();
        let request = Placement {
            clicked,
            face,
            local_hit: hit,
            look,
            item,
            secondary_use: false,
            properties: &properties,
        };
        let view = |at| Some(self.blocks.get(&at).copied().unwrap_or(self.catalog.air()));
        match self.catalog.plan_placement(&view, &actor, &request) {
            Ok(plan) => {
                for change in plan.changes() {
                    self.blocks.insert(change.position, change.replacement);
                }
                None
            }
            Err(error) => Some(format!("{error:?}")),
        }
    }

    fn name(&self, id: StateId) -> String {
        let state = self.catalog.state(id).unwrap();
        let properties: Vec<_> = state
            .properties()
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        format!(
            "{}[{}]",
            state.key().trim_start_matches("minecraft:"),
            properties.join(",")
        )
    }
}

fn hit(face: Direction, a: f32, b: f32) -> [f32; 3] {
    let end = |high| if face == high { 1.0 } else { 0.0 };
    match face {
        Direction::West | Direction::East => [end(Direction::East), a, b],
        Direction::Down | Direction::Up => [a, end(Direction::Up), b],
        _ => [b, a, end(Direction::South)],
    }
}

#[test]
fn placement_matches_the_original_server() {
    let mut facts = String::new();
    if let Ok(path) = std::env::var("ZERQON_FACTS") {
        facts = std::fs::read_to_string(path).unwrap();
    } else {
        let kept = &include_bytes!("fixtures/placement-26.3.zlib")[..];
        flate2::read::ZlibDecoder::new(kept)
            .read_to_string(&mut facts)
            .unwrap();
    }
    let only = std::env::var("ZERQON_ONLY").unwrap_or_default();
    let catalog = Catalog::embedded().unwrap();
    let mut wrong = BTreeMap::<(String, String), (usize, String)>::new();
    let mut total = 0;
    for line in facts.lines() {
        let mut words = line.split(' ');
        let kind = words.next().unwrap();
        let name = words.next().unwrap();
        // The recording world is too bright for them.
        if matches!(name, "brown_mushroom" | "red_mushroom") {
            continue;
        }
        if !only.is_empty() && !only.split(',').any(|key| key == name) {
            continue;
        }
        let item = catalog.item_id(&format!("minecraft:{name}")).unwrap();
        let mut scene = Scene {
            catalog: &catalog,
            blocks: BTreeMap::new(),
        };
        let stone = catalog
            .resolve("minecraft:stone", &BTreeMap::new())
            .unwrap();
        let side = |word: Option<&str>| Direction::from_id(word.unwrap().parse().unwrap()).unwrap();
        let mut error;
        let before;
        let mut note;
        match kind {
            "support" | "look" | "water" => {
                let base = StateId(words.next().unwrap().parse().unwrap());
                let key = catalog
                    .state(base)
                    .unwrap()
                    .key()
                    .trim_start_matches("minecraft:");
                // A support that itself hangs in the air falls with what it holds.
                if LATE.contains(&key) && !matches!(key, "farmland" | "dirt_path") {
                    continue;
                }
                // The runtime primes TNT next to a signal, not the placement.
                if name == "tnt" && key == "redstone_block" {
                    continue;
                }
                let face = side(words.next());
                let look = [
                    words.next().unwrap().parse().unwrap(),
                    words.next().unwrap().parse().unwrap(),
                ];
                let local: Vec<f32> = words
                    .next()
                    .unwrap()
                    .split(',')
                    .map(|v| v.parse().unwrap())
                    .collect();
                scene.blocks.insert(TARGET, base);
                if kind == "water" {
                    scene.blocks.insert(
                        TARGET.relative(face).unwrap(),
                        catalog
                            .resolve("minecraft:water", &BTreeMap::new())
                            .unwrap(),
                    );
                }
                before = scene.blocks.clone();
                note = format!("on {} face {face:?} look {look:?}", scene.name(base));
                error = scene.use_item(item, TARGET, face, look, [local[0], local[1], local[2]]);
            }
            _ => {
                for x in 6..=10 {
                    for z in 6..=10 {
                        scene.blocks.insert(Position::new(x, 100, z), stone);
                    }
                }
                before = scene.blocks.clone();
                let face = side(words.next());
                note = format!("{face:?}");
                let up = Direction::Up;
                if kind == "fall" {
                    error = scene.use_item(item, TARGET, face, [30.0, 10.0], hit(face, 0.7, 0.3));
                } else {
                    error = scene.use_item(item, TARGET, up, [0.0, 10.0], [0.5, 1.0, 0.5]);
                }
                match kind {
                    "pair" => {
                        let yaw = words.next().unwrap().parse().unwrap();
                        note = format!("{note} yaw {yaw}");
                        error = scene
                            .use_item(
                                item,
                                TARGET.relative(face).unwrap(),
                                up,
                                [yaw, 10.0],
                                [0.5, 1.0, 0.5],
                            )
                            .or(error);
                    }
                    "again" => {
                        error = scene
                            .use_item(
                                item,
                                TARGET.relative(up).unwrap(),
                                face,
                                [30.0, 10.0],
                                hit(face, 0.7, 0.3),
                            )
                            .or(error);
                    }
                    _ => {
                        let actor = Interaction {
                            eye: [8.5, 101.62, 11.9],
                            block_range: 8.0,
                            creative: true,
                            operator: false,
                            bounds: Bounds::default(),
                            blockers: &[],
                        };
                        let view =
                            |at| Some(scene.blocks.get(&at).copied().unwrap_or(catalog.air()));
                        match catalog.plan_break(&view, &actor, TARGET, None) {
                            Ok(plan) => {
                                let changes = plan.changes().to_vec();
                                for change in changes {
                                    scene.blocks.insert(change.position, change.replacement);
                                }
                            }
                            Err(problem) => error = Some(format!("break {problem:?}")),
                        }
                    }
                }
            }
        }
        let expected: BTreeMap<Position, StateId> = words
            .map(|word| {
                let (at, id) = word.split_once('=').unwrap();
                let at: Vec<i32> = at.split(',').map(|v| v.parse().unwrap()).collect();
                (
                    Position::new(8 + at[0], 100 + at[1], 8 + at[2]),
                    calm(&catalog, StateId(id.parse().unwrap())),
                )
            })
            .collect();
        // A block with a menu answers the click itself; the facts skip that step.
        if error
            .as_ref()
            .is_some_and(|error| error.starts_with("Interactive"))
        {
            continue;
        }
        let air = catalog.air();
        let old = |at: &Position| before.get(at).copied().unwrap_or(air);
        let mut expected = expected;
        // The facts hold the moment before the next tick, when these would go.
        for (at, id) in &scene.blocks {
            let was = expected.get(at).copied().unwrap_or(old(at));
            let key = catalog
                .state(was)
                .unwrap()
                .key()
                .trim_start_matches("minecraft:");
            let now = catalog.state(*id).unwrap();
            let gone = now.is_air() || matches!(now.key(), "minecraft:water" | "minecraft:dirt");
            if gone && was != *id && LATE.contains(&key) {
                expected.insert(*at, *id);
            }
        }
        expected.retain(|at, id| old(at) != *id);
        let actual: BTreeMap<Position, StateId> = scene
            .blocks
            .iter()
            .filter(|(at, id)| old(at) != **id)
            .map(|(at, id)| (*at, calm(&catalog, *id)))
            .collect();
        total += 1;
        if actual != expected {
            let show = |changes: &BTreeMap<Position, StateId>| {
                changes
                    .iter()
                    .filter(|(at, id)| actual.get(at) != Some(id) || expected.get(at) != Some(id))
                    .map(|(at, id)| {
                        format!(
                            "{},{},{}={}",
                            at.x - 8,
                            at.y - 100,
                            at.z - 8,
                            scene.name(*id)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            let text = format!(
                "{note}\n      want {}\n      have {} {}",
                show(&expected),
                show(&actual),
                error.unwrap_or_default()
            );
            wrong
                .entry((name.to_owned(), kind.to_owned()))
                .or_insert((0, text))
                .0 += 1;
        }
    }
    let count: usize = wrong.values().map(|(count, _)| count).sum();
    for ((name, kind), (count, text)) in &wrong {
        println!("{name} {kind} x{count}: {text}");
    }
    assert!(count == 0, "{count} of {total} placements differ");
}
