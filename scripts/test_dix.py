import argparse
import json
from pathlib import Path
import random
import tempfile
import unittest
from unittest import mock

import dix
from fuzz_roundtrip import generate, source_of
from source_fidelity import common_subsequence, likeness


class Luau:
    """Syntax trees as luau-ast prints them, for a text of one word a cell."""

    def __init__(self, text):
        self.text, self.cursor = text, 0

    def at(self, word):
        begin = self.text.index(word, self.cursor)
        self.cursor = begin + len(word)
        return f"0,{begin} - 0,{self.cursor}"

    def local(self, name):
        return {"type": "AstLocal", "name": name, "location": self.at(name)}

    def use(self, local):
        return {"type": "AstExprLocal", "local": local, "location": self.at(local["name"])}


def block(*body):
    return {"type": "AstStatBlock", "body": list(body)}


def declare(local, value):
    return {"type": "AstStatLocal", "vars": [local], "values": [value] if value else []}


def call(name, *args):
    return {"type": "AstStatExpr", "expr": {"type": "AstExprCall", "self": False, "args": list(args),
                                            "func": {"type": "AstExprGlobal", "global": name}}}


def number(value):
    return {"type": "AstExprConstantNumber", "value": value}


def two(first, second, *, swapped=False, junk=()):
    """local first = 1 local second = 2 print(first) warn(second, second)"""
    luau = Luau(f"local {first} = 1 local {second} = 2 print({first}) warn({second}, {second})" + " ".join(junk))
    a, b = luau.local(first), luau.local(second)
    body = [declare(a, number(1)), declare(b, number(2)), call("print", luau.use(a)), call("warn", luau.use(b), luau.use(b))]
    return luau.text, block(*body, *(declare(luau.local(name), None) for name in junk))


class Alignment(unittest.TestCase):
    def test_the_subsequence_is_common_and_longest(self):
        for seed in range(300):
            rng = random.Random(seed)
            a, b = ([rng.randrange(4) for _ in range(rng.randrange(20))] for _ in range(2))
            length = [[0] * (len(b) + 1) for _ in range(len(a) + 1)]
            for i, x in enumerate(a):
                for j, y in enumerate(b):
                    length[i + 1][j + 1] = length[i][j] + 1 if x == y else max(length[i][j + 1], length[i + 1][j])
            pairs = common_subsequence(a, b)
            self.assertEqual(len(pairs), length[-1][-1])
            self.assertTrue(all(a[i] == b[j] for i, j in pairs))
            self.assertTrue(all(p[0] < q[0] and p[1] < q[1] for p, q in zip(pairs, pairs[1:])))

    def test_the_source_has_full_marks(self):
        _, tree = two("speed", "limit")
        self.assertEqual(likeness(tree, tree), dict(struct=1, names=1, paired=1))

    def test_a_name_counts_only_on_its_own_variable(self):
        _, tree = two("speed", "limit")
        self.assertEqual(likeness(tree, two("limit", "speed")[1])["names"], 0)
        self.assertEqual(likeness(tree, two("v1", "v2")[1]), dict(struct=1, names=0, paired=1))
        self.assertEqual(likeness(tree, two("Speed", "v2")[1])["names"], 0.5)

    def test_names_nobody_needs_cost_points(self):
        _, tree = two("speed", "limit")
        junk = likeness(tree, two("speed", "limit", junk=("i", "value"))[1])
        self.assertAlmostEqual(junk["names"], 2 * 2 / (2 + 4))
        self.assertLess(junk["struct"], 1)

    def test_the_wrong_variable_costs_structure(self):
        _, tree = two("speed", "limit")
        wrong = json.loads(json.dumps(tree))
        wrong["body"][2]["expr"]["args"] = [tree["body"][3]["expr"]["args"][0]]
        self.assertLess(likeness(tree, wrong)["struct"], 1)

    def test_an_empty_output_gets_next_to_nothing(self):
        _, tree = two("speed", "limit")
        nothing = likeness(tree, block({"type": "AstStatReturn", "list": [{"type": "AstExprConstantNil"}]}))
        self.assertEqual(nothing["names"], 0)
        self.assertLess(nothing["struct"], 0.2)


class Controls(unittest.TestCase):
    def test_variables_are_renamed_in_the_text(self):
        text, tree = two("speed", "limit")
        self.assertEqual(dix.renamed(text.encode(), tree, lambda n, name, function: f"v{n + 1}"),
                         b"local v1 = 1 local v2 = 2 print(v1) warn(v2, v2)")

    def test_shuffled_names_all_move_and_never_hide_a_global(self):
        text, tree = two("speed", "limit")
        self.assertEqual(dix.shuffled(text.encode(), tree), b"local limit = 1 local speed = 2 print(limit) warn(speed, speed)")
        text, tree = two("print", "limit")  # `print` is also the global the program calls
        self.assertEqual(dix.shuffled(text.encode(), tree), text.encode())

    def test_the_control_rows(self):
        text, tree = two("speed", "limit")
        tree["body"][0]["location"] = "0,0 - 0,15"
        with tempfile.TemporaryDirectory() as folder, mock.patch.object(dix, "parse_ast", return_value=tree):
            out, sha = Path(folder), "a" * 64
            dix.put(out / "source.luau", text.encode())
            dix.put(out / "tools/mine" / f"{sha}.luau", text.encode())
            dix.save(out / "tools/mine" / f"{sha}.json", dict(status="output"))
            dix.controls(argparse.Namespace(out=out, junk="Mine", index="2", workers=1),
                         dict(tools=dict(ast=dict(path="")), cases=[dict(id="a", input=sha)]),
                         dict(left_out={}, texts={sha: "source.luau"}))
            made = {path.parent.name: path.read_text() for path in out.glob(f"tools/*/{sha}.luau")}
        self.assertEqual(made, {"mine": text, "source": text, "return-nil": "return nil\n",
                                "source-names-v1": "local v1 = 1 local v2 = 2 print(v1) warn(v2, v2)",
                                "source-names-shuffled": "local limit = 1 local speed = 2 print(limit) warn(speed, speed)",
                                "mine-junk-names": f"do local {', '.join(dix.JUNK)} end {text}"})

    def test_a_source_below_full_marks_stops_the_scoring(self):
        dix.demand(True, {})
        with self.assertRaisesRegex(SystemExit, "source itself"):
            dix.demand(False, {"a": "right", "b": "wrong"})


class Inline(unittest.TestCase):
    def test_a_call_counts_in_its_place(self):
        tree = lambda *names: block(*map(call, names))
        source, pairs = tree("open", "helper", "close"), [("<main>", "helper"), ("<main>", "prequire")]
        self.assertEqual(dix.inline(source, source, pairs), 1)
        self.assertEqual(dix.inline(source, tree("open", "close"), pairs), 0)
        self.assertEqual(dix.inline(source, tree("open", "close", "helper"), pairs), 0)
        self.assertAlmostEqual(dix.inline(source, tree("open", "helper", "close", "helper"), pairs), 2 / 3)
        self.assertIsNone(dix.inline(tree("prequire"), tree("prequire"), [("<main>", "prequire")]))


class Texts(unittest.TestCase):
    def test_lines_move_but_strings_stay(self):
        text = b'local a = [[\n\n]] -- [[ x\nlocal b = "x\\\ny"\nprint(a, b)\n'
        self.assertEqual(dix.moved(text), b'local a = [[\n\n]] -- [[ x\n\nlocal b = "x\\\ny"\n\nprint(a, b)\n\n')

    def test_one_planted_error_changes_one_word_of_the_code(self):
        text = b'-- 1 < 2\nlocal t = "1 < 2" .. [[ and ]] return a <= 9, t\n'
        errors = dix.planted(text, random.Random(1), 9)
        self.assertEqual(sorted(errors), sorted([text.replace(b"<=", b"<"), text.replace(b"9", b"10")]))


class Outcomes(unittest.TestCase):
    def outcome(self, receipt, *, rebuilt="chunk", same=True, suite="run"):
        outputs = object.__new__(dix.Outputs)
        outputs.receipts, outputs.bench = {"a": receipt}, mock.Mock(same=lambda case, chunks: same)
        outputs.rebuilt = lambda sha, case: rebuilt
        return outputs.outcome(dict(input="a", suite=suite))

    def test_what_became_of_a_case(self):
        self.assertEqual(self.outcome(dict(status="output")), "right")
        self.assertEqual(self.outcome(dict(status="output"), same=False), "wrong")
        self.assertEqual(self.outcome(dict(status="output"), same=False, suite="public"), "right")
        self.assertEqual(self.outcome(dict(status="output"), rebuilt=None), "broken")
        self.assertEqual(self.outcome(dict(status="timeout")), "refused")
        self.assertEqual(self.outcome(dict(status="error", http=422)), "refused")
        self.assertEqual(self.outcome(dict(status="error", http=413)), "service")
        self.assertEqual(self.outcome(dict(status="timeout", http=None)), "service")

    def test_an_output_is_compiled_at_the_level_of_its_input(self):
        with tempfile.TemporaryDirectory() as folder:
            outputs = object.__new__(dix.Outputs)
            outputs.folder, outputs.receipts = Path(folder), {"a": dict(status="output")}
            outputs.bench = mock.Mock(compile=mock.Mock(return_value=b"x"))
            outputs.rebuilt("a", dict(suite="fuzz", opt=0, debug=2))
            outputs.bench.compile.assert_called_once_with(Path(folder) / "a.luau", 0, 2, True)


class Same(unittest.TestCase):
    def test_a_generated_program_prints_what_its_input_printed(self):
        bench = dix.Bench(Path(), dict.fromkeys(("compiler", "vm", "ast"), dict(path="")), [])
        bench.inputs, bench.driver = lambda case: [], lambda text, vector: "driver"
        chunk, printed = mock.Mock(), mock.Mock(returncode=0, stdout=b"1:2\r\n")
        with mock.patch.object(dix.subprocess, "run", return_value=printed) as run:
            for reference in ("1:2\n", bench.generated(chunk)):  # the text in plans of version 1, else its hash
                self.assertTrue(bench.same(dict(suite="fuzz", reference=reference), [chunk]))
            self.assertFalse(bench.same(dict(suite="fuzz", reference="1:3\n"), [chunk]))
            printed.returncode = 1
            self.assertFalse(bench.same(dict(suite="fuzz", reference="1:2\n"), [chunk]))
            self.assertEqual(run.call_count, 7)  # a difference must show twice


def row(failed, *, kind="cli", struct=1.0, programs=100):
    row = dict(kind=kind, failed=dict(real=[], generated=list(range(failed))), names={"file": 0.5}, struct={"file": struct})
    row["scores"] = dix.totals(row, draw(programs))
    return row


def draw(programs):
    return dict(real=dict(file=1), generated=dict.fromkeys(range(programs), 1), module={})


class Points(unittest.TestCase):
    def test_a_factor_of_ten_is_worth_25_points(self):
        self.assertAlmostEqual(dix.points(999, 99), 25)
        self.assertAlmostEqual(dix.points(999, 9), 50)
        self.assertAlmostEqual(dix.points(210, 0), 58.1, places=1)
        self.assertEqual(dix.points(99_999, 0), 100)
        self.assertEqual(dix.points(210, 210), 0)

    def test_the_index_is_half_correct_and_a_quarter_each(self):
        scores = row(0)["scores"]
        self.assertAlmostEqual(scores["correct"], (dix.points(1, 0) + dix.points(100, 0)) / 2)
        self.assertAlmostEqual(scores["index"], scores["correct"] / 2 + 100 / 4 + 50 / 4)

    def test_no_failure_seen_is_no_proof_of_none(self):
        # Clopper-Pearson: 0 of 100 leaves rates up to 1 - 0.025 ** 0.01 = 3.6%.
        clean, times = row(0), draw(100)
        unseen, luck = 100 * (1 - 0.025 ** 0.01), dict(real=1, generated=0.025)
        self.assertAlmostEqual(dix.totals(clean, times, luck)["generated"], dix.points(100, unseen))
        self.assertAlmostEqual(dix.totals(row(5), times, luck)["generated"], dix.points(100, 5 + unseen))
        self.assertEqual(dix.totals(row(100), times, luck)["generated"], 0)

    def test_a_tool_right_wherever_another_is_right_ranks_above_it(self):
        # One failure is not drawn in a third of all rounds: that must not lift the tool above a clean one.
        rows = dict(clean=row(0, struct=0.95), one=row(1, struct=0.9))
        with mock.patch.object(dix, "ROUNDS", 400):
            dix.uncertainty(rows, dict(real=["file"], generated=list(range(100)), module=[]), 1)
        self.assertEqual([rows["clean"]["ranks"], rows["one"]["ranks"]], [[1, 1], [2, 2]])

    def test_ranks_are_shared_until_the_difference_is_sure(self):
        rows = dict(a=row(0), b=row(2), c=row(60), source=row(0, kind="control"))
        with mock.patch.object(dix, "ROUNDS", 400):
            dix.uncertainty(rows, dict(real=["file"], generated=list(range(100)), module=[]), 1)
        self.assertEqual([rows[name].get("ranks") for name in ("a", "b", "c", "source")], [[1, 2], [1, 2], [3, 3], None])
        for one in rows.values():
            for key, (low, high) in one["interval"].items():
                self.assertTrue(low <= one["scores"][key] <= high)
        self.assertLess(rows["a"]["interval"]["generated"][0], rows["a"]["scores"]["generated"] - 10)


class Score(unittest.TestCase):
    def test_a_program_is_one_item_and_a_wrong_one_is_not_read(self):
        """`a` has a wrong variant, `b` stops at an error of its own, `m` is a public module."""
        case = lambda name, suite, **more: dict(id=name, suite=suite, **more)
        cases = [case("run-a-O2g1", "run", program="a"), case("emi-a-0", "emi", program="a"), case("run-b-O2g1", "run", program="b"),
                 case("run-c-O2g1", "run", program="c"), case("emi-c-0", "emi", program="c"),
                 case("fuzz-1", "fuzz", size=1), case("fuzz-2", "fuzz", size=4), case("public-m-O2g1", "public", program="m")]
        right = {one["id"]: "right" for one in cases}
        tool = lambda label, kind: argparse.Namespace(label=label, kind=kind, receipts={})
        files = {"a": dict(struct=1, names=1, inline=None), "b": dict(struct=1, names=None, inline=1), "m": dict(struct=1, names=1, inline=1)}
        read_files = lambda args, plan, outputs, work, name: files | ({"m": None} if outputs.label == "Mine" else {})
        facts = dict(left_out={"run-c-O2g1": "moved lines"}, stops=["b"], plan="", planted={})
        with tempfile.TemporaryDirectory() as folder, mock.patch.multiple(
                dix, ROUNDS=40, checked=lambda out, plan: facts, controls=mock.Mock(), read_files=read_files,
                tools_of=lambda *_: [(tool("Source", "control"), right),
                                     (tool("Mine", "cli"), right | {"emi-a-0": "wrong", "run-a-O2g1": "refused", "fuzz-2": "service"})]):
            out = Path(folder)
            dix.save(out / "plan.json", dict(cases=cases, seed=1))
            dix.score(argparse.Namespace(out=out, index="2"))
            result = dix.read(out / "scores.json")
        self.assertEqual(result["programs"], dict(real=1, generated=2, module=2))  # `c` left with its source
        mine = result["results"]["Mine"]
        self.assertEqual(mine["counts"], dict(real=dict(wrong=1), generated=dict(right=1, service=1), module=dict(right=2)))
        self.assertEqual(mine["failed"], dict(real=["a"], generated=["fuzz-2"], module=[]))
        self.assertEqual(mine["failed_by_size"], {"1": [0, 1], "4": [1, 1]})
        self.assertEqual(mine["outcomes"]["emi-a-0"], "wrong")
        self.assertAlmostEqual(mine["scores"]["struct"], 100 / 3)  # `a` is wrong, `m` gives nothing to read
        self.assertEqual(mine["scores"]["names"], 0)  # `b` has no names to find


class Rounds(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.out = Path(folder.name)
        self.tool = self.out / "tool.exe"
        self.tool.write_bytes(b"one")
        dix.put(self.out / "lib/part.js", b"one")

    def args(self, **values):
        return argparse.Namespace(out=self.out, tool=[f"Mine={self.tool} {{input}}"], seed_from="a draw", timeout=1, rpm=1,
                                  workers=1, part=[f"Mine={self.out / 'lib'}"], **values)

    def plan(self):
        dix.save(self.out / "plan.json", dict(cases=[dict(id="a", input="1", modules=["2"]), dict(id="b", input="3")]))
        dix.save(self.out / "checked.json", dict(plan=dix.digest((self.out / "plan.json").read_bytes()), harness=dix.HARNESS,
                                                 left_out={"b": "moved lines"}))

    def test_a_frozen_round_takes_no_other_scripts_and_no_other_tool(self):
        dix.freeze(self.args())
        with self.assertRaises(SystemExit):
            dix.freeze(self.args())
        with mock.patch.object(dix, "scripts", dict), self.assertRaisesRegex(SystemExit, "scripts"):
            dix.prepare(self.args())
        self.plan()
        with mock.patch.object(dix, "decompile", side_effect=[("output", 1), ("timeout", 60), ("output", 1)]) as run:
            dix.collect(self.args())
            self.assertEqual(sorted(call.args[1].stem for call in run.call_args_list), ["1", "2"])  # `b` is left out
            scored = self.out / "tools/mine/outcomes-0.jsonl"
            scored.write_text("")
            dix.collect(self.args())
            self.assertEqual(run.call_args_list[1:], [run.call_args] * 2)  # what took too long is tried again
            self.assertFalse(scored.exists())
            for file in (self.tool, self.out / "lib/part.js"):
                file.write_bytes(b"two")
                with self.assertRaisesRegex(SystemExit, "freeze"):
                    dix.collect(self.args())
                file.write_bytes(b"one")

    def test_the_check_belongs_to_its_plan(self):
        self.plan()
        plan = dix.read(self.out / "plan.json")
        self.assertEqual(list(dix.checked(self.out, plan)["left_out"]), ["b"])
        dix.save(self.out / "plan.json", dict(cases=[]))
        with self.assertRaisesRegex(SystemExit, "check"):
            dix.checked(self.out, plan)

    def test_a_stage_goes_on_where_it_was_cut_short(self):
        journal, worked = self.out / "journal.jsonl", []
        journal.write_text('["a", 1]\n["b", ', encoding="utf-8")
        with dix.concurrent.futures.ThreadPoolExecutor(1) as pool:
            work = lambda job: worked.append(job) or job * 10
            self.assertEqual(dix.keep(journal, dict(a=1, b=2), work, pool), dict(a=1, b=20))
            self.assertEqual(dix.keep(journal, dict(a=1, b=2), work, pool), dict(a=1, b=20))
        self.assertEqual(worked, [2])


class World(unittest.TestCase):
    def test_what_luau_may_fold_is_not_recorded(self):
        for text in ("math.random", "math.randomseed"):
            self.assertNotIn(text.split(".")[1], dix.DRIVER[dix.DRIVER.index("math ="):dix.DRIVER.index("vector =")].split())
        self.assertIn('string = "byte char len sub"', dix.DRIVER)
        self.assertIn('table = "pack unpack move"', dix.DRIVER)
        self.assertIn("not silent[name]", dix.DRIVER)

    def test_the_order_of_a_table_is_no_behavior(self):
        self.assertIn("next = function(t, key)", dix.DRIVER)
        self.assertIn("pairs = function(t)", dix.DRIVER)

    def test_both_worlds_know_vector3(self):
        for driver in (dix.DRIVER, dix.FUZZ_DRIVER):
            self.assertIn("Vector3 = {", driver)

    def test_generated_programs_ask_nothing_luau_does_not_promise(self):
        plain = [source_of(generate(seed)[0]) for seed in range(60)]
        self.assertTrue(any("debug.info" in text for text in plain))
        for seed in range(60):
            text, families = dix.program(seed, 4)
            self.assertNotIn("debug.info", text)
            self.assertIn("describe(if key == 0 then 0 else key)", text)
            self.assertFalse({"frames", "closure-identity"} & set(families))
        self.assertLess(3 * sum(map(len, plain)), sum(len(source_of(generate(seed, 16)[0])) for seed in range(60)))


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
