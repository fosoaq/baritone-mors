// baritone-rs engine: the elytra flight's view of the nether pathfinder: the chunks packed from the game, rays and searches in the game's y, and the
// paths it gives back. Ported from upstream's `NetherPathfinderContext`, `UnpackedSegment`, `NetherPath`, `BlockStateOctreeInterface` and
// `BuildLimitPathFinder`. Where upstream guards a mutable chunk table with a read-write lock, chunks here are shared and never written: a block update
// replaces the chunk with a changed copy. LGPL-3.0-or-later, see lib.rs.
use super::chunk::Chunk;
use super::nether::{CacheMiss, NetherPathfinder};
use super::raytracer;
use crate::pos::Pos;
use std::collections::HashMap;
use std::sync::Arc;

/// `UnpackedSegment`: a path, and whether it reaches what it was asked to reach.
#[derive(Clone, Debug, PartialEq)]
pub struct UnpackedSegment {
    pub path: Vec<Pos>,
    pub finished: bool,
}

impl UnpackedSegment {
    /// `UnpackedSegment.append`: the new segment is only finished if the one getting added on is.
    pub fn append(mut self, other: &[Pos], other_finished: bool) -> UnpackedSegment {
        self.path.extend_from_slice(other);
        self.finished = other_finished;
        self
    }

    pub fn prepend(self, other: &[Pos]) -> UnpackedSegment {
        let mut path = other.to_vec();
        path.extend(self.path);
        UnpackedSegment { path, finished: self.finished }
    }

    /// `UnpackedSegment.collect`: the path with its backtracks removed. Coming back to a spot the path has been means everything since then was a
    /// loop, and it is cut out.
    pub fn collect(&self) -> Vec<Pos> {
        let mut out: Vec<Pos> = Vec::with_capacity(self.path.len());
        let mut index: HashMap<Pos, usize> = HashMap::new();
        for pos in &self.path {
            match index.get(pos) {
                None => {
                    index.insert(*pos, out.len());
                    out.push(*pos);
                }
                Some(&j) => {
                    while out.len() > j + 1 {
                        let removed = out.pop().unwrap();
                        index.remove(&removed);
                    }
                }
            }
        }
        out
    }
}

/// The ways a search can end without a path (`PathCalculationException` and the rest).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathError {
    /// `PathCalculationException`: nothing was found.
    Failed,
    Other(String),
}

/// What a search needs of the settings.
#[derive(Clone, Copy, Debug)]
pub struct SearchSettings {
    pub predict_terrain: bool,
    pub allow_tight_spaces: bool,
}

/// `NetherPathfinderContext`.
pub struct NetherPathfinderContext {
    pub npf: Arc<NetherPathfinder>,
    pub min_y: i32,
    nether: bool,
    seed: i64,
}

impl NetherPathfinderContext {
    /// `world_height` is the dimension's height in blocks. In the nether the pathfinder stays under y 128 unless `allow_above_roof`.
    pub fn new(seed: i64, nether: bool, min_y: i32, world_height: i32, allow_above_roof: bool) -> NetherPathfinderContext {
        let mut height = world_height.min(384);
        if !allow_above_roof && nether {
            height = height.min(128);
        }
        NetherPathfinderContext { npf: Arc::new(NetherPathfinder::new(seed, height)), min_y, nether, seed }
    }

    pub fn seed(&self) -> i64 {
        self.seed
    }

    pub fn max_height(&self) -> i32 {
        self.npf.max_height()
    }

    pub fn is_nether(&self) -> bool {
        self.nether
    }

    /// `hasChunk`: whether the game gave this chunk.
    pub fn has_chunk(&self, cx: i32, cz: i32) -> bool {
        self.npf.has_chunk_from_caller(cx, cz)
    }

    /// `queueForPacking`, with the chunk already packed.
    pub fn insert_chunk(&self, cx: i32, cz: i32, chunk: Chunk) {
        self.npf.insert_chunk(cx, cz, chunk);
    }

    /// `queueBlockUpdate` for one block (world y).
    pub fn set_block(&self, x: i32, y: i32, z: i32, solid: bool) {
        let y = y - self.min_y;
        if !(0..384).contains(&y) {
            return;
        }
        self.npf.update_chunk(x >> 4, z >> 4, |c| c.set_block(x & 15, y, z & 15, solid));
    }

    pub fn cull_far_chunks(&self, chunk_x: i32, chunk_z: i32, max_distance_blocks: i32) {
        self.npf.cull_far_chunks(chunk_x, chunk_z, max_distance_blocks);
    }

    /// `raytrace`: whether the ray reaches its end, from a point to a point in the game's y.
    pub fn raytrace(&self, from: [f64; 3], to: [f64; 3]) -> bool {
        let m = f64::from(self.min_y);
        // a coordinate that is not a finite number is refused by the tracer: such a ray reaches nothing
        matches!(raytracer::raytrace(&self.npf, [from[0], from[1] - m, from[2]], [to[0], to[1] - m, to[2]], CacheMiss::Solid), Ok(None))
    }

    /// `raytrace(count, src, dst, visibility ALL)`: every one of the rays reaches its end.
    pub fn raytrace_all(&self, src: &[[f64; 3]], dst: &[[f64; 3]]) -> bool {
        src.iter().zip(dst).all(|(s, d)| self.raytrace(*s, *d))
    }

    /// `passable`: no solid block here.
    pub fn passable(&self, x: i32, y: i32, z: i32) -> bool {
        let y = y - self.min_y;
        if !(0..384).contains(&y) {
            return true;
        }
        !self.npf.chunk_or_default(x >> 4, z >> 4, true).is_solid(x & 15, y, z & 15)
    }

    pub fn cancel(&self) {
        self.npf.cancel();
    }

    /// `pathFindAsync`, run on the calling thread: the search in the game's y.
    pub fn path_find(&self, src: Pos, dst: Pos, s: SearchSettings) -> Result<UnpackedSegment, PathError> {
        let generate = s.predict_terrain && self.nether;
        let m = self.min_y;
        let segment = self
            .npf
            .path_find(src.below(m), dst.below(m), !s.allow_tight_spaces, false, 10000, !generate, 8.0)
            .map_err(PathError::Other)?
            .ok_or(PathError::Failed)?;
        Ok(UnpackedSegment { path: segment.blocks.iter().map(|p| p.above(m)).collect(), finished: segment.finished })
    }
}

/// What `BuildLimitPathFinder` reads of the world.
pub trait SkyView {
    /// `getChunkSource().hasChunk`.
    fn chunk_loaded(&self, cx: i32, cz: i32) -> bool;
    /// `getHeight(Heightmap.Types.MOTION_BLOCKING, x, z)`.
    fn motion_blocking_height(&self, x: i32, z: i32) -> i32;
    /// `getMaxY`: the top block's y of the dimension.
    fn max_y(&self) -> i32;
    fn min_y(&self) -> i32;
}

/// The plan of one `pathFindAsync` of the build limit pathfinder: some of it is known now, some needs a search.
pub enum Plan {
    /// The segment is known.
    Ready(UnpackedSegment),
    /// A search of the pathfinder from `src` to `dst`, as it is.
    Search { src: Pos, dst: Pos },
    /// A search whose answer is never finished (`incompletePathfind`).
    Incomplete { src: Pos, dst: Pos },
    /// A search that follows a path already made: the segment is `before` and then what the search finds.
    After { before: Vec<Pos>, src: Pos, dst: Pos },
}

/// `BuildLimitPathFinder`: flies above the build limit in a straight line, and goes up and down to the pathfinder's height at the ends.
pub struct BuildLimitPathFinder {
    flight_level: i32,
    npf_max_y: i32,
    max_y: i32,
    long_distance_threshold: i32,
}

impl BuildLimitPathFinder {
    pub fn new(sky: &dyn SkyView, ctx: &NetherPathfinderContext, long_distance_threshold: i32) -> Result<BuildLimitPathFinder, String> {
        if ctx.max_height() + sky.min_y() < sky.max_y() {
            return Err("Nether pathfinder max height is below world build limit, cannot proceed".to_string());
        }
        Ok(BuildLimitPathFinder { flight_level: sky.max_y() + 16, npf_max_y: ctx.max_height() + sky.min_y() - 1, max_y: sky.max_y(), long_distance_threshold })
    }

    /// `generateDirectPath`: a path at the flight level, a step of 32 blocks at a time. True if it reaches the destination.
    fn direct_path(&self, start: Pos, destination: Pos, buffer_distance: i32, max_path_size: usize) -> (Vec<Pos>, bool) {
        let step_distance = 32.0;
        let level = self.flight_level;
        let start_fixed = if start.y == level { start } else { Pos::new(start.x, level, start.z) };
        let dest = if destination.y == level { destination } else { Pos::new(destination.x, level, destination.z) };
        let mut cur = start_fixed;
        let mut path = vec![cur];
        while path.len() < max_path_size {
            let dx = f64::from(dest.x - cur.x);
            let dz = f64::from(dest.z - cur.z);
            let remaining_sq = dx * dx + dz * dz;
            let remaining = remaining_sq.sqrt();
            if remaining_sq <= f64::from(buffer_distance) * f64::from(buffer_distance) {
                return (path, true);
            } else if remaining <= step_distance {
                path.push(dest);
                return (path, true);
            }
            let ratio = step_distance / remaining;
            // `Math.round`: floor(x + 0.5)
            let nx = (f64::from(cur.x) + dx * ratio + 0.5).floor() as i32;
            let nz = (f64::from(cur.z) + dz * ratio + 0.5).floor() as i32;
            cur = Pos::new(nx, level, nz);
            path.push(cur);
        }
        (path, false)
    }

    fn sky_clear(&self, sky: &dyn SkyView, cx: i32, cz: i32, y: i32) -> bool {
        if !sky.chunk_loaded(cx, cz) {
            return false;
        }
        for x in 0..16 {
            for z in 0..16 {
                if sky.motion_blocking_height(cx * 16 + x, cz * 16 + z) > y {
                    return false;
                }
            }
        }
        true
    }

    /// `generateTransitionUp`.
    fn transition_up(&self, sky: &dyn SkyView, start: Pos, destination: Pos) -> (Vec<Pos>, bool) {
        let dx = f64::from(destination.x - start.x);
        let dz = f64::from(destination.z - start.z);
        let distance = (dx * dx + dz * dz).sqrt();
        let scale = 8.0 / distance;
        let (step_x, step_z) = (dx * scale, dz * scale);
        let (cx, cz) = (start.x >> 4, start.z >> 4);
        if !self.sky_clear(sky, cx, cz, start.y) {
            return (vec![], false);
        }
        // start with the middle block so the transition does not leave the only chunk that is known to be clear
        let (mx, mz) = (cx * 16 + 8, cz * 16 + 8);
        let i = 2.0;
        (vec![Pos::new((f64::from(mx) + step_x * i) as i32, self.npf_max_y + 16, (f64::from(mz) + step_z * i) as i32)], true)
    }

    /// `generateTransitionDown`.
    fn transition_down(&self, sky: &dyn SkyView, start: Pos) -> (Vec<Pos>, bool) {
        let (cx, cz) = (start.x >> 4, start.z >> 4);
        if !self.sky_clear(sky, cx, cz, self.npf_max_y - 16) {
            return (vec![], false);
        }
        (vec![Pos::new(cx * 16 + 8, self.npf_max_y - 8, cz * 16 + 8)], true)
    }

    /// `pathFindAsync`: the plan for a path from `src` to `dst`.
    pub fn plan(&self, sky: &dyn SkyView, src: Pos, dst: Pos) -> Plan {
        let npf_max_y = self.npf_max_y;
        let max_direct = 500usize;
        // There can be some navigation issues around failed transitions if the threshold distance isn't large enough
        let max_distance = if self.long_distance_threshold >= 32 { f64::from(self.long_distance_threshold) } else { f64::INFINITY };
        let ddx = f64::from(src.x - dst.x);
        let ddz = f64::from(src.z - dst.z);
        let distance_xz = ddx * ddx + ddz * ddz;
        let is_long = distance_xz > max_distance * max_distance;
        let src_above = src.y >= npf_max_y;
        let dst_above = dst.y >= npf_max_y;

        if src_above && dst_above {
            let (path, done) = self.direct_path(src, dst, 0, max_direct);
            return Plan::Ready(UnpackedSegment { path, finished: done });
        }
        if is_long {
            if src_above {
                let (path, done) = self.direct_path(src, dst, max_distance as i32, max_direct);
                return Plan::Ready(UnpackedSegment { path, finished: dst_above && done });
            }
            let (mut path, ok) = self.transition_up(sky, src, dst);
            if ok {
                let (direct, done) = self.direct_path(*path.last().unwrap(), dst, max_distance as i32, max_direct);
                path.extend(direct);
                return Plan::Ready(UnpackedSegment { path, finished: dst_above && done });
            }
            // failed to find a transition point so navigate a bit in the right direction and try
            let dx = f64::from(dst.x - src.x);
            let dz = f64::from(dst.z - src.z);
            let scale = (max_distance / 2.0) / (dx * dx + dz * dz).sqrt();
            let mid = Pos::new((f64::from(src.x) + dx * scale) as i32, npf_max_y, (f64::from(src.z) + dz * scale) as i32);
            return Plan::Incomplete { src, dst: mid };
        }
        if src_above {
            let (path, ok) = self.transition_down(sky, src);
            if !ok {
                let new_dest = if distance_xz > 32.0 { dst } else { Pos::new(dst.x, self.max_y, dst.z) };
                let (direct, done) = self.direct_path(src, new_dest, 0, 2);
                return Plan::Ready(UnpackedSegment { path: direct, finished: done });
            }
            let from = *path.last().unwrap();
            return Plan::After { before: path, src: from, dst };
        }
        if dst_above {
            let (mut path, ok) = self.transition_up(sky, src, dst);
            if ok {
                let (direct, done) = self.direct_path(*path.last().unwrap(), dst, 0, max_direct);
                path.extend(direct);
                return Plan::Ready(UnpackedSegment { path, finished: done });
            }
            return Plan::Search { src, dst: Pos::new(dst.x, npf_max_y, dst.z) };
        }
        Plan::Search { src, dst }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collecting_cuts_out_a_loop_and_keeps_the_real_end() {
        let p = |x| Pos::new(x, 0, 0);
        // A B C B D C: coming back to B cuts C, and D then C goes on from B
        let seg = UnpackedSegment { path: vec![p(0), p(1), p(2), p(1), p(3), p(2)], finished: true };
        assert_eq!(seg.collect(), vec![p(0), p(1), p(3), p(2)]);
    }

    #[test]
    fn appending_takes_the_finish_of_what_is_added() {
        let p = |x| Pos::new(x, 0, 0);
        let a = UnpackedSegment { path: vec![p(0)], finished: true }.append(&[p(1)], false);
        assert_eq!((a.path.len(), a.finished), (2, false));
        let b = UnpackedSegment { path: vec![p(5)], finished: true }.prepend(&[p(4)]);
        assert_eq!((b.path, b.finished), (vec![p(4), p(5)], true));
    }

    struct Sky;
    impl SkyView for Sky {
        fn chunk_loaded(&self, _: i32, _: i32) -> bool {
            true
        }
        fn motion_blocking_height(&self, _: i32, _: i32) -> i32 {
            60
        }
        fn max_y(&self) -> i32 {
            319
        }
        fn min_y(&self) -> i32 {
            -64
        }
    }

    #[test]
    fn a_trip_above_the_build_limit_is_a_straight_line_at_the_flight_level() {
        let ctx = NetherPathfinderContext::new(1, false, -64, 384, false);
        let f = BuildLimitPathFinder::new(&Sky, &ctx, 500).unwrap();
        match f.plan(&Sky, Pos::new(0, 400, 0), Pos::new(1000, 400, 0)) {
            Plan::Ready(seg) => {
                assert!(seg.finished);
                assert!(seg.path.iter().all(|p| p.y == 335));
                assert_eq!(*seg.path.last().unwrap(), Pos::new(1000, 335, 0));
                assert!(seg.path.windows(2).all(|w| (w[1].x - w[0].x) <= 33));
            }
            _ => panic!("a direct path"),
        }
        // a short trip at the ground goes to the pathfinder
        assert!(matches!(f.plan(&Sky, Pos::new(0, 100, 0), Pos::new(100, 100, 0)), Plan::Search { .. }));
    }
}
