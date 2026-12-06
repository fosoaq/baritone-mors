# Baritone for Horizon

The mod package of the Mors fork of the Rust port of [Baritone](https://github.com/cabaletta/baritone). The project
README, the license notes and the documentation are in the repository root; this folder is what the launcher builds
(`horizon-mod.toml`).

`/b help` lists the commands. The mod touches no key until a goal is given.

Layout: `src/engine` (Baritone's rules, free of the game, tested with `cargo test -p baritone-engine`), `src/game` (the glue
compiled into the game), `src/mixins` (the hooks).

LGPL-3.0-or-later, see [LICENSE](LICENSE) and [LICENSE-GPL-3.0](LICENSE-GPL-3.0).
