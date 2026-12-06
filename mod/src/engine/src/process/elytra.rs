// baritone-rs engine: the process that flies by elytra: the states from the take-off to the landing, the search for a spot to land, and the safety
// landing, and the walk to a ledge to jump off from (`elytraAutoJump`), whose path the manager finds and walks (`process/walk_off.rs`). Ported from upstream's `ElytraProcess`.
// LGPL-3.0-or-later, see lib.rs.
use crate::elytra::behavior::{ElytraBehavior, FlightInput, FlightOutput, Phase};
use crate::elytra::context::NetherPathfinderContext;
use crate::elytra::flight::FlightWorld;
use crate::look::Rotation;
use crate::process::walk_off::{WalkMode, WalkPath, WalkView};
use crate::pos::Pos;
use crate::settings::ElytraSettings;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

const AUTO_JUMP_FAILURE_MSG: &str = "Failed to compute a walking path to a spot to jump off from. Consider starting from a higher location, near an overhang. Or, you can disable elytraAutoJump and just manually begin gliding.";
const SHORT_LANDING_COLUMN_HEIGHT: i32 = 15;
const LONG_LANDING_COLUMN_HEIGHT: i32 = 39;
/// Half a tick.
const LANDING_SEARCH_BUDGET: Duration = Duration::from_millis(25);

/// `ElytraProcess.State`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    LocateJump,
    Pause,
    GetToJump,
    StartFlying,
    Flying,
    Landing,
}

impl State {
    pub fn description(self) -> &'static str {
        match self {
            State::LocateJump => "Finding spot to jump off",
            State::Pause => "Waiting for elytra path",
            State::GetToJump => "Walking to takeoff",
            State::StartFlying => "Begin flying",
            State::Flying => "Flying",
            State::Landing => "Landing",
        }
    }
}

/// What a tick of the process asks the game to do, after the behavior's own output.
#[derive(Clone, Debug, Default)]
pub struct ElytraOut {
    pub flight: FlightOutput,
    /// Sneak (`Input.SNEAK` forced): waiting on the ground for the speed to die down.
    pub sneak: bool,
    /// The process let go of control (`onLostControl` or the end).
    pub done: bool,
    /// `disconnectOnArrival` fired.
    pub disconnect: bool,
    /// A message that the player should see as a notification as well (`logNotification`).
    pub notification: Option<String>,
    /// What the process asks of the path manager this tick: the walk to a ledge (`elytraAutoJump`). `Off` hands the manager nothing to do.
    pub walk: WalkMode,
    /// `secretInternalSegmentCancel`: the walking path ends now, the flight begins.
    pub cancel_segment: bool,
}

impl Default for WalkMode {
    fn default() -> WalkMode {
        WalkMode::Off
    }
}

/// A position of the landing search, ordered so the heap gives the one closest to the target (and the highest) first.
#[derive(PartialEq, Eq)]
struct Queued {
    dist: i64,
    pos: Pos,
}

impl Ord for Queued {
    fn cmp(&self, o: &Queued) -> Ordering {
        // `BinaryHeap` is a max heap: the smaller distance, then the greater y, is the greater
        o.dist.cmp(&self.dist).then(self.pos.y.cmp(&o.pos.y)).then(self.pos.x.cmp(&o.pos.x)).then(self.pos.z.cmp(&o.pos.z))
    }
}
impl PartialOrd for Queued {
    fn partial_cmp(&self, o: &Queued) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

/// `ElytraProcess.LandingSearchState`.
struct LandingSearch {
    origin: Pos,
    use_heightmap: bool,
    target: Pos,
    queue: BinaryHeap<Queued>,
    visited: HashSet<Pos>,
    checked: HashSet<Pos>,
    exhausted: bool,
}

pub struct ElytraProcess {
    pub state: State,
    going_to_landing_spot: bool,
    landing_spot: Option<Pos>,
    /// This basically just prevents potential notification spam.
    reached_goal: bool,
    behavior: Option<ElytraBehavior>,
    npf: Option<Arc<NetherPathfinderContext>>,
    predicting_terrain: bool,
    allow_tight: bool,
    allow_above_build_limit: bool,
    allow_above_roof: bool,
    landing_column_height: i32,
    bad_landing_spots: HashSet<Pos>,
    landing_search: Option<LandingSearch>,
    /// The loaded chunks are to be packed again (`repackChunks`): the glue does it and clears this.
    pub repack_wanted: bool,
    messages: Vec<String>,
}

impl Default for ElytraProcess {
    fn default() -> ElytraProcess {
        ElytraProcess::new()
    }
}

fn is_safe_block_name(name: &str, allow_fortress: bool) -> bool {
    matches!(
        name,
        "netherrack" | "gravel" | "soul_sand" | "soul_soil" | "stone" | "deepslate" | "grass_block" | "sand" | "red_sand" | "terracotta" | "snow" | "ice" | "mycelium" | "podzol" | "dark_oak_leaves" | "jungle_leaves" | "end_stone" | "bedrock" | "obsidian" | "cobblestone"
    ) || (name == "nether_bricks" && allow_fortress)
}

impl ElytraProcess {
    pub fn new() -> ElytraProcess {
        ElytraProcess {
            state: State::StartFlying,
            going_to_landing_spot: false,
            landing_spot: None,
            reached_goal: false,
            behavior: None,
            npf: None,
            predicting_terrain: false,
            allow_tight: false,
            allow_above_build_limit: false,
            allow_above_roof: false,
            landing_column_height: SHORT_LANDING_COLUMN_HEIGHT,
            bad_landing_spots: HashSet::new(),
            landing_search: None,
            repack_wanted: false,
            messages: vec![],
        }
    }

    pub fn is_active(&self) -> bool {
        self.behavior.is_some()
    }

    pub fn display_name(&self) -> String {
        format!("Elytra - {}", self.state.description())
    }

    pub fn current_destination(&self) -> Option<Pos> {
        self.behavior.as_ref().map(|b| b.destination)
    }

    pub fn path(&self) -> Vec<Pos> {
        self.behavior.as_ref().map(|b| b.path_manager.path.to_vec()).unwrap_or_default()
    }

    pub fn behavior(&self) -> Option<&ElytraBehavior> {
        self.behavior.as_ref()
    }

    pub fn behavior_mut(&mut self) -> Option<&mut ElytraBehavior> {
        self.behavior.as_mut()
    }

    /// The nether pathfinder's chunks, for the glue to fill.
    pub fn npf(&self) -> Option<&Arc<NetherPathfinderContext>> {
        self.npf.as_ref()
    }

    pub fn take_messages(&mut self) -> Vec<String> {
        std::mem::take(&mut self.messages)
    }

    /// `isSafeToCancel`: the walking path may be cancelled unless the flight is about to begin.
    pub fn is_safe_to_cancel(&self) -> bool {
        !self.is_active() || !matches!(self.state, State::Flying | State::StartFlying)
    }

    /// `onLostControl(destroyNpf)`.
    pub fn on_lost_control(&mut self, destroy_npf: bool) {
        self.state = State::StartFlying;
        self.going_to_landing_spot = false;
        self.landing_spot = None;
        self.landing_search = None;
        self.reached_goal = false;
        if let Some(mut b) = self.behavior.take() {
            b.destroy();
        }
        if destroy_npf {
            if let Some(n) = self.npf.take() {
                n.cancel();
            }
        }
    }

    /// `ElytraProcess.isSupportedPos`.
    fn is_supported_pos(&self, world: &dyn FlightWorld, nether: bool, s: &ElytraSettings, pos: Pos, dimension_height: i32) -> bool {
        let min_y = world.min_y();
        let max_y = if nether && !s.allow_above_roof { 127 } else { (min_y + 384).min(dimension_height + min_y) };
        let (above_roof, above_build) = (s.allow_above_roof, s.allow_above_build_limit);
        let enforce_max_y = if nether { !(above_roof && above_build) } else { !above_build };
        if pos.y < min_y {
            return false;
        }
        !enforce_max_y || pos.y < max_y
    }

    /// `pathTo(BlockPos)`: fly to a block. The error is what the command says.
    pub fn path_to(&mut self, input: &FlightInput<'_>, s: &ElytraSettings, nether: bool, dimension_height: i32, destination: Pos) -> Result<(), String> {
        if !self.is_supported_pos(input.world, nether, s, destination, dimension_height) {
            return Err("The goal must be within bounds to use elytra flight.".to_string());
        }
        if !self.is_supported_pos(input.world, nether, s, input.feet(), dimension_height) {
            return Err("The player must be within bounds to use elytra flight.".to_string());
        }
        self.path_to0(input, s, nether, dimension_height, destination, false)
    }

    fn path_to0(&mut self, input: &FlightInput<'_>, s: &ElytraSettings, nether: bool, dimension_height: i32, destination: Pos, append_destination: bool) -> Result<(), String> {
        self.on_lost_control(false);
        self.predicting_terrain = nether && s.predict_terrain;
        self.allow_tight = s.allow_tight_spaces;
        self.allow_above_build_limit = s.allow_above_build_limit;
        self.allow_above_roof = s.allow_above_roof;
        let npf = match &self.npf {
            Some(n) => n.clone(),
            None => {
                let n = Arc::new(NetherPathfinderContext::new(s.nether_seed, nether, input.world.min_y(), dimension_height, s.allow_above_roof));
                self.npf = Some(n.clone());
                n
            }
        };
        let mut b = ElytraBehavior::new(npf, destination, append_destination, s.clone(), input.world)?;
        self.repack_wanted = true;
        b.path_to(input);
        self.messages.extend(b.take_messages());
        self.behavior = Some(b);
        Ok(())
    }

    /// `resetState`: the same flight again from the start.
    pub fn reset_state(&mut self, input: &FlightInput<'_>, s: &ElytraSettings, nether: bool, dimension_height: i32) {
        let destination = self.current_destination();
        self.on_lost_control(true);
        if let Some(d) = destination {
            if let Err(e) = self.path_to(input, s, nether, dimension_height, d) {
                self.messages.push(e);
            }
        }
    }

    /// `shouldLandForSafety`: the elytra is nearly broken or the fireworks nearly out.
    fn should_land_for_safety(&self, input: &FlightInput<'_>, s: &ElytraSettings) -> bool {
        match &input.chest {
            Some(c) if c.elytra && c.durability_left() >= s.minimum_durability => {}
            // elytrabehavior replaces when durability <= minimumDurability, so if durability < minimumDurability then we can reasonably assume that the elytra will soon be broken without replacement
            _ => return true,
        }
        let qty: i32 = input.main.iter().take(36).filter(|st| st.firework_boost.is_some()).map(|st| st.count).sum();
        qty <= s.min_fireworks_before_landing
    }

    /// `landingSpotIsBad`.
    pub fn landing_spot_is_bad(&mut self, end: Pos) {
        self.bad_landing_spots.insert(end);
        self.going_to_landing_spot = false;
        self.landing_spot = None;
        self.landing_search = None;
        self.state = State::Flying;
    }

    /// `ElytraProcess.onTick` and the behavior's ticks. `dimension_height` is the dimension's height in blocks.
    pub fn tick(&mut self, input: &FlightInput<'_>, s: &ElytraSettings, nether: bool, dimension_height: i32, walk: &WalkView) -> ElytraOut {
        let mut out = ElytraOut::default();
        if self.behavior.is_none() {
            out.done = true;
            return out;
        }
        // the settings that change the search start it over
        let seed = s.nether_seed;
        let mut reset: Option<&str> = None;
        if self.npf.as_ref().is_some_and(|n| n.seed() != seed) {
            reset = Some("Nether seed changed, recalculating path");
        } else if self.predicting_terrain != (nether && s.predict_terrain) && nether {
            reset = Some("elytraPredictTerrain setting changed, recalculating path from scratch");
        } else if self.allow_tight != s.allow_tight_spaces {
            reset = Some("elytraAllowTightSpaces setting changed, recalculating path from scratch");
        } else if self.allow_above_build_limit != s.allow_above_build_limit {
            reset = Some("elytraAllowAboveBuildLimit setting changed, recalculating path from scratch");
        } else if self.allow_above_roof != s.allow_above_roof && nether {
            reset = Some("elytraAllowAboveRoof setting changed, recalculating path from scratch");
        }
        if let Some(m) = reset {
            out.flight.messages.push(m.to_string());
            self.reset_state(input, s, nether, dimension_height);
            out.flight.messages.extend(self.take_messages());
            if self.behavior.is_none() {
                out.done = true;
                return out;
            }
        }

        let landing = self.state == State::Landing;
        let behavior = self.behavior.as_mut().unwrap();
        behavior.set_settings(s);
        behavior.phase = if landing { Phase::Landing } else if self.state == State::GetToJump { Phase::GetToJump } else { Phase::Flying };
        let on_tick = behavior.on_tick(input);
        out.flight.messages.extend(on_tick.messages);
        if walk.calc_failed {
            out.flight.messages.push(AUTO_JUMP_FAILURE_MSG.to_string());
            self.on_lost_control(true);
            out.done = true;
            return out;
        }
        if let Some(bad) = behavior.bad_landing.take() {
            self.landing_spot_is_bad(bad);
        }

        let mut safety_landing = false;
        if input.fall_flying && self.should_land_for_safety(input, s) {
            if s.allow_emergency_land {
                out.flight.messages.push("Emergency landing - almost out of elytra durability or fireworks".to_string());
                safety_landing = true;
            } else {
                out.flight.messages.push("almost out of elytra durability or fireworks, but I'm going to continue since elytraAllowEmergencyLand is false".to_string());
            }
        }
        let last = self.behavior.as_ref().unwrap().path_manager.path.last().copied();
        let complete = self.behavior.as_ref().unwrap().path_manager.is_complete();
        if input.fall_flying && self.state != State::Landing && (complete || safety_landing) {
            let near_last = last.is_some_and(|l| dist_sq_center(input.pos, l) < 48.0 * 48.0);
            if last.is_some() && (near_last || safety_landing) && (!self.going_to_landing_spot || (safety_landing && self.landing_spot.is_none())) {
                if self.landing_search.is_none() {
                    out.flight.messages.push("Path complete, searching for safe landing spot...".to_string());
                }
                match self.find_safe_landing_spot(input, s, nether) {
                    // if this fails we will just keep orbiting the last node until we run out of rockets or the user intervenes
                    Some(spot) => {
                        out.flight.messages.push("Found potential landing spot.".to_string());
                        if let Err(e) = self.path_to0(input, s, nether, dimension_height, spot, true) {
                            out.flight.messages.push(e);
                        }
                        self.landing_spot = Some(spot);
                        self.going_to_landing_spot = true;
                    }
                    None => self.going_to_landing_spot = false,
                }
            }
            let last = self.behavior.as_ref().and_then(|b| b.path_manager.path.last().copied());
            if last.is_some_and(|l| dist_sq_center(input.pos, l) < 1.0) {
                if s.notification_on_path_complete && !self.reached_goal {
                    out.notification = Some("Pathing complete".to_string());
                }
                if s.disconnect_on_arrival && !self.reached_goal {
                    // don't be active when the user logs back in
                    self.on_lost_control(true);
                    out.disconnect = true;
                    out.done = true;
                    return out;
                }
                self.reached_goal = true;
                // we are going to a landing spot and we are in the last node of the path
                if self.going_to_landing_spot && self.landing_spot.is_some() {
                    self.state = State::Landing;
                    out.flight.messages.push("Above the landing spot, landing...".to_string());
                }
            }
        }
        if self.behavior.is_none() {
            out.done = true;
            return out;
        }

        if self.state == State::Landing {
            let end = self.landing_spot.or_else(|| self.behavior.as_ref().and_then(|b| b.path_manager.path.last().copied()));
            if let (true, Some(end)) = (input.fall_flying, end) {
                // this will be overwritten, probably, by the behavior tick
                let target = Rotation::new(
                    crate::look::calc_rotation_from_vec3d(crate::look::Vec3::new(input.pos[0], input.pos[1], input.pos[2]), crate::look::Vec3::new(f64::from(end.x) + 0.5, input.pos[1], f64::from(end.z) + 0.5), input.rotation).yaw,
                    0.0,
                );
                out.flight.rotation = Some(target);
                if input.pos[1] < f64::from(end.y - self.landing_column_height) {
                    out.flight.messages.push("bad landing spot, trying again...".to_string());
                    self.landing_spot_is_bad(end);
                }
            }
        }

        if input.fall_flying {
            if self.state == State::StartFlying {
                self.state = State::Flying;
            }
            let landing = self.state == State::Landing;
            let b = self.behavior.as_mut().unwrap();
            b.landing_mode = landing;
            let f = b.tick(input);
            merge(&mut out.flight, f);
            return out;
        } else if self.state == State::Landing {
            let flat = (input.motion[0] * input.motion[0] + input.motion[2] * input.motion[2]).sqrt();
            if flat > 0.001 {
                out.flight.messages.push("Landed, but still moving, waiting for velocity to die down... ".to_string());
                out.sneak = true;
                return out;
            }
            out.flight.messages.push("Done :)".to_string());
            self.on_lost_control(true);
            out.done = true;
            return out;
        }

        // on the ground, or falling and not yet gliding
        if matches!(self.state, State::Flying | State::StartFlying) {
            self.state = if input.on_ground && s.auto_jump { State::LocateJump } else { State::StartFlying };
        }
        if self.state == State::LocateJump {
            if self.should_land_for_safety(input, s) {
                out.flight.messages.push("Not taking off, because elytra durability or fireworks are so low that I would immediately emergency land anyway.".to_string());
                self.on_lost_control(true);
                out.done = true;
                return out;
            }
            match walk.path {
                WalkPath::Fall(src, dest) => {
                    let from = Pos::new((src.x + dest.x) / 2, (src.y + dest.y) / 2, (src.z + dest.z) / 2);
                    if let Some(b) = self.behavior.as_mut() {
                        b.destination_result = None;
                        b.path_to_destination(input, from);
                        out.flight.messages.extend(b.take_messages());
                    }
                    self.state = State::Pause;
                }
                WalkPath::NoFall => {
                    self.on_lost_control(true);
                    out.flight.messages.push(AUTO_JUMP_FAILURE_MSG.to_string());
                    out.done = true;
                    return out;
                }
                WalkPath::None => {}
            }
            if self.state == State::LocateJump {
                out.walk = WalkMode::Locate;
                return out;
            }
        }
        // yucky
        if self.state == State::Pause {
            match self.behavior.as_mut().and_then(|b| b.destination_result.take()) {
                Some(true) => self.state = State::GetToJump,
                Some(false) => {
                    self.on_lost_control(true);
                    out.done = true;
                    return out;
                }
                None => {}
            }
            if self.state == State::Pause {
                out.walk = WalkMode::Pause;
                return out;
            }
        }
        if self.state == State::GetToJump {
            // TODO 1.21.5 upstream: `fallDistance > 1.0f`
            let can_start_flying = input.motion[1] < -0.377 && !walk.safe_to_cancel && walk.in_fall;
            if can_start_flying {
                self.state = State::StartFlying;
            } else {
                out.walk = WalkMode::Path;
                return out;
            }
        }
        if self.state == State::StartFlying {
            if !walk.safe_to_cancel {
                // owned
                out.cancel_segment = true;
            }
            // TODO 1.21.5 upstream: `fallDistance > 1.0f`
            if input.motion[1] < -0.377 {
                out.flight.jump = true;
            }
        }
        out
    }

    // ---- the landing spot ----

    fn is_safe_block(&self, world: &dyn FlightWorld, s: &ElytraSettings, x: i32, y: i32, z: i32) -> bool {
        is_safe_block_name(&world.state(x, y, z).name, s.allow_land_on_nether_fortress)
    }

    /// `ElytraProcess.isAtEdge`: the block is next to a drop, so landing there is not safe.
    fn is_at_edge(&self, world: &dyn FlightWorld, s: &ElytraSettings, p: Pos) -> bool {
        [(0, -1), (0, 1), (1, 0), (-1, 0), (-1, -1), (1, -1), (-1, 1), (1, 1)].iter().any(|(dx, dz)| !self.is_safe_block(world, s, p.x + dx, p.y, p.z + dz))
    }

    fn is_column_air(&self, world: &dyn FlightWorld, spot: Pos, min_height: i32) -> bool {
        (spot.y + 1..=spot.y + min_height).all(|y| world.state(spot.x, y, spot.z).air)
    }

    fn has_air_bubble(&self, world: &dyn FlightWorld, pos: Pos) -> bool {
        let r = 4;
        for x in -r..=r {
            for y in -r..=r {
                for z in -r..=r {
                    if !world.state(pos.x + x, pos.y + y, pos.z + z).air {
                        return false;
                    }
                }
            }
        }
        true
    }

    fn check_landing_spot(&self, world: &dyn FlightWorld, s: &ElytraSettings, pos: Pos, checked: &mut HashSet<Pos>) -> Option<Pos> {
        let mut p = pos;
        while p.y >= world.min_y() {
            if !checked.insert(p) {
                return None;
            }
            let st = world.state(p.x, p.y, p.z);
            if is_safe_block_name(&st.name, s.allow_land_on_nether_fortress) {
                return if !self.is_at_edge(world, s, p) { Some(p) } else { None };
            } else if st.name != "air" {
                return None;
            }
            p = Pos::new(p.x, p.y - 1, p.z);
        }
        None // void
    }

    fn in_bounds(&self, world: &dyn FlightWorld, nether: bool, s: &ElytraSettings, p: Pos, dimension_height: i32) -> bool {
        let min_y = world.min_y();
        let max_y = if nether && !s.allow_above_roof { 127 } else { (min_y + 384).min(dimension_height + min_y) };
        p.y >= min_y && p.y < max_y
    }

    /// `findSafeLandingSpot`: a little of the search each tick, within half a tick's time.
    fn find_safe_landing_spot(&mut self, input: &FlightInput<'_>, s: &ElytraSettings, nether: bool) -> Option<Pos> {
        let start = input.feet();
        let world = input.world;
        let use_heightmap = input.pos[1] > f64::from(world.motion_blocking_height(start.x, start.z));
        let dest = self.behavior.as_ref().map(|b| b.destination)?;
        let compatible = self.landing_search.as_ref().is_some_and(|l| l.use_heightmap == use_heightmap && dist_sq_i(l.origin, start) <= 16 * 16);
        if !compatible {
            let target = if world.chunk_loaded(dest.x >> 4, dest.z >> 4) { dest } else { start };
            let mut l = LandingSearch { origin: start, use_heightmap, target, queue: BinaryHeap::new(), visited: HashSet::new(), checked: HashSet::new(), exhausted: false };
            l.queue.push(Queued { dist: dist_xz_sq(target, target), pos: target });
            self.landing_search = Some(l);
        } else {
            let l = self.landing_search.as_mut().unwrap();
            if l.visited.insert(start) {
                let d = dist_xz_sq(start, l.target);
                l.queue.push(Queued { dist: d, pos: start });
            }
        }
        // the height of the world, for the bounds: the world's own limit
        let height = world.max_y() - world.min_y() + 1;
        let mut l = self.landing_search.take().unwrap();
        let spot = self.advance_landing(&mut l, input, s, nether, height);
        if spot.is_none() && !l.exhausted {
            self.landing_search = Some(l);
        }
        spot
    }

    fn advance_landing(&mut self, l: &mut LandingSearch, input: &FlightInput<'_>, s: &ElytraSettings, nether: bool, height: i32) -> Option<Pos> {
        let world = input.world;
        let deadline = Instant::now() + LANDING_SEARCH_BUDGET;
        while let Some(q) = l.queue.pop() {
            if Instant::now() >= deadline {
                // not done: put it back for the next tick
                l.queue.push(q);
                return None;
            }
            let q = q.pos;
            if !world.chunk_loaded(q.x >> 4, q.z >> 4) {
                continue;
            }
            let found = if l.use_heightmap { self.advance_heightmap(l, input, s, nether, height, q) } else { self.advance_underground(l, input, s, nether, height, q) };
            if found.is_some() {
                return found;
            }
        }
        l.exhausted = true;
        None
    }

    fn push(l: &mut LandingSearch, p: Pos) {
        if l.visited.insert(p) {
            let d = dist_xz_sq(p, l.target);
            l.queue.push(Queued { dist: d, pos: p });
        }
    }

    fn advance_underground(&mut self, l: &mut LandingSearch, input: &FlightInput<'_>, s: &ElytraSettings, nether: bool, height: i32, pos: Pos) -> Option<Pos> {
        let world = input.world;
        if self.in_bounds(world, nether, s, pos, height) && world.state(pos.x, pos.y, pos.z).name == "air" {
            if let Some(actual) = self.check_landing_spot(world, s, pos, &mut l.checked) {
                self.landing_column_height = SHORT_LANDING_COLUMN_HEIGHT;
                let top = actual.above(self.landing_column_height);
                if self.is_column_air(world, actual, self.landing_column_height) && self.has_air_bubble(world, top) && !self.bad_landing_spots.contains(&top) {
                    return Some(top);
                }
            }
            for (dx, dy, dz) in [(0, 0, -1), (1, 0, 0), (0, 0, 1), (-1, 0, 0), (0, 1, 0), (0, -1, 0)] {
                Self::push(l, Pos::new(pos.x + dx, pos.y + dy, pos.z + dz));
            }
        }
        None
    }

    fn advance_heightmap(&mut self, l: &mut LandingSearch, input: &FlightInput<'_>, s: &ElytraSettings, nether: bool, height: i32, q: Pos) -> Option<Pos> {
        let world = input.world;
        let h = world.motion_blocking_height(q.x, q.z);
        let pos = Pos::new(q.x, h + 1, q.z);
        if self.in_bounds(world, nether, s, pos, height) && world.state(pos.x, pos.y, pos.z).name == "air" {
            if let Some(actual) = self.check_landing_spot(world, s, pos, &mut l.checked) {
                self.landing_column_height = if input.feet().y - actual.y < LONG_LANDING_COLUMN_HEIGHT { SHORT_LANDING_COLUMN_HEIGHT } else { LONG_LANDING_COLUMN_HEIGHT };
                let top = actual.above(self.landing_column_height);
                if self.has_air_bubble(world, top) && !self.bad_landing_spots.contains(&top) {
                    return Some(top);
                }
            }
            for (dx, dz) in [(0, -1), (1, 0), (0, 1), (-1, 0)] {
                Self::push(l, Pos::new(pos.x + dx, pos.y, pos.z + dz));
            }
        }
        None
    }
}

fn merge(into: &mut FlightOutput, f: FlightOutput) {
    if f.rotation.is_some() {
        into.rotation = f.rotation;
    }
    into.jump |= f.jump;
    if f.select_slot.is_some() {
        into.select_slot = f.select_slot;
    }
    into.use_item |= f.use_item;
    into.messages.extend(f.messages);
}

/// The squared distance from the player to the centre of a block (`position().distanceToSqr(last.getCenter())`).
fn dist_sq_center(pos: [f64; 3], p: Pos) -> f64 {
    let d = [pos[0] - (f64::from(p.x) + 0.5), pos[1] - (f64::from(p.y) + 0.5), pos[2] - (f64::from(p.z) + 0.5)];
    d[0] * d[0] + d[1] * d[1] + d[2] * d[2]
}

fn dist_sq_i(a: Pos, b: Pos) -> i64 {
    let (dx, dy, dz) = (i64::from(a.x) - i64::from(b.x), i64::from(a.y) - i64::from(b.y), i64::from(a.z) - i64::from(b.z));
    dx * dx + dy * dy + dz * dz
}

fn dist_xz_sq(a: Pos, b: Pos) -> i64 {
    let (dx, dz) = (i64::from(a.x) - i64::from(b.x), i64::from(a.z) - i64::from(b.z));
    dx * dx + dz * dz
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::{Fluid, State as BlockState};
    use crate::elytra::behavior::StackFacts;
    use crate::elytra::flight::{step, Aabb};
    use crate::elytra::Chunk;
    use crate::look::AimProcessor;
    use crate::raytrace::calc_look_direction_from_rotation;

    /// A flat world: stone below y 64, air above, nothing else. The world's height is 0 to 127.
    struct Flat {
        air: BlockState,
        stone: BlockState,
    }

    impl Flat {
        fn new() -> Flat {
            let mut air = BlockState::default();
            air.air = true;
            air.name = "air".to_string();
            air.fluid = Fluid::None;
            let mut stone = BlockState::default();
            stone.name = "stone".to_string();
            stone.shape_full = true;
            Flat { air, stone }
        }
    }

    impl FlightWorld for Flat {
        fn state(&self, _x: i32, y: i32, _z: i32) -> &BlockState {
            if y < 64 {
                &self.stone
            } else {
                &self.air
            }
        }
        fn chunk_loaded(&self, _: i32, _: i32) -> bool {
            true
        }
        fn motion_blocking_height(&self, _: i32, _: i32) -> i32 {
            64
        }
        fn min_y(&self) -> i32 {
            0
        }
        fn max_y(&self) -> i32 {
            127
        }
    }

    fn flat_chunk() -> Chunk {
        let mut c = Chunk::new();
        for s in 0..4 {
            c.fill_section(s, true);
        }
        c
    }

    fn rockets() -> Vec<StackFacts> {
        let mut main = vec![StackFacts::default(); 36];
        main[0] = StackFacts { count: 64, firework_boost: Some(1), ..StackFacts::default() };
        main
    }

    /// A player on elytra, simulated with the game's glide step and the firework's boost, flies to a block 300 blocks away over flat ground and lands.
    #[test]
    fn flies_to_a_block_and_lands_on_flat_ground() {
        let world = Flat { ..Flat::new() };
        let settings = ElytraSettings::default();
        let mut p = ElytraProcess::new();
        let main = rockets();
        let chest = Some(StackFacts { elytra: true, damage: 0, max_damage: 432, count: 1, firework_boost: None });
        let mut pos = [0.5, 90.0, 0.5];
        let mut motion = [0.0, -0.1, 0.8];
        let mut rot = Rotation::new(0.0, 5.0);
        let mut rocket: Option<i32> = None; // age of the rocket that carries the player
        let mut rocket_life = 0;

        let mk = |pos: [f64; 3], motion: [f64; 3], rot: Rotation, rocket: Option<i32>, world: &Flat, main: &[StackFacts], chest: Option<StackFacts>| -> (Vec<u8>, ()) {
            let _ = (pos, motion, rot, rocket, world, main, chest);
            (vec![], ())
        };
        let _ = mk;

        macro_rules! input {
            ($on_ground:expr) => {
                FlightInput {
                    world: &world,
                    pos,
                    motion,
                    bounding_box: Aabb { min: [pos[0] - 0.3, pos[1], pos[2] - 0.3], max: [pos[0] + 0.3, pos[1] + 0.6, pos[2] + 0.3] },
                    rotation: rot,
                    mouse_sensitivity: 0.5,
                    fall_flying: !$on_ground,
                    on_ground: $on_ground,
                    in_lava: false,
                    horizontal_collision: false,
                    vertical_collision: false,
                    attached_firework_age: rocket,
                    chest: chest.clone(),
                    main: &main,
                    now_ms: 0,
                }
            };
        }

        // the chunks the game has: a strip of flat ground around the line of flight
        {
            let input = input!(false);
            p.path_to(&input, &settings, false, 128, Pos::new(0, 70, 300)).expect("a destination in bounds");
            let npf = p.npf().unwrap().clone();
            for cx in -3..4 {
                for cz in -3..26 {
                    npf.insert_chunk(cx, cz, flat_chunk());
                }
            }
            // the first search began before the chunks came in; start it again so every run sees the same world
            p.path_to(&input, &settings, false, 128, Pos::new(0, 70, 300)).expect("a destination in bounds");
        }
        // let the search finish before the flight starts, so a run does not depend on how fast the thread is
        for _ in 0..400 {
            if p.behavior.as_ref().is_some_and(|b| !b.path_manager.path.is_empty()) {
                break;
            }
            let input = input!(false);
            p.tick(&input, &settings, false, 128, &WalkView::default());
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let mut landed = false;
        let mut msgs: Vec<String> = vec![];
        for _ in 0..3000 {
            let on_ground = pos[1] <= 64.0;
            // a real tick lasts 50 ms; give the search thread a little of that
            std::thread::sleep(std::time::Duration::from_millis(3));
            let input = input!(on_ground);
            let out = p.tick(&input, &settings, false, 128, &WalkView::default());
            msgs.extend(out.flight.messages.clone());
            if on_ground {
                landed = true;
                break;
            }
            if let Some(target) = out.flight.rotation {
                rot = AimProcessor::new(0.5).peek_rotation(rot, target);
            }
            if out.flight.use_item && rocket.is_none() {
                rocket = Some(0);
                rocket_life = 20;
            }
            let look = calc_look_direction_from_rotation(rot);
            let look = [look.x, look.y, look.z];
            motion = step(motion, look, rot.pitch);
            if rocket.is_some() {
                motion = [motion[0] + look[0] * 0.1 + (look[0] * 1.5 - motion[0]) * 0.5, motion[1] + look[1] * 0.1 + (look[1] * 1.5 - motion[1]) * 0.5, motion[2] + look[2] * 0.1 + (look[2] * 1.5 - motion[2]) * 0.5];
                rocket = rocket.map(|a| a + 1);
                rocket_life -= 1;
                if rocket_life <= 0 {
                    rocket = None;
                }
            }
            pos = [pos[0] + motion[0], pos[1] + motion[1], pos[2] + motion[2]];
        }
        assert!(landed, "never landed, at {pos:?}");
        assert!((pos[2] - 300.0).abs() < 60.0 && pos[0].abs() < 60.0, "landed at {pos:?}");
    }
}
