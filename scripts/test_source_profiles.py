import copy
import unittest

from source_profiles import check_profiles, manifest_id


class PerProfileGate(unittest.TestCase):
    def setUp(self):
        self.manifest = dict(
            schema_version=1,
            compiler_commit="a" * 40,
            compiler_flags=["--fflags=false"],
            debug_level=1,
            optimization_levels=[0, 1, 2],
            sources=[dict(repo="Lib", file="src/init.luau", source_sha256="1" * 64)],
        )
        self.group = dict(name="test", profiles={"Lib": {"src/init.luau": ["proved", "unknown", "different"]}})
        self.lock = dict(
            schema_version=1, compiler_commit="a" * 40, compiler_flags=["--fflags=false"],
            debug_level=1, bytecode_version=9, optimization_levels=[0, 1, 2], lifter_args=[],
            manifests={manifest_id(self.manifest): self.group},
        )
        self.report = dict(
            schema_version=1, compiler_commit_expected="a" * 40, compiler_flags=["--fflags=false"],
            lifter_args=[], bytecode_version=9, rows=[
                dict(**self.manifest["sources"][0], opt=i, status="passed", dataflow=dict(status=status))
                for i, status in enumerate(("proved", "unknown", "different"))
            ])

    def check(self):
        return check_profiles(self.manifest, self.report, self.lock)

    def test_improvements_cannot_hide_a_lost_certificate(self):
        rows = self.report["rows"]
        rows[0]["dataflow"]["status"] = "unknown"
        for row in rows[1:]:
            row["dataflow"]["status"] = "proved"
        rows.reverse()
        result = self.check()
        self.assertEqual(result["total"], 3)
        self.assertEqual(result["transitions"]["unknown->proved"], 1)
        self.assertEqual([r["opt"] for r in result["regressions"]], [0])

    def test_directive_replay_cannot_replace_a_lost_certificate(self):
        row = self.report["rows"][0]
        row["dataflow"]["status"] = "different"
        row["directive_check"] = dict(status="replayed", dataflow=dict(status="proved"))
        self.assertEqual(self.check()["regressions"][0]["current"], "different")

    def test_failures_and_new_disagreements_are_reported(self):
        self.assertEqual(self.check()["regressions"], [])
        a, b, c = self.report["rows"]
        a["status"] = "expected_refusal"
        b["dataflow"]["status"] = "different"
        c["status"] = "failed"
        self.assertEqual([r["current"] for r in self.check()["regressions"]],
                         ["expected_refusal", "different", "failed"])

    def test_no_missing_duplicate_or_relabelled_profile(self):
        clean = self.report["rows"]
        for rows in [clean[:-1], clean + clean[:1], [*clean[1:], dict(clean[0], opt=False)],
                     [*clean[1:], dict(clean[0], source_sha256="b" * 64)]]:
            self.report["rows"] = rows
            with self.assertRaises(ValueError):
                self.check()

    def test_compiler_flags_options_and_manifest_are_bound(self):
        for key, value in (("compiler_flags", []), ("compiler_commit_expected", "bad"),
                           ("bytecode_version", 14), ("lifter_args", ["--no-deinline"])):
            with self.subTest(key=key), self.assertRaises(ValueError):
                check_profiles(self.manifest, dict(self.report, **{key: value}), self.lock)
        with self.assertRaises(ValueError):
            check_profiles(dict(self.manifest, debug_level=0), self.report, self.lock)

    def test_incomplete_or_invented_baseline_is_rejected(self):
        source = copy.deepcopy(self.group["profiles"])
        for values in ([], ["unknown"], ["proved", "unknown", "invented"]):
            self.group["profiles"]["Lib"]["src/init.luau"] = values
            with self.assertRaises(ValueError):
                self.check()
        self.group["profiles"] = source
        del self.group["profiles"]["Lib"]
        with self.assertRaises(ValueError):
            self.check()
