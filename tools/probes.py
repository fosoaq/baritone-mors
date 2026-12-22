#!/usr/bin/env python3
# baritone-rs test tool. LGPL-3.0-or-later, see LICENSE.
"""Builds and plays the three probe mods of tools/ (`walk-test`, `input-probe`, `break-place-probe`) and judges what they wrote.

  python3 tools/probes.py build TOOL --launcher BIN --sdk DIR --base TAG --pin SHA [--mixins SHA] --instance NAME --stage DIR [--versions DIR]
  python3 tools/probes.py run TOOL --game DIR --resources DIR --out DIR [--report FILE]
  python3 tools/probes.py judge TOOL --out DIR                      judge files of an earlier run

`build` copies the tool's folder to a stage folder, puts the given Horizon commit (and the horizon-mixins commit) in its manifest in place of the
one in the repository, and runs the launcher's `native-build` for the developer base of that commit with the SDK of that commit. It prints the
name of the version it made (and its folder with --versions). The probes pin the game's private fields, so a probe built for one commit is not
run on another: the commit always comes from the caller (the Mors workspace reads it from the pin it builds), never from this file.

`run` starts one game offscreen with `horizon-ctl launch` (--game is the folder of the version `build` made; --resources is the prepared 26.3 game
folder of the same base) in a new world named `probe-...` with its own home and folder under --out, builds the probe's platform through the
single-player console (`horizon-ctl command`), starts the probe with its chat command, waits for its files, closes the game by its PID (also on
failure) and judges the files. One game at a time on the machine; the caller takes care of that. The probes run in a creative world only for its
cheats: each sets survival itself.
"""
import argparse
import csv
import importlib.util
import json
import os
import re
import shutil
import statistics
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
TOOLS = ("walk-test", "input-probe", "break-place-probe")

# The stone platform every probe stands on: 71 x 71 at y 99, the air above it, and the chunks kept loaded. Each fill is within the server's 32768 blocks.
PLATFORM = [
    "difficulty peaceful",
    "gamerule spawn_mobs false",
    "time set day",
    "weather clear",
    "forceload add 970 970 1060 1060",
    "fill 980 99 980 1050 99 1050 stone",
    "fill 980 100 980 1050 105 1050 air",
    "fill 980 106 980 1050 111 1050 air",
]


def load_l3():
    """`Game` (one game of the harness, started and closed by PID) and the console's "not ready" words come from the L3 driver."""
    spec = importlib.util.spec_from_file_location("l3_run", os.path.join(HERE, "l3", "run.py"))
    module = importlib.util.module_from_spec(spec)
    sys.path.insert(0, os.path.join(HERE, "l3"))
    spec.loader.exec_module(module)
    return module


# ---------------------------------------------------------------- build

def stage_tool(tool, stage, pin, mixins):
    """Copies the tool's folder into `stage/<tool>` with the commit it is to be built for in its manifest."""
    dest = os.path.join(stage, tool)
    shutil.rmtree(stage, ignore_errors=True)
    shutil.copytree(os.path.join(HERE, tool), dest, ignore=shutil.ignore_patterns("target", "dist", ".horizon"))
    manifest = os.path.join(dest, "horizon-mod.toml")
    with open(manifest) as f:
        text = f.read()
    text, n = re.subn(r'(?m)^horizon = ".*"$', f'horizon = "{pin}"', text)
    if n != 1:
        raise SystemExit(f"{manifest}: no `horizon = ` line to put the pin in")
    if mixins:
        text, n = re.subn(r'(?m)^mixins = ".*"$', f'mixins = "{mixins}"', text)
        if n != 1:
            raise SystemExit(f"{manifest}: no `mixins = ` line")
    with open(manifest, "w") as f:
        f.write(text)
    return dest


def build(args):
    stage_tool(args.tool, args.stage, args.pin, args.mixins)
    env = dict(os.environ, HORIZON_LAUNCHER_DEVELOPER_SDK=os.path.abspath(args.sdk))
    cmd = [args.launcher, "native-build", args.stage, "--version", args.base, "--trust-native-code"]
    if args.instance:
        cmd += ["--instance", args.instance]
    r = subprocess.run(cmd, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True)
    sys.stderr.write(r.stdout + r.stderr)
    made = re.findall(r"native-[0-9a-f]{7}-[0-9a-f]+", r.stdout + r.stderr)
    if r.returncode != 0 or not made:
        raise SystemExit(f"native-build of {args.tool} failed (exit {r.returncode})")
    print(os.path.join(args.versions, made[-1]) if args.versions else made[-1])


# ---------------------------------------------------------------- playing

def prepare_world(game, l3, lines):
    """One console line at a time; a line the server cannot do yet (the chunks are still being made) is tried again."""
    for line in lines:
        for _ in range(400):
            answer = game.console(line)
            if not any(w in answer for w in l3.NOT_READY):
                break
            game.ctl("wait", 4)
        else:
            raise RuntimeError(f"console line never accepted: {line}")
    game.ctl("wait", 40)


def stand_still(game, timeout_polls=600):
    """The player is on the ground with no screen open, 20 polls in a row."""
    stable = 0
    for _ in range(timeout_polls):
        st = game.state(quiet=True) or {}
        pl = st.get("player") or {}
        stable = stable + 1 if pl.get("on_ground") and st.get("screen") == "playing" else 0
        if stable >= 20:
            return
        if st.get("screen") == "dead":
            game.ctl("respawn")
        game.ctl("wait", 2)
    raise RuntimeError("the player never stood still on the ground")


def wait_file(game, l3, path, timeout_s):
    """Waits for a file the probe writes when it is done; gives up when the game's own process is gone."""
    started = time.time()
    while time.time() - started < timeout_s:
        if os.path.exists(path):
            return True
        if game.pid and not l3.alive(int(game.pid)):
            return os.path.exists(path)
        time.sleep(1)
    return False


SETUP = {
    # tool: (the env var that switches the probe on, the chat command that starts it, the file it writes last, the longest wait in seconds)
    "walk-test": ("BARITONE_WALK_LOG", "baritonewalk", "walk.csv", 300),
    "input-probe": ("BARITONE_PROBE_DIR", "baritoneprobe", "probe-console.txt", 900),
    "break-place-probe": ("BARITONE_BP_DIR", "baritonebp", "summary.txt", 1500),
}


def play(args):
    l3 = load_l3()
    out = os.path.abspath(args.out)
    if os.path.exists(out) and os.listdir(out):
        raise SystemExit(f"{out} is not empty; use a new folder")
    os.makedirs(out, exist_ok=True)
    variable, command, last_file, patience = SETUP[args.tool]
    world = "probe-" + args.tool
    game = l3.Game(args.game, args.resources, out, world, args.seed)
    game.env.pop("BARITONE_RS_L3_DIR", None)
    game.env[variable] = os.path.join(out, last_file) if args.tool == "walk-test" else out
    status = "finished"
    try:
        game.start()
        # An offscreen window never has the focus: the game must not pause for that.
        game.ctl("options-set", "pauseOnLostFocus", "false")
        game.ctl("wait", 20)
        prepare_world(game, l3, PLATFORM)
        if args.tool == "walk-test":
            # The course: a platform with a one-block step at (1018, 100, 1024).
            game.console("setblock 1018 100 1024 stone")
        game.console("gamemode survival @p")
        start = {"walk-test": "tp @p 1000.5 100 1000.5", "input-probe": "tp @p 1000.5 100 985.5", "break-place-probe": "tp @p 1000.5 100 1000.5"}[args.tool]
        game.console(start)
        stand_still(game)
        game.ctl("chat", "/" + command)
        if not wait_file(game, l3, os.path.join(out, last_file), patience):
            status = f"the probe wrote no {last_file} in {patience} s"
    except Exception as e:  # the game is closed below whatever happened
        status = f"failed: {e}"
    finally:
        game.stop()
    print("game:", status, flush=True)
    return status


# ---------------------------------------------------------------- judging

def read_csv(path):
    with open(path) as f:
        return list(csv.DictReader(f))


def judge_walk(out):
    """The course is done when the walker's next waypoint passed the last one (5 of 5): the file's last row says 5."""
    path = os.path.join(out, "walk.csv")
    if not os.path.exists(path):
        return {"tool": "walk-test", "status": "fail", "failed_checks": ["no walk.csv"]}
    rows = read_csv(path)
    last = rows[-1]
    checks = {"walked all five waypoints": int(last["waypoint"]) == 5, "within 1200 ticks": len(rows) <= 1200}
    return {
        "tool": "walk-test", "ticks": len(rows), "waypoints_reached": int(last["waypoint"]),
        "end": [round(float(last[k]), 3) for k in ("x", "y", "z")],
        "status": "pass" if all(checks.values()) else "fail", "failed_checks": [k for k, v in checks.items() if not v],
    }


# What the movement hook is expected to give, in blocks per second (docs/PLAN.md, "Walking with the chat open"), and the allowed spread.
WALK, SPRINT, SNEAK = 4.32, 5.61, 1.29


def expected_speed(trial):
    if "idle_control" in trial:
        return 0.0
    if "jump" in trial:
        return None
    if "sneak" in trial:
        return SNEAK
    if "sprint_key" in trial:
        return SPRINT
    if "sprint_flag" in trial:
        # `set_sprinting(true)` from the tick hook alone: with a mod listening to the movement hook the game stops the sprint again each tick.
        return WALK
    return WALK


def judge_input(out):
    path = os.path.join(out, "probe.csv")
    if not os.path.exists(path):
        return {"tool": "input-probe", "status": "fail", "failed_checks": ["no probe.csv"]}
    rows = read_csv(path)
    trials = {}
    for r in rows:
        trials.setdefault(r["trial"], []).append(r)
    results = []
    for name, rs in trials.items():
        drive = [r for r in rs if r["phase"] == "drive"]
        speeds = [float(r["hspeed_bps"]) for r in drive[5:]]
        speed = statistics.median(speeds) if speeds else 0.0
        moved = ((float(drive[-1]["x"]) - float(drive[0]["x"])) ** 2 + (float(drive[-1]["z"]) - float(drive[0]["z"])) ** 2) ** 0.5 if drive else 0.0
        want = expected_speed(name)
        screen = rs[0]["screen"] if rs else ""
        settled = [r for r in rs if r["phase"] == "drive"]
        checks = {
            "the hook ran once every tick": all(int(r["hook_calls"]) == 1 for r in rs[1:]),
            # What the game itself read before the hook is zero with a screen open (it gives no movement then).
            "the game read no movement with a screen open": all(float(r["game_forward"]) == 0 and float(r["game_strafe"]) == 0 for r in settled) if "playing" not in name else True,
        }
        if want is None:
            checks["moved"] = moved > 3.0
        elif want == 0.0:
            checks["did not move"] = moved < 0.05
        else:
            checks[f"speed {want} +- 12%"] = abs(speed - want) <= 0.12 * want
        results.append({"trial": name, "speed_bps": round(speed, 2), "moved_blocks": round(moved, 2), "failed_checks": [k for k, v in checks.items() if not v]})
    failed = [r for r in results if r["failed_checks"]]
    return {"tool": "input-probe", "trials": results, "status": "fail" if failed else "pass", "failed_checks": [f"{r['trial']}: {c}" for r in failed for c in r["failed_checks"]]}


def parse_summary(text):
    """`RESULT name kind=Break chat=false swap=true client_tick=Some(16) ...` lines as {name: {field: value}}."""
    results = {}
    for line in text.splitlines():
        if not line.startswith("RESULT "):
            continue
        name, *fields = line.split()[1:]
        d = {}
        for f in fields:
            k, _, v = f.partition("=")
            m = re.fullmatch(r"Some\((\d+)\)", v)
            d[k] = int(m.group(1)) if m else (None if v == "None" else v)
        results[name] = d
    return results


# The ticks the client saw the result after, from the measurement of 2026-11 (docs/PLAN.md, "Breaking and placing"), and how far a run may be from it.
BREAK_PLACE = {
    "break_dirt_hand_playing": (16, 4), "break_dirt_hand_chat": (20, 4),
    "break_stone_pick_playing": (14, 4), "break_stone_pick_chat": (13, 4),
    "break_stone_hand_playing": (157, 8), "break_stone_hand_chat": (156, 8),
    "place_floor_playing": (4, 2), "place_floor_chat": (4, 2),
    "bucket_playing": (4, 2), "bucket_chat": (4, 2),
}
# With the chat open and the screen left alone nothing may happen (the controls).
NOTHING = ("break_stone_pick_chat_noswap", "place_floor_chat_noswap", "pillar_chat_noswap")
PLACED = ("pillar_playing", "pillar_chat")


def judge_break_place(out):
    path = os.path.join(out, "summary.txt")
    if not os.path.exists(path):
        return {"tool": "break-place-probe", "status": "fail", "failed_checks": ["no summary.txt"]}
    with open(path) as f:
        res = parse_summary(f.read())
    checks, seen = {}, {}
    for name, (ticks, spread) in BREAK_PLACE.items():
        r = res.get(name)
        got = r["client_tick"] if r else None
        seen[name] = {"client_tick": got, "server_tick": r["server_tick"] if r else None}
        checks[f"{name}: client tick {ticks} +- {spread}"] = got is not None and abs(got - ticks) <= spread
        # the server has it at most two ticks after the client
        checks[f"{name}: the server agrees"] = bool(r) and r["server_tick"] is not None and got is not None and 0 <= r["server_tick"] - got <= 2
    for name in NOTHING:
        r = res.get(name)
        seen[name] = {"client_tick": r["client_tick"] if r else None, "server_tick": r["server_tick"] if r else None}
        checks[f"{name}: nothing happens"] = bool(r) and r["client_tick"] is None and r["server_tick"] is None
    for name in PLACED:
        r = res.get(name)
        seen[name] = {"client_tick": r["client_tick"] if r else None, "server_tick": r["server_tick"] if r else None}
        checks[f"{name}: a block is placed under the feet"] = bool(r) and r["client_tick"] is not None and r["server_tick"] is not None
    # The slot trials ask the server which slot it holds after each switch (1, 2, 8 (empty), 0), also with the chat open and no swap.
    slots = []
    console = os.path.join(out, "probe-console.txt")
    if os.path.exists(console):
        with open(console) as f:
            slots = [int(m.group(1)) for m in re.finditer(r"SelectedItemSlot -> .*entity data: (\d+)", f.read())]
    for i, name in enumerate(("slot_playing", "slot_chat_swap", "slot_chat_noswap")):
        checks[f"{name}: the server held slots 1, 2, 8, 0"] = name in res and slots[i * 4:i * 4 + 4] == [1, 2, 8, 0]
    checks["all 18 trials ran"] = len(res) == 18
    failed = [k for k, v in checks.items() if not v]
    return {"tool": "break-place-probe", "trials": seen, "status": "fail" if failed else "pass", "failed_checks": failed}


JUDGES = {"walk-test": judge_walk, "input-probe": judge_input, "break-place-probe": judge_break_place}


def revision_of(folder):
    found = re.search(r"native-([0-9a-f]{7,40})-", os.path.basename(os.path.abspath(folder)))
    return found.group(1) if found else None


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    b = sub.add_parser("build")
    b.add_argument("tool", choices=TOOLS)
    b.add_argument("--launcher", required=True)
    b.add_argument("--sdk", required=True, help="the prebuilt SDK of the pin")
    b.add_argument("--base", required=True, help="the developer base of the pin (developer-<digest>)")
    b.add_argument("--pin", required=True, help="the full commit of the game the probe is built for")
    b.add_argument("--mixins", help="the horizon-mixins commit, when the pin uses another one than the manifest")
    b.add_argument("--instance", help="the instance that gets the build (a spare one: native-build selects the build for it)")
    b.add_argument("--stage", required=True, help="a folder for the staged copy")
    b.add_argument("--versions", help="the launcher's versions folder: then the folder of the build is printed")
    r = sub.add_parser("run")
    r.add_argument("tool", choices=TOOLS)
    r.add_argument("--game", required=True)
    r.add_argument("--resources", required=True)
    r.add_argument("--out", required=True)
    r.add_argument("--seed", type=int, default=1)
    r.add_argument("--report", help="write the judgement here (metadata only)")
    j = sub.add_parser("judge")
    j.add_argument("tool", choices=TOOLS)
    j.add_argument("--out", required=True)
    args = ap.parse_args()
    if args.cmd == "build":
        build(args)
        return
    status = "judged earlier files"
    if args.cmd == "run":
        status = play(args)
    verdict = JUDGES[args.tool](os.path.abspath(args.out))
    verdict["run"] = status
    if args.cmd == "run":
        verdict["horizon_revision"] = revision_of(args.game)
    print(json.dumps(verdict, indent=1))
    with open(os.path.join(args.out, "judgement.json"), "w") as f:
        json.dump(verdict, f, indent=1)
    if args.cmd == "run" and args.report:
        with open(args.report, "w") as f:
            json.dump(verdict, f, indent=1)
            f.write("\n")
    sys.exit(0 if verdict["status"] == "pass" and status in ("finished", "judged earlier files") else 1)


if __name__ == "__main__":
    main()
