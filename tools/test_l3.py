# baritone-rs test tool. LGPL-3.0-or-later, see LICENSE.
"""Checks the L3 scenario definitions without the game: the console lines are within the server's limits, names are unique, and the
pass criteria read a recorded run the way run.py says."""
import csv
import json
import os
import re
import sys
import tempfile
import time
import unittest

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "l3"))
import run  # noqa: E402
import scenarios  # noqa: E402


class SpecTests(unittest.TestCase):
    def test_names_are_unique_and_json_clean(self):
        scs = scenarios.all_scenarios()
        names = [s["name"] for s in scs]
        self.assertEqual(len(names), len(set(names)))
        json.dumps(scs)

    def test_fills_stay_within_the_servers_limit(self):
        for s in scenarios.all_scenarios():
            for line in s["prep"]:
                m = re.match(r"fill (-?\d+) (-?\d+) (-?\d+) (-?\d+) (-?\d+) (-?\d+) ", line)
                if m:
                    x0, y0, z0, x1, y1, z1 = map(int, m.groups())
                    volume = (x1 - x0 + 1) * (y1 - y0 + 1) * (z1 - z0 + 1)
                    self.assertGreater(volume, 0, line)
                    self.assertLessEqual(volume, 32768, f"{s['name']}: {line}")

    def test_every_scenario_that_builds_forceloads_what_it_builds_in(self):
        for s in scenarios.all_scenarios():
            if not s["prep"]:
                continue
            m = re.match(r"forceload add (-?\d+) (-?\d+) (-?\d+) (-?\d+)", s["prep"][2])
            self.assertTrue(m, s["name"])
            fx0, fz0, fx1, fz1 = map(int, m.groups())
            self.assertLessEqual(((fx1 >> 4) - (fx0 >> 4) + 1) * ((fz1 >> 4) - (fz0 >> 4) + 1), 256)
            for line in s["prep"][3:]:
                nums = list(map(int, re.findall(r"(?<![\w.])-?\d+(?![\w.])", line.split("minecraft:")[0])[:6]))
                if line.startswith("fill"):
                    self.assertTrue(fx0 <= nums[0] and nums[3] <= fx1 and fz0 <= nums[2] and nums[5] <= fz1, f"{s['name']}: {line}")

    def test_the_new_scenarios_give_items_and_start_with_an_empty_hotbar(self):
        for s in scenarios.new_scenarios():
            if s["name"].startswith(("b08", "b09", "b02", "b10", "b11", "b12")):
                continue
            self.assertEqual(s["prep"][0], "clear @p", s["name"])
            self.assertTrue(any(l.startswith("give @p") for l in s["prep"]), s["name"])

    def test_the_door_gate_and_sand_scenarios_name_their_checks(self):
        by = {s["name"]: s for s in scenarios.new_scenarios()}
        for chat in (0, 1):
            self.assertEqual(by[f"b10_head_sand_chat{chat}"]["check"]["no_search_after"], 45)
            self.assertEqual(len(by[f"b11_door_chat{chat}"]["check"]["toggled"]), 2)
            self.assertEqual(len(by[f"b12_gate_chat{chat}"]["check"]["toggled"]), 1)
            self.assertTrue(any("sand" in e.get("console", "") for e in by[f"b10_head_sand_chat{chat}"]["events"]))

    def test_a_setting_is_set_before_the_command_and_put_back_after(self):
        off = [s for s in scenarios.new_scenarios() if s["name"] == "b06_wall_allowbreakoff_chat0"][0]
        self.assertIn({"t": 3, "set": "b set allowBreak false"}, off["events"])
        self.assertEqual(off["after"], ["b set allowBreak true"])

    def test_the_mine_scenarios_name_their_ores_and_counts(self):
        by = {s["name"]: s for s in scenarios.mine_scenarios()}
        self.assertEqual(len(by), 10)
        for chat in (0, 1):
            m1 = by[f"m01_mine_cave3_chat{chat}"]["check"]
            self.assertEqual(len(m1["ores_broken"]), 3)
            self.assertEqual(len({o[1] for o in m1["ores_broken"]}), 3, "three different depths")
            self.assertEqual(m1["items_end"], {"raw_iron": 3})
            m2 = by[f"m02_mine_quantity_chat{chat}"]
            self.assertEqual(m2["check"]["ores_broken_count"], 1)
            self.assertEqual(len(m2["check"]["ores_all"]), 4)
            self.assertTrue(any("raw_iron 2" in l for l in m2["prep"]))
            self.assertTrue(by[f"m03_goto_table_wall_chat{chat}"]["check"]["opens_container"])
            self.assertEqual(by[f"m05_stop_mine_scanning_chat{chat}"]["check"]["stop_tick"], 14)

    def test_the_far_scenario_can_be_left_out(self):
        self.assertFalse(any(s["name"].startswith("s10") for s in scenarios.all_scenarios(include_far=False)))


class BlockJudgeTests(unittest.TestCase):
    def test_a_range_of_broken_blocks_and_the_items_of_a_hotbar(self):
        self.assertEqual(run.hotbar_total("0:iron_pickaxe x1 d3; 1:raw_iron x2 d0; 2:raw_iron x1 d0", "raw_iron"), 3)
        self.assertEqual(run.hotbar_total("", "raw_iron"), 0)
        plans = [{"break": {(1, 200, 0), (2, 200, 0)}, "place": set()}]
        ch = [f"{x},200,0: minecraft:iron_ore -> minecraft:air" for x in (1, 2)]
        r = {"checks": {}, "notes": []}
        run.judge_blocks(r, {"plan": {"break": [1, 3], "place": [0, 2]}, "tool_damage_equals_broken": "iron_pickaxe"}, {"all_changes": ch, "hotbar_start": "0:iron_pickaxe x1 d0", "hotbar_end": "0:iron_pickaxe x1 d2"}, plans)
        self.assertTrue(all(r["checks"].values()), r["checks"])
        r = {"checks": {}, "notes": []}
        run.judge_blocks(r, {"plan": {"break": [3, 4], "place": 0}, "tool_damage_equals_broken": "iron_pickaxe", "last_path_may_be_unused": True},
                         {"all_changes": ch, "hotbar_start": "0:iron_pickaxe x1 d0", "hotbar_end": "0:iron_pickaxe x1 d1"}, plans)
        failed = [k for k, v in r["checks"].items() if not v]
        self.assertEqual(sorted(failed), ["broke 3 to 4 blocks", "iron_pickaxe lost one durability per block broken (2)"])

    def meta(self, changes, start="0:cobblestone x64 d0", end="0:cobblestone x61 d0"):
        return {"all_changes": changes, "hotbar_start": start, "hotbar_end": end, "slot_start": 6, "slot_end": 0}

    def judged(self, changes, plans, chk, **kw):
        res = {"checks": {}, "notes": []}
        run.judge_blocks(res, chk, self.meta(changes, **kw), plans)
        return res

    CHK = {"plan": {"break": 0, "place": 2}, "stack_delta": {"cobblestone": -3}}

    def test_a_planned_placement_passes(self):
        plans = [{"break": set(), "place": {(1, 200, 0), (2, 200, 0), (3, 200, 0)}}]
        ch = [f"{x},200,0: minecraft:air -> minecraft:cobblestone" for x in (1, 2, 3)]
        r = self.judged(ch, plans, {"plan": {"break": 0, "place": 3}, "stack_delta": {"cobblestone": -3}})
        self.assertTrue(all(r["checks"].values()), r["checks"])
        self.assertFalse(r["slot_restored_after_the_path"])

    def test_a_block_nobody_planned_and_a_wrong_count_fail(self):
        plans = [{"break": set(), "place": {(1, 200, 0)}}]
        ch = ["1,200,0: minecraft:air -> minecraft:cobblestone", "5,200,0: minecraft:stone -> minecraft:air"]
        r = self.judged(ch, plans, self.CHK, end="0:cobblestone x63 d0")
        failed = [k for k, v in r["checks"].items() if not v]
        self.assertIn("every broken block was in a plan's toBreak", failed)
        self.assertIn("placed exactly 2 blocks", failed)
        self.assertIn("cobblestone count changed by -3", failed)

    def test_a_planned_cell_that_was_not_done_fails(self):
        plans = [{"break": {(4, 201, 0)}, "place": set()}]
        r = self.judged([], plans, {"plan": {"break": 1, "place": 0}})
        self.assertFalse(r["checks"]["every toBreak cell of the last path was broken"])

    def test_water_is_only_allowed_when_the_scenario_says_so(self):
        ch = ["1,200,0: minecraft:air -> minecraft:water"]
        self.assertFalse(all(self.judged(ch, [], {"plan": {"break": 0, "place": 0}})["checks"].values()))
        self.assertTrue(all(self.judged(ch, [], {"plan": {"break": 0, "place": 0}, "water_ok": True})["checks"].values()))


class JudgeTests(unittest.TestCase):
    HEADER = "t,x,y,z,vx,vy,vz,yaw,on_ground,sprinting,forced,forward,health,dead,chat,pathing,calculating,seg,pos,tick_us,water,mk,mcost,msx,msy,msz,mdx,mdy,mdz,dim,hand"

    def write(self, d, name, rows):
        with open(os.path.join(d, name + ".csv"), "w") as f:
            f.write(self.HEADER + "\n")
            for r in rows:
                f.write(r + "\n")

    def row(self, t, x, forced=1, pathing=1, health=20, water=0, dead=0, dim="overworld"):
        return f"{t},{x},201,0.5,0,0,0,0,1,1,{forced},{forced},{health},{dead},0,{pathing},0,0,{t},5,{water},Traverse,3.564,{t},201,0,{t + 1},201,0,{dim},-"

    def test_a_stop_is_judged_by_the_keys_at_the_stop_tick(self):
        sc = {"name": "x", "chat": False, "check": {"kind": "stop", "stop_tick": 5, "blocks_changed": 0}}
        meta = {"name": "x", "ticks": 12, "command_tick": 1, "arrived_tick": None, "blocks_changed": 0, "min_health": 20.0, "died": False,
                "busy_at_end": False, "forced_at_end": False, "setup_error": None, "watch_cells": 4}
        with tempfile.TemporaryDirectory() as d:
            walking = [self.row(t, 1 + 0.28 * t) for t in range(0, 5)]
            still = [self.row(t, 2.4, forced=0, pathing=0) for t in range(5, 12)]
            self.write(d, "x", walking + still)
            self.assertEqual(run.judge(d, sc, meta)["status"], "pass")
            # keys still forced at the stop tick: a fail
            late = [self.row(t, 1 + 0.28 * t) for t in range(0, 7)] + [self.row(t, 3, forced=0, pathing=0) for t in range(7, 12)]
            self.write(d, "x", late)
            res = run.judge(d, sc, meta)
            self.assertEqual(res["status"], "fail")
            self.assertFalse(res["checks"]["keys released at the stop tick"])

    def test_a_death_or_a_changed_block_fails(self):
        sc = {"name": "y", "chat": False, "check": {"kind": "arrive", "goal": [3, 201, 0], "limit_ticks": 50, "blocks_changed": 0}}
        base = {"name": "y", "ticks": 8, "command_tick": 1, "arrived_tick": 7, "blocks_changed": 0, "min_health": 20.0, "died": False,
                "busy_at_end": False, "forced_at_end": False, "setup_error": None, "watch_cells": 4}
        with tempfile.TemporaryDirectory() as d:
            self.write(d, "y", [self.row(t, 0.5 + 0.5 * t) for t in range(8)])
            self.assertEqual(run.judge(d, sc, base)["status"], "pass")
            self.assertEqual(run.judge(d, sc, dict(base, blocks_changed=1))["status"], "fail")
            self.assertEqual(run.judge(d, sc, dict(base, died=True))["status"], "fail")
            self.assertEqual(run.judge(d, sc, dict(base, arrived_tick=None))["status"], "fail")


    def outside(self, kind, rows, event=6):
        sc = {"name": "o", "chat": False, "check": {"kind": kind, "event_tick": event}}
        meta = {"name": "o", "ticks": len(rows), "command_tick": 1, "arrived_tick": None, "blocks_changed": None, "min_health": 20.0, "died": any(r.split(",")[13] == "1" for r in rows),
                "busy_at_end": False, "forced_at_end": False, "setup_error": None, "watch_cells": 0}
        with tempfile.TemporaryDirectory() as d:
            self.write(d, "o", rows)
            return run.judge(d, sc, meta)

    def test_a_walk_that_ends_in_another_dimension_must_let_go_within_two_ticks(self):
        walking = [self.row(t, 1 + 0.28 * t) for t in range(0, 8)]
        released = [self.row(t, 3.2, forced=0, pathing=0, dim="the_nether") for t in range(8, 14)]
        self.assertEqual(self.outside("dimension", walking + released)["status"], "pass")
        holding = [self.row(t, 3.2, forced=1, pathing=1, dim="the_nether") for t in range(8, 14)]
        res = self.outside("dimension", walking + holding)
        self.assertEqual(res["status"], "fail")
        self.assertFalse(res["checks"]["two ticks after it: keys released, no path, no search"])
        # the dimension never changed: a fail too
        self.assertFalse(self.outside("dimension", walking + [self.row(t, 3.2, forced=0, pathing=0) for t in range(8, 14)])["checks"]["the dimension changed"])

    def test_a_death_is_expected_by_the_death_scenario_and_by_it_only(self):
        walking = [self.row(t, 1 + 0.28 * t) for t in range(0, 8)]
        dead = [self.row(t, 3.2, forced=0, pathing=0, dead=1) for t in range(8, 14)]
        self.assertEqual(self.outside("death", walking + dead)["status"], "pass")
        res = self.outside("dimension", walking + dead)
        self.assertFalse(res["checks"]["never died"])


class ScriptTests(unittest.TestCase):
    def test_events_are_written_for_the_mod_in_tick_order(self):
        events = [{"t": 10, "command": "b goto 1 2 3"}, {"t": 2, "chat": "open"}, {"t": 3, "set": "b set allowBreak false"}, {"t": 10, "console": "fill 1 2 3 4 5 6 minecraft:air"},
                  {"t": 70, "probe": [10, 20]}, {"t": 70, "rebase": True}]
        self.assertEqual(run.events_text(events), "3\tset\tb set allowBreak false\n10\tcommand\tb goto 1 2 3\n10\tconsole\tfill 1 2 3 4 5 6 minecraft:air\n70\tprobe\t10 20\n70\trebase\t\n")
        with self.assertRaises(ValueError):
            run.events_text([{"t": 1, "chat": "close"}])

    def test_every_event_of_every_scenario_is_one_the_mod_plays(self):
        for sc in scenarios.all_scenarios():
            run.events_text(sc["events"])

    def test_the_tick_of_a_stop_comes_from_the_notes_the_mod_wrote(self):
        notes = [(10, "command", "b goto 5 5 5"), (71, "command", "b stop"), (500, "command", "b stop")]
        self.assertEqual(run.stop_at({"stop_tick": 70}, notes), 71)
        self.assertEqual(run.stop_at({"stop_tick": 300}, notes), 300)

    def test_a_record_is_done_when_its_result_line_is_there(self):
        with tempfile.TemporaryDirectory() as d:
            self.assertFalse(run.record_done(d, "a"))
            with open(os.path.join(d, "l3-result.txt"), "w") as f:
                f.write(json.dumps({"name": "b"}) + "\n")
            self.assertFalse(run.record_done(d, "a"))
            with open(os.path.join(d, "l3-result.txt"), "a") as f:
                f.write(json.dumps({"name": "a"}) + "\n")
            self.assertTrue(run.record_done(d, "a"))

    def test_the_mods_rows_have_the_columns_the_judge_reads(self):
        # The header of mod/src/game/runtime.rs, "L3 recorder": the judge reads the rows by these names.
        src = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "mod", "src", "game", "runtime.rs")
        header = re.search(r'String::from\("(t,x,y,z[^"\\]*)\\n"\)', open(src).read()).group(1)
        self.assertEqual(header, JudgeTests.HEADER)
        for name in ("forced", "pathing", "calculating", "dead", "dim", "tick_us", "mk", "mcost"):
            self.assertIn(name, header.split(","))


if __name__ == "__main__":
    unittest.main()
