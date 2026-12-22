//! A test mod, not part of Baritone: the game side lives in `game/` and `mixins/`, which the launcher compiles into the game's function
//! copies. This crate only subscribes to the movement hook: the game fires it (and gives the listener the sprint) only while a mod listens.

/// The mod's id.
pub const ID: &str = "baritone_probe";

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl mod_api::Hooks for Mod {
    fn movement_input(&self, _host: &dyn mod_api::ClientHost, _event: &mut mod_api::MovementInputEvent) {}
}
