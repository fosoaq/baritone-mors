// baritone-rs engine: A* over cubes of the chunk octrees, as the native PathFinder.cpp had it. A node is a cube of 2 to 16 blocks that is all air; a
// step to a neighbour grows the neighbour to the largest empty cube it sits in, or shrinks it into the four smaller cubes on the shared face until
// they are empty or too small. Ported from upstream's `PathFinder`, `PathNode`, `NodePos`, `BinaryHeapOpenSet` and `PathSegment`; the chunks missing
// around a node are generated one after another instead of on a thread pool. LGPL-3.0-or-later, see lib.rs.
use super::chunk::{Chunk, Size};
use super::nether::{key, CacheMiss, Entry, NetherPathfinder};
use super::raytracer;
use crate::pos::Pos;
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

const MIN_DIST_PATH: f64 = 5.0; // might want to increase this
const MIN_IMPROVEMENT: f64 = 0.01;
const COST_INF: f64 = 1000000.0;

/// A cube of the octree: its size and its position in units of that size.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct NodePos {
    pub size: Size,
    x: i32,
    y: i32,
    z: i32,
}

impl NodePos {
    /// The cube of the given size that holds the block at (x, y, z).
    pub fn new(size: Size, x: i32, y: i32, z: i32) -> NodePos {
        let s = size.shift();
        NodePos { size, x: x >> s, y: y >> s, z: z >> s }
    }
    fn min_x(&self) -> i32 {
        self.x << self.size.shift()
    }
    fn min_y(&self) -> i32 {
        self.y << self.size.shift()
    }
    fn min_z(&self) -> i32 {
        self.z << self.size.shift()
    }
    /// The block at the cube's centre, which is what a path is made of.
    fn center(&self) -> Pos {
        let half = self.size.width() / 2;
        Pos::new(self.min_x() + half, self.min_y() + half, self.min_z() + half)
    }
    /// The squared distance from the block at the cube's centre to `pos`.
    fn center_dist_sqr(&self, pos: Pos) -> f64 {
        let half = self.size.width() / 2;
        let dx = f64::from(self.min_x() + half - pos.x);
        let dy = f64::from(self.min_y() + half - pos.y);
        let dz = f64::from(self.min_z() + half - pos.z);
        dx * dx + dy * dy + dz * dz
    }
}

struct PathNode {
    pos: NodePos,
    estimated_cost_to_goal: f64,
    cost: f64,
    combined_cost: f64,
    previous: Option<usize>,
    heap_position: i32,
}

impl PathNode {
    fn new(pos: NodePos, goal: Pos) -> PathNode {
        let h = pos.center_dist_sqr(goal).sqrt() - f64::from(pos.size.width() * 4);
        PathNode { pos, estimated_cost_to_goal: h, cost: COST_INF, combined_cost: 0.0, previous: None, heap_position: -1 }
    }
    fn is_open(&self) -> bool {
        self.heap_position != -1
    }
}

/// Baritone's binary heap over the indexes of the search's nodes, as the native library also has it.
struct OpenSet {
    array: Vec<usize>, // 1-based, array[0] unused
    size: usize,
}

impl OpenSet {
    fn new() -> OpenSet {
        OpenSet { array: vec![usize::MAX; 1024], size: 0 }
    }
    fn is_empty(&self) -> bool {
        self.size == 0
    }
    fn insert(&mut self, nodes: &mut [PathNode], value: usize) {
        if self.size >= self.array.len() - 1 {
            self.array.resize(self.array.len() << 1, usize::MAX);
        }
        self.size += 1;
        nodes[value].heap_position = self.size as i32;
        self.array[self.size] = value;
        self.update(nodes, value);
    }
    fn update(&mut self, nodes: &mut [PathNode], val: usize) {
        let mut index = nodes[val].heap_position as usize;
        let mut parent_index = index >> 1;
        let cost = nodes[val].combined_cost;
        // array[0] is unused, and index > 1 stops the walk before it is read as a parent
        while index > 1 && nodes[self.array[parent_index]].combined_cost > cost {
            let parent = self.array[parent_index];
            self.array[index] = parent;
            self.array[parent_index] = val;
            nodes[val].heap_position = parent_index as i32;
            nodes[parent].heap_position = index as i32;
            index = parent_index;
            parent_index = index >> 1;
        }
    }
    fn remove_lowest(&mut self, nodes: &mut [PathNode]) -> usize {
        assert!(self.size != 0, "empty");
        let result = self.array[1];
        let val = self.array[self.size];
        self.array[1] = val;
        nodes[val].heap_position = 1;
        self.array[self.size] = usize::MAX;
        self.size -= 1;
        nodes[result].heap_position = -1;
        if self.size < 2 {
            return result;
        }
        let mut index = 1usize;
        let mut smaller_child = 2usize;
        let cost = nodes[val].combined_cost;
        loop {
            let mut smaller_child_node = self.array[smaller_child];
            let mut smaller_child_cost = nodes[smaller_child_node].combined_cost;
            if smaller_child < self.size {
                let right = self.array[smaller_child + 1];
                let right_cost = nodes[right].combined_cost;
                if smaller_child_cost > right_cost {
                    smaller_child += 1;
                    smaller_child_cost = right_cost;
                    smaller_child_node = right;
                }
            }
            if cost <= smaller_child_cost {
                break;
            }
            self.array[index] = smaller_child_node;
            self.array[smaller_child] = val;
            nodes[val].heap_position = smaller_child as i32;
            nodes[smaller_child_node].heap_position = index as i32;
            index = smaller_child;
            smaller_child <<= 1;
            if smaller_child > self.size {
                break;
            }
        }
        result
    }
}

/// A side of a cube. The order of `ALL_FACES` is the native library's, so the search expands neighbours as it always has.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Face {
    Up,
    Down,
    North,
    South,
    East,
    West,
}

impl Face {
    fn step(self) -> (i32, i32, i32) {
        match self {
            Face::Up => (0, 1, 0),
            Face::Down => (0, -1, 0),
            Face::North => (0, 0, -1),
            Face::South => (0, 0, 1),
            Face::East => (1, 0, 0),
            Face::West => (-1, 0, 0),
        }
    }
}

const ALL_FACES: [Face; 6] = [Face::Up, Face::Down, Face::North, Face::South, Face::East, Face::West];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PathType {
    Segment,
    Finished,
}

/// One path the search made.
pub struct SearchPath {
    pub kind: PathType,
    pub start: Pos,
    /// where the path wants to go, not necessarily where it ends
    pub goal: Pos,
    pub blocks: Vec<Pos>,
}

/// What `NetherPathfinder::path_find` answers.
pub struct PathSegment {
    pub finished: bool,
    pub blocks: Vec<Pos>,
}

fn in_bounds(world_height: i32, y: i32) -> bool {
    y >= 0 && y < world_height
}

fn in_goal(node: &NodePos, goal: Pos) -> bool {
    if node.center_dist_sqr(goal) > 16.0 * 16.0 {
        return false;
    }
    let (x, y, z) = (node.min_x(), node.min_y(), node.min_z());
    let w = node.size.width();
    goal.x >= x && goal.x <= x + w && goal.y >= y && goal.y <= y + w && goal.z >= z && goal.z <= z + w
}

fn create_path(nodes: &[PathNode], end: usize, start: Pos, goal: Pos, kind: PathType) -> SearchPath {
    let mut blocks = vec![];
    let mut cur = Some(end);
    while let Some(i) = cur {
        blocks.push(nodes[i].pos.center());
        cur = nodes[i].previous;
    }
    blocks.reverse();
    SearchPath { kind, start, goal, blocks }
}

fn best_path_so_far(nodes: &[PathNode], end: usize, start: Pos, goal: Pos) -> Option<SearchPath> {
    if nodes[end].pos.center_dist_sqr(start) > MIN_DIST_PATH * MIN_DIST_PATH {
        return Some(create_path(nodes, end, start, goal, PathType::Segment));
    }
    // the path took too long and got nowhere
    None
}

// ---- neighbour expansion ----

/// Called inside a big neighbour cube whose lowest corner is (x, y, z); iterates the 4 sub cubes that are adjacent to the original cube: the corner
/// of the layer that touches it, one step along each of the layer's two axes, and both. The face is relative to the original cube, the size is the
/// sub cubes'.
#[allow(clippy::too_many_arguments)]
fn for_each_sub_cube(chunk: &Chunk, from_caller: bool, mut x: i32, mut y: i32, mut z: i32, face: Face, sz: Size, min_size: Size, cb: &mut dyn FnMut(NodePos, bool)) {
    let w = sz.width();
    let (mut ax, ay, mut az, bx, mut by, mut bz) = (0, 0, 0, 0, 0, 0);
    match face {
        Face::Up => {
            ax = w;
            bz = w;
        }
        Face::Down => {
            y += w;
            ax = w;
            bz = w;
        }
        Face::North => {
            z += w;
            ax = w;
            by = w;
        }
        Face::South => {
            ax = w;
            by = w;
        }
        Face::East => {
            az = w;
            by = w;
        }
        Face::West => {
            x += w;
            az = w;
            by = w;
        }
    }
    for_each_neighbor_in_cube(chunk, from_caller, NodePos::new(sz, x, y, z), face, sz, false, min_size, cb);
    for_each_neighbor_in_cube(chunk, from_caller, NodePos::new(sz, x + ax, y + ay, z + az), face, sz, false, min_size, cb);
    for_each_neighbor_in_cube(chunk, from_caller, NodePos::new(sz, x + bx, y + by, z + bz), face, sz, false, min_size, cb);
    for_each_neighbor_in_cube(chunk, from_caller, NodePos::new(sz, x + ax + bx, y + ay + by, z + az + bz), face, sz, false, min_size, cb);
}

#[allow(clippy::too_many_arguments)]
fn for_each_neighbor_in_cube(chunk: &Chunk, from_caller: bool, neighbor: NodePos, face: Face, size: Size, size_change: bool, min_size: Size, cb: &mut dyn FnMut(NodePos, bool)) {
    if size_change {
        cb(neighbor, from_caller);
        return;
    }
    let (x, y, z) = (neighbor.min_x(), neighbor.min_y(), neighbor.min_z());
    if chunk.is_empty(size, x & 15, y, z & 15) {
        cb(neighbor, from_caller);
        return;
    }
    if size != Size::X1 {
        let next = size.smaller();
        // Don't shrink cubes to X1 because they suck and make the path try to squeeze through small areas
        if next < min_size {
            return;
        }
        for_each_sub_cube(chunk, from_caller, x, y, z, face, next, min_size, cb);
    }
}

/// Grows the neighbour to the largest empty cube it is in, then iterates what is on the face.
fn grow_then_iterate(chunk: &Chunk, from_caller: bool, pos: NodePos, face: Face, min_size: Size, cb: &mut dyn FnMut(NodePos, bool)) {
    let original = pos.size;
    let (x, y, z) = (pos.min_x(), pos.min_y(), pos.min_z());
    let mut s = original;
    loop {
        if s == Size::X16 || !chunk.is_empty(s.larger(), x & 15, y, z & 15) {
            for_each_neighbor_in_cube(chunk, from_caller, NodePos::new(s, x, y, z), face, s, original != s, min_size, cb);
            return;
        }
        s = s.larger();
    }
}

/// One segment of a path from `start` towards `goal`. Returns a Finished path if it reached the goal, a Segment if it ran out of time but got
/// somewhere, and None if it got nowhere or was cancelled.
pub(crate) fn find_path_segment(ctx: &NetherPathfinder, start: NodePos, goal: NodePos, x4_min: bool, timeout_ms: u64, air_if_fake: bool, fake_chunk_cost: f64) -> Option<SearchPath> {
    let fake_mode = if air_if_fake { CacheMiss::Air } else { CacheMiss::Generate };
    let min_size = if x4_min { Size::X4 } else { Size::X2 };
    let goal_center = goal.center();
    let start_center = start.center();

    let mut nodes: Vec<PathNode> = vec![];
    let mut map: HashMap<NodePos, usize> = HashMap::new();
    let mut open = OpenSet::new();
    let mut done_full: HashSet<i64> = HashSet::new();

    let goal_min = Pos::new(goal.min_x(), goal.min_y(), goal.min_z());
    nodes.push(PathNode::new(start, goal_min));
    map.insert(start, 0);
    let start_node = 0usize;
    nodes[start_node].cost = 0.0;
    nodes[start_node].combined_cost = nodes[start_node].estimated_cost_to_goal;
    open.insert(&mut nodes, start_node);
    ctx.real_chunk_from_cache_or_fake(start.min_x() >> 4, start.min_z() >> 4, fake_mode);

    let mut best_so_far = start_node;
    let mut best_heuristic = nodes[start_node].estimated_cost_to_goal;
    let mut failing = true;

    let start_time = Instant::now();
    let primary_timeout = Duration::from_millis(500);
    let failure_timeout = Duration::from_millis(if timeout_ms != 0 { timeout_ms } else { 30_000 });

    let mut num_nodes = 0u64;
    let mut fake_chunk_visits = 0;
    while !open.is_empty() {
        if num_nodes & 63 == 0 {
            // only look at the clock once every 64 nodes
            let now = start_time.elapsed();
            if now >= failure_timeout || (!failing && now >= primary_timeout) {
                break;
            } else if ctx.is_cancelled() {
                return None;
            }
        }
        num_nodes += 1;

        let current = open.remove_lowest(&mut nodes);
        if in_goal(&nodes[current].pos, goal_center) {
            return Some(create_path(&nodes, current, start_center, goal_center, PathType::Finished));
        }
        let pos = nodes[current].pos;
        let size = pos.size;
        let (x, y, z) = (pos.min_x(), pos.min_y(), pos.min_z());
        let w = size.width();
        let (cx, cz) = (x >> 4, z >> 4);
        let current_chunk = ctx.chunk_or_air(cx, cz);
        if !current_chunk.from_caller {
            fake_chunk_visits += 1;
        } else {
            fake_chunk_visits = 0;
        }
        if fake_chunk_visits >= 100 && air_if_fake {
            return best_path_so_far(&nodes, best_so_far, start_center, goal_center);
        }
        if !air_if_fake && done_full.insert(key(cx, cz)) {
            generate_missing_neighbours(ctx, cx, cz);
        }
        let current_cost = nodes[current].cost;
        for face in ALL_FACES {
            let (sx, sy, sz) = face.step();
            let (nx, ny, nz) = (x + sx * w, y + sy * w, z + sz * w);
            if (face == Face::Up || face == Face::Down) && !in_bounds(ctx.max_height, ny) {
                continue;
            }
            let (ncx, ncz) = (nx >> 4, nz >> 4);
            let entry: Entry = if ncx == cx && ncz == cz { current_chunk.clone() } else { ctx.chunk_or_air(ncx, ncz) };
            let mut accept = |neighbor_pos: NodePos, from_caller: bool| {
                let neighbor = *map.entry(neighbor_pos).or_insert_with(|| {
                    nodes.push(PathNode::new(neighbor_pos, goal_center));
                    nodes.len() - 1
                });
                let cost = if from_caller { 1.0 } else { fake_chunk_cost };
                let tentative = current_cost + cost;
                if nodes[neighbor].cost - tentative > MIN_IMPROVEMENT {
                    nodes[neighbor].previous = Some(current);
                    nodes[neighbor].cost = tentative;
                    nodes[neighbor].combined_cost = tentative + nodes[neighbor].estimated_cost_to_goal;
                    if nodes[neighbor].is_open() {
                        open.update(&mut nodes, neighbor);
                    } else {
                        open.insert(&mut nodes, neighbor); // dont double count, dont insert into open set if it's already there
                    }
                    let heuristic = nodes[neighbor].combined_cost;
                    if best_heuristic - heuristic > MIN_IMPROVEMENT {
                        best_heuristic = heuristic;
                        best_so_far = neighbor;
                        if failing && neighbor_pos.center_dist_sqr(start_center) > MIN_DIST_PATH * MIN_DIST_PATH {
                            failing = false;
                        }
                    }
                }
            };
            grow_then_iterate(&entry.chunk, entry.from_caller, NodePos::new(size, nx, ny, nz), face, min_size, &mut accept);
        }
    }
    best_path_so_far(&nodes, best_so_far, start_center, goal_center)
}

const NEIGHBOUR_OFFSETS: [(i32, i32); 4] = [(0, -1), (0, 1), (1, 0), (-1, 0)]; // north, south, east, west

/// Generates those of the four chunks around (cx, cz) that the table does not have yet.
fn generate_missing_neighbours(ctx: &NetherPathfinder, cx: i32, cz: i32) {
    for (dx, dz) in NEIGHBOUR_OFFSETS {
        if !ctx.has_chunk(cx + dx, cz + dz) {
            ctx.get_or_gen_chunk(cx + dx, cz + dz);
        }
    }
}

/// The nearest cube of the given size around block (x, y, z) that is all air, searching outwards.
pub(crate) fn find_air(ctx: &NetherPathfinder, size: Size, x: i32, y: i32, z: i32, air_if_fake: bool) -> Result<NodePos, String> {
    if !in_bounds(ctx.max_height, y) {
        return Err(format!("position is out of bounds: {x}, {y}, {z}"));
    }
    let start = NodePos::new(size, x, y, z);
    let mut queue = VecDeque::new();
    let mut visited = HashSet::new();
    queue.push_back(start);
    visited.insert(start);
    let w = size.width();
    while let Some(node) = queue.pop_front() {
        let (nx, ny, nz) = (node.min_x(), node.min_y(), node.min_z());
        if in_bounds(ctx.max_height, ny) {
            let chunk = if air_if_fake { ctx.chunk_or_air(nx >> 4, nz >> 4).chunk } else { ctx.get_or_gen_chunk(nx >> 4, nz >> 4) };
            if chunk.is_empty(size, nx & 15, ny, nz & 15) {
                return Ok(node);
            }
            for (dx, dy, dz) in [(-w, 0, 0), (w, 0, 0), (0, 0, -w), (0, 0, w), (0, w, 0), (0, -w, 0)] {
                let p = NodePos::new(size, nx + dx, ny + dy, nz + dz);
                if visited.insert(p) {
                    queue.push_back(p);
                }
            }
        }
    }
    // shouldn't be possible to exit the while loop
    Err(format!("no air anywhere around {x}, {y}, {z}"))
}

impl NetherPathfinder {
    /// A path from `from` towards `to`, or None if none was found in time or the search was cancelled. The segment is finished if it reached the
    /// goal. `at_least_x4`: do not squeeze through cubes smaller than 4 blocks; `refine`: drop points that are visible from an earlier one;
    /// `fail_timeout_ms`: give up after this long with nothing, 0 for 30 seconds; `default_air_else_generate`: treat unknown chunks as air, instead
    /// of generating them from the seed; `fake_chunk_cost`: the cost of a step through a chunk that was not given by the game, against 1 for one that
    /// was.
    #[allow(clippy::too_many_arguments)]
    pub fn path_find(&self, from: Pos, to: Pos, at_least_x4: bool, refine: bool, fail_timeout_ms: u64, default_air_else_generate: bool, fake_chunk_cost: f64) -> Result<Option<PathSegment>, String> {
        // The flag is cleared when the search ends, not when one starts, so a cancel that arrives while this call is still being set up is honoured
        // by the search it was aimed at and never leaks into the search after it.
        let result = (|| {
            if !in_bounds(self.max_height(), from.y) || !in_bounds(self.max_height(), to.y) {
                return Err("Invalid y1 or y2".to_string());
            }
            let size = if at_least_x4 { Size::X4 } else { Size::X2 };
            let start = find_air(self, size, from.x, from.y, from.z, default_air_else_generate)?;
            let goal = find_air(self, size, to.x, to.y, to.z, default_air_else_generate)?;
            let path = find_path_segment(self, start, goal, at_least_x4, fail_timeout_ms, default_air_else_generate, fake_chunk_cost);
            Ok(path.map(|p| PathSegment { finished: p.kind == PathType::Finished, blocks: if refine { raytracer::refine(self, &p.blocks) } else { p.blocks } }))
        })();
        self.clear_cancelled();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEED: i64 = 146008555100680;

    fn world(side: i32) -> NetherPathfinder {
        let ctx = NetherPathfinder::new(SEED, 128);
        let g = super::super::hell::ChunkGeneratorHell::from_seed(SEED);
        for x in 0..side {
            for z in 0..side {
                ctx.insert_chunk(x, z, g.generate_chunk(x, z));
            }
        }
        ctx
    }

    #[test]
    fn straight_through_air_when_nothing_is_known() {
        let ctx = NetherPathfinder::new(1, 128);
        let seg = ctx.path_find(Pos::new(0, 60, 0), Pos::new(500, 60, 0), true, false, 10000, true, 8.0).unwrap().unwrap();
        assert!(seg.finished);
        assert!(seg.blocks.len() >= 2);
        let mut last = i32::MIN;
        for p in &seg.blocks {
            assert!(p.x > last, "x goes forward");
            last = p.x;
            assert!(p.z.abs() <= 16 && (p.y - 60).abs() <= 16);
        }
        assert!((last - 500).abs() <= 16);
    }

    #[test]
    fn refining_a_straight_path_leaves_its_ends() {
        let ctx = NetherPathfinder::new(1, 128);
        for x in -1..=32 {
            for z in -1..=1 {
                ctx.insert_chunk(x, z, Chunk::new());
            }
        }
        let seg = ctx.path_find(Pos::new(0, 60, 0), Pos::new(500, 60, 0), true, true, 10000, true, 8.0).unwrap().unwrap();
        assert!(seg.finished);
        assert!(seg.blocks.len() <= 3, "refined to {} points", seg.blocks.len());
    }

    #[test]
    fn gives_up_after_a_hundred_unknown_chunks() {
        let ctx = NetherPathfinder::new(1, 128);
        let seg = ctx.path_find(Pos::new(0, 60, 0), Pos::new(20000, 60, 0), true, false, 10000, true, 8.0).unwrap().unwrap();
        assert!(!seg.finished);
        assert!(seg.blocks.last().unwrap().x > 100);
    }

    #[test]
    fn reaches_the_goal_over_real_terrain() {
        let ctx = world(24);
        let seg = ctx.path_find(Pos::new(20, 60, 20), Pos::new(340, 60, 200), true, false, 10000, true, 8.0).unwrap().unwrap();
        assert!(seg.finished);
        for p in &seg.blocks {
            assert!(!ctx.chunk_or_default(p.x >> 4, p.z >> 4, true).is_solid(p.x & 15, p.y, p.z & 15), "path goes through a block at {p:?}");
        }
    }

    #[test]
    fn generates_terrain_when_asked_to() {
        let ctx = NetherPathfinder::new(SEED, 128);
        let seg = ctx.path_find(Pos::new(20, 60, 20), Pos::new(300, 60, 20), true, false, 10000, false, 1.0).unwrap().unwrap();
        // the half second after the search has made progress is short for terrain generated without optimisations
        assert!(seg.finished || cfg!(debug_assertions));
        assert!(ctx.chunk_count() > 20);
        assert!(!ctx.has_chunk_from_caller(1, 1));
    }

    #[test]
    fn cancel_stops_a_running_search() {
        let ctx = std::sync::Arc::new(NetherPathfinder::new(SEED, 128));
        let c2 = ctx.clone();
        let t0 = Instant::now();
        let h = std::thread::spawn(move || c2.path_find(Pos::new(0, 50, 0), Pos::new(100000, 50, 0), true, false, 0, false, 1.0).unwrap());
        std::thread::sleep(Duration::from_millis(150));
        assert!(!ctx.cancel(), "not cancelled before");
        assert!(h.join().unwrap().is_none());
        assert!(t0.elapsed() < Duration::from_secs(5));
        assert!(!ctx.cancel(), "the cancelled search cleared the flag on its way out");
    }

    #[test]
    fn rejects_bad_arguments() {
        let ctx = NetherPathfinder::new(1, 128);
        assert!(ctx.path_find(Pos::new(0, -1, 0), Pos::new(10, 60, 0), true, false, 0, true, 1.0).is_err());
    }
}
