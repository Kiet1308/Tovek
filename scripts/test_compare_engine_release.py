import os
from pathlib import Path
import sys
import tempfile
import unittest

from compare_engine_release import file_measurements, latency_quantiles, measure, paired, script_costs, verify_inventory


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

    def test_first_and_warm_file_timings_are_keyed_by_manifest_index(self):
        def sample(i, offset, a, b):
            return dict(round=i, offset=offset, seconds=(a + b) / 1e9,
                        ordered_hashes_sha256="digest", file_ns=[a, b])

        rows = [sample(0, 1, 1100, 700), sample(1, 1, 250, 600), sample(2, 0, 450, 400)]
        data = file_measurements(rows, 2, 2, 1, "digest")
        self.assertEqual(data, ([1100, 700], (350, 500)))
        for change in ({"round": 2}, {"offset": 0}, {"seconds": 1}, {"ordered_hashes_sha256": "other"},
                       {"file_ns": [850]}, {"file_ns": [0, 850]}, {"file_ns": [True, 849]}):
            with self.assertRaises(ValueError):
                file_measurements([rows[0], rows[1] | change, rows[2]], 2, 2, 1, "digest")
        with self.assertRaises(ValueError):
            file_measurements(rows, 2, 3, 1, "digest")

    def test_tail_latency_uses_files_as_observations(self):
        result = latency_quantiles([list(range(100, 0, -1)), list(range(101, 201))])
        self.assertEqual(result["first_p95_seconds"], 95 / 1e9)
        self.assertEqual(result["warm_p99_seconds"], 199 / 1e9)

    def test_file_ratios_pair_sessions_before_taking_medians(self):
        items = [dict(path="test.lua", bytes=111)]
        pairs = [dict(reference=([x], [20]), candidate=([y], [10]))
                 for x, y in [(100, 10), (1, 1), (50, 100)]]
        row, = script_costs(items, pairs)
        self.assertEqual(row["first_ns"], dict(reference=50, candidate=10, paired_median_ratio=1))
        self.assertEqual(row["warm_ns"]["paired_median_ratio"], 2)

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
