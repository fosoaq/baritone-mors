//! A test mod, not part of Baritone: the game side lives in `game/` and `mixins/`, which the launcher compiles into the game's function
//! copies. This crate only has to exist.

/// The mod's id.
pub const ID: &str = "baritone_walk";

#[derive(Default)]
struct Mod;

#[mod_api::horizon_mod]
impl mod_api::Hooks for Mod {}
