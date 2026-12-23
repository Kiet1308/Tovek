import argparse
import json
import os
from pathlib import Path
import random
import shutil
import sys
import tempfile
import unittest
from unittest import mock

import check_bench_runtime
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

    def test_a_variable_belongs_to_the_one_it_shares_most_places_with(self):
        _, tree = two("speed", "limit")  # the output lost `speed` and prints `limit` in its place
        _, limit, _, warn = tree["body"]
        merged = block(limit, call("print", warn["expr"]["args"][0]), warn)
        self.assertAlmostEqual(likeness(tree, merged)["names"], 2 / 3)

    def test_underscores_are_no_part_of_a_name(self):
        _, tree = two("speed", "max_limit")
        self.assertEqual(likeness(tree, two("_Speed", "maxLimit")[1])["names"], 1)

    def test_a_variable_in_use_is_not_hidden_by_calling_it_nothing(self):
        _, tree = two("speed", "limit")
        self.assertAlmostEqual(likeness(tree, two("speed", "_")[1])["names"], 2 / 4)
        self.assertEqual(likeness(tree, two("speed", "limit", junk=("_",))[1])["names"], 1)  # nobody reads that one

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
        outputs.receipts = {"a": receipt}
        outputs.bench = mock.Mock(same=lambda case, chunks: same, inputs=lambda case: [Path("a.luaubc")])
        outputs.rebuilt = lambda sha, case: rebuilt
        return outputs.outcome((dict(input="a", suite=suite), (0,)))

    def test_a_file_is_looked_at_alone(self):
        """`b` is refused: the program that loads it is right all the same."""
        outputs, seen = object.__new__(dix.Outputs), []
        outputs.receipts = dict(a=dict(status="output"), b=dict(status="error"), c=dict(status="output"))
        outputs.bench = mock.Mock(same=lambda case, chunks: seen.append(chunks) or True,
                                  inputs=lambda case: [Path(sha + ".luaubc") for sha in "abc"])
        outputs.rebuilt = lambda sha, case: sha.upper()
        case = dict(id="run", input="a", modules=["b", "c"], suite="run")
        self.assertEqual({key: outputs.outcome(look) for key, look in dix.looks(case).items()},
                         {"run/0": "right", "run/1": "refused", "run/2": "right"})
        self.assertEqual(seen, [["A", Path("b.luaubc"), Path("c.luaubc")], [Path("a.luaubc"), Path("b.luaubc"), "C"]])
        self.assertEqual({key: outputs.outcome(look) for key, look in dix.looks(case, together=True).items()}, {"run/0,1,2": "refused"})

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


    def test_a_difference_between_real_programs_must_show_twice(self):
        bench = dix.Bench(Path(), dict.fromkeys(("compiler", "vm", "ast"), dict(path="")), [])
        bench.world = lambda names, trace: trace
        for answers, same in ((["pass"], True), (["fail", "pass"], True), (["fail", "fail"], False), (["partial", "timeout"], False)):
            with mock.patch.object(dix, "compare", side_effect=[(answer, 0, None) for answer in answers]) as run:
                self.assertEqual(bench.compare("", [], []), same)
                self.assertEqual([call.args[1] for call in run.call_args_list], [["true", "false"]] * len(answers))
                self.assertEqual([call.args[4] for call in run.call_args_list], [bench.seen, None][:len(answers)])


SIZES = dict(real=1, generated=100, module=1)


def row(failed, *, kind="cli", struct=1.0, real=()):
    row = dict(kind=kind, failed=dict(real=list(real), generated=list(range(failed)), module=[]),
               names={"public__one__file": 0.5}, struct={"public__one__file": struct})
    row["scores"] = dix.totals(row, draw(), SIZES)
    return row


def draw():
    return dict(real=dict(a__file=1), generated=dict.fromkeys(range(100), 1), module=dict(public__one__file=1))


ITEMS = dict(real=["a__file"], generated=list(range(100)), module=["public__one__file"])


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
        self.assertAlmostEqual(scores["without_generated"], dix.points(1, 0) / 2 + 100 / 4 + 50 / 4)

    def test_what_runs_wrong_is_not_worth_reading(self):
        half = dict(row(0), failed=dict(real=["a__file"], generated=[], module=[]))
        scores = dix.totals(half, dict(draw(), real=dict(a__file=1, a__other=1)), dict(SIZES, real=2))
        self.assertEqual([scores["struct"], scores["names"]], [50, 25])

    def test_no_failure_seen_is_no_proof_of_none(self):
        # Clopper-Pearson: 0 of 100 leaves rates up to 1 - 0.025 ** 0.01 = 3.6%.
        clean, times = row(0), draw()
        unseen, luck = 100 * (1 - 0.025 ** 0.01), dict(real=1, generated=0.025)
        self.assertAlmostEqual(dix.totals(clean, times, SIZES, luck)["generated"], dix.points(100, unseen))
        self.assertAlmostEqual(dix.totals(row(5), times, SIZES, luck)["generated"], dix.points(100, 5 + unseen))
        self.assertEqual(dix.totals(row(100), times, SIZES, luck)["generated"], 0)

    def test_a_tool_right_wherever_another_is_right_ranks_above_it(self):
        # One failure is not drawn in a third of all rounds: that must not lift the tool above a clean one.
        rows = dict(clean=row(0, struct=0.95), one=row(1, struct=0.9))
        with mock.patch.object(dix, "ROUNDS", 400):
            dix.uncertainty(rows, ITEMS, 1)
        self.assertEqual([rows["clean"]["ranks"], rows["one"]["ranks"]], [[1, 1], [2, 2]])

    def test_ranks_are_shared_until_the_difference_is_sure(self):
        rows = dict(a=row(0), b=row(2), c=row(60), source=row(0, kind="control"))
        with mock.patch.object(dix, "ROUNDS", 400):
            dix.uncertainty(rows, ITEMS, 1)
        self.assertEqual([rows[name].get("ranks") for name in ("a", "b", "c", "source")], [[1, 2], [1, 2], [3, 3], None])
        for one in rows.values():
            for key, (low, high) in one["interval"].items():
                self.assertTrue(low <= one["scores"][key] <= high)
        # 0 of 100 leaves rates up to 3.6%, the lower end of a 95% interval.
        self.assertAlmostEqual(rows["a"]["interval"]["generated"][0], dix.points(100, 3.6), delta=3)

    def test_the_files_of_one_repository_are_drawn_together(self):
        self.assertEqual([dix.group_of("module", "public__owner.repo__abc"), dix.group_of("real", "tests__zef__main"),
                          dix.group_of("generated", "fuzz-1")], ["owner.repo", "tests__zef", "fuzz-1"])
        # `a` leads by one repository only: fifty files of it are no proof.
        files = [f"public__{'one' if number < 50 else f'r{number}'}__{number}" for number in range(60)]
        items = dict(ITEMS, module=files)
        rows = {label: dict(row(0), names=dict.fromkeys(files, 0.5), struct={name: lead if "one" in name else 0.5 for name in files})
                for label, lead in (("a", 0.9), ("b", 0.5))}
        with mock.patch.object(dix, "ROUNDS", 400), mock.patch.object(dix, "totals", side_effect=dix.totals) as totals:
            dix.uncertainty(rows, items, 1)
        self.assertEqual([rows[name]["ranks"] for name in "ab"], [[1, 2], [1, 2]])
        for call in totals.call_args_list:
            self.assertEqual(len({call.args[1]["module"][name] for name in files if "one" in name}), 1)


class Score(unittest.TestCase):
    def test_a_file_is_one_item(self):
        """`x__a` loads `x__b` and has a wrong variant; `x__c` stops at an error of its own; `x__d` left with its source;
        no run says anything about `x__e`; `m` is a module."""
        case = lambda name, suite, **more: dict(id=name, suite=suite, **{"input": name, **more})
        m = "public__one__m"
        cases = [case("run-x__a-O2g1", "run", program="x__a", modules=["b"]), case("emi-x__a-0", "emi", program="x__a"),
                 case("run-x__b-O2g1", "run", program="x__b"), case("run-x__c-O2g1", "run", program="x__c", modules=["b"]),
                 case("run-x__d-O2g1", "run", program="x__d"),
                 case("run-x__e-O2g1", "run", program="x__e"), case("fuzz-1", "fuzz", size=1), case("fuzz-2", "fuzz", size=4),
                 case(f"public-{m}", "public", program=m)]
        tool = lambda label, kind: argparse.Namespace(label=label, kind=kind, receipts={})
        files = {"x__a": dict(struct=1, names=1, inline=None), "x__b": dict(struct=1, names=None, inline=1), m: dict(struct=1, names=1, inline=1)}
        read_files = lambda args, plan, outputs, work, name: files | ({m: dict(struct=0.8, names=0.5, inline=0)} if outputs.label == "Mine" else {})
        facts = dict(left_out={"run-x__d-O2g1": "moved lines"}, stops=["x__c"], real=["x__a", "x__b"], plan="", planted={},
                     texts=dict(b="sources/x__b.luau"))
        asked = []

        def tools_of(args, plan, jobs):
            asked.extend(jobs)
            right = dict.fromkeys(jobs, "right")
            yield tool("Source", "control"), right
            yield tool("Mine", "cli"), right | {"emi-x__a-0": "wrong", "run-x__a-O2g1/0": "refused", "fuzz-2": "service"}
        with tempfile.TemporaryDirectory() as folder, mock.patch.multiple(
                dix, ROUNDS=40, checked=lambda out, plan: facts, controls=mock.Mock(), read_files=read_files, tools_of=tools_of):
            out = Path(folder)
            dix.save(out / "plan.json", dict(cases=cases, seed=1))
            dix.score(argparse.Namespace(out=out, index="2"))
            result = dix.read(out / "scores.json")
        self.assertEqual(asked, ["run-x__a-O2g1/0", "run-x__a-O2g1/1", "emi-x__a-0", "run-x__b-O2g1", "fuzz-1", "fuzz-2", f"public-{m}"])
        self.assertEqual(result["items"], dict(real=2, generated=2, module=1))
        self.assertEqual(result["changed"], ["no freeze.json"])
        mine = result["results"]["Mine"]
        self.assertEqual(mine["counts"], dict(real=dict(wrong=1, right=1), generated=dict(right=1, service=1), module=dict(right=1)))
        self.assertEqual(mine["failed"], dict(real=["x__a"], generated=["fuzz-2"], module=[]))
        self.assertEqual(mine["failed_by_size"], {"1": [0, 1], "4": [1, 1]})
        self.assertEqual(mine["outcomes"]["emi-x__a-0"], "wrong")
        self.assertAlmostEqual(mine["scores"]["struct"], 80 / 2)  # half the programs are right
        self.assertAlmostEqual(mine["scores"]["names"], 50 / 2)
        self.assertEqual(mine["programs"], dict(struct=100, names=100))


class Rounds(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.out = Path(folder.name)
        self.tool = self.out / "tool.exe"
        self.tool.write_bytes(b"one")
        dix.put(self.out / "lib/part.js", b"one")

    def args(self, **values):
        return argparse.Namespace(**dict(
            out=self.out, tool=[f"Mine={self.tool} {{input}}"], seed_from="a draw", timeout=1, rpm=1, workers=1,
            compiler=self.tool, vm=self.tool, ast=self.tool, labeled=None, part=[f"Mine={self.out / 'lib'}"]) | values)

    def plan(self, **more):
        for sha in "123":
            dix.put(self.out / "inputs" / (sha + ".luaubc"), sha.encode())
        dix.save(self.out / "plan.json", dict(cases=[dict(id="a", input="1", modules=["2"]), dict(id="b", input="3")], **more))
        dix.save(self.out / "checked.json", dict(plan=dix.digest((self.out / "plan.json").read_bytes()), harness=dix.HARNESS,
                                                 left_out={"b": "moved lines"}))

    def test_a_frozen_round_takes_no_other_scripts_and_no_other_tool(self):
        dix.freeze(self.args())
        with self.assertRaises(SystemExit):
            dix.freeze(self.args())
        with mock.patch.object(dix, "scripts", dict), self.assertRaisesRegex(SystemExit, "scripts"):
            dix.prepare(self.args())
        self.plan()
        given, answers = [], iter(["output", "timeout", "output"])

        def decompile(command, chunk, output, timeout, folder):
            # The input stands alone, under a name that says nothing.
            self.assertEqual([path.name for path in Path(folder).iterdir()], ["input.luaubc"])
            self.assertEqual([command[0], chunk.parent, output.parent], [str(self.tool.resolve()), Path(folder), Path(folder)])
            given.append(chunk.read_bytes())
            output.write_text("text")
            return next(answers), 1
        with mock.patch.object(dix, "decompile", decompile):
            dix.collect(self.args())
            self.assertEqual(sorted(given), [b"1", b"2"])  # `b` is left out
            self.assertEqual((self.out / "tools/mine/1.luau").read_text(), "text")
            scored = self.out / "tools/mine/outcomes-0.jsonl"
            scored.write_text("")
            dix.collect(self.args())
            self.assertEqual(given[2:], given[1:2])  # what took too long is tried again
            self.assertFalse(scored.exists())
            with self.assertRaisesRegex(SystemExit, "freeze"):
                dix.collect(self.args(tool=[f"Other={self.tool} {{input}}"]))
            for file in (self.tool, self.out / "lib/part.js"):
                file.write_bytes(b"two")
                with self.assertRaisesRegex(SystemExit, "freeze"):
                    dix.collect(self.args())
                file.write_bytes(b"one")

    def test_the_board_names_what_changed_after_the_freeze(self):
        self.assertEqual(dix.unfrozen(self.out, {}), ["no freeze.json"])
        dix.freeze(self.args())
        frozen = dix.read(self.out / "freeze.json")
        self.assertEqual(frozen["salt_sha256"], dix.digest((self.out / "salt.txt").read_bytes()))
        plan = dict(tools=frozen["luau"], freeze=dix.digest((self.out / "freeze.json").read_bytes()))
        dix.save(self.out / "tools/mine/identity.json", frozen["tools"]["Mine"])
        dix.save(self.out / "tools/source/identity.json", dict(label="Source", kind="control"))
        self.assertEqual(dix.unfrozen(self.out, plan), [])
        dix.save(self.out / "tools/late/identity.json", dict(label="Late", kind="cli"))
        now = dict(dix.scripts(), **{"dix.py": "0"})
        with mock.patch.object(dix, "scripts", lambda: now):
            self.assertEqual(dix.unfrozen(self.out, plan), ["dix.py", "Late"])
        (self.out / "tools/late/identity.json").unlink()
        self.tool.write_bytes(b"two")  # here also the compiler, the VM and the AST tool
        self.assertEqual(dix.unfrozen(self.out, dict(plan, freeze="0")), ["compiler", "vm", "ast", "freeze.json"])

    def test_modules_are_young_open_source_files_in_an_order_of_the_seed(self):
        text = lambda name: f"local {name} = 1\n".encode() * 20
        texts = {"src/a.luau": text("a"), "src/b.lua": text("b"), "src/c.luau": text("c"), "src/d.luau": text("d"),
                 "Packages/other.luau": text("other"), "src/a.spec.luau": text("spec"), "src/short.luau": b"local x = 1\n",
                 "src/made.luau": text("v1"), "readme.md": text("readme")}
        rows = [dict(full_name="one/x__y", license=dict(spdx_id="MIT"), size=1), dict(full_name="two/no", license=None, size=1),
                dict(full_name="three/odd", license=dict(spdx_id="NOASSERTION"), size=1),
                dict(full_name="four/copy", license=dict(spdx_id="MIT"), size=1)]
        asked = []

        def fetch(url):
            asked.append(url)
            if "search" in url:
                return json.dumps(dict(items=rows)).encode()
            data = dix.io.BytesIO()
            with dix.tarfile.open(fileobj=data, mode="w:gz", pax_headers=dict(comment="abc")) as archive:
                for name, content in texts.items():
                    member = dix.tarfile.TarInfo("x-HEAD/" + name)
                    member.size = len(content)
                    archive.addfile(member, dix.io.BytesIO(content))
            return data.getvalue()
        bench = mock.Mock(compile=mock.Mock(return_value=b"chunk"))
        declared = lambda ast, path: block(declare(dict(name=path.read_text().split()[1]), None))
        chosen = []
        for seed in range(6):
            with mock.patch.multiple(dix, fetch=fetch, parse_ast=declared):
                dix.draw_modules(self.out, dict(frozen_utc="2027-01-10T00:00:00Z"), seed, bench, 9)
            files = dix.read(self.out / "modules.json").values()
            # Three of one repository; the rest of its copy is another file than those.
            self.assertEqual(len(files), 4)
            self.assertLessEqual({file["file"] for file in files}, {"src/a.luau", "src/b.lua", "src/c.luau", "src/d.luau"})
            self.assertEqual({(file["repository"], file["commit"]) for file in files}, {("one/x__y", "abc"), ("four/copy", "abc")})
            self.assertTrue(all((self.out / file["path"]).is_file() and file["path"].count("__") == 0 for file in files))
            chosen.append([file["file"] for file in files])
        self.assertIn("created:2026-10-12..2027-01-10", asked[0])
        self.assertGreater(len(set(map(tuple, chosen))), 1)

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
    def test_both_worlds_know_vector3(self):
        for driver in (dix.DRIVER, dix.FUZZ_DRIVER):
            self.assertIn("Vector3 = {", driver)

    def test_what_generated_programs_are_asked_can_be_drawn(self):
        tools = dict.fromkeys(("compiler", "vm", "ast"), dict(path=""))
        self.assertEqual(dix.Bench(Path(), tools, []).asking, dix.FUZZ_DRIVER)
        asking = dix.Bench(Path(), tools, [], "-7, -0.0, 0, 3.25, 9").asking
        self.assertIn("for _, input in {-7, -0.0, 0, 3.25, 9, 1 / 0, 0 / 0} do\n    for _, flip in {false, true} do", asking)

    def test_generated_programs_ask_nothing_luau_does_not_promise(self):
        plain = [source_of(generate(seed)[0]) for seed in range(60)]
        self.assertTrue(any("debug.info" in text for text in plain))
        for seed in range(60):
            text, families = dix.program(seed, 4)
            self.assertNotIn("debug.info", text)
            self.assertIn("describe(if key == 0 then 0 else key)", text)
            self.assertFalse({"frames", "closure-identity"} & set(families))
        self.assertLess(3 * sum(map(len, plain)), sum(len(source_of(generate(seed, 16)[0])) for seed in range(60)))

    def test_two_runs_are_the_same_or_not(self):
        def verdict(before, after):
            runs = dict(before=before, after=after)
            with mock.patch.object(check_bench_runtime, "observe", lambda vm, driver, chunks: runs[chunks[0]]):
                return check_bench_runtime.compare("vm", ["trace", "plain"], ["before"], ["after"])[0]
        done, late = ["print 1", "chunk ok=true nil calls=0 hash=1"], check_bench_runtime.TIMEOUT
        self.assertEqual(verdict((done, "", 1), (done, "", 1)), "pass")
        for lines in (done[1:], done[:1], [*done, "print 2"], ["print 2", done[1]]):
            self.assertEqual(verdict((done, "", 1), (lines, "", 1)), "fail")
        self.assertEqual(verdict((done, "", 1), (done, "memory", 1)), "fail")
        self.assertEqual(verdict((done, "", 1), (done[:1], late, 9)), "fail")  # a quick program that now hangs
        self.assertEqual(verdict((done, "", 9), (done[:1], late, 9)), "pass")  # a slow one, as far as it came
        self.assertEqual(verdict((done[:1], "", 1), (done[:1], "", 1)), "partial")  # neither came to its end


@unittest.skipUnless(os.environ.get("LUAU_BUILD") and os.environ.get("BENCHMARK_VM"),
                     "LUAU_BUILD (folder of luau-compile and luau-ast) and BENCHMARK_VM (the test VM) are not set")
class Whole(unittest.TestCase):
    """A small round on the real compiler and VM, from `freeze` to `board`."""
    PROGRAMS = {
        "one/main": """local part = require("./part")
            local box = buffer.create(8)
            buffer.writeu8(box, 1, 7)
            local function twice(n) return n + n end
            local list = {}
            list[#list + 1] = ("ab"):rep(2)
            print(`{#list}`, list[1])
            for index = 1, 3 do print(part.double(index), twice(index), math.random(10)) end
            print(pcall(part.check, "x"))
            return part.double(2), 'end'""",
        "one/part": """return {
            double = function(n) return n * 2 end,
            check = function(value) error("bad " .. value, 0) end,
        }""",
        "silent": "local list = { 1, 2, 3 }\nreturn { sum = function() return list[1] + list[2] end }",
        "stops": 'print("begins")\nerror("by itself")',
        "level": "local function make() return function() end end\nprint(make() == make())",
        "lines": 'print("two")\nprint(debug.info(1, "l") < 3)',
    }
    # What a tool may write in `one__main`: (text, text in its place, what becomes of the file).
    FAULTS = (('list[#list + 1] = ("ab"):rep(2)', 'table.insert(list, string.rep("ab", 2))', "right"),
              ("`{#list}`", "tostring(#list)", "right"),
              ("return part", 'print("more")\nreturn part', "wrong"), ("print(pcall(part.check, \"x\"))", "", "wrong"),
              ("box, 1, 7", "box, 1, 8", "wrong"), ("part.double(2)", "part.double(3)", "wrong"),
              ("return part.double(2)", "if true then error(4, 0) end return 4", "wrong"),
              ("'end'", "'END'", "wrong"), ("local box", "local = box", "broken"))

    def test_a_round(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        root = Path(folder.name)
        out, table, fake = root / "run", root / "tool/table.json", root / "tool/fake.py"
        for name, text in self.PROGRAMS.items():
            dix.put(root / "bench" / (name + ".luau"), text.encode())
        module = "local first = 1\nlocal second = first + 1\nreturn second\n"
        dix.put(out / "modules/owner.repo/0123.luau", module.encode())
        dix.save(out / "modules.json", {})  # nothing is fetched
        # A "tool" that knows the texts, and wants to see nothing but its input.
        dix.put(fake, b"""import hashlib, json, os, pathlib, sys
assert os.listdir() == ["input.luaubc"]
texts = json.loads(pathlib.Path(__file__).with_name("table.json").read_text())
pathlib.Path(sys.argv[2]).write_text(texts[hashlib.sha256(pathlib.Path(sys.argv[1]).read_bytes()).hexdigest()], newline="\\n")
""")
        suffix = ".exe" if os.name == "nt" else ""
        build, tool = Path(os.environ["LUAU_BUILD"]), f"Mine={sys.executable} {fake} {{input}} {{output}}"

        def stage(name, *words):
            with mock.patch.object(sys, "argv", ["dix.py", name, "--out", str(out), "--workers", "4", *words]):
                dix.main()
        with mock.patch.object(dix, "ROUNDS", 40), mock.patch.object(dix.secrets, "token_hex", return_value="salt"):
            stage("freeze", "--seed-from", "a test", "--tool", tool, "--compiler", str(build / ("luau-compile" + suffix)),
                  "--ast", str(build / ("luau-ast" + suffix)), "--vm", os.environ["BENCHMARK_VM"])
            with mock.patch.object(dix, "LEAST_NOTICED", 0):
                stage("prepare", "--seed", "7", "--bench", str(root / "bench"), "--programs", "6")
            with mock.patch.object(dix, "LEAST_NOTICED", 1.1), self.assertRaisesRegex(SystemExit, "tests are broken"):
                stage("check")
            plan, facts = dix.read(out / "plan.json"), dix.read(out / "checked.json")

            generated = [case for case in plan["cases"] if case["suite"] == "fuzz"]
            seeds = [random.Random(f"7-salt:{number}").getrandbits(48) for number in range(6)]
            self.assertEqual([(case["id"], case["size"], case["opt"], case["debug"]) for case in generated],
                             [(f"fuzz-{seed}", size, *random.Random(seed).choice(dix.LEVELS)) for seed, size in zip(seeds, (1, 2, 4, 8, 16, 1))])
            self.assertEqual({case["debug"] for case in plan["cases"] if case["suite"] == "emi"}, {0, 1})
            rng, text = random.Random("7-salt:one__main"), (root / "bench/one/main.luau").read_bytes()
            variant = dix.mutants(text, Path(plan["tools"]["ast"]["path"]), rng, rng.randint(2, 8))[-1][0]
            self.assertEqual((out / "work/one__main-emi0.luau").read_bytes(), variant)
            self.assertTrue(any(plan["asked"] in path.read_text() for path in (out / "drivers").glob("*.luau")))
            self.assertNotEqual(plan["asked"], dix.ASKED)
            why = facts["left_out"]
            self.assertEqual([why.get(f"run-{name}-O2g1") for name in ("level", "lines")], ["-O1 -g0", "moved lines"])
            self.assertEqual({key.split("-")[1] for key in why if key.startswith("run-")}, {"level", "lines"})
            self.assertEqual([facts["stops"], sorted(facts["real"])], [["stops"], ["one__main", "one__part"]])
            seen, count = facts["planted"]["real"]
            self.assertTrue(0 < seen <= count <= 6, (seen, count))
            bench = dix.Bench.of(out, plan)
            chunks = [bench.compile(root / "bench/one/main.luau", *level) for level in dix.LEVELS]
            self.assertEqual(len(set(chunks)), 9)

            texts = {sha: (out / path).read_text() for sha, path in facts["texts"].items()}
            dix.put(table, json.dumps(texts).encode())
            stage("collect", "--tool", tool)
            for number, (old, new, _) in enumerate(self.FAULTS):  # tools nobody froze
                copy = out / f"tools/fault-{number}"
                shutil.copytree(out / "tools/mine", copy)
                dix.save(copy / "identity.json", dict(label=str(number), kind="cli"))
                for path in copy.glob("*.luau"):
                    path.write_text(path.read_text().replace(old, new))
            stage("score")
            stage("board")
            scores = dix.read(out / "scores.json")
            self.assertEqual(scores["changed"], [str(number) for number in range(len(self.FAULTS))])
            self.assertEqual(scores["items"], dict(real=2, generated=6, module=1))
            results = scores["results"]
            self.assertEqual(results["Mine"]["scores"], results["Source"]["scores"])
            self.assertEqual([results["Mine"]["scores"][key] for key in ("struct", "names")], [100, 100])
            for number, (*_, became) in enumerate(self.FAULTS):
                row = results[str(number)]
                self.assertEqual((became, row["counts"]["real"]), (became, dict(right=2) if became == "right" else {became: 1, "right": 1}))
                self.assertEqual(row["failed"]["real"], [] if became == "right" else ["one__main"])
            self.assertEqual(results["return nil"]["counts"]["real"], dict(wrong=2))
            self.assertEqual(results["return nil"]["scores"]["index"], 0)
            self.assertEqual(results["Source, names v1"]["counts"]["real"], dict(right=2))

            # Nothing is scored when the source itself is wrong: in a generated program, and in a module, which nobody runs.
            source = out / "tools/source"
            for old, new in (("describe(if key == 0 then 0 else key)", "0"), ("first + 1", "first + 2")):
                shutil.rmtree(source / "rebuilt")
                for path in source.glob("*.jsonl"):
                    path.unlink()
                before = {path: path.read_bytes() for path in source.glob("*.luau")}
                for path, text in before.items():
                    path.write_bytes(text.replace(old.encode(), new.encode()))
                with self.assertRaisesRegex(SystemExit, "source itself"):
                    stage("score")
                for path, text in before.items():
                    path.write_bytes(text)

            table.write_bytes(b"{}")  # the table is no part of what was frozen, but the script is
            fake.write_bytes(b"")
            with self.assertRaisesRegex(SystemExit, "freeze"):
                stage("collect", "--tool", tool)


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
