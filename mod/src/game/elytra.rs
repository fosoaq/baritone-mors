// baritone-rs, the mod: the elytra flight's glue. Written for this project. LGPL-3.0-or-later, see ../CREDITS.md.
//
// The engine's `ElytraProcess` flies from facts (`FlightInput`) and a world (`FlightWorld`); this file gives it both from the game, and does what it answers
// (the view, the jump key, the slot and the right button for a firework). It also fills the engine's octree chunks (`pack_chunk`): the game gives no event
// for a changed block, but a changed chunk is a new `Arc` (copy on write), so a chunk whose `Arc` is not the one packed is packed again.
use super::Game;
use ::baritone::engine::blocks::State;
use ::baritone::engine::elytra::behavior::{FlightInput, StackFacts};
use ::baritone::engine::elytra::flight::{Aabb, FlightWorld};
use ::baritone::engine::elytra::Chunk as NpfChunk;
use ::baritone::engine::look::Rotation;
use ::baritone::engine::pos::Pos;
use ::baritone::engine::process::elytra::{ElytraOut, ElytraProcess};
use ::baritone::engine::process::pathing::Tables;
use ::baritone::engine::settings::ElytraSettings;
use ::baritone::engine::world::known_state;
use horizon_client::motion::PlayerMotion;
use horizon_client_render::chunk::Chunk;
use horizon_client_render::world::World;
use horizon_items::items::ItemStack;
use std::collections::HashMap;
use std::sync::Arc;

/// Chunks packed per tick. A chunk is some 100 000 cells; the first fill of a world takes a while, a changed block only one chunk.
const PACK_PER_TICK: usize = 24;

/// Everything the elytra flight keeps between ticks.
pub struct Elytra {
    pub process: ElytraProcess,
    /// Per state id: whether the octree counts it as solid (`!isAir`, mushrooms aside).
    solid: Vec<bool>,
    /// The chunks that were packed, as the `Arc` they were packed from.
    packed: HashMap<(i32, i32), Arc<Chunk>>,
    /// The seed is not known: `elytraPredictTerrain` is off for this flight (`ElytraCommand.gatekeep`).
    pub predict_off: bool,
}

impl Elytra {
    pub fn new() -> Elytra {
        Elytra { process: ElytraProcess::new(), solid: Vec::new(), packed: HashMap::new(), predict_off: false }
    }

    pub fn is_active(&self) -> bool {
        self.process.is_active()
    }

    /// Forget what was packed: the next ticks pack every loaded chunk again (`repackChunks`).
    pub fn repack(&mut self) {
        self.packed.clear();
    }

    fn refresh_solid(&mut self, tables: &Tables) {
        if self.solid.len() != tables.states.len() {
            self.solid = tables.states.iter().map(|s| !s.air && s.name != "red_mushroom" && s.name != "brown_mushroom").collect();
            self.packed.clear();
        }
    }

    /// Packs the chunks the game has that are new or changed, the nearest to the player first, up to `PACK_PER_TICK`. Answers how many are left.
    fn pack_some(&mut self, game: &Game<'_>, tables: &Tables, player: (i32, i32)) -> usize {
        let Some(npf) = self.process.npf().cloned() else {
            return 0;
        };
        self.refresh_solid(tables);
        // chunks the game dropped are dropped here as well
        self.packed.retain(|k, _| game.world.chunks.contains_key(k));
        let mut todo: Vec<((i32, i32), &Arc<Chunk>)> = game
            .world
            .chunks
            .iter()
            .filter(|(k, c)| self.packed.get(*k).is_none_or(|p| !Arc::ptr_eq(p, c)) || !npf.has_chunk(k.0, k.1))
            .map(|(k, c)| (*k, c))
            .collect();
        let left = todo.len().saturating_sub(PACK_PER_TICK);
        todo.sort_by_key(|(k, _)| {
            let (dx, dz) = (i64::from(k.0 - player.0), i64::from(k.1 - player.1));
            dx * dx + dz * dz
        });
        let (air, limit) = (game.world.air.0 as usize, tables.states.len());
        for (key, chunk) in todo.into_iter().take(PACK_PER_TICK) {
            npf.insert_chunk(key.0, key.1, pack_chunk(chunk, &self.solid, air, limit));
            self.packed.insert(key, Arc::clone(chunk));
        }
        left
    }
}

/// The octree of a game chunk.
fn pack_chunk(chunk: &Chunk, solid: &[bool], air: usize, limit: usize) -> NpfChunk {
    let mut out = NpfChunk::new();
    let mut cells = [0u32; 4096];
    for (i, section) in chunk.sections.iter().enumerate().take(24) {
        if section.is_uniform(air as u32) {
            continue;
        }
        section.unpack(&mut cells);
        let is_solid = |v: u32| solid.get(known_state(v as usize, limit, air)).copied().unwrap_or(false);
        let first = is_solid(cells[0]);
        if cells.iter().all(|v| is_solid(*v) == first) {
            if first {
                out.fill_section(i, true);
            }
            continue;
        }
        for (n, v) in cells.iter().enumerate() {
            if is_solid(*v) {
                let (x, y, z) = ((n & 15) as i32, (n >> 8) as i32, ((n >> 4) & 15) as i32);
                out.set_block(x, i as i32 * 16 + y, z, true);
            }
        }
    }
    out
}

/// `FlightWorld` over the game's world and the block table.
struct GameFlightWorld<'a> {
    world: &'a World,
    tables: &'a Tables,
    air: usize,
}

impl FlightWorld for GameFlightWorld<'_> {
    fn state(&self, x: i32, y: i32, z: i32) -> &State {
        let id = known_state(self.world.block(x, y, z).0 as usize, self.tables.states.len(), self.air);
        &self.tables.states[id]
    }
    fn chunk_loaded(&self, cx: i32, cz: i32) -> bool {
        self.world.chunks.contains_key(&(cx, cz))
    }
    fn motion_blocking_height(&self, x: i32, z: i32) -> i32 {
        let bottom = self.world.bottom_y();
        let mut y = self.world.top_y() - 1;
        while y >= bottom {
            if !self.state(x, y, z).air {
                return y + 1;
            }
            y -= 1;
        }
        bottom
    }
    fn min_y(&self) -> i32 {
        self.world.bottom_y()
    }
    fn max_y(&self) -> i32 {
        self.world.top_y() - 1
    }
}

fn stack_facts(game: &Game<'_>, stack: &Option<ItemStack>) -> StackFacts {
    let Some(st) = stack.as_ref().filter(|s| s.count > 0) else {
        return StackFacts::default();
    };
    let name = st.item.strip_prefix("minecraft:").unwrap_or(&st.item);
    let firework_boost = (name == "firework_rocket")
        .then(|| match st.extra.as_ref().and_then(|e| e.fireworks.as_ref()) {
            None => Some(1),
            Some((duration, explosions)) => explosions.is_empty().then_some(i32::from(*duration)),
        })
        .flatten();
    StackFacts {
        elytra: name == "elytra",
        damage: st.damage as i32,
        max_damage: game.items().get(&st.item).map_or(0, |i| i.max_damage as i32),
        count: st.count as i32,
        firework_boost,
    }
}

/// What one tick of the flight does to the game.
pub struct Applied {
    pub out: ElytraOut,
    /// The jump and sneak keys for the next movement.
    pub jump: bool,
    pub sneak: bool,
    pub use_item: bool,
}

/// Reads the facts of the game and hands them to `f` with whether the level is the nether and its height in blocks. `None` when there is no player.
fn with_input<R>(game: &Game<'_>, tables: &Tables, now_ms: i64, f: impl FnOnce(&FlightInput<'_>, bool, i32) -> R) -> Option<R> {
    let p: &PlayerMotion = game.player.as_ref()?;
    let (pos, motion) = ([p.position.x, p.position.y, p.position.z], [p.velocity.x, p.velocity.y, p.velocity.z]);
    let (half, height) = (f64::from(p.dimensions.width) / 2.0, f64::from(p.dimensions.height));
    let main: Vec<StackFacts> = (0..36).map(|i| stack_facts(game, game.inventory.get(i).unwrap_or(&None))).collect();
    let chest = {
        let c = stack_facts(game, &game.armor[1]);
        c.elytra.then_some(c)
    };
    let world = GameFlightWorld { world: &game.world, tables, air: game.world.air.0 as usize };
    let input = FlightInput {
        world: &world,
        pos,
        motion,
        bounding_box: Aabb { min: [pos[0] - half, pos[1], pos[2] - half], max: [pos[0] + half, pos[1] + height, pos[2] + half] },
        rotation: Rotation::new(game.yaw, game.pitch),
        mouse_sensitivity: f64::from(game.settings.sensitivity),
        fall_flying: p.fall_flying,
        on_ground: p.ground.on_ground,
        in_lava: p.is_in_lava(),
        horizontal_collision: p.collision.horizontal,
        vertical_collision: p.collision.vertical,
        attached_firework_age: game.rockets.iter().find(|r| r.attached).map(|r| r.life),
        chest,
        main: &main,
        now_ms,
    };
    Some(f(&input, game.dim.id() == "minecraft:the_nether", game.world.top_y() - game.world.bottom_y()))
}

/// One tick: the facts are read, the process runs, the view and the slot are set. `None` when there is no player. What the user is told goes to `messages`.
pub fn tick(e: &mut Elytra, game: &mut Game<'_>, tables: &Tables, settings: &ElytraSettings, mouse_sensitivity: f64, now_ms: i64, walk: &::baritone::engine::process::WalkView, messages: &mut Vec<String>) -> Option<Applied> {
    let out = with_input(game, tables, now_ms, |input, nether, height| e.process.tick(input, settings, nether, height, walk))?;
    messages.extend(out.flight.messages.iter().cloned());
    if let Some(target) = out.flight.rotation {
        let next = ::baritone::engine::look::AimProcessor::new(mouse_sensitivity).peek_rotation(Rotation::new(game.yaw, game.pitch), target);
        game.yaw = next.yaw;
        game.pitch = next.pitch;
    }
    if let Some(slot) = out.flight.select_slot {
        game.selected = slot.min(8);
    }
    let player = game.player.as_ref().map_or((0, 0), |p| ((p.position.x.floor() as i32) >> 4, (p.position.z.floor() as i32) >> 4));
    if e.process.repack_wanted {
        e.process.repack_wanted = false;
        e.repack();
    }
    e.pack_some(game, tables, player);
    let (jump, sneak, use_item) = (out.flight.jump, out.sneak, out.flight.use_item);
    Some(Applied { out, jump, sneak, use_item })
}

/// `pathTo(BlockPos)`: starts a flight to `destination`.
pub fn start(e: &mut Elytra, game: &Game<'_>, tables: &Tables, settings: &ElytraSettings, destination: Pos, now_ms: i64) -> Result<(), String> {
    with_input(game, tables, now_ms, |input, nether, height| e.process.path_to(input, settings, nether, height, destination)).unwrap_or_else(|| Err("Not in a world.".to_string()))
}

/// `resetState`: the same flight again from the start.
pub fn reset(e: &mut Elytra, game: &Game<'_>, tables: &Tables, settings: &ElytraSettings, now_ms: i64) -> Result<(), String> {
    with_input(game, tables, now_ms, |input, nether, height| e.process.reset_state(input, settings, nether, height)).ok_or_else(|| "Not in a world.".to_string())
}
