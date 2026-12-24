import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from types import SimpleNamespace
from unittest.mock import patch

from bytecode_roundtrip import BytecodeError, parse_chunk
import engine_shadow as shadow


class ReleaseControl(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        self.inputs = self.root / "inputs"
        self.inputs.mkdir()
        self.data = b"\x09\x04opaque-raw-bytes"
        (self.inputs / "secret-name.luaubc").write_bytes(self.data)
        self.policy = self.root / "policy.json"
        self.args = SimpleNamespace(input=self.inputs, key=1, group="trial", report=self.root / "report.json",
                                    lifter=self.root / "next", stable=self.root / "old", policy=None, emit=None,
                                    files=3, seconds=10, timeout=1, input_bytes=1024, output_bytes=1024, rollback=False,
                                    selected_only=False)
        self.args.lifter.write_bytes(b"next")
        self.args.stable.write_bytes(b"old")
        self.builds = dict(candidate=shadow.digest(b"next"), stable=shadow.digest(b"old"))
        self.rule = dict(version=9, key=1, group="trial", percent=100)

    def write_policy(self, *rules):
        self.policy.write_text(json.dumps(dict(schema=shadow.SCHEMA, builds=self.builds, routes=rules)))
        self.args.policy = self.policy

    def execute(self, *args, **kwargs):
        data = args[0].read_bytes()
        return dict(status="emitted", sha256=shadow.digest(data)), data

    def test_pins_scope_rollout_and_do_not_publish_unselected_sources(self):
        self.write_policy(self.rule)
        self.args.emit = self.root / "generated"
        (self.inputs / "old-profile.luaubc").write_bytes(b"\x08\x04older")
        with patch.object(shadow, "run", self.execute):
            report = shadow.compare(self.args)
        self.assertEqual(report["compared"], 2)
        self.assertEqual(report["saved"], 2)
        self.assertEqual((self.args.emit / "secret-name.luau").read_bytes(), b"next")
        self.assertEqual((self.args.emit / "old-profile.luau").read_bytes(), b"old")
        serialized = json.dumps(report)
        for secret in ["secret-name", "opaque-raw-bytes", str(self.inputs)]:
            self.assertNotIn(secret, serialized)
        self.assertEqual((self.inputs / "secret-name.luaubc").read_bytes(), self.data)
        with self.assertRaises(ValueError):
            shadow.compare(self.args)

    def test_only_explicit_cohorts_advance_and_slices_are_nested(self):
        def vote(**change):
            self.write_policy(self.rule | change)
            routes = shadow.load_policy(self.policy, self.builds)
            return {n for n in range(100) if shadow.select(routes, 9, "trial", 1, f"{n:064x}"[-16:]) == "candidate"}
        self.assertEqual(vote(percent=0), set())
        self.assertTrue(vote(percent=12) < vote(percent=15) < vote())
        self.assertFalse(vote(group="other") or vote(key=203) or vote(version=8))

    def test_selected_only_avoids_the_other_process(self):
        self.args.selected_only = True
        self.write_policy(self.rule)
        with patch.object(shadow, "run", side_effect=self.execute) as ran:
            report = shadow.compare(self.args)
        self.assertEqual(ran.call_count, 1)
        self.assertEqual(ran.call_args.args[0], self.args.lifter)
        self.assertFalse(report["shadow"])
        self.assertEqual(report["compared"], 0)
        self.assertNotIn("stable", report["rows"][0])

    def test_unknown_or_mutated_release_is_never_silently_enabled(self):
        for rules in [(self.rule, self.rule), (self.rule | dict(percent=True),),
                      (self.rule | dict(key=1.0),), (self.rule | dict(version=-1),),
                      (self.rule | dict(extra=1),), (self.rule | dict(percent=101),)]:
            self.write_policy(*rules)
            with self.assertRaises(ValueError):
                shadow.load_policy(self.policy, self.builds)
        self.write_policy(self.rule)
        self.args.lifter.write_bytes(b"another build")
        with self.assertRaises(ValueError):
            shadow.compare(self.args)
        self.policy.write_text('{"schema":1,"schema":2}')
        with self.assertRaises(ValueError):
            shadow.load_policy(self.policy, self.builds)

    def test_rollback_needs_neither_the_experimental_executable_nor_its_policy(self):
        self.args.lifter = None
        self.args.policy = self.policy
        self.args.rollback = True
        self.args.emit = self.root / "selected"
        with patch.object(shadow, "run", side_effect=self.execute) as ran:
            report = shadow.compare(self.args)
        self.assertEqual(ran.call_count, 1)
        self.assertEqual(ran.call_args.args[0], self.args.stable)
        self.assertEqual(report["compared"], 0)
        self.assertNotIn("candidate", report["rows"][0])
        self.assertEqual((self.args.emit / "secret-name.luau").read_bytes(), b"old")

    def test_limits_are_enforced_before_the_next_process(self):
        (self.inputs / "z.luaubc").write_bytes(self.data)
        self.args.files = 1
        with patch.object(shadow, "run", side_effect=self.execute) as ran:
            report = shadow.compare(self.args)
        self.assertEqual(report["stopped"], "files")
        self.assertEqual(ran.call_count, 2)
        self.args.files = 2
        self.args.input_bytes = len(self.data)
        with patch.object(shadow, "run", side_effect=self.execute) as ran:
            report = shadow.compare(self.args)
        self.assertEqual(report["rows"][-1]["status"], "input_limit")
        self.assertEqual(ran.call_count, 2)
        self.args.timeout = float("nan")
        with self.assertRaises(ValueError):
            shadow.compare(self.args)

    def test_unavailable_shadow_never_replaces_a_selected_result(self):
        self.args.emit = self.root / "chosen"
        def test_run(*args, **kwargs):
            if args[0] == self.args.lifter:
                return dict(status="timeout"), None
            return self.execute(*args, **kwargs)
        with patch.object(shadow, "run", side_effect=test_run):
            report = shadow.compare(self.args)
        self.assertEqual(report["rows"][0]["comparison"], "unavailable")
        self.assertEqual((self.args.emit / "secret-name.luau").read_bytes(), b"old")

    def test_timeout_and_output_limit_never_return_partial_source(self):
        def invoke():
            return shadow.run(self.args.lifter, self.data, "a", 203,
                              timeout=1, output_bytes=1, directory=self.root / "scratch")
        work = self.root / "scratch"
        work.mkdir()
        with patch.object(shadow.subprocess, "run", side_effect=subprocess.TimeoutExpired("cmd", 1)):
            outcome, data = invoke()
        self.assertEqual(outcome["status"], "timeout")
        self.assertIsNone(data)
        work = self.root / "bounded"
        work.mkdir()
        def write(command, **kwargs):
            self.assertIn("203", command)
            root = work / "out"
            root.mkdir()
            (root / "a.luau").write_bytes(b"return 1")
            return subprocess.CompletedProcess(command, 0)
        with patch.object(shadow.subprocess, "run", side_effect=write):
            outcome, data = shadow.run(self.args.lifter, self.data, "a", 203,
                                       timeout=1, output_bytes=1, directory=work)
        self.assertEqual(outcome["status"], "output_limit")
        self.assertIsNone(data)

    def test_fixtures_encoded_as_roblox_are_listed(self):
        encoded = set()
        for path in Path(shadow.__file__).parents[1].glob("luau-lifter/tests/fixtures/*.luaubc"):
            try:
                parse_chunk(path.read_bytes(), 1)
            except BytecodeError as error:
                if "wrong key" in str(error):
                    encoded.add(path.stem)
        self.assertEqual(encoded, shadow.ROBLOX)
