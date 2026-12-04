//! Baritone for Horizon: the crate holds the engine (Baritone's pathing rules, with no game); the game side lives in
//! `game/` and `mixins/`, which the launcher compiles into the game's function copies, and which call this crate as
//! `baritone`.

pub use baritone_engine as engine;

/// The mod's id.
pub const ID: &str = "baritone";

/// The mod's version; keep it equal to `version` in horizon-mod.toml.
pub const VERSION: &str = "0.2.0";

#[derive(Default)]
struct Mod;

/// Empty listeners: the game fires these hooks (whose native twins the mod hooks) only while some mod listens to them.
#[mod_api::horizon_mod]
impl mod_api::Hooks for Mod {
    fn movement_input(&self, _host: &dyn mod_api::ClientHost, _event: &mut mod_api::MovementInputEvent) {}
    fn render_level_stage(&self, _host: &dyn mod_api::ClientHost, _event: &mut mod_api::RenderLevelStageEvent<'_>) {}
}
