// baritone-rs engine: waypoints. Ported from cabaletta/baritone at 1b8e87c: Waypoint.java, IWaypoint.java, WaypointCollection.java, ForWaypoints.java and
// WaypointsCommand.java. LGPL-3.0-or-later, see lib.rs.
//
// A world's waypoints are kept in one file per tag in a folder of the cache (`home.mp4`, `death.mp4`, `bed.mp4`, `user.mp4`), in upstream's format, so a
// folder written by one can be read by the other.
use crate::chat::{paginate, ChatLine, Click, Part, DARK_GRAY, GRAY};
use crate::goals::Goal;
use crate::pos::Pos;
use crate::schematic::selection::relative_block_pos;
use std::path::{Path, PathBuf};

/// `IWaypoint.Tag`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tag {
    Home,
    Death,
    Bed,
    User,
}

impl Tag {
    pub const ALL: [Tag; 4] = [Tag::Home, Tag::Death, Tag::Bed, Tag::User];

    /// `IWaypoint.Tag.names`.
    pub fn names(self) -> &'static [&'static str] {
        match self {
            Tag::Home => &["home", "base"],
            Tag::Death => &["death"],
            Tag::Bed => &["bed", "spawn"],
            Tag::User => &["user"],
        }
    }

    /// `IWaypoint.Tag.getName`.
    pub fn name(self) -> &'static str {
        self.names()[0]
    }

    /// The enum constant's name, which `Tag.name()` gives upstream and the lists print.
    pub fn constant(self) -> &'static str {
        match self {
            Tag::Home => "HOME",
            Tag::Death => "DEATH",
            Tag::Bed => "BED",
            Tag::User => "USER",
        }
    }

    /// `IWaypoint.Tag.getByName`: any of the names, ignoring case.
    pub fn by_name(name: &str) -> Option<Tag> {
        Tag::ALL.into_iter().find(|t| t.names().iter().any(|n| n.eq_ignore_ascii_case(name)))
    }

    /// `IWaypoint.Tag.getAllNames`.
    pub fn all_names() -> Vec<&'static str> {
        Tag::ALL.iter().flat_map(|t| t.names().iter().copied()).collect()
    }
}

/// `Waypoint`. Two are equal when the name, the tag and the place are (the timestamp does not count).
#[derive(Clone, Debug)]
pub struct Waypoint {
    pub name: String,
    pub tag: Tag,
    pub pos: Pos,
    /// Milliseconds since the epoch.
    pub created: i64,
}

impl PartialEq for Waypoint {
    fn eq(&self, o: &Waypoint) -> bool {
        self.name == o.name && self.tag == o.tag && self.pos == o.pos
    }
}

impl Waypoint {
    pub fn new(name: &str, tag: Tag, pos: Pos, created: i64) -> Waypoint {
        Waypoint { name: name.to_string(), tag, pos, created }
    }
}

/// `WaypointCollection.WAYPOINT_MAGIC_VALUE`.
const MAGIC: i64 = 121_977_993_584;

/// `WaypointCollection`.
pub struct WaypointCollection {
    directory: PathBuf,
    /// One list per tag, in the order of [`Tag::ALL`].
    lists: [Vec<Waypoint>; 4],
}

fn index(tag: Tag) -> usize {
    Tag::ALL.iter().position(|t| *t == tag).unwrap_or(0)
}

/// Java's writeUTF: a length of two bytes and the text in modified UTF-8 (NUL as two bytes, other characters outside the first plane as two surrogates of
/// three bytes each). `None` for a text too long for it.
fn write_utf(out: &mut Vec<u8>, s: &str) -> Option<()> {
    let mut body: Vec<u8> = vec![];
    for unit in s.encode_utf16() {
        let u = u32::from(unit);
        if (1..=0x7F).contains(&u) {
            body.push(u as u8);
        } else if u <= 0x7FF {
            body.push(0xC0 | (u >> 6) as u8);
            body.push(0x80 | (u & 0x3F) as u8);
        } else {
            body.push(0xE0 | (u >> 12) as u8);
            body.push(0x80 | ((u >> 6) & 0x3F) as u8);
            body.push(0x80 | (u & 0x3F) as u8);
        }
    }
    let len = u16::try_from(body.len()).ok()?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&body);
    Some(())
}

/// Java's readUTF.
fn read_utf(b: &[u8], at: &mut usize) -> Option<String> {
    let len = usize::from(u16::from_be_bytes(b.get(*at..*at + 2)?.try_into().ok()?));
    *at += 2;
    let body = b.get(*at..*at + len)?;
    *at += len;
    let mut units: Vec<u16> = vec![];
    let mut i = 0;
    while i < body.len() {
        let c = body[i];
        match c >> 4 {
            0..=7 => {
                units.push(u16::from(c));
                i += 1;
            }
            12 | 13 => {
                let c2 = *body.get(i + 1)?;
                units.push((u16::from(c & 0x1F) << 6) | u16::from(c2 & 0x3F));
                i += 2;
            }
            14 => {
                let (c2, c3) = (*body.get(i + 1)?, *body.get(i + 2)?);
                units.push((u16::from(c & 0x0F) << 12) | (u16::from(c2 & 0x3F) << 6) | u16::from(c3 & 0x3F));
                i += 3;
            }
            _ => return None,
        }
    }
    Some(String::from_utf16_lossy(&units))
}

impl WaypointCollection {
    /// `WaypointCollection.<init>`: the folder is made and every tag's file is read.
    pub fn new(directory: &Path) -> WaypointCollection {
        let _ = std::fs::create_dir_all(directory);
        let mut c = WaypointCollection { directory: directory.to_path_buf(), lists: Default::default() };
        for tag in Tag::ALL {
            c.load(tag);
        }
        c
    }

    fn file(&self, tag: Tag) -> PathBuf {
        self.directory.join(format!("{}.mp4", tag.constant().to_lowercase()))
    }

    /// `WaypointCollection.load(Waypoint.Tag)`: a file that is missing, short or has another magic number leaves the list as far as it was read.
    fn load(&mut self, tag: Tag) {
        let list = &mut self.lists[index(tag)];
        list.clear();
        let Ok(bytes) = std::fs::read(self.directory.join(format!("{}.mp4", tag.constant().to_lowercase()))) else {
            return;
        };
        let mut at = 0usize;
        let read_i64 = |b: &[u8], at: &mut usize| -> Option<i64> {
            let v = i64::from_be_bytes(b.get(*at..*at + 8)?.try_into().ok()?);
            *at += 8;
            Some(v)
        };
        let read_i32 = |b: &[u8], at: &mut usize| -> Option<i32> {
            let v = i32::from_be_bytes(b.get(*at..*at + 4)?.try_into().ok()?);
            *at += 4;
            Some(v)
        };
        if read_i64(&bytes, &mut at) != Some(MAGIC) {
            return;
        }
        let Some(mut length) = read_i64(&bytes, &mut at) else {
            return;
        };
        while length > 0 {
            length -= 1;
            let (Some(name), Some(created), Some(x), Some(y), Some(z)) = (read_utf(&bytes, &mut at), read_i64(&bytes, &mut at), read_i32(&bytes, &mut at), read_i32(&bytes, &mut at), read_i32(&bytes, &mut at)) else {
                return;
            };
            let w = Waypoint { name, tag, pos: Pos::new(x, y, z), created };
            if !list.contains(&w) {
                list.push(w);
            }
        }
    }

    /// `WaypointCollection.save`: written to a temporary file and moved into place.
    fn save(&self, tag: Tag) {
        let list = &self.lists[index(tag)];
        let mut out: Vec<u8> = vec![];
        out.extend_from_slice(&MAGIC.to_be_bytes());
        out.extend_from_slice(&(list.len() as i64).to_be_bytes());
        for w in list {
            if write_utf(&mut out, &w.name).is_none() {
                return; // upstream's UTFDataFormatException: nothing is moved into place
            }
            out.extend_from_slice(&w.created.to_be_bytes());
            out.extend_from_slice(&w.pos.x.to_be_bytes());
            out.extend_from_slice(&w.pos.y.to_be_bytes());
            out.extend_from_slice(&w.pos.z.to_be_bytes());
        }
        let file = self.file(tag);
        let temp = file.with_file_name(format!("{}.tmp", file.file_name().and_then(|n| n.to_str()).unwrap_or("waypoints.mp4")));
        if std::fs::write(&temp, &out).is_ok() {
            let _ = std::fs::rename(&temp, &file);
        }
    }

    /// `WaypointCollection.addWaypoint`: nothing happens for one that is there.
    pub fn add(&mut self, w: Waypoint) {
        let tag = w.tag;
        let list = &mut self.lists[index(tag)];
        if !list.contains(&w) {
            list.push(w);
            self.save(tag);
        }
    }

    /// `WaypointCollection.removeWaypoint`: takes one out.
    pub fn remove(&mut self, w: &Waypoint) {
        let list = &mut self.lists[index(w.tag)];
        if let Some(i) = list.iter().position(|x| x == w) {
            list.remove(i);
            self.save(w.tag);
        }
    }

    /// `WaypointCollection.getMostRecentByTag`: the newest of a tag.
    pub fn most_recent_by_tag(&self, tag: Tag) -> Option<&Waypoint> {
        self.lists[index(tag)].iter().max_by_key(|w| w.created)
    }

    /// `WaypointCollection.getByTag`: the waypoints of a tag, the newest first.
    pub fn by_tag(&self, tag: Tag) -> Vec<Waypoint> {
        let mut v = self.lists[index(tag)].clone();
        v.sort_by_key(|w| std::cmp::Reverse(w.created));
        v
    }

    /// `WaypointCollection.getAllWaypoints`: all of them, the newest first.
    pub fn all(&self) -> Vec<Waypoint> {
        let mut v: Vec<Waypoint> = self.lists.iter().flatten().cloned().collect();
        v.sort_by_key(|w| std::cmp::Reverse(w.created));
        v
    }

    /// `ForWaypoints.getWaypointNames`, for tab completion.
    pub fn names(&self) -> Vec<String> {
        self.all().into_iter().map(|w| w.name).filter(|n| !n.is_empty()).collect()
    }

    /// `ForWaypoints.getWaypointsByName`.
    pub fn by_name(&self, name: &str) -> Vec<Waypoint> {
        self.all().into_iter().filter(|w| w.name.eq_ignore_ascii_case(name)).collect()
    }
}

/// What ForWaypoints reads: a tag's waypoints when the text is a tag, else the ones with that name.
pub fn for_waypoints(c: &WaypointCollection, input: &str) -> Vec<Waypoint> {
    match Tag::by_name(input) {
        Some(tag) => c.by_tag(tag),
        None => c.by_name(input),
    }
}

/// `new Date(ms).toString()` in UTC: `Sat Dec 06 03:45:12 UTC 2026`.
pub fn java_date(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // civil from days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    const WEEK: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTH: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    format!("{} {} {:02} {:02}:{:02}:{:02} UTC {}", WEEK[days.rem_euclid(7) as usize], MONTH[(m - 1) as usize], d, rem / 3600, (rem % 3600) / 60, rem % 60, year)
}

/// `BetterBlockPos.toString`.
pub fn pos_string(p: Pos) -> String {
    format!("BetterBlockPos{{x={}, y={}, z={}}}", p.x, p.y, p.z)
}

/// `WaypointsCommand.Action`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    List,
    Clear,
    Save,
    Info,
    Delete,
    Restore,
    Goal,
    Goto,
}

impl Action {
    const ALL: [Action; 8] = [Action::List, Action::Clear, Action::Save, Action::Info, Action::Delete, Action::Restore, Action::Goal, Action::Goto];

    fn names(self) -> &'static [&'static str] {
        match self {
            Action::List => &["list", "get", "l"],
            Action::Clear => &["clear", "c"],
            Action::Save => &["save", "s"],
            Action::Info => &["info", "show", "i"],
            Action::Delete => &["delete", "d"],
            Action::Restore => &["restore"],
            Action::Goal => &["goal", "g"],
            Action::Goto => &["goto"],
        }
    }

    fn by_name(name: &str) -> Option<Action> {
        Action::ALL.into_iter().find(|a| a.names().iter().any(|n| n.eq_ignore_ascii_case(name)))
    }
}

/// `WaypointsCommand.tabComplete`'s first word: every name of every action.
pub fn action_names() -> Vec<&'static str> {
    let mut v: Vec<&'static str> = Action::ALL.iter().flat_map(|a| a.names().iter().copied()).collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// What `waypoints` did: the lines it printed, the reason it refused, and a goal it set (and whether it also starts to path).
#[derive(Debug, Default)]
pub struct WpOutcome {
    pub lines: Vec<ChatLine>,
    pub error: Option<String>,
    pub goal: Option<(Goal, bool)>,
}

/// The arguments with the cursor `IArgConsumer` has.
struct Args<'a> {
    v: &'a [&'a str],
    at: usize,
}

impl<'a> Args<'a> {
    fn has_any(&self) -> bool {
        self.at < self.v.len()
    }
    fn remaining(&self) -> usize {
        self.v.len() - self.at
    }
    fn peek(&self) -> Result<&'a str, String> {
        self.v.get(self.at).copied().ok_or_else(|| "Not enough arguments (expected at least 1)".to_string())
    }
    fn get(&mut self) -> Result<&'a str, String> {
        let s = self.peek()?;
        self.at += 1;
        Ok(s)
    }
    fn require_max(&self, max: usize) -> Result<(), String> {
        if self.remaining() > max {
            Err(format!("Too many arguments (expected at most {max})"))
        } else {
            Ok(())
        }
    }
    fn require_exactly(&self, n: usize) -> Result<(), String> {
        if self.remaining() < n {
            Err(format!("Not enough arguments (expected at least {n})"))
        } else {
            self.require_max(n)
        }
    }
    /// `IArgConsumer.consumedString`.
    fn consumed_string(&self) -> String {
        self.v[..self.at].join(" ")
    }
    /// The index (0-based) of the last argument taken, for `CommandInvalidTypeException`.
    fn last(&self) -> usize {
        self.at.saturating_sub(1)
    }
}

fn invalid_type(index: usize, expected: &str) -> String {
    format!("Error at argument #{}: Expected {expected}", index + 1)
}

/// `WaypointsCommand.execute`. `label` is the name the user typed, `prefix` what they type before a command (`/b `) and `now_ms` the clock. `deleted` is the
/// list of waypoints removed from this world, which `restore` brings back.
pub fn waypoints_command(label: &str, args: &[&str], feet: Pos, wps: &mut WaypointCollection, deleted: &mut Vec<Waypoint>, now_ms: i64, prefix: &str) -> WpOutcome {
    match run(label, args, feet, wps, deleted, now_ms, prefix) {
        Ok(o) => o,
        Err((lines, e)) => WpOutcome { lines, error: Some(e), goal: None },
    }
}

type Failure = (Vec<ChatLine>, String);

fn fail(e: String) -> Failure {
    (vec![], e)
}

/// `WaypointsCommand`'s `toComponent`: the tag, the name and the date, one click away from `action`.
fn to_line(label: &str, w: &Waypoint, action: Action) -> ChatLine {
    let name = if w.name.is_empty() { "<empty>" } else { w.name.as_str() };
    let hover = Some("Click to select".to_string());
    let click = Some(Click::Run(format!("b {label} {} {} @ {}", action.names()[0], w.tag.name(), w.created)));
    let part = |text: String, color: u32| Part { text, color: Some(color), hover: hover.clone(), click: click.clone() };
    ChatLine { parts: vec![part(format!("{} ", w.tag.constant()), GRAY), part(name.to_string(), if w.name.is_empty() { DARK_GRAY } else { GRAY }), part(format!(" @ {}", java_date(w.created)), DARK_GRAY)] }
}

#[allow(clippy::too_many_arguments)]
fn run(label: &str, argv: &[&str], feet: Pos, wps: &mut WaypointCollection, deleted: &mut Vec<Waypoint>, now_ms: i64, prefix: &str) -> Result<WpOutcome, Failure> {
    let mut args = Args { v: argv, at: 0 };
    let action = if args.has_any() {
        let word = args.get().map_err(fail)?;
        Action::by_name(word).ok_or_else(|| fail(invalid_type(args.last(), "an action")))?
    } else {
        Action::List
    };
    let transform = |w: &Waypoint| to_line(label, w, if action == Action::List { Action::Info } else { action });
    let mut out = WpOutcome::default();
    match action {
        Action::List => {
            let tag = if args.has_any() { Tag::by_name(args.peek().map_err(fail)?) } else { None };
            if tag.is_some() {
                args.get().map_err(fail)?;
            }
            let list = match tag {
                Some(t) => wps.by_tag(t),
                None => wps.all(),
            };
            if list.is_empty() {
                args.require_max(0).map_err(fail)?;
                return Err(fail(if tag.is_some() { "No waypoints found by that tag" } else { "No waypoints found" }.to_string()));
            }
            args.require_max(1).map_err(fail)?;
            out.lines.push(ChatLine::plain(match tag {
                Some(t) => format!("All waypoints by tag {}:", t.constant()),
                None => "All waypoints:".to_string(),
            }));
            let entries: Vec<ChatLine> = list.iter().map(transform).collect();
            let cmd = format!("b {label} {}{}", action.names()[0], tag.map(|t| format!(" {}", t.name())).unwrap_or_default());
            let page = args.has_any().then(|| args.peek().unwrap_or(""));
            let lines = paginate(&entries, page, Some(&cmd)).map_err(|e| fail(if e == "Expected Integer" { invalid_type(args.at, "Integer") } else { format!("Error at argument #{}: {e}", args.at + 1) }))?;
            out.lines.extend(lines);
        }
        Action::Save => {
            let mut tag = if args.has_any() { Tag::by_name(args.peek().map_err(fail)?) } else { None };
            match tag {
                None => tag = Some(Tag::User),
                Some(_) => {
                    args.get().map_err(fail)?;
                }
            }
            let tag = tag.unwrap_or(Tag::User);
            let name = if args.remaining() == 1 || args.remaining() == 4 { args.get().map_err(fail)? } else { "" };
            let pos = if args.has_any() {
                let rest = &args.v[args.at..args.v.len().min(args.at + 3)];
                let p = relative_block_pos(rest, feet).map_err(|e| fail(format!("Error at argument #{}: {}", args.at + 1, e.rsplit("Expected ").next().map(|x| format!("Expected {x}")).unwrap_or(e.clone()))))?;
                args.at += rest.len();
                p
            } else {
                feet
            };
            args.require_max(0).map_err(fail)?;
            let w = Waypoint::new(name, tag, pos, now_ms);
            wps.add(w.clone());
            let mut line = ChatLine::colored("Waypoint added: ", GRAY);
            line.parts.extend(to_line(label, &w, Action::Info).parts);
            out.lines.push(line);
        }
        Action::Clear => {
            args.require_max(1).map_err(fail)?;
            let name = args.get().map_err(fail)?;
            let tag = Tag::by_name(name).ok_or_else(|| fail(format!("Invalid tag, \"{name}\"")))?;
            let list = wps.by_tag(tag);
            for w in &list {
                wps.remove(w);
            }
            deleted.extend(list.iter().cloned());
            let stamps: Vec<String> = list.iter().map(|w| w.created.to_string()).collect();
            out.lines.push(ChatLine::run(format!("Cleared {} waypoints, click to restore them", list.len()), format!("b {label} restore @ {}", stamps.join(" ")), None));
        }
        Action::Restore => {
            let mut restore: Vec<Waypoint> = vec![];
            if args.peek().map_err(fail)? == "@" {
                args.get().map_err(fail)?;
                // no minimum: clearing an empty tag leaves nothing to restore
                while args.has_any() {
                    let ts: i64 = args.get().map_err(fail)?.parse().map_err(|_| fail(invalid_type(args.last(), "Long")))?;
                    if let Some(w) = deleted.iter().find(|w| w.created == ts) {
                        restore.push(w.clone());
                    }
                }
            } else {
                args.require_exactly(1).map_err(fail)?;
                let n: i32 = args.get().map_err(fail)?.parse().map_err(|_| fail(invalid_type(args.last(), "Integer")))?;
                let size = deleted.len();
                let amount = size.min(usize::try_from(n.max(0)).unwrap_or(0));
                restore = deleted[size - amount..].to_vec();
            }
            for w in &restore {
                wps.add(w.clone());
            }
            deleted.retain(|d| !restore.contains(d));
            out.lines.push(ChatLine::plain(format!("Restored {} waypoints", restore.len())));
        }
        Action::Info | Action::Delete | Action::Goal | Action::Goto => {
            let input = args.get().map_err(fail)?;
            let list = for_waypoints(wps, input);
            let mut chosen: Option<Waypoint> = None;
            if args.has_any() && args.peek().map_err(fail)? == "@" {
                args.require_exactly(2).map_err(fail)?;
                args.get().map_err(fail)?;
                let ts: i64 = args.get().map_err(fail)?.parse().map_err(|_| fail(invalid_type(args.last(), "Long")))?;
                chosen = list.iter().find(|w| w.created == ts).cloned();
                if chosen.is_none() {
                    return Err(fail("Timestamp was specified but no waypoint was found".to_string()));
                }
            } else {
                match list.len() {
                    0 => return Err(fail("No waypoints found".to_string())),
                    1 => chosen = Some(list[0].clone()),
                    _ => {}
                }
            }
            let Some(w) = chosen else {
                args.require_max(1).map_err(fail)?;
                out.lines.push(ChatLine::plain("Multiple waypoints were found:"));
                let entries: Vec<ChatLine> = list.iter().map(transform).collect();
                let cmd = format!("b {label} {} {}", action.names()[0], args.consumed_string());
                let page = args.has_any().then(|| args.peek().unwrap_or(""));
                let lines = paginate(&entries, page, Some(&cmd)).map_err(|e| fail(if e == "Expected Integer" { invalid_type(args.at, "Integer") } else { format!("Error at argument #{}: {e}", args.at + 1) }))?;
                out.lines.extend(lines);
                return Ok(out);
            };
            match action {
                Action::Info => {
                    out.lines.push(transform(&w));
                    out.lines.push(ChatLine::plain(format!("Position: {}", pos_string(w.pos))));
                    out.lines.push(ChatLine::run("Click to delete this waypoint", format!("b {label} delete {} @ {}", w.tag.name(), w.created), None));
                    out.lines.push(ChatLine::run("Click to set goal to this waypoint", format!("b {label} goal {} @ {}", w.tag.name(), w.created), None));
                    out.lines.push(ChatLine::suggest("Click to show a command to recreate this waypoint", format!("{prefix}{label} save {} {} {} {} {}", w.tag.name(), w.name, w.pos.x, w.pos.y, w.pos.z)));
                    out.lines.push(ChatLine::run("Click to return to the waypoints list", format!("b {label} list"), None));
                }
                Action::Delete => {
                    wps.remove(&w);
                    deleted.push(w.clone());
                    out.lines.push(ChatLine::run("That waypoint has successfully been deleted, click to restore it", format!("b {label} restore @ {}", w.created), None));
                }
                Action::Goal => out.goal = Some((Goal::Block { x: w.pos.x, y: w.pos.y, z: w.pos.z }, false)),
                _ => out.goal = Some((Goal::Block { x: w.pos.x, y: w.pos.y, z: w.pos.z }, true)),
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("baritone-rs-wp-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn run_cmd(c: &mut WaypointCollection, deleted: &mut Vec<Waypoint>, args: &[&str]) -> WpOutcome {
        waypoints_command("wp", args, Pos::new(10, 64, -3), c, deleted, 1_000_000, "/b ")
    }

    #[test]
    fn the_collection_round_trips_through_its_files() {
        let d = dir("rt");
        let mut c = WaypointCollection::new(&d);
        c.add(Waypoint::new("base ü", Tag::Home, Pos::new(1, 2, 3), 5));
        c.add(Waypoint::new("", Tag::User, Pos::new(-4, 70, 9), 7));
        c.add(Waypoint::new("emoji 😀", Tag::User, Pos::new(0, 0, 0), 9));
        let again = WaypointCollection::new(&d);
        assert_eq!(again.all().len(), 3);
        assert_eq!(again.by_tag(Tag::Home)[0].name, "base ü");
        assert_eq!(again.by_name("EMOJI 😀")[0].pos, Pos::new(0, 0, 0));
        assert_eq!(again.most_recent_by_tag(Tag::User).map(|w| w.created), Some(9));
        // upstream's bytes: the magic number, the count, then name, timestamp, x, y, z
        let bytes = std::fs::read(d.join("home.mp4")).unwrap();
        assert_eq!(&bytes[..8], &121_977_993_584i64.to_be_bytes());
        assert_eq!(&bytes[8..16], &1i64.to_be_bytes());
        assert_eq!(&bytes[16..18], &[0, 7]); // "base ü" is 7 bytes of UTF
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_duplicate_is_not_added_twice() {
        let d = dir("dup");
        let mut c = WaypointCollection::new(&d);
        c.add(Waypoint::new("a", Tag::User, Pos::new(1, 1, 1), 1));
        c.add(Waypoint::new("a", Tag::User, Pos::new(1, 1, 1), 2));
        assert_eq!(c.all().len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn java_dates_are_the_same_as_javas() {
        assert_eq!(java_date(0), "Thu Jan 01 00:00:00 UTC 1970");
        assert_eq!(java_date(1_796_528_712_000), "Sun Dec 06 03:45:12 UTC 2026");
    }

    #[test]
    fn save_list_info_delete_and_restore() {
        let d = dir("cmd");
        let mut c = WaypointCollection::new(&d);
        let mut del = vec![];
        assert_eq!(run_cmd(&mut c, &mut del, &[]).error.as_deref(), Some("No waypoints found"));
        let o = run_cmd(&mut c, &mut del, &["save", "home", "castle"]);
        assert!(o.error.is_none(), "{o:?}");
        assert_eq!(o.lines[0].text(), "Waypoint added: HOME castle @ Thu Jan 01 00:16:40 UTC 1970");
        assert_eq!(c.all()[0].pos, Pos::new(10, 64, -3));
        // a name and a position
        let o = run_cmd(&mut c, &mut del, &["save", "user", "mine", "~1", "5", "~"]);
        assert!(o.error.is_none(), "{o:?}");
        assert_eq!(c.by_name("mine")[0].pos, Pos::new(11, 5, -3));
        let o = run_cmd(&mut c, &mut del, &["list"]);
        assert_eq!(o.lines[0].text(), "All waypoints:");
        assert_eq!(o.lines.len(), 1 + 2 + 6 + 1);
        let o = run_cmd(&mut c, &mut del, &["l", "base"]);
        assert_eq!(o.lines[0].text(), "All waypoints by tag HOME:");
        // info by name
        let o = run_cmd(&mut c, &mut del, &["info", "castle"]);
        assert_eq!(o.lines[1].text(), "Position: BetterBlockPos{x=10, y=64, z=-3}");
        assert_eq!(o.lines[4].parts[0].click, Some(Click::Suggest("/b wp save home castle 10 64 -3".to_string())));
        // delete and restore
        let o = run_cmd(&mut c, &mut del, &["delete", "castle"]);
        assert!(matches!(&o.lines[0].parts[0].click, Some(Click::Run(s)) if s == "b wp restore @ 1000000"), "{o:?}");
        assert_eq!(c.all().len(), 1);
        assert_eq!(run_cmd(&mut c, &mut del, &["restore", "1"]).lines[0].text(), "Restored 1 waypoints");
        assert_eq!(c.all().len(), 2);
        // goal and goto
        let o = run_cmd(&mut c, &mut del, &["goal", "home"]);
        assert_eq!(o.goal, Some((Goal::Block { x: 10, y: 64, z: -3 }, false)));
        assert!(run_cmd(&mut c, &mut del, &["goto", "castle"]).goal.unwrap().1);
        // clear
        let o = run_cmd(&mut c, &mut del, &["clear", "user"]);
        assert_eq!(o.lines[0].text(), "Cleared 1 waypoints, click to restore them");
        assert_eq!(run_cmd(&mut c, &mut del, &["clear", "nope"]).error.as_deref(), Some("Invalid tag, \"nope\""));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn mistakes_are_refused_with_upstreams_words() {
        let d = dir("err");
        let mut c = WaypointCollection::new(&d);
        let mut del = vec![];
        assert_eq!(run_cmd(&mut c, &mut del, &["dance"]).error.as_deref(), Some("Error at argument #1: Expected an action"));
        assert_eq!(run_cmd(&mut c, &mut del, &["info", "x"]).error.as_deref(), Some("No waypoints found"));
        run_cmd(&mut c, &mut del, &["save", "user", "a"]);
        run_cmd(&mut c, &mut del, &["save", "user", "b"]);
        assert_eq!(run_cmd(&mut c, &mut del, &["info", "user", "@", "5"]).error.as_deref(), Some("Timestamp was specified but no waypoint was found"));
        let o = run_cmd(&mut c, &mut del, &["info", "user"]);
        assert_eq!(o.lines[0].text(), "Multiple waypoints were found:");
        let _ = std::fs::remove_dir_all(&d);
    }
}
