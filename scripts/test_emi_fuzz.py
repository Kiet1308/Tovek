import json
import pathlib
import random
import unittest

from emi_fuzz import blocks, expressions, free_locals, leaves_loop, line_starts, operate, span


def local(name):
    return {"type": "AstExprLocal", "local": {"type": "AstLocal", "name": name}}


class EmiFuzzTests(unittest.TestCase):
    """The operators work on luau-ast trees; these trees are written by hand."""

    def test_spans_are_byte_offsets_of_zero_based_lines(self):
        data = b"local a = 1\nreturn a\n"
        starts = line_starts(data)
        node = {"location": "1,0 - 1,8"}
        a, b = span(node, starts)
        self.assertEqual(data[a:b], b"return a")

    def test_continue_only_where_a_loop_takes_it(self):
        repeat_body = {"type": "AstStatBlock", "body": [{"type": "AstStatBreak"}]}
        while_body = {"type": "AstStatBlock", "body": [{"type": "AstStatBreak"}]}
        root = {"type": "AstStatBlock", "body": [
            {"type": "AstStatRepeat", "body": repeat_body, "condition": local("x")},
            {"type": "AstStatWhile", "body": while_body, "condition": local("x")},
        ]}
        found = {id(block): (loop, resume) for block, loop, resume, _ in blocks(root)}
        self.assertEqual(found[id(repeat_body)], (True, False))
        self.assertEqual(found[id(while_body)], (True, True))
        self.assertEqual(found[id(root)], (False, False))

    def test_a_break_of_an_inner_loop_does_not_leave(self):
        inner = {"type": "AstStatWhile", "body": {"type": "AstStatBlock", "body": [{"type": "AstStatBreak"}]}}
        self.assertFalse(leaves_loop({"type": "AstStatBlock", "body": [inner]}))
        self.assertTrue(leaves_loop({"type": "AstStatIf", "thenbody": {"type": "AstStatBlock", "body": [{"type": "AstStatBreak"}]}}))

    def test_helpers_never_take_targets_methods_or_varargs(self):
        target = {"type": "AstExprIndexName", "expr": local("t"), "index": "x", "location": "0,0 - 0,3"}
        value = {"type": "AstExprBinary", "op": "Add", "left": local("a"), "right": {"type": "AstExprVarargs"}, "location": "0,6 - 0,13"}
        method = {"type": "AstExprCall", "self": True, "location": "0,0 - 0,9",
                  "func": {"type": "AstExprIndexName", "expr": local("o"), "index": "m", "location": "0,0 - 0,3"}, "args": []}
        found = expressions({"type": "AstStatAssign", "vars": [target], "values": [value, method]})
        kinds = [node["type"] for node in found]
        self.assertEqual(kinds, ["AstExprCall"])
        self.assertEqual(free_locals(method), ["o"])

    def test_an_operator_keeps_the_text_around_it(self):
        data = b"local a = 1\nprint(a + 1)\n"
        tree = {"type": "AstStatBlock", "body": [
            {"type": "AstStatLocal", "location": "0,0 - 0,11", "vars": [], "values": []},
            {"type": "AstStatExpr", "location": "1,0 - 1,12", "expr": {
                "type": "AstExprCall", "location": "1,0 - 1,12", "func": {"type": "AstExprGlobal", "global": "print"},
                "args": [{"type": "AstExprBinary", "op": "Add", "location": "1,6 - 1,11", "left": local("a"),
                          "right": {"type": "AstExprConstantNumber", "value": 1}}]}},
        ]}
        seen = set()
        for seed in range(60):
            result = operate(data, json.loads(json.dumps(tree)), random.Random(seed), [0])
            if result is None:
                continue
            text, description = result
            seen.add(description.split(" ")[0])
            self.assertIn(b"local a = 1", text)
            if description.startswith("helper"):
                self.assertTrue(b"local function dixHelper1(a) return a + 1 end" in text
                                or b"local function dixHelper1(a) return print(a + 1) end" in text, text)
                self.assertIn(b"dixHelper1(a)", text.split(b"end", 1)[1])
        self.assertTrue({"dead-exit", "helper"} <= seen, seen)


if __name__ == "__main__":
    unittest.main()
