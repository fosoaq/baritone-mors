// baritone-rs engine: the walk of `elytraAutoJump`: the part of `ElytraProcess` that asks the path manager for a walk to a ledge to jump off (the states `LOCATE_JUMP` and
// `GET_TO_JUMP`), and `ElytraProcess.WalkOffCalculationContext`, the cost rules of that walk. The flight is `process/elytra.rs`; this is only what the manager sees of the
// process. Ported from upstream's `ElytraProcess`. LGPL-3.0-or-later, see lib.rs.
use super::custom_goal::{PathingCommand, PathingCommandType};
use crate::config::Config;
use crate::costs::COST_INF;
use crate::goals::Goal;
use crate::movement::helper::CostHooks;

/// What the walk asks of the manager.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WalkMode {
    #[default]
    Off,
    /// `LOCATE_JUMP`: search for a path to a fall, and stand still (`SET_GOAL_AND_PAUSE`).
    Locate,
    /// `PAUSE`: waiting for the elytra path from the ledge (`REQUEST_PAUSE`). The path that was found is kept.
    Pause,
    /// `GET_TO_JUMP`: walk the path found (`SET_GOAL_AND_PATH` with no goal).
    Path,
}

/// What the elytra process reads of the manager's current path in `LOCATE_JUMP`: `executor.getPath().getGoal() == this.goal`, and the first `MovementFall` of it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WalkPath {
    /// No path to the walk's goal yet.
    #[default]
    None,
    /// A path to the goal, with no fall in it.
    NoFall,
    /// A path with a fall: where it starts and where it ends.
    Fall(crate::pos::Pos, crate::pos::Pos),
}

/// What the elytra process reads of the manager in a tick (`onTick(calcFailed, isSafeToCancel)` and `baritone.getPathingBehavior().getCurrent()`).
#[derive(Clone, Copy, Debug, Default)]
pub struct WalkView {
    /// `calcFailed`: the search of the last tick found nothing.
    pub calc_failed: bool,
    /// `isSafeToCancel`.
    pub safe_to_cancel: bool,
    pub path: WalkPath,
    /// `executor.getPath().movements().get(executor.getPosition()) instanceof MovementFall`.
    pub in_fall: bool,
}

/// The part of the elytra process that the path manager asks for a command.
#[derive(Clone, Debug)]
pub struct WalkOffProcess {
    mode: WalkMode,
    goal: Option<Goal>,
}

impl Default for WalkOffProcess {
    fn default() -> WalkOffProcess {
        WalkOffProcess::new()
    }
}

impl WalkOffProcess {
    pub fn new() -> WalkOffProcess {
        WalkOffProcess { mode: WalkMode::Off, goal: None }
    }

    pub fn mode(&self) -> WalkMode {
        self.mode
    }

    pub fn goal(&self) -> Option<&Goal> {
        self.goal.as_ref()
    }

    pub fn is_active(&self) -> bool {
        self.mode != WalkMode::Off
    }

    pub fn locate(&mut self, goal: Goal) {
        self.mode = WalkMode::Locate;
        self.goal = Some(goal);
    }

    pub fn pause(&mut self) {
        self.mode = WalkMode::Pause;
    }

    pub fn path(&mut self) {
        self.mode = WalkMode::Path;
    }

    pub fn on_lost_control(&mut self) {
        self.mode = WalkMode::Off;
        self.goal = None;
    }

    /// `ElytraProcess.onTick` for the two walking states.
    pub fn on_tick(&self) -> Option<PathingCommand> {
        match self.mode {
            WalkMode::Off => None,
            WalkMode::Locate => Some(PathingCommand { goal: self.goal.clone(), kind: PathingCommandType::SetGoalAndPause }),
            WalkMode::Pause => Some(PathingCommand { goal: None, kind: PathingCommandType::RequestPause }),
            WalkMode::Path => Some(PathingCommand { goal: None, kind: PathingCommandType::SetGoalAndPath }),
        }
    }
}

/// Upstream's `WalkOffCalculationContext` (a class inside `ElytraProcess`): "custom calculation context which makes the player fall into lava". Nothing is placed or broken, a fall of 8 blocks or more is the
/// goal, whatever its height, and lava is a place to fall into.
pub struct WalkOffHooks;

impl CostHooks for WalkOffHooks {
    fn cost_of_placing_at(&self, _x: i32, _y: i32, _z: i32, _current_id: usize) -> f64 {
        COST_INF
    }
    fn break_cost_multiplier_at(&self, _x: i32, _y: i32, _z: i32, _current_id: usize) -> f64 {
        COST_INF
    }
    /// `this.maxFallHeightNoWater = 10000`.
    fn patch_config(&self, cfg: &mut Config) {
        cfg.max_fall_no_water = 10000;
    }
    /// `this.allowFallIntoLava = true`.
    fn allow_fall_into_lava(&self) -> bool {
        true
    }
    /// `this.minFallHeight = 8`.
    fn min_fall_height(&self) -> i32 {
        8
    }
    /// `placeBucketCost` is `COST_INF`.
    fn place_bucket_cost(&self) -> Option<f64> {
        Some(COST_INF)
    }
}
