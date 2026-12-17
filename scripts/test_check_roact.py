import unittest

from check_roact import check_trace


class RoactTrace(unittest.TestCase):
    def setUp(self):
        self.paths = ["example.spec", "library"]
        self.events = [
            "require\texample.spec", "suite\tfeatures", "require\tlibrary", "skip\tupstream",
            "case\tit works", "check\tequal", "passed", "complete\t2",
        ]

    def test_skips_are_not_executed_cases(self):
        counts = check_trace(self.events, self.paths)
        self.assertEqual(counts["passed"], 1)
        self.assertEqual(counts["skip"], 1)
        self.assertEqual(counts["check"], 1)

    def test_incomplete_unknown_and_reordered_observations_fail(self):
        for index, change in ((0, "require\tlibrary"), (1, "check\tok"), (2, "require\tunknown"),
                              (4, "skip\tit works"), (5, "case\tnested"), (6, "check\tok"),
                              (7, "complete\t1")):
            with self.subTest(change=change), self.assertRaises(ValueError):
                check_trace([*self.events[:index], change, *self.events[index+1:]], self.paths)
        for events in ([], self.events[:-1], self.events + ["complete\t2"]):
            with self.assertRaises(ValueError):
                check_trace(events, self.paths)
