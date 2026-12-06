// baritone-rs engine: the elytra flight itself: the path to the destination (made in segments on another thread, mended around what is in the way),
// the angles and the firework to fly it, and the swap of a worn-out elytra. Ported from upstream's `ElytraBehavior` and its `PathManager`. The
// solution of the angles is made on the game thread at each tick (upstream also solves one tick ahead on a second thread; docs/deviations.md D48).
// LGPL-3.0-or-later, see lib.rs.
use super::context::{BuildLimitPathFinder, NetherPathfinderContext, PathError, Plan, SearchSettings, SkyView, UnpackedSegment};
use super::flight::{Aabb, FireworkBoost, FlightWorld, SolverContext, SolverSettings, Solver, TickableAim, V};
use crate::look::{AimProcessor, Rotation};
use crate::pos::Pos;
use crate::settings::ElytraSettings;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;

/// What the flight reads of one stack of the player's inventory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StackFacts {
    /// The item is an elytra.
    pub elytra: bool,
    pub damage: i32,
    pub max_damage: i32,
    pub count: i32,
    /// What `ElytraBehavior.getFireworkBoost` reads: the flight duration of a firework rocket that has no explosions; `None` for any other stack.
    pub firework_boost: Option<i32>,
}

impl StackFacts {
    pub fn durability_left(&self) -> i32 {
        self.max_damage - self.damage
    }
}

/// What the flight reads of the game at one tick.
pub struct FlightInput<'a> {
    pub world: &'a dyn FlightWorld,
    /// The player's feet, exactly.
    pub pos: V,
    pub motion: V,
    pub bounding_box: Aabb,
    pub rotation: Rotation,
    pub mouse_sensitivity: f64,
    pub fall_flying: bool,
    pub on_ground: bool,
    pub in_lava: bool,
    pub horizontal_collision: bool,
    pub vertical_collision: bool,
    /// The age of the firework rocket that carries the player, if there is one (`getAttachedFirework`).
    pub attached_firework_age: Option<i32>,
    /// The elytra the player wears, if any (the chest slot).
    pub chest: Option<StackFacts>,
    /// The main inventory: the hotbar first, then the rest, 36 stacks (`getInventory().items`).
    pub main: &'a [StackFacts],
    pub now_ms: i64,
}

impl FlightInput<'_> {
    pub fn feet(&self) -> Pos {
        Pos::new(self.pos[0].floor() as i32, (self.pos[1] + 0.1251).floor() as i32, self.pos[2].floor() as i32)
    }
}

/// What the process has told the behavior about itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Flying,
    GetToJump,
    Landing,
    Other,
}

/// What a tick of the flight asks the game to do.
#[derive(Clone, Debug, Default)]
pub struct FlightOutput {
    /// The target of the aim (`LookBehavior.updateTarget`), before the aim processor.
    pub rotation: Option<Rotation>,
    pub jump: bool,
    pub select_slot: Option<usize>,
    pub use_item: bool,
    pub messages: Vec<String>,
}

enum JobKind {
    Destination,
    Recalc { after: Vec<Pos>, complete: bool, up_to_incl: Option<usize> },
    Next { before: Vec<Pos>, start: Pos },
}

struct Job {
    rx: Receiver<Result<UnpackedSegment, PathError>>,
    kind: JobKind,
    began_ms: i64,
}

/// `ElytraBehavior.PathManager`.
pub struct PathManager {
    pub path: Arc<Vec<Pos>>,
    complete_path: bool,
    recalculating: bool,
    max_player_near: usize,
    ticks_near_unchanged: i32,
    player_near: usize,
    job: Option<Job>,
}

impl PathManager {
    fn new() -> PathManager {
        PathManager { path: Arc::new(vec![]), complete_path: true, recalculating: false, max_player_near: 0, ticks_near_unchanged: 0, player_near: 0, job: None }
    }

    pub fn is_complete(&self) -> bool {
        self.complete_path
    }
    pub fn near(&self) -> usize {
        self.player_near
    }
    pub fn clear(&mut self) {
        self.path = Arc::new(vec![]);
        self.complete_path = true;
        self.recalculating = false;
        self.player_near = 0;
        self.ticks_near_unchanged = 0;
        self.max_player_near = 0;
        self.job = None;
    }

    /// `updatePlayerNear`: the path point closest to the player, looked for by long jumps and then short ones from the last.
    pub fn update_player_near(&mut self, feet: Pos) {
        let path = &self.path;
        if path.is_empty() {
            return;
        }
        let dist = |i: usize| -> i64 {
            let (dx, dy, dz) = (i64::from(path[i].x) - i64::from(feet.x), i64::from(path[i].y) - i64::from(feet.y), i64::from(path[i].z) - i64::from(feet.z));
            dx * dx + dy * dy + dz * dz
        };
        let mut index = self.player_near.min(path.len() - 1);
        let mut i = index as i64;
        while i >= (index as i64 - 1000).max(0) {
            if dist(i as usize) < dist(index) {
                index = i as usize; // intentional: this changes the bound of the loop
            }
            i -= 10;
        }
        let mut i = index;
        while i < (index + 1000).min(path.len()) {
            if dist(i) < dist(index) {
                index = i;
            }
            i += 10;
        }
        let mut i = index as i64;
        while i >= (index as i64 - 50).max(0) {
            if dist(i as usize) < dist(index) {
                index = i as usize;
            }
            i -= 1;
        }
        let mut i = index;
        while i < (index + 50).min(path.len()) {
            if dist(i) < dist(index) {
                index = i;
            }
            i += 1;
        }
        self.player_near = index;
    }
}

/// `ElytraBehavior`.
pub struct ElytraBehavior {
    pub destination: Pos,
    append_destination: bool,
    pub npf: Arc<NetherPathfinderContext>,
    pub path_manager: PathManager,
    build_limit: Option<BuildLimitPathFinder>,
    settings: ElytraSettings,
    /// Remaining cool-down ticks between firework usage.
    remaining_firework_ticks: i32,
    /// Remaining cool-down ticks after the player's position and rotation are reset by the server.
    remaining_set_back_ticks: i32,
    pub landing_mode: bool,
    /// The most recent minimum number of firework boost ticks, equivalent to `10 * (1 + Flight)`.
    minimum_boost_ticks: i32,
    deployed_firework_last_tick: bool,
    next_tick_boost_counter: [i32; 2],
    time_last_cache_cull_ms: i64,
    /// Ticks until the next try to put on a new elytra.
    swap_cooldown: i32,
    said_no_elytra: bool,
    /// What the process is doing, set before each tick.
    pub phase: Phase,
    /// A destination that cannot be landed at (`ElytraProcess.landingSpotIsBad`), for the process to take.
    pub bad_landing: Option<Pos>,
    /// The end of the last search to the destination (`pathToDestination(from).whenComplete`): `Some(true)` when it found a path.
    pub destination_result: Option<bool>,
    // what the game may draw
    pub simulation_line: Option<Vec<V>>,
    pub aim_pos: Option<Pos>,
    pub visible_path: Vec<Pos>,
    messages: Vec<String>,
}

/// A `SkyView` of a `FlightWorld`.
struct Sky<'a>(&'a dyn FlightWorld);
impl SkyView for Sky<'_> {
    fn chunk_loaded(&self, cx: i32, cz: i32) -> bool {
        self.0.chunk_loaded(cx, cz)
    }
    fn motion_blocking_height(&self, x: i32, z: i32) -> i32 {
        self.0.motion_blocking_height(x, z)
    }
    fn max_y(&self) -> i32 {
        self.0.max_y()
    }
    fn min_y(&self) -> i32 {
        self.0.min_y()
    }
}

fn pos_str(p: Pos) -> String {
    format!("{} {} {}", p.x, p.y, p.z)
}

impl ElytraBehavior {
    pub fn new(npf: Arc<NetherPathfinderContext>, destination: Pos, append_destination: bool, settings: ElytraSettings, world: &dyn FlightWorld) -> Result<ElytraBehavior, String> {
        let build_limit = if npf.is_nether() {
            settings.allow_above_roof && settings.allow_above_build_limit
        } else {
            settings.allow_above_build_limit
        };
        let build_limit = if build_limit { Some(BuildLimitPathFinder::new(&Sky(world), &npf, settings.long_distance_threshold)?) } else { None };
        Ok(ElytraBehavior {
            destination,
            append_destination,
            npf,
            path_manager: PathManager::new(),
            build_limit,
            settings,
            remaining_firework_ticks: 0,
            remaining_set_back_ticks: 0,
            landing_mode: false,
            minimum_boost_ticks: 0,
            deployed_firework_last_tick: false,
            next_tick_boost_counter: [0; 2],
            time_last_cache_cull_ms: 0,
            swap_cooldown: 0,
            said_no_elytra: false,
            phase: Phase::Other,
            bad_landing: None,
            destination_result: None,
            simulation_line: None,
            aim_pos: None,
            visible_path: vec![],
            messages: vec![],
        })
    }

    pub fn set_settings(&mut self, s: &ElytraSettings) {
        self.settings = s.clone();
    }

    fn verbose(&mut self, m: String) {
        if self.settings.chat_spam {
            self.messages.push(m);
        }
    }

    fn say(&mut self, m: &str) {
        self.messages.push(m.to_string());
    }

    pub fn take_messages(&mut self) -> Vec<String> {
        std::mem::take(&mut self.messages)
    }

    /// `fixDestination`: so the search does not get stuck pathfinding through the roof.
    fn fix_destination(&self, input: &FlightInput<'_>, dst: Pos) -> Pos {
        if self.npf.is_nether() {
            if input.pos[1] >= 128.0 && dst.y < 128 {
                return Pos::new(dst.x, 128, dst.z);
            } else if input.pos[1] < 128.0 && dst.y >= 128 {
                return Pos::new(dst.x, 64, dst.z);
            }
        }
        dst
    }

    pub fn destination_fixed(&self, input: &FlightInput<'_>) -> Pos {
        self.fix_destination(input, self.destination)
    }

    fn search_settings(&self) -> SearchSettings {
        SearchSettings { predict_terrain: self.settings.predict_terrain, allow_tight_spaces: self.settings.allow_tight_spaces }
    }

    /// `path0`: starts a search from `src` to `dst`, whose segment is then changed by the job's kind and becomes the path.
    fn path0(&mut self, input: &FlightInput<'_>, src: Pos, dst: Pos, kind: JobKind) {
        let s = self.search_settings();
        let npf = self.npf.clone();
        let plan = match &self.build_limit {
            Some(b) => b.plan(&Sky(input.world), src, dst),
            None => Plan::Search { src, dst },
        };
        let (tx, rx) = channel();
        match plan {
            Plan::Ready(seg) => {
                let _ = tx.send(Ok(seg));
            }
            Plan::Search { src, dst } => {
                std::thread::spawn(move || {
                    let _ = tx.send(npf.path_find(src, dst, s));
                });
            }
            Plan::Incomplete { src, dst } => {
                std::thread::spawn(move || {
                    let _ = tx.send(npf.path_find(src, dst, s).map(|seg| UnpackedSegment { path: seg.collect(), finished: false }));
                });
            }
            Plan::After { before, src, dst } => {
                std::thread::spawn(move || {
                    let r = npf.path_find(src, dst, s).map(|np| {
                        let mut path = before;
                        path.extend(np.collect());
                        UnpackedSegment { path, finished: np.finished }
                    });
                    let _ = tx.send(r);
                });
            }
        }
        self.path_manager.job = Some(Job { rx, kind, began_ms: input.now_ms });
    }

    /// `PathManager.pathToDestination(from)`.
    pub fn path_to_destination(&mut self, input: &FlightInput<'_>, from: Pos) {
        let dst = self.destination_fixed(input);
        self.path_manager.recalculating = true;
        self.path0(input, from, dst, JobKind::Destination);
    }

    /// `ElytraBehavior.pathTo`: the first path, unless the process first walks to a place to jump from.
    pub fn path_to(&mut self, input: &FlightInput<'_>) {
        if !self.settings.auto_jump || input.fall_flying {
            self.path_to_destination(input, input.feet());
        }
    }

    /// `PathManager.pathRecalcSegment`.
    fn path_recalc_segment(&mut self, input: &FlightInput<'_>, up_to_incl: Option<usize>) {
        if self.path_manager.recalculating {
            return;
        }
        self.path_manager.recalculating = true;
        let path = self.path_manager.path.clone();
        let after: Vec<Pos> = up_to_incl.map_or(vec![], |u| path[u + 1..].to_vec());
        let complete = self.path_manager.complete_path;
        let dst = match up_to_incl {
            Some(u) => self.fix_destination(input, path[u]),
            None => self.destination_fixed(input),
        };
        self.path0(input, input.feet(), dst, JobKind::Recalc { after, complete, up_to_incl });
    }

    /// `PathManager.pathNextSegment`.
    fn path_next_segment(&mut self, input: &FlightInput<'_>, after_incl: usize) {
        if self.path_manager.recalculating {
            return;
        }
        self.path_manager.recalculating = true;
        let path = self.path_manager.path.clone();
        let before = path[..=after_incl].to_vec();
        let start = path[after_incl];
        let dst = self.destination_fixed(input);
        self.path0(input, start, dst, JobKind::Next { before, start });
    }

    /// The end of a search that was asked for: `path0`'s `thenApply(operator).thenAcceptAsync(setPath)` and the `whenComplete` of its caller.
    fn poll_job(&mut self, input: &FlightInput<'_>) {
        let Some(job) = &self.path_manager.job else { return };
        let result = match job.rx.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(PathError::Other("the search thread is gone".to_string())),
        };
        let job = self.path_manager.job.take().unwrap();
        self.path_manager.recalculating = false;
        let took = (input.now_ms - job.began_ms) as f64 / 1000.0;
        match (result, job.kind) {
            (Ok(seg), JobKind::Destination) => {
                self.set_path(input, seg);
                let p = &self.path_manager.path;
                let distance = if p.len() > 1 { dist(p[0], p[p.len() - 1]) } else { 0.0 };
                let m = if self.path_manager.complete_path { format!("Computed path ({distance:.1} blocks in {took:.4} seconds)") } else { format!("Computed segment (Next {distance:.1} blocks in {took:.4} seconds)") };
                self.verbose(m);
                self.destination_result = Some(true);
            }
            (Err(e), JobKind::Destination) => {
                self.job_failed(e, "Failed to compute path to destination");
                self.destination_result = Some(false);
            }
            (Ok(seg), JobKind::Recalc { after, complete, up_to_incl }) => {
                let finished = seg.finished;
                let seg = seg.append(&after, complete || (finished && up_to_incl.is_none()));
                self.set_path(input, seg);
                self.verbose("Recalculated segment".to_string());
            }
            (Err(e), JobKind::Recalc { .. }) => self.job_failed(e, "Failed to recompute segment"),
            (Ok(seg), JobKind::Next { before, .. }) => {
                let before_len = before.len();
                let seg = seg.prepend(&before);
                self.set_path(input, seg);
                let p = &self.path_manager.path;
                let recompute = p.len() as i64 - before_len as i64 - 1;
                let distance = if recompute > 0 { dist(p[0], p[recompute as usize]) } else { 0.0 };
                let m = if self.path_manager.complete_path { format!("Computed path ({distance:.1} blocks in {took:.4} seconds)") } else { format!("Computed segment (Next {distance:.1} blocks in {took:.4} seconds)") };
                self.verbose(m);
            }
            (Err(e), JobKind::Next { start, .. }) => {
                self.job_failed(e, "Failed to compute next segment");
                let d = [input.pos[0] - (f64::from(start.x) + 0.5), input.pos[1] - (f64::from(start.y) + 0.5), input.pos[2] - (f64::from(start.z) + 0.5)];
                if d[0] * d[0] + d[1] * d[1] + d[2] * d[2] < 16.0 * 16.0 {
                    self.verbose("Player is near the segment start, therefore repeating this calculation is pointless. Marking as complete".to_string());
                    self.path_manager.complete_path = true;
                }
            }
        }
    }

    fn job_failed(&mut self, e: PathError, text: &str) {
        match e {
            PathError::Failed => self.say(text),
            PathError::Other(s) => self.say(&format!("Unhandled exception in the elytra search: {s}")),
        }
    }

    /// `PathManager.setPath`.
    fn set_path(&mut self, input: &FlightInput<'_>, segment: UnpackedSegment) {
        let mut path = segment.collect();
        if self.append_destination {
            let dest = self.destination_fixed(input);
            let last = path.last().copied();
            let solver = self.solver(input);
            if last.is_some_and(|l| solver.clear_view([f64::from(dest.x), f64::from(dest.y), f64::from(dest.z)], [f64::from(l.x), f64::from(l.y), f64::from(l.z)], false)) {
                path.push(dest);
            } else {
                self.say(&format!("unable to land at {}", pos_str(dest)));
                self.bad_landing = Some(dest);
            }
        }
        let pm = &mut self.path_manager;
        pm.path = Arc::new(path);
        pm.complete_path = segment.finished;
        pm.player_near = 0;
        pm.ticks_near_unchanged = 0;
        pm.max_player_near = 0;
    }

    fn solver<'a>(&'a self, input: &'a FlightInput<'a>) -> Solver<'a> {
        Solver {
            world: input.world,
            npf: &self.npf,
            settings: SolverSettings { minimum_avoidance: self.settings.minimum_avoidance, pitch_range: self.settings.pitch_range, simulation_ticks: self.settings.simulation_ticks },
            landing_mode: self.landing_mode,
        }
    }

    /// `onChunkEvent`'s packing and `queueBlockUpdate`, and the server's set-back (`onReceivePacket`).
    pub fn on_set_back(&mut self) {
        self.remaining_set_back_ticks = self.settings.firework_setback_use_delay;
    }

    pub fn destroy(&mut self) {
        // a search still running is let go of: its answer has nowhere to go (the context is shared and is only cancelled when the flight ends for good)
        self.path_manager.job = None;
    }

    /// `ElytraBehavior.onTick`: every tick the process is active.
    pub fn on_tick(&mut self, input: &FlightInput<'_>) -> FlightOutput {
        let mut out = FlightOutput::default();
        self.poll_job(input);
        if self.swap_cooldown > 0 {
            self.swap_cooldown -= 1;
        }

        // Certified mojang employee incident
        if self.remaining_firework_ticks > 0 {
            self.remaining_firework_ticks -= 1;
        }
        if self.remaining_set_back_ticks > 0 {
            self.remaining_set_back_ticks -= 1;
        }
        if input.attached_firework_age.is_none() {
            self.minimum_boost_ticks = 0;
        }

        self.simulation_line = None;
        self.aim_pos = None;
        self.visible_path.clear();

        if !self.path_manager.path.is_empty() {
            self.path_manager_tick(input);
            let near = self.path_manager.player_near;
            let path = &self.path_manager.path;
            self.visible_path = path[near.saturating_sub(30)..(near + 100).min(path.len())].to_vec();
        }

        if (input.now_ms - self.time_last_cache_cull_ms) / 1000 > self.settings.time_between_cache_cull_secs {
            let (cx, cz) = (input.feet().x >> 4, input.feet().z >> 4);
            self.npf.cull_far_chunks(cx, cz, self.settings.cache_cull_distance);
            self.time_last_cache_cull_ms = input.now_ms;
        }
        out.messages = self.take_messages();
        out
    }

    /// `PathManager.tick`.
    fn path_manager_tick(&mut self, input: &FlightInput<'_>) {
        self.path_manager.update_player_near(input.feet());
        let prev_max = self.path_manager.max_player_near;
        self.path_manager.max_player_near = prev_max.max(self.path_manager.player_near);
        if self.path_manager.max_player_near == prev_max && input.fall_flying {
            self.path_manager.ticks_near_unchanged += 1;
        } else {
            self.path_manager.ticks_near_unchanged = 0;
        }
        // Obstacles are more important than an incomplete path, handle those first.
        self.pathfind_around_obstacles(input);
        self.attempt_next_segment(input);
    }

    /// `PathManager.pathfindAroundObstacles`.
    fn pathfind_around_obstacles(&mut self, input: &FlightInput<'_>) {
        if self.path_manager.recalculating {
            return;
        }
        let path = self.path_manager.path.clone();
        let range_start = self.path_manager.player_near;
        let mut range_end = range_start;
        while range_end < path.len() && self.npf.has_chunk(path[range_end].x >> 4, path[range_end].z >> 4) {
            range_end += 1;
        }
        // range_end now represents an index either not in the path, or just outside render distance
        if range_start >= range_end {
            // not loaded yet?
            return;
        }
        let rs = path[range_start];
        if !self.solver(input).passable(rs.x, rs.y, rs.z) {
            // we're in a wall. previous iterations of this function SHOULD have fixed this by now
            return;
        }
        if self.phase != Phase::Landing && self.path_manager.ticks_near_unchanged > 100 {
            self.path_recalc_segment(input, Some(range_end - 1));
            self.verbose("Recalculating segment, no progress in last 100 ticks".to_string());
            self.path_manager.ticks_near_unchanged = 0;
            return;
        }
        let mut can_see_any = false;
        let feet = [input.pos[0].floor(), input.pos[1].floor(), input.pos[2].floor()];
        let head = [input.pos[0], input.pos[1] + 1.62, input.pos[2]];
        let vec = |p: Pos| [f64::from(p.x), f64::from(p.y), f64::from(p.z)];
        for i in range_start..range_end.saturating_sub(1) {
            // once we can see one node there's no point casting two more rays to every node after it, and those rays get longer the further along the path we go
            let blocked = {
                let solver = self.solver(input);
                if !can_see_any && (solver.clear_view(feet, vec(path[i]), false) || solver.clear_view(head, vec(path[i]), false)) {
                    can_see_any = true;
                }
                !solver.clear_view(vec(path[i]), vec(path[i + 1]), false)
            };
            if blocked {
                // obstacle. where do we return to pathing? if the end of render distance is closer to goal, then that's fine, otherwise we'd be
                // "digging our hole deeper" and making an already bad backtrack worse
                let dest = self.destination_fixed(input);
                let feet_pos = input.feet();
                let rejoin = if dist_sq(path[range_end - 1], dest) < dist_sq(feet_pos, dest) { Some(range_end - 1) } else { None };
                let blockage = path[i];
                self.path_recalc_segment(input, rejoin);
                self.verbose(format!("Recalculating segment around path blockage near {}", pos_str(blockage)));
                return;
            }
        }
        if !can_see_any && range_start + 2 < range_end && self.phase != Phase::GetToJump {
            self.path_recalc_segment(input, Some(range_end - 1));
            self.verbose("Recalculating segment since no path points were visible".to_string());
        }
    }

    /// `PathManager.attemptNextSegment`.
    fn attempt_next_segment(&mut self, input: &FlightInput<'_>) {
        if self.path_manager.recalculating || self.path_manager.path.is_empty() {
            return;
        }
        let last = self.path_manager.path.len() - 1;
        let last_pos = self.path_manager.path[last];
        // `isLoaded` cannot be used here as it says no if the y is beyond the build limits
        if !self.path_manager.complete_path && input.world.chunk_loaded(last_pos.x >> 4, last_pos.z >> 4) {
            self.path_next_segment(input, last);
        }
    }

    fn solver_context(&self, input: &FlightInput<'_>) -> SolverContext {
        let boost = FireworkBoost::new(input.attached_firework_age, self.minimum_boost_ticks);
        SolverContext {
            path: self.path_manager.path.clone(),
            player_near: self.path_manager.player_near,
            start: input.pos,
            motion: input.motion,
            bounding_box: input.bounding_box,
            ignore_lava: input.in_lava,
            boost,
            aim: TickableAim { aim: AimProcessor::new(input.mouse_sensitivity), prev: input.rotation },
            player_rotation: input.rotation,
        }
    }

    /// `ElytraBehavior.tick`: while the process is in control and the player flies.
    pub fn tick(&mut self, input: &FlightInput<'_>) -> FlightOutput {
        let mut out = FlightOutput::default();
        if self.path_manager.path.is_empty() {
            return out;
        }
        if input.horizontal_collision {
            self.verbose("hbonk".to_string());
        }
        if input.vertical_collision {
            self.verbose("vbonk".to_string());
        }
        self.try_swap_elytra(input, &mut out);
        let context = self.solver_context(input);
        let solution = self.solver(input).solve_angles(&context, &|| false);
        if self.deployed_firework_last_tick {
            self.next_tick_boost_counter[usize::from(context.boost.is_boosted())] += 1;
            self.deployed_firework_last_tick = false;
        }
        if input.in_lava {
            out.jump = true;
        }
        let Some(solution) = solution else {
            self.verbose("no solution".to_string());
            out.messages = self.take_messages();
            return out;
        };
        out.rotation = Some(solution.rotation);
        if !solution.solved_pitch {
            self.verbose("no pitch solution, probably gonna crash in a few ticks LOL!!!".to_string());
        } else {
            let g = solution.going_to.unwrap();
            self.aim_pos = Some(Pos::new(g[0].floor() as i32, g[1].floor() as i32, g[2].floor() as i32));
            self.tick_use_fireworks(input, solution.context.start, g, solution.context.boost.is_boosted(), solution.force_use_firework || input.in_lava, &mut out);
        }
        if !solution.steps.is_empty() {
            self.simulation_line = Some(solution.steps.clone());
        }
        out.messages = self.take_messages();
        out
    }

    /// `tickUseFireworks`.
    fn tick_use_fireworks(&mut self, input: &FlightInput<'_>, start: V, going_to: V, is_boosted: bool, force: bool, out: &mut FlightOutput) {
        if self.remaining_set_back_ticks > 0 {
            return;
        }
        if self.landing_mode {
            return;
        }
        let use_on_descend = !self.settings.conserve_fireworks || input.pos[1] < going_to[1] + 5.0;
        let my = if input.pos[1] < going_to[1] { input.motion[1].max(0.0) } else { input.motion[1] };
        let current_speed = input.motion[0] * input.motion[0] + my * my + input.motion[2] * input.motion[2];
        let speed = self.settings.firework_speed;
        let far = {
            let d = [start[0] - (going_to[0] + 0.5), start[1] - input.pos[1], start[2] - (going_to[2] + 0.5)];
            (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() > 5.0
        };
        if self.remaining_firework_ticks <= 0 && (force || (!is_boosted && use_on_descend && (input.pos[1] < going_to[1] - 5.0 || far) && current_speed < speed * speed)) {
            // fireworks that boost are all there are: the stack is a rocket without explosions
            let Some(slot) = input.main.iter().take(9).position(|s| s.firework_boost.is_some()) else {
                self.say("no fireworks");
                return;
            };
            self.verbose(format!("attempting to use firework{}", if force { " (forced)" } else { "" }));
            out.select_slot = Some(slot);
            out.use_item = true;
            self.minimum_boost_ticks = 10 * (1 + input.main[slot].firework_boost.unwrap_or(0));
            self.remaining_firework_ticks = 10;
            self.deployed_firework_last_tick = true;
        }
    }

    /// `findGoodElytra`.
    fn find_good_elytra(&self, input: &FlightInput<'_>) -> Option<usize> {
        input.main.iter().take(36).position(|s| s.elytra && s.durability_left() > self.settings.minimum_durability)
    }

    /// `trySwapElytra`: the worn elytra is nearly broken. Upstream clicks the inventory three times to put a good one on; here a good elytra in the
    /// hotbar is put on with the right button, as the game does for armour in the hand (docs/deviations.md D48).
    fn try_swap_elytra(&mut self, input: &FlightInput<'_>, out: &mut FlightOutput) {
        if !self.settings.auto_swap || self.swap_cooldown > 0 {
            return;
        }
        let Some(chest) = &input.chest else { return };
        if !chest.elytra || chest.durability_left() > self.settings.minimum_durability {
            return;
        }
        match self.find_good_elytra(input) {
            Some(good) if good < 9 => {
                out.select_slot = Some(good);
                out.use_item = true;
                self.swap_cooldown = 20;
            }
            Some(_) => {
                if !self.said_no_elytra {
                    self.said_no_elytra = true;
                    self.say("The worn elytra is nearly broken and the good one is not in the hotbar: put it there and it is worn.");
                }
            }
            None => {}
        }
    }
}

fn dist(a: Pos, b: Pos) -> f64 {
    dist_sq(a, b).sqrt()
}

fn dist_sq(a: Pos, b: Pos) -> f64 {
    let (dx, dy, dz) = (f64::from(a.x - b.x), f64::from(a.y - b.y), f64::from(a.z - b.z));
    dx * dx + dy * dy + dz * dz
}
