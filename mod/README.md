# Baritone for Horizon (our fork)

A Rust port of [Baritone](https://github.com/cabaletta/baritone), the Minecraft pathfinder, for
[Horizon](https://playhorizon.dev) (Minecraft: Java Edition 26.3), as a native mod of its own. Forked from
[baritone-rs](https://github.com/awake-devel/baritone-rs) (LGPL-3.0-or-later) and brought to the commit the Mors
developer base is built on (`07e0b8c7b92d`), with the packaging Horizon's launcher takes now (`horizon-mod.toml`).

`/b goto <x y z | block>`, `/b mine <block>`, `/b follow`, `/b explore`, `/b goal`, `/b path`, `/b eta`,
`/b set`, `/b stop`; `/b help` lists them. It touches no key until a goal is given.

Layout: `src/engine` (Baritone's rules, game-free, tested on its own), `src/game` (the glue compiled into the
game: `runtime.rs`, `facts.rs`), `src/mixins` (the hooks), `horizon-mod.toml`. Differences from baritone-rs:
no registry dependency (`src/engine/src/cache/gzip.rs` has its own deflate), a mod fluid is treated as lava,
the path is drawn through the world view's geometry, the movement keys go through `mod_movement_keys`. Tab
completion after `/b` is not ported yet (it needed a seam in the command crate).
