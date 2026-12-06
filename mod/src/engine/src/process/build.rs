// Ported from cabaletta/baritone at 1b8e87c: src/main/java/baritone/process/BuilderProcess.java (and its inner classes BuilderCalculationContext, Placement,
// GoalAdjacent, GoalPlace, GoalBreak, JankyGoalComposite, which are `Bcc`, `Placement` and the `Goal` variants of the same names). LGPL-3.0-or-later, see lib.rs.
//
// The process works on state ids. What upstream asks the game about a block it is about to place (`Block.getStateForPlacement`, `canSurvive`,
// `placementPlausible`, collision shapes) is answered by the model of [`state_for_placement`] (docs/deviations.md D45); the server has the last word.
use super::custom_goal::{PathingCommand, PathingCommandType};
use super::pathing::Tables;
use crate::blockmeta::BlockIndex;
use crate::blocks::Direction;
use crate::config::Config;
use crate::costs::COST_INF;
use crate::exec::helper::{is_looking_at, reachable};
use crate::exec::movements::Env;
use crate::exec::state::Controls;
use crate::goals::Goal;
use crate::inventory::SlotInfo;
use crate::look::{calc_rotation_from_vec3d, Rotation, Vec3};
use crate::movement::helper::{possibly_flowing, Border, CostHooks};
use crate::pos::Pos;
use crate::raytrace::{infer_sneaking_eye_position, ray_trace_towards};
use crate::schematic::{FillSchematic, ISchematic, MirroredSchematic, RotatedSchematic, SubstituteSchematic};
use crate::settings::BuildSettings;
use crate::world::WorldView;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// `ORIENTATION_PROPS`: upstream lists the property objects; here they are told apart by name (docs/deviations.md D45).
const ORIENTATION_PROPS: [&str; 10] = ["axis", "facing", "half", "shape", "north", "east", "south", "west", "up", "open"];

/// What `Block.getStateForPlacement` makes of a block item used on a face: the block's default state with the properties a placement sets. `face` is
/// the face of the block clicked (`BlockHitResult.getDirection`), `hit_y` how far up that block the click is (0 to 1), and the yaw and pitch the player's.
pub fn state_for_placement(index: &BlockIndex, block: &str, face: Direction, hit_y: f64, yaw: f32, pitch: f32) -> Option<usize> {
    let default = index.default_state(block)?;
    let names: Vec<&str> = index.props_of(default).iter().map(|(k, _)| k.as_str()).collect();
    if names.is_empty() {
        return Some(default);
    }
    let values = |prop: &str| -> Vec<&str> {
        let mut v: Vec<&str> = index.states_of(block).map(|ids| ids.iter().filter_map(|&i| index.prop_of(i, prop)).collect()).unwrap_or_default();
        v.sort_unstable();
        v.dedup();
        v
    };
    // the horizontal direction the player looks along: yaw 0 is south, 90 west, 180 north, 270 east
    let looking = match (((yaw / 90.0) + 0.5).floor() as i32).rem_euclid(4) {
        0 => "south",
        1 => "west",
        2 => "north",
        _ => "east",
    };
    let opposite = |d: &str| match d {
        "south" => "north",
        "north" => "south",
        "west" => "east",
        "east" => "west",
        "up" => "down",
        _ => "up",
    };
    let top = face == Direction::Down || (face != Direction::Up && hit_y > 0.5);
    let mut props: Vec<(String, String)> = Vec::new();
    for name in &names {
        let vals = values(name);
        let set = |v: &str| (name.to_string(), v.to_string());
        match *name {
            "facing" => {
                let dir = if vals.contains(&"up") && vals.contains(&"down") {
                    // `getNearestLookingDirection().getOpposite()`
                    if pitch < -45.0 {
                        opposite("up")
                    } else if pitch > 45.0 {
                        opposite("down")
                    } else {
                        opposite(looking)
                    }
                } else {
                    opposite(looking)
                };
                if vals.contains(&dir) {
                    props.push(set(dir));
                }
            }
            "axis" => {
                let axis = match face {
                    Direction::Up | Direction::Down => "y",
                    Direction::North | Direction::South => "z",
                    _ => "x",
                };
                if vals.contains(&axis) {
                    props.push(set(axis));
                }
            }
            "half" if vals.contains(&"top") => props.push(set(if top { "top" } else { "bottom" })),
            "type" if vals.contains(&"top") && vals.contains(&"bottom") => props.push(set(if top { "top" } else { "bottom" })),
            "rotation" if vals.len() == 16 => {
                let r = (((yaw + 180.0) * 16.0 / 360.0 + 0.5).floor() as i32) & 15;
                props.push(set(&r.to_string()));
            }
            _ => {}
        }
    }
    index.state_with(block, &props)
}

/// The block an item places, as `BlockItem.getBlock`: the block with the item's own name (docs/deviations.md D45).
fn block_of_item(index: &BlockIndex, slot: &SlotInfo) -> Option<String> {
    if slot.is_empty() || index.default_state(&slot.item).is_none() {
        return None;
    }
    Some(slot.item.clone())
}

/// `BuilderProcess.approxPlaceable`: for each of `size` slots the state its block would have placed on the top of the block at the feet, or air.
pub fn approx_placeable(index: &BlockIndex, slots: &[SlotInfo], size: usize, yaw: f32, pitch: f32, air: usize) -> Vec<usize> {
    (0..size)
        .map(|i| {
            slots.get(i).and_then(|s| block_of_item(index, s)).and_then(|b| state_for_placement(index, &b, Direction::Up, 0.0, yaw, pitch)).unwrap_or(air)
        })
        .collect()
}

/// The rules of `BuilderProcess.valid` and `sameBlockstate` over a block table: shared with the worker thread, so everything is owned.
#[derive(Clone)]
pub struct Rules {
    pub s: Arc<BuildSettings>,
    pub index: Arc<BlockIndex>,
    pub tables: Arc<Tables>,
}

impl Rules {
    fn air(&self, id: usize) -> bool {
        self.tables.states[id].air
    }

    /// `BuilderProcess.sameBlockstate`: this function.
    /// `BuilderProcess.sameBlockstate`.
    pub fn same_blockstate(&self, first: usize, second: usize) -> bool {
        if self.index.block_of(first) != self.index.block_of(second) {
            return false;
        }
        let ignore_dir = self.s.build_ignore_direction;
        let ignored = &self.s.build_ignore_properties;
        if !ignore_dir && ignored.is_empty() {
            return first == second;
        }
        for (name, value) in self.index.props_of(first) {
            if self.index.prop_of(second, name) != Some(value.as_str()) && !(ignore_dir && ORIENTATION_PROPS.contains(&name.as_str())) && !ignored.contains(name) {
                return false;
            }
        }
        true
    }

    /// `BuilderProcess.containsBlockState`: this function.
    /// `BuilderProcess.containsBlockState`.
    pub fn contains_blockstate(&self, states: &[usize], state: usize) -> bool {
        states.iter().any(|&t| self.same_blockstate(t, state))
    }

    /// `BuilderProcess.valid`: `desired` is `None` outside the schematic.
    pub fn valid(&self, current: usize, desired: Option<usize>, item_verify: bool) -> bool {
        let Some(desired) = desired else {
            return true;
        };
        let cur_block = self.index.block_of(current).unwrap_or("");
        let des_block = self.index.block_of(desired).unwrap_or("");
        let cur_air = self.air(current);
        let des_air = self.air(desired);
        if self.tables.states[current].liquid_block && self.s.ok_if_water {
            return true;
        }
        if cur_air && des_air {
            return true;
        }
        if cur_air && self.s.ok_if_air.iter().any(|b| b == des_block) {
            return true;
        }
        if des_air && self.s.build_ignore_blocks.iter().any(|b| b == cur_block) {
            return true;
        }
        if !cur_air && self.s.build_ignore_existing && !item_verify {
            return true;
        }
        if !item_verify && self.s.build_valid_substitutes.get(des_block).is_some_and(|l| l.iter().any(|b| b == cur_block)) {
            return true;
        }
        if current == desired {
            return true;
        }
        self.same_blockstate(current, desired)
    }
}

/// The BuilderProcess.BuilderCalculationContext, which is what the build search and the scans of one tick read, as a value. Its two overrides are [`CostHooks`].
pub struct Bcc {
    pub schematic: Arc<dyn ISchematic>,
    pub origin: (i32, i32, i32),
    /// `approxPlaceable(36)`; `placeable` upstream is the first nine.
    pub approx: Vec<usize>,
    pub rules: Rules,
    pub has_throwaway: bool,
    pub allow_break: bool,
    pub allow_break_anyway: HashSet<String>,
    pub place_cost: f64,
    pub border: Border,
}

impl Bcc {
    /// `BuilderProcess.BuilderCalculationContext.getSchematic`: this function.
    /// `BuilderCalculationContext.getSchematic`.
    pub fn get_schematic(&self, x: i32, y: i32, z: i32, current: usize) -> Option<usize> {
        let (rx, ry, rz) = (x.wrapping_sub(self.origin.0), y.wrapping_sub(self.origin.1), z.wrapping_sub(self.origin.2));
        if self.schematic.in_schematic(rx, ry, rz, current) {
            Some(self.schematic.desired_state(rx, ry, rz, current, &self.approx))
        } else {
            None
        }
    }
}

impl CostHooks for Bcc {
    /// `BuilderProcess.BuilderCalculationContext.costOfPlacingAt`: this function.
    fn cost_of_placing_at(&self, x: i32, y: i32, z: i32, current_id: usize) -> f64 {
        if !self.border.can_place_at(x, z) {
            return COST_INF;
        }
        let mult = self.rules.s.place_incorrect_block_penalty_multiplier;
        match self.get_schematic(x, y, z, current_id) {
            Some(sch) => {
                if self.rules.air(sch) {
                    // we want this to be air, but they're asking if they can place here: it will be a throwaway, to be broken later
                    return self.place_cost * mult;
                }
                if self.approx.iter().take(9).any(|&p| p == sch) {
                    return 0.0; // thats right we gonna make it FREE to place a block where it should go in a structure
                }
                if !self.has_throwaway {
                    return COST_INF;
                }
                // we want it to be something that we don't have: even more of a pain to place something wrong
                self.place_cost * 1.5 * mult
            }
            None => {
                if self.has_throwaway {
                    self.place_cost
                } else {
                    COST_INF
                }
            }
        }
    }

    /// `BuilderProcess.BuilderCalculationContext.breakCostMultiplierAt`: this function.
    fn break_cost_multiplier_at(&self, x: i32, y: i32, z: i32, current_id: usize) -> f64 {
        let block = self.rules.index.block_of(current_id).unwrap_or("");
        if !self.allow_break && !self.allow_break_anyway.contains(block) {
            return COST_INF;
        }
        match self.get_schematic(x, y, z, current_id) {
            Some(sch) => {
                if self.rules.air(sch) {
                    return 1.0; // it should be air: regardless of current contents, we can break it
                }
                if self.rules.valid(current_id, Some(sch), false) {
                    self.rules.s.break_correct_block_penalty_multiplier
                } else {
                    1.0 // can break if it's wrong
                }
            }
            None => 1.0, // why not lol
        }
    }

    fn patch_config(&self, cfg: &mut Config) {
        cfg.jump_penalty += 10.0;
        cfg.search.backtrack_cost_favoring_coefficient = 1.0;
    }
}

/// The wrapper `onTick` puts around the schematic when `buildInLayers` is on: only the layers built so far are in the schematic.
struct LayerSchematic {
    real: Arc<dyn ISchematic>,
    min_y: i32,
    max_y: i32,
}

impl ISchematic for LayerSchematic {
    fn width_x(&self) -> i32 {
        self.real.width_x()
    }
    fn height_y(&self) -> i32 {
        self.real.height_y()
    }
    fn length_z(&self) -> i32 {
        self.real.length_z()
    }
    fn in_schematic(&self, x: i32, y: i32, z: i32, current: usize) -> bool {
        x >= 0 && x < self.width_x() && y >= 0 && y < self.height_y() && z >= 0 && z < self.length_z() && y >= self.min_y && y <= self.max_y && self.real.in_schematic(x, y, z, current)
    }
    fn desired_state(&self, x: i32, y: i32, z: i32, current: usize, approx_placeable: &[usize]) -> usize {
        self.real.desired_state(x, y, z, current, approx_placeable)
    }
    fn reset(&self) {
        self.real.reset();
    }
}

/// The anonymous `MaskSchematic` of `build`: the blocks of `buildSkipBlocks` are not part of the schematic.
struct SkipSchematic {
    inner: Arc<dyn ISchematic>,
    skip: Vec<usize>,
    index: Arc<BlockIndex>,
    skip_blocks: Vec<String>,
}

impl ISchematic for SkipSchematic {
    fn width_x(&self) -> i32 {
        self.inner.width_x()
    }
    fn height_y(&self) -> i32 {
        self.inner.height_y()
    }
    fn length_z(&self) -> i32 {
        self.inner.length_z()
    }
    fn in_schematic(&self, x: i32, y: i32, z: i32, current: usize) -> bool {
        if !(x >= 0 && x < self.width_x() && y >= 0 && y < self.height_y() && z >= 0 && z < self.length_z() && self.inner.in_schematic(x, y, z, current)) {
            return false;
        }
        // `partOfMask` is only asked inside the schematic, so the desired state is not null
        let d = self.inner.desired_state(x, y, z, current, &[]);
        !self.index.block_of(d).is_some_and(|b| self.skip_blocks.iter().any(|s| s == b))
    }
    fn desired_state(&self, x: i32, y: i32, z: i32, current: usize, approx_placeable: &[usize]) -> usize {
        let _ = &self.skip;
        self.inner.desired_state(x, y, z, current, approx_placeable)
    }
    fn reset(&self) {
        self.inner.reset();
    }
}

/// `BuilderProcess.Placement`.
#[derive(Clone, Copy, Debug)]
struct Placement {
    hotbar: usize,
    place_against: Pos,
    side: Direction,
    rot: Rotation,
}

const DIRECTIONS: [Direction; 6] = [Direction::Down, Direction::Up, Direction::North, Direction::South, Direction::West, Direction::East];

fn opposite(d: Direction) -> Direction {
    match d {
        Direction::North => Direction::South,
        Direction::South => Direction::North,
        Direction::East => Direction::West,
        Direction::West => Direction::East,
        Direction::Up => Direction::Down,
        Direction::Down => Direction::Up,
    }
}

/// `BuilderProcess.aabbSideMultipliers`: this function.
/// `BuilderProcess.aabbSideMultipliers`.
fn aabb_side_multipliers(side: Direction) -> Vec<(f64, f64, f64)> {
    match side {
        Direction::Up => vec![(0.5, 1.0, 0.5), (0.1, 1.0, 0.5), (0.9, 1.0, 0.5), (0.5, 1.0, 0.1), (0.5, 1.0, 0.9)],
        Direction::Down => vec![(0.5, 0.0, 0.5), (0.1, 0.0, 0.5), (0.9, 0.0, 0.5), (0.5, 0.0, 0.1), (0.5, 0.0, 0.9)],
        _ => {
            let x = if side.step_x() == 0 { 0.5 } else { f64::from(1 + side.step_x()) / 2.0 };
            let z = if side.step_z() == 0 { 0.5 } else { f64::from(1 + side.step_z()) / 2.0 };
            vec![(x, 0.25, z), (x, 0.75, z)]
        }
    }
}

fn dist_sq(a: Pos, b: Pos) -> i64 {
    let dx = i64::from(a.x) - i64::from(b.x);
    let dy = i64::from(a.y) - i64::from(b.y);
    let dz = i64::from(a.z) - i64::from(b.z);
    dx * dx + dy * dy + dz * dz
}

/// `BuilderProcess.placementPlausible`: a block with a collision shape cannot go where the player stands (`isUnobstructed` asks every entity; only the player is known
/// here, as a 0.6 by 1.8 box, docs/deviations.md D45).
fn placement_plausible<W: WorldView>(env: &Env<'_, W>, bcc: &Bcc, pos: Pos, state: usize) -> bool {
    let st = &bcc.rules.tables.states[state];
    if st.air || st.liquid_block || !(st.shape_full || !st.pathfindable) {
        return true;
    }
    let (px, py, pz) = (env.p.x, env.p.y, env.p.z);
    let overlaps = px + 0.3 > f64::from(pos.x) && px - 0.3 < f64::from(pos.x + 1) && py + 1.8 > f64::from(pos.y) && py < f64::from(pos.y + 1) && pz + 0.3 > f64::from(pos.z) && pz - 0.3 < f64::from(pos.z + 1);
    !overlaps
}

/// `BuilderProcess`.
pub struct BuilderProcess {
    incorrect: Option<HashSet<Pos>>,
    observed_completed: HashSet<Pos>,
    name: String,
    real_schematic: Option<Arc<dyn ISchematic>>,
    schematic: Option<Arc<dyn ISchematic>>,
    origin: (i32, i32, i32),
    ticks: i32,
    paused: bool,
    layer: i32,
    /// `startAtLayer` as it was when the build began.
    start_layer: i32,
    num_repeats: i32,
    approx: Vec<usize>,
    stop_at_height: i32,
    index: Option<Arc<BlockIndex>>,
    messages: Vec<String>,
    hooks: Option<Arc<Bcc>>,
}

impl Default for BuilderProcess {
    fn default() -> Self {
        BuilderProcess::new()
    }
}

/// How much shorter than the player's block reach `toBreakNearPlayer` asks for a rotation (docs/deviations.md D50). A block whose ray meets it
/// within a hair of the reach is accepted from one view and refused from the next (a hundredth of a degree moves the hit across the limit), so
/// the builder aimed at one block, then at another, every tick, never held a view long enough to dig, and, answering each tick with a pause,
/// never walked closer. With a margin the choice no longer depends on the view.
const BREAK_REACH_MARGIN: f64 = 0.25;

/// `/b trace` in the mod: one line per builder tick (the lines start with `\u{1}`; the glue sends them to the log, not to the chat).
pub static TRACE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl BuilderProcess {
    pub fn new() -> BuilderProcess {
        BuilderProcess {
            incorrect: None,
            observed_completed: HashSet::new(),
            name: String::new(),
            real_schematic: None,
            schematic: None,
            origin: (0, 0, 0),
            ticks: 0,
            paused: false,
            layer: 0,
            start_layer: 0,
            num_repeats: 0,
            approx: vec![],
            stop_at_height: 0,
            index: None,
            messages: vec![],
            hooks: None,
        }
    }

    /// The block index the glue made; the process cannot start without it.
    pub fn set_index(&mut self, index: Arc<BlockIndex>) {
        self.index = Some(index);
    }

    /// `BuilderProcess.isActive`: this function.
    /// `BuilderProcess.isActive`.
    pub fn is_active(&self) -> bool {
        self.schematic.is_some()
    }

    /// `BuilderProcess.isPaused`: this function.
    /// `BuilderProcess.isPaused`.
    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// `BuilderProcess.pause`: this function.
    /// `BuilderProcess.pause`.
    pub fn pause(&mut self) {
        self.paused = true;
    }

    /// `BuilderProcess.resume`: this function.
    /// `BuilderProcess.resume`.
    pub fn resume(&mut self) {
        self.paused = false;
    }

    /// `BuilderProcess.displayName0`: this function.
    /// `BuilderProcess.displayName0`.
    pub fn display_name(&self) -> String {
        if self.paused {
            "Builder Paused".to_string()
        } else {
            format!("Building {}", self.name)
        }
    }

    /// The chat lines it said (`logDirect`). Takes them.
    pub fn take_messages(&mut self) -> Vec<String> {
        std::mem::take(&mut self.messages)
    }

    /// The cost overrides of the last tick, for the search the process asked for.
    pub fn hooks(&self) -> Option<Arc<dyn CostHooks>> {
        self.hooks.clone().map(|h| h as Arc<dyn CostHooks>)
    }

    /// `BuilderProcess.onLostControl`: this function.
    /// `BuilderProcess.onLostControl`.
    pub fn on_lost_control(&mut self) {
        self.incorrect = None;
        self.name.clear();
        self.schematic = None;
        self.real_schematic = None;
        self.layer = self.start_layer;
        self.num_repeats = 0;
        self.paused = false;
        self.observed_completed.clear();
        self.hooks = None;
    }

    /// `BuilderProcess.build(String,ISchematic,Vec3i)`.
    pub fn build(&mut self, name: &str, schematic: Arc<dyn ISchematic>, origin: (i32, i32, i32), b: &BuildSettings) {
        let Some(index) = self.index.clone() else {
            self.messages.push("The builder has no block table yet".to_string());
            return;
        };
        self.name = name.to_string();
        self.real_schematic = None;
        let mut sch: Arc<dyn ISchematic> = Arc::clone(&schematic);
        if !b.build_substitutes.is_empty() {
            sch = Arc::new(SubstituteSchematic::new(sch, b.build_substitutes.clone(), Arc::clone(&index)));
        }
        if b.build_schematic_mirror != 0 {
            let mirror = if b.build_schematic_mirror == 1 { crate::schematic::transform::Mirror::LeftRight } else { crate::schematic::transform::Mirror::FrontBack };
            sch = Arc::new(MirroredSchematic::new(sch, mirror, Arc::clone(&index)));
        }
        if b.build_schematic_rotation % 4 != 0 {
            sch = Arc::new(RotatedSchematic::new(sch, b.build_schematic_rotation % 4, Arc::clone(&index)));
        }
        sch = Arc::new(SkipSchematic { inner: sch, skip: vec![], index: Arc::clone(&index), skip_blocks: b.build_skip_blocks.clone() });
        let (mut x, mut y, mut z) = origin;
        if b.schematic_orientation_x {
            x += schematic.width_x();
        }
        if b.schematic_orientation_y {
            y += schematic.height_y();
        }
        if b.schematic_orientation_z {
            z += schematic.length_z();
        }
        self.origin = (x, y, z);
        self.schematic = Some(sch);
        self.paused = false;
        self.layer = b.start_at_layer;
        self.start_layer = b.start_at_layer;
        self.stop_at_height = schematic.height_y();
        self.num_repeats = 0;
        self.observed_completed = HashSet::new();
        self.incorrect = None;
    }

    /// `BuilderProcess.clearArea`: this function.
    /// `BuilderProcess.clearArea`.
    pub fn clear_area(&mut self, c1: Pos, c2: Pos, b: &BuildSettings) {
        let Some(index) = self.index.clone() else {
            return;
        };
        let origin = (c1.x.min(c2.x), c1.y.min(c2.y), c1.z.min(c2.z));
        let (w, h, l) = ((c1.x - c2.x).abs() + 1, (c1.y - c2.y).abs() + 1, (c1.z - c2.z).abs() + 1);
        let Ok(fill) = FillSchematic::of_block(w, h, l, "air", &index) else {
            return;
        };
        self.build("clear area", Arc::new(fill), origin, b);
    }

    /// `BuilderProcess.placeAt`: the state the build wants placed at a position, if it is not air.
    pub fn place_at(&self, x: i32, y: i32, z: i32, current: usize, air: &dyn Fn(usize) -> bool) -> Option<usize> {
        let sch = self.schematic.as_ref()?;
        let (rx, ry, rz) = (x - self.origin.0, y - self.origin.1, z - self.origin.2);
        if !sch.in_schematic(rx, ry, rz, current) {
            return None;
        }
        let state = sch.desired_state(rx, ry, rz, current, &self.approx);
        if air(state) {
            None
        } else {
            Some(state)
        }
    }

    fn say(&mut self, s: impl Into<String>) {
        self.messages.push(s.into());
    }

    /// `BuilderProcess.toBreakNearPlayer`: this function. The ray is asked for `reach - BREAK_REACH_MARGIN` (docs/deviations.md D50).
    /// `BuilderProcess.toBreakNearPlayer`.
    fn to_break_near_player<W: WorldView>(&self, env: &Env<'_, W>, bcc: &Bcc, b: &BuildSettings) -> Option<(Pos, Rotation)> {
        let center = env.p.feet();
        let path_start = env.path_start;
        for dx in -5..=5 {
            for dy in (if b.break_from_above { -1 } else { 0 })..=5 {
                for dz in -5..=5 {
                    let (x, y, z) = (center.x + dx, center.y + dy, center.z + dz);
                    if dy == -1 && x == path_start.x && z == path_start.z {
                        continue; // dont mine what we're supported by, but not directly standing on
                    }
                    let curr = env.ctx.get(x, y, z).id;
                    let Some(desired) = bcc.get_schematic(x, y, z, curr) else {
                        continue; // irrelevant
                    };
                    let name = bcc.rules.index.block_of(curr).unwrap_or("");
                    if !bcc.rules.air(curr) && name != "water" && name != "lava" && !bcc.rules.valid(curr, Some(desired), false) {
                        let pos = Pos::new(x, y, z);
                        if let Some(rot) = reachable(env, pos, (env.game.reach - BREAK_REACH_MARGIN).max(0.0), false) {
                            return Some((pos, rot));
                        }
                    }
                }
            }
        }
        None
    }

    /// `BuilderProcess.possibleToPlace`: this function.
    /// `BuilderProcess.hasAnyItemThatWouldPlace`: this function.
    /// `BuilderProcess.possibleToPlace`.
    fn possible_to_place<W: WorldView>(&self, env: &Env<'_, W>, bcc: &Bcc, to_place: usize, pos: Pos, slots: &[SlotInfo]) -> Option<Placement> {
        let ctx = env.ctx;
        if !placement_plausible(env, bcc, pos, to_place) {
            return None;
        }
        for against in DIRECTIONS {
            let against_pos = pos.relative(against, 1);
            let against_state = ctx.get(against_pos.x, against_pos.y, against_pos.z);
            if ctx.is_replaceable(against_pos.x, against_pos.z, against_state.s) {
                continue;
            }
            // `placementPlausible` and `canSurvive` are not asked (docs/deviations.md D45)
            for (mx, my, mz) in aabb_side_multipliers(against) {
                // the shape is the whole block: min 0 and max 1
                let place = Vec3::new(f64::from(against_pos.x) + (1.0 - mx), f64::from(against_pos.y) + (1.0 - my), f64::from(against_pos.z) + (1.0 - mz));
                let eyes = infer_sneaking_eye_position(env.p.x, env.p.y, env.p.z);
                let rot = calc_rotation_from_vec3d(eyes, place, env.p.rotations());
                let actual = env.game.aim.peek_rotation(env.p.rotations(), rot);
                let Some(hit) = ray_trace_towards(ctx, eyes, actual, env.game.reach) else {
                    continue;
                };
                if hit.pos == against_pos && hit.face == opposite(against) {
                    // `hasAnyItemThatWouldPlace`
                    for (i, slot) in slots.iter().take(9).enumerate() {
                        let Some(block) = block_of_item(&bcc.rules.index, slot) else {
                            continue;
                        };
                        let Some(would) = state_for_placement(&bcc.rules.index, &block, hit.face, hit.point.y - f64::from(against_pos.y), actual.yaw, actual.pitch) else {
                            continue;
                        };
                        if bcc.rules.valid(would, Some(to_place), true) {
                            return Some(Placement { hotbar: i, place_against: against_pos, side: opposite(against), rot });
                        }
                    }
                }
            }
        }
        None
    }

    /// `BuilderProcess.searchForPlacables`: this function.
    /// `BuilderProcess.searchForPlacables`.
    fn search_for_placables<W: WorldView>(&self, env: &Env<'_, W>, bcc: &Bcc, slots: &[SlotInfo], desirable: &mut Vec<usize>) -> Option<Placement> {
        let center = env.p.feet();
        for dx in -5..=5 {
            for dy in -5..=1 {
                for dz in -5..=5 {
                    let (x, y, z) = (center.x + dx, center.y + dy, center.z + dz);
                    let curr = env.ctx.get(x, y, z);
                    let Some(desired) = bcc.get_schematic(x, y, z, curr.id) else {
                        continue; // irrelevant
                    };
                    if env.ctx.is_replaceable(x, z, curr.s) && !bcc.rules.valid(curr.id, Some(desired), false) {
                        if dy == 1 && env.ctx.get(x, y + 1, z).air {
                            continue;
                        }
                        desirable.push(desired);
                        if let Some(p) = self.possible_to_place(env, bcc, desired, Pos::new(x, y, z), slots) {
                            return Some(p);
                        }
                    }
                }
            }
        }
        None
    }

    /// `BuilderProcess.placementGoal`: this function.
    /// `BuilderProcess.placementGoal`.
    fn placement_goal<W: WorldView>(&self, env: &Env<'_, W>, bcc: &Bcc, pos: Pos) -> Goal {
        let cur = env.ctx.get(pos.x, pos.y, pos.z);
        if !cur.air {
            return Goal::Place { x: pos.x, y: pos.y, z: pos.z };
        }
        let allow_same_level = !env.ctx.get(pos.x, pos.y + 1, pos.z).air;
        let desired = bcc.get_schematic(pos.x, pos.y, pos.z, cur.id);
        for facing in [Direction::North, Direction::South, Direction::East, Direction::West, Direction::Down] {
            let against = pos.relative(facing, 1);
            if env.ctx.can_place_against_bsi(against.x, against.y, against.z) && desired.is_some_and(|d| placement_plausible(env, bcc, pos, d)) {
                return Goal::Adjacent { x: pos.x, y: pos.y, z: pos.z, no: (against.x, against.y, against.z), allow_same_level };
            }
        }
        Goal::Place { x: pos.x, y: pos.y, z: pos.z }
    }

    /// `BuilderProcess.breakGoal`: this function.
    /// `BuilderProcess.breakGoal`.
    fn break_goal<W: WorldView>(&self, env: &Env<'_, W>, pos: Pos, b: &BuildSettings) -> Goal {
        if b.goal_break_from_above && env.ctx.get(pos.x, pos.y + 1, pos.z).air && env.ctx.get(pos.x, pos.y + 2, pos.z).air {
            return Goal::Janky(Box::new(Goal::Break { x: pos.x, y: pos.y, z: pos.z }), Box::new(Goal::BreakFromAbove { x: pos.x, y: pos.y + 1, z: pos.z }));
        }
        Goal::Break { x: pos.x, y: pos.y, z: pos.z }
    }

    /// `BuilderProcess.assemble(BuilderCalculationContext,List)`: this function.
    /// `BuilderProcess.assemble(BuilderCalculationContext,List,boolean)`: this function.
    /// `BuilderProcess.assemble`.
    fn assemble<W: WorldView>(&mut self, env: &Env<'_, W>, bcc: &Bcc, approx_placeable: &[usize], log_missing: bool) -> Option<Goal> {
        let b = &*bcc.rules.s;
        let mut placeable: Vec<Pos> = vec![];
        let mut breakable: Vec<Pos> = vec![];
        let mut source_liquids: Vec<Pos> = vec![];
        let mut flowing_liquids: Vec<Pos> = vec![];
        let mut missing: HashMap<usize, i32> = HashMap::new();
        let mut out_of_bounds: Vec<Pos> = vec![];
        let incorrect: Vec<Pos> = self.incorrect.as_ref().map(|s| s.iter().copied().collect()).unwrap_or_default();
        for pos in incorrect {
            let state = env.ctx.get(pos.x, pos.y, pos.z);
            if state.air {
                match bcc.get_schematic(pos.x, pos.y, pos.z, state.id) {
                    None => out_of_bounds.push(pos),
                    Some(desired) => {
                        if bcc.rules.contains_blockstate(approx_placeable, desired) {
                            placeable.push(pos);
                        } else {
                            *missing.entry(desired).or_insert(0) += 1;
                        }
                    }
                }
            } else if state.liquid_block {
                // if the block itself is JUST a liquid (i.e. not just a waterlogged block), we CANNOT break it
                if !possibly_flowing(state.s) {
                    // if it's a source block then we want to replace it with a throwaway
                    source_liquids.push(pos);
                } else {
                    flowing_liquids.push(pos);
                }
            } else {
                breakable.push(pos);
            }
        }
        if let Some(set) = self.incorrect.as_mut() {
            for p in &out_of_bounds {
                set.remove(p);
            }
        }
        let to_break: Vec<Goal> = breakable.iter().map(|&p| self.break_goal(env, p, b)).collect();
        let placeable_set: HashSet<Pos> = placeable.iter().copied().collect();
        let mut to_place: Vec<Goal> = vec![];
        for &pos in &placeable {
            if !placeable_set.contains(&pos.below(1)) && !placeable_set.contains(&pos.below(2)) {
                to_place.push(self.placement_goal(env, bcc, pos));
            }
        }
        for &pos in &source_liquids {
            to_place.push(Goal::Block { x: pos.x, y: pos.y + 1, z: pos.z });
        }
        if !to_place.is_empty() {
            return Some(Goal::Janky(Box::new(Goal::Composite(to_place)), Box::new(Goal::Composite(to_break))));
        }
        if to_break.is_empty() {
            if log_missing && !missing.is_empty() {
                let mut lines = vec!["Missing materials for at least:".to_string()];
                let mut m: Vec<(usize, i32)> = missing.into_iter().collect();
                m.sort_unstable();
                for (state, n) in m {
                    lines.push(format!("{n}x {}", describe(&bcc.rules.index, state)));
                }
                self.say(lines.join("\n"));
            }
            if log_missing && !flowing_liquids.is_empty() {
                let mut lines = vec!["Unreplaceable liquids at at least:".to_string()];
                for p in flowing_liquids {
                    lines.push(format!("{} {} {}", p.x, p.y, p.z));
                }
                self.say(lines.join("\n"));
            }
            return None;
        }
        Some(Goal::Composite(to_break))
    }

    /// `BuilderProcess.fullRecalc`: this function.
    /// `BuilderProcess.fullRecalc`.
    fn full_recalc<W: WorldView>(&mut self, env: &Env<'_, W>, bcc: &Bcc) {
        let mut incorrect = HashSet::new();
        let sch = Arc::clone(self.schematic.as_ref().expect("a schematic"));
        let limit = bcc.rules.s.incorrect_size as usize;
        'all: for y in 0..sch.height_y() {
            for z in 0..sch.length_z() {
                for x in 0..sch.width_x() {
                    let (bx, by, bz) = (x + self.origin.0, y + self.origin.1, z + self.origin.2);
                    let pos = Pos::new(bx, by, bz);
                    let current = env.ctx.get(bx, by, bz).id;
                    if !sch.in_schematic(x, y, z, current) {
                        continue;
                    }
                    if env.ctx.world.contains_loaded_chunk(bx, bz) {
                        // we can directly observe this block, it is in render distance
                        if bcc.rules.valid(current, Some(sch.desired_state(x, y, z, current, &self.approx)), false) {
                            self.observed_completed.insert(pos);
                        } else {
                            incorrect.insert(pos);
                            self.observed_completed.remove(&pos);
                            if incorrect.len() > limit {
                                break 'all;
                            }
                        }
                        continue;
                    }
                    // this is not in render distance, and we've never seen this position be correct: mark as incorrect
                    if !self.observed_completed.contains(&pos) {
                        incorrect.insert(pos);
                        if incorrect.len() > limit {
                            break 'all;
                        }
                    }
                }
            }
        }
        self.incorrect = Some(incorrect);
    }

    /// `BuilderProcess.recalcNearby`: this function.
    /// `BuilderProcess.recalcNearby`.
    fn recalc_nearby<W: WorldView>(&mut self, env: &Env<'_, W>, bcc: &Bcc) {
        let center = env.p.feet();
        let r = bcc.rules.s.builder_tick_scan_radius;
        for dx in -r..=r {
            for dy in -r..=r {
                for dz in -r..=r {
                    let (x, y, z) = (center.x + dx, center.y + dy, center.z + dz);
                    let cur = env.ctx.get(x, y, z).id;
                    if let Some(desired) = bcc.get_schematic(x, y, z, cur) {
                        // we care about this position
                        let pos = Pos::new(x, y, z);
                        if bcc.rules.valid(cur, Some(desired), false) {
                            if let Some(s) = self.incorrect.as_mut() {
                                s.remove(&pos);
                            }
                            self.observed_completed.insert(pos);
                        } else {
                            if let Some(s) = self.incorrect.as_mut() {
                                s.insert(pos);
                            }
                            self.observed_completed.remove(&pos);
                        }
                    }
                }
            }
        }
    }

    /// `BuilderProcess.recalc`: this function.
    /// `BuilderProcess.recalc`.
    fn recalc<W: WorldView>(&mut self, env: &Env<'_, W>, bcc: &Bcc) -> bool {
        if self.incorrect.is_none() {
            self.incorrect = Some(HashSet::new());
            self.full_recalc(env, bcc);
            if self.incorrect.as_ref().is_some_and(|s| s.is_empty()) {
                return false;
            }
        }
        self.recalc_nearby(env, bcc);
        if self.incorrect.as_ref().is_some_and(|s| s.is_empty()) {
            self.full_recalc(env, bcc);
        }
        self.incorrect.as_ref().is_some_and(|s| !s.is_empty())
    }

    /// `BuilderProcess.trim`: this function.
    /// `BuilderProcess.trim`.
    fn trim(&mut self, feet: Pos) {
        if let Some(set) = &self.incorrect {
            let copy: HashSet<Pos> = set.iter().copied().filter(|p| dist_sq(*p, feet) <= 200).collect();
            if !copy.is_empty() {
                self.incorrect = Some(copy);
            }
        }
    }

    /// `BuilderProcess.onTick(boolean,boolean)`: this function.
    /// `BuilderProcess.onTick`. `None` is upstream's `null`: the build is done and the process has lost control.
    #[allow(clippy::too_many_arguments)]
    pub fn on_tick<W: WorldView>(&mut self, calc_failed: bool, safe_to_cancel: bool, env: &Env<'_, W>, tables: &Arc<Tables>, controls: &mut Controls) -> Option<PathingCommand> {
        self.on_tick_inner(calc_failed, safe_to_cancel, env, tables, controls, 0)
    }

    /// `BuilderProcess.onTick(boolean,boolean,int)`: this function.
    fn on_tick_inner<W: WorldView>(&mut self, calc_failed: bool, safe_to_cancel: bool, env: &Env<'_, W>, tables: &Arc<Tables>, controls: &mut Controls, recursions: i32) -> Option<PathingCommand> {
        if recursions > 100 {
            // onTick calls itself, don't crash
            return Some(PathingCommand { goal: None, kind: PathingCommandType::SetGoalAndPath });
        }
        let index = Arc::clone(self.index.as_ref()?);
        let b = Arc::new(env.set.build.clone());
        let air = tables.pre.air();
        let slots: Vec<SlotInfo> = {
            let mut v = env.inv.main_slots();
            v.resize(36, SlotInfo::empty());
            v
        };
        self.approx = approx_placeable(&index, &slots, 36, env.p.yaw, env.p.pitch, air);
        if controls.keys.click_left {
            self.ticks = 5;
        } else {
            self.ticks -= 1;
        }
        controls.clear_all_keys();
        if self.paused {
            return Some(PathingCommand { goal: None, kind: PathingCommandType::CancelAndSetGoal });
        }
        if b.build_in_layers {
            if self.real_schematic.is_none() {
                self.real_schematic = self.schematic.clone();
            }
            let real = Arc::clone(self.real_schematic.as_ref()?);
            // layer = 0 should be nothing, layer = realSchematic.heightY() should be everything
            let (max_y, min_y) = if b.layer_order {
                (real.height_y() - 1, real.height_y() - self.layer * b.layer_height)
            } else {
                (self.layer * b.layer_height - 1, 0)
            };
            self.schematic = Some(Arc::new(LayerSchematic { real, min_y, max_y }));
        }
        let rules = Rules { s: Arc::clone(&b), index: Arc::clone(&index), tables: Arc::clone(tables) };
        let cfg = env.ctx.cfg;
        let bcc = Arc::new(Bcc {
            schematic: Arc::clone(self.schematic.as_ref()?),
            origin: self.origin,
            approx: self.approx.clone(),
            rules,
            has_throwaway: cfg.has_throwaway,
            allow_break: cfg.allow_break,
            allow_break_anyway: cfg.allow_break_anyway.iter().cloned().collect(),
            place_cost: cfg.place_penalty,
            border: env.ctx.border,
        });
        if !self.recalc(env, &bcc) {
            if b.build_in_layers && self.layer * b.layer_height < self.stop_at_height {
                self.say(format!("Starting layer {}", self.layer));
                self.layer += 1;
                return self.on_tick_inner(calc_failed, safe_to_cancel, env, tables, controls, recursions + 1);
            }
            let repeat = b.build_repeat;
            let max = b.build_repeat_count;
            self.num_repeats += 1;
            if repeat == (0, 0, 0) || (max != -1 && self.num_repeats >= max) {
                self.say("Done building");
                self.on_lost_control();
                return None;
            }
            // build repeat time
            self.layer = 0;
            self.origin = (self.origin.0 + repeat.0, self.origin.1 + repeat.1, self.origin.2 + repeat.2);
            if !b.build_repeat_sneaky {
                if let Some(s) = &self.schematic {
                    s.reset();
                }
            }
            self.say(format!("Repeating build in vector ({}, {}, {}), new origin is ({}, {}, {})", repeat.0, repeat.1, repeat.2, self.origin.0, self.origin.1, self.origin.2));
            return self.on_tick_inner(calc_failed, safe_to_cancel, env, tables, controls, recursions + 1);
        }
        if b.distance_trim {
            self.trim(env.p.feet());
        }
        self.hooks = Some(Arc::clone(&bcc));

        let to_break = self.to_break_near_player(env, &bcc, &b);
        if TRACE.load(std::sync::atomic::Ordering::Relaxed) {
            self.messages.push(format!(
                "\u{1}builder safe={} ground={} to_break={:?} cur_rot=({:.2},{:.2}) look={:?} calc_failed={} incorrect={} paused={} pos=({:.2},{:.2},{:.2})",
                safe_to_cancel, env.p.on_ground, to_break.map(|(p, r)| ((p.x, p.y, p.z), (r.yaw, r.pitch))), env.p.rotations().yaw, env.p.rotations().pitch, env.p.looking_at.map(|h| (h.pos.x, h.pos.y, h.pos.z)), calc_failed, self.incorrect.as_ref().map_or(0, |s| s.len()), self.paused, env.p.x, env.p.y, env.p.z
            ));
        }
        if let Some((pos, rot)) = to_break {
            if safe_to_cancel && env.p.on_ground {
                // we'd like to pause to break this block; only change look direction if it's safe
                controls.look = Some(rot);
                controls.look_force = true;
                let id = env.ctx.get(pos.x, pos.y, pos.z).id;
                if let Some(slot) = crate::inventory::switch_to_best_tool_for(env.inv, id, &env.set.tool) {
                    controls.select = Some(slot);
                }
                if env.p.crouching {
                    // really horrible bug where a block is visible for breaking while sneaking but not otherwise
                    controls.keys.sneak = true;
                }
                if is_looking_at(env.p, pos) || env.p.rotations().is_really_close_to(rot) {
                    controls.keys.click_left = true;
                }
                if TRACE.load(std::sync::atomic::Ordering::Relaxed) {
                    self.messages.push(format!("\u{1}builder click_left={} target={:?}", controls.keys.click_left, (pos.x, pos.y, pos.z)));
                }
                return Some(PathingCommand { goal: None, kind: PathingCommandType::CancelAndSetGoal });
            }
        }
        let mut desirable_on_hotbar: Vec<usize> = vec![];
        if let Some(p) = self.search_for_placables(env, &bcc, &slots, &mut desirable_on_hotbar) {
            if safe_to_cancel && env.p.on_ground && self.ticks <= 0 {
                controls.look = Some(p.rot);
                controls.look_force = true;
                controls.select = Some(p.hotbar);
                controls.keys.sneak = true;
                let on_face = env.p.looking_at.is_some_and(|h| h.pos == p.place_against && h.face == p.side);
                if on_face || env.p.rotations().is_really_close_to(p.rot) {
                    controls.keys.click_right = true;
                }
                return Some(PathingCommand { goal: None, kind: PathingCommandType::CancelAndSetGoal });
            }
        }
        // `allowInventory` (moving a stack to the hotbar) is not ported (docs/deviations.md D24)
        let hotbar: Vec<usize> = self.approx.iter().take(9).copied().collect();
        let goal = match self.assemble(env, &bcc, &hotbar, false) {
            Some(g) => Some(g),
            None => {
                let all = self.approx.clone();
                // we're far away, so assume that we have our whole inventory to recalculate placeable properly
                self.assemble(env, &bcc, &all, true)
            }
        };
        if TRACE.load(std::sync::atomic::Ordering::Relaxed) {
            self.messages.push(format!("\u{1}builder goal={:?}", goal.as_ref().map(|g| format!("{g:?}").chars().take(160).collect::<String>())));
        }
        let Some(goal) = goal else {
            let height = self.real_schematic.as_ref().map_or(0, |s| s.height_y());
            if b.skip_failed_layers && b.build_in_layers && self.layer * b.layer_height < height {
                self.say(format!("Skipping layer that I cannot construct! Layer #{}", self.layer));
                self.layer += 1;
                return self.on_tick_inner(calc_failed, safe_to_cancel, env, tables, controls, recursions + 1);
            }
            self.say("Unable to do it. Pausing. resume to resume, cancel to cancel");
            self.paused = true;
            return Some(PathingCommand { goal: None, kind: PathingCommandType::RequestPause });
        };
        Some(PathingCommand { goal: Some(goal), kind: PathingCommandType::ForceRevalidateGoalAndPath })
    }
}

/// A block state as chat shows it: the block and its properties.
fn describe(index: &BlockIndex, state: usize) -> String {
    let props: Vec<String> = index.props_of(state).iter().map(|(k, v)| format!("{k}={v}")).collect();
    let block = index.block_of(state).unwrap_or("?");
    if props.is_empty() {
        block.to_string()
    } else {
        format!("{block}[{}]", props.join(","))
    }
}
