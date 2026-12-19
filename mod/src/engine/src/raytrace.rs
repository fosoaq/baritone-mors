// Ported from cabaletta/baritone at 1b8e87c: src/api/java/baritone/api/utils/RayTraceUtils.java and, from RotationUtils.java,
// calcLookDirectionFromRotation. LGPL-3.0-or-later, see lib.rs.
//
// A ray through the blocks of a `WorldView`, to tell whether an aim reaches a block. Upstream asks the game (`Level.clip` with the
// block's outline shape). The engine clips the outlines the glue copies from the game (docs/deviations.md D51); a state without one
// is a whole cube or nothing (D25). The game decides the real hit; the glue reports it in `PlayerView::looking_at`, and the
// movements click on that when they have it.
use crate::blocks::Direction;
use crate::look::{Rotation, Vec3};
use crate::movement::helper::Ctx;
use crate::pos::Pos;
use crate::world::WorldView;

/// A block the crosshair is on: upstream's `BlockHitResult`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlockHit {
    pub pos: Pos,
    /// The face that was hit (`BlockHitResult.getDirection`).
    pub face: Direction,
    /// Where the ray meets the block.
    pub point: Vec3,
}

const DEG_TO_RAD_F: f32 = 0.017_453_292;

/// `RotationUtils.calcLookDirectionFromRotation`: the look vector of a rotation. Upstream uses `Mth.sin` and `Mth.cos`, which read a table
/// of 65536 entries; this is `f32::sin` and `f32::cos`, which agree to about a ten-thousandth (docs/deviations.md D17).
pub fn calc_look_direction_from_rotation(r: Rotation) -> Vec3 {
    let flat_z = ((-r.yaw * DEG_TO_RAD_F) - std::f32::consts::PI).cos();
    let flat_x = ((-r.yaw * DEG_TO_RAD_F) - std::f32::consts::PI).sin();
    let pitch_base = -((-r.pitch * DEG_TO_RAD_F).cos());
    let pitch_height = (-r.pitch * DEG_TO_RAD_F).sin();
    Vec3::new(f64::from(flat_x * pitch_base), f64::from(pitch_height), f64::from(flat_z * pitch_base))
}

/// Whether a block of this state is in the way of a ray when its outline is not known, and of a flying player (`elytra`): fluids are ignored.
pub fn blocks_ray(s: &crate::blocks::State) -> bool {
    !s.air && !s.liquid_block && (s.shape_full || !s.pathfindable || walk_through_crop(&s.name))
}

/// Crops that a body walks through but that fill enough of their cell to count as a block in the way.
fn walk_through_crop(name: &str) -> bool {
    matches!(name, "wheat" | "carrots" | "potatoes" | "beetroots" | "nether_wart" | "cocoa" | "sugar_cane" | "bamboo" | "sweet_berry_bush")
}

/// `Mth.getSeed(x, 0, z)`.
fn position_seed(x: i32, z: i32) -> i64 {
    let mixed = i64::from(x.wrapping_mul(3_129_871)) ^ i64::from(z).wrapping_mul(116_129_781);
    mixed.wrapping_mul(mixed).wrapping_mul(42_317_861).wrapping_add(mixed.wrapping_mul(11)) >> 16
}

/// `BlockState.getOffset`: the jitter of column (x, z) for a block whose offset is at most `max` = (horizontal, vertical), `OffsetType.XZ` or `XYZ`.
pub fn column_offset((horizontal, vertical): (f32, f32), x: i32, z: i32) -> [f64; 3] {
    if horizontal == 0.0 && vertical == 0.0 {
        return [0.0; 3];
    }
    let seed = position_seed(x, z);
    let nibble = |shift: u32| f64::from(((seed >> shift) & 15) as f32 / 15.0);
    let h = f64::from(horizontal);
    [((nibble(0) - 0.5) * 0.5).clamp(-h, h), (nibble(4) - 1.0) * f64::from(vertical), ((nibble(8) - 0.5) * 0.5).clamp(-h, h)]
}

/// The boxes of a block's outline in world space, as (lowest corner, highest corner).
fn outline_boxes(s: &crate::blocks::State, cell: [i32; 3]) -> impl Iterator<Item = ([f64; 3], [f64; 3])> + '_ {
    let o = column_offset(s.outline_offset, cell[0], cell[2]);
    let base = [f64::from(cell[0]) + o[0], f64::from(cell[1]) + o[1], f64::from(cell[2]) + o[2]];
    s.outline.iter().map(move |b| ([base[0] + b[0], base[1] + b[1], base[2] + b[2]], [base[0] + b[3], base[1] + b[4], base[2] + b[5]]))
}

/// The box round a block's whole outline (`VoxelShape.bounds`), or the block's cell when the outline is not known: where to aim at the block.
pub fn outline_bounds(s: &crate::blocks::State, pos: Pos) -> (Vec3, Vec3) {
    let cell = [pos.x, pos.y, pos.z];
    let (lo, hi) = outline_boxes(s, cell).reduce(|(al, ah), (bl, bh)| (std::array::from_fn(|i| al[i].min(bl[i])), std::array::from_fn(|i| ah[i].max(bh[i])))).unwrap_or_else(|| {
        let lo = cell.map(f64::from);
        (lo, lo.map(|c| c + 1.0))
    });
    (Vec3::new(lo[0], lo[1], lo[2]), Vec3::new(hi[0], hi[1], hi[2]))
}

/// Where the segment meets the box of a cell that is `height` high: the time (0 to 1) and the face it enters by, or `None` when it passes by. A start
/// inside the box is a hit at time 0.
#[cfg(test)]
fn clip_box(s: [f64; 3], dir: [f64; 3], cell: [i32; 3], height: f64) -> Option<(f64, Direction)> {
    let lo = [f64::from(cell[0]), f64::from(cell[1]), f64::from(cell[2])];
    clip_aabb(s, dir, lo, [lo[0] + 1.0, lo[1] + height, lo[2] + 1.0])
}

/// `clip_box` for any box.
fn clip_aabb(s: [f64; 3], dir: [f64; 3], lo: [f64; 3], hi: [f64; 3]) -> Option<(f64, Direction)> {
    let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
    let mut face = None;
    for a in 0..3 {
        if dir[a] == 0.0 {
            if s[a] < lo[a] || s[a] > hi[a] {
                return None;
            }
            continue;
        }
        let (mut near, mut far) = ((lo[a] - s[a]) / dir[a], (hi[a] - s[a]) / dir[a]);
        if near > far {
            std::mem::swap(&mut near, &mut far);
        }
        if near > t0 {
            t0 = near;
            face = Some(match (a, dir[a] > 0.0) {
                (0, true) => Direction::West,
                (0, false) => Direction::East,
                (1, true) => Direction::Down,
                (1, false) => Direction::Up,
                (_, true) => Direction::North,
                (_, false) => Direction::South,
            });
        }
        t1 = t1.min(far);
        if t0 > t1 {
            return None;
        }
    }
    // a start inside the box has no entering face: the one the ray leaves by turned round, as for a whole cube
    let face = face.unwrap_or_else(|| {
        let a = (0..3).max_by(|&i, &j| dir[i].abs().total_cmp(&dir[j].abs())).unwrap_or(1);
        match (a, dir[a] > 0.0) {
            (0, true) => Direction::West,
            (0, false) => Direction::East,
            (1, true) => Direction::Down,
            (1, false) => Direction::Up,
            (_, true) => Direction::North,
            (_, false) => Direction::South,
        }
    });
    Some((t0, face))
}

/// Upstream's `RayTraceUtils.rayTraceTowards`: the first block the ray from `start` along `rotation` meets within `reach`. The caller gives the
/// start: the eye, or `inferSneakingEyePosition` for a player who would sneak.
pub fn ray_trace_towards<W: WorldView>(ctx: &Ctx<'_, W>, start: Vec3, rotation: Rotation, reach: f64) -> Option<BlockHit> {
    let d = calc_look_direction_from_rotation(rotation);
    let end = Vec3::new(start.x + d.x * reach, start.y + d.y * reach, start.z + d.z * reach);
    clip(ctx, start, end)
}

/// Upstream's `RayTraceUtils.inferSneakingEyePosition`: the eye of a player who is sneaking, at the player's position.
pub fn infer_sneaking_eye_position(x: f64, y: f64, z: f64) -> Vec3 {
    Vec3::new(x, y + 1.27, z)
}

/// Upstream's `Level.clip` with `ClipContext.Block.OUTLINE` and `ClipContext.Fluid.NONE`, over the outlines the glue gives (whole cubes without them).
fn clip<W: WorldView>(ctx: &Ctx<'_, W>, start: Vec3, end: Vec3) -> Option<BlockHit> {
    let dir = [end.x - start.x, end.y - start.y, end.z - start.z];
    let s = [start.x, start.y, start.z];
    let mut cell = [s[0].floor() as i32, s[1].floor() as i32, s[2].floor() as i32];
    if dir.iter().any(|c| !c.is_finite()) || s.iter().any(|c| !c.is_finite()) {
        return None;
    }
    let mut step = [0i32; 3];
    let mut t_max = [f64::INFINITY; 3];
    let mut t_delta = [f64::INFINITY; 3];
    for a in 0..3 {
        if dir[a] > 0.0 {
            step[a] = 1;
            t_delta[a] = 1.0 / dir[a];
            t_max[a] = (f64::from(cell[a]) + 1.0 - s[a]) / dir[a];
        } else if dir[a] < 0.0 {
            step[a] = -1;
            t_delta[a] = -1.0 / dir[a];
            t_max[a] = (f64::from(cell[a]) - s[a]) / dir[a];
        }
    }
    let state_at = |c: [i32; 3]| ctx.get(c[0], c[1], c[2]);
    let hit_at = |c: [i32; 3], t: f64, face: Direction| BlockHit { pos: Pos::new(c[0], c[1], c[2]), face, point: Vec3::new(s[0] + dir[0] * t, s[1] + dir[1] * t, s[2] + dir[2] * t) };
    // A cell with a known outline is clipped box by box (the nearest entry wins); water and lava have nothing to meet.
    let outlined = |b: &crate::blocks::State| !b.air && !b.liquid_block && !b.outline.is_empty();
    let clip_outline = |b: &crate::blocks::State, c: [i32; 3]| outline_boxes(b, c).filter_map(|(lo, hi)| clip_aabb(s, dir, lo, hi)).min_by(|a, b| a.0.total_cmp(&b.0));
    if outlined(state_at(cell).s) {
        if let Some((t, face)) = clip_outline(state_at(cell).s, cell) {
            return Some(hit_at(cell, t, face));
        }
    } else if blocks_ray(state_at(cell).s) {
        // the start is inside a block: the hit is at the start, on the face the ray leaves by turned round
        let a = (0..3).max_by(|&i, &j| dir[i].abs().total_cmp(&dir[j].abs())).unwrap_or(1);
        let face = match (a, dir[a] > 0.0) {
            (0, true) => Direction::West,
            (0, false) => Direction::East,
            (1, true) => Direction::Down,
            (1, false) => Direction::Up,
            (_, true) => Direction::North,
            (_, false) => Direction::South,
        };
        return Some(hit_at(cell, 0.0, face));
    }
    // at most as many cells as the segment can cross
    for _ in 0..4096 {
        let axis = if t_max[0] <= t_max[1] && t_max[0] <= t_max[2] {
            0
        } else if t_max[1] <= t_max[2] {
            1
        } else {
            2
        };
        let t = t_max[axis];
        if t > 1.0 || !t.is_finite() {
            return None;
        }
        cell[axis] += step[axis];
        t_max[axis] += t_delta[axis];
        if outlined(state_at(cell).s) {
            if let Some((t, face)) = clip_outline(state_at(cell).s, cell) {
                return Some(hit_at(cell, t, face));
            }
        } else if blocks_ray(state_at(cell).s) {
            // stepping towards +x enters the block through its west face
            let face = match (axis, step[axis] > 0) {
                (0, true) => Direction::West,
                (0, false) => Direction::East,
                (1, true) => Direction::Down,
                (1, false) => Direction::Up,
                (_, true) => Direction::North,
                (_, false) => Direction::South,
            };
            return Some(hit_at(cell, t, face));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crop_is_hit_from_the_side_and_from_above_but_not_over_its_top() {
        // the box of a cell at (0,0,0) that is 0.5 high
        let from_above = clip_box([0.5, 2.0, 0.5], [0.0, -2.0, 0.0], [0, 0, 0], 0.5);
        assert_eq!(from_above.map(|h| h.1), Some(Direction::Up));
        assert!((from_above.unwrap().0 - 0.75).abs() < 1e-9);
        let side = clip_box([-1.0, 0.25, 0.5], [3.0, 0.0, 0.0], [0, 0, 0], 0.5);
        assert_eq!(side.map(|h| h.1), Some(Direction::West));
        // a ray from an eye in the cell, aimed at the ground next to it, passes over the box
        assert!(clip_box([0.5, 1.6, 0.5], [1.0, -0.4, 0.0], [0, 0, 0], 0.5).is_none());
        // a start inside the box is a hit at once
        assert_eq!(clip_box([0.5, 0.2, 0.5], [1.0, 0.0, 0.0], [0, 0, 0], 0.5).map(|h| h.0), Some(0.0));
    }

    use crate::testing::{Fixture, TestWorld, STONE};

    fn world() -> TestWorld {
        let mut w = TestWorld::flat(10, 10);
        w.set(5, 1, 5, STONE);
        w
    }

    #[test]
    fn look_directions_of_the_cardinal_rotations() {
        let near = |a: Vec3, x: f64, y: f64, z: f64| (a.x - x).abs() < 1e-5 && (a.y - y).abs() < 1e-5 && (a.z - z).abs() < 1e-5;
        // yaw 0 looks south (+z), 90 west (-x), 180 north (-z), -90 east (+x); pitch positive looks down
        assert!(near(calc_look_direction_from_rotation(Rotation::new(0.0, 0.0)), 0.0, 0.0, 1.0));
        assert!(near(calc_look_direction_from_rotation(Rotation::new(90.0, 0.0)), -1.0, 0.0, 0.0));
        assert!(near(calc_look_direction_from_rotation(Rotation::new(180.0, 0.0)), 0.0, 0.0, -1.0));
        assert!(near(calc_look_direction_from_rotation(Rotation::new(-90.0, 0.0)), 1.0, 0.0, 0.0));
        assert!(near(calc_look_direction_from_rotation(Rotation::new(0.0, 90.0)), 0.0, -1.0, 0.0));
        assert!(near(calc_look_direction_from_rotation(Rotation::new(0.0, -90.0)), 0.0, 1.0, 0.0));
    }

    #[test]
    fn a_ray_finds_the_first_block_and_the_face_it_enters_by() {
        let w = world();
        let fx = Fixture::new();
        let ctx = fx.ctx(&w);
        // from the west of the block at (5,1,5), looking east (yaw -90), eye at its height
        let hit = ray_trace_towards(&ctx, Vec3::new(2.5, 1.5, 5.5), Rotation::new(-90.0, 0.0), 4.5).expect("hit");
        assert_eq!(hit.pos, Pos::new(5, 1, 5));
        assert_eq!(hit.face, Direction::West);
        assert!((hit.point.x - 5.0).abs() < 1e-9);
        // out of reach
        assert!(ray_trace_towards(&ctx, Vec3::new(0.2, 1.5, 5.5), Rotation::new(-90.0, 0.0), 4.5).is_none());
        // from above, looking down onto the floor
        let hit = ray_trace_towards(&ctx, Vec3::new(2.5, 2.62, 2.5), Rotation::new(0.0, 90.0), 4.5).expect("hit");
        assert_eq!((hit.pos, hit.face), (Pos::new(2, 0, 2), Direction::Up));
        // a ray looking up at the open sky hits nothing
        assert!(ray_trace_towards(&ctx, Vec3::new(2.5, 2.62, 2.5), Rotation::new(0.0, -90.0), 4.5).is_none());
    }

    /// A world with stone at (5,1,5) and state 2: a block that is walked through, with this outline.
    fn outlined(outline: &[[f64; 6]], offset: (f32, f32)) -> (TestWorld, Fixture) {
        let mut fx = Fixture::new();
        fx.states.push(crate::blocks::State { pathfindable: true, fluid_empty: true, outline: outline.into(), outline_offset: offset, ..crate::blocks::State::default() });
        fx.pre = crate::movement::helper::Precomputed::new(&fx.states, &fx.cfg);
        fx.tool.push(1.0);
        (world(), fx)
    }

    const GRASS: [f64; 6] = [0.125, 0.0, 0.125, 0.875, 0.8125, 0.875];
    /// A vine on the north face of its cell: a plate a sixteenth thick.
    const VINE: [f64; 6] = [0.0, 0.0, 0.0, 1.0, 1.0, 0.0625];

    #[test]
    fn a_ray_ends_on_an_outline_in_front_of_the_block_it_aims_at() {
        // docs/deviations.md D51: the eye at the height of the stone and of a tuft of grass before it, looking east
        let (mut w, fx) = outlined(&[GRASS], (0.0, 0.0));
        let ray = |w: &TestWorld, y: f64| ray_trace_towards(&fx.ctx(w), Vec3::new(1.5, y, 5.5), Rotation::new(-90.0, 0.0), 4.5).expect("hit");
        assert_eq!(ray(&w, 1.5).pos, Pos::new(5, 1, 5));
        w.set(4, 1, 5, 2);
        assert_eq!((ray(&w, 1.5).pos, ray(&w, 1.5).face), (Pos::new(4, 1, 5), Direction::West));
        assert!((ray(&w, 1.5).point.x - 4.125).abs() < 1e-9, "at the box, not at the cell's face");
        assert_eq!(ray(&w, 1.9).pos, Pos::new(5, 1, 5), "over the grass the ray goes on to the stone");
    }

    #[test]
    fn the_jitter_moves_the_outline_and_stays_within_its_limits() {
        for (x, z) in [(-19364, 20730), (0, 0), (7, -3), (123, 456), (-5, -5)] {
            let o = column_offset((0.25, 0.2), x, z);
            assert!(o[0].abs() <= 0.25 && (-f64::from(0.2_f32)..=0.0).contains(&o[1]) && o[2].abs() <= 0.25, "{x},{z}: {o:?}");
        }
        let (_, fx) = outlined(&[GRASS], (0.25, 0.2));
        let pos = Pos::new(4, 1, 5);
        let (lo, hi) = outline_bounds(&fx.states[2], pos);
        let o = column_offset((0.25, 0.2), pos.x, pos.z);
        assert!((lo.x - (4.125 + o[0])).abs() < 1e-9 && (hi.y - (1.8125 + o[1])).abs() < 1e-9 && (lo.z - (5.125 + o[2])).abs() < 1e-9);
    }

    #[test]
    fn a_block_without_a_collision_shape_is_reached_on_its_outline() {
        // the middle of the cell misses a plate on one face: the middle of the outline is on it
        for outline in [VINE, GRASS, [0.0, 0.0, 0.0, 1.0, 0.0625, 1.0]] {
            let (mut w, fx) = outlined(&[outline], (0.25, 0.0));
            w.set(4, 1, 5, 2);
            let ctx = fx.ctx(&w);
            let (lo, hi) = outline_bounds(&fx.states[2], Pos::new(4, 1, 5));
            let mid = Vec3::new((lo.x + hi.x) * 0.5, (lo.y + hi.y) * 0.5, (lo.z + hi.z) * 0.5);
            let eye = Vec3::new(2.5, 2.62, 3.5);
            let hit = ray_trace_towards(&ctx, eye, crate::look::calc_rotation_from_vec3d(eye, mid, Rotation::new(0.0, 0.0)), 4.5);
            assert_eq!(hit.map(|h| h.pos), Some(Pos::new(4, 1, 5)), "{outline:?}");
        }
    }

    #[test]
    fn a_ray_that_starts_inside_a_block_hits_at_once() {
        let w = world();
        let fx = Fixture::new();
        let ctx = fx.ctx(&w);
        let hit = ray_trace_towards(&ctx, Vec3::new(5.5, 1.5, 5.5), Rotation::new(0.0, 0.0), 4.5).expect("hit");
        assert_eq!(hit.pos, Pos::new(5, 1, 5));
        assert_eq!(hit.point, Vec3::new(5.5, 1.5, 5.5));
    }

    #[test]
    fn a_slanted_ray_agrees_with_stepping_along_it() {
        // an independent check: walk the same ray in tiny steps and take the first cube it enters
        let mut w = TestWorld::flat(12, 12);
        for (x, y, z) in [(6, 1, 3), (7, 2, 7), (3, 1, 8), (9, 1, 9)] {
            w.set(x, y, z, STONE);
        }
        let fx = Fixture::new();
        let ctx = fx.ctx(&w);
        let mut checked = 0;
        for yaw in (-180..180).step_by(7) {
            for pitch in (-60..80).step_by(11) {
                let start = Vec3::new(5.3, 2.62, 5.6);
                let rot = Rotation::new(yaw as f32, pitch as f32);
                let got = ray_trace_towards(&ctx, start, rot, 4.5);
                let d = calc_look_direction_from_rotation(rot);
                let mut want = None;
                let n = 45_000;
                for i in 0..=n {
                    let t = 4.5 * f64::from(i) / f64::from(n);
                    let p = (start.x + d.x * t, start.y + d.y * t, start.z + d.z * t);
                    let c = (p.0.floor() as i32, p.1.floor() as i32, p.2.floor() as i32);
                    if blocks_ray(ctx.get(c.0, c.1, c.2).s) {
                        want = Some(Pos::new(c.0, c.1, c.2));
                        break;
                    }
                }
                assert_eq!(got.map(|h| h.pos), want, "yaw {yaw} pitch {pitch}");
                checked += 1;
            }
        }
        assert!(checked > 300);
    }
}
