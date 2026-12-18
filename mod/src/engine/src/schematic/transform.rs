// Written for this project from what `BlockState.rotate` and `BlockState.mirror` do in the game (`Block.rotate`/`mirror` and the overrides of
// `HorizontalDirectionalBlock`, `RotatedPillarBlock`, `PipeBlock`, `StairBlock`, `DoorBlock`, `BaseRailBlock`, `StandingSignBlock`, `WallBlock`).
// LGPL-3.0-or-later, see lib.rs.
//
// Upstream asks the game. The engine has no game, so the rules are written over the names of the properties, which is what those overrides read:
// a block turns when it has a property by that name and the values the override handles. A state that has no turned twin stays as it is.
use crate::blockmeta::BlockIndex;

/// net.minecraft.world.level.block.Rotation: how many clockwise quarter turns (0 none, 1 clockwise 90, 2 clockwise 180, 3 counterclockwise 90).
pub type Turns = usize;

/// `net.minecraft.world.level.block.Mirror`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mirror {
    None,
    /// Flips Z: north and south change places.
    LeftRight,
    /// Flips X: east and west change places.
    FrontBack,
}

const HORIZONTAL: [&str; 4] = ["north", "east", "south", "west"];

fn turn_direction(value: &str, turns: Turns) -> Option<&'static str> {
    let at = HORIZONTAL.iter().position(|d| *d == value)?;
    Some(HORIZONTAL[(at + turns) % 4])
}

/// `Rotation.rotate(Direction)`, for the horizontal ones; up and down stay.
fn rotate_facing(value: &str, turns: Turns) -> String {
    turn_direction(value, turns).map(str::to_string).unwrap_or_else(|| value.to_string())
}

/// Minecraft's Mirror.getRotation(Direction): a half turn for the axis the mirror flips, none otherwise.
fn mirror_turns(mirror: Mirror, facing: &str) -> Turns {
    match (mirror, facing) {
        (Mirror::LeftRight, "north" | "south") | (Mirror::FrontBack, "east" | "west") => 2,
        _ => 0,
    }
}

/// `RailShape` under a quarter-turn rotation.
fn rotate_rail(shape: &str, turns: Turns) -> String {
    let mut s = shape.to_string();
    for _ in 0..turns {
        s = match s.as_str() {
            "north_south" => "east_west",
            "east_west" => "north_south",
            "ascending_east" => "ascending_south",
            "ascending_south" => "ascending_west",
            "ascending_west" => "ascending_north",
            "ascending_north" => "ascending_east",
            "south_east" => "south_west",
            "south_west" => "north_west",
            "north_west" => "north_east",
            "north_east" => "south_east",
            other => other,
        }
        .to_string();
    }
    s
}

/// `RailShape` under a mirror.
fn mirror_rail(shape: &str, mirror: Mirror) -> String {
    match mirror {
        Mirror::None => shape,
        Mirror::LeftRight => match shape {
            "ascending_north" => "ascending_south",
            "ascending_south" => "ascending_north",
            "south_east" => "north_east",
            "north_east" => "south_east",
            "south_west" => "north_west",
            "north_west" => "south_west",
            other => other,
        },
        Mirror::FrontBack => match shape {
            "ascending_east" => "ascending_west",
            "ascending_west" => "ascending_east",
            "south_east" => "south_west",
            "south_west" => "south_east",
            "north_east" => "north_west",
            "north_west" => "north_east",
            other => other,
        },
    }
    .to_string()
}

/// `Mirror.mirror(int rotation, int rotations)`.
fn mirror_rotation(mirror: Mirror, rotation: i32, rotations: i32) -> i32 {
    let half = rotations / 2;
    let j = if rotation > half { rotation - rotations } else { rotation };
    match mirror {
        Mirror::FrontBack => (rotations - j).rem_euclid(rotations),
        Mirror::LeftRight => (half - j + rotations).rem_euclid(rotations),
        Mirror::None => rotation,
    }
}

fn is_stair_shape(v: &str) -> bool {
    matches!(v, "straight" | "inner_left" | "inner_right" | "outer_left" | "outer_right")
}

fn set(props: &mut [(String, String)], key: &str, value: String) {
    if let Some(slot) = props.iter_mut().find(|(k, _)| k == key) {
        slot.1 = value;
    }
}

fn get<'a>(props: &'a [(String, String)], key: &str) -> Option<&'a str> {
    props.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

fn has_sides(props: &[(String, String)]) -> bool {
    HORIZONTAL.iter().all(|d| get(props, d).is_some())
}

/// The state with these properties among the block's, or `id` when there is none.
fn find(index: &BlockIndex, id: usize, props: &[(String, String)]) -> usize {
    let Some(block) = index.block_of(id) else {
        return id;
    };
    index.states_of(block).and_then(|v| v.iter().copied().find(|&s| index.props_of(s) == props)).unwrap_or(id)
}

/// `BlockState.rotate(Rotation)`.
pub fn rotate(index: &BlockIndex, id: usize, turns: Turns) -> usize {
    let turns = turns % 4;
    if turns == 0 {
        return id;
    }
    let mut props = index.props_of(id).to_vec();
    if props.is_empty() {
        return id;
    }
    if let Some(f) = get(&props, "facing").map(str::to_string) {
        set(&mut props, "facing", rotate_facing(&f, turns));
    }
    if let Some(a) = get(&props, "axis").map(str::to_string) {
        // `RotatedPillarBlock.rotatePillar`: a quarter turn swaps x and z
        if turns % 2 == 1 {
            set(
                &mut props,
                "axis",
                match a.as_str() {
                    "x" => "z",
                    "z" => "x",
                    o => o,
                }
                .to_string(),
            );
        }
    }
    if let Some(r) = get(&props, "rotation").and_then(|v| v.parse::<i32>().ok()) {
        set(&mut props, "rotation", (r + turns as i32 * 4).rem_euclid(16).to_string());
    }
    if let Some(s) = get(&props, "shape").map(str::to_string) {
        if !is_stair_shape(&s) {
            set(&mut props, "shape", rotate_rail(&s, turns));
        }
    }
    if has_sides(&props) {
        // `PipeBlock.rotate`: the value at a side goes to the side a quarter turn on
        let old: Vec<String> = HORIZONTAL.iter().map(|d| get(&props, d).unwrap().to_string()).collect();
        for (i, d) in HORIZONTAL.iter().enumerate() {
            set(&mut props, d, old[(i + 4 - turns) % 4].clone());
        }
    }
    find(index, id, &props)
}

/// `BlockState.mirror(Mirror)`.
pub fn mirror(index: &BlockIndex, id: usize, mirror: Mirror) -> usize {
    if mirror == Mirror::None {
        return id;
    }
    let mut props = index.props_of(id).to_vec();
    if props.is_empty() {
        return id;
    }
    if let Some(f) = get(&props, "facing").map(str::to_string) {
        let shape = get(&props, "shape").map(str::to_string);
        let turns = mirror_turns(mirror, &f);
        match shape.as_deref() {
            // `StairBlock.mirror`: across the stair's own axis the corner turns over as well
            Some(s) if is_stair_shape(s) && turns == 2 => {
                set(
                    &mut props,
                    "shape",
                    match s {
                        "inner_left" => "inner_right",
                        "inner_right" => "inner_left",
                        "outer_left" => "outer_right",
                        "outer_right" => "outer_left",
                        o => o,
                    }
                    .to_string(),
                );
            }
            _ => {}
        }
        if let Some(hinge) = get(&props, "hinge").map(str::to_string) {
            // `DoorBlock.mirror`: rotates by the mirror's turn, then the hinge changes sides
            set(&mut props, "hinge", if hinge == "left" { "right" } else { "left" }.to_string());
        }
        set(&mut props, "facing", rotate_facing(&f, turns));
    }
    if let Some(r) = get(&props, "rotation").and_then(|v| v.parse::<i32>().ok()) {
        set(&mut props, "rotation", mirror_rotation(mirror, r, 16).to_string());
    }
    if let Some(s) = get(&props, "shape").map(str::to_string) {
        if !is_stair_shape(&s) {
            set(&mut props, "shape", mirror_rail(&s, mirror));
        }
    }
    if has_sides(&props) {
        let (a, b) = if mirror == Mirror::LeftRight { ("north", "south") } else { ("east", "west") };
        let (va, vb) = (get(&props, a).unwrap().to_string(), get(&props, b).unwrap().to_string());
        set(&mut props, a, vb);
        set(&mut props, b, va);
    }
    find(index, id, &props)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blockmeta::StateEntry;

    /// Every state of a block with one property over its values.
    fn all(block: &str, key: &str, values: &[&str]) -> Vec<(String, Vec<(String, String)>)> {
        values.iter().map(|v| (block.to_string(), vec![(key.to_string(), v.to_string())])).collect()
    }

    fn idx(states: Vec<(String, Vec<(String, String)>)>) -> BlockIndex {
        BlockIndex::new(states.into_iter().map(|(block, props)| StateEntry { block, props }).collect(), Default::default())
    }

    fn id(i: &BlockIndex, block: &str, props: &[(&str, &str)]) -> usize {
        let want: Vec<(String, String)> = props.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        i.states_of(block).unwrap().iter().copied().find(|&s| i.props_of(s) == want.as_slice()).unwrap()
    }

    #[test]
    fn facing_turns_clockwise_and_up_stays() {
        let i = idx(all("furnace", "facing", &["north", "east", "south", "west"]).into_iter().chain(all("piston", "facing", &["north", "up"])).collect());
        let north = id(&i, "furnace", &[("facing", "north")]);
        assert_eq!(i.prop_of(rotate(&i, north, 1), "facing"), Some("east"));
        assert_eq!(i.prop_of(rotate(&i, north, 2), "facing"), Some("south"));
        assert_eq!(i.prop_of(rotate(&i, north, 3), "facing"), Some("west"));
        assert_eq!(rotate(&i, north, 0), north);
        let up = id(&i, "piston", &[("facing", "up")]);
        assert_eq!(rotate(&i, up, 1), up);
    }

    #[test]
    fn a_log_changes_its_axis_on_a_quarter_turn_only() {
        let i = idx(all("oak_log", "axis", &["x", "y", "z"]));
        let x = id(&i, "oak_log", &[("axis", "x")]);
        assert_eq!(i.prop_of(rotate(&i, x, 1), "axis"), Some("z"));
        assert_eq!(rotate(&i, x, 2), x);
        let y = id(&i, "oak_log", &[("axis", "y")]);
        assert_eq!(rotate(&i, y, 1), y);
        assert_eq!(mirror(&i, x, Mirror::LeftRight), x);
    }

    #[test]
    fn pipe_sides_move_with_the_rotation() {
        let mut states = vec![];
        for n in ["false", "true"] {
            for e in ["false", "true"] {
                states.push(("fence".to_string(), vec![("north".to_string(), n.to_string()), ("east".to_string(), e.to_string()), ("south".to_string(), "false".to_string()), ("west".to_string(), "false".to_string())]));
            }
        }
        let i = idx(states);
        let north = id(&i, "fence", &[("north", "true"), ("east", "false"), ("south", "false"), ("west", "false")]);
        // a fence arm to the north is to the east after a clockwise quarter turn
        let turned = rotate(&i, north, 1);
        assert_eq!(i.prop_of(turned, "east"), Some("true"));
        assert_eq!(i.prop_of(turned, "north"), Some("false"));
        // the mirror flips north and south
        let m = mirror(&i, id(&i, "fence", &[("north", "true"), ("east", "false"), ("south", "false"), ("west", "false")]), Mirror::LeftRight);
        // south does not exist with true in this table: the state stays
        assert_eq!(m, north);
    }

    #[test]
    fn stairs_turn_their_facing_and_swap_the_corner_when_mirrored_across_their_axis() {
        let mut states = vec![];
        for f in ["north", "east", "south", "west"] {
            for s in ["straight", "inner_left", "inner_right"] {
                states.push(("oak_stairs".to_string(), vec![("facing".to_string(), f.to_string()), ("shape".to_string(), s.to_string())]));
            }
        }
        let i = idx(states);
        let a = id(&i, "oak_stairs", &[("facing", "north"), ("shape", "inner_left")]);
        let m = mirror(&i, a, Mirror::LeftRight);
        assert_eq!((i.prop_of(m, "facing"), i.prop_of(m, "shape")), (Some("south"), Some("inner_right")));
        // across the other axis only the corner is untouched, and nothing changes: north is not on the X axis
        assert_eq!(mirror(&i, a, Mirror::FrontBack), a);
        let r = rotate(&i, a, 1);
        assert_eq!((i.prop_of(r, "facing"), i.prop_of(r, "shape")), (Some("east"), Some("inner_left")));
    }

    #[test]
    fn rails_and_signs_turn_and_mirror() {
        let i = idx(all("rail", "shape", &["north_south", "east_west", "ascending_east", "ascending_south", "ascending_west", "ascending_north"]).into_iter().chain((0..16).map(|r| ("oak_sign".to_string(), vec![("rotation".to_string(), r.to_string())]))).collect());
        let ns = id(&i, "rail", &[("shape", "north_south")]);
        assert_eq!(i.prop_of(rotate(&i, ns, 1), "shape"), Some("east_west"));
        let ae = id(&i, "rail", &[("shape", "ascending_east")]);
        assert_eq!(i.prop_of(rotate(&i, ae, 1), "shape"), Some("ascending_south"));
        assert_eq!(i.prop_of(mirror(&i, ae, Mirror::FrontBack), "shape"), Some("ascending_west"));
        let s0 = id(&i, "oak_sign", &[("rotation", "0")]);
        assert_eq!(i.prop_of(rotate(&i, s0, 1), "rotation"), Some("4"));
        assert_eq!(i.prop_of(rotate(&i, s0, 3), "rotation"), Some("12"));
        // a sign facing south (8) mirrored across Z faces north (0)
        let s8 = id(&i, "oak_sign", &[("rotation", "8")]);
        assert_eq!(i.prop_of(mirror(&i, s8, Mirror::LeftRight), "rotation"), Some("0"));
        assert_eq!(i.prop_of(mirror(&i, s0, Mirror::LeftRight), "rotation"), Some("8"));
    }

    #[test]
    fn a_door_swaps_its_hinge_when_mirrored() {
        let mut states = vec![];
        for f in ["north", "east", "south", "west"] {
            for h in ["left", "right"] {
                states.push(("oak_door".to_string(), vec![("facing".to_string(), f.to_string()), ("hinge".to_string(), h.to_string())]));
            }
        }
        let i = idx(states);
        let d = id(&i, "oak_door", &[("facing", "east"), ("hinge", "left")]);
        let m = mirror(&i, d, Mirror::LeftRight);
        assert_eq!((i.prop_of(m, "facing"), i.prop_of(m, "hinge")), (Some("east"), Some("right")));
    }

    #[test]
    fn a_block_without_properties_is_left_alone() {
        let i = idx(vec![("stone".to_string(), vec![])]);
        assert_eq!(rotate(&i, 0, 1), 0);
        assert_eq!(mirror(&i, 0, Mirror::FrontBack), 0);
    }
}
