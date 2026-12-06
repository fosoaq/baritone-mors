// Ported from cabaletta/baritone at 1b8e87c: src/main/java/baritone/process/FarmProcess.java. LGPL-3.0-or-later, see lib.rs.
//
// `farm`: harvests the grown crops around, plants seeds on open farmland (nether wart on soul sand, cocoa on jungle logs) and bone-meals what can take
// it, picking up what drops. The scan of the world runs on a thread as the mine process's does (docs/deviations.md D37).
use super::custom_goal::{PathingCommand, PathingCommandType};
use super::mine::{dist_sq, ScanJob, ScanKind, ScanResult};
use super::ProcessInputs;
use crate::blockmeta::{BlockIndex, BlockOptionalMetaLookup};
use crate::blocks::Direction;
use crate::exec::helper::{eyes, is_looking_at, reachable, reachable_offset};
use crate::exec::movements::Env;
use crate::exec::state::Controls;
use crate::goals::Goal;
use crate::inventory::{switch_to_best_tool_for, throwaway, SlotInfo};
use crate::look::Vec3;
use crate::pos::Pos;
use crate::raytrace::ray_trace_towards;
use crate::world::WorldView;
use std::sync::Arc;

/// `FarmProcess.Harvest`'s blocks, in its order: the name, and for a crop the age it is grown at.
const HARVEST: [(&str, Option<i32>); 11] = [
    ("wheat", Some(7)),
    ("carrots", Some(7)),
    ("potatoes", Some(7)),
    ("beetroots", Some(3)),
    ("pumpkin", None),
    ("melon", None),
    ("nether_wart", None),
    ("cocoa", None),
    ("sugar_cane", None),
    ("bamboo", None),
    ("cactus", None),
];

/// `FarmProcess.FARMLAND_PLANTABLE`.
const FARMLAND_PLANTABLE: [&str; 6] = ["beetroot_seeds", "melon_seeds", "wheat_seeds", "pumpkin_seeds", "potato", "carrot"];

/// `FarmProcess.PICKUP_DROPPED`.
const PICKUP_DROPPED: [&str; 16] = [
    "beetroot_seeds",
    "beetroot",
    "melon_seeds",
    "melon_slice",
    "melon",
    "wheat_seeds",
    "wheat",
    "pumpkin_seeds",
    "pumpkin",
    "potato",
    "carrot",
    "nether_wart",
    "cocoa_beans",
    "sugar_cane",
    "bamboo",
    "cactus",
];

/// Direction.Plane.HORIZONTAL.
const HORIZONTAL: [Direction; 4] = [Direction::North, Direction::East, Direction::South, Direction::West];

/// `FarmProcess`.
#[derive(Clone, Debug, Default)]
pub struct FarmProcess {
    active: bool,
    locations: Option<Vec<Pos>>,
    tick_count: i32,
    range: i32,
    center: Option<Pos>,
    index: Option<Arc<BlockIndex>>,
    /// The session: an answer to the scan of an earlier `farm` is dropped.
    generation: u64,
    scan_in_flight: bool,
    jobs: Vec<ScanJob>,
    messages: Vec<String>,
}

fn named(item: &SlotInfo, name: &str) -> bool {
    !item.is_empty() && item.item == name
}

impl FarmProcess {
    /// `FarmProcess.<init>`.
    pub fn new() -> FarmProcess {
        FarmProcess::default()
    }

    /// The block names and properties of the game, which the scan and the age of a crop need.
    pub fn set_index(&mut self, index: Arc<BlockIndex>) {
        self.index = Some(index);
    }

    /// `FarmProcess.isActive`.
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// `FarmProcess.farm`: `range` 0 is no limit; `center` is where the player is or the waypoint.
    pub fn farm(&mut self, range: i32, center: Pos) {
        self.center = Some(center);
        self.range = range;
        self.active = true;
        self.locations = None;
        self.generation = self.generation.wrapping_add(1);
        self.scan_in_flight = false;
        self.jobs.clear();
        self.tick_count = 0;
    }

    /// `FarmProcess.displayName0`.
    pub fn display_name(&self) -> String {
        "Farming".to_string()
    }

    /// `FarmProcess.onLostControl`.
    pub fn on_lost_control(&mut self) {
        self.active = false;
        self.generation = self.generation.wrapping_add(1);
        self.scan_in_flight = false;
        self.jobs.clear();
    }

    /// The things the process said, as chat lines (`logDirect`). Takes them.
    pub fn take_messages(&mut self) -> Vec<String> {
        std::mem::take(&mut self.messages)
    }

    /// The scans that wait for a thread. Takes them.
    pub fn take_jobs(&mut self) -> Vec<ScanJob> {
        std::mem::take(&mut self.jobs)
    }

    /// The end of the scan: the answer is what the process knows of the world.
    pub fn deliver(&mut self, result: ScanResult) {
        if result.kind != ScanKind::Farm || result.generation != self.generation || !self.active {
            return;
        }
        self.scan_in_flight = false;
        self.locations = Some(result.locations);
    }

    fn block_name<'a, W: WorldView>(env: &'a Env<'_, W>, pos: Pos) -> &'a str {
        env.get(pos).s.name.as_str()
    }

    /// `FarmProcess.readyForHarvest`: the crop is grown, or the sugar cane, bamboo or cactus has one of its own kind under it.
    fn ready_for_harvest<W: WorldView>(&self, env: &Env<'_, W>, index: &BlockIndex, pos: Pos) -> bool {
        let state = env.get(pos);
        let name = state.s.name.as_str();
        let Some((_, max_age)) = HARVEST.iter().find(|(n, _)| *n == name) else {
            return false;
        };
        let age = || index.prop_of(state.id, "age").and_then(|a| a.parse::<i32>().ok()).unwrap_or(0);
        match name {
            _ if max_age.is_some() => age() >= max_age.unwrap_or(0),
            "pumpkin" | "melon" => true,
            "nether_wart" => age() >= 3,
            "cocoa" => age() >= 2,
            // sugar cane, bamboo and cactus: only the ones that grew on top of another
            _ => !env.set.farm.replant_crops || Self::block_name(env, Pos::new(pos.x, pos.y - 1, pos.z)) == name,
        }
    }

    /// `BonemealableBlock.isValidBonemealTarget` of the blocks the process scans. A beetroot only grows 3 times in 4 (`isBonemealSuccess`); here it
    /// always counts, so the process tries again, which is what the player would have to do.
    fn bonemealable<W: WorldView>(env: &Env<'_, W>, index: &BlockIndex, pos: Pos) -> bool {
        let state = env.get(pos);
        let age = || index.prop_of(state.id, "age").and_then(|a| a.parse::<i32>().ok()).unwrap_or(0);
        match state.s.name.as_str() {
            "wheat" | "carrots" | "potatoes" => age() < 7,
            "beetroots" => age() < 3,
            "cocoa" => age() < 2,
            "bamboo" => index.is_air(env.get(Pos::new(pos.x, pos.y + 1, pos.z)).id),
            _ => false,
        }
    }

    /// `FarmProcess.onTick`: breaks, plants and bone-meals what is in reach, else goes to the next job.
    pub fn on_tick<W: WorldView>(&mut self, calc_failed: bool, safe_to_cancel: bool, env: &Env<'_, W>, inputs: &ProcessInputs, controls: &mut Controls) -> PathingCommand {
        let farm = &env.set.farm;
        let interval = env.set.mine.mine_goal_update_interval;
        let index = self.index.clone();
        let due = interval != 0 && {
            let t = self.tick_count;
            self.tick_count = self.tick_count.wrapping_add(1);
            t.wrapping_rem(interval) == 0
        };
        // upstream starts a scan on every interval, whatever the last one did; one is out at a time here (D37), and the first must go out
        if (due || (self.locations.is_none() && interval == 0)) && !self.scan_in_flight {
            if let Some(index) = &index {
                let mut names: Vec<&str> = HARVEST.iter().map(|(n, _)| *n).collect();
                if farm.replant_crops {
                    names.push("farmland");
                    names.push("jungle_log");
                    if farm.replant_nether_wart {
                        names.push("soul_sand");
                    }
                }
                if let Ok(filter) = BlockOptionalMetaLookup::from_names(&names, index) {
                    self.scan_in_flight = true;
                    self.jobs.push(ScanJob::for_farm(self.generation, filter, farm.farm_max_scan_size, env.p.feet(), env.set.mine.clone()));
                }
            }
        }
        let (Some(locations), Some(index)) = (self.locations.clone(), index) else {
            return PathingCommand { goal: None, kind: PathingCommandType::RequestPause };
        };
        let mut to_break: Vec<Pos> = vec![];
        let mut open_farmland: Vec<Pos> = vec![];
        let mut bonemeal: Vec<Pos> = vec![];
        let mut open_soulsand: Vec<Pos> = vec![];
        let mut open_log: Vec<Pos> = vec![];
        let mut has_immature_crop = false;
        for pos in locations {
            // check if the target block is out of range
            if self.range != 0 && dist_sq(pos, self.center.unwrap_or(env.p.feet())) > f64::from(self.range) * f64::from(self.range) {
                continue;
            }
            let state = env.get(pos);
            let air_above = index.is_air(env.get(Pos::new(pos.x, pos.y + 1, pos.z)).id);
            match state.s.name.as_str() {
                "farmland" => {
                    if air_above {
                        open_farmland.push(pos);
                    }
                    continue;
                }
                "soul_sand" => {
                    if air_above {
                        open_soulsand.push(pos);
                    }
                    continue;
                }
                "jungle_log" => {
                    if HORIZONTAL.iter().any(|d| index.is_air(env.get(pos.relative(*d, 1)).id)) {
                        open_log.push(pos);
                    }
                    continue;
                }
                _ => {}
            }
            if self.ready_for_harvest(env, &index, pos) {
                to_break.push(pos);
                continue;
            }
            if HARVEST.iter().any(|(n, _)| *n == state.s.name) {
                has_immature_crop = true;
            }
            if Self::bonemealable(env, &index, pos) {
                bonemeal.push(pos);
            }
        }

        controls.clear_all_keys();
        let player_pos = env.p.feet();
        let reach = env.game.reach;
        let reach_sq = reach * reach;
        for pos in &to_break {
            if dist_sq(player_pos, *pos) > reach_sq {
                continue;
            }
            if let Some(rot) = reachable(env, *pos, reach, false) {
                if safe_to_cancel {
                    controls.look = Some(rot);
                    controls.look_force = true;
                    if let Some(slot) = switch_to_best_tool_for(env.inv, env.get(*pos).id, &env.set.tool) {
                        controls.select = Some(slot);
                    }
                    if is_looking_at(env.p, *pos) {
                        controls.keys.click_left = true;
                    }
                    return PathingCommand { goal: None, kind: PathingCommandType::RequestPause };
                }
            }
        }
        let both: Vec<Pos> = open_farmland.iter().chain(open_soulsand.iter()).copied().collect();
        for pos in &both {
            if dist_sq(player_pos, *pos) > reach_sq {
                continue;
            }
            let soulsand = open_soulsand.contains(pos);
            let rot = reachable_offset(env, *pos, Vec3::new(f64::from(pos.x) + 0.5, f64::from(pos.y) + 1.0, f64::from(pos.z) + 0.5), reach, false);
            let Some(rot) = rot else { continue };
            if !safe_to_cancel {
                continue;
            }
            let slot = if soulsand { throwaway(env.inv, &|s| named(s, "nether_wart")) } else { throwaway(env.inv, &|s| !s.is_empty() && FARMLAND_PLANTABLE.contains(&s.item.as_str())) };
            let Some(slot) = slot else { continue };
            let hit = ray_trace_towards(env.ctx, eyes(env, false), rot, reach);
            if hit.is_some_and(|h| h.face == Direction::Up) {
                // upstream selects before the check; here only the one that acts does, so that two jobs that fail do not swap the hand every tick
                controls.select = Some(slot);
                controls.look = Some(rot);
                controls.look_force = true;
                if is_looking_at(env.p, *pos) {
                    controls.keys.click_right = true;
                }
                return PathingCommand { goal: None, kind: PathingCommandType::RequestPause };
            }
        }
        for pos in &open_log {
            if dist_sq(player_pos, *pos) > reach_sq {
                continue;
            }
            for dir in HORIZONTAL {
                if !index.is_air(env.get(pos.relative(dir, 1)).id) {
                    continue;
                }
                let face_center = Vec3::new(f64::from(pos.x) + 0.5 + f64::from(dir.step_x()) * 0.5, f64::from(pos.y) + 0.5, f64::from(pos.z) + 0.5 + f64::from(dir.step_z()) * 0.5);
                let Some(rot) = reachable_offset(env, *pos, face_center, reach, false) else { continue };
                if !safe_to_cancel {
                    continue;
                }
                let Some(slot) = throwaway(env.inv, &|s| named(s, "cocoa_beans")) else { continue };
                let hit = ray_trace_towards(env.ctx, eyes(env, false), rot, reach);
                if hit.is_some_and(|h| h.face == dir) {
                    controls.select = Some(slot);
                    controls.look = Some(rot);
                    controls.look_force = true;
                    if is_looking_at(env.p, *pos) {
                        controls.keys.click_right = true;
                    }
                    return PathingCommand { goal: None, kind: PathingCommandType::RequestPause };
                }
            }
        }
        for pos in &bonemeal {
            if dist_sq(player_pos, *pos) > reach_sq {
                continue;
            }
            let Some(rot) = reachable(env, *pos, reach, false) else { continue };
            if !safe_to_cancel {
                continue;
            }
            let Some(slot) = throwaway(env.inv, &|s| named(s, "bone_meal")) else { continue };
            controls.select = Some(slot);
            controls.look = Some(rot);
            controls.look_force = true;
            if is_looking_at(env.p, *pos) {
                controls.keys.click_right = true;
            }
            return PathingCommand { goal: None, kind: PathingCommandType::RequestPause };
        }

        if calc_failed {
            self.messages.push("Farm failed".to_string());
            self.on_lost_control();
            return PathingCommand { goal: None, kind: PathingCommandType::RequestPause };
        }

        let mut goals: Vec<Goal> = vec![];
        for pos in &to_break {
            goals.push(Goal::Break { x: pos.x, y: pos.y, z: pos.z });
        }
        if throwaway(env.inv, &|s| !s.is_empty() && FARMLAND_PLANTABLE.contains(&s.item.as_str())).is_some() {
            for pos in &open_farmland {
                goals.push(Goal::Block { x: pos.x, y: pos.y + 1, z: pos.z });
            }
        }
        if throwaway(env.inv, &|s| named(s, "nether_wart")).is_some() {
            for pos in &open_soulsand {
                goals.push(Goal::Block { x: pos.x, y: pos.y + 1, z: pos.z });
            }
        }
        if throwaway(env.inv, &|s| named(s, "cocoa_beans")).is_some() {
            for pos in &open_log {
                for dir in HORIZONTAL {
                    if index.is_air(env.get(pos.relative(dir, 1)).id) {
                        let p = pos.relative(dir, 1);
                        goals.push(Goal::GetToBlock { x: p.x, y: p.y, z: p.z });
                    }
                }
            }
        }
        if throwaway(env.inv, &|s| named(s, "bone_meal")).is_some() {
            for pos in &bonemeal {
                goals.push(Goal::Block { x: pos.x, y: pos.y, z: pos.z });
            }
        }
        for e in &inputs.item_entities {
            if PICKUP_DROPPED.contains(&e.item.as_str()) {
                goals.push(Goal::Block { x: e.pos.x, y: e.pos.y, z: e.pos.z });
            }
        }
        if goals.is_empty() {
            if has_immature_crop && farm.farm_wait_for_growth {
                return PathingCommand { goal: None, kind: PathingCommandType::RequestPause };
            }
            self.messages.push("Farm failed".to_string());
            self.on_lost_control();
            return PathingCommand { goal: None, kind: PathingCommandType::RequestPause };
        }
        PathingCommand { goal: Some(Goal::Composite(goals)), kind: PathingCommandType::SetGoalAndPath }
    }
}
