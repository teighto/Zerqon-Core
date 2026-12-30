//! /place and the structures of /locate.
use super::{
    select::{Frame, block_place, namespaced},
    *,
};
use crate::structures::{Built, Mirror, Site, Turn};
use uuid::Uuid;

type Pos = [i32; 3];

/// A structure may cover so many chunks.
const MOST_CHUNKS: usize = 400;

fn key(name: &str) -> &str {
    name.trim_start_matches("minecraft:")
}

fn shown([x, y, z]: Pos) -> String {
    format!("{x}, {y}, {z}")
}

impl State {
    /// Where an eye of ender flies to from here.
    pub(crate) async fn eye_target(
        &self,
        dimension: Dimension,
        from: [f64; 3],
    ) -> Result<Option<[f64; 3]>> {
        let Some(world) = self.world_in(dimension) else {
            return Ok(None);
        };
        let Some(builder) = world.architect().filter(|_| world.has_structures()) else {
            return Ok(None);
        };
        let (builder, land) = (Arc::clone(builder), Arc::clone(world));
        world
            .execute(move || {
                let library = builder.library().ok_or("Structures are unavailable")?;
                let names = library.named("#minecraft:eye_of_ender_located");
                let chunk = [from[0], from[2]].map(|axis| (axis.floor() as i32).div_euclid(16));
                let site = builder.locate(&names, chunk, &land.land());
                Ok(site.map(|site| {
                    let [x, z] = site.chunk.map(|axis| f64::from(axis * 16));
                    [x, 0.0, z]
                }))
            })
            .await
    }

    pub(crate) fn is_portal_frame(
        &self,
        dimension: Dimension,
        at: zerqon_inventory::BlockPosition,
    ) -> Result<bool> {
        let (Some(world), Some(blocks)) = (self.world_in(dimension), &self.blocks) else {
            return Ok(false);
        };
        let index = world.chunk_index()?;
        let chunk = index.get(&(at.x.div_euclid(16), at.z.div_euclid(16)));
        let state = chunk.and_then(|chunk| {
            chunk.get_block(at.x.rem_euclid(16) as u8, at.y, at.z.rem_euclid(16) as u8)
        });
        let state = state.and_then(|id| blocks.state(zerqon_blocks::StateId(id)).ok());
        Ok(state.is_some_and(|block| block.key() == "minecraft:end_portal_frame"))
    }

    /// The nearest structure of this name or tag: where it is and what it is called.
    pub(super) async fn nearest_structure(
        &self,
        world: &Arc<World>,
        from: Pos,
        id: &str,
        tag: bool,
    ) -> Result<(Pos, String)> {
        let builder = Arc::clone(world.architect().ok_or("Structures are unavailable")?);
        let asked = if tag { format!("#{id}") } else { id.to_owned() };
        let natural = world.has_structures();
        let land = Arc::clone(world);
        let wanted = asked.clone();
        let found = world
            .execute(move || {
                let library = builder.library().ok_or("Structures are unavailable")?;
                let names = library.named(&wanted);
                if names.is_empty() {
                    return Err(format!("There is no structure with type \"{wanted}\"").into());
                }
                let chunk = [from[0], from[2]].map(|axis| axis.div_euclid(16));
                let site = builder.locate(&names, chunk, &land.land());
                Ok(site.filter(|_| natural).map(|site| {
                    let [x, z] = site.chunk.map(|axis| axis * 16);
                    ([x, from[1], z], format!("minecraft:{}", site.name))
                }))
            })
            .await?;
        found.ok_or_else(|| format!("Could not find a structure of type \"{asked}\" nearby").into())
    }

    pub(super) async fn place_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let frame = self.frame(source)?;
        let world = self.world_in(frame.dimension).ok_or("Unknown world")?;
        let Some((kind, rest)) = args.split_first() else {
            return usage(command);
        };
        let place = |frame: &Frame, words: &[String]| -> Result<Pos> {
            let at = if words.is_empty() {
                frame.xyz.map(|axis| axis.floor() as i32)
            } else {
                block_place(frame, words)?
            };
            if !frame.dimension.contains_y(at[1]) {
                return Err("That position is not loaded".into());
            }
            Ok(at)
        };
        let builder = Arc::clone(world.architect().ok_or("Structures are unavailable")?);
        let seed = Uuid::new_v4().as_u64_pair().1;
        let line = match (kind.as_str(), rest) {
            ("structure", [name, at @ ..]) if matches!(at.len(), 0 | 3) => {
                let at = place(&frame, at)?;
                let id = namespaced(name);
                let (land, wanted) = (Arc::clone(world), id.clone());
                let site = world
                    .execute(move || {
                        let library = builder.library().ok_or("Structures are unavailable")?;
                        if library.named(&wanted).is_empty() {
                            return Err(
                                format!("There is no structure with type \"{wanted}\"").into()
                            );
                        }
                        builder.plan(key(&wanted), at, seed, &land.land())
                    })
                    .await?;
                let site = site.ok_or("Failed to place structure")?;
                self.raise(world, site).await?;
                format!("Generated structure \"{id}\" at {}", shown(at))
            }
            ("jigsaw", [pool, target, depth, at @ ..]) if matches!(at.len(), 0 | 3) => {
                let at = place(&frame, at)?;
                let id = namespaced(pool);
                let target = namespaced(target);
                let depth = depth
                    .parse()
                    .ok()
                    .filter(|depth| (1..=20).contains(depth))
                    .ok_or("The depth must be between 1 and 20")?;
                let (land, wanted) = (Arc::clone(world), id.clone());
                let site = world
                    .execute(move || {
                        let library = builder.library().ok_or("Structures are unavailable")?;
                        if !library.has_pool(&wanted) {
                            return Err(format!(
                                "There is no template pool with type \"{wanted}\""
                            )
                            .into());
                        }
                        let land = land.land();
                        library.puzzle(key(&wanted), &target, depth, at, seed, &land)
                    })
                    .await?;
                let site = site.ok_or("Failed to generate jigsaw")?;
                self.raise(world, site).await?;
                format!("Generated jigsaw at {}", shown(at))
            }
            ("template", [name, rest @ ..]) => {
                let (at, rest) = rest.split_at(rest.len().min(3));
                if !matches!(at.len(), 0 | 3) || rest.len() > 5 {
                    return usage(command);
                }
                let at = place(&frame, at)?;
                let id = namespaced(name);
                let turn = match rest.first().map_or("none", String::as_str) {
                    "none" => Turn(0),
                    "clockwise_90" => Turn(1),
                    "180" => Turn(2),
                    "counterclockwise_90" => Turn(3),
                    other => return Err(format!("Invalid rotation '{other}'").into()),
                };
                let mirror = match rest.get(1).map_or("none", String::as_str) {
                    "none" => Mirror::None,
                    "front_back" => Mirror::FrontBack,
                    "left_right" => Mirror::LeftRight,
                    other => return Err(format!("Invalid mirror '{other}'").into()),
                };
                let whole = rest.get(2).map_or(Ok(1.0), |word| word.parse());
                let whole = whole.ok().filter(|share| (0.0..=1.0).contains(share));
                let whole = whole.ok_or("The integrity must be between 0 and 1")?;
                let seed = match rest.get(3) {
                    Some(word) => word.parse::<i32>().map_err(|_| "Invalid seed")? as u64,
                    None => 0,
                };
                if rest.get(4).is_some_and(|word| word != "strict") {
                    return usage(command);
                }
                let wanted = id.clone();
                let site = world
                    .execute(move || {
                        let library = builder.library().ok_or("Structures are unavailable")?;
                        if !library.has_template(&wanted) {
                            return Err(format!("There is no template with ID \"{wanted}\"").into());
                        }
                        library.single(key(&wanted), at, turn, mirror, whole, seed)
                    })
                    .await?;
                self.raise(world, site).await?;
                format!("Loaded template \"{id}\" at {}", shown(at))
            }
            ("feature", [name, at @ ..]) if matches!(at.len(), 0 | 3) => {
                let at = place(&frame, at)?;
                let id = namespaced(name);
                if !crate::structures::FEATURES.contains(&key(&id)) {
                    return Err(format!("There is no feature with type \"{id}\"").into());
                }
                let chunks = [at[0], at[2]].map(|axis| axis.div_euclid(16));
                let around = (-1..=1).flat_map(|x| (-1..=1).map(move |z| (x, z)));
                let around = around.map(|(x, z)| (chunks[0] + x, chunks[1] + z));
                let name = key(&id).to_owned();
                let built = self
                    .draw(world, around.collect(), move |canvas| {
                        canvas.grow(&name, at, seed)
                    })
                    .await?;
                if built == 0 {
                    return Err("Failed to place feature".into());
                }
                format!("Placed \"{id}\" at {}", shown(at))
            }
            _ => return usage(command),
        };
        Ok(vec![line])
    }

    async fn raise(&self, world: &Arc<World>, site: Site) -> Result<usize> {
        let chunks: Vec<_> = site.chunks().take(MOST_CHUNKS + 1).collect();
        if chunks.len() > MOST_CHUNKS {
            return Err("The structure is too large".into());
        }
        self.draw(world, chunks, move |canvas| canvas.raise(&site))
            .await
    }

    /// Lets something build into chunks that exist, and says how many blocks changed.
    async fn draw(
        &self,
        world: &Arc<World>,
        around: Vec<(i32, i32)>,
        work: impl FnOnce(&mut crate::structures::Canvas<'_>) -> Result<()> + Send + 'static,
    ) -> Result<usize> {
        let mut chunks = Vec::with_capacity(around.len());
        for (x, z) in around {
            chunks.push(world.chunk(x, z).await?);
        }
        let builder = Arc::clone(world.architect().ok_or("Structures are unavailable")?);
        let built = world
            .execute(move || {
                let copies = chunks.iter().map(|chunk| zerqon_world::Chunk::clone(chunk));
                let mut canvas = builder.canvas(copies).ok_or("Structures are unavailable")?;
                work(&mut canvas)?;
                Ok(canvas.finish(&chunks))
            })
            .await?;
        let Built {
            blocks,
            records,
            born,
        } = built;
        let changed = world.edit_many(blocks).await?;
        for (at, state, record) in records {
            world.change_record(at, state, move |_| Ok(record)).await?;
        }
        world.keep_newborn(born)?;
        Ok(changed)
    }

    /// The names of structures and their parts, for completions.
    pub(super) fn known_structures(&self, known: &mut crate::packets::commands::Known) {
        let Some(builder) = self.world.as_ref().and_then(|world| world.architect()) else {
            return;
        };
        let Some(library) = builder.opened() else {
            // The files are read once, away from the connection.
            let builder = Arc::clone(builder);
            tokio::task::spawn_blocking(move || {
                builder.library();
            });
            return;
        };
        let full = |name: &str| format!("minecraft:{name}");
        known.structures = library.names().map(full).collect();
        known.structure_tags = library
            .tags()
            .map(|tag| format!("#minecraft:{tag}"))
            .collect();
        known.pools = library.pools().map(full).collect();
        known.templates = library
            .template_names("")
            .iter()
            .map(|name| full(name))
            .collect();
        known.features = crate::structures::FEATURES
            .iter()
            .map(|name| full(name))
            .collect();
    }
}
