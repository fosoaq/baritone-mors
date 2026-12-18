// Ported from cabaletta/baritone at 1b8e87c: src/api/java/baritone/api/utils/RayTraceUtils.java and, from RotationUtils.java,
// calcLookDirectionFromRotation. LGPL-3.0-or-later, see lib.rs.
//
// A ray through the blocks of a `WorldView`, to tell whether an aim reaches a block. Upstream asks the game (`Level.clip` with the
// block's outline shape). The engine has no shapes, only per-state flags, so here a block is hit when it is not air, not a fluid block
// and either a full cube or not walkable (docs/deviations.md D25): the ray meets the whole cube of such a block. The game decides the
// real hit; the glue reports it in `PlayerView::looking_at`, and the movements click on that when they have it.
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

/// Whether a ray stops at a block of this state (the engine's stand-in for a non-empty outline shape, with fluids ignored).
pub fn blocks_ray(s: &crate::blocks::State) -> bool {
    !s.air && !s.liquid_block && (s.shape_full || !s.pathfindable || thin_outline(&s.name))
}

/// Plants: nothing stops a body in them, but the crosshair meets their outline, so a ray at a block behind a tuft of grass or a flower ends on the plant
/// (docs/deviations.md D51). The outline is shifted by the column's jitter (`OffsetType.XZ`, `plant_offset`) and is narrower than the cell, so the engine takes
/// the real outline for grass, ferns and bushes and for the rest a small core of it, 0.3 wide and half a block high, centred on the shifted middle of the cell (`plant_core`): every real plant box contains it, so the
/// engine only ends a ray on a plant where the game does too, and an aim at the core's middle (`plant_aim`) is on the plant in the game too.
fn plant_outline(name: &str) -> bool {
    matches!(
        name,
        "short_grass"
            | "tall_grass"
            | "fern"
            | "large_fern"
            | "dead_bush"
            | "bush"
            | "firefly_bush"
            | "short_dry_grass"
            | "tall_dry_grass"
            | "leaf_litter"
            | "wildflowers"
            | "pink_petals"
            | "dandelion"
            | "poppy"
            | "blue_orchid"
            | "allium"
            | "azure_bluet"
            | "red_tulip"
            | "orange_tulip"
            | "white_tulip"
            | "pink_tulip"
            | "oxeye_daisy"
            | "cornflower"
            | "lily_of_the_valley"
            | "wither_rose"
            | "torchflower"
            | "open_eyeblossom"
            | "closed_eyeblossom"
            | "sunflower"
            | "lilac"
            | "rose_bush"
            | "peony"
            | "pitcher_plant"
            | "brown_mushroom"
            | "red_mushroom"
            | "crimson_roots"
            | "warped_roots"
            | "nether_sprouts"
    ) || name.ends_with("_sapling")
        || name.ends_with("_propagule")
}

/// `Mth.getSeed(x, 0, z)`.
fn position_seed(x: i32, z: i32) -> i64 {
    let mixed = i64::from(x.wrapping_mul(3_129_871)) ^ i64::from(z).wrapping_mul(116_129_781);
    mixed.wrapping_mul(mixed).wrapping_mul(42_317_861).wrapping_add(mixed.wrapping_mul(11)) >> 16
}

/// The jitter of the plants of column (x, z), `OffsetType.XZ` with a largest horizontal offset of 0.25: the shift of the box along x and z.
fn plant_offset(x: i32, z: i32) -> (f64, f64) {
    let seed = position_seed(x, z);
    let nibble = |shift: u32| f64::from(((seed >> shift) & 15) as f32 / 15.0);
    (((nibble(0) - 0.5) * 0.5).clamp(-0.25, 0.25), ((nibble(8) - 0.5) * 0.5).clamp(-0.25, 0.25))
}

/// Where the crosshair is on a plant for sure: the middle of the plant's core, which is the middle of its cell shifted by the column's jitter.
pub fn plant_aim(name: &str, pos: Pos) -> Option<Vec3> {
    plant_outline(name).then(|| {
        let (ox, oz) = plant_offset(pos.x, pos.z);
        Vec3::new(f64::from(pos.x) + 0.5 + ox, f64::from(pos.y) + 0.25, f64::from(pos.z) + 0.5 + oz)
    })
}

/// The box a ray can end on in a cell that is not a full block: a crop (D46, the whole cell up to its height) or the core of a plant.
fn outline_box(name: &str, cell: [i32; 3]) -> Option<([f64; 3], [f64; 3])> {
    let lo = [f64::from(cell[0]), f64::from(cell[1]), f64::from(cell[2])];
    if let Some(h) = thin_height(name) {
        return Some((lo, [lo[0] + 1.0, lo[1] + h, lo[2] + 1.0]));
    }
    plant_outline(name).then(|| {
        let (ox, oz) = plant_offset(cell[0], cell[2]);
        let (cx, cz) = (lo[0] + 0.5 + ox, lo[2] + 0.5 + oz);
        // grass, ferns and bushes: the live crosshair met tall grass on its cell's own edge (x on the cell face, z 0.03 into the cell, though the jitter put
        // the box 0.1 to the side), so the whole cell up to the plant's height; the rest a core every real box contains
        let (half, height) = match name {
            "tall_grass" | "large_fern" => (0.5, 1.0),
            "short_grass" | "fern" | "dead_bush" | "bush" | "short_dry_grass" | "tall_dry_grass" => (0.5, 0.8),
            _ => (0.15, 0.5),
        };
        let (cx, cz) = if half > 0.4 { (lo[0] + 0.5, lo[2] + 0.5) } else { (cx, cz) };
        ([cx - half, lo[1], cz - half], [cx + half, lo[1] + height, cz + half])
    })
}

/// Blocks that can be walked through but have an outline the crosshair meets: the crops the farm process aims at. They count as whole cubes here, like
/// every other shape (docs/deviations.md D46).
fn thin_outline(name: &str) -> bool {
    thin_height(name).is_some()
}

/// The height of the box such a crop is taken to fill, as grown as it gets: a ray over it misses (the eye of a player standing in a crop is above it).
fn thin_height(name: &str) -> Option<f64> {
    Some(match name {
        "wheat" => 0.875,
        "carrots" | "potatoes" | "beetroots" => 0.5,
        "nether_wart" => 0.8125,
        "cocoa" => 0.75,
        "sugar_cane" | "bamboo" | "sweet_berry_bush" => 1.0,
        _ => return None,
    })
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

/// Upstream's `Level.clip` with `ClipContext.Block.OUTLINE` and `ClipContext.Fluid.NONE`, over whole cubes.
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
    if let Some((lo, hi)) = outline_box(&state_at(cell).s.name, cell) {
        if let Some((t, face)) = clip_aabb(s, dir, lo, hi) {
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
        if let Some((lo, hi)) = outline_box(&state_at(cell).s.name, cell) {
            if let Some((t, face)) = clip_aabb(s, dir, lo, hi) {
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

    #[test]
    fn a_ray_ends_on_a_plant_in_front_of_the_block_it_aims_at() {
        // docs/deviations.md D51: stone at (5,1,5), a tuft of grass at (4,1,5), the eye at the height of both, looking east
        let mut w = world();
        let mut fx = Fixture::new();
        fx.states.push(crate::blocks::State { name: "short_grass".into(), pathfindable: true, fluid_empty: true, ..crate::blocks::State::default() });
        fx.pre = crate::movement::helper::Precomputed::new(&fx.states, &fx.cfg);
        fx.tool.push(1.0);
        let ctx = fx.ctx(&w);
        let hit = ray_trace_towards(&ctx, Vec3::new(1.5, 1.5, 5.5), Rotation::new(-90.0, 0.0), 4.5).expect("hit");
        assert_eq!(hit.pos, Pos::new(5, 1, 5));
        w.set(4, 1, 5, 2);
        let ctx = fx.ctx(&w);
        let aim = plant_aim("short_grass", Pos::new(4, 1, 5)).expect("a plant");
        let hit = ray_trace_towards(&ctx, Vec3::new(1.5, aim.y, aim.z), Rotation::new(-90.0, 0.0), 4.5).expect("hit");
        assert_eq!(hit.pos, Pos::new(4, 1, 5), "the grass is what the crosshair is on");
        assert_eq!(hit.face, Direction::West);
    }

    #[test]
    fn a_ray_aimed_at_a_plant_core_ends_on_it_and_the_offset_stays_within_a_quarter() {
        let mut w = world();
        let mut fx = Fixture::new();
        fx.states.push(crate::blocks::State { name: "dandelion".into(), pathfindable: true, fluid_empty: true, ..crate::blocks::State::default() });
        fx.pre = crate::movement::helper::Precomputed::new(&fx.states, &fx.cfg);
        fx.tool.push(1.0);
        for (x, z) in [(-19364, 20730), (0, 0), (7, -3), (123, 456), (-5, -5)] {
            let (ox, oz) = plant_offset(x, z);
            assert!(ox.abs() <= 0.25 && oz.abs() <= 0.25, "{x},{z}: {ox} {oz}");
        }
        w.set(4, 1, 5, 2);
        let ctx = fx.ctx(&w);
        let aim = plant_aim("dandelion", Pos::new(4, 1, 5)).expect("a plant");
        let eye = Vec3::new(1.5, aim.y, aim.z);
        let rot = Rotation::new(-90.0, 0.0);
        let hit = ray_trace_towards(&ctx, eye, rot, 4.5).expect("hit");
        assert_eq!(hit.pos, Pos::new(4, 1, 5), "aimed at its core, the ray ends on the plant");
        assert!(plant_aim("stone", Pos::new(4, 1, 5)).is_none());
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
