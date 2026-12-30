//! /forceload and /locate.
use super::{
    execute::outcome,
    select::{Frame, namespaced, place},
    *,
};
use crate::runtime::forced::Column;
use std::collections::BTreeSet;

const FARTHEST: i32 = 30_000_000;
/// The most chunks of one /forceload.
const MOST: i64 = 256;
const BIOME_REACH: i32 = 6400;
const BIOME_STEP: i32 = 32;
const POINT_REACH: i32 = 256;

fn chunk_at(frame: &Frame, words: &[String]) -> Result<Column> {
    let [x, z] = words else {
        return Err("Incomplete (expected 2 coordinates)".into());
    };
    let at = place(frame, &[x.clone(), "~".into(), z.clone()])?;
    let [x, z] = [at[0], at[2]].map(|axis| axis.floor() as i32);
    if [x, z]
        .iter()
        .any(|axis| !(-FARTHEST..FARTHEST).contains(axis))
    {
        return Err("That position is out of this world!".into());
    }
    Ok((x.div_euclid(16), z.div_euclid(16)))
}

fn shown((x, z): Column) -> String {
    format!("[{x}, {z}]")
}

/// The squares around the middle, the nearest ring first.
fn rings(reach: i32) -> impl Iterator<Item = (i32, i32)> {
    (0..=reach).flat_map(|ring| {
        (-ring..=ring).flat_map(move |x| {
            let step = if x.abs() == ring {
                1
            } else {
                (ring * 2).max(1)
            };
            (-ring..=ring).step_by(step as usize).map(move |z| (x, z))
        })
    })
}

/// The points of interest and the blocks that make them.
fn point_of_interest(name: &str) -> Option<fn(zerqon_blocks::State<'_>) -> bool> {
    macro_rules! is {
        ($($block:literal)|+) => {
            Some(|block| matches!(block.key().trim_start_matches("minecraft:"), $($block)|+))
        };
    }
    match name.trim_start_matches("minecraft:") {
        "armorer" => is!("blast_furnace"),
        "butcher" => is!("smoker"),
        "cartographer" => is!("cartography_table"),
        "cleric" => is!("brewing_stand"),
        "farmer" => is!("composter"),
        "fisherman" => is!("barrel"),
        "fletcher" => is!("fletching_table"),
        "leatherworker" => {
            is!("cauldron" | "water_cauldron" | "lava_cauldron" | "powder_snow_cauldron")
        }
        "librarian" => is!("lectern"),
        "mason" => is!("stonecutter"),
        "shepherd" => is!("loom"),
        "toolsmith" => is!("smithing_table"),
        "weaponsmith" => is!("grindstone"),
        "home" => {
            Some(|block| block.key().ends_with("_bed") && block.property("part") == Some("head"))
        }
        "meeting" => is!("bell"),
        "beehive" => is!("beehive"),
        "bee_nest" => is!("bee_nest"),
        "nether_portal" => is!("nether_portal"),
        "lodestone" => is!("lodestone"),
        "test_instance" => is!("test_instance_block"),
        "lightning_rod" => Some(|block| block.key().ends_with("lightning_rod")),
        _ => None,
    }
}

const JOBS: [&str; 13] = [
    "armorer",
    "butcher",
    "cartographer",
    "cleric",
    "farmer",
    "fisherman",
    "fletcher",
    "leatherworker",
    "librarian",
    "mason",
    "shepherd",
    "toolsmith",
    "weaponsmith",
];

fn points(tag: &str) -> Option<Vec<&'static str>> {
    let mut found = match tag.trim_start_matches("minecraft:") {
        "acquirable_job_site" | "village" => JOBS.to_vec(),
        "bee_home" => vec!["beehive", "bee_nest"],
        _ => return None,
    };
    if tag.ends_with("village") {
        found.extend(["home", "meeting"]);
    }
    Some(found)
}

impl State {
    pub(super) async fn forceload_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let frame = self.frame(source)?;
        let world = self.world_in(frame.dimension).ok_or("Unknown world")?;
        let place = frame.dimension.key();
        let Some((action, rest)) = args.split_first() else {
            return usage(command);
        };
        let line = match (action.as_str(), rest.len()) {
            ("query", 0) => {
                let marked: Vec<_> = world.marked().into_iter().collect();
                outcome(marked.len() as i32);
                let list: Vec<_> = marked.iter().copied().map(shown).collect();
                let list = list.join(", ");
                match marked.len() {
                    0 => {
                        return Err(format!("No force loaded chunks were found in {place}").into());
                    }
                    1 => format!("A force loaded chunk was found in {place} at: {list}"),
                    count => {
                        format!("{count} force loaded chunks were found in {place} at: {list}")
                    }
                }
            }
            ("query", 2) => {
                let at = chunk_at(&frame, rest)?;
                let known = world.marked().contains(&at);
                let at = shown(at);
                if !known {
                    let line = format!("Chunk at {at} in {place} is not marked for force loading");
                    return Err(line.into());
                }
                format!("Chunk at {at} in {place} is marked for force loading")
            }
            ("remove", 1) if rest[0] == "all" => {
                world
                    .mark(world.marked().into_iter().collect(), false)
                    .await?;
                outcome(0);
                format!("Unmarked all force loaded chunks in {place}")
            }
            ("add" | "remove", 2 | 4) => {
                let one = chunk_at(&frame, &rest[..2])?;
                let two = chunk_at(&frame, &rest[rest.len() - 2..])?;
                let from = (one.0.min(two.0), one.1.min(two.1));
                let to = (one.0.max(two.0), one.1.max(two.1));
                let count = i64::from(to.0 - from.0 + 1) * i64::from(to.1 - from.1 + 1);
                if count > MOST {
                    return Err(format!(
                        "Too many chunks in the specified area (maximum {MOST}, but specified {count})"
                    )
                    .into());
                }
                let columns = (from.0..=to.0)
                    .flat_map(|x| (from.1..=to.1).map(move |z| (x, z)))
                    .collect();
                let add = action == "add";
                let changed = world.mark(columns, add).await?;
                world.keep_forced().await?;
                outcome(changed.len() as i32);
                match (changed.as_slice(), add) {
                    ([], true) => return Err("No chunks were marked for force loading".into()),
                    ([], false) => return Err("No chunks were removed from force loading".into()),
                    ([one], true) => {
                        format!("Marked chunk {} in {place} to be force loaded", shown(*one))
                    }
                    ([one], false) => {
                        format!(
                            "Unmarked chunk {} in {place} for force loading",
                            shown(*one)
                        )
                    }
                    (many, true) => format!(
                        "Marked {} chunks in {place} from {} to {} to be force loaded",
                        many.len(),
                        shown(from),
                        shown(to)
                    ),
                    (many, false) => format!(
                        "Unmarked {} chunks in {place} from {} to {} for force loading",
                        many.len(),
                        shown(from),
                        shown(to)
                    ),
                }
            }
            _ => return usage(command),
        };
        Ok(vec![line])
    }

    pub(super) async fn locate_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let [kind, wanted] = args else {
            return usage(command);
        };
        let frame = self.frame(source)?;
        let world = self.world_in(frame.dimension).ok_or("Unknown world")?;
        let from = frame.xyz.map(|axis| axis.floor() as i32);
        let (tag, id) = match wanted.strip_prefix('#') {
            Some(tag) => (true, namespaced(tag)),
            None => (false, namespaced(wanted)),
        };
        let asked = if tag { format!("#{id}") } else { id.clone() };
        let (found, name, high) = match kind.as_str() {
            "structure" => {
                let (at, name) = self.nearest_structure(world, from, &id, tag).await?;
                (at, name, false)
            }
            "biome" => {
                let data = self.data.as_ref().ok_or("Biomes are unavailable")?;
                let fits: BTreeSet<i32> = data
                    .biome_names()
                    .zip(0..)
                    .filter(|(name, _)| data.is_biome(name, &id, tag))
                    .map(|(_, number)| number)
                    .collect();
                if fits.is_empty() {
                    return Err(if tag {
                        format!("Can't find tag '{id}' of type 'minecraft:worldgen/biome'")
                    } else {
                        format!("Can't find element '{id}' of type 'minecraft:worldgen/biome'")
                    }
                    .into());
                }
                let search = Arc::clone(world);
                let found = world
                    .execute(move || {
                        Ok(rings(BIOME_REACH / BIOME_STEP).find_map(|(x, z)| {
                            let [x, z] = [from[0] + x * BIOME_STEP, from[2] + z * BIOME_STEP];
                            // First at the height of the player, then above and below.
                            let layers = (0..12).flat_map(|step| [step * 32, step * -32]);
                            let heights = layers
                                .map(|way| from[1].clamp(-60, 300) + way)
                                .filter(|y| (-64..320).contains(y));
                            heights.map(|y| [x, y, z]).find_map(|at| {
                                let biome = search.biome_in(at);
                                fits.contains(&biome).then_some((at, biome))
                            })
                        }))
                    })
                    .await?;
                let (at, biome) = found.ok_or_else(|| {
                    format!(
                        "Could not find a biome of type \"{asked}\" within a reasonable distance"
                    )
                })?;
                let name = data.biome_name(biome).unwrap_or_default().to_owned();
                (at, name, true)
            }
            "poi" => {
                let names = if tag {
                    points(&id).ok_or_else(|| {
                        format!("Can't find tag '{id}' of type 'minecraft:point_of_interest_type'")
                    })?
                } else {
                    vec![id.trim_start_matches("minecraft:")]
                };
                let mut tests = Vec::new();
                for name in names {
                    let test = point_of_interest(name).ok_or_else(|| {
                        format!(
                            "Can't find element '{id}' of type 'minecraft:point_of_interest_type'"
                        )
                    })?;
                    tests.push((format!("minecraft:{name}"), test));
                }
                let blocks = self.blocks.clone().ok_or("Blocks are unavailable")?;
                let search = Arc::clone(world);
                let found = world
                    .execute(move || search.nearest_point(&blocks, from, &tests))
                    .await?;
                let (at, name) = found.ok_or_else(|| {
                    format!(
                        "Could not find a point of interest of type \"{asked}\" within a reasonable distance"
                    )
                })?;
                (at, name, false)
            }
            _ => return usage(command),
        };
        let name = if tag {
            format!("{asked} ({name})")
        } else {
            name
        };
        let [dx, dy, dz] = [0, 1, 2].map(|axis| f64::from(found[axis] - from[axis]));
        let height = if high {
            found[1].to_string()
        } else {
            "~".into()
        };
        let far = if high { dy * dy } else { 0.0 };
        let distance = (dx * dx + dz * dz + far).sqrt().floor() as i32;
        outcome(distance);
        Ok(vec![format!(
            "The nearest {name} is at [{}, {height}, {}] ({distance} blocks away)",
            found[0], found[2]
        )])
    }
}

type Test = (String, fn(zerqon_blocks::State<'_>) -> bool);

impl World {
    /// Looks through all chunks nearby that somebody has visited.
    fn nearest_point(
        &self,
        blocks: &zerqon_blocks::Catalog,
        from: [i32; 3],
        tests: &[Test],
    ) -> Result<Option<([i32; 3], String)>> {
        let middle = (from[0].div_euclid(16), from[2].div_euclid(16));
        let loaded = self.chunk_index()?;
        let mut known: HashMap<u32, Option<usize>> = HashMap::new();
        let mut best: Option<(i64, [i32; 3], usize)> = None;
        for (x, z) in rings(POINT_REACH / 16) {
            let ring = i64::from(x.abs().max(z.abs()) - 1).max(0) * 16;
            if best.is_some_and(|(distance, ..)| distance < ring * ring) {
                break;
            }
            let key = (middle.0 + x, middle.1 + z);
            let chunk = match loaded.get(&key) {
                Some(chunk) => Arc::clone(chunk),
                None => match self.store.load(key.0, key.1)? {
                    Some(chunk) => Arc::new(chunk),
                    None => continue,
                },
            };
            for (number, section) in chunk.sections().iter().enumerate() {
                let mut kind = |state: u32| {
                    *known.entry(state).or_insert_with(|| {
                        let block = blocks.state(zerqon_blocks::StateId(state)).ok()?;
                        tests.iter().position(|(_, test)| test(block))
                    })
                };
                if section.palette().iter().all(|&state| kind(state).is_none())
                    && section
                        .uniform_state()
                        .is_none_or(|state| kind(state).is_none())
                {
                    continue;
                }
                for (index, state) in section.iter().enumerate() {
                    let Some(kind) = kind(state) else {
                        continue;
                    };
                    let index = index as i32;
                    let at = [
                        key.0 * 16 + (index & 15),
                        zerqon_world::MIN_Y + number as i32 * 16 + (index >> 8),
                        key.1 * 16 + (index >> 4 & 15),
                    ];
                    let [dx, dy, dz] =
                        [0, 1, 2].map(|axis| i64::from(at[axis] - from[axis]).pow(2));
                    let distance = dx + dy + dz;
                    if distance <= i64::from(POINT_REACH).pow(2)
                        && best.is_none_or(|(nearest, ..)| distance < nearest)
                    {
                        best = Some((distance, at, kind));
                    }
                }
            }
        }
        Ok(best.map(|(_, at, kind)| (at, tests[kind].0.clone())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rings_reach_every_square_once_from_the_middle_out() {
        let all: Vec<_> = rings(3).collect();
        assert_eq!(all.len(), 49);
        assert_eq!(all.iter().collect::<BTreeSet<_>>().len(), 49);
        assert_eq!(all[0], (0, 0));
        let size = |&(x, z): &(i32, i32)| x.abs().max(z.abs());
        assert!(all.windows(2).all(|pair| size(&pair[0]) <= size(&pair[1])));
    }
}
