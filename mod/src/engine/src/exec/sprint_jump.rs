// Ported from cabaletta/baritone at 1b8e87c: src/main/java/baritone/pathing/path/SprintJump.java. LGPL-3.0-or-later, see lib.rs.
//
// One sprint jump along a straight run of path, simulated tick by tick the way `LivingEntity` does it. `plan` decides whether a jump from the
// player's feet is safe (it lands back on the path without fall damage), `steer` answers which way to face each tick.
use super::movements::{direction, to_break, to_place, Env};
use crate::blocks::Block;
use crate::look::Rotation;
use crate::movement::helper::is_climbable;
use crate::movement::step::{Movement, MovementKind};
use crate::pos::Pos;
use crate::world::WorldView;

// straight out of 1.21.4 LivingEntity.travelInAir / jumpFromGround / Player.getFlyingSpeed, aiStep scales move input by 0.98
const GROUND_FRICTION: f64 = 0.6 * 0.91;
const AIR_FRICTION: f64 = 0.91;
const AIR_ACCEL: f64 = 0.026 * 0.98;
const JUMP_BOOST: f64 = 0.2;
const JUMP: f64 = 0.42;
const GRAVITY: f64 = 0.08;
const SAFE_FALL: f64 = 3.0;
const EPS: f64 = 1e-6;
// a braked hop that lands short is a slow way to walk. ground sprint is ~0.28 a tick, going down steps or bonking one is way worse
const FLAT_PACE: f64 = 0.28;
const SLOW_PACE: f64 = 0.15;
// ~4 blocks a jump, plus enough past that to see whether the next hop can pop a step
const MAX_RUNWAY: usize = 10;
pub const MAX_TICKS: i32 = 40;
/// we're exact about vanilla, not about what the server does with our yaw
const MARGINS: [f64; 3] = [0.85, 1.0, 1.15];
/// not a spot on the line, a throttle policy
const BRAKE_THEN_PUSH: f64 = f64::NEG_INFINITY;

/// What the plan reads of the player besides the position and the speed: the sim knows nothing about potions or modded physics.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SprintFacts {
    /// No jump boost, slow falling or levitation, and the jump strength, the gravity and the safe fall distance are the game's own.
    pub plain_physics: bool,
    /// the player's `getSpeed`: the movement speed attribute with the sprint modifier.
    pub speed: f64,
}

#[derive(Clone, Copy, Debug)]
struct Landing {
    s: f64,
    y: f64,
    apex: f64,
    v: f64,
    ticks: i32,
}

/// `SprintJump`.
#[derive(Clone, Debug)]
pub struct SprintJump {
    /// relative to the takeoff floor, cell 0 is the one we take off from
    floors: Vec<f64>,
    spacing: f64,
    half_width: f64,
    ground_accel: f64,
    origin_x: f64,
    origin_z: f64,
    takeoff_y: f64,
    ux: f64,
    uz: f64,
    target: f64,
    apex: f64,
    pushing: bool,
    pub ticks: i32,
}

/// `SprintJump.solidFloor`: ice and slime change friction, soul sand and honey are slow and not full height, and hopping on magma without sneaking hurts.
fn solid_floor<W: WorldView>(env: &Env<'_, W>, pos: Pos) -> bool {
    let b = env.get(pos);
    // the vanilla blocks with another friction (`getFriction() != 0.6`), speed factor or jump factor
    let odd = matches!(b.s.name.as_str(), "ice" | "packed_ice" | "blue_ice" | "frosted_ice" | "slime_block" | "soul_sand" | "honey_block");
    !odd && b.s.block != Block::MagmaBlock && b.s.shape_full
}

/// `SprintJump.clear`: the cells from `y` up to `top` can be walked through.
fn clear<W: WorldView>(env: &Env<'_, W>, x: i32, y: i32, z: i32, top: i32) -> bool {
    (y..=top).all(|yy| env.fully_passable(Pos::new(x, yy, z)))
}

/// `SprintJump.side`: a floor and room to stand on it.
fn side<W: WorldView>(env: &Env<'_, W>, x: i32, y: i32, z: i32, top: i32) -> bool {
    solid_floor(env, Pos::new(x, y - 1, z)) && clear(env, x, y, z, top)
}

impl SprintJump {
    fn new(floors: Vec<f64>, spacing: f64, ground_accel: f64) -> SprintJump {
        SprintJump { floors, spacing, half_width: 0.3 * spacing, ground_accel, origin_x: 0.0, origin_z: 0.0, takeoff_y: 0.0, ux: 0.0, uz: 0.0, target: 0.0, apex: 0.0, pushing: false, ticks: 0 }
    }

    /// `SprintJump.plan(IPlayerContext,IPath,int)`: `movements` is the path's, from the position of the player on.
    pub fn plan_path<W: WorldView>(env: &Env<'_, W>, movements: &[Movement], path_position: usize) -> Option<SprintJump> {
        let p = env.p;
        let facts = p.sprint_facts.as_ref()?;
        let first = &movements[path_position];
        let start = first.src;
        let dir = direction(first);
        let diagonal = dir.x != 0 && dir.z != 0;
        let feet = p.feet();
        // the head tops out at y + 3.05, so y + 3 has to be clear. a ceiling at y + 2 is a head hitter, not ours
        if !p.on_ground
            || !p.sprinting
            || p.in_water
            || p.in_lava
            || is_climbable(&env.get(feet))
            || feet != start
            || (p.y - f64::from(start.y)).abs() > 1e-3
            || diagonal && !env.set.sprint_jumping_diagonals
            || !facts.plain_physics
            || !solid_floor(env, start.below(1))
            || !clear(env, start.x, start.y, start.z, start.y + 3)
        {
            return None;
        }
        let mut floors = vec![0.0; MAX_RUNWAY + 1];
        let mut n = 1;
        let mut i = path_position;
        while i < movements.len() && n <= MAX_RUNWAY {
            let m = &movements[i];
            let (src, dest) = (m.src, m.dest);
            let top = (dest.y + 2).max(start.y + 3); // we fly over lower cells at takeoff height
            let walking = if diagonal { m.kind == MovementKind::Diagonal && dest.y == src.y } else { matches!(m.kind, MovementKind::Traverse | MovementKind::Ascend | MovementKind::Descend) };
            // breaking is like 5x slower when you're jumping, and momentum doesn't wait for a block to be placed.
            // on a diagonal the hitbox corners sweep through both side cells, and drift can land us in one
            if !walking
                || dest.x - src.x != dir.x
                || dest.z - src.z != dir.z
                || !to_break(m, env.ctx).is_empty()
                || !to_place(m, env.ctx).is_empty()
                || !solid_floor(env, dest.below(1))
                || !clear(env, dest.x, dest.y, dest.z, top)
                || diagonal && !(side(env, src.x + dir.x, src.y, src.z, top) && side(env, src.x, src.y, src.z + dir.z, top))
            {
                break;
            }
            floors[n] = f64::from(dest.y - start.y);
            i += 1;
            n += 1;
        }
        floors.truncate(n);
        let spacing = if diagonal { std::f64::consts::SQRT_2 } else { 1.0 };
        // solidFloor pins friction to 0.6, so the 0.216 / f^3 in the ground acceleration is 1
        let mut jump = SprintJump::new(floors, spacing, facts.speed * 0.98);
        jump.origin_x = f64::from(start.x) + 0.5;
        jump.origin_z = f64::from(start.z) + 0.5;
        jump.takeoff_y = f64::from(start.y);
        jump.ux = f64::from(dir.x) / spacing;
        jump.uz = f64::from(dir.z) / spacing;
        let pos = [p.x - jump.origin_x, p.y, p.z - jump.origin_z];
        let vel = [p.vx, p.vy, p.vz];
        // drifting sideways is how you clip a corner
        if n < 3 || jump.across(&pos).abs() > 0.2 || jump.across(&vel).abs() > 0.08 {
            return None;
        }
        let target = jump.plan(jump.along(&pos), jump.along(&vel))?;
        jump.target = target;
        Some(jump)
    }

    pub fn floors_len(&self) -> usize {
        self.floors.len()
    }

    /// `SprintJump.along`: see the same method upstream.
    fn along(&self, v: &[f64; 3]) -> f64 {
        v[0] * self.ux + v[2] * self.uz
    }

    /// `SprintJump.across`: see the same method upstream.
    fn across(&self, v: &[f64; 3]) -> f64 {
        v[2] * self.ux - v[0] * self.uz
    }

    /// `SprintJump.plan(double,double)`: see the same method upstream.
    /// Full send (NaN), brake to land around a distance along the line, or don't jump (`None`).
    fn plan(&self, s: f64, v: f64) -> Option<f64> {
        // a hop that lands right in front of a step leaves the next one nothing to do but bonk the face, lose sprint,
        // and hand it to MovementAscend. so with a step ahead, pick a hop the next one can pop it from, or sprint
        // a tick or two more if that sets one up
        let climb = self.step_up_ahead(0);
        let chained = if climb { self.choose(s, v, &MARGINS, true) } else { None };
        if chained.is_some() || climb && self.can_hop(s, v, &MARGINS, true, 1) {
            chained
        } else {
            self.choose(s, v, &MARGINS, false)
        }
    }

    /// `SprintJump.choose`: see the same method upstream.
    fn choose(&self, s: f64, v: f64, margins: &[f64], chain: bool) -> Option<f64> {
        if self.works(s, v, margins, f64::NAN, chain) {
            return Some(f64::NAN);
        }
        // full send flies too far (over the first step of a hill and down the second) or sets up a bonk. braking only
        // ever shortens a hop, so nothing past where full send lands
        let full = self.jump(s, v, f64::NAN);
        for k in (1..self.floors.len()).rev() {
            let target = k as f64 * self.spacing;
            if full.is_none_or(|f| target <= f.s + self.spacing / 2.0) && self.works(s, v, margins, target, chain) {
                return Some(target);
            }
        }
        None
    }

    /// `SprintJump.works`: see the same method upstream.
    fn works(&self, s: f64, v: f64, margins: &[f64], target: f64, chain: bool) -> bool {
        for &margin in margins {
            let l = self.jump(s, v * margin, target);
            if !self.safe(l.as_ref()) {
                return false;
            }
            let l = l.unwrap();
            if !target.is_nan() && l.s - s < (if l.y < -EPS || chain { SLOW_PACE } else { FLAT_PACE }) * f64::from(l.ticks) {
                return false;
            }
        }
        !chain || self.chains(self.jump(s, v, target))
    }

    /// `SprintJump.chains`: see the same method upstream.
    fn chains(&self, l: Option<Landing>) -> bool {
        let Some(l) = l else {
            return false;
        };
        let cell = (l.s / self.spacing).round() as usize;
        if !self.step_up_ahead(cell) {
            return true;
        }
        let next: Vec<f64> = (0..self.floors.len().saturating_sub(cell)).map(|i| self.floors[cell + i] - l.y).collect();
        SprintJump::new(next, self.spacing, self.ground_accel).can_hop(l.s - cell as f64 * self.spacing, l.v, &[1.0], false, 0)
    }

    /// `SprintJump.canHop`: see the same method upstream.
    fn can_hop(&self, mut s: f64, mut v: f64, margins: &[f64], chain: bool, from: i32) -> bool {
        let mut wait = 0;
        while wait <= 2 && self.highest(s) <= EPS {
            if wait >= from && self.choose(s, v, margins, chain).is_some() {
                return true;
            }
            s += v + self.ground_accel;
            v = (v + self.ground_accel) * GROUND_FRICTION;
            wait += 1;
        }
        false
    }

    /// `SprintJump.stepUpAhead`: see the same method upstream.
    fn step_up_ahead(&self, cell: usize) -> bool {
        (cell + 1..self.floors.len()).any(|k| self.floors[k] > self.floors[cell] + EPS)
    }

    /// `SprintJump.jump`: see the same method upstream.
    /// `None` if we hit a wall, leave the runway, or never come down.
    fn jump(&self, s: f64, v: f64, target: f64) -> Option<Landing> {
        self.fly(s, v + JUMP_BOOST, 0.0, JUMP, 0.0, true, target)
    }

    /// `SprintJump.fly`: see the same method upstream.
    #[allow(clippy::too_many_arguments)]
    fn fly(&self, mut s: f64, mut v: f64, mut y: f64, mut vy: f64, mut apex: f64, jumping: bool, target: f64) -> Option<Landing> {
        let mut committed = false;
        for tick in 0..MAX_TICKS {
            // onGround is still true on the jump tick, so it gets ground acceleration and ground friction
            let jump_tick = jumping && tick == 0;
            let throttle = if jump_tick {
                0
            } else if target == BRAKE_THEN_PUSH {
                if tick == 0 {
                    -1
                } else {
                    1
                }
            } else {
                self.throttle(s, v, y, vy, apex, target, committed)
            };
            committed = throttle > 0;
            let disp = v + if jump_tick { self.ground_accel } else { AIR_ACCEL * f64::from(throttle) };
            // vanilla collides y before x/z, so we're already as high as we're going to get this tick when we move forward
            y += vy;
            apex = apex.max(y);
            let landed = vy < 0.0 && y <= self.highest(s) + EPS;
            if landed {
                y = self.highest(s);
            }
            s += disp;
            if self.highest(s) > y + EPS {
                return None; // face first into a step, sprint gets cancelled and we just fall back down
            }
            if landed {
                return Some(Landing { s, y, apex, v: disp * AIR_FRICTION, ticks: tick + 1 });
            }
            v = disp * if jump_tick { GROUND_FRICTION } else { AIR_FRICTION };
            vy = (vy - GRAVITY) * 0.98;
        }
        None
    }

    /// `SprintJump.throttle`: see the same method upstream.
    /// Hold W facing forward (1) or backward (-1, brakes without losing sprint).
    #[allow(clippy::too_many_arguments)]
    fn throttle(&self, s: f64, v: f64, y: f64, vy: f64, apex: f64, target: f64, committed: bool) -> i32 {
        if target.is_nan() || committed {
            return 1;
        }
        // brake first, push last. same landing spot, but we come down moving, which is what the next hop needs to pop a
        // step. brake while braking now and pushing after still gets there, then push for good: one flip, no chatter
        let late = self.fly(s, v, y, vy, apex, false, BRAKE_THEN_PUSH);
        match late {
            Some(l) if l.s < target => 1,
            _ => -1,
        }
    }

    /// `SprintJump.safe`: see the same method upstream.
    fn safe(&self, l: Option<&Landing>) -> bool {
        let Some(l) = l else {
            return false;
        };
        if l.apex - l.y >= SAFE_FALL {
            return false; // small hills only
        }
        let cell = (l.s / self.spacing).round();
        // the lip of a step puts our feet in a block that isn't on the path. and we slide after landing (v / (1 - 0.546)
        // with W let go), which has to end over the runway too in case the path turns right after it
        cell >= 0.0
            && (cell as usize) < self.floors.len()
            && (self.floors[cell as usize] - l.y).abs() < EPS
            && self.highest(l.s + l.v.max(0.0) / (1.0 - GROUND_FRICTION)) != f64::INFINITY
    }

    /// `SprintJump.highest`: see the same method upstream.
    /// Tallest floor under a hitbox centered at s. Past the runway is a wall so the whole flight stays over checked cells,
    /// behind it is where we came from (a hard braked prediction can drift back there).
    fn highest(&self, s: f64) -> f64 {
        let mut top = f64::NEG_INFINITY;
        let from = ((s - self.half_width) / self.spacing - 0.5).floor() as i64 + 1;
        let to = ((s + self.half_width) / self.spacing + 0.5).ceil() as i64 - 1;
        for k in from..=to {
            if k >= self.floors.len() as i64 {
                return f64::INFINITY;
            }
            top = top.max(self.floors[k.max(0) as usize]);
        }
        top
    }

    /// `SprintJump.fly`'s test in `PathExecutor`: the cells of the runway the player may come down in.
    pub fn runway(&self) -> usize {
        self.floors.len()
    }

    /// `SprintJump.steer`: see the same method upstream.
    /// Which way to face this tick: forward on takeoff so the jump boost goes down the line, then push or brake, tilted to kill sideways drift.
    pub fn steer<W: WorldView>(&mut self, env: &Env<'_, W>) -> Rotation {
        let pos = [env.p.x - self.origin_x, env.p.y, env.p.z - self.origin_z];
        let vel = [env.p.vx, env.p.vy, env.p.vz];
        let mut throttle = 1;
        let mut accel = JUMP_BOOST + self.ground_accel;
        let first = self.ticks == 0;
        self.ticks += 1;
        if !first {
            self.apex = self.apex.max(pos[1] - self.takeoff_y);
            throttle = self.throttle(self.along(&pos), self.along(&vel), pos[1] - self.takeoff_y, vel[1], self.apex, self.target, self.pushing);
            self.pushing = throttle > 0;
            accel = AIR_ACCEL;
        }
        // aiming at a point on the line ignores how fast we're already drifting toward it, so we'd sail past and swing
        // back forever (the diagonal wiggle). ask for a sideways speed that shrinks with the offset instead
        let side = ((-self.across(&pos) * 0.3 - self.across(&vel)) / accel).clamp(-0.5, 0.5);
        let forward = f64::from(throttle) * (1.0 - side * side).sqrt();
        let yaw = (self.uz * forward + self.ux * side).atan2(self.ux * forward - self.uz * side).to_degrees() as f32 - 90.0;
        Rotation::new(yaw, env.p.pitch)
    }
}
