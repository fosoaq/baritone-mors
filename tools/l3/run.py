#!/usr/bin/env python3
# baritone-rs test tool. LGPL-3.0-or-later, see LICENSE.
"""L3: plays the scenarios of scenarios.py in the game and judges what the mod recorded.

  python3 tools/l3/run.py --game DIR --resources DIR --out DIR [--only NAME_PREFIX ...] [--no-far] [--world NAME]    play the scenarios, then judge
  python3 tools/l3/run.py --out DIR --judge-only                                                                      judge files from an earlier run

This script starts one game offscreen with `horizon-ctl launch` (--game is the folder of a Horizon version that holds `horizon-ctl` and has
the mod built in; --resources is the prepared 26.3 game folder), in its own home and folder under <out>/game, with a new world. It builds each
scenario's area and puts the player in place through the single-player console (`horizon-ctl command`), opens the chat with a key when the
scenario wants it, and starts a record with `/b l3 begin`. The mod (mod/src/game/runtime.rs, "L3 recorder", only when BARITONE_RS_L3_DIR is
set) plays the scenario's events at their ticks (read from a file this script writes), records one row per tick and the paths, searches and
chat lines, and judges nothing; this script applies the pass criteria. The game is closed by its PID when the run is over, also on failure. Nothing goes to the desktop. The world is new each
time and nothing of it is committed.

One game at a time on the machine; the caller takes care of that. Writes <out>/judgement.json (everything) and, with --report FILE, a
metadata-only summary for reports/.
"""
import argparse
import csv
import datetime
import json
import math
import os
import signal
import re
import statistics
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import scenarios  # noqa: E402

REVISION_FROM_FOLDER = re.compile(r"native-([0-9a-f]{7,40})-")


# ---------------------------------------------------------------- driving the game

class Game:
    """One game of the harness: started and closed by this script, driven through `horizon-ctl`.

    The game runs offscreen in its own home and folder under `<out>/game`, with its own control socket: nothing of any other game is touched."""

    def __init__(self, build, resources, out, world, seed):
        self.build = os.path.abspath(build)
        self.ctl_bin = os.path.join(self.build, "horizon-ctl")
        self.resources = os.path.abspath(resources)
        self.out = out
        self.world = world
        self.seed = seed
        self.dir = os.path.join(out, "game")
        self.env = dict(os.environ, HORIZON_HOME=os.path.join(self.dir, "home"), HORIZON_CONTROL=os.path.join(self.dir, "ctl.sock"),
                        HORIZON_NO_AUDIO="1", BARITONE_RS_L3_DIR=out)
        self.launcher = None
        self.pid = None

    def start(self, timeout_s=240):
        os.makedirs(os.path.join(self.dir, "home"), exist_ok=True)
        log = open(os.path.join(self.dir, "out.log"), "w")
        # Creative only for its cheats: a world without them answers the scenarios' chat commands (the mod sends its console lines as chat) with
        # "Unknown command". Every scenario sets survival first.
        # The game keeps its saves, options and the mod's data in its working folder: this run's own.
        self.launcher = subprocess.Popen([self.ctl_bin, "launch", "--world", self.world, "--seed", str(self.seed), "--creative", "--wait", "--offscreen", "--resources", self.resources],
                                         cwd=self.dir, env=self.env, stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
        started = time.time()
        while time.time() - started < timeout_s:
            if self.launcher.poll() not in (None, 0):
                raise RuntimeError(f"the game did not start (horizon-ctl launch exited with {self.launcher.returncode}); see {self.dir}/out.log")
            state = self.state(quiet=True)
            if state and state.get("player"):
                # The game's own PID, as it reports it: this script closes exactly that process.
                self.pid = (state.get("launch") or {}).get("pid")
                return
            time.sleep(2)
        raise RuntimeError(f"the game did not answer in {timeout_s} s; see {self.dir}/out.log")

    def ctl(self, *args, timeout=60, quiet=False):
        """Runs one ctl command; returns its stdout text (the reply, JSON for most), or None when it failed and `quiet` is set."""
        try:
            r = subprocess.run([self.ctl_bin, "--timeout", str(timeout), *map(str, args)], cwd=self.dir, env=self.env, capture_output=True, text=True, timeout=timeout + 15)
        except subprocess.TimeoutExpired:
            if quiet:
                return None
            raise
        text = r.stdout.strip() if r.returncode == 0 else r.stdout.strip() + r.stderr.strip()
        if r.returncode != 0 and quiet:
            return None
        return text

    def state(self, quiet=False):
        text = self.ctl("state", quiet=quiet)
        try:
            return json.loads(text) if text else None
        except ValueError:
            return None

    def console(self, line):
        """A server command through the single-player console (what `horizon-ctl command` does); returns the server's answer."""
        return self.ctl("command", line)

    def stop(self):
        """Closes the game this script started: by its own command, then by PID, then by force."""
        if self.launcher is None:
            return
        try:
            self.ctl("quit", timeout=30, quiet=True)
        except Exception:
            pass
        pids = {int(p) for p in (self.pid, self.launcher.pid) if p}
        for _ in range(30):
            if not any(alive(p) for p in pids):
                break
            time.sleep(1)
        for sig in (signal.SIGTERM, signal.SIGKILL):
            for p in pids:
                if alive(p):
                    try:
                        os.kill(p, sig)
                    except ProcessLookupError:
                        pass
            time.sleep(2)
        try:
            self.launcher.wait(timeout=10)
        except subprocess.TimeoutExpired:
            pass


def alive(pid):
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True


NOT_READY = ("not loaded", "isn't loaded", "outside of the world", "unloaded")


def wait_record(game, name, timeout_s):
    """Waits until the mod has written the record `name` (its line in l3-result.txt comes last)."""
    started = time.time()
    while time.time() - started < timeout_s:
        if record_done(game.out, name):
            return True
        time.sleep(0.5)
    return False


def record_done(out, name):
    path = os.path.join(out, "l3-result.txt")
    if not os.path.exists(path):
        return False
    with open(path) as f:
        return any(line.startswith("{") and json.loads(line).get("name") == name for line in f)


def events_text(events):
    """The scenario's events for the mod, one per line: `TICK<TAB>KIND<TAB>TEXT`, in tick order. The mod plays them at their ticks, so their timing
    does not depend on this script. (The chat is opened before the record starts: see `play_scenario`.)"""
    lines = []
    for e in sorted(events, key=lambda e: e["t"]):
        if "console" in e:
            lines.append(f"{e['t']}\tconsole\t{e['console']}")
        elif "set" in e:
            lines.append(f"{e['t']}\tset\t{e['set']}")
        elif "command" in e:
            lines.append(f"{e['t']}\tcommand\t{e['command']}")
        elif "probe" in e:
            lines.append(f"{e['t']}\tprobe\t{e['probe'][0]} {e['probe'][1]}")
        elif e.get("rebase"):
            lines.append(f"{e['t']}\trebase\t")
        elif e.get("chat") != "open":
            raise ValueError(f"an event the mod does not know: {e}")
    return "\n".join(lines) + ("\n" if lines else "")


def play_scenario(game, sc, timeout_s):
    """Builds the area, puts the player at the start, plays the events. Returns an error text, or None when the mod recorded the run."""
    name = sc["name"]
    # Back to a plain state: no screen, the keys up, alive, survival and day (a death or a chat of the last scenario must not carry over).
    for _ in range(3):
        st = game.state() or {}
        if st.get("screen") == "dead":
            game.ctl("respawn")
        elif st.get("screen") not in (None, "playing"):
            game.ctl("close")
        game.ctl("wait", 5)
    game.ctl("release")
    for line in ["difficulty peaceful", "gamemode survival", "time set day", "weather clear"]:
        game.console(line)
    # One line at a time. A line the server cannot do yet because the chunks are still being made is tried again.
    for line in sc["prep"]:
        for attempt in range(400):
            answer = game.console(line)
            if not any(w in answer for w in NOT_READY):
                break
            game.ctl("wait", 4)
        else:
            return f"prep line never accepted: {line}"
    game.ctl("wait", 40)
    game.console("time set day")
    if sc["tp"]:
        game.console(sc["tp"])
    # Calm: on the ground, not sprinting, the screen playing, the chunks of the start loaded; 30 polls in a row.
    stable = 0
    for _ in range(900):
        st = game.state(quiet=True) or {}
        pl = st.get("player") or {}
        calm = bool(pl.get("on_ground")) and st.get("screen") == "playing" and chunks_ready(game, sc)
        stable = stable + 1 if calm else 0
        if st.get("screen") == "dead":
            game.ctl("respawn")
        if stable >= 30:
            break
        game.ctl("wait", 2)
    else:
        return "the player never stood still on the ground with the chunks loaded"
    if sc.get("slot") is not None:
        game.ctl("select", int(sc["slot"]) + 1)
    if any(e.get("chat") == "open" for e in sc["events"]):
        # The chat is open when the walk begins (the scenarios say tick 2; nothing in them depends on the difference).
        game.ctl("key", "t", "tap")
        game.ctl("wait", 3)
        if (game.state() or {}).get("screen") != "chat":
            return "the chat did not open"
    with open(os.path.join(game.out, name + ".events"), "w") as f:
        f.write(events_text(sc["events"]))
    watch = " ".join(str(v) for v in sc["watch"]) if sc.get("watch") else ""
    game.ctl("chat", f"/b l3 begin {name} {sc['end']} {sc['stop_when'] or 'never'} {watch}".rstrip())
    if not wait_record(game, name, sc["end"] * 3 / 20 + 300):
        return "the mod did not finish the record"
    # Hand everything back for the next scenario: the settings the scenario changed, the chat, the path.
    for c in sc.get("after") or []:
        game.ctl("chat", "/" + c)
    game.ctl("chat", "/b stop")
    game.ctl("wait", 5)
    return None


def chunks_ready(game, sc):
    """The columns the scenario waits for are loaded (`block` says so for any height)."""
    for x, z in sc.get("wait_loaded") or []:
        try:
            if not json.loads(game.ctl("block", int(x), 64, int(z), quiet=True) or "{}").get("loaded"):
                return False
        except ValueError:
            return False
    return True


# ---------------------------------------------------------------- reading what the mod wrote

def read_rows(path):
    with open(path) as f:
        return list(csv.DictReader(f))


def fnum(r, k):
    return float(r[k])


def read_meta(out):
    metas = {}
    with open(os.path.join(out, "l3-result.txt")) as f:
        for line in f:
            line = line.strip()
            if line.startswith("{"):
                m = json.loads(line)
                metas[m["name"]] = m
    return metas


def read_kv_lines(path):
    rows = []
    if not os.path.exists(path):
        return rows
    for line in open(path):
        d = {}
        for part in line.split():
            if "=" in part:
                k, v = part.split("=", 1)
                d[k] = v
        if d:
            rows.append(d)
    return rows


def stop_at(chk, notes):
    """The tick the mod was given `b stop`: the notes have it. The scenario's own tick is where the script meant to send it."""
    want = chk["stop_tick"]
    ticks = [t for t, kind, text in notes if kind == "command" and text.split()[1:2] == ["stop"] and want - 5 <= t <= want + 5]
    return ticks[0] if ticks else want


def read_notes(path):
    notes = []
    if os.path.exists(path):
        for line in open(path):
            parts = line.rstrip("\n").split("\t", 2)
            if len(parts) == 3:
                notes.append((int(parts[0]), parts[1], parts[2]))
    return notes


# Blocks per tick above which a driven tick counts as sprinting (walking 0.216, sprinting 0.281).
SPRINT_TICK_MIN = 0.25


def speed(a, b):
    return math.hypot(fnum(b, "x") - fnum(a, "x"), fnum(b, "z") - fnum(a, "z"))


# ---------------------------------------------------------------- measurements

def movement_groups(rows):
    """Consecutive rows of one movement (kind, source, destination): actual ticks against the estimated cost."""
    groups = []
    for r in rows:
        if r["mk"] in ("0", ""):
            continue
        key = (r["mk"], r["msx"], r["msy"], r["msz"], r["mdx"], r["mdy"], r["mdz"])
        if groups and groups[-1]["key"] == key:
            groups[-1]["ticks"] += 1
        else:
            groups.append({"key": key, "kind": r["mk"], "est": float(r["mcost"]), "ticks": 1, "first": int(r["t"]), "water": False})
        if r.get("water") == "1":
            groups[-1]["water"] = True
    return groups


def per_movement(rows):
    groups = movement_groups(rows)
    kinds = {}
    for g in groups:
        k = kinds.setdefault(g["kind"] + (" (touching water)" if g["water"] else ""), {"count": 0, "estimated_ticks": 0.0, "actual_ticks": 0})
        k["count"] += 1
        k["estimated_ticks"] += g["est"]
        k["actual_ticks"] += g["ticks"]
    for k in kinds.values():
        k["estimated_ticks"] = round(k["estimated_ticks"], 2)
        k["ratio_actual_over_estimated"] = round(k["actual_ticks"] / k["estimated_ticks"], 3) if k["estimated_ticks"] else None
    est = sum(g["est"] for g in groups)
    act = sum(g["ticks"] for g in groups)
    return {
        "movements": len(groups),
        "estimated_ticks_total": round(est, 2),
        "actual_ticks_total": act,
        "ratio_actual_over_estimated": round(act / est, 3) if est else None,
        "by_kind": kinds,
    }


def stats(values):
    if not values:
        return None
    v = sorted(values)
    return {"n": len(v), "mean": round(statistics.fmean(v), 1), "median": round(statistics.median(v), 1),
            "p95": round(v[min(len(v) - 1, int(len(v) * 0.95))], 1), "max": round(v[-1], 1)}


def timing(out, name, rows, command_tick):
    searches = [s for s in read_kv_lines(os.path.join(out, name + ".searches.txt"))]
    snaps = read_kv_lines(os.path.join(out, name + ".snapshots.txt"))
    tick_us = [float(r["tick_us"]) for r in rows if command_tick is None or int(r["t"]) > command_tick]
    return {
        "searches": len(searches),
        "search_micros": stats([float(s["micros"]) for s in searches]),
        "search_results": sorted({s["kind"] for s in searches}),
        "snapshots": len(snaps),
        "snapshot_micros": stats([float(s["micros"]) for s in snaps]),
        "snapshot_chunks": stats([float(s["chunks"]) for s in snaps]),
        "mod_tick_micros": stats(tick_us),
    }



# ---------------------------------------------------------------- blocks: the plan against what was done

AIR = ("minecraft:air", "minecraft:cave_air", "minecraft:void_air")


def is_air(n):
    return n in AIR


def is_water(n):
    return n in ("minecraft:water", "minecraft:flowing_water")


def parse_cells(text):
    return {tuple(int(v) for v in c.split(",")) for c in text.split(";") if c}


def read_plan(path):
    """Per segment line of <name>.segments.txt: the cells to break and to place that the path meant when it was made."""
    plans = []
    if os.path.exists(path):
        for line in open(path):
            d = {}
            for part in line.split():
                if "=" in part and not part.startswith("movements_list"):
                    k, v = part.split("=", 1)
                    d[k] = v
            if "to_break" in d or "to_place" in d:
                plans.append({"break": parse_cells(d.get("to_break", "")), "place": parse_cells(d.get("to_place", ""))})
    return plans


def read_changes(meta):
    """The changed cells of the watch box: (x, y, z) -> (before, after)."""
    out = {}
    for line in meta.get("all_changes") or []:
        pos, change = line.split(": ", 1)
        before, after = change.split(" -> ")
        out[tuple(int(v) for v in pos.split(","))] = (before, after)
    return out


def hotbar_items(text):
    """'0:iron_pickaxe x1 d3; 1:cobblestone x64 d0' -> {item: (count, damage)} (the first stack of each item)."""
    out = {}
    for part in (text or "").split("; "):
        if not part:
            continue
        slot, rest = part.split(":", 1)
        item, count, dmg = rest.split(" ")
        out.setdefault(item, (int(count[1:]), int(dmg[1:])))
    return out


def hotbar_total(text, item):
    """The count of an item over all the stacks of a hotbar text."""
    total = 0
    for part in (text or "").split("; "):
        if not part:
            continue
        _, rest = part.split(":", 1)
        name, count, _ = rest.split(" ")
        if name == item:
            total += int(count[1:])
    return total


def judge_blocks(res, chk, meta, plans):
    """Checks of a scenario that is allowed to change blocks (chk has "plan"): every change was planned, every planned cell was
    done, the counts are the expected ones, nothing else changed. Water cells are transient (a bucket's water), counted apart."""
    ok = res["checks"]
    changes = read_changes(meta)
    broken = {c for c, (b, a) in changes.items() if not is_air(b) and not is_water(b) and (is_air(a) or is_water(a))}
    placed = {c for c, (b, a) in changes.items() if (is_air(b) or is_water(b)) and not is_air(a) and not is_water(a)}
    water = {c for c, (b, a) in changes.items() if c not in broken and c not in placed and (is_water(b) or is_water(a))}
    other = set(changes) - broken - placed - water
    res["blocks"] = {"broken": len(broken), "placed": len(placed), "water_cells": len(water), "other": sorted(other)[:8], "segments": len(plans)}
    union_break = set().union(*[p["break"] for p in plans]) if plans else set()
    union_place = set().union(*[p["place"] for p in plans]) if plans else set()
    ok["every broken block was in a plan's toBreak"] = broken <= union_break
    ok["every placed block was in a plan's toPlace"] = placed <= union_place
    if plans and not chk.get("last_path_may_be_unused"):
        # The last path was made from what was left to do, so all of it was done. An earlier one may have been replaced.
        # (Not for `mine`: the path to the next ore is made while the last ore is being broken, and the process ends before it is walked.)
        ok["every toBreak cell of the last path was broken"] = plans[-1]["break"] <= broken
        ok["every toPlace cell of the last path was placed"] = plans[-1]["place"] <= placed
    want = chk["plan"]
    if isinstance(want["break"], list):
        lo, hi = want["break"]
        ok[f"broke {lo} to {hi} blocks"] = lo <= len(broken) <= hi
    else:
        ok[f"broke exactly {want['break']} blocks"] = len(broken) == want["break"]
    if isinstance(want["place"], list):
        lo, hi = want["place"]
        ok[f"placed {lo} to {hi} blocks"] = lo <= len(placed) <= hi
    else:
        ok[f"placed exactly {want['place']} blocks"] = len(placed) == want["place"]
    ok["no other block changed" + (" (but water)" if chk.get("water_ok") else "")] = not other and (chk.get("water_ok") or not water)
    if "water_ok" in chk and water:
        res["notes"].append(f"{len(water)} water cells differ from the start at the end (a bucket's water, still flowing or settled)")
    start, end = hotbar_items(meta.get("hotbar_start")), hotbar_items(meta.get("hotbar_end"))
    res["hotbar_start"], res["hotbar_end"] = meta.get("hotbar_start"), meta.get("hotbar_end")
    for item, delta in (chk.get("stack_delta") or {}).items():
        ok[f"{item} count changed by {delta}"] = item in start and item in end and end[item][0] - start[item][0] == delta
    for item, dmg in (chk.get("tool_damage") or {}).items():
        ok[f"{item} lost {dmg} durability"] = item in start and item in end and end[item][1] - start[item][1] == dmg
    if chk.get("tool_damage_equals_broken"):
        item = chk["tool_damage_equals_broken"]
        ok[f"{item} lost one durability per block broken ({len(broken)})"] = item in start and item in end and end[item][1] - start[item][1] == len(broken)
    for item in chk.get("hotbar_end_has") or []:
        ok[f"{item} in the hotbar at the end"] = item in end
    # The slot: upstream never puts it back (docs/deviations.md D32), so this is reported, not judged.
    res["slot_start"], res["slot_end"] = meta.get("slot_start"), meta.get("slot_end")
    res["slot_restored_after_the_path"] = meta.get("slot_start") == meta.get("slot_end")


# ---------------------------------------------------------------- the pass criteria

def judge(out, sc, meta):
    name = sc["name"]
    chk = sc["check"]
    res = {"scenario": name, "chat": sc["chat"], "kind": chk["kind"], "checks": {}, "notes": []}
    if meta is None:
        res.update(status="not run", notes=["the mod recorded nothing for this scenario"])
        return res
    if meta.get("setup_error"):
        res.update(status="setup failed", notes=[meta["setup_error"]])
        return res
    csv_path = os.path.join(out, name + ".csv")
    rows = read_rows(csv_path) if os.path.exists(csv_path) else []
    if not rows:
        res.update(status="not run", notes=["no rows"])
        return res
    ok = res["checks"]
    cmd = meta.get("command_tick")
    first, last = rows[0], rows[-1]
    res["ticks"] = meta["ticks"]
    res["command_tick"] = cmd
    res["arrived_tick"] = meta.get("arrived_tick")
    notes = read_notes(os.path.join(out, name + ".notes.txt"))
    res["chat_lines"] = [n[2] for n in notes if n[1] == "chat"]
    res["chat_open_in_rows"] = sum(int(r["chat"]) for r in rows)
    if sc["chat"]:
        # For `mine` and `goto <block>` the run goes on 60 ticks after the process ended (and a right click on a table replaces the chat screen).
        n_rows = len(rows) - 60 if chk["kind"] in ("mine", "goto_block") else len(rows)
        ok["chat was open during the walk"] = res["chat_open_in_rows"] >= n_rows * 0.9
    ok["never died"] = not meta["died"] or chk["kind"] == "death"
    if chk.get("probe_unloaded"):
        # The chunk cache scenarios: the chunks of the target must have been out of the game when the command was given.
        probes = [n[2] for n in notes if n[1] == "probe"]
        res["probes"] = probes
        ok["the target's chunks were not loaded when the command was given"] = bool(probes) and all(p.endswith("loaded=false") for p in probes)
    if "min_distance_walked" in chk:
        walked = sum(speed(rows[i], rows[i + 1]) for i in range(len(rows) - 1) if cmd is None or int(rows[i]["t"]) >= cmd and abs(fnum(rows[i + 1], "x") - fnum(rows[i], "x")) < 5 and abs(fnum(rows[i + 1], "z") - fnum(rows[i], "z")) < 5)
        res["distance_walked_after_command"] = round(walked, 1)
        ok[f"walked at least {chk['min_distance_walked']} blocks after the command"] = walked >= chk["min_distance_walked"]
    if chk.get("blocks_changed") == 0 and meta.get("blocks_changed") is not None:
        ok["blocks changed = 0"] = meta["blocks_changed"] == 0
        res["watch_cells"] = meta.get("watch_cells")
    if chk.get("no_health_loss"):
        ok["no fall damage (health never below its start)"] = meta["min_health"] is not None and meta["min_health"] >= float(first["health"]) - 0.01
    res["min_health"] = meta.get("min_health")
    if meta.get("changed_cells"):
        res["changed_cells"] = meta["changed_cells"]
    kind = chk["kind"]
    fp = (fnum(last, "x"), fnum(last, "y"), fnum(last, "z"))
    res["final_position"] = [round(v, 2) for v in fp]

    if kind in ("arrive", "arrive_relative"):
        if kind == "arrive":
            gx, gy, gz = chk["goal"]
            near = abs(fp[0] - (gx + 0.5)) <= 1.0 and abs(fp[2] - (gz + 0.5)) <= 1.0 and abs(fp[1] - gy) <= 1.0
        else:
            sx, sz = fnum(first, "x"), fnum(first, "z")
            gx, gz = math.floor(sx) + chk["dx"], math.floor(sz) + chk["dz"]
            near = abs(fp[0] - (gx + 0.5)) <= 1.0 and abs(fp[2] - (gz + 0.5)) <= 1.0
        res["distance_to_goal_xz"] = round(math.hypot(fp[0] - (gx + 0.5), fp[2] - (gz + 0.5)), 2)
        arrived = meta.get("arrived_tick") is not None
        took = (meta["arrived_tick"] - cmd) if arrived and cmd is not None else None
        res["ticks_from_command_to_arrival"] = took
        ok["arrived (the mod said so)"] = arrived
        ok["within 1 block of the goal"] = near
        ok[f"within {chk['limit_ticks']} ticks"] = took is not None and took <= chk["limit_ticks"]
        if "sprint_min_fraction" in chk:
            # Judged by the speed the player really had, not by his sprint flag (Issue 34: the flag was set while the game kept him at a walk).
            # Walking is 0.216 blocks per tick (4.32 blocks per second), sprinting 0.281 (5.61): 0.25 splits them. The first ticks (speeding up) are left out.
            moving = [(a, b) for a, b in zip(rows, rows[1:]) if a["forced"] == "1" and b["forced"] == "1" and int(a["t"]) > (cmd or 0) + 8]
            fast = sum(1 for a, b in moving if speed(a, b) >= SPRINT_TICK_MIN)
            frac = fast / max(1, len(moving))
            res["sprint_fraction_of_driven_ticks"] = round(frac, 2)
            res["flag_sprinting_fraction_of_driven_ticks"] = round(sum(1 for a, _ in moving if a["sprinting"] == "1") / max(1, len(moving)), 2)
            res["mean_speed_blocks_per_second"] = round(20 * sum(speed(a, b) for a, b in moving) / max(1, len(moving)), 2)
            ok["sprinting most of the way (by speed)"] = frac >= chk["sprint_min_fraction"]
        searches = read_kv_lines(os.path.join(out, name + ".searches.txt"))
        good = [s for s in searches if s["cancelled"] == "false" and s["kind"] in ("SuccessToGoal", "SuccessSegment")]
        res["successful_searches"] = len(good)
        if "first_search_min_positions" in chk:
            after = [x for x in searches if int(x["t"].split("=")[-1]) >= (cmd or 0) and x["cancelled"] == "false" and x["kind"] in ("SuccessToGoal", "SuccessSegment")]
            first_n = int(after[0]["positions"]) if after else 0
            res["first_search_positions"] = first_n
            res["first_search_kind"] = after[0]["kind"] if after else None
            ok[f"the first path made after the command has more than {chk['first_search_min_positions']} positions (planned beyond the loaded chunks)"] = first_n > chk["first_search_min_positions"]
        if "min_segments" in chk:
            ok[f"more than one segment (>= {chk['min_segments']} searches that gave a path)"] = len(good) >= chk["min_segments"]
        if "min_searches_after" in chk:
            t0, n = chk["min_searches_after"]
            late = [s for s in good if int(s["t"].split("=")[-1]) >= t0]
            res["searches_after_the_block_appeared"] = len(late)
            ok["recalculated after the block appeared"] = len(late) >= 1
        res["per_movement"] = per_movement(rows)
        if "no_search_after" in chk:
            t0 = chk["no_search_after"]
            later = [s for s in good if int(s["t"].split("=")[-1]) >= t0]
            res["searches_after_the_event"] = len(later)
            ok["no search that gave a path after the event (the walk went on)"] = not later
        if "toggled" in chk:
            changes = read_changes(meta)
            want = {tuple(c) for c in chk["toggled"]}
            res["door_cells_changed"] = sorted(changes)
            ok["the door or gate was used (its cells changed state)"] = set(changes) == want
            ok["its block did not change into another"] = all(b == a for b, a in changes.values())
        if "plan" in chk:
            judge_blocks(res, chk, meta, read_plan(os.path.join(out, name + ".segments.txt")))
            pm = res["per_movement"]
            res["estimated_vs_actual_ticks"] = {"estimated": pm["estimated_ticks_total"], "actual": pm["actual_ticks_total"], "ratio": pm["ratio_actual_over_estimated"]}
            ok["actual ticks within 0.4x to 2.5x of the estimate (+30)"] = pm["estimated_ticks_total"] > 0 and 0.4 * pm["estimated_ticks_total"] - 30 <= pm["actual_ticks_total"] <= 2.5 * pm["estimated_ticks_total"] + 30
        if cmd is not None:
            res["first_driven_tick_after_command"] = next((int(r["t"]) - cmd for r in rows if r["forced"] == "1"), None)
        if kind == "arrive_relative" and not all(ok.values()) and chk.get("reported_ok"):
            stopped_with_message = (not meta["busy_at_end"]) and any("No path" in c or "Stopped" in c or "cancel" in c.lower() for c in res["chat_lines"])
            if stopped_with_message:
                res["notes"].append("did not arrive but stopped with a message: " + " | ".join(res["chat_lines"][-3:]))
    elif kind in ("mine", "goto_block"):
        # `b mine` and `b goto <block>`: no goal cell; the walk ends when the process is done (the mod is idle for 60 ticks).
        done_t = meta["ticks"] - 60
        took = done_t - cmd if cmd is not None else None
        res["ticks_from_command_to_done"] = took
        ok["stopped on its own (path off, keys released)"] = (not meta["busy_at_end"]) and (not meta["forced_at_end"])
        ok[f"done within {chk['limit_ticks']} ticks of the command"] = took is not None and took <= chk["limit_ticks"]
        changes = read_changes(meta)
        broken_cells = {c for c, (b, a) in changes.items() if not is_air(b) and not is_water(b) and (is_air(a) or is_water(a))}
        for c in chk.get("ores_broken") or []:
            ok[f"ore {c} was broken"] = tuple(c) in broken_cells
        for c in chk.get("ores_intact") or []:
            ok[f"ore {c} is still there"] = tuple(c) not in changes
        if "ores_broken_count" in chk:
            n = sum(1 for c in chk["ores_all"] if tuple(c) in broken_cells)
            res["ores_broken"] = n
            ok[f"exactly {chk['ores_broken_count']} of the {len(chk['ores_all'])} ores were broken"] = n == chk["ores_broken_count"]
        for c in chk.get("intact") or []:
            ok[f"{c} was not touched"] = tuple(c) not in changes
        res["items_end"] = {}
        for item, want in (chk.get("items_end") or {}).items():
            have = hotbar_total(meta.get("hotbar_end"), item)
            res["items_end"][item] = have
            ok[f"{item} in the hotbar: {want}"] = have == want
        res["hotbar_start"], res["hotbar_end"] = meta.get("hotbar_start"), meta.get("hotbar_end")
        res["container_open_ticks"] = meta.get("container_open_ticks")
        if chk.get("opens_container"):
            ok["the block was right clicked open (a container or station screen was open)"] = bool(meta.get("container_open_ticks"))
        if "have_message" in chk:
            ok[f"said 'Have {chk['have_message']} valid items'"] = any(f"Have {chk['have_message']} valid items" in m for m in res["chat_lines"])
        if kind == "goto_block":
            bx, by, bz = chk["block"]
            d = math.hypot(fp[0] - (bx + 0.5), fp[2] - (bz + 0.5))
            res["distance_to_block_xz"] = round(d, 2)
            ok[f"ended within {chk['radius']} blocks of the block"] = d <= chk["radius"] and abs(fp[1] - by) <= 1.5
        searches = read_kv_lines(os.path.join(out, name + ".searches.txt"))
        res["successful_searches"] = len([s for s in searches if s["cancelled"] == "false" and s["kind"] in ("SuccessToGoal", "SuccessSegment")])
        res["per_movement"] = per_movement(rows)
        judge_blocks(res, chk, meta, read_plan(os.path.join(out, name + ".segments.txt")))
        pm = res["per_movement"]
        res["estimated_vs_actual_ticks"] = {"estimated": pm["estimated_ticks_total"], "actual": pm["actual_ticks_total"], "ratio": pm["ratio_actual_over_estimated"]}
        ok["no 'Unable to find any path' in the chat"] = not any("Unable to find any path" in m for m in res["chat_lines"])
    elif kind == "follow":
        # `b follow entity ...` after NoAI mobs that the scenario moves at known ticks (positions are the scenario's own, not read back).
        # Per step: the player gets within radius + tolerance within `catch_up_ticks` of the step (or of the command) and stays for `hold_ticks`
        # until the next step. Overall: never farther from the target than the longest jump plus that radius. With a decoy of another type:
        # far from it at the end of every step.
        reach = chk["radius"] + chk["tolerance"]
        byt = {int(r["t"]): r for r in rows}
        target = chk["target"]
        end_t = max(byt)

        def target_at(t):
            cur = target[0]
            for st in target:
                if st[0] <= t:
                    cur = st
            return cur[1], cur[2]

        def dist_target(t):
            tx, tz = target_at(t)
            return math.hypot(fnum(byt[t], "x") - tx, fnum(byt[t], "z") - tz)

        starts = [max(st[0], cmd or 0) for st in target]
        ends = [target[i + 1][0] - 1 if i + 1 < len(target) else end_t for i in range(len(target))]
        hops = [math.hypot(target[i + 1][1] - target[i][1], target[i + 1][2] - target[i][2]) for i in range(len(target) - 1)]
        first_t = min(byt)
        hops.append(dist_target(max(starts[0], first_t)))
        steps_out = []
        for i, (a, b) in enumerate(zip(starts, ends)):
            caught = next((t for t in range(a, b + 1) if t in byt and dist_target(t) <= reach), None)
            hold = [dist_target(t) for t in range(max(a, b - chk["hold_ticks"] + 1), b + 1) if t in byt]
            steps_out.append({"from_tick": a, "to_tick": b, "catch_up_ticks": None if caught is None else caught - a,
                              "distance_at_end": round(hold[-1], 2) if hold else None, "hold_min": round(min(hold), 2) if hold else None, "hold_max": round(max(hold), 2) if hold else None})
            ok[f"step {i + 1}: within {reach} blocks of the target within {chk['catch_up_ticks']} ticks"] = caught is not None and caught - a <= chk["catch_up_ticks"]
            ok[f"step {i + 1}: stayed within {reach} blocks for the last {chk['hold_ticks']} ticks"] = bool(hold) and max(hold) <= reach
        res["follow"] = {"reach": reach, "steps": steps_out}
        walked = [dist_target(t) for t in range(max(cmd or 0, first_t), end_t + 1) if t in byt]
        res["follow"]["max_distance"] = round(max(walked), 2)
        res["follow"]["longest_jump"] = round(max(hops), 2)
        ok[f"never farther than the longest jump ({max(hops):.1f}) plus {reach}"] = max(walked) <= max(hops) + reach
        ok["stayed at the height of the floor"] = all(abs(fnum(r, "y") - (scenarios.SKY + 1)) <= 1.5 for r in rows)
        if chk.get("decoy"):
            far = []
            for i, e in enumerate(chk["decoy"]):
                tick = ends[i] if i < len(ends) else end_t
                if e[1] == "rel":
                    sample = byt[e[0]]
                    dx, dz = fnum(sample, "x") + e[2], fnum(sample, "z") + e[3]
                else:
                    dx, dz = e[1], e[2]
                far.append(round(math.hypot(fnum(byt[tick], "x") - dx, fnum(byt[tick], "z") - dz), 2))
                ok[f"step {i + 1}: at least {chk['decoy_min_distance']} blocks from the other kind of mob"] = far[-1] >= chk["decoy_min_distance"]
            res["follow"]["distance_to_decoy_at_step_ends"] = far
        sp = [speed(rows[i], rows[i + 1]) for i in range(len(rows) - 1) if int(rows[i]["t"]) > (cmd or 0)]
        res["follow"]["max_speed_blocks_per_tick"] = round(max(sp), 3) if sp else None
    elif kind == "unreachable":
        msgs = res["chat_lines"]
        ok["stopped on its own (path off, keys released)"] = (not meta["busy_at_end"]) and (not meta["forced_at_end"])
        ok["said why in the chat"] = any("No path" in m for m in msgs)
        ok[f"within {chk['limit_ticks']} ticks of the command"] = cmd is not None and meta["ticks"] - cmd <= chk["limit_ticks"]
        # Walking in circles: how far did it travel in total, against the distance between start and end.
        total = sum(speed(rows[i], rows[i + 1]) for i in range(len(rows) - 1))
        res["distance_walked"] = round(total, 1)
        res["per_movement"] = per_movement(rows)
    elif kind == "stop_dig":
        ts = stop_at(chk, notes)
        byt = {int(r["t"]): r for r in rows}
        ok["keys released at the stop tick"] = byt[ts]["forced"] == "0"
        ok["no keys and no path from the stop tick on"] = all(r["forced"] == "0" and r["pathing"] == "0" for r in rows if int(r["t"]) >= ts)
        # A dig that went on would have finished 150 ticks after it began: the run lasts well beyond that. blocks_changed == 0 is checked above.
        res["ticks_after_the_stop"] = len(rows) - ts
        ok["the run went on at least 200 ticks past the stop"] = len(rows) - ts >= 200
        ok["the mod did not move the player after the stop"] = math.hypot(fnum(byt[ts], "x") - fnum(rows[-1], "x"), fnum(byt[ts], "z") - fnum(rows[-1], "z")) < 0.5
    elif kind == "explore":
        ts = stop_at(chk, notes)
        byt = {int(r["t"]): r for r in rows}
        sx, sz = fnum(rows[0], "x"), fnum(rows[0], "z")
        dist = {t: math.hypot(fnum(r, "x") - sx, fnum(r, "z") - sz) for t, r in byt.items()}
        cmd0 = cmd or 0
        early = max([d for t, d in dist.items() if t <= cmd0 + 400] or [0.0])
        late = max([d for t, d in dist.items() if cmd0 + 400 < t <= ts] or [0.0])
        total = sum(speed(rows[i], rows[i + 1]) for i in range(len(rows) - 1) if int(rows[i]["t"]) <= ts)
        res["explore"] = {"walked": round(total, 1), "max_distance_first_400_ticks": round(early, 1), "max_distance_after": round(late, 1),
                          "distance_at_stop": round(dist.get(ts, 0.0), 1), "distance_every_200_ticks": [round(dist[t], 1) for t in sorted(dist) if t % 200 == 0]}
        ok[f"walked at least {chk['min_distance_walked']} blocks"] = total >= chk["min_distance_walked"]
        ok[f"got at least {chk['min_far']} blocks away from the start"] = max(early, late) >= chk["min_far"]
        ok["went farther in the later part than in the first 400 ticks"] = late > early
        ok["keys released at the stop tick"] = byt[ts]["forced"] == "0"
        ok["no keys and no path from the stop tick on"] = all(r["forced"] == "0" and r["pathing"] == "0" for r in rows if int(r["t"]) >= ts)
        ok["said 'ok canceled' or similar at the stop"] = any(n[0] >= ts and n[1] == "chat" and "cancel" in n[2].lower() for n in notes)
        a, b = byt[min(ts + 30, len(rows) - 1)], rows[-1]
        ok["stood still from 30 ticks after the stop"] = math.hypot(fnum(a, "x") - fnum(b, "x"), fnum(a, "z") - fnum(b, "z")) < 0.05
    elif kind in ("dimension", "death"):
        # The mod is given no command that ends the walk: the dimension changes, or the player dies. Two ticks later it must have let go.
        byt = {int(r["t"]): r for r in rows}
        ev = chk["event_tick"]
        ok["was walking before"] = byt[ev - 1]["forced"] == "1" and speed(byt[ev - 3], byt[ev - 1]) > 0.2
        if kind == "dimension":
            at = next((int(r["t"]) for r in rows if r["dim"] != "overworld"), None)
            ok["the dimension changed"] = at is not None
        else:
            at = next((int(r["t"]) for r in rows if r["dead"] == "1"), None)
            ok["the player died"] = at is not None
        res["event_seen_at_tick"] = at
        later = byt.get(at + 2) if at is not None else None
        ok["two ticks after it: keys released, no path, no search"] = later is not None and later["forced"] == "0" and later["pathing"] == "0" and later["calculating"] == "0"
    elif kind == "stop":
        ts = stop_at(chk, notes)
        byt = {int(r["t"]): r for r in rows}
        ok["keys released at the stop tick"] = byt[ts]["forced"] == "0"
        ok["no keys and no path from the stop tick on"] = all(r["forced"] == "0" and r["pathing"] == "0" for r in rows if int(r["t"]) >= ts)
        before = byt[ts - 1]
        res["speed_the_tick_before_the_stop"] = round(speed(byt[ts - 2], before), 3)
        if chk.get("not_walking_before"):
            ok["was not walking at the stop (the scan was still running)"] = res["speed_the_tick_before_the_stop"] < 0.05
            ok["the walk never started afterwards (the player did not move)"] = math.hypot(fnum(byt[ts], "x") - fnum(rows[-1], "x"), fnum(byt[ts], "z") - fnum(rows[-1], "z")) < 0.01
            ok[f"the run went on at least {chk['still_for_ticks']} ticks past the stop (the scan's result had arrived)"] = len(rows) - ts >= chk["still_for_ticks"]
        else:
            ok["was walking before the stop"] = res["speed_the_tick_before_the_stop"] > 0.2
        settle = None
        still = 0
        for t in range(ts + 1, len(rows)):
            if t in byt and t - 1 in byt:
                still = still + 1 if speed(byt[t - 1], byt[t]) < 0.005 else 0
                if still >= 5 and settle is None:
                    settle = t - 4
        res["ticks_until_still"] = None if settle is None else settle - ts
        res["coasting_distance_blocks"] = round(math.hypot(fnum(byt[ts], "x") - fnum(rows[-1], "x"), fnum(byt[ts], "z") - fnum(rows[-1], "z")), 3)
        ok["stood still within 30 ticks of the stop"] = settle is not None and settle - ts <= 30
        if settle is not None:
            a, b = byt[settle], rows[-1]
            ok["no movement after that"] = math.hypot(fnum(a, "x") - fnum(b, "x"), fnum(a, "z") - fnum(b, "z")) < 0.01
    res["timing"] = timing(out, name, rows, cmd)
    res["status"] = "pass" if all(ok.values()) else "fail"
    if kind == "arrive_relative" and res["status"] == "fail" and chk.get("reported_ok") and res["notes"]:
        res["status"] = "reported"
    return res


def summarize(results):
    allm = {}
    for r in results:
        t = r.get("timing")
        if not t:
            continue
        for k in ("search_micros", "snapshot_micros", "snapshot_chunks", "mod_tick_micros"):
            if t[k]:
                allm.setdefault(k, []).append(t[k])
    out = {}
    for k, lst in allm.items():
        out[k] = {"max": max(x["max"] for x in lst), "median_of_medians": round(statistics.median(x["median"] for x in lst), 1), "runs": len(lst)}
    return out


# ---------------------------------------------------------------- main

def play(args, out, world, scs):
    game = Game(args.game, args.resources, out, world, args.seed)
    status = "finished"
    try:
        game.start()
        # An offscreen window never has the focus: the game must not pause for that.
        game.ctl("options-set", "pauseOnLostFocus", "false")
        for i, sc in enumerate(scs, 1):
            began = time.time()
            problem = play_scenario(game, sc, 600)
            if problem:
                with open(os.path.join(out, "l3-result.txt"), "a") as f:
                    f.write(json.dumps({"name": sc["name"], "setup_error": problem}) + "\n")
                print(f"  {i}/{len(scs)} {sc['name']}: {problem}", flush=True)
            else:
                print(f"  {i}/{len(scs)} {sc['name']} recorded in {int(time.time() - began)} s", flush=True)
            if game.launcher.poll() not in (None, 0):
                status = "the game exited early"
                break
    except Exception as e:  # the game is closed below, whatever happened
        status = f"failed: {e}"
    finally:
        game.stop()
    return status


def read_revision(out):
    path = os.path.join(out, "revision.txt")
    return open(path).read().strip() or None if os.path.exists(path) else None


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--out", required=True, help="folder for the recorded files (new, or empty)")
    ap.add_argument("--game", help="the folder of the Horizon version to play: it holds horizon-ctl and horizon-client, with the mod built in")
    ap.add_argument("--resources", help="the prepared game files of the version (.local/horizon-client/26.3)")
    ap.add_argument("--only", nargs="*", help="run only the scenarios whose name starts with one of these")
    ap.add_argument("--no-far", action="store_true", help="leave out the 1500-block scenario")
    ap.add_argument("--world", help="name of the new world: must start with l3- (default: l3-<time>)")
    ap.add_argument("--seed", type=int, default=1, help="the world's seed: the natural-terrain scenarios depend on it (default 1)")
    ap.add_argument("--judge-only", action="store_true")
    ap.add_argument("--controls", action="store_true", help="also play the cache scenarios with chunkCaching off; they are expected to fail")
    ap.add_argument("--report", help="write the metadata-only summary here")
    args = ap.parse_args()
    out = os.path.abspath(args.out)
    scs = scenarios.all_scenarios(include_far=not args.no_far, controls=args.controls)
    if args.only:
        scs = [s for s in scs if any(s["name"].startswith(p) for p in args.only)]
    status = "judged earlier files"
    revision = None
    if not args.judge_only:
        if not args.game or not args.resources:
            sys.exit("--game and --resources are needed to play; nothing was started")
        world = args.world or "l3-" + datetime.datetime.now().strftime("%m%d-%H%M%S")
        if not world.startswith("l3-") or "/" in world:
            sys.exit(f"the world name must start with l3- and hold no slash (got {world!r}); nothing was started")
        if os.path.exists(out) and os.listdir(out):
            sys.exit(f"{out} is not empty; use a new folder")
        os.makedirs(out, exist_ok=True)
        found = REVISION_FROM_FOLDER.search(os.path.basename(os.path.abspath(args.game)))
        revision = found.group(1) if found else None
        with open(os.path.join(out, "revision.txt"), "w") as f:
            f.write((revision or "") + "\n")
        print(f"playing {len(scs)} scenarios in a new world", flush=True)
        status = play(args, out, world, scs)
        print("game:", status, flush=True)
    else:
        revision = read_revision(out)
    metas = read_meta(out) if os.path.exists(os.path.join(out, "l3-result.txt")) else {}
    results = [judge(out, s, metas.get(s["name"])) for s in scs]
    summary = {"horizon_revision": revision, "run": status, "scenarios": results, "overall_timing": summarize(results)}
    with open(os.path.join(out, "judgement.json"), "w") as f:
        json.dump(summary, f, indent=1)
    for r in results:
        failed = [k for k, v in r["checks"].items() if not v]
        print(f"{r['status'].upper():8} {r['scenario']:34} ticks={r.get('ticks')} {('failed: ' + '; '.join(failed)) if failed else ''} {' '.join(r['notes'])[:160]}")
    if args.report:
        keep = ("scenario", "chat", "status", "ticks", "blocks", "estimated_vs_actual_ticks", "slot_start", "slot_end", "slot_restored_after_the_path", "hotbar_start", "hotbar_end", "ticks_from_command_to_arrival", "command_tick", "arrived_tick", "distance_to_goal_xz", "min_health", "successful_searches", "items_end", "container_open_ticks", "ores_broken", "distance_to_block_xz", "ticks_from_command_to_done", "probes", "distance_walked_after_command", "first_search_positions", "first_search_kind", "explore", "chat_lines", "speed_the_tick_before_the_stop", "ticks_until_still", "coasting_distance_blocks", "follow")
        slim = [{k: r[k] for k in keep if k in r} | {"failed_checks": [k for k, v in r["checks"].items() if not v]} for r in results]
        rep = {"horizon_revision": revision, "run": status, "scenarios": slim, "overall_timing": summary["overall_timing"]}
        with open(args.report, "w") as f:
            json.dump(rep, f, indent=1)
            f.write("\n")
    bad = [r for r in results if r["status"] not in ("pass", "reported")]
    sys.exit(1 if bad or status not in ("finished", "judged earlier files") else 0)


if __name__ == "__main__":
    main()
