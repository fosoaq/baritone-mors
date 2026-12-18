// Ported from cabaletta/baritone at 1b8e87c: src/api/java/baritone/api/schematic/ (ISchematic, AbstractSchematic, FillSchematic, WallsSchematic,
// ShellSchematic, ReplaceSchematic, MaskSchematic, SubstituteSchematic, CompositeSchematic, MirroredSchematic, RotatedSchematic) and
// src/main/java/baritone/utils/schematic/StaticSchematic.java. LGPL-3.0-or-later, see lib.rs.
//
// A block state is its id in the glue's state table; the facts about a block (its name, its properties) come from the [`BlockIndex`]. Upstream's
// schematics are plain objects the build search reads from its own thread, so these are `Send + Sync` and hold what they need behind `Arc`.
pub mod format;
pub mod mask;
pub mod nbt;
pub mod selection;
pub mod transform;

use crate::blockmeta::{BlockIndex, BlockOptionalMeta, BlockOptionalMetaLookup};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use transform::{Mirror, Turns};

/// A selection's `(min, max)` corners.
pub type SelectionBox = ((i32, i32, i32), (i32, i32, i32));

/// `ISchematic`: what a build wants the world to be, block by block, relative to its own corner.
pub trait ISchematic: Send + Sync {
    /// `ISchematic.widthX`.
    fn width_x(&self) -> i32;
    /// `ISchematic.heightY`.
    fn height_y(&self) -> i32;
    /// `ISchematic.lengthZ`.
    fn length_z(&self) -> i32;
    /// `ISchematic.inSchematic`: the position is inside the box, unless a schematic says otherwise.
    fn in_schematic(&self, x: i32, y: i32, z: i32, _current: usize) -> bool {
        x >= 0 && x < self.width_x() && y >= 0 && y < self.height_y() && z >= 0 && z < self.length_z()
    }
    /// `ISchematic.desiredState`: the state wanted at the position, given the one there now and the states the inventory could place.
    fn desired_state(&self, x: i32, y: i32, z: i32, current: usize, approx_placeable: &[usize]) -> usize;
    /// `IStaticSchematic.getColumn`: the states of one column from the bottom up. `None` for a schematic that is not a static one.
    fn column(&self, _x: i32, _z: i32) -> Option<Vec<usize>> {
        None
    }
    /// `ISchematic.reset`.
    fn reset(&self) {}
}

/// `FillSchematic`: the whole box is one block.
pub struct FillSchematic {
    x: i32,
    y: i32,
    z: i32,
    bom: BlockOptionalMeta,
}

impl FillSchematic {
    /// `FillSchematic.<init>(int,int,int,BlockOptionalMeta)`.
    pub fn new(x: i32, y: i32, z: i32, bom: BlockOptionalMeta) -> FillSchematic {
        FillSchematic { x, y, z, bom }
    }

    /// `FillSchematic.<init>(int,int,int,BlockState)`: the block of the state, in any of its states.
    pub fn of_block(x: i32, y: i32, z: i32, block: &str, index: &BlockIndex) -> Result<FillSchematic, String> {
        Ok(FillSchematic::new(x, y, z, BlockOptionalMeta::from_block(block, index)?))
    }

    /// `FillSchematic.getBom`.
    pub fn bom(&self) -> &BlockOptionalMeta {
        &self.bom
    }
}

impl ISchematic for FillSchematic {
    fn width_x(&self) -> i32 {
        self.x
    }
    fn height_y(&self) -> i32 {
        self.y
    }
    fn length_z(&self) -> i32 {
        self.z
    }
    fn desired_state(&self, _x: i32, _y: i32, _z: i32, current: usize, approx_placeable: &[usize]) -> usize {
        if self.bom.matches_state(current) {
            return current;
        }
        for &placeable in approx_placeable {
            if self.bom.matches_state(placeable) {
                return placeable;
            }
        }
        // upstream's `getAnyBlockState` is never null for a block that exists
        self.bom.any_block_state().unwrap_or(current)
    }
}

/// What a `MaskSchematic` asks of each position.
pub enum MaskKind {
    /// `WallsSchematic`: the four sides.
    Walls,
    /// `ShellSchematic`: all six sides.
    Shell,
    /// `ReplaceSchematic`: only where the block now there is in the filter. The answer for a position is kept until `reset`.
    Replace { filter: BlockOptionalMetaLookup, cache: Mutex<Vec<Option<bool>>> },
    /// `MaskSchematic.create(schematic, Mask)`.
    Mask(mask::StaticMask),
    /// `MapArtSchematic`: from the lowest non-air block of a column up. `height_map[x * length + z]`; `i32::MAX` for a column with no block.
    MapArt { height_map: Vec<i32>, length: i32 },
    /// `SelectionSchematic`: the selections as `(min, max)` corners relative to the schematic's origin.
    Selections(Vec<SelectionBox>),
}

/// `MaskSchematic`: another schematic, on the positions a mask lets through.
pub struct MaskSchematic {
    schematic: Arc<dyn ISchematic>,
    kind: MaskKind,
}

impl MaskSchematic {
    /// `MaskSchematic.create`.
    pub fn create(schematic: Arc<dyn ISchematic>, mask: mask::StaticMask) -> MaskSchematic {
        MaskSchematic { schematic, kind: MaskKind::Mask(mask) }
    }

    /// `BuilderProcess.applyMapArtAndSelection`: the build command wraps the schematic with this when `mapArtMode` is on (and with `selections` for `buildOnlySelection`).
    /// `MapArtSchematic.<init>`, with `generateHeightMap`: `is_air` is `state.getBlock() instanceof AirBlock`. A schematic that is not a static one has no
    /// columns, so every position is in the mask (what a column with no block gets).
    pub fn map_art(schematic: Arc<dyn ISchematic>, is_air: &dyn Fn(usize) -> bool) -> MaskSchematic {
        let (w, l) = (schematic.width_x(), schematic.length_z());
        let mut height_map = vec![i32::MAX; (w.max(0) as usize) * (l.max(0) as usize)];
        for x in 0..w {
            for z in 0..l {
                let column = schematic.column(x, z).unwrap_or_default();
                // `lastIndexMatching`: the highest block that is not air
                if let Some(y) = column.iter().rposition(|&st| !is_air(st)) {
                    height_map[(x * l + z) as usize] = y as i32;
                }
            }
        }
        MaskSchematic { schematic, kind: MaskKind::MapArt { height_map, length: l } }
    }

    /// `SelectionSchematic.<init>`: each selection is shifted by the origin (west, down, north), so it is relative to the schematic.
    pub fn selections(schematic: Arc<dyn ISchematic>, origin: (i32, i32, i32), selections: &[selection::Selection]) -> MaskSchematic {
        let shifted = selections
            .iter()
            .map(|s| {
                let (a, b) = (s.min(), s.max());
                ((a.x - origin.0, a.y - origin.1, a.z - origin.2), (b.x - origin.0, b.y - origin.1, b.z - origin.2))
            })
            .collect();
        MaskSchematic { schematic, kind: MaskKind::Selections(shifted) }
    }

    /// `WallsSchematic.<init>`.
    pub fn walls(schematic: Arc<dyn ISchematic>) -> MaskSchematic {
        MaskSchematic { schematic, kind: MaskKind::Walls }
    }

    /// `ShellSchematic.<init>`.
    pub fn shell(schematic: Arc<dyn ISchematic>) -> MaskSchematic {
        MaskSchematic { schematic, kind: MaskKind::Shell }
    }

    /// `ReplaceSchematic.<init>`.
    pub fn replace(schematic: Arc<dyn ISchematic>, filter: BlockOptionalMetaLookup) -> MaskSchematic {
        let size = (schematic.width_x().max(0) as usize) * (schematic.height_y().max(0) as usize) * (schematic.length_z().max(0) as usize);
        MaskSchematic { schematic, kind: MaskKind::Replace { filter, cache: Mutex::new(vec![None; size]) } }
    }

    fn part_of_mask(&self, x: i32, y: i32, z: i32, current: usize) -> bool {
        let (w, h, l) = (self.width_x(), self.height_y(), self.length_z());
        match &self.kind {
            MaskKind::Walls => x == 0 || z == 0 || x == w - 1 || z == l - 1,
            MaskKind::Shell => x == 0 || y == 0 || z == 0 || x == w - 1 || y == h - 1 || z == l - 1,
            MaskKind::Replace { filter, cache } => {
                let at = ((x * h + y) * l + z) as usize;
                let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
                match cache.get(at).copied() {
                    Some(Some(v)) => v,
                    Some(None) => {
                        let v = filter.has(current);
                        cache[at] = Some(v);
                        v
                    }
                    // upstream's array would throw
                    None => false,
                }
            }
            MaskKind::Mask(m) => m.part_of_mask(x, y, z),
            MaskKind::MapArt { height_map, length } => height_map.get((x * length + z) as usize).is_some_and(|&top| y >= top),
            MaskKind::Selections(all) => all.iter().any(|(min, max)| x >= min.0 && y >= min.1 && z >= min.2 && x <= max.0 && y <= max.1 && z <= max.2),
        }
    }
}

impl ISchematic for MaskSchematic {
    fn width_x(&self) -> i32 {
        self.schematic.width_x()
    }
    fn height_y(&self) -> i32 {
        self.schematic.height_y()
    }
    fn length_z(&self) -> i32 {
        self.schematic.length_z()
    }
    fn in_schematic(&self, x: i32, y: i32, z: i32, current: usize) -> bool {
        self.schematic.in_schematic(x, y, z, current) && self.part_of_mask(x, y, z, current)
    }
    fn desired_state(&self, x: i32, y: i32, z: i32, current: usize, approx_placeable: &[usize]) -> usize {
        self.schematic.desired_state(x, y, z, current, approx_placeable)
    }
    fn reset(&self) {
        if let MaskKind::Replace { cache, .. } = &self.kind {
            cache.lock().unwrap_or_else(|e| e.into_inner()).iter_mut().for_each(|c| *c = None);
        }
    }
}

/// `SubstituteSchematic`: the blocks the build asks for are replaced by one of the blocks listed for them, preferring what is there or what can be placed.
pub struct SubstituteSchematic {
    schematic: Arc<dyn ISchematic>,
    /// `Map<Block, List<Block>>`, by block name as `StateEntry::block` writes it.
    substitutions: HashMap<String, Vec<String>>,
    index: Arc<BlockIndex>,
}

impl SubstituteSchematic {
    /// `SubstituteSchematic.<init>`.
    pub fn new(schematic: Arc<dyn ISchematic>, substitutions: HashMap<String, Vec<String>>, index: Arc<BlockIndex>) -> SubstituteSchematic {
        SubstituteSchematic { schematic, substitutions, index }
    }

    /// `SubstituteSchematic.withBlock`: the state of `block` with the properties `state` has that it has too.
    fn with_block(&self, state: usize, block: &str) -> usize {
        self.index.state_with(block, self.index.props_of(state)).unwrap_or(state)
    }
}

impl ISchematic for SubstituteSchematic {
    fn width_x(&self) -> i32 {
        self.schematic.width_x()
    }
    fn height_y(&self) -> i32 {
        self.schematic.height_y()
    }
    fn length_z(&self) -> i32 {
        self.schematic.length_z()
    }
    fn in_schematic(&self, x: i32, y: i32, z: i32, current: usize) -> bool {
        self.schematic.in_schematic(x, y, z, current)
    }
    fn desired_state(&self, x: i32, y: i32, z: i32, current: usize, approx_placeable: &[usize]) -> usize {
        let desired = self.schematic.desired_state(x, y, z, current, approx_placeable);
        let Some(desired_block) = self.index.block_of(desired) else {
            return desired;
        };
        let Some(substitutes) = self.substitutes_of(desired_block) else {
            return desired;
        };
        let current_block = self.index.block_of(current).unwrap_or("");
        // don't preserve air, it's almost always there and almost never wanted
        if substitutes.iter().any(|s| s == current_block) && !self.index.is_air(current) {
            return self.with_block(desired, current_block);
        }
        for substitute in substitutes {
            if matches!(substitute.as_str(), "air" | "cave_air" | "void_air") {
                // can always "place" air
                return if self.index.is_air(current) { current } else { self.index.default_state("air").unwrap_or(current) };
            }
            for &placeable in approx_placeable {
                if self.index.block_of(placeable) == Some(substitute.as_str()) {
                    return self.with_block(desired, substitute);
                }
            }
        }
        substitutes.first().and_then(|b| self.index.default_state(b)).unwrap_or(desired)
    }
    fn reset(&self) {
        self.schematic.reset();
    }
}

impl SubstituteSchematic {
    fn substitutes_of(&self, block: &str) -> Option<&Vec<String>> {
        self.substitutions.get(block).filter(|v| !v.is_empty())
    }
}

/// `CompositeSchematicEntry`.
struct Entry {
    schematic: Arc<dyn ISchematic>,
    x: i32,
    y: i32,
    z: i32,
}

/// `CompositeSchematic`: several schematics in one box, the first that has an opinion about a position deciding it.
pub struct CompositeSchematic {
    x: i32,
    y: i32,
    z: i32,
    entries: Vec<Entry>,
}

impl CompositeSchematic {
    /// `CompositeSchematic.<init>`.
    pub fn new(x: i32, y: i32, z: i32) -> CompositeSchematic {
        CompositeSchematic { x, y, z, entries: vec![] }
    }

    /// `CompositeSchematic.put`: the box grows to hold it.
    pub fn put(&mut self, extra: Arc<dyn ISchematic>, x: i32, y: i32, z: i32) {
        self.entries.push(Entry { schematic: extra, x, y, z });
        let e = self.entries.last().unwrap();
        self.x = self.x.max(e.x + e.schematic.width_x());
        self.y = self.y.max(e.y + e.schematic.height_y());
        self.z = self.z.max(e.z + e.schematic.length_z());
    }

    fn entry_at(&self, x: i32, y: i32, z: i32, current: usize) -> Option<&Entry> {
        self.entries.iter().find(|e| x >= e.x && y >= e.y && z >= e.z && e.schematic.in_schematic(x - e.x, y - e.y, z - e.z, current))
    }
}

impl ISchematic for CompositeSchematic {
    fn width_x(&self) -> i32 {
        self.x
    }
    fn height_y(&self) -> i32 {
        self.y
    }
    fn length_z(&self) -> i32 {
        self.z
    }
    fn in_schematic(&self, x: i32, y: i32, z: i32, current: usize) -> bool {
        self.entry_at(x, y, z, current).is_some()
    }
    fn desired_state(&self, x: i32, y: i32, z: i32, current: usize, approx_placeable: &[usize]) -> usize {
        match self.entry_at(x, y, z, current) {
            Some(e) => e.schematic.desired_state(x - e.x, y - e.y, z - e.z, current, approx_placeable),
            // upstream throws "couldn't find schematic for this position"
            None => current,
        }
    }
    fn reset(&self) {
        self.entries.iter().for_each(|e| e.schematic.reset());
    }
}

/// `MirroredSchematic`.
pub struct MirroredSchematic {
    schematic: Arc<dyn ISchematic>,
    mirror: Mirror,
    index: Arc<BlockIndex>,
}

impl MirroredSchematic {
    /// `MirroredSchematic.<init>`.
    pub fn new(schematic: Arc<dyn ISchematic>, mirror: Mirror, index: Arc<BlockIndex>) -> MirroredSchematic {
        MirroredSchematic { schematic, mirror, index }
    }

    fn mirror_x(&self, x: i32) -> i32 {
        if self.mirror == Mirror::FrontBack {
            self.width_x() - x - 1
        } else {
            x
        }
    }

    fn mirror_z(&self, z: i32) -> i32 {
        if self.mirror == Mirror::LeftRight {
            self.length_z() - z - 1
        } else {
            z
        }
    }
}

impl ISchematic for MirroredSchematic {
    fn width_x(&self) -> i32 {
        self.schematic.width_x()
    }
    fn height_y(&self) -> i32 {
        self.schematic.height_y()
    }
    fn length_z(&self) -> i32 {
        self.schematic.length_z()
    }
    fn in_schematic(&self, x: i32, y: i32, z: i32, current: usize) -> bool {
        self.schematic.in_schematic(self.mirror_x(x), y, self.mirror_z(z), transform::mirror(&self.index, current, self.mirror))
    }
    fn desired_state(&self, x: i32, y: i32, z: i32, current: usize, approx_placeable: &[usize]) -> usize {
        let placeable: Vec<usize> = approx_placeable.iter().map(|&s| transform::mirror(&self.index, s, self.mirror)).collect();
        let desired = self.schematic.desired_state(self.mirror_x(x), y, self.mirror_z(z), transform::mirror(&self.index, current, self.mirror), &placeable);
        transform::mirror(&self.index, desired, self.mirror)
    }
    fn reset(&self) {
        self.schematic.reset();
    }
}

/// `RotatedSchematic`.
pub struct RotatedSchematic {
    schematic: Arc<dyn ISchematic>,
    rotation: Turns,
    inverse: Turns,
    index: Arc<BlockIndex>,
}

impl RotatedSchematic {
    /// `RotatedSchematic.<init>`: the inverse is the rotation applied three times.
    pub fn new(schematic: Arc<dyn ISchematic>, rotation: Turns, index: Arc<BlockIndex>) -> RotatedSchematic {
        let rotation = rotation % 4;
        RotatedSchematic { schematic, rotation, inverse: (rotation * 3) % 4, index }
    }

    fn flips(&self) -> bool {
        self.rotation == 1 || self.rotation == 3
    }

    fn rotate_x(&self, x: i32, z: i32) -> i32 {
        match self.inverse {
            0 => x,
            1 => self.length_z() - z - 1,
            2 => self.width_x() - x - 1,
            _ => z,
        }
    }

    fn rotate_z(&self, x: i32, z: i32) -> i32 {
        match self.inverse {
            0 => z,
            1 => x,
            2 => self.length_z() - z - 1,
            _ => self.width_x() - x - 1,
        }
    }
}

impl ISchematic for RotatedSchematic {
    fn width_x(&self) -> i32 {
        if self.flips() {
            self.schematic.length_z()
        } else {
            self.schematic.width_x()
        }
    }
    fn height_y(&self) -> i32 {
        self.schematic.height_y()
    }
    fn length_z(&self) -> i32 {
        if self.flips() {
            self.schematic.width_x()
        } else {
            self.schematic.length_z()
        }
    }
    fn in_schematic(&self, x: i32, y: i32, z: i32, current: usize) -> bool {
        self.schematic.in_schematic(self.rotate_x(x, z), y, self.rotate_z(x, z), transform::rotate(&self.index, current, self.inverse))
    }
    fn desired_state(&self, x: i32, y: i32, z: i32, current: usize, approx_placeable: &[usize]) -> usize {
        let placeable: Vec<usize> = approx_placeable.iter().map(|&s| transform::rotate(&self.index, s, self.inverse)).collect();
        let desired = self.schematic.desired_state(self.rotate_x(x, z), y, self.rotate_z(x, z), transform::rotate(&self.index, current, self.inverse), &placeable);
        transform::rotate(&self.index, desired, self.rotation)
    }
    fn reset(&self) {
        self.schematic.reset();
    }
}

#[derive(Debug)]
/// `StaticSchematic`: every position's state, read from a file or copied from the world. Indexed `(y * length + z) * width + x`.
pub struct StaticSchematic {
    x: i32,
    y: i32,
    z: i32,
    states: Vec<usize>,
}

impl StaticSchematic {
    /// `StaticSchematic.<init>`: `states.len()` must be `x * y * z`.
    pub fn new(x: i32, y: i32, z: i32, states: Vec<usize>) -> StaticSchematic {
        assert_eq!(states.len(), (x.max(0) as usize) * (y.max(0) as usize) * (z.max(0) as usize), "a static schematic has one state a position");
        StaticSchematic { x, y, z, states }
    }

    fn at(&self, x: i32, y: i32, z: i32) -> usize {
        ((y * self.z + z) * self.x + x) as usize
    }

    /// `IStaticSchematic.getDirect`.
    pub fn get_direct(&self, x: i32, y: i32, z: i32) -> usize {
        self.states[self.at(x, y, z)]
    }

    /// `IStaticSchematic.getColumn`: the states from the bottom of the column up.
    pub fn get_column(&self, x: i32, z: i32) -> Vec<usize> {
        (0..self.y).map(|y| self.get_direct(x, y, z)).collect()
    }
}

impl ISchematic for StaticSchematic {
    fn width_x(&self) -> i32 {
        self.x
    }
    fn height_y(&self) -> i32 {
        self.y
    }
    fn length_z(&self) -> i32 {
        self.z
    }
    fn column(&self, x: i32, z: i32) -> Option<Vec<usize>> {
        Some(self.get_column(x, z))
    }
    fn desired_state(&self, x: i32, y: i32, z: i32, _current: usize, _approx_placeable: &[usize]) -> usize {
        self.get_direct(x, y, z)
    }
}

#[cfg(test)]
mod tests;
