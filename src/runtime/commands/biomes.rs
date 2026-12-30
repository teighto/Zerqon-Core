//! /fillbiome.
use super::{
    execute::outcome,
    select::{block_place, namespaced},
    *,
};
use crate::runtime::{
    biomes::{Cells, by_chunk},
    rules::Rule,
};
use zerqon_world::ChunkKey;

impl State {
    pub(super) async fn fillbiome_command(
        &self,
        source: CommandSource<'_>,
        command: &Builtin,
        args: &[String],
    ) -> Result<Vec<String>> {
        let frame = self.frame(source)?;
        let Some((corners, [biome, rest @ ..])) = args.split_at_checked(6) else {
            return usage(command);
        };
        let data = self.data.as_ref().ok_or("Biomes are unavailable")?;
        let unknown = |kind: &str, id: &str| {
            format!("Can't find {kind} '{id}' of type 'minecraft:worldgen/biome'")
        };
        let biome = namespaced(biome);
        let number = data
            .biome_number(&biome)
            .ok_or_else(|| unknown("element", &biome))?;
        let filter = match rest {
            [] => None,
            [word, filter] if word == "replace" => {
                let tag = filter.starts_with('#');
                let id = namespaced(filter.trim_start_matches('#'));
                if !data.biome_names().any(|name| data.is_biome(name, &id, tag)) {
                    let kind = if tag { "tag" } else { "element" };
                    return Err(unknown(kind, &id).into());
                }
                Some((id, tag))
            }
            _ => return usage(command),
        };
        let [a, b] = [&corners[..3], &corners[3..]].map(|corner| block_place(&frame, corner));
        // Only whole cells of four blocks have a biome.
        let [a, b] = [a?, b?].map(|corner| corner.map(|axis| axis.div_euclid(4) * 4));
        let min: [i32; 3] = std::array::from_fn(|axis| a[axis].min(b[axis]));
        let max: [i32; 3] = std::array::from_fn(|axis| a[axis].max(b[axis]));
        let volume: i64 = (0..3)
            .map(|axis| i64::from(max[axis]) - i64::from(min[axis]) + 1)
            .fold(1, i64::saturating_mul);
        let most = self.players.rules.get(Rule::BlockLimit);
        let most = i64::from(most.min(super::blocks::LIMIT));
        if volume > most {
            return Err(format!(
                "Too many blocks in the specified volume (maximum {most}, but specified {volume})"
            )
            .into());
        }
        let world = self.world_in(frame.dimension).ok_or("World unavailable")?;
        if !frame.dimension.contains_y(min[1]) || !frame.dimension.contains_y(max[1]) {
            return Err(super::blocks::NOT_LOADED.into());
        }
        let along = |axis: usize| (min[axis]..=max[axis]).step_by(4);
        let cells =
            along(1).flat_map(|y| along(2).flat_map(move |z| along(0).map(move |x| [x, y, z])));
        let name: Arc<str> = biome.as_str().into();
        let mut changed = 0;
        for ((x, z), cells) in by_chunk(cells) {
            let chunk = world.chunk(x, z).await?;
            let fits = |at: &[i32; 3]| {
                let old = world.biome_of(&chunk, *at);
                let known = data.biome_name(old).unwrap_or_default();
                old != number
                    && filter
                        .as_ref()
                        .is_none_or(|(id, tag)| data.is_biome(known, id, *tag))
            };
            let cells: Cells = cells
                .into_iter()
                .filter(fits)
                .map(|at| (at, Arc::clone(&name)))
                .collect();
            if !cells.is_empty() {
                changed += cells.len();
                world.paint(ChunkKey { x, z }, cells).await?;
            }
        }
        if changed == 0 {
            return Err("No biome entries were changed".into());
        }
        outcome(changed);
        let [[x0, y0, z0], [x1, y1, z1]] = [min, max];
        Ok(vec![format!(
            "{changed} biome entry/entries set between {x0}, {y0}, {z0} and {x1}, {y1}, {z1}"
        )])
    }
}
