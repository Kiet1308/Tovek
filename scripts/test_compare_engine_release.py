import os
from pathlib import Path
import sys
import tempfile
import unittest

from compare_engine_release import measure, paired, verify_inventory


class Pairing(unittest.TestCase):
    @staticmethod
    def dataset(a, b):
        return [dict(reference={"value": x}, candidate={"value": y})
                for x,y in zip(a,b,strict=True)]

    def test_keeps_each_process_pair_and_counts_warm_calls_only_once(self):
        data = self.dataset([10, 100, 40], [5, 50, 40])
        stats = paired(data, "value")
        self.assertEqual(stats["paired_median_ratio"], 2)
        self.assertEqual(stats["reference"], 40)
        self.assertEqual(stats["candidate"], 40)
        self.assertNotIn("paired_bootstrap_95", stats)

    def test_does_not_replace_missing_cpu_counters_by_zero(self):
        for invalid in (None, 0, -1):
            self.assertIsNone(paired(self.dataset([1, 1], [1, invalid]), "value"))

    def test_no_script_is_lost_by_an_extension_filter_or_a_manifest_change(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            good = dict(path="one.lua", input_sha256="x")
            locked = {"one.lua": "x"}
            verify_inventory(root, [good], locked)
            for rows in [[], [good, good], [good | dict(path="two.lua")], [good | dict(input_sha256="y")]]:
                with self.assertRaises(ValueError):
                    verify_inventory(root, rows, locked)
            (root / "two.luau").write_bytes(b"extra")
            with self.assertRaisesRegex(ValueError, "unexpected"):
                verify_inventory(root, [good], locked)

    def test_repeated_measurements_have_deterministic_session_intervals(self):
        data = self.dataset([7, 5, 3, 2, 1, 9], [1, 1, 1, 1, 1, 1])
        stats = paired(data, "value")
        self.assertEqual(stats, paired(data, "value"))
        low, high = stats["paired_bootstrap_95"]
        self.assertLessEqual(low, stats["paired_median_ratio"])
        self.assertGreaterEqual(high, stats["paired_median_ratio"])

    def test_observes_real_processes_and_fails_closed_on_tool_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            report = measure([sys.executable, "-c", "sum(range(100000))"], os.environ, path / "ok", 15)
            self.assertGreater(report["process_seconds"], 0)
            if report["cpu_seconds"] is not None:
                self.assertGreaterEqual(report["cpu_seconds"], 0)
            if report["cycles"] is not None:
                self.assertGreater(report["cycles"], 0)
            with self.assertRaises(RuntimeError):
                measure([sys.executable, "-c", "raise SystemExit(2)"], os.environ, path / "bad", 15)
