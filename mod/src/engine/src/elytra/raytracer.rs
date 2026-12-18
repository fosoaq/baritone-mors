// baritone-rs engine: a ray through the chunk octrees, "An efficient parametric algorithm for octree traversal" (Revelles, Urena, Lastra), as the
// native Refiner.cpp had it. Ported from upstream's `Raytracer`. The traversal only walks positive directions, so the ray is reflected around each
// x16 node's centre and the child indices are flipped back with `a`. LGPL-3.0-or-later, see lib.rs.
use super::chunk::HEIGHT;
use super::nether::{CacheMiss, NetherPathfinder};
use crate::mth;
use crate::pos::Pos;

const MISS: i32 = 0;
const FINISHED: i32 = 1;
const HIT: i32 = 2;

const PLANE_YZ: i32 = 0;
const PLANE_XZ: i32 = 1;
const PLANE_XY: i32 = 2;

type Section = [u64; 64];

/// What one x16 step reported, beyond its return code.
#[derive(Default)]
struct Step {
    exit_plane: i32,
    hit_len: f64,
}

fn reflect(x: f64, target: f64) -> f64 {
    target - (x - target)
}

fn max(x: f64, y: f64) -> f64 {
    if y.is_nan() {
        return x;
    }
    if x > y {
        x
    } else {
        y
    }
}

fn min(x: f64, y: f64) -> f64 {
    if y.is_nan() {
        return x;
    }
    if x < y {
        x
    } else {
        y
    }
}

fn exit_plane(tx1: f64, ty1: f64, tz1: f64) -> i32 {
    if tx1 < ty1 {
        if tx1 < tz1 {
            return PLANE_YZ;
        }
    } else if ty1 < tz1 {
        return PLANE_XZ;
    }
    PLANE_XY
}

fn first_node(tx0: f64, ty0: f64, tz0: f64, txm: f64, tym: f64, tzm: f64) -> i32 {
    let mut answer = 0;
    if tx0 > ty0 {
        if tx0 > tz0 {
            // plane YZ
            if tym < tx0 {
                answer |= 2;
            }
            if tzm < tx0 {
                answer |= 1;
            }
            return answer;
        }
    } else if ty0 > tz0 {
        // plane XZ
        if txm < ty0 {
            answer |= 4;
        }
        if tzm < ty0 {
            answer |= 1;
        }
        return answer;
    }
    // plane XY
    if txm < tz0 {
        answer |= 4;
    }
    if tym < tz0 {
        answer |= 2;
    }
    answer
}

fn new_node(txm: f64, x: i32, tym: f64, y: i32, tzm: f64, z: i32) -> i32 {
    let mut out = z; // XY plane
    if txm < tym {
        if txm < tzm {
            out = x; // YZ plane
        }
    } else if tym < tzm {
        out = y; // XZ plane
    }
    out
}

fn m(origin: f64, node_min: i32, node_max: i32, t0: f64, t1: f64) -> f64 {
    if t0 == f64::INFINITY || t1 == f64::INFINITY {
        let center = (node_min + node_max) / 2;
        return if origin < f64::from(center) { f64::INFINITY } else { f64::NEG_INFINITY };
    }
    0.5 * (t0 + t1)
}

/// Bytes of a child of a node at each level: x16 (4) has x8 children of 64 bytes, and so on. x2's children are bits.
const CHILD_BYTES: [i32; 5] = [0, 0, 1, 8, 64];

fn byte_at(section: &Section, off: i32) -> i32 {
    ((section[(off >> 3) as usize] >> (((off & 7) << 3) as u32)) & 0xFF) as i32
}

fn empty_node(section: &Section, filled: i32, off: i32, level: i32) -> bool {
    match level {
        4 => filled == 0,
        3 => filled & (1 << (off >> 6)) == 0, // the x8 at byte offset off is x8 number off / 64
        2 => section[(off >> 3) as usize] == 0,
        _ => byte_at(section, off) == 0,
    }
}

struct Ray {
    a: i32,
    ox: f64,
    oy: f64,
    oz: f64,
    target_len: f64,
}

/// Walks the ray through one node. level 4 is an x16 (the whole section), 0 a block; a node is the section plus a byte offset, and at level 0
/// `bit` says which bit of the byte. `filled` is the section's summary of which of its x8 cubes hold a block. Returns NaN for a miss, positive
/// infinity when the ray ended inside without hitting, and otherwise the length along the ray at which it hit.
#[allow(clippy::too_many_arguments)]
fn proc_subtree(r: &Ray, tx0: f64, ty0: f64, tz0: f64, tx1: f64, ty1: f64, tz1: f64, level: i32, nx: i32, ny: i32, nz: i32, section: Option<&Section>, filled: i32, off: i32, bit: i32) -> f64 {
    // if this node is behind us
    if tx1 < 0.0 || ty1 < 0.0 || tz1 < 0.0 {
        return f64::NAN;
    }
    if tx0 >= r.target_len || ty0 >= r.target_len || tz0 >= r.target_len {
        return f64::INFINITY;
    }
    if level == 0 {
        // leaf
        let s = match section {
            Some(s) => s,
            None => return f64::NAN,
        };
        if (byte_at(s, off) >> bit) & 1 == 0 {
            return f64::NAN;
        }
        return if tx0 > ty0 && tx0 > tz0 {
            tx0 // plane YZ
        } else if ty0 > tz0 {
            ty0 // plane XZ
        } else {
            tz0 // plane XY
        };
    }
    let s = match section {
        Some(s) if !empty_node(s, filled, off, level) => s,
        // we know that all the leafs are empty
        _ => return f64::NAN,
    };
    let w = 1 << level;
    let txm = m(r.ox, nx, nx + w, tx0, tx1);
    let tym = m(r.oy, ny, ny + w, ty0, ty1);
    let tzm = m(r.oz, nz, nz + w, tz0, tz1);

    let half = w >> 1;
    let child_level = level - 1;
    let child_bytes = CHILD_BYTES[level as usize];
    let mut curr = first_node(tx0, ty0, tz0, txm, tym, tzm);
    loop {
        // Child `curr` of this node in the reflected frame; xor with a gives the real octant, i. Its origin is the node's, moved by half the width
        // along each axis whose bit is set in i (4 is x, 2 is y, 1 is z), and its bytes start i children in from the node's -- except below an x2,
        // whose children are the bits of one byte, which i indexes instead.
        let i = curr ^ r.a;
        let cx = nx + if i & 4 != 0 { half } else { 0 };
        let cy = ny + if i & 2 != 0 { half } else { 0 };
        let cz = nz + if i & 1 != 0 { half } else { 0 };
        let child_off = if level == 1 { off } else { off + i * child_bytes };
        let go = |a: f64, b: f64, c: f64, d: f64, e: f64, f: f64| proc_subtree(r, a, b, c, d, e, f, child_level, cx, cy, cz, Some(s), filled, child_off, i);
        let res;
        match curr {
            0 => {
                res = go(tx0, ty0, tz0, txm, tym, tzm);
                if !res.is_nan() {
                    return res;
                }
                curr = new_node(txm, 4, tym, 2, tzm, 1);
            }
            1 => {
                res = go(tx0, ty0, tzm, txm, tym, tz1);
                if !res.is_nan() {
                    return res;
                }
                curr = new_node(txm, 5, tym, 3, tz1, 8);
            }
            2 => {
                res = go(tx0, tym, tz0, txm, ty1, tzm);
                if !res.is_nan() {
                    return res;
                }
                curr = new_node(txm, 6, ty1, 8, tzm, 3);
            }
            3 => {
                res = go(tx0, tym, tzm, txm, ty1, tz1);
                if !res.is_nan() {
                    return res;
                }
                curr = new_node(txm, 7, ty1, 8, tz1, 8);
            }
            4 => {
                res = go(txm, ty0, tz0, tx1, tym, tzm);
                if !res.is_nan() {
                    return res;
                }
                curr = new_node(tx1, 8, tym, 6, tzm, 5);
            }
            5 => {
                res = go(txm, ty0, tzm, tx1, tym, tz1);
                if !res.is_nan() {
                    return res;
                }
                curr = new_node(tx1, 8, tym, 7, tz1, 8);
            }
            6 => {
                res = go(txm, tym, tz0, tx1, ty1, tzm);
                if !res.is_nan() {
                    return res;
                }
                curr = new_node(tx1, 8, ty1, 8, tzm, 7);
            }
            _ => {
                return go(txm, tym, tzm, tx1, ty1, tz1);
            }
        }
        if curr >= 8 {
            return f64::NAN;
        }
    }
}

/// One x16 node. The ray is already reflected.
#[allow(clippy::too_many_arguments)]
fn raytrace16(a: i32, rox: f64, roy: f64, roz: f64, rdx: f64, rdy: f64, rdz: f64, target_len: f64, nx: i32, ny: i32, nz: i32, section: Option<&Section>, filled: i32, step: &mut Step) -> i32 {
    // IEEE stability fix
    let divx = 1.0 / rdx;
    let divy = 1.0 / rdy;
    let divz = 1.0 / rdz;

    let tx0 = (f64::from(nx) - rox) * divx;
    let tx1 = (f64::from(nx + 16) - rox) * divx;
    let ty0 = (f64::from(ny) - roy) * divy;
    let ty1 = (f64::from(ny + 16) - roy) * divy;
    let tz0 = (f64::from(nz) - roz) * divz;
    let tz1 = (f64::from(nz + 16) - roz) * divz;

    // condition 10
    let tmin = max(max(tx0, ty0), tz0);
    let tmax = min(min(tx1, ty1), tz1);
    if tmin <= tmax {
        let ray = Ray { a, ox: rox, oy: roy, oz: roz, target_len };
        let r = proc_subtree(&ray, tx0, ty0, tz0, tx1, ty1, tz1, 4, nx, ny, nz, section, filled, 0, 0);
        if r == f64::INFINITY {
            return FINISHED;
        }
        if !r.is_nan() {
            step.hit_len = r;
            return HIT;
        }
        step.exit_plane = exit_plane(tx1, ty1, tz1);
        return MISS;
    }
    // The ray only touches this node along an edge or at a corner, and rounding made the interval empty. Either the ray ends there, or it continues
    // into the node on the other side of that edge; either way there is nothing to test in this node.
    if tmin >= target_len {
        return FINISHED;
    }
    step.exit_plane = exit_plane(tx1, ty1, tz1);
    MISS
}

/// Traces the segment from `from` to `to`. Returns where it hit a solid block, or None if it reached its end. The two points must be inside
/// 0 <= y < 384, as must be the segment between them. A segment of no length is a point, which is a hit if it is inside a block; a coordinate that
/// is not a finite number is refused (`Err`).
pub fn raytrace(ctx: &NetherPathfinder, from: [f64; 3], to: [f64; 3], miss: CacheMiss) -> Result<Option<[f64; 3]>, String> {
    let [fx, fy, fz] = from;
    let [tx, ty, tz] = to;
    let vx = tx - fx;
    let vy = ty - fy;
    let vz = tz - fz;
    let target_len = (vx * vx + vy * vy + vz * vz).sqrt();
    if target_len.partial_cmp(&f64::INFINITY) != Some(std::cmp::Ordering::Less) {
        // NaN, or an infinite coordinate: dividing by it would make the direction NaN and the walk below would step from node to node for ever.
        return Err(format!("ray with a coordinate that is not a finite number: ({fx}, {fy}, {fz}) to ({tx}, {ty}, {tz})"));
    }
    if target_len == 0.0 {
        // A point. A ray that starts inside a block reports a hit at its origin, so a point does the same, and one in the air hits nothing.
        let bx = mth::floor(fx);
        let by = mth::floor(fy);
        let bz = mth::floor(fz);
        let chunk = ctx.real_chunk_from_cache_or_fake(bx >> 4, bz >> 4, miss);
        if by < 0 || by >= HEIGHT as i32 || !chunk.is_solid(bx & 15, by, bz & 15) {
            return Ok(None);
        }
        return Ok(Some([fx, fy, fz]));
    }
    let dx = vx / target_len;
    let dy = vy / target_len;
    let dz = vz / target_len;
    let mut a = 0;
    if dx < 0.0 {
        a |= 4;
    }
    if dy < 0.0 {
        a |= 2;
    }
    if dz < 0.0 {
        a |= 1;
    }
    let mut nx = mth::floor(fx) & !15;
    let mut ny = mth::floor(fy) & !15;
    let mut nz = mth::floor(fz) & !15;
    let mut step = Step::default();
    loop {
        let chunk = ctx.real_chunk_from_cache_or_fake(nx >> 4, nz >> 4, miss);
        let section = chunk.section(ny);
        // reflect around the node's centre so the traversal only has to walk positive directions
        let (mut rox, mut roy, mut roz, mut rdx, mut rdy, mut rdz) = (fx, fy, fz, dx, dy, dz);
        if a & 4 != 0 {
            rox = reflect(fx, f64::from(nx + 8));
            rdx = -dx;
        }
        if a & 2 != 0 {
            roy = reflect(fy, f64::from(ny + 8));
            rdy = -dy;
        }
        if a & 1 != 0 {
            roz = reflect(fz, f64::from(nz + 8));
            rdz = -dz;
        }
        let result = raytrace16(a, rox, roy, roz, rdx, rdy, rdz, target_len, nx, ny, nz, section, i32::from(chunk.filled(ny)), &mut step);
        if result == FINISHED {
            return Ok(None);
        }
        if result == HIT {
            if step.hit_len < 0.0 {
                // the origin was inside an occupied block, so the hit is the origin
                return Ok(Some([fx, fy, fz]));
            }
            return Ok(Some([fx + dx * step.hit_len, fy + dy * step.hit_len, fz + dz * step.hit_len]));
        }
        match step.exit_plane {
            PLANE_XY => nz += if a & 1 != 0 { -16 } else { 16 },
            PLANE_XZ => ny += if a & 2 != 0 { -16 } else { 16 },
            _ => nx += if a & 4 != 0 { -16 } else { 16 },
        }
    }
}

fn last_visible_node(ctx: &NetherPathfinder, path: &[Pos], current: usize) -> usize {
    if current == path.len() - 1 {
        return current;
    }
    let from = path[current];
    let mut last_visible = current + 1; // can assume that the next node is always visible from the previous
    for (i, &c) in path.iter().enumerate().skip(last_visible + 1) {
        if from == c {
            continue; // the pathfinder can produce 2 consecutive equal points and that breaks the raytracer
        }
        let hit = raytrace(ctx, [f64::from(from.x), f64::from(from.y), f64::from(from.z)], [f64::from(c.x), f64::from(c.y), f64::from(c.z)], CacheMiss::Generate);
        if !matches!(hit, Ok(None)) {
            return last_visible;
        }
        last_visible = i;
    }
    last_visible
}

/// Drops the points of a path that are visible from an earlier one.
pub fn refine(ctx: &NetherPathfinder, path: &[Pos]) -> Vec<Pos> {
    let mut out = vec![];
    let mut i = 0;
    while i < path.len() {
        out.push(path[i]);
        if i == path.len() - 1 {
            break;
        }
        i = last_visible_node(ctx, path, i);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::chunk::Chunk;
    use super::*;

    fn world(side: i32) -> NetherPathfinder {
        let ctx = NetherPathfinder::new(146008555100680, 128);
        let g = super::super::hell::ChunkGeneratorHell::from_seed(146008555100680);
        for x in 0..side {
            for z in 0..side {
                ctx.insert_chunk(x, z, g.generate_chunk(x, z));
            }
        }
        ctx
    }

    /// Every one of the 4000 rays upstream's test data holds, answered as the native library answered it, down to the bit.
    #[test]
    fn every_oracle_ray_agrees_with_the_native_raytracer() {
        let bytes = include_bytes!("../../tests/data/rays.bin");
        let f64_at = |at: usize| f64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        let count = i32::from_le_bytes(bytes[0..4].try_into().unwrap());
        assert_eq!(count, 4000);
        let ctx = world(16);
        let (mut wrong_hit, mut wrong_where) = (0, 0);
        let mut at = 4;
        for _ in 0..count {
            let from = [f64_at(at), f64_at(at + 8), f64_at(at + 16)];
            let to = [f64_at(at + 24), f64_at(at + 32), f64_at(at + 40)];
            let hit = bytes[at + 48] != 0;
            let wh = [f64_at(at + 49), f64_at(at + 57), f64_at(at + 65)];
            at += 73;
            match raytrace(&ctx, from, to, CacheMiss::Solid).unwrap() {
                Some(p) => {
                    if !hit {
                        wrong_hit += 1;
                    } else if p != wh {
                        wrong_where += 1;
                    }
                }
                None => {
                    if hit {
                        wrong_hit += 1;
                    }
                }
            }
        }
        assert_eq!(wrong_hit, 0);
        assert_eq!(wrong_where, 0);
    }

    fn visible(ctx: &NetherPathfinder, miss: CacheMiss, a: [f64; 3], b: [f64; 3]) -> bool {
        raytrace(ctx, a, b, miss).unwrap().is_none()
    }

    #[test]
    fn the_small_cases() {
        let ctx = NetherPathfinder::new(1, 128);
        assert!(visible(&ctx, CacheMiss::Air, [0.5, 64.5, 0.5], [300.5, 20.5, -200.5]));
        // unknown chunks are walls in solid mode, and the origin is inside one
        assert_eq!(raytrace(&ctx, [0.5, 64.5, 0.5], [30.5, 64.5, 0.5], CacheMiss::Solid).unwrap(), Some([0.5, 64.5, 0.5]));
        // the ray that ended the native process (an end exactly on a chunk corner)
        assert!(visible(&ctx, CacheMiss::Air, [386.7112215521066, 137.40911926818373, 7.0554159455922285], [416.0, 142.0, 0.0]));
        assert!(!visible(&ctx, CacheMiss::Solid, [386.7112215521066, 137.40911926818373, 7.0554159455922285], [416.0, 142.0, 0.0]));
        assert!(raytrace(&ctx, [f64::NAN, 1.0, 1.0], [2.0, 2.0, 2.0], CacheMiss::Air).is_err());
        // a block's face, from both sides
        let mut c = Chunk::new();
        c.set_block(8, 64, 8, true);
        ctx.insert_chunk(0, 0, c);
        let hit = raytrace(&ctx, [2.5, 64.5, 8.5], [14.5, 64.5, 8.5], CacheMiss::Air).unwrap().unwrap();
        assert!((hit[0] - 8.0).abs() < 1e-9 && (hit[1] - 64.5).abs() < 1e-9);
        let hit = raytrace(&ctx, [14.5, 64.5, 8.5], [2.5, 64.5, 8.5], CacheMiss::Air).unwrap().unwrap();
        assert!((hit[0] - 9.0).abs() < 1e-9);
        assert!(visible(&ctx, CacheMiss::Air, [2.5, 64.5, 8.5], [7.5, 64.5, 8.5]));
        assert!(visible(&ctx, CacheMiss::Air, [2.5, 64.5, 9.5], [14.5, 64.5, 9.5]));
    }

    #[test]
    fn crosses_chunk_and_slab_boundaries() {
        let ctx = NetherPathfinder::new(1, 128);
        ctx.insert_chunk(0, 0, Chunk::new());
        ctx.insert_chunk(1, 0, Chunk::new());
        let mut c = Chunk::new();
        c.set_block(3, 70, 4, true);
        ctx.insert_chunk(2, 0, c);
        assert!(visible(&ctx, CacheMiss::Air, [1.5, 40.5, 4.5], [34.5, 70.5, 4.5]));
        assert!(!visible(&ctx, CacheMiss::Air, [1.5, 40.5, 4.5], [36.5, 70.5, 4.5]));
        assert!(!visible(&ctx, CacheMiss::Air, [36.5, 70.5, 4.5], [1.5, 40.5, 4.5]));
    }
}
