import argparse
from pathlib import Path
import tempfile
import unittest
from unittest import mock

import program_fuzz


class ProgramFuzz(unittest.TestCase):
    def test_a_seed_is_one_program(self):
        texts = [program_fuzz.render(program_fuzz.program(seed)) for seed in range(12)]
        self.assertEqual(texts, [program_fuzz.render(program_fuzz.program(seed)) for seed in range(12)])
        self.assertEqual(len(set(texts)), 12)
        self.assertTrue(all("log(" in text for text in texts))

    def test_a_crowded_program_has_long_calls_or_many_variables(self):
        draw = lambda: [program_fuzz.render(program_fuzz.program(seed, crowded=True)) for seed in range(12)]
        texts = draw()
        self.assertEqual(texts, draw())
        long = [text for text in texts if "local function f(p0, " in text]
        self.assertTrue(0 < len(long) < 12)
        self.assertTrue(all(max(line.count(", ") for line in text.split("\n")) > 90 for text in long))
        self.assertTrue(all(text.count("local ") > 20 for text in texts if text not in long))

    def test_a_failure_keeps_only_what_it_needs(self):
        def check(batch, rows):
            return {name: ("diff", "") for name, path, *_ in rows if "log(" in Path(path).read_text(encoding="latin-1")}

        args = argparse.Namespace(seconds=20)
        with tempfile.TemporaryDirectory() as work, mock.patch.object(program_fuzz.Batch, "check", check):
            small = program_fuzz.reduce(args, program_fuzz.program(4), (1, 1), "diff", Path(work) / "reduce")
        self.assertIn("log(", small)
        self.assertLess(len(small), 60)


if __name__ == "__main__":
    unittest.main()
