import contextlib
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import semantic_roundtrip as semantic


class SemanticOracleTests(unittest.TestCase):
    def run_case(self, variant="same", *, prelude=False, stem="case", options=()):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            fixtures, work, tool = root / "fixtures", root / "work", root / "tool"
            (fixtures / "prelude").mkdir(parents=True)
            (fixtures / f"{stem}.luau").write_text("print('profile-dependent source')\n")
            if prelude:
                (fixtures / "prelude" / f"{stem}.luau").write_text("Shared = {}\n")
            tool.write_bytes(b"test tool")
            compiled, executed, flags = [], [], []

            def compile_bytecode(args, source, optimization, debug):
                compiled.append((source.parent.name, source.name, optimization, debug))
                return f"{optimization}{debug}:{source.name}".encode()

            def run(command, **kwargs):
                if command[1] == "decompile-folder":
                    inputs, output = Path(command[2]), Path(command[3])
                    flags.append((inputs.name, "--preserve-builtin-arity" in command))
                    output.mkdir()
                    log = ""
                    for path in sorted(inputs.iterdir()):
                        if variant == "refused":
                            log += f"FAIL {path.name}\n      prototype 0, pc 1: no words for it\n"
                        else:
                            text = "" if variant == "empty" else "goto x" if variant == "marker" else "print(1)\n"
                            (output / path.with_suffix(".luau").name).write_text(text)
                    return subprocess.CompletedProcess(command, int(bool(log)), "", log)
                self.assertEqual(len(command), 3)
                first, then = (Path(part) for part in command[1:])
                if prelude:
                    self.assertEqual((first.parent.name, first.read_bytes()), ("prelude", f"11:{stem}.luau".encode()))
                    bytecode = then
                else:
                    self.assertEqual(then.read_bytes(), b"01:driver.luau")
                    bytecode = first
                data = bytecode.read_bytes()
                executed.append((bytecode.parent.name, bytecode.name, data))
                output = bytecode.parent.name == "rebuilt"
                stdout, stderr, status = b"O" + data[:2] + b"\n", b"", 0
                if variant == "stderr" and output:
                    stderr = b"unexpected error\n"
                if variant == "whitespace" and output:
                    stdout = b" " + stdout
                if variant == "invalid_utf8":
                    stdout = b"\xfe\n" if output else b"\xff\n"
                if variant == "both_error":
                    stdout, stderr, status = b"", b"same runtime error\n", 1
                if variant == "timeout" and output:
                    raise subprocess.TimeoutExpired(command, kwargs["timeout"])
                return subprocess.CompletedProcess(command, status, stdout, stderr)

            argv = ["semantic_roundtrip.py", "--compiler", str(tool), "--vm", str(tool), "--lifter", str(tool),
                    "--fixtures", str(fixtures), "--keep", str(work), *options]
            with patch.object(sys, "argv", argv), patch.object(semantic, "compile_bytecode", side_effect=compile_bytecode), \
                    patch.object(semantic.subprocess, "run", side_effect=run), contextlib.redirect_stdout(io.StringIO()):
                result = semantic.main()
            return result, json.loads((work / "results.json").read_text()), compiled, executed, flags

    def test_executes_each_actual_input_and_matching_rebuilt_profile(self):
        result, report, compiled, executed, flags = self.run_case()
        self.assertEqual(result, 0)
        self.assertEqual(report["summary"], {"total": 3, "status": {"passed": 3}})
        self.assertEqual(flags, [("in", False)])
        for opt, row in enumerate(report["cases"]):
            name = f"case__O{opt}"
            self.assertEqual(row["input_observation"]["stdout"], f"O{opt}1\n")
            self.assertEqual(row["input_observation"], row["rebuilt_observation"])
            self.assertIn(("fixtures", "case.luau", opt, 1), compiled)
            self.assertIn(("out", f"{name}.luau", 0, 1), compiled)
            self.assertIn(("out", f"{name}.luau", opt, 1), compiled)
            self.assertIn(("bytecode", f"{name}.luaubc", f"{opt}1:case.luau".encode()), executed)
            self.assertIn(("rebuilt", f"{name}.luaubc", f"{opt}1:{name}.luau".encode()), executed)
        self.assertEqual(len(executed), 6)

    def test_every_debug_level_is_compiled_again_at_its_own(self):
        result, report, compiled, executed, _ = self.run_case(options=["--debug-level", "0", "--debug-level", "2"])
        self.assertEqual(result, 0)
        self.assertEqual({row["case"] for row in report["cases"]},
                         {f"case__O{opt}g{debug}" for opt in range(3) for debug in (0, 2)})
        self.assertEqual(sum(row[0] == "out" and row[2] == 2 and row[3] == 0 for row in compiled), 1)
        self.assertEqual(len(executed), 12)

    def test_a_prelude_runs_first_at_a_fixed_profile(self):
        result, report, compiled, executed, _ = self.run_case(prelude=True)
        self.assertEqual((result, report["summary"]["status"]), (0, {"passed": 3}))
        self.assertEqual([row for row in compiled if row[0] == "prelude"], [("prelude", "case.luau", 1, 1)])
        self.assertEqual(len(executed), 6)

    def test_only_replaced_libraries_get_the_strict_contract(self):
        name = min(semantic.REPLACED)
        result, _, _, _, flags = self.run_case(prelude=True, stem=name)
        self.assertEqual((result, flags), (0, [("in", False), ("in-replaced", True)]))
        fixtures = semantic.ROOT / "docs/failure_fixtures/semantic_roundtrip"
        for name in semantic.REPLACED:
            self.assertTrue((fixtures / f"{name}.luau").is_file() and (fixtures / "prelude" / f"{name}.luau").is_file(), name)

    def test_observation_changes_and_unsuccessful_execution_never_pass(self):
        for variant in ("stderr", "whitespace", "invalid_utf8", "both_error", "timeout", "refused", "empty", "marker"):
            with self.subTest(variant=variant):
                result, report, *_ = self.run_case(variant)
                self.assertEqual((result, report["summary"]["status"]), (1, {"failed": 3}))
                if variant == "refused":
                    self.assertIn("pc 1: no words for it", report["cases"][0]["error"])

    def test_observe_preserves_full_raw_bytes(self):
        stdout, stderr = b"\xff\r\n ", b"x" * 4000 + b"\xfe\n"
        process = subprocess.CompletedProcess([], 0, stdout, stderr)
        with patch.object(semantic.subprocess, "run", return_value=process):
            observed = semantic.observe("vm", "input.bc", "driver.bc")
        self.assertEqual(observed["stdout"].encode("utf-8", errors="surrogateescape"), stdout)
        self.assertEqual(observed["stderr"].encode("utf-8", errors="surrogateescape"), stderr)

    def test_a_program_of_another_version_is_no_input(self):
        args = type("Args", (), dict(compiler="luau-compile", bytecode_version=14))
        for code, output in ((0, b"\x09"), (0, b""), (1, b"\x0e")):
            process = subprocess.CompletedProcess([], code, output, b"why")
            with patch.object(semantic.subprocess, "run", return_value=process), self.assertRaises(ValueError):
                semantic.compile_bytecode(args, "case.luau", 1, 1)


if __name__ == "__main__":
    unittest.main()
