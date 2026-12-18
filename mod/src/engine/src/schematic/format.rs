// Ported from cabaletta/baritone at 1b8e87c: src/main/java/baritone/utils/schematic/format/DefaultSchematicFormats.java and format/defaults/{MCEditSchematic,
// SpongeSchematic,LitematicaSchematic}.java, SchematicSystem.java (the lookup by extension). LGPL-3.0-or-later, see lib.rs.
//
// Upstream reads the game's `CompoundTag` and block registry. Here the bytes are read by `nbt.rs` and the blocks are looked up in the [`BlockIndex`].
use super::nbt::{read_root, Tag};
use super::{CompositeSchematic, ISchematic, StaticSchematic};
use crate::blockmeta::BlockIndex;
use crate::cache::gzip;
use std::sync::Arc;

/// `SchematicSystem.getFileExtensions`.
pub const EXTENSIONS: [&str; 3] = ["schematic", "schem", "litematic"];

/// The largest unpacked file read (a schematic of 50 million cells is more than a world can show).
const LIMIT: usize = 1 << 29;

/// A state from a palette entry: the block by name (air when the registry has none) with the properties that block has, as the three
/// `getBlockState` / `deserialize` methods do.
fn palette_state(index: &BlockIndex, name: &str, props: &[(String, String)]) -> usize {
    let air = index.default_state("air").unwrap_or(0);
    let Some(block) = index.block_name(name) else {
        return air;
    };
    let mut sorted = props.to_vec();
    sorted.sort();
    index.state_with(&block, &sorted).unwrap_or(air)
}

/// `SpongeSchematic.SerializedBlockState.getFromString`: `name[prop=value,...]`.
fn parse_serialized(s: &str) -> Result<(String, Vec<(String, String)>), String> {
    let (name, rest) = match s.find('[') {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    };
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == ':') {
        return Err("Unable to parse palette tag".to_string());
    }
    let mut props = vec![];
    if let Some(rest) = rest {
        let body = rest.strip_suffix(']').ok_or("Unable to parse palette tag")?;
        for p in body.split(',') {
            let (k, v) = p.split_once('=').ok_or("Unable to parse palette tag")?;
            props.push((k.to_string(), v.to_string()));
        }
    }
    Ok((name.to_string(), props))
}

fn check_size(x: i32, y: i32, z: i32) -> Result<(), String> {
    if x < 0 || y < 0 || z < 0 || i64::from(x) * i64::from(y) * i64::from(z) > 50_000_000 {
        return Err(format!("A schematic of {x} x {y} x {z} is too big to build."));
    }
    Ok(())
}

/// `SpongeSchematic.<init>`. Versions 1 and 2 are upstream's; version 3 (WorldEdit's newer one, the data under `Schematic.Blocks`) is read too.
fn sponge(nbt: &Tag, index: &BlockIndex) -> Result<StaticSchematic, String> {
    let version = nbt.int("Version");
    let (body, palette_tag, data_tag) = match version {
        1 | 2 => (nbt, nbt.get("Palette"), nbt.get("BlockData")),
        3 => {
            let body = nbt.get("Schematic").unwrap_or(nbt);
            let blocks = body.get("Blocks");
            (body, blocks.and_then(|b| b.get("Palette")), blocks.and_then(|b| b.get("Data")))
        }
        _ => return Err("Unsupported Version of a Sponge Schematic".to_string()),
    };
    let (x, y, z) = (body.int("Width"), body.int("Height"), body.int("Length"));
    check_size(x, y, z)?;
    let mut palette: std::collections::HashMap<i32, usize> = std::collections::HashMap::new();
    if let Some(Tag::Compound(entries)) = palette_tag {
        for (key, value) in entries {
            let id = match value {
                Tag::Int(v) => *v,
                Tag::Short(v) => i32::from(*v),
                Tag::Byte(v) => i32::from(*v),
                _ => 0,
            };
            let (name, props) = parse_serialized(key)?;
            palette.insert(id, palette_state(index, &name, &props));
        }
    }
    // BlockData is stored as an NBT byte[], but what it holds is a varint[]
    let raw = match data_tag {
        Some(Tag::ByteArray(b)) => b.as_slice(),
        _ => &[],
    };
    let total = (x as usize) * (y as usize) * (z as usize);
    let mut states = Vec::with_capacity(total);
    let mut at = 0usize;
    for i in 0..total {
        if at >= raw.len() {
            return Err("No remaining bytes in BlockData for complete schematic".to_string());
        }
        let (mut value, mut shift) = (0i32, 0u32);
        loop {
            let b = *raw.get(at).ok_or("No remaining bytes in BlockData for complete schematic")?;
            at += 1;
            value |= i32::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                break;
            }
            shift += 7;
            if shift > 28 {
                return Err("A varint in BlockData is too long".to_string());
            }
        }
        states.push(*palette.get(&value).ok_or_else(|| format!("Invalid Palette Index {i}"))?);
    }
    Ok(StaticSchematic::new(x, y, z, states))
}

/// `LitematicaSchematic.LitematicaBitArray.getAt`.
fn bit_at(longs: &[i64], bits: usize, index: u64) -> usize {
    let start = index * bits as u64;
    let a = (start >> 6) as usize;
    let b = (((index + 1) * bits as u64 - 1) >> 6) as usize;
    let off = (start & 63) as u32;
    let mask = (1u64 << bits) - 1;
    let get = |i: usize| longs.get(i).copied().unwrap_or(0) as u64;
    if a == b {
        ((get(a) >> off) & mask) as usize
    } else {
        (((get(a) >> off) | (get(b) << (64 - off))) & mask) as usize
    }
}

/// `LitematicaSchematic.getMinOfSubregion`: `min(a, a + b + 1)` for the position and size on one axis.
fn min_of_subregion(sub: &Tag, axis: &str) -> i32 {
    let a = sub.get("Position").map_or(0, |p| p.int(axis));
    let b = sub.get("Size").map_or(0, |p| p.int(axis));
    a.min(a + b + 1)
}

/// `LitematicaSchematic.fillInSchematic`: every region becomes a `StaticSchematic` put in a `CompositeSchematic` at its offset from the lowest corner.
fn litematica(nbt: &Tag, index: &BlockIndex) -> Result<CompositeSchematic, String> {
    let version = nbt.int("Version");
    match version {
        4..=6 => return Err("This litematic Version is too old.".to_string()),
        7 => {}
        _ => return Err("Unsuported Version of a Litematica Schematic".to_string()),
    }
    let regions: Vec<&Tag> = match nbt.get("Regions") {
        Some(Tag::Compound(m)) => m.values().collect(),
        _ => vec![],
    };
    let min = |axis: &str| regions.iter().map(|r| min_of_subregion(r, axis)).min().unwrap_or(i32::MAX);
    let (mx, my, mz) = (min("x"), min("y"), min("z"));
    let mut out = CompositeSchematic::new(0, 0, 0);
    let mut total_cells: i64 = 0;
    for sub in regions {
        let palette: Vec<usize> = match sub.get("BlockStatePalette") {
            Some(Tag::List(l)) => l
                .iter()
                .map(|t| {
                    let props: Vec<(String, String)> = match t.get("Properties") {
                        Some(Tag::Compound(m)) => m.iter().map(|(k, v)| (k.clone(), if let Tag::String(s) = v { s.clone() } else { String::new() })).collect(),
                        _ => vec![],
                    };
                    palette_state(index, &t.string("Name"), &props)
                })
                .collect(),
            _ => vec![],
        };
        let bits = (((palette.len().max(1) as f64).log2().ceil()) as usize).max(2);
        let longs: &[i64] = match sub.get("BlockStates") {
            Some(Tag::LongArray(v)) => v,
            _ => &[],
        };
        let size = sub.get("Size").ok_or("A litematic region has no Size")?;
        // a region's Size may be negative (the region grows the other way): its absolute value, without overflowing on i32::MIN
        let (sx, sy, sz) = (size.int("x").unsigned_abs(), size.int("y").unsigned_abs(), size.int("z").unsigned_abs());
        let (sx, sy, sz) = (i32::try_from(sx).unwrap_or(i32::MAX), i32::try_from(sy).unwrap_or(i32::MAX), i32::try_from(sz).unwrap_or(i32::MAX));
        check_size(sx, sy, sz)?;
        let cells = i64::from(sx) * i64::from(sy) * i64::from(sz);
        total_cells += cells;
        if total_cells > 50_000_000 {
            return Err("The regions of this litematic are too big to build.".to_string());
        }
        if (longs.len() as i64).saturating_mul(64) < cells * bits as i64 {
            return Err("A litematic region has less block data than its Size needs".to_string());
        }
        let mut states = Vec::with_capacity(cells as usize);
        for i in 0..cells as u64 {
            let v = bit_at(longs, bits, i);
            states.push(*palette.get(v).ok_or("A litematic region names a block the palette does not have")?);
        }
        out.put(Arc::new(StaticSchematic::new(sx, sy, sz, states)), min_of_subregion(sub, "x") - mx, min_of_subregion(sub, "y") - my, min_of_subregion(sub, "z") - mz);
    }
    Ok(out)
}

/// The legacy block ids of a 1.12 world, by name (default state: the data values are not read, as upstream's are commented out).
const LEGACY: [&str; 256] = [
    "air",
    "stone",
    "grass_block",
    "dirt",
    "cobblestone",
    "oak_planks",
    "oak_sapling",
    "bedrock",
    "water",
    "water",
    "lava",
    "lava",
    "sand",
    "gravel",
    "gold_ore",
    "iron_ore",
    "coal_ore",
    "oak_log",
    "oak_leaves",
    "sponge",
    "glass",
    "lapis_ore",
    "lapis_block",
    "dispenser",
    "sandstone",
    "note_block",
    "red_bed",
    "powered_rail",
    "detector_rail",
    "sticky_piston",
    "cobweb",
    "short_grass",
    "dead_bush",
    "piston",
    "piston_head",
    "white_wool",
    "moving_piston",
    "dandelion",
    "poppy",
    "brown_mushroom",
    "red_mushroom",
    "gold_block",
    "iron_block",
    "smooth_stone_slab",
    "smooth_stone_slab",
    "bricks",
    "tnt",
    "bookshelf",
    "mossy_cobblestone",
    "obsidian",
    "torch",
    "fire",
    "spawner",
    "oak_stairs",
    "chest",
    "redstone_wire",
    "diamond_ore",
    "diamond_block",
    "crafting_table",
    "wheat",
    "farmland",
    "furnace",
    "furnace",
    "oak_sign",
    "oak_door",
    "ladder",
    "rail",
    "cobblestone_stairs",
    "oak_wall_sign",
    "lever",
    "stone_pressure_plate",
    "iron_door",
    "oak_pressure_plate",
    "redstone_ore",
    "redstone_ore",
    "redstone_torch",
    "redstone_torch",
    "stone_button",
    "snow",
    "ice",
    "snow_block",
    "cactus",
    "clay",
    "sugar_cane",
    "jukebox",
    "oak_fence",
    "pumpkin",
    "netherrack",
    "soul_sand",
    "glowstone",
    "nether_portal",
    "jack_o_lantern",
    "cake",
    "repeater",
    "repeater",
    "white_stained_glass",
    "oak_trapdoor",
    "infested_stone",
    "stone_bricks",
    "brown_mushroom_block",
    "red_mushroom_block",
    "iron_bars",
    "glass_pane",
    "melon",
    "pumpkin_stem",
    "melon_stem",
    "vine",
    "oak_fence_gate",
    "brick_stairs",
    "stone_brick_stairs",
    "mycelium",
    "lily_pad",
    "nether_bricks",
    "nether_brick_fence",
    "nether_brick_stairs",
    "nether_wart",
    "enchanting_table",
    "brewing_stand",
    "cauldron",
    "end_portal",
    "end_portal_frame",
    "end_stone",
    "dragon_egg",
    "redstone_lamp",
    "redstone_lamp",
    "oak_slab",
    "oak_slab",
    "cocoa",
    "sandstone_stairs",
    "emerald_ore",
    "ender_chest",
    "tripwire_hook",
    "tripwire",
    "emerald_block",
    "spruce_stairs",
    "birch_stairs",
    "jungle_stairs",
    "command_block",
    "beacon",
    "cobblestone_wall",
    "flower_pot",
    "carrots",
    "potatoes",
    "oak_button",
    "skeleton_skull",
    "anvil",
    "trapped_chest",
    "light_weighted_pressure_plate",
    "heavy_weighted_pressure_plate",
    "comparator",
    "comparator",
    "daylight_detector",
    "redstone_block",
    "nether_quartz_ore",
    "hopper",
    "quartz_block",
    "quartz_stairs",
    "activator_rail",
    "dropper",
    "white_terracotta",
    "white_stained_glass_pane",
    "acacia_leaves",
    "acacia_log",
    "acacia_stairs",
    "dark_oak_stairs",
    "slime_block",
    "barrier",
    "iron_trapdoor",
    "prismarine",
    "sea_lantern",
    "hay_block",
    "white_carpet",
    "terracotta",
    "coal_block",
    "packed_ice",
    "sunflower",
    "white_banner",
    "white_wall_banner",
    "daylight_detector",
    "red_sandstone",
    "red_sandstone_stairs",
    "red_sandstone_slab",
    "red_sandstone_slab",
    "spruce_fence_gate",
    "birch_fence_gate",
    "jungle_fence_gate",
    "dark_oak_fence_gate",
    "acacia_fence_gate",
    "spruce_fence",
    "birch_fence",
    "jungle_fence",
    "dark_oak_fence",
    "acacia_fence",
    "spruce_door",
    "birch_door",
    "jungle_door",
    "acacia_door",
    "dark_oak_door",
    "end_rod",
    "chorus_plant",
    "chorus_flower",
    "purpur_block",
    "purpur_pillar",
    "purpur_stairs",
    "purpur_slab",
    "purpur_slab",
    "end_stone_bricks",
    "beetroots",
    "dirt_path",
    "end_gateway",
    "repeating_command_block",
    "chain_command_block",
    "frosted_ice",
    "magma_block",
    "nether_wart_block",
    "red_nether_bricks",
    "bone_block",
    "structure_void",
    "observer",
    "white_shulker_box",
    "orange_shulker_box",
    "magenta_shulker_box",
    "light_blue_shulker_box",
    "yellow_shulker_box",
    "lime_shulker_box",
    "pink_shulker_box",
    "gray_shulker_box",
    "light_gray_shulker_box",
    "cyan_shulker_box",
    "purple_shulker_box",
    "blue_shulker_box",
    "brown_shulker_box",
    "green_shulker_box",
    "red_shulker_box",
    "black_shulker_box",
    "white_glazed_terracotta",
    "orange_glazed_terracotta",
    "magenta_glazed_terracotta",
    "light_blue_glazed_terracotta",
    "yellow_glazed_terracotta",
    "lime_glazed_terracotta",
    "pink_glazed_terracotta",
    "gray_glazed_terracotta",
    "light_gray_glazed_terracotta",
    "cyan_glazed_terracotta",
    "purple_glazed_terracotta",
    "blue_glazed_terracotta",
    "brown_glazed_terracotta",
    "green_glazed_terracotta",
    "red_glazed_terracotta",
    "black_glazed_terracotta",
    "white_concrete",
    "white_concrete_powder",
    "air",
    "air",
    "structure_block",
];

/// `MCEditSchematic.<init>`: a byte a block (and the high nibbles of `AddBlocks`), each the default state of the block of that legacy id. The id table is
/// the 1.12 one for the ids up to 255; an id above that, or one the game does not have, is air.
fn mcedit(nbt: &Tag, index: &BlockIndex) -> Result<StaticSchematic, String> {
    let kind = nbt.string("Materials");
    if kind != "Alpha" {
        return Err(format!("bad schematic {kind}"));
    }
    let (x, y, z) = (nbt.int("Width"), nbt.int("Height"), nbt.int("Length"));
    check_size(x, y, z)?;
    let blocks: &[u8] = match nbt.get("Blocks") {
        Some(Tag::ByteArray(b)) => b,
        _ => &[],
    };
    let add: Option<&Vec<u8>> = match nbt.get("AddBlocks") {
        Some(Tag::ByteArray(b)) => Some(b),
        _ => None,
    };
    let total = (x as usize) * (y as usize) * (z as usize);
    let air = index.default_state("air").unwrap_or(0);
    let mut states = Vec::with_capacity(total);
    for i in 0..total {
        let mut id = usize::from(*blocks.get(i).ok_or("The schematic has fewer Blocks than its size")?);
        if let Some(add) = add {
            // the nibbles are paired high first, as upstream unpacks them
            let byte = add.get(i / 2).copied().unwrap_or(0);
            let nibble = if i % 2 == 0 { (byte >> 4) & 0xf } else { byte & 0xf };
            id |= usize::from(nibble) << 8;
        }
        let state = LEGACY.get(id).and_then(|n| index.block_name(n)).and_then(|b| index.default_state(&b)).unwrap_or(air);
        states.push(state);
    }
    Ok(StaticSchematic::new(x, y, z, states))
}

/// `SchematicSystem.getByFile` and the format's `parse`: the extension picks the format. `bytes` is the gzip file, or plain NBT.
pub fn parse(extension: &str, bytes: &[u8], index: &BlockIndex) -> Result<Arc<dyn ISchematic>, String> {
    let ext = extension.to_ascii_lowercase();
    if !EXTENSIONS.contains(&ext.as_str()) {
        return Err(format!("I do not know the .{ext} format. .schematic, .schem and .litematic are read."));
    }
    let raw = if bytes.starts_with(&[0x1f, 0x8b]) { gzip::decompress(bytes, LIMIT)? } else { bytes.to_vec() };
    let nbt = read_root(&raw)?;
    Ok(match ext.as_str() {
        "schematic" => Arc::new(mcedit(&nbt, index)?),
        "schem" => Arc::new(sponge(&nbt, index)?),
        _ => Arc::new(litematica(&nbt, index)?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blockmeta::test_index;
    use std::collections::BTreeMap;

    fn comp(items: Vec<(&str, Tag)>) -> Tag {
        Tag::Compound(items.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<BTreeMap<_, _>>())
    }

    fn s(v: &str) -> Tag {
        Tag::String(v.to_string())
    }

    fn idx() -> BlockIndex {
        let i = test_index();
        let mut d = std::collections::HashMap::new();
        for b in ["air", "stone", "diamond_ore", "oak_log", "chest", "furnace"] {
            d.insert(b.to_string(), i.states_of(b).unwrap()[0]);
        }
        i.with_defaults(d)
    }

    #[test]
    fn a_sponge_schematic_reads_its_palette_and_varints() {
        let nbt = comp(vec![("Version", Tag::Int(2)), ("Width", Tag::Short(2)), ("Height", Tag::Short(1)), ("Length", Tag::Short(2)), ("Palette", comp(vec![("minecraft:air", Tag::Int(0)), ("minecraft:stone", Tag::Int(1)), ("minecraft:oak_log[axis=z]", Tag::Int(200))])), ("BlockData", Tag::ByteArray(vec![1, 0, 0xc8, 0x01, 1]))]);
        let i = idx();
        let sch = sponge(&nbt, &i).unwrap();
        assert_eq!((sch.width_x(), sch.height_y(), sch.length_z()), (2, 1, 2));
        let stone = i.default_state("stone").unwrap();
        let log_z = i.state_with("oak_log", &[("axis".into(), "z".into())]).unwrap();
        // x runs fastest, then z
        assert_eq!(sch.get_direct(0, 0, 0), stone);
        assert_eq!(sch.get_direct(1, 0, 0), 0);
        assert_eq!(sch.get_direct(0, 0, 1), log_z);
        assert_eq!(sch.get_direct(1, 0, 1), stone);
    }

    #[test]
    fn a_sponge_schematic_with_too_little_data_or_a_bad_index_is_refused() {
        let base = |data: Vec<u8>| comp(vec![("Version", Tag::Int(2)), ("Width", Tag::Int(2)), ("Height", Tag::Int(1)), ("Length", Tag::Int(1)), ("Palette", comp(vec![("minecraft:stone", Tag::Int(0))])), ("BlockData", Tag::ByteArray(data))]);
        assert!(sponge(&base(vec![0]), &idx()).is_err());
        assert!(sponge(&base(vec![0, 5]), &idx()).unwrap_err().contains("Invalid Palette Index"));
        assert!(sponge(&comp(vec![("Version", Tag::Int(9))]), &idx()).is_err());
    }

    #[test]
    fn a_litematic_region_is_unpacked_from_its_bits() {
        let palette = Tag::List(vec![comp(vec![("Name", s("minecraft:air"))]), comp(vec![("Name", s("minecraft:stone"))]), comp(vec![("Name", s("minecraft:diamond_ore"))])]);
        // 3 entries need 2 bits; the 8 cells of a 2x2x2 region: 1,2,0,1,2,2,0,1
        let cells = [1u64, 2, 0, 1, 2, 2, 0, 1];
        let mut word = 0u64;
        for (n, c) in cells.iter().enumerate() {
            word |= c << (n * 2);
        }
        let region = comp(vec![("Position", comp(vec![("x", Tag::Int(10)), ("y", Tag::Int(0)), ("z", Tag::Int(0))])), ("Size", comp(vec![("x", Tag::Int(2)), ("y", Tag::Int(2)), ("z", Tag::Int(2))])), ("BlockStatePalette", palette), ("BlockStates", Tag::LongArray(vec![word as i64]))]);
        let nbt = comp(vec![("Version", Tag::Int(7)), ("Regions", comp(vec![("a", region)]))]);
        let i = idx();
        let sch = litematica(&nbt, &i).unwrap();
        assert_eq!((sch.width_x(), sch.height_y(), sch.length_z()), (2, 2, 2));
        let stone = i.default_state("stone").unwrap();
        let ore = i.default_state("diamond_ore").unwrap();
        assert_eq!(sch.desired_state(0, 0, 0, 0, &[]), stone);
        assert_eq!(sch.desired_state(1, 0, 0, 0, &[]), ore);
        assert_eq!(sch.desired_state(0, 0, 1, 0, &[]), 0);
        assert_eq!(sch.desired_state(1, 1, 1, 0, &[]), stone);
        assert!(litematica(&comp(vec![("Version", Tag::Int(6))]), &i).is_err());
    }

    #[test]
    fn a_litematic_bit_array_crosses_a_word() {
        // 5 bits a cell: cell 12 starts at bit 60 and ends in the next long
        let value = 0b10110usize;
        let words = [(value as i64) << 60, (value >> 4) as i64];
        assert_eq!(bit_at(&words, 5, 12), value);
    }

    #[test]
    fn an_mcedit_schematic_maps_legacy_ids_and_add_blocks() {
        let nbt = comp(vec![("Materials", s("Alpha")), ("Width", Tag::Short(2)), ("Height", Tag::Short(1)), ("Length", Tag::Short(1)), ("Blocks", Tag::ByteArray(vec![1, 56]))]);
        let i = idx();
        let sch = mcedit(&nbt, &i).unwrap();
        assert_eq!(sch.get_direct(0, 0, 0), i.default_state("stone").unwrap());
        assert_eq!(sch.get_direct(1, 0, 0), i.default_state("diamond_ore").unwrap());
        assert!(mcedit(&comp(vec![("Materials", s("Classic"))]), &i).is_err());
    }

    #[test]
    fn a_whole_file_goes_through_gzip_and_the_extension() {
        let i = idx();
        assert!(parse("txt", &[], &i).is_err());
        assert!(parse("schem", &[1, 2, 3], &i).is_err());
    }
}
