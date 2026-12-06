// baritone-rs engine: the chunk table the elytra pathfinder and its rays read: the chunks the game gave, the chunks generated from the seed, and a
// flag that cancels a running search. Ported from upstream's `NetherPathfinder`, without the Baritone region files (this port's own cache does
// not use that format, so the table is filled from the game only). LGPL-3.0-or-later, see lib.rs.
use super::chunk::{Chunk, HEIGHT};
use super::hell::ChunkGeneratorHell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

/// What a ray or a search makes of a chunk the table does not hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheMiss {
    /// Generate it from the seed, and keep it.
    Generate,
    /// Treat it as all air.
    Air,
    /// Treat it as all solid.
    Solid,
}

/// A chunk in the table, where it is, and whether it came from the game or was made up.
#[derive(Clone)]
pub struct Entry {
    pub chunk: Arc<Chunk>,
    pub x: i32,
    pub z: i32,
    /// true for a chunk the game gave; false for one generated from the seed or assumed to be air
    pub from_caller: bool,
}

/// The table's key for chunk (x, z).
pub(crate) fn key(x: i32, z: i32) -> i64 {
    ((i64::from(x) << 32) | i64::from(z as u32)).wrapping_mul(0x9E3779B97F4A7C15u64 as i64)
}

pub struct NetherPathfinder {
    chunks: RwLock<HashMap<i64, Entry>>,
    cancel_flag: AtomicBool,
    generator: ChunkGeneratorHell,
    air: Arc<Chunk>,
    solid: Arc<Chunk>,
    seed: i64,
    pub(crate) max_height: i32,
}

impl NetherPathfinder {
    /// `seed` is the world's, for generating terrain where no chunk is known; `max_height` is the height the search and rays stay under, 1 to 384.
    pub fn new(seed: i64, max_height: i32) -> NetherPathfinder {
        assert!(max_height > 0 && max_height <= HEIGHT as i32, "Invalid max height (must be between 0 and 384)");
        NetherPathfinder {
            chunks: RwLock::new(HashMap::new()),
            cancel_flag: AtomicBool::new(false),
            generator: ChunkGeneratorHell::from_seed(seed),
            air: Chunk::air(),
            solid: Chunk::solid(),
            seed,
            max_height,
        }
    }

    pub fn seed(&self) -> i64 {
        self.seed
    }

    pub fn max_height(&self) -> i32 {
        self.max_height
    }

    /// Forgets every chunk.
    pub fn clear(&self) {
        self.cancel();
        self.chunks.write().unwrap().clear();
    }

    /// Puts a chunk the game gave at (x, z), replacing any chunk there.
    pub fn insert_chunk(&self, x: i32, z: i32, chunk: Chunk) {
        self.chunks.write().unwrap().insert(key(x, z), Entry { chunk: Arc::new(chunk), x, z, from_caller: true });
    }

    /// Replaces the chunk at (cx, cz), which the game gave, with a changed copy of it (`queueBlockUpdate`). Nothing happens if there is none.
    pub fn update_chunk(&self, cx: i32, cz: i32, change: impl FnOnce(&mut Chunk)) {
        let mut table = self.chunks.write().unwrap();
        if let Some(e) = table.get_mut(&key(cx, cz)) {
            change(Arc::make_mut(&mut e.chunk));
        }
    }

    /// The chunk at (x, z), or the shared all-solid or all-air chunk if there is none.
    pub fn chunk_or_default(&self, x: i32, z: i32, solid: bool) -> Arc<Chunk> {
        match self.chunks.read().unwrap().get(&key(x, z)) {
            Some(e) => e.chunk.clone(),
            None => self.default_chunk(solid),
        }
    }

    pub fn chunk(&self, x: i32, z: i32) -> Option<Arc<Chunk>> {
        self.chunks.read().unwrap().get(&key(x, z)).map(|e| e.chunk.clone())
    }

    pub fn has_chunk_from_caller(&self, x: i32, z: i32) -> bool {
        self.chunks.read().unwrap().get(&key(x, z)).is_some_and(|e| e.from_caller)
    }

    pub fn has_chunk(&self, x: i32, z: i32) -> bool {
        self.chunks.read().unwrap().contains_key(&key(x, z))
    }

    fn default_chunk(&self, solid: bool) -> Arc<Chunk> {
        if solid {
            self.solid.clone()
        } else {
            self.air.clone()
        }
    }

    /// Forgets every chunk more than `max_distance_blocks` (in whole chunks) from (chunk_x, chunk_z).
    pub fn cull_far_chunks(&self, chunk_x: i32, chunk_z: i32, max_distance_blocks: i32) {
        let dist_chunks = i64::from(max_distance_blocks / 16);
        let dist_sq = dist_chunks * dist_chunks;
        self.chunks.write().unwrap().retain(|_, e| {
            let dx = i64::from(e.x) - i64::from(chunk_x);
            let dz = i64::from(e.z) - i64::from(chunk_z);
            dx * dx + dz * dz <= dist_sq
        });
    }

    /// How many chunks the table holds.
    pub fn chunk_count(&self) -> usize {
        self.chunks.read().unwrap().len()
    }

    /// Asks a running search to stop. Returns whether it had already been asked.
    pub fn cancel(&self) -> bool {
        self.cancel_flag.swap(true, Ordering::SeqCst)
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancel_flag.load(Ordering::SeqCst)
    }

    pub(crate) fn clear_cancelled(&self) -> bool {
        self.cancel_flag.swap(false, Ordering::SeqCst)
    }

    /// The entry at (cx, cz), or an all-air one that is not from the game.
    pub(crate) fn chunk_or_air(&self, cx: i32, cz: i32) -> Entry {
        match self.chunks.read().unwrap().get(&key(cx, cz)) {
            Some(e) => e.clone(),
            None => Entry { chunk: self.air.clone(), x: 0, z: 0, from_caller: false },
        }
    }

    /// The chunk at (cx, cz) when it is from the game, otherwise the shared all-solid or all-air chunk.
    pub(crate) fn real_chunk_or_default(&self, cx: i32, cz: i32, solid: bool) -> Arc<Chunk> {
        match self.chunks.read().unwrap().get(&key(cx, cz)) {
            Some(e) if e.from_caller => e.chunk.clone(),
            _ => self.default_chunk(solid),
        }
    }

    /// The chunk at (cx, cz), generated from the seed and inserted if there is none.
    pub(crate) fn get_or_gen_chunk(&self, cx: i32, cz: i32) -> Arc<Chunk> {
        if let Some(e) = self.chunks.read().unwrap().get(&key(cx, cz)) {
            return e.chunk.clone();
        }
        let chunk = Arc::new(self.generator.generate_chunk(cx, cz));
        let mut table = self.chunks.write().unwrap();
        // someone else may have put one here while this was generating
        table.entry(key(cx, cz)).or_insert(Entry { chunk, x: cx, z: cz, from_caller: false }).chunk.clone()
    }

    pub(crate) fn real_chunk_from_cache_or_fake(&self, cx: i32, cz: i32, miss: CacheMiss) -> Arc<Chunk> {
        match miss {
            CacheMiss::Generate => self.get_or_gen_chunk(cx, cz),
            m => self.real_chunk_or_default(cx, cz, m == CacheMiss::Solid),
        }
    }
}
