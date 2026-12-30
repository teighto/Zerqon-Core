//! Villages, ruins and other buildings of a new world. The buildings come from
//! the files of the official server, which every installation has.
mod jigsaw;
mod library;
mod raise;
mod sites;
mod template;
#[cfg(test)]
mod tests;

use library::Library;
pub(crate) use raise::{Built, Canvas, FEATURES, Newborn};
pub(crate) use sites::{Site, Terrain};
pub(crate) use template::{Mirror, Turn};

use crate::{Result, game_data::GameData};
use library::Adaptation;
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
};
use template::{Bounds, Point};
use uuid::Uuid;
use zerqon_inventory::ItemCatalog;
use zerqon_world::{Chunk, Shaping};

/// The most chunks between the beginning of a structure and its last piece.
const REACH: i32 = 8;
/// How many answers about the grid stay in memory.
const KNOWN: usize = 4096;
/// Over so many blocks the ground rises or falls to a building.
const SLOPE: f64 = 9.0;

/// A cell of the grid of one set.
type Cell = (usize, [i32; 2]);

#[derive(Default)]
struct Known {
    sites: HashMap<Cell, Option<Arc<Site>>>,
    order: VecDeque<Cell>,
}

/// The structure files, which are opened when somebody needs them first.
pub(crate) struct Shelf {
    directory: PathBuf,
    blocks: Arc<zerqon_blocks::Catalog>,
    data: Arc<GameData>,
    items: Arc<ItemCatalog>,
    library: OnceLock<Option<Library>>,
}

impl Shelf {
    pub(crate) fn new(
        directory: PathBuf,
        blocks: Arc<zerqon_blocks::Catalog>,
        data: Arc<GameData>,
        items: Arc<ItemCatalog>,
    ) -> Self {
        Self {
            directory,
            blocks,
            data,
            items,
            library: OnceLock::new(),
        }
    }

    fn library(&self) -> Option<&Library> {
        let open = || {
            let library = Library::open(&self.directory, Arc::clone(&self.blocks), &self.data);
            library
                .inspect_err(|error| tracing::warn!(%error, "Structures are not available"))
                .ok()
        };
        self.library.get_or_init(open).as_ref()
    }
}

pub(crate) struct Builder {
    shelf: Arc<Shelf>,
    world: Uuid,
    seed: u64,
    /// Where players begin. Nothing is built upon this place.
    spawn: Option<Point>,
    known: Mutex<Known>,
    /// The sets that can be anywhere in this land.
    fitting: OnceLock<Vec<usize>>,
}

impl std::fmt::Debug for Builder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Builder({})", self.world)
    }
}

/// How structures change the land that they stand on.
pub(crate) struct Shape {
    /// Buildings with the height of the ground below them.
    beds: Vec<(Bounds, i32)>,
    /// Rock without caves.
    rock: Vec<Bounds>,
    /// No trees here.
    yards: Vec<Bounds>,
}

fn aside(bounds: &Bounds, x: i32, z: i32) -> [i32; 2] {
    [(x, 0), (z, 2)].map(|(at, axis)| (bounds.min[axis] - at).max(at - bounds.max[axis]).max(0))
}

impl Shaping for Shape {
    fn height(&self, x: i64, z: i64, natural: i32) -> i32 {
        let (x, z) = (x as i32, z as i32);
        let mut nearest: Option<(f64, i32)> = None;
        for (bounds, ground) in &self.beds {
            let [dx, dz] = aside(bounds, x, z).map(f64::from);
            let distance = dx.hypot(dz);
            if distance < SLOPE && nearest.is_none_or(|(known, _)| distance < known) {
                nearest = Some((distance, *ground));
            }
        }
        let Some((distance, ground)) = nearest else {
            return natural;
        };
        let part = 1.0 - distance / SLOPE;
        let part = part * part * (3.0 - 2.0 * part);
        natural + (f64::from(ground - natural) * part).round() as i32
    }

    fn solid(&self, x: i64, y: i32, z: i64) -> bool {
        let at = [x as i32, y, z as i32];
        self.rock.iter().any(|bounds| bounds.contains(at))
    }

    fn clear(&self, x: i64, z: i64) -> bool {
        self.yards
            .iter()
            .any(|bounds| aside(bounds, x as i32, z as i32) == [0, 0])
    }
}

impl Shape {
    fn of(sites: &[Arc<Site>]) -> Self {
        let mut shape = Self {
            beds: Vec::new(),
            rock: Vec::new(),
            yards: Vec::new(),
        };
        let wider = |bounds: &Bounds, side: i32, down: i32, up: i32| Bounds {
            min: [
                bounds.min[0] - side,
                bounds.min[1] - down,
                bounds.min[2] - side,
            ],
            max: [
                bounds.max[0] + side,
                bounds.max[1] + up,
                bounds.max[2] + side,
            ],
        };
        for site in sites {
            for piece in &site.pieces {
                if site.adaptation == Adaptation::Buried {
                    shape.rock.push(wider(&piece.bounds, 2, 2, 2));
                    continue;
                }
                // A crown is up to three blocks wide.
                shape.yards.push(wider(&piece.bounds, 3, 0, 0));
                if site.adaptation == Adaptation::Beard && piece.element.rigid() {
                    let ground = piece.bounds.min[1] + piece.ground - 1;
                    shape.beds.push((piece.bounds, ground));
                    shape.rock.push(wider(&piece.bounds, 1, 12, 0));
                }
            }
        }
        shape
    }
}

impl Builder {
    pub(crate) fn on(
        shelf: Option<Arc<Shelf>>,
        world: Uuid,
        seed: u64,
        spawn: Option<Point>,
    ) -> Option<Arc<Self>> {
        Some(Arc::new(Self {
            spawn,
            shelf: shelf?,
            world,
            seed,
            known: Mutex::default(),
            fitting: OnceLock::new(),
        }))
    }

    pub(crate) fn library(&self) -> Option<&Library> {
        self.shelf.library()
    }

    /// The files, if somebody has read them already.
    pub(crate) fn opened(&self) -> Option<&Library> {
        self.shelf.library.get()?.as_ref()
    }

    fn fitting(&self, library: &Library, terrain: &dyn Terrain) -> &[usize] {
        self.fitting.get_or_init(|| {
            let biomes = terrain.biomes();
            let sets = library.sets.iter().enumerate();
            sets.filter(|(_, set)| {
                let mut names = set.structures.iter().map(|(name, _)| name);
                names.any(|name| library.possible(name, &biomes, &self.shelf.data))
            })
            .map(|(index, _)| index)
            .collect()
        })
    }

    fn site(&self, set: usize, cell: [i32; 2], terrain: &dyn Terrain) -> Option<Arc<Site>> {
        let key = (set, cell);
        if let Ok(known) = self.known.lock()
            && let Some(site) = known.sites.get(&key)
        {
            return site.clone();
        }
        let library = self.library()?;
        let sets = &library.sets;
        let found = library.site(&sets[set], cell, self.seed, terrain, &self.shelf.data);
        let site = match found {
            Ok(site) => site
                .and_then(|site| match self.spawn {
                    Some(spawn) => site.beside(spawn),
                    None => Some(site),
                })
                .map(Arc::new),
            Err(error) => {
                tracing::warn!(set = sets[set].name, ?cell, %error, "Could not plan a structure");
                None
            }
        };
        if let Ok(mut known) = self.known.lock() {
            if known.sites.insert(key, site.clone()).is_none() {
                known.order.push_back(key);
            }
            while known.order.len() > KNOWN {
                if let Some(oldest) = known.order.pop_front() {
                    known.sites.remove(&oldest);
                }
            }
        }
        site
    }

    /// Every structure that may change this chunk.
    pub(crate) fn near(&self, x: i32, z: i32, terrain: &dyn Terrain) -> Vec<Arc<Site>> {
        let mut found = Vec::new();
        let Some(library) = self.library() else {
            return found;
        };
        for &index in self.fitting(library, terrain) {
            let placement = &library.sets[index].placement;
            // What stands in every second chunk is small.
            let reach = if placement.spacing <= 2 { 2 } else { REACH };
            let low = placement.cell([x - reach, z - reach]);
            let high = placement.cell([x + reach, z + reach]);
            for cell_x in low[0]..=high[0] {
                for cell_z in low[1]..=high[1] {
                    if let Some(site) = self.site(index, [cell_x, cell_z], terrain) {
                        let slope = SLOPE as i32 + 3;
                        let wide = Bounds {
                            min: site.bounds.min.map(|axis| axis - slope),
                            max: site.bounds.max.map(|axis| axis + slope),
                        };
                        if wide.in_chunk(x, z) {
                            found.push(site);
                        }
                    }
                }
            }
        }
        found
    }

    pub(crate) fn shape(&self, sites: &[Arc<Site>]) -> Shape {
        let mut shape = Shape::of(sites);
        if let Some([x, y, z]) = self.spawn {
            // The ground keeps its height there.
            let place = Bounds {
                min: [x - 2, y, z - 2],
                max: [x + 2, y, z + 2],
            };
            shape.beds.push((place, y - 1));
        }
        shape
    }

    pub(crate) fn canvas(&self, chunks: impl IntoIterator<Item = Chunk>) -> Option<Canvas<'_>> {
        Some(Canvas::new(
            self.library()?,
            &self.shelf.items,
            self.world,
            chunks,
        ))
    }

    /// Builds what belongs into one new chunk.
    pub(crate) fn raise(&self, chunk: Chunk, sites: &[Arc<Site>]) -> (Chunk, Vec<Newborn>) {
        let key = (chunk.x, chunk.z);
        let bare = chunk.clone();
        let Some(mut canvas) = self.canvas([chunk]) else {
            return (bare, Vec::new());
        };
        for site in sites {
            if let Err(error) = canvas.raise(site) {
                tracing::warn!(structure = site.name, chunk = ?key, %error, "Could not build a structure");
                return (bare, Vec::new());
            }
        }
        let built = canvas.chunks.remove(&key);
        (built.unwrap_or(bare), canvas.born)
    }

    /// The nearest of these structures.
    pub(crate) fn locate(
        &self,
        names: &[&str],
        from: [i32; 2],
        terrain: &dyn Terrain,
    ) -> Option<Arc<Site>> {
        let away = |site: &Site| {
            let [x, z] = [0, 1].map(|axis| i64::from(site.chunk[axis] - from[axis]));
            x * x + z * z
        };
        let library = self.library()?;
        let biomes = terrain.biomes();
        let mut names = names.to_vec();
        names.retain(|name| library.possible(name, &biomes, &self.shelf.data));
        let mut best: Option<Arc<Site>> = None;
        for &index in self.fitting(library, terrain) {
            let set = &library.sets[index];
            if !set
                .structures
                .iter()
                .any(|(name, _)| names.contains(&name.as_str()))
            {
                continue;
            }
            let center = set.placement.cell(from);
            for ring in 0..=100 {
                let mut found: Option<Arc<Site>> = None;
                for x in -ring..=ring {
                    let step = if i32::abs(x) == ring {
                        1
                    } else {
                        (2 * ring).max(1)
                    };
                    for z in (-ring..=ring).step_by(step as usize) {
                        let cell = [center[0] + x, center[1] + z];
                        let site = self.site(index, cell, terrain);
                        let site = site.filter(|site| names.contains(&site.name.as_str()));
                        if let Some(site) = site
                            && found.as_ref().is_none_or(|known| away(&site) < away(known))
                        {
                            found = Some(site);
                        }
                    }
                }
                if let Some(site) = found {
                    if best.as_ref().is_none_or(|known| away(&site) < away(known)) {
                        best = Some(site);
                    }
                    break;
                }
            }
        }
        best
    }

    /// Plans a structure for a command, whatever lives there.
    pub(crate) fn plan(
        &self,
        name: &str,
        at: Point,
        seed: u64,
        terrain: &dyn Terrain,
    ) -> Result<Option<Site>> {
        let library = self.library().ok_or("Structures are not available")?;
        let Some(structure) = library.structures.get(name).filter(|_| library.known(name)) else {
            return Ok(None);
        };
        let chunk = [at[0], at[2]].map(|axis| axis.div_euclid(16));
        library.build(structure, chunk, None, seed, terrain)
    }
}
