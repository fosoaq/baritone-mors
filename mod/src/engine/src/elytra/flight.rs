// baritone-rs engine: where to point the player flying on elytra: the simulation of a glide, the choice of the pitch and the point on the path to fly
// at. Ported from upstream's `ElytraBehavior` (`solveAngles`, `solvePitch`, `simulate`, `step`, `isHitboxClear`, `clearView`, `passable`) and its
// `SolverContext`, `FireworkBoost`, `Solution`. LGPL-3.0-or-later, see lib.rs.
use super::context::NetherPathfinderContext;
use crate::blocks::State;
use crate::look::{calc_rotation_from_vec3d, AimProcessor, Rotation, Vec3};
use crate::mth;
use crate::pos::Pos;
use crate::raytrace::{blocks_ray, calc_look_direction_from_rotation};
use std::sync::Arc;

pub type V = [f64; 3];

fn add(a: V, b: V) -> V {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn scale(a: V, k: f64) -> V {
    [a[0] * k, a[1] * k, a[2] * k]
}
fn dot(a: V, b: V) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn length_sqr(a: V) -> f64 {
    dot(a, a)
}
fn length(a: V) -> f64 {
    length_sqr(a).sqrt()
}
fn normalize(a: V) -> V {
    let d = length(a);
    if d < 1.0e-5 {
        [0.0; 3]
    } else {
        scale(a, 1.0 / d)
    }
}
fn distance(a: V, b: V) -> f64 {
    length(sub(a, b))
}
fn vec_of(p: Pos) -> V {
    [f64::from(p.x), f64::from(p.y), f64::from(p.z)]
}
fn to_vec3(a: V) -> Vec3 {
    Vec3::new(a[0], a[1], a[2])
}
/// `BaritoneMath.fastFloor`.
fn fast_floor(d: f64) -> i32 {
    let i = d as i32;
    if d < f64::from(i) {
        i - 1
    } else {
        i
    }
}
/// `BaritoneMath.fastCeil`.
fn fast_ceil(d: f64) -> i32 {
    let i = d as i32;
    if d > f64::from(i) {
        i + 1
    } else {
        i
    }
}

/// `AABB`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb {
    pub min: V,
    pub max: V,
}

impl Aabb {
    pub fn inflate(&self, g: f64) -> Aabb {
        Aabb { min: [self.min[0] - g, self.min[1] - g, self.min[2] - g], max: [self.max[0] + g, self.max[1] + g, self.max[2] + g] }
    }
    pub fn expand_towards(&self, d: V) -> Aabb {
        let (mut min, mut max) = (self.min, self.max);
        for i in 0..3 {
            if d[i] < 0.0 {
                min[i] += d[i];
            } else if d[i] > 0.0 {
                max[i] += d[i];
            }
        }
        Aabb { min, max }
    }
    pub fn moved(&self, d: V) -> Aabb {
        Aabb { min: add(self.min, d), max: add(self.max, d) }
    }
}

/// What the flight reads of the world, beyond the nether pathfinder's chunks.
pub trait FlightWorld {
    /// The state of the block.
    fn state(&self, x: i32, y: i32, z: i32) -> &State;
    /// `getChunkSource().hasChunk`.
    fn chunk_loaded(&self, cx: i32, cz: i32) -> bool;
    /// `getHeight(Heightmap.Types.MOTION_BLOCKING, x, z)`.
    fn motion_blocking_height(&self, x: i32, z: i32) -> i32;
    /// `getMinY`.
    fn min_y(&self) -> i32;
    /// `getMaxY`: the highest block's y.
    fn max_y(&self) -> i32;
    /// `Level.clip` with `ClipContext.Block.COLLIDER` and `Fluid.NONE`: whether the segment reaches its end. The default walks the blocks the segment
    /// crosses and stops at one that `blocks_ray` says is a wall (docs/deviations.md D48).
    fn clip_clear(&self, a: V, b: V) -> bool {
        let d = sub(b, a);
        let (mut x, mut y, mut z) = (fast_floor(a[0]), fast_floor(a[1]), fast_floor(a[2]));
        let (ex, ey, ez) = (fast_floor(b[0]), fast_floor(b[1]), fast_floor(b[2]));
        let step = [if d[0] > 0.0 { 1 } else { -1 }, if d[1] > 0.0 { 1 } else { -1 }, if d[2] > 0.0 { 1 } else { -1 }];
        let mut t_max = [f64::INFINITY; 3];
        let mut t_delta = [f64::INFINITY; 3];
        let cell = [x, y, z];
        for i in 0..3 {
            if d[i] != 0.0 {
                t_delta[i] = (1.0 / d[i]).abs();
                let next = if step[i] > 0 { f64::from(cell[i] + 1) } else { f64::from(cell[i]) };
                t_max[i] = (next - a[i]) / d[i];
            }
        }
        let mut guard = 0;
        loop {
            if blocks_ray(self.state(x, y, z)) {
                return false;
            }
            if (x == ex && y == ey && z == ez) || guard > 4096 {
                return true;
            }
            guard += 1;
            if t_max[0] < t_max[1] && t_max[0] < t_max[2] {
                if t_max[0] > 1.0 {
                    return true;
                }
                x += step[0];
                t_max[0] += t_delta[0];
            } else if t_max[1] < t_max[2] {
                if t_max[1] > 1.0 {
                    return true;
                }
                y += step[1];
                t_max[1] += t_delta[1];
            } else {
                if t_max[2] > 1.0 {
                    return true;
                }
                z += step[2];
                t_max[2] += t_delta[2];
            }
        }
    }
}

/// `FireworkBoost`.
#[derive(Clone, Copy, Debug)]
pub struct FireworkBoost {
    ticks_existed: Option<i32>,
    minimum: i32,
    maximum: i32,
}

impl FireworkBoost {
    /// `ticks_existed` is the age of the firework rocket that carries the player, if there is one.
    pub fn new(ticks_existed: Option<i32>, minimum_boost_ticks: i32) -> FireworkBoost {
        // this.lifetime = 10 * i + this.rand.nextInt(6) + this.rand.nextInt(7);
        FireworkBoost { ticks_existed, minimum: minimum_boost_ticks, maximum: minimum_boost_ticks + 11 }
    }
    pub fn is_boosted(&self) -> bool {
        self.ticks_existed.is_some()
    }
    /// The guaranteed number of remaining ticks with boost.
    pub fn guaranteed_boost_ticks(&self) -> i32 {
        self.ticks_existed.map_or(0, |t| (self.minimum - t).max(0))
    }
    /// The maximum number of remaining ticks with boost.
    pub fn maximum_boost_ticks(&self) -> i32 {
        self.ticks_existed.map_or(0, |t| (self.maximum - t).max(0))
    }
}

impl PartialEq for FireworkBoost {
    fn eq(&self, o: &FireworkBoost) -> bool {
        if !self.is_boosted() && !o.is_boosted() {
            return true;
        }
        self.ticks_existed == o.ticks_existed && self.minimum == o.minimum && self.maximum == o.maximum
    }
}

/// `ITickableAimProcessor`: the aim processor with the rotation it has reached, to look ahead a tick at a time.
#[derive(Clone, Copy, Debug)]
pub struct TickableAim {
    pub aim: AimProcessor,
    pub prev: Rotation,
}

impl TickableAim {
    /// `nextRotation`: what the game is asked to turn to for this aim, which is then where the player looks.
    pub fn next_rotation(&mut self, rotation: Rotation) -> Rotation {
        let actual = self.aim.peek_rotation(self.prev, rotation);
        self.prev = actual;
        actual
    }
}

/// `SolverContext`: the state a solution is for.
#[derive(Clone)]
pub struct SolverContext {
    pub path: Arc<Vec<Pos>>,
    pub player_near: usize,
    pub start: V,
    pub motion: V,
    pub bounding_box: Aabb,
    pub ignore_lava: bool,
    pub boost: FireworkBoost,
    pub aim: TickableAim,
    pub player_rotation: Rotation,
}

impl PartialEq for SolverContext {
    fn eq(&self, o: &SolverContext) -> bool {
        Arc::ptr_eq(&self.path, &o.path) && self.player_near == o.player_near && self.start == o.start && self.motion == o.motion && self.bounding_box == o.bounding_box && self.ignore_lava == o.ignore_lava && self.boost == o.boost
    }
}

/// `Solution`.
#[derive(Clone)]
pub struct Solution {
    pub context: SolverContext,
    pub rotation: Rotation,
    pub going_to: Option<V>,
    pub solved_pitch: bool,
    pub force_use_firework: bool,
    /// The simulated displacement the pitch was chosen by (`simulationLine`).
    pub steps: Vec<V>,
}

struct PitchResult {
    pitch: f32,
    dot: f64,
    steps: Vec<V>,
}

/// The settings the solver reads.
#[derive(Clone, Copy, Debug)]
pub struct SolverSettings {
    pub minimum_avoidance: f64,
    pub pitch_range: i32,
    pub simulation_ticks: i32,
}

/// The solver: `ElytraBehavior`'s methods that choose the angles.
pub struct Solver<'a> {
    pub world: &'a dyn FlightWorld,
    pub npf: &'a NetherPathfinderContext,
    pub settings: SolverSettings,
    pub landing_mode: bool,
}

impl Solver<'_> {
    /// `passable(x, y, z)`: the nether pathfinder's chunks. Outside the world's height nothing is in the way.
    pub fn passable(&self, x: i32, y: i32, z: i32) -> bool {
        if y >= self.world.max_y() || y < self.world.min_y() {
            return true;
        }
        self.npf.passable(x, y, z)
    }

    /// `passable(x, y, z, ignoreLava)`: ignoring lava the world's own blocks decide: air or lava.
    fn passable_with(&self, x: i32, y: i32, z: i32, ignore_lava: bool) -> bool {
        if ignore_lava {
            let s = self.world.state(x, y, z);
            s.air || matches!(s.fluid, crate::blocks::Fluid::Lava | crate::blocks::Fluid::FlowingLava)
        } else {
            self.passable(x, y, z)
        }
    }

    /// `raytrace(Vec3, Vec3)`: the pathfinder's ray inside its height, the world's clip outside it.
    pub fn raytrace(&self, start: V, end: V) -> bool {
        let max_height = self.npf.max_height() + self.world.min_y();
        let min_height = self.world.min_y();
        let oob = start[1] >= f64::from(max_height) || end[1] >= f64::from(max_height) || start[1] < f64::from(min_height) || end[1] < f64::from(min_height);
        if oob {
            return self.world.clip_clear(start, end);
        }
        self.npf.raytrace(start, end)
    }

    /// `clearView`.
    pub fn clear_view(&self, start: V, dest: V, ignore_lava: bool) -> bool {
        if ignore_lava {
            self.world.clip_clear(start, dest)
        } else {
            // if start == dest then the cpp raytracer dies
            start == dest || self.raytrace(start, dest)
        }
    }

    fn raytrace_all(&self, src: &[V; 8], dst: &[V; 8]) -> bool {
        let max_height = self.npf.max_height() + self.world.min_y();
        let min_height = self.world.min_y();
        let oob = src.iter().chain(dst.iter()).any(|p| p[1] >= f64::from(max_height) || p[1] < f64::from(min_height));
        if oob {
            return src.iter().zip(dst).all(|(s, d)| self.world.clip_clear(*s, *d));
        }
        self.npf.raytrace_all(src, dst)
    }

    /// `isHitboxClear`.
    fn is_hitbox_clear(&self, c: &SolverContext, dest: V, grow: Option<f64>) -> bool {
        let start = c.start;
        if !self.clear_view(start, dest, c.ignore_lava) {
            return false;
        }
        let Some(grow) = grow else {
            return true;
        };
        let bb = c.bounding_box.inflate(grow);
        let o = sub(dest, start);
        let mut src = [[0.0; 3]; 8];
        let mut dst = [[0.0; 3]; 8];
        let mut i = 0;
        for x in [bb.min[0], bb.max[0]] {
            for y in [bb.min[1], bb.max[1]] {
                for z in [bb.min[2], bb.max[2]] {
                    src[i] = [x, y, z];
                    dst[i] = add([x, y, z], o);
                    i += 1;
                }
            }
        }
        self.raytrace_all(&src, &dst)
    }

    /// `solveAngles`: the point of the path to fly at and the yaw and pitch for it. `cancelled` is polled once per path point.
    pub fn solve_angles(&self, c: &SolverContext, cancelled: &dyn Fn() -> bool) -> Option<Solution> {
        let path = &c.path;
        let player_near = if self.landing_mode { path.len() - 1 } else { c.player_near };
        let start = c.start;
        let mut solution: Option<Solution> = None;
        let vec_at = |i: usize| vec_of(path[i]);

        // try for a strict solution first, then relax more and more (if we're in a corner or near some blocks, it will have to relax its constraints a bit)
        for relaxation in 0..3 {
            // attempt to gain height, if we can, so as not to waste the boost
            let heights: &[i32] = if c.boost.is_boosted() { &[20, 10, 5, 0] } else { &[0] };
            let lookahead = if relaxation == 0 { 2 } else { 3 }; // ideally this would be expressed as a distance in blocks, rather than a number of voxel steps
            let min_step = player_near;

            let mut i = (player_near + 20).min(path.len() - 1) as i64;
            while i >= min_step as i64 {
                if cancelled() {
                    return None;
                }
                let iu = i as usize;
                let mut candidates: Vec<(V, i32)> = vec![];
                for &dy in heights {
                    if relaxation == 0 || iu == min_step {
                        // no interp
                        candidates.push((vec_at(iu), dy));
                    } else if relaxation == 1 {
                        for interp in [1.0, 0.75, 0.5, 0.25] {
                            let dest = if interp == 1.0 { vec_at(iu) } else { add(scale(vec_at(iu), interp), scale(vec_at(iu - 1), 1.0 - interp)) };
                            candidates.push((dest, dy));
                        }
                    } else {
                        // Create a point along the segment every block
                        let delta = sub(vec_at(iu), vec_at(iu - 1));
                        let steps = fast_floor(length(delta));
                        let step = normalize(delta);
                        let mut stepped = vec_at(iu);
                        for _ in 0..steps {
                            candidates.push((stepped, dy));
                            stepped = sub(stepped, step);
                        }
                    }
                }

                for (cand, augment) in candidates {
                    let mut dest = add(cand, [0.0, f64::from(augment), 0.0]);
                    if self.landing_mode {
                        dest = add(dest, [0.5, 0.5, 0.5]);
                    }
                    if augment != 0 {
                        if iu + lookahead >= path.len() {
                            continue;
                        }
                        if distance(start, dest) < 40.0 {
                            if !self.clear_view(dest, add(vec_at(iu + lookahead), [0.0, f64::from(augment), 0.0]), false) || !self.clear_view(dest, vec_at(iu + lookahead), false) {
                                // aka: don't go upwards if doing so would prevent us from being able to see the next position **OR** the modified next position
                                continue;
                            }
                        } else if !self.clear_view(dest, vec_at(iu), false) {
                            // but if it's far away, allow gaining altitude if we could lose it again by the time we get there
                            continue;
                        }
                    }

                    let min_avoidance = self.settings.minimum_avoidance;
                    let growth = if relaxation == 2 {
                        None
                    } else if relaxation == 0 {
                        Some(2.0 * min_avoidance)
                    } else {
                        Some(min_avoidance)
                    };

                    if self.is_hitbox_clear(c, dest, growth) {
                        // Yaw is trivial, just calculate the rotation required to face the destination
                        let yaw = calc_rotation_from_vec3d(to_vec3(start), to_vec3(dest), c.player_rotation).yaw;
                        match self.solve_pitch_for(c, dest, relaxation) {
                            None => {
                                solution = Some(Solution { context: c.clone(), rotation: Rotation::new(yaw, c.player_rotation.pitch), going_to: None, solved_pitch: false, force_use_firework: false, steps: vec![] });
                                continue;
                            }
                            // A solution was found with yaw AND pitch, so just immediately return it.
                            Some((pitch, force, steps)) => return Some(Solution { context: c.clone(), rotation: Rotation::new(yaw, pitch), going_to: Some(dest), solved_pitch: true, force_use_firework: force, steps }),
                        }
                    }
                }
                i -= 1;
            }
        }
        solution
    }

    /// `pitchesToSolveFor`.
    fn pitches_to_solve_for(&self, good_pitch: f32, desperate: bool) -> Vec<f32> {
        let range = self.settings.pitch_range as f32;
        let min_pitch = if desperate { -90.0 } else { (good_pitch - range).max(-89.0) };
        let max_pitch = if desperate { 90.0 } else { (good_pitch + range).min(89.0) };
        let mut out = vec![];
        let mut pitch = good_pitch;
        while pitch <= max_pitch {
            out.push(pitch);
            pitch += 1.0;
        }
        let mut pitch = good_pitch - 1.0;
        while pitch >= min_pitch {
            out.push(pitch);
            pitch -= 1.0;
        }
        out
    }

    /// `solvePitch(context, goal, relaxation)`: the pitch, and whether a firework is needed to get out of the situation.
    fn solve_pitch_for(&self, c: &SolverContext, goal: V, relaxation: i32) -> Option<(f32, bool, Vec<V>)> {
        let desperate = relaxation == 2;
        let good_pitch = calc_rotation_from_vec3d(to_vec3(c.start), to_vec3(goal), c.player_rotation).pitch;
        let pitches = self.pitches_to_solve_for(good_pitch, desperate);
        let solve = |ticks: i32, boosted: i32, delay: i32| self.solve_pitch(c, goal, relaxation, &pitches, ticks, boosted, delay);

        let mut tests: Vec<(i32, i32, i32)> = vec![];
        if c.boost.is_boosted() {
            let guaranteed = c.boost.guaranteed_boost_ticks();
            if guaranteed == 0 {
                // uncertain when boost will run out
                let lookahead = 4.max(10 - c.boost.maximum_boost_ticks());
                tests.push((lookahead, 1, 0));
            } else if guaranteed <= 5 {
                // boost will run out within 5 ticks
                tests.push((guaranteed + 5, guaranteed, 0));
            } else {
                // there's plenty of guaranteed boost
                tests.push((guaranteed + 1, guaranteed, 0));
            }
        }
        // Standard test, assume (not) boosted for entire duration
        let ticks = if desperate {
            3
        } else if c.boost.is_boosted() {
            5.max(c.boost.guaranteed_boost_ticks())
        } else {
            self.settings.simulation_ticks
        };
        tests.push((ticks, if c.boost.is_boosted() { ticks } else { 0 }, 0));

        for (t, b, d) in tests {
            if let Some(r) = solve(t, b, d) {
                return Some((r.pitch, false, r.steps));
            }
        }
        // If we used a firework would we be able to get out of the current situation??? perhaps
        if desperate {
            for delay in [3, 2, 1] {
                if let Some(r) = solve(ticks, 10, delay) {
                    return Some((r.pitch, true, r.steps));
                }
            }
        }
        None
    }

    /// `solvePitch(context, goal, relaxation, pitches, ticks, ticksBoosted, ticksBoostDelay)`.
    #[allow(clippy::too_many_arguments)]
    fn solve_pitch(&self, c: &SolverContext, goal: V, relaxation: i32, pitches: &[f32], ticks: i32, ticks_boosted: i32, ticks_boost_delay: i32) -> Option<PitchResult> {
        // we are at a certain velocity, but we have a target velocity: what pitch would get us closest to our target velocity? yaw is easy so we only
        // care about pitch
        let goal_delta = sub(goal, c.start);
        let goal_direction = normalize(goal_delta);
        // the best so far last: upstream pushes on the front of a deque and reads from the front
        let mut best: Vec<PitchResult> = vec![];
        for &pitch in pitches {
            let Some(displacement) = self.simulate(c, goal_delta, pitch, ticks, ticks_boosted, ticks_boost_delay) else {
                continue;
            };
            let last = *displacement.last().unwrap();
            let mut goodness = dot(goal_direction, normalize(last));
            if self.landing_mode {
                goodness = -length(sub(goal_delta, last));
            }
            if best.last().is_none_or(|b| goodness > b.dot) {
                best.push(PitchResult { pitch, dot: goodness, steps: displacement });
            }
        }
        for result in best.into_iter().rev() {
            if relaxation < 2 {
                // Ensure that the goal is visible along the entire simulated path. Reverse order iteration since the last position is most likely to fail
                if (1..result.steps.len()).rev().any(|i| !self.clear_view(add(c.start, result.steps[i]), goal, c.ignore_lava)) {
                    continue;
                }
            } else if !self.clear_view(add(c.start, *result.steps.last().unwrap()), goal, c.ignore_lava) {
                // Ensure that the goal is visible from the final position
                continue;
            }
            return Some(result);
        }
        None
    }

    /// `simulate`: where the player is after each tick, as a displacement from the start. `None` when the glide runs into a block.
    fn simulate(&self, c: &SolverContext, goal_delta: V, pitch: f32, ticks: i32, ticks_boosted: i32, ticks_boost_delay: i32) -> Option<Vec<V>> {
        let mut aim = c.aim;
        let mut delta = goal_delta;
        let mut motion = c.motion;
        let mut hitbox = c.bounding_box;
        let mut displacement: Vec<V> = Vec::with_capacity(ticks as usize + 1);
        displacement.push([0.0; 3]);
        let mut remaining_boosted = ticks_boosted;

        for i in 0..ticks {
            if length_sqr(delta) < 1.0 {
                break;
            }
            let rotation = aim.next_rotation(calc_rotation_from_vec3d(Vec3::new(0.0, 0.0, 0.0), to_vec3(delta), c.player_rotation).with_pitch(pitch));
            let look = calc_look_direction_from_rotation(rotation);
            let look = [look.x, look.y, look.z];

            motion = step(motion, look, rotation.pitch);
            delta = sub(delta, motion);

            // Collision box while the player is in motion, with additional padding for safety. expandTowards gives the swept volume in the direction of
            // the motion (fixes #5049)
            let in_motion = hitbox.expand_towards(motion).inflate(0.01);
            let (xmin, xmax) = (fast_floor(in_motion.min[0]), fast_ceil(in_motion.max[0]));
            let (ymin, ymax) = (fast_floor(in_motion.min[1]), fast_ceil(in_motion.max[1]));
            let (zmin, zmax) = (fast_floor(in_motion.min[2]), fast_ceil(in_motion.max[2]));
            for x in xmin..xmax {
                for y in ymin..ymax {
                    for z in zmin..zmax {
                        if !self.passable_with(x, y, z, c.ignore_lava) {
                            return None;
                        }
                    }
                }
            }

            hitbox = hitbox.moved(motion);
            let last = *displacement.last().unwrap();
            displacement.push(add(last, motion));

            if i >= ticks_boost_delay {
                let boosted = remaining_boosted > 0;
                remaining_boosted -= 1;
                if boosted {
                    // See EntityFireworkRocket
                    motion = add(motion, [look[0] * 0.1 + (look[0] * 1.5 - motion[0]) * 0.5, look[1] * 0.1 + (look[1] * 1.5 - motion[1]) * 0.5, look[2] * 0.1 + (look[2] * 1.5 - motion[2]) * 0.5]);
                }
            }
        }
        Some(displacement)
    }
}

/// `step`: one tick of gliding (`LivingEntity.travel` while fall flying), as the game does it.
pub fn step(motion: V, look: V, pitch: f32) -> V {
    let (mut mx, mut my, mut mz) = (motion[0], motion[1], motion[2]);
    let pitch_radians = pitch * 0.017_453_292f32;
    let pitch_base2 = (look[0] * look[0] + look[2] * look[2]).sqrt();
    let flat_motion = (mx * mx + mz * mz).sqrt();
    let this_is_always_one = length(look);
    let mut pitch_base3 = mth::cos_f32(pitch_radians);
    pitch_base3 = (f64::from(pitch_base3) * f64::from(pitch_base3) * (1.0f64).min(this_is_always_one / 0.4)) as f32;
    my += -0.08 + f64::from(pitch_base3) * 0.06;
    if my < 0.0 && pitch_base2 > 0.0 {
        let speed_modifier = my * -0.1 * f64::from(pitch_base3);
        my += speed_modifier;
        mx += look[0] * speed_modifier / pitch_base2;
        mz += look[2] * speed_modifier / pitch_base2;
    }
    if pitch_radians < 0.0 {
        // if you are looking down (below level)
        let another = flat_motion * f64::from(-mth::sin_f32(pitch_radians)) * 0.04;
        my += another * 3.2;
        mx -= look[0] * another / pitch_base2;
        mz -= look[2] * another / pitch_base2;
    }
    if pitch_base2 > 0.0 {
        // this is always true unless you are looking literally straight up (let's just say the bot will never do that)
        mx += (look[0] / pitch_base2 * flat_motion - mx) * 0.1;
        mz += (look[2] / pitch_base2 * flat_motion - mz) * 0.1;
    }
    mx *= f64::from(0.99f32);
    my *= f64::from(0.98f32);
    mz *= f64::from(0.99f32);
    [mx, my, mz]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::Fluid;

    /// An empty world with a floor.
    struct Open {
        air: State,
        stone: State,
        floor: i32,
    }
    impl FlightWorld for Open {
        fn state(&self, _x: i32, y: i32, _z: i32) -> &State {
            if y <= self.floor {
                &self.stone
            } else {
                &self.air
            }
        }
        fn chunk_loaded(&self, _: i32, _: i32) -> bool {
            true
        }
        fn motion_blocking_height(&self, _: i32, _: i32) -> i32 {
            self.floor + 1
        }
        fn min_y(&self) -> i32 {
            0
        }
        fn max_y(&self) -> i32 {
            127
        }
    }

    fn air() -> State {
        let mut s = State::default();
        s.air = true;
        s.fluid = Fluid::None;
        s
    }

    #[test]
    fn gliding_level_loses_height_and_gains_speed_diving() {
        // level flight at speed 1: the pull of gravity wins a little
        let m = step([0.0, 0.0, 1.0], [0.0, 0.0, 1.0], 0.0);
        assert!(m[1] < 0.0 && m[2] < 1.0 && m[2] > 0.9);
        // a dive turns height into speed
        let look = calc_look_direction_from_rotation(Rotation::new(0.0, 45.0));
        let m = step([0.0, 0.0, 1.0], [look.x, look.y, look.z], 45.0);
        assert!(m[2] > 0.9 && m[1] < 0.0);
    }

    #[test]
    fn a_boost_only_counts_while_the_rocket_flies() {
        let b = FireworkBoost::new(Some(4), 10);
        assert!(b.is_boosted());
        assert_eq!((b.guaranteed_boost_ticks(), b.maximum_boost_ticks()), (6, 17));
        assert_eq!(FireworkBoost::new(None, 10).guaranteed_boost_ticks(), 0);
        assert!(FireworkBoost::new(None, 10) == FireworkBoost::new(None, 20));
    }

    #[test]
    fn a_flat_open_world_solves_towards_the_path() {
        let npf = NetherPathfinderContext::new(1, false, 0, 128, false);
        for cz in -1..28 {
            for cx in -1..2 {
                npf.insert_chunk(cx, cz, crate::elytra::Chunk::new());
            }
        }
        let world = Open { air: air(), stone: State::default(), floor: -1 };
        let path: Vec<Pos> = (0..40).map(|i| Pos::new(0, 80, 10 * i + 10)).collect();
        let ctx = SolverContext {
            path: Arc::new(path),
            player_near: 0,
            start: [0.5, 80.0, 0.5],
            motion: [0.0, 0.0, 1.0],
            bounding_box: Aabb { min: [0.2, 80.0, 0.2], max: [0.8, 80.6, 0.8] },
            ignore_lava: false,
            boost: FireworkBoost::new(None, 0),
            aim: TickableAim { aim: AimProcessor::new(0.5), prev: Rotation::new(0.0, 0.0) },
            player_rotation: Rotation::new(0.0, 0.0),
        };
        let solver = Solver { world: &world, npf: &npf, settings: SolverSettings { minimum_avoidance: 0.2, pitch_range: 25, simulation_ticks: 20 }, landing_mode: false };
        let s = solver.solve_angles(&ctx, &|| false).expect("a solution");
        assert!(s.solved_pitch);
        // straight ahead (yaw 0 is south, +z)
        assert!(s.rotation.yaw.abs() < 1.0, "{:?}", s.rotation);
        assert!(s.going_to.is_some());
    }
}
