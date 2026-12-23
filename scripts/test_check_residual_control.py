import json
from pathlib import Path
import tempfile
import unittest
from unittest import mock

import check_residual_control as residual


class ResidualControlTests(unittest.TestCase):
    def test_every_input_needs_an_output_of_the_source_language(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            output = root / "a/script.luau"
            output.parent.mkdir()
            check = lambda: residual.problems(["a/script.lua"], root)
            self.assertEqual(check(), ["a/script.luau: no output"])
            for text, expected in (("return 1\n", []), ("\n", ["a/script.luau: no output"]),
                                   ("local controlFlowState = 1", ["a/script.luau: synthetic control flow"]),
                                   ("goto done", ["a/script.luau: synthetic control flow"])):
                output.write_text(text)
                self.assertEqual(check(), expected)
            output.write_text("return 1")
            (root / "other.luau").write_text("return 1")
            self.assertEqual(check(), ["other.luau: unexpected output"])

    def test_the_inventory_is_complete_and_bound_to_its_bytes(self):
        manifest = json.loads(residual.MANIFEST_PATH.read_text(encoding="utf-8"))
        self.assertEqual(len(residual.fixture_manifest()), len(manifest["files"]))
        changes = (lambda m: m["files"].pop(), lambda m: m["files"].append(m["files"][0]),
                   lambda m: m["files"][0].update(bytecode_sha256="0" * 64),
                   lambda m: m["files"][0].update(fixture_sha256="0" * 64), lambda m: m.update(key=1))
        for change in changes:
            changed = json.loads(json.dumps(manifest))
            change(changed)
            with tempfile.TemporaryDirectory() as directory:
                path = Path(directory) / "manifest.json"
                path.write_text(json.dumps(changed))
                with mock.patch.object(residual, "MANIFEST_PATH", path), self.assertRaises(ValueError):
                    residual.fixture_manifest()


if __name__ == "__main__":
    unittest.main()
