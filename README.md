# Baritone for Horizon (Mors fork)

A Rust port of [Baritone](https://github.com/cabaletta/baritone), the Minecraft pathfinder, running as a native mod
in [Horizon](https://github.com/horizon-rust/horizon), the Rust rewrite of Minecraft: Java Edition 26.3. It is
maintained for [Mors](https://github.com/fosoaq/mors), and it works in plain Horizon with the pinned hooks.

This repository is a fork of [`awake-devel/baritone-rs`](https://github.com/awake-devel/baritone-rs), which wrote the
engine, the method of checking it against upstream, and the first release (pathing, `goto`, mine, follow, explore). This
fork keeps that work and carries on: the builder, farm, elytra flight, waypoints, parkour, swimming and the rest of the
commands, and the packaging Horizon's launcher takes now. Where this fork differs from the original, the history and
[CREDITS.md](CREDITS.md) say so.

## What it does

Type `/b help` in the game for the list. Settings keep upstream's names and defaults (`/b set`).

- **Pathing:** walking, sprinting, jumping up, dropping down, ladders and vines, swimming, parkour (`allowParkour`),
  breaking and placing blocks, bridging, pillaring and digging down, with tool choice, throwaway blocks and water bucket
  falls. Head hitters and simulated sprint jumps (`sprintJumping`) are there and off by default, as upstream.
- **Processes:** `goto` (also to a block name), `goal`, `path`, `mine`, `follow`, `explore`, `farm`, `tunnel` (clears a box with the builder),
  `thisway`, `come`, `surface`, `build`, `elytra`.
- **Builder:** schematics (`.schem`, `.litematic`, `.schematic`), selections (`sel`), map art and "only the selection"
  modes.
- **Elytra:** flies to the goal with fireworks, lands, and can start from the ground by walking off a ledge
  (`elytraAutoJump`). In the nether the terrain past the loaded chunks is predicted from a seed (`elytraNetherSeed`).
  `disconnectOnArrival` leaves the world when the flight ends.
- **Chunk cache and waypoints:** the chunks the client loads are remembered and saved in upstream's region format, so
  paths can go through terrain that is not loaded any more. Waypoints (`death` and `bed` ones are made by themselves) are
  listed with clickable lines.
- **Small commands:** `find`, `render`, `click` (the block under the crosshair), `repack`, `saveall`, `reloadall`, `axis`,
  `pickup`, `version`, `blacklist`, `invert`, `eta`, `pause`, `resume`, `stop`, `forcecancel`.

Not done: drawing the cached chunks that the server no longer sends (it needs a renderer hook in the Horizon fork), region
files of other programs, and `gc`. Every difference from upstream is in [docs/deviations.md](docs/deviations.md).

## How it is checked

Every movement rule gives upstream's answer bit for bit on 22 million cases, whole searches match upstream's node by node on
29,446 searches, Horizon's block facts match Java's on all 35,723 block states, and fixed scenarios pass in the game. The
[port ledger](docs/port-ledger.tsv) lists every upstream method in scope with what became of it (ported, redesigned or
dropped), and `tools/ledger.py` checks it against both sides: no method is left unaccounted for, and every `Class.method`
named in a Rust doc comment exists. The method and its limits are in [docs/PORTING-SAFETY.md](docs/PORTING-SAFETY.md); the
speed measurements are in [docs/BENCHMARK.md](docs/BENCHMARK.md); the test tools are described in
[tools/README.md](tools/README.md).

```
cargo test -p baritone-engine        # the engine, 441 tests, no game needed
python3 tools/ledger.py --upstream <checkout of cabaletta/baritone> check
python3 tools/check_public_tree.py   # nothing private or too large in the tree
```

## Building the mod

The mod is a Horizon native mod (`mod/horizon-mod.toml`) built with horizon-mixins. It pins one Horizon commit
(`horizon = "..."`), and it needs the hooks that commit has, among them `native_leave_world` and `native_reload_chunks`.
Build it into a launcher instance:

```
horizon-launcher native-build mod --instance <instance> --trust-native-code
```

A newer Horizon may need the pin and the hooks updated first.

Layout of `mod/`: `src/engine` (Baritone's rules, free of the game, tested on its own), `src/game` (the glue compiled into
the game), `src/mixins` (the hooks), `horizon-mod.toml`.

## Releasing

Raise `version` in `mod/horizon-mod.toml`, commit, then tag and push:

```sh
git tag -a vX.Y.Z -m "What changed, in a line or two"
git push origin vX.Y.Z
```

The workflow **Release** runs the tests, packs the `.hmod` (`tools/pack_hmod.py`) and attaches it to a GitHub release;
the tag's message becomes the release notes. Mors builds Baritone in from its submodule pin, so a fix reaches players with the next Mors release.

## Upstream

The rules come from [`cabaletta/baritone`](https://github.com/cabaletta/baritone):

| Upstream branch | Commit | Role |
|---|---|---|
| `1.21.4` | `1b8e87cac675d72d8094e2bea1ec7207cdbc971b` | Source of the pathing rules and the elytra code |
| `26.3` | `25111daedf1d59e6a8dfb5a3e61885cdb8d953df` | Reference for game behaviour and block names, the Minecraft version Horizon has |

Each ported file names the upstream file it came from.

## Credits

Baritone is the work of Leijurv, Brady and the many people listed in [CREDITS.md](CREDITS.md). rfresh2 wrote the upstream
change that brought Baritone to Minecraft 26.3. The elytra pathfinder comes from babbaj's nether-pathfinder, through the
Java port by Mattias Rask. The Rust port this fork starts from is by awake-devel.

Bugs in this port belong to this port. Please do not report them to the Baritone project.

## License

Baritone is licensed under the **GNU Lesser General Public License, version 3 or (at your option) any later version**
(`LGPL-3.0-or-later`), and so is this fork, which is a derivative work. The terms are in [LICENSE](LICENSE).

There are two license files because the LGPL is written as additional permissions on top of the GNU General Public License,
version 3, and asks that both texts travel with the program. [LICENSE](LICENSE) is the LGPL, and
[LICENSE-GPL-3.0](LICENSE-GPL-3.0) is the GPL it refers to. Both are the unmodified texts of the Free Software Foundation.
The copies in `mod/` are for the mod package and are identical.

[CREDITS.md](CREDITS.md) has notes on upstream's licensing. The elytra files carry Baritone's LGPL notice, and this project
assumes the same license applies to them: the nether-pathfinder repository had no license file on 2026-11-05, so that is an
assumption and not an explicit grant. The nether terrain generator is written again in Rust (see
[CREDITS.md](CREDITS.md#elytra-pathfinder)). The test data under `mod/src/engine/tests/data` is numbers computed by that
library (ray results and chunk hashes), not code.

## Disclaimer

This is an independent project, not affiliated with or endorsed by the Baritone project, Horizon, Mojang or Microsoft.
Minecraft is a trademark of Mojang Synergies AB. This program comes with no warranty, to the extent permitted by law.
