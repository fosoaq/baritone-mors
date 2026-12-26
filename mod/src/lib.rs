//! Baritone for Horizon: the crate holds the engine (Baritone's pathing rules, with no game); the game side lives in
//! `game/` and `mixins/`, which the launcher compiles into the game's function copies, and which call this crate as
//! `baritone`.

pub use baritone_engine as engine;

/// The mod's id.
pub const ID: &str = "baritone";

/// The mod's version; keep it equal to `version` in horizon-mod.toml.
pub const VERSION: &str = "0.3.3";

#[derive(Default)]
struct Mod;

/// Empty listeners: the game fires these hooks (whose native twins the mod hooks) only while some mod listens to them. The movement hook is not
/// one of them: its mixin (`on_keys`) runs without a listener, and a listener makes the game hold the sprint off every tick (`keys.sprint_suppressed`),
/// which kills the double tap on forward and the sprint that goes on after the key is let go.
#[mod_api::horizon_mod]
impl mod_api::Hooks for Mod {
    /// The chat box colours and completes `/b ...` and `/baritone ...`: each command is a word, then the rest of the line (what
    /// follows is Baritone's own to read, as before: the line still reaches the mod's command hook first).
    fn register_client_commands(&self, _host: &mut dyn mod_api::ClientHost, event: &mut mod_api::RegisterClientCommandsEvent<'_>) {
        for root in ["b", "baritone"] {
            for (names, _) in engine::command::COMMANDS {
                for name in *names {
                    event.commands.push(mod_api::Command::new(&format!("{root} {name} [args:text]")));
                }
            }
            for name in ["help", "trace"] {
                event.commands.push(mod_api::Command::new(&format!("{root} {name} [args:text]")));
            }
        }
    }
    fn render_level_stage(&self, _host: &dyn mod_api::ClientHost, _event: &mut mod_api::RenderLevelStageEvent<'_>) {}
}
