# baritone-rs test tool. LGPL-3.0-or-later, see LICENSE.
"""Checks tools/probes.py without the game: the manifest of a staged probe takes the commit it is given, and the judges read a run the way
probes.py says."""
import os
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import probes  # noqa: E402

PIN = "0123456789abcdef0123456789abcdef01234567"


class StageTests(unittest.TestCase):
    def test_each_tool_takes_the_pin_it_is_given(self):
        for tool in probes.TOOLS:
            with tempfile.TemporaryDirectory() as stage:
                dest = probes.stage_tool(tool, os.path.join(stage, "s"), PIN, "f" * 40)
                with open(os.path.join(dest, "horizon-mod.toml")) as f:
                    text = f.read()
                self.assertIn(f'horizon = "{PIN}"', text)
                self.assertIn(f'mixins = "{"f" * 40}"', text)
                self.assertEqual(text.count("horizon = "), 1)

    def test_each_tool_has_what_the_launcher_builds(self):
        for tool in probes.TOOLS:
            for f in ("horizon-mod.toml", "Cargo.toml", "src/lib.rs"):
                self.assertTrue(os.path.exists(os.path.join(probes.HERE, tool, f)), f"{tool}/{f}")


class JudgeTests(unittest.TestCase):
    def write(self, name, text):
        d = tempfile.mkdtemp()
        with open(os.path.join(d, name), "w") as f:
            f.write(text)
        return d

    def test_walk_passes_only_after_the_last_waypoint(self):
        head = "tick,x,y,z,yaw,on_ground,waypoint,forward,sprint,jump\n"
        done = self.write("walk.csv", head + "1,0,100,0,0,1,0,1,0,0\n2,1,100,1,0,1,5,0,0,0\n")
        self.assertEqual(probes.judge_walk(done)["status"], "pass")
        timed_out = self.write("walk.csv", head + "1,0,100,0,0,1,0,1,0,0\n2,1,100,1,0,1,3,0,0,0\n")
        self.assertEqual(probes.judge_walk(timed_out)["status"], "fail")
        self.assertEqual(probes.judge_walk(tempfile.mkdtemp())["status"], "fail")

    def input_rows(self, trial, speed, moved_per_tick, game_forward=0):
        head = "trial,phase,r,x,y,z,yaw,on_ground,sprinting,sprint_modifier,vx,vz,hspeed_bps,screen,hook_calls,game_forward,game_strafe\n"
        rows = [f"{trial},drive,{i},0,100,{i * moved_per_tick},0,1,0,0,0,0,{speed},chat,1,{game_forward},0" for i in range(40)]
        return head, rows

    def test_input_speed_must_match_the_walk_and_the_idle_control(self):
        head, rows = self.input_rows("chat_walk", 4.32, 0.216)
        ok = self.write("probe.csv", head + "\n".join(rows) + "\n")
        self.assertEqual(probes.judge_input(ok)["status"], "pass")
        head, rows = self.input_rows("chat_walk", 2.0, 0.1)
        slow = self.write("probe.csv", head + "\n".join(rows) + "\n")
        self.assertEqual(probes.judge_input(slow)["status"], "fail")
        head, rows = self.input_rows("chat_idle_control", 0.0, 0.0)
        idle = self.write("probe.csv", head + "\n".join(rows) + "\n")
        self.assertEqual(probes.judge_input(idle)["status"], "pass")

    def test_input_fails_when_the_game_itself_gave_movement_with_a_screen_open(self):
        head, rows = self.input_rows("chat_walk", 4.32, 0.216, game_forward=1)
        bad = self.write("probe.csv", head + "\n".join(rows) + "\n")
        self.assertEqual(probes.judge_input(bad)["status"], "fail")

    def test_summary_lines_are_parsed(self):
        res = probes.parse_summary("TOOL x\nRESULT a kind=Break chat=true swap=true client_tick=Some(13) server_tick=None ticks_run=19\n")
        self.assertEqual(res["a"]["client_tick"], 13)
        self.assertIsNone(res["a"]["server_tick"])
        self.assertEqual(res["a"]["chat"], "true")


if __name__ == "__main__":
    unittest.main()
