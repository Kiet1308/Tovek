import unittest

import dix


class ReadabilityLines(unittest.TestCase):
    def lines(self, text):
        return dix.shape({}, text)["lines"]

    def test_a_block_comment_is_not_code(self):
        self.assertEqual(self.lines("--[[\n\tDecompiled\n\n\tSize: 1\n]]\n\nlocal a = 1 --[[ one ]]\nprint(a) -- two\n"), 2)
        self.assertEqual(self.lines("--[==[\n]]\nx\n]==]\nprint(1)\n"), 1)

    def test_a_string_that_looks_like_one_stays(self):
        self.assertEqual(self.lines('print("--[[")\nprint(2)\nprint("]]")\n'), 3)
        self.assertEqual(self.lines("print([[\n--[=[\nx\n]=]\n]])\n"), 4)  # its `--` line was never counted
        self.assertEqual(self.lines("-- see --[[\nprint(1)\nprint(']]')\n"), 2)


if __name__ == "__main__":
    unittest.main()
