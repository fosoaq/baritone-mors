use super::*;
use crate::blockmeta::{test_index, BlockOptionalMeta, BlockOptionalMetaLookup};

const AIR: usize = 0;
const STONE: usize = 1;
const ORE: usize = 2;
const LOG_X: usize = 4;
const LOG_Y: usize = 5;
const LOG_Z: usize = 6;

fn stone_box(x: i32, y: i32, z: i32) -> Arc<dyn ISchematic> {
    let idx = test_index();
    Arc::new(FillSchematic::new(x, y, z, BlockOptionalMeta::parse("stone", &idx).unwrap()))
}

#[test]
fn a_fill_keeps_what_matches_then_what_can_be_placed_then_any_state() {
    let idx = test_index();
    let logs = FillSchematic::new(3, 3, 3, BlockOptionalMeta::parse("oak_log", &idx).unwrap());
    assert_eq!(logs.desired_state(0, 0, 0, LOG_Z, &[LOG_X]), LOG_Z);
    assert_eq!(logs.desired_state(0, 0, 0, AIR, &[STONE, LOG_Y]), LOG_Y);
    assert_eq!(logs.desired_state(0, 0, 0, AIR, &[STONE]), LOG_X);
    assert_eq!((logs.width_x(), logs.height_y(), logs.length_z()), (3, 3, 3));
    assert!(logs.in_schematic(2, 2, 2, AIR) && !logs.in_schematic(3, 0, 0, AIR) && !logs.in_schematic(0, -1, 0, AIR));
}

#[test]
fn walls_and_shell_are_masks_of_the_edges() {
    let walls = MaskSchematic::walls(stone_box(4, 3, 5));
    assert!(walls.in_schematic(0, 1, 2, AIR) && walls.in_schematic(3, 1, 2, AIR) && walls.in_schematic(1, 1, 0, AIR) && walls.in_schematic(1, 1, 4, AIR));
    assert!(!walls.in_schematic(1, 1, 2, AIR) && !walls.in_schematic(1, 0, 2, AIR));
    // the floor and roof of a wall are in it where the sides are
    assert!(walls.in_schematic(0, 0, 0, AIR));
    let shell = MaskSchematic::shell(stone_box(4, 3, 5));
    assert!(shell.in_schematic(1, 0, 2, AIR) && shell.in_schematic(1, 2, 2, AIR) && !shell.in_schematic(1, 1, 2, AIR));
    // outside the box nothing is in it, though the masks would say so
    assert!(!shell.in_schematic(9, 0, 0, AIR));
    assert_eq!(shell.desired_state(0, 0, 0, AIR, &[]), STONE);
}

#[test]
fn replace_only_touches_the_blocks_it_was_told_to_and_forgets_on_reset() {
    let idx = test_index();
    let filter = BlockOptionalMetaLookup::from_names(&["diamond_ore"], &idx).unwrap();
    let rep = MaskSchematic::replace(stone_box(2, 2, 2), filter);
    assert!(rep.in_schematic(0, 0, 0, ORE));
    // the answer for a position is kept: a different block there now is not looked at again
    assert!(rep.in_schematic(0, 0, 0, STONE));
    assert!(!rep.in_schematic(1, 0, 0, STONE));
    rep.reset();
    assert!(!rep.in_schematic(0, 0, 0, STONE));
}

#[test]
fn a_mask_schematic_takes_a_mask() {
    let sphere = MaskSchematic::create(stone_box(9, 9, 9), mask::StaticMask::sphere(9, 9, 9, true));
    assert!(sphere.in_schematic(4, 4, 4, AIR) && !sphere.in_schematic(0, 0, 0, AIR));
}

#[test]
fn substitutes_prefer_what_is_there_then_what_can_be_placed_then_the_first() {
    let idx = Arc::new(test_index());
    let mut subs = HashMap::new();
    subs.insert("stone".to_string(), vec!["diamond_ore".to_string(), "oak_log".to_string()]);
    let sub = SubstituteSchematic::new(stone_box(2, 2, 2), subs, idx.clone());
    // the block there is on the list: it stays
    assert_eq!(sub.desired_state(0, 0, 0, ORE, &[]), ORE);
    // air is never preserved; something placeable from the list is chosen in list order
    assert_eq!(sub.desired_state(0, 0, 0, AIR, &[LOG_X]), LOG_X);
    // nothing placeable: the default state of the first substitute
    assert_eq!(sub.desired_state(0, 0, 0, AIR, &[]), ORE);
    // a block with no substitutes is left as the schematic says
    let none = SubstituteSchematic::new(stone_box(2, 2, 2), HashMap::new(), idx);
    assert_eq!(none.desired_state(0, 0, 0, AIR, &[]), STONE);
}

#[test]
fn air_in_a_substitute_list_means_remove_it() {
    let idx = Arc::new(test_index());
    let mut subs = HashMap::new();
    subs.insert("stone".to_string(), vec!["air".to_string()]);
    let sub = SubstituteSchematic::new(stone_box(1, 1, 1), subs, idx);
    assert_eq!(sub.desired_state(0, 0, 0, STONE, &[]), AIR);
    assert_eq!(sub.desired_state(0, 0, 0, AIR, &[]), AIR);
}

#[test]
fn a_composite_asks_the_first_part_that_has_the_position() {
    let idx = test_index();
    let ore = Arc::new(FillSchematic::new(2, 2, 2, BlockOptionalMeta::parse("diamond_ore", &idx).unwrap()));
    let mut c = CompositeSchematic::new(0, 0, 0);
    c.put(stone_box(2, 2, 2), 0, 0, 0);
    c.put(ore, 1, 0, 0);
    assert_eq!((c.width_x(), c.height_y(), c.length_z()), (3, 2, 2));
    assert_eq!(c.desired_state(0, 0, 0, AIR, &[]), STONE);
    // the overlap goes to the first
    assert_eq!(c.desired_state(1, 0, 0, AIR, &[]), STONE);
    assert_eq!(c.desired_state(2, 1, 1, AIR, &[]), ORE);
    assert!(!c.in_schematic(0, 2, 0, AIR));
}

#[test]
fn rotating_moves_the_blocks_round_and_turns_them() {
    let idx = Arc::new(test_index());
    // a 2 x 1 x 1 row: a log along x, then stone
    let row = Arc::new(StaticSchematic::new(2, 1, 1, vec![LOG_X, STONE]));
    let rot = RotatedSchematic::new(row, 1, idx);
    // a clockwise quarter turn makes it 1 wide and 2 long, the log now along z
    assert_eq!((rot.width_x(), rot.height_y(), rot.length_z()), (1, 1, 2));
    assert_eq!(rot.desired_state(0, 0, 0, AIR, &[]), LOG_Z);
    assert_eq!(rot.desired_state(0, 0, 1, AIR, &[]), STONE);
}

#[test]
fn a_half_turn_and_a_mirror_reverse_the_row() {
    let idx = Arc::new(test_index());
    let row = Arc::new(StaticSchematic::new(3, 1, 1, vec![AIR, STONE, ORE]));
    let half = RotatedSchematic::new(row.clone(), 2, idx.clone());
    assert_eq!((half.desired_state(0, 0, 0, AIR, &[]), half.desired_state(2, 0, 0, AIR, &[])), (ORE, AIR));
    let flip = MirroredSchematic::new(row.clone(), transform::Mirror::FrontBack, idx.clone());
    assert_eq!((flip.desired_state(0, 0, 0, AIR, &[]), flip.desired_state(2, 0, 0, AIR, &[])), (ORE, AIR));
    // across Z a one-block-long row is not changed
    let same = MirroredSchematic::new(row, transform::Mirror::LeftRight, idx);
    assert_eq!(same.desired_state(0, 0, 0, AIR, &[]), AIR);
}

#[test]
fn a_static_schematic_is_read_by_column() {
    let s = StaticSchematic::new(1, 3, 1, vec![STONE, ORE, AIR]);
    assert_eq!(s.get_column(0, 0), vec![STONE, ORE, AIR]);
    assert_eq!(s.desired_state(0, 1, 0, AIR, &[]), ORE);
}

#[test]
fn a_map_art_builds_from_the_lowest_block_of_each_column_up() {
    // 2 x 3 x 1: column 0 is air, stone, air; column 1 is all air
    let mut states = vec![AIR; 6];
    states[(1 * 1 + 0) * 2] = STONE; // x 0, y 1, z 0
    let art: Arc<dyn ISchematic> = Arc::new(StaticSchematic::new(2, 3, 1, states));
    let masked = MaskSchematic::map_art(art, &|st| st == AIR);
    // `lastIndexMatching` takes the highest block that is not air: y 1, so y 0 is outside and y 1 and 2 are in
    assert!(!masked.in_schematic(0, 0, 0, AIR));
    assert!(masked.in_schematic(0, 1, 0, AIR) && masked.in_schematic(0, 2, 0, AIR));
    // a column with no block is never in the mask
    assert!(!masked.in_schematic(1, 0, 0, AIR) && !masked.in_schematic(1, 2, 0, AIR));
}

#[test]
fn a_selection_schematic_keeps_the_boxes_relative_to_the_origin() {
    let sel = selection::Selection::new(crate::pos::Pos::new(10, 64, 10), crate::pos::Pos::new(11, 65, 10));
    let masked = MaskSchematic::selections(stone_box(4, 4, 4), (9, 63, 9), &[sel]);
    assert!(masked.in_schematic(1, 1, 1, AIR) && masked.in_schematic(2, 2, 1, AIR));
    assert!(!masked.in_schematic(0, 1, 1, AIR) && !masked.in_schematic(1, 3, 1, AIR) && !masked.in_schematic(3, 1, 1, AIR));
}
