// Ported from cabaletta/baritone at 1b8e87c: src/main/java/baritone/selection/{Selection,SelectionManager}.java and src/main/java/baritone/command/defaults/SelCommand.java
// (and `BuildCommand`'s arguments). LGPL-3.0-or-later, see lib.rs.
//
// The command is a state machine over its own state (`SelState`): it is given the player's position, the block index and a reader of the world, and answers lines for
// the chat and the build to start. The render of the selection corners is not here.
use super::mask::{Axis, StaticMask};
use super::{CompositeSchematic, FillSchematic, ISchematic, MaskSchematic, StaticSchematic};
use crate::blockmeta::{BlockIndex, BlockOptionalMeta, BlockOptionalMetaLookup};
use crate::blocks::Direction;
use crate::command::relative_coordinate;
use crate::pos::Pos;
use std::sync::Arc;

/// `Selection`: two corners.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub pos1: Pos,
    pub pos2: Pos,
}

impl Selection {
    pub fn new(pos1: Pos, pos2: Pos) -> Selection {
        Selection { pos1, pos2 }
    }
    /// `Selection.min`.
    pub fn min(&self) -> Pos {
        Pos::new(self.pos1.x.min(self.pos2.x), self.pos1.y.min(self.pos2.y), self.pos1.z.min(self.pos2.z))
    }
    /// `Selection.max`.
    pub fn max(&self) -> Pos {
        Pos::new(self.pos1.x.max(self.pos2.x), self.pos1.y.max(self.pos2.y), self.pos1.z.max(self.pos2.z))
    }
    /// `Selection.size`.
    pub fn size(&self) -> (i32, i32, i32) {
        let (a, b) = (self.min(), self.max());
        (b.x - a.x + 1, b.y - a.y + 1, b.z - a.z + 1)
    }
    /// Whether it is pos2: whether pos2 is the corner further in that direction.
    fn is_pos2(&self, d: Direction) -> bool {
        let negative = matches!(d, Direction::West | Direction::Down | Direction::North);
        let greater = match d {
            Direction::East | Direction::West => self.pos2.x > self.pos1.x,
            Direction::Up | Direction::Down => self.pos2.y > self.pos1.y,
            _ => self.pos2.z > self.pos1.z,
        };
        greater ^ negative
    }
    /// `Selection.expand`.
    pub fn expand(&self, d: Direction, blocks: i32) -> Selection {
        if self.is_pos2(d) {
            Selection::new(self.pos1, self.pos2.relative(d, blocks))
        } else {
            Selection::new(self.pos1.relative(d, blocks), self.pos2)
        }
    }
    /// `Selection.contract`.
    pub fn contract(&self, d: Direction, blocks: i32) -> Selection {
        if self.is_pos2(d) {
            Selection::new(self.pos1.relative(d, blocks), self.pos2)
        } else {
            Selection::new(self.pos1, self.pos2.relative(d, blocks))
        }
    }
    /// `Selection.shift`.
    pub fn shift(&self, d: Direction, blocks: i32) -> Selection {
        Selection::new(self.pos1.relative(d, blocks), self.pos2.relative(d, blocks))
    }
}

/// A build `sel` starts: the schematic's file name, the schematic, and its origin.
pub type SelectionBuild = (String, Arc<dyn ISchematic>, (i32, i32, i32));

/// What `sel` answered: chat lines, an error (the text of the exception) and a build to start.
#[derive(Default)]
pub struct SelOutcome {
    pub lines: Vec<String>,
    pub error: Option<String>,
    pub build: Option<SelectionBuild>,
}

impl SelOutcome {
    fn err(e: impl Into<String>) -> SelOutcome {
        SelOutcome { error: Some(e.into()), ..Default::default() }
    }
    fn say(s: impl Into<String>) -> SelOutcome {
        SelOutcome { lines: vec![s.into()], ..Default::default() }
    }
}

const ACTIONS: [(&str, &[&str]); 18] = [
    ("pos1", &["pos1", "p1", "1"]),
    ("pos2", &["pos2", "p2", "2"]),
    ("clear", &["clear", "c"]),
    ("undo", &["undo", "u"]),
    ("set", &["set", "fill", "s", "f"]),
    ("walls", &["walls", "w"]),
    ("shell", &["shell", "shl"]),
    ("sphere", &["sphere", "sph"]),
    ("hsphere", &["hsphere", "hsph"]),
    ("cylinder", &["cylinder", "cyl"]),
    ("hcylinder", &["hcylinder", "hcyl"]),
    ("cleararea", &["cleararea", "ca"]),
    ("replace", &["replace", "r"]),
    ("expand", &["expand", "ex"]),
    ("copy", &["copy", "cp"]),
    ("paste", &["paste", "p"]),
    ("contract", &["contract", "ct"]),
    ("shift", &["shift", "sh"]),
];

/// `Action.getByName`.
fn action_by_name(name: &str) -> Option<&'static str> {
    ACTIONS.iter().find(|(_, names)| names.iter().any(|n| n.eq_ignore_ascii_case(name))).map(|(a, _)| *a)
}

/// `Action.getAllNames`, for tab completion.
pub fn action_names() -> Vec<&'static str> {
    ACTIONS.iter().flat_map(|(_, n)| n.iter().copied()).collect()
}

fn direction_by_name(name: &str) -> Option<Direction> {
    Some(match name.to_ascii_lowercase().as_str() {
        "up" | "u" => Direction::Up,
        "down" | "d" => Direction::Down,
        "north" | "n" => Direction::North,
        "south" | "s" => Direction::South,
        "east" | "e" => Direction::East,
        "west" | "w" => Direction::West,
        _ => return None,
    })
}

fn axis_by_name(name: &str) -> Option<Axis> {
    match name.to_ascii_lowercase().as_str() {
        "x" => Some(Axis::X),
        "y" => Some(Axis::Y),
        "z" => Some(Axis::Z),
        _ => None,
    }
}

/// The relative-position argument: one to three coordinates, `~` relative to `origin`; the ones left out are the origin's.
pub fn relative_block_pos(args: &[&str], origin: Pos) -> Result<Pos, String> {
    let mut v = [origin.x, origin.y, origin.z];
    let base = [f64::from(origin.x), f64::from(origin.y), f64::from(origin.z)];
    for (i, a) in args.iter().enumerate().take(3) {
        let n = relative_coordinate(a, base[i]).ok_or_else(|| format!("Error at argument #{}: Expected a block position", i + 1))?;
        v[i] = n.floor() as i32;
    }
    Ok(Pos::new(v[0], v[1], v[2]))
}

/// `SelCommand`'s fields and `SelectionManager`: the corner being set, the selections and the clipboard.
#[derive(Default)]
pub struct SelState {
    pos1: Option<Pos>,
    pub selections: Vec<Selection>,
    clipboard: Option<Arc<dyn ISchematic>>,
    clipboard_offset: (i32, i32, i32),
}

impl SelState {
    pub fn new() -> SelState {
        SelState::default()
    }

    /// The first corner, for the render of it.
    pub fn pos1(&self) -> Option<Pos> {
        self.pos1
    }

    fn corner_of(&self, all: &[Selection]) -> (Pos, Vec<(Selection, Pos)>) {
        let mut origin = all[0].min();
        for s in all {
            let m = s.min();
            origin = Pos::new(origin.x.min(m.x), origin.y.min(m.y), origin.z.min(m.z));
        }
        (origin, all.iter().map(|s| (*s, s.min())).collect())
    }

    /// `SelCommand.execute`. `viewer` is where the player is (`viewerPos`); `read` gives the state at a position (`bsi.get0`).
    pub fn execute(&mut self, args: &[&str], viewer: Pos, index: &Arc<BlockIndex>, read: &dyn Fn(i32, i32, i32) -> usize) -> SelOutcome {
        let Some(first) = args.first() else {
            return SelOutcome::err("Not enough arguments (expected at least 1)");
        };
        let Some(action) = action_by_name(first) else {
            return SelOutcome::err("Error at argument #1: Expected an action");
        };
        let rest = &args[1..];
        match action {
            "pos1" | "pos2" => {
                if action == "pos2" && self.pos1.is_none() {
                    return SelOutcome::err("Set pos1 first before using pos2");
                }
                if rest.len() > 3 {
                    return SelOutcome::err("Too many arguments (expected at most 3)");
                }
                let pos = match relative_block_pos(rest, viewer) {
                    Ok(p) => p,
                    Err(e) => return SelOutcome::err(e),
                };
                if action == "pos1" {
                    self.pos1 = Some(pos);
                    SelOutcome::say("Position 1 has been set")
                } else {
                    self.selections.push(Selection::new(self.pos1.take().unwrap(), pos));
                    SelOutcome::say("Selection added")
                }
            }
            "clear" => {
                if !rest.is_empty() {
                    return SelOutcome::err("Too many arguments (expected at most 0)");
                }
                self.pos1 = None;
                let n = self.selections.len();
                self.selections.clear();
                SelOutcome::say(format!("Removed {n} selections"))
            }
            "undo" => {
                if !rest.is_empty() {
                    return SelOutcome::err("Too many arguments (expected at most 0)");
                }
                if self.pos1.take().is_some() {
                    SelOutcome::say("Undid pos1")
                } else if let Some(last) = self.selections.pop() {
                    self.pos1 = Some(last.pos1);
                    SelOutcome::say("Undid pos2")
                } else {
                    SelOutcome::err("Nothing to undo!")
                }
            }
            "set" | "walls" | "shell" | "sphere" | "hsphere" | "cylinder" | "hcylinder" | "cleararea" | "replace" => self.fill(action, rest, index),
            "copy" => {
                if rest.len() > 3 {
                    return SelOutcome::err("Too many arguments (expected at most 3)");
                }
                let pos = match relative_block_pos(rest, viewer) {
                    Ok(p) => p,
                    Err(e) => return SelOutcome::err(e),
                };
                if self.selections.is_empty() {
                    return SelOutcome::err("No selections");
                }
                let (origin, mins) = self.corner_of(&self.selections);
                let mut composite = CompositeSchematic::new(0, 0, 0);
                for (sel, min) in mins {
                    let (sx, sy, sz) = sel.size();
                    let mut states = Vec::with_capacity((sx * sy * sz) as usize);
                    for y in 0..sy {
                        for z in 0..sz {
                            for x in 0..sx {
                                states.push(read(min.x + x, min.y + y, min.z + z));
                            }
                        }
                    }
                    composite.put(Arc::new(StaticSchematic::new(sx, sy, sz, states)), min.x - origin.x, min.y - origin.y, min.z - origin.z);
                }
                self.clipboard = Some(Arc::new(composite));
                self.clipboard_offset = (origin.x - pos.x, origin.y - pos.y, origin.z - pos.z);
                SelOutcome::say("Selection copied")
            }
            "paste" => {
                if rest.len() > 3 {
                    return SelOutcome::err("Too many arguments (expected at most 3)");
                }
                let pos = match relative_block_pos(rest, viewer) {
                    Ok(p) => p,
                    Err(e) => return SelOutcome::err(e),
                };
                let Some(clip) = self.clipboard.clone() else {
                    return SelOutcome::err("You need to copy a selection first");
                };
                let o = self.clipboard_offset;
                SelOutcome { lines: vec!["Building now".to_string()], error: None, build: Some(("Paste".to_string(), clip, (pos.x + o.0, pos.y + o.1, pos.z + o.2))) }
            }
            _ => {
                // expand, contract, shift
                if rest.len() != 3 {
                    return SelOutcome::err(if rest.len() < 3 { "Not enough arguments (expected at least 3)" } else { "Too many arguments (expected at most 3)" });
                }
                let n = self.selections.len();
                let targets: Vec<usize> = match rest[0].to_ascii_lowercase().as_str() {
                    "all" | "a" => (0..n).collect(),
                    "newest" | "n" => n.checked_sub(1).into_iter().collect(),
                    "oldest" | "o" => {
                        if n > 0 {
                            vec![0]
                        } else {
                            vec![]
                        }
                    }
                    _ => return SelOutcome::err("Invalid transform type"),
                };
                let Some(d) = direction_by_name(rest[1]) else {
                    return SelOutcome::err("Error at argument #3: Expected a direction");
                };
                let Ok(blocks) = rest[2].parse::<i32>() else {
                    return SelOutcome::err("Error at argument #4: Expected an integer");
                };
                if n < 1 {
                    return SelOutcome::err("No selections found");
                }
                for &i in &targets {
                    self.selections[i] = match action {
                        "expand" => self.selections[i].expand(d, blocks),
                        "contract" => self.selections[i].contract(d, blocks),
                        _ => self.selections[i].shift(d, blocks),
                    };
                }
                SelOutcome::say(format!("Transformed {} selections", targets.len()))
            }
        }
    }

    /// The fill actions: a composite of one masked fill a selection, built from the lowest corner.
    fn fill(&mut self, action: &str, args: &[&str], index: &Arc<BlockIndex>) -> SelOutcome {
        let mut args: Vec<&str> = args.to_vec();
        let ty: Option<BlockOptionalMeta>;
        if action == "cleararea" {
            ty = BlockOptionalMeta::from_block("air", index).ok();
        } else {
            if args.is_empty() {
                return SelOutcome::err("Not enough arguments (expected at least 1)");
            }
            match BlockOptionalMeta::parse(args.remove(0), index) {
                Ok(b) => ty = Some(b),
                Err(e) => return SelOutcome::err(e),
            }
        }
        let mut ty = ty.expect("a block");
        let mut replaces: Option<BlockOptionalMetaLookup> = None;
        let mut alignment = Axis::Y;
        if action == "replace" {
            let mut list = vec![ty.clone()];
            while args.len() > 1 {
                match BlockOptionalMeta::parse(args.remove(0), index) {
                    Ok(b) => list.push(b),
                    Err(e) => return SelOutcome::err(e),
                }
            }
            match args.first().map(|a| BlockOptionalMeta::parse(a, index)) {
                Some(Ok(b)) => ty = b,
                Some(Err(e)) => return SelOutcome::err(e),
                None => return SelOutcome::err("Not enough arguments (expected at least 1)"),
            }
            replaces = Some(BlockOptionalMetaLookup::new(list));
        } else if action == "cylinder" || action == "hcylinder" {
            if args.len() > 1 {
                return SelOutcome::err("Too many arguments (expected at most 1)");
            }
            if let Some(a) = args.first() {
                match axis_by_name(a) {
                    Some(x) => alignment = x,
                    None => return SelOutcome::err("Error at argument #3: Expected an axis"),
                }
            }
        } else if !args.is_empty() {
            return SelOutcome::err("Too many arguments (expected at most 0)");
        }
        if self.selections.is_empty() {
            return SelOutcome::err("No selections");
        }
        let (origin, mins) = self.corner_of(&self.selections);
        let mut composite = CompositeSchematic::new(0, 0, 0);
        for (sel, min) in mins {
            let (sx, sy, sz) = sel.size();
            let fill: Arc<dyn ISchematic> = Arc::new(FillSchematic::new(sx, sy, sz, ty.clone()));
            let made: Arc<dyn ISchematic> = match action {
                "walls" => Arc::new(MaskSchematic::walls(fill)),
                "shell" => Arc::new(MaskSchematic::shell(fill)),
                "replace" => Arc::new(MaskSchematic::replace(fill, replaces.clone().expect("a lookup"))),
                "sphere" => Arc::new(MaskSchematic::create(fill, StaticMask::sphere(sx, sy, sz, true).compute())),
                "hsphere" => Arc::new(MaskSchematic::create(fill, StaticMask::sphere(sx, sy, sz, false).compute())),
                "cylinder" => Arc::new(MaskSchematic::create(fill, StaticMask::cylinder(sx, sy, sz, true, alignment).compute())),
                "hcylinder" => Arc::new(MaskSchematic::create(fill, StaticMask::cylinder(sx, sy, sz, false, alignment).compute())),
                // silent fail: the plain fill
                _ => fill,
            };
            composite.put(made, min.x - origin.x, min.y - origin.y, min.z - origin.z);
        }
        SelOutcome { lines: vec!["Filling now".to_string()], error: None, build: Some(("Fill".to_string(), Arc::new(composite), (origin.x, origin.y, origin.z))) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blockmeta::test_index;

    fn idx() -> Arc<BlockIndex> {
        let i = test_index();
        let mut d = std::collections::HashMap::new();
        for b in ["air", "stone"] {
            d.insert(b.to_string(), i.states_of(b).unwrap()[0]);
        }
        Arc::new(i.with_defaults(d))
    }

    fn run(s: &mut SelState, args: &[&str], at: Pos) -> SelOutcome {
        s.execute(args, at, &idx(), &|_, _, _| 0)
    }

    #[test]
    fn two_corners_make_a_selection_and_undo_takes_them_back() {
        let mut s = SelState::new();
        let at = Pos::new(10, 64, 10);
        assert_eq!(run(&mut s, &["pos2"], at).error.as_deref(), Some("Set pos1 first before using pos2"));
        assert_eq!(run(&mut s, &["p1"], at).lines, vec!["Position 1 has been set"]);
        assert_eq!(run(&mut s, &["2", "~3", "~", "~-2"], at).lines, vec!["Selection added"]);
        assert_eq!(s.selections, vec![Selection::new(at, Pos::new(13, 64, 8))]);
        assert_eq!(s.selections[0].size(), (4, 1, 3));
        assert_eq!(run(&mut s, &["undo"], at).lines, vec!["Undid pos2"]);
        assert_eq!(s.pos1(), Some(at));
        assert_eq!(run(&mut s, &["undo"], at).lines, vec!["Undid pos1"]);
        assert_eq!(run(&mut s, &["undo"], at).error.as_deref(), Some("Nothing to undo!"));
        assert_eq!(run(&mut s, &["bogus"], at).error.as_deref(), Some("Error at argument #1: Expected an action"));
    }

    #[test]
    fn expand_contract_and_shift_move_the_right_corner() {
        let sel = Selection::new(Pos::new(0, 0, 0), Pos::new(2, 2, 2));
        assert_eq!(sel.expand(Direction::East, 3), Selection::new(Pos::new(0, 0, 0), Pos::new(5, 2, 2)));
        assert_eq!(sel.expand(Direction::West, 1), Selection::new(Pos::new(-1, 0, 0), Pos::new(2, 2, 2)));
        assert_eq!(sel.contract(Direction::East, -1), Selection::new(Pos::new(-1, 0, 0), Pos::new(2, 2, 2)));
        assert_eq!(sel.shift(Direction::Up, 5), Selection::new(Pos::new(0, 5, 0), Pos::new(2, 7, 2)));
        let mut s = SelState::new();
        s.selections.push(sel);
        assert_eq!(run(&mut s, &["expand", "all", "up", "2"], Pos::new(0, 0, 0)).lines, vec!["Transformed 1 selections"]);
        assert_eq!(s.selections[0].max().y, 4);
    }

    #[test]
    fn a_fill_builds_one_composite_from_the_lowest_corner() {
        let mut s = SelState::new();
        let at = Pos::new(5, 5, 5);
        assert_eq!(run(&mut s, &["set", "stone"], at).error.as_deref(), Some("No selections"));
        s.selections.push(Selection::new(Pos::new(5, 5, 5), Pos::new(6, 5, 6)));
        s.selections.push(Selection::new(Pos::new(9, 6, 5), Pos::new(9, 6, 5)));
        let out = run(&mut s, &["ca"], at);
        let (name, sch, origin) = out.build.unwrap();
        assert_eq!(name, "Fill");
        assert_eq!(origin, (5, 5, 5));
        assert_eq!((sch.width_x(), sch.height_y(), sch.length_z()), (5, 2, 2));
        assert!(sch.in_schematic(0, 0, 0, 0) && !sch.in_schematic(2, 0, 0, 0) && sch.in_schematic(4, 1, 0, 0));
        assert!(run(&mut s, &["walls"], at).error.is_some());
        assert!(run(&mut s, &["cyl", "stone", "q"], at).error.is_some());
    }

    #[test]
    fn copy_and_paste_keep_the_offset_from_the_player() {
        let mut s = SelState::new();
        s.selections.push(Selection::new(Pos::new(10, 0, 10), Pos::new(11, 0, 10)));
        assert_eq!(run(&mut s, &["paste"], Pos::new(0, 0, 0)).error.as_deref(), Some("You need to copy a selection first"));
        let out = s.execute(&["copy"], Pos::new(8, 0, 10), &idx(), &|x, _, _| x as usize);
        assert_eq!(out.lines, vec!["Selection copied"]);
        let (_, sch, origin) = run(&mut s, &["paste", "100", "0", "100"], Pos::new(0, 0, 0)).build.unwrap();
        // the corner was 2 east of the player; it stays 2 east of the paste point
        assert_eq!(origin, (102, 0, 100));
        assert_eq!(sch.desired_state(1, 0, 0, 0, &[]), 11);
    }
}
