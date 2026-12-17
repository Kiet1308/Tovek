"""Controls for Luau optimization overrides on frozen public sources."""
from contextlib import ExitStack
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from public_source_roundtrip import check_directive, directive_summary


class DirectiveReplay(unittest.TestCase):
    def setUp(self):
        contexts = ExitStack()
        self.addCleanup(contexts.close)
        root = Path(contexts.enter_context(tempfile.TemporaryDirectory()))
        self.source = root / "module.luau"
        self.emitted = root / "module.out.luau"
        self.source.write_bytes(b"--!optimize 2\nreturn 1")
        self.emitted.write_bytes(b"return 1")
        self.calls = []
        contexts.enter_context(patch("public_source_roundtrip.compile_source", self.compile))
        self.parse = contexts.enter_context(patch("public_source_roundtrip.parse_chunk", return_value="rebuilt"))
        self.compare = contexts.enter_context(patch("public_source_roundtrip.compare_dataflow",
                                                    return_value={"status": "proved"}))
        self.compiled = [b"requested", b"input", b"candidate"]

    def compile(self, args, path, opt, debug):
        self.calls.append((path.read_bytes(), opt, debug))
        return self.compiled[len(self.calls) - 1]

    def replay(self):
        return check_directive(object(), self.source, self.emitted, 0, 1, b"input", "original")

    def test_line_and_offsets_survive_blanking(self):
        text = b"\xef\xbb\xbf--!optimize  2\t\r\n--!strict\r\nreturn 1"
        self.source.write_bytes(text)
        result = self.replay()
        control = text[:3] + b" " * (text.index(b"\r") - 3) + text[text.index(b"\r"):]
        self.assertEqual(self.calls, [(control, 0, 1), (control, 2, 1), (b"return 1", 2, 1)])
        self.assertEqual(self.source.read_bytes(), text)
        self.assertEqual(result["status"], "replayed")
        self.assertEqual(result["dataflow"]["status"], "proved")
        self.assertFalse(result["control_matches_requested"])
        self.assertTrue(result["control_matches_declared"])
        self.parse.assert_called_once_with(b"candidate", 1)
        self.compare.assert_called_once_with("original", "rebuilt")

    def test_unrecognized_conflicting_and_same_level_are_skipped(self):
        for text in (b"return '--!optimize 2'", b" --!optimize 2", b"--!optimize 0\n",
                     b"--!optimize 3", b"--!optimize\t2", b"--!optimize 20",
                     b"--!optimize 2x", b"--!optimize 2\n--!optimize 1",
                     b"--!optimize 2\n--!native\n"):
            with self.subTest(text=text):
                self.source.write_bytes(text)
                self.assertIsNone(self.replay())
        self.assertFalse(self.calls)

    def test_mismatched_input_never_compares_output(self):
        self.compiled[1] = b"changed"
        result = self.replay()
        self.assertEqual(result["status"], "input_mismatch")
        self.assertNotIn("dataflow", result)
        self.assertEqual(len(self.calls), 2)
        self.compare.assert_not_called()

    def test_output_cannot_select_the_alternative_level(self):
        self.emitted.write_bytes(b"--!optimize 1\nreturn 1")
        self.assertEqual(self.replay()["status"], "output_override")
        self.assertFalse(self.calls)

    def test_different_and_indistinguishable_controls_stay_visible(self):
        self.compiled[0] = b"input"
        self.compare.return_value = {"status": "different"}
        replay = self.replay()
        self.assertTrue(replay["control_matches_requested"])
        rows = [dict(dataflow=dict(status="unknown"), directive_check=replay), {},
                dict(directive_check=dict(status="error"))]
        self.assertEqual(directive_summary(rows), dict(total=2, changed_input=0,
            status={"replayed": 1, "error": 1}, dataflow={"different": 1}))
        self.assertEqual(rows[0]["dataflow"]["status"], "unknown")
