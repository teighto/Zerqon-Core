# zerqon-entities

Bounded simulation with persisted identities and movement for pigs, cows, sheep, chickens, zombies, spiders, creepers, skeletons, zombified piglins and endermen. Terrain collision uses the static boxes from `zerqon-blocks`, including slabs, stairs and shapes that extend outside their block cell.

Animal feeding uses `feed`: an adult enters love mode for 600 ticks, while feeding a baby advances its age by the original 26.3 feeding formula. It does not heal health. After 60 courtship ticks and within three blocks, `breeding_pairs` returns eligible pairs. The caller allocates a unique child identity, calls `breed` and persists the child and both parents before publishing changes. A new child starts at age -24,000; parents enter a 6,000-tick cooldown. Babies use half-size collision/navigation and emit age metadata when they grow up.

Snapshot schema 2 saves signed age, forced age and love time. Schema 1 adult snapshots still load; older server versions reject newly saved schema 2. Timers advance during entity simulation, not while the server is stopped. Breeding experience orbs and inherited animal variants are not implemented.

Call `EntityWorld::tick` once per server tick at 20 Hz. Positions describe the center of the feet; velocities are blocks per tick. The caller allocates globally unique positive entity IDs and UUIDs and supplies a synchronous `WorldQuery` view. `spawn` validates identity, capacity and space. `tick` returns changes for the caller to transmit. `AttackPlayer` requests damage; the caller owns player health. Mob damage goes through `damage`, which returns health and removal changes.

Natural spawning is opt-in through `try_natural_spawn`. Each call tries at most eight locations, respects the cap and distance from players, and allocates an identity after finding supported space. `hostile_allowed` is a caller policy, not a daylight or light-level calculation. `nearby` uses 16-block buckets and accepts radii up to 128 blocks.

`WorldQuery::block_collision` supplies empty space, a full cube, a borrowed static shape, unavailable terrain or unsupported physics. The default adapts existing `block_solid` implementations for worlds made of full cubes. The server's `ChunkView` uses the shape catalog directly. `surface_height` supports fractional surfaces; natural spawning also checks actual support before allocating an entity identity.

Movement sweeps the entire requested displacement. Vertical clipping runs first, followed by the larger horizontal component. Each block's shape stays grouped so the original epsilon rules are preserved. Grounded mobs can step up to their default 0.6-block limit when there is enough headroom. Scratch buffers are reused across mobs.

`move_mob` reads block-local geometry through `WorldQuery`. `clip_shapes` preserves supplied voxel-shape groups; `clip_motion` treats each supplied box as a separate collider. Static block boxes must fit the reviewed 26.3 local-coordinate range, -0.25 through 1.5.

Queries are limited to 4,096 block cells and 4,096 collision boxes, with at most 64 boxes per block. Movement inputs must be finite and at most 32 blocks per axis per call. Runtime gravity and movement use much smaller velocities.

Unavailable terrain and unsupported dynamic geometry stop the affected mob's physics. A `PhysicsBlocked` event is emitted when the reason changes. Restoring supported terrain lets the mob resume. Water has basic buoyancy and drag. The current server view rejects other fluid states, including waterlogged blocks.

Ground routes use a bounded A* search with a min-priority frontier, a 24-block horizontal radius, at most 256 expanded cells and 1,024 discovered cells per search. Routes are capped at 128 waypoints. Scratch storage is reused, and all cached terrain is discarded when a new search starts. Each tick allows up to 16 searches, including searches followed by a failed movement. For larger groups, the first opportunity rotates by 16 positions in entity ID order. Neighbors for contact checks come from a separate 4-block grid built from start-of-tick positions.

The `WorldQuery::hazardous_ground` hook excludes damaging locations from standing candidates and route smoothing. The server checks fire, lit campfires, magma, lava, cacti, powder snow, wither roses and mature or growing berry bushes. The default suits worlds without hazards. Movement and external impulses remain subject to normal collision rules.

Hostile mobs acquire visible attackable targets and retain them through temporary cover. After 60 consecutive missed visibility checks a non-neutral hostile releases its target. Skeletons cancel drawing when the target changes. Neutral anger, melee cooldowns and Enderman gaze checks use their own rules.

`snapshot` retains tick count, random state, velocities and AI cooldowns. Floats serialize as IEEE bit patterns so a JSON round trip preserves the next simulation step. `restore` rejects invalid coordinates, health, duplicate identities and unsupported schemas. File size limits and atomic replacement belong to the caller. Determinism is tested within the same target and build.

Flight, aquatic and amphibious routing, a dedicated climbing planner, riding, most equipment and complete block-specific effects remain unsupported. Spiders climb on horizontal collision. Land mobs can jump up one block and plan descents up to three blocks. These behaviors have not been compared against a reference 1.21.11 server.

## Checks

```sh
cargo test -p zerqon-entities --locked
python scripts/test-entity-physics.py
cargo test -p zerqon-entities --release measure_one_thousand_entities_on_flat_ground --locked -- --ignored --nocapture
cargo test -p zerqon-entities --release --locked --lib --test navigation_load -- --ignored --nocapture
```

The collision fixtures are described in [tools/entity-physics](../../tools/entity-physics/README.md). The [navigation measurements](../../docs/benchmarks/entity-navigation.md) cover the simulation on synthetic maps and exclude network traffic, plugins and world storage.

## По-русски

Симуляция поддерживает 10 типов мобов. Они учитывают форму блоков, приземляются на половину плиты и поднимаются по ступеням при достаточной высоте потолка.

За тик выполняется до 16 поисков пути. Начало очереди сдвигается на 16 позиций, чтобы мобы с большими идентификаторами тоже получали маршруты. Если нужный чанк недоступен или геометрия блока не поддерживается, моб останавливается до появления подходящих данных. Для воды реализованы базовая плавучесть и сопротивление движению. Отдельных алгоритмов полёта, плавания и лазания по стенам пока нет.
