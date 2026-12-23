"""Negative controls for the checked-in inline corpus and its oracle."""
import unittest
from inline_cases import erased_actuals, manual_expression, manual_store, unused_positions

from check_inline_corpus import (
    account_for_calls, argument_shape, audit_claim, check_lock,
    emitted_arguments, inventory, mark_ambiguous, seal,
)


def stats(count, helper=0, owner=1):
    told = [{"owner": owner, "helper": helper, "calls": count}] if count else []
    return {"reconstructed_calls": {"total": count}, "calls_by_owner": told}


def compiled(inlined):
    """What the compiler did to the caller of a case."""
    return dict(caller=1, helper=0, inlined=inlined, events=[dict(owner=1, helper=0)] * inlined)


class InlineCorpus(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.groups, cls.lock = inventory()
        cls.case = cls.groups["g1-multi-call"][0]

    def test_profiles_and_frozen_permutations_are_not_truncated(self):
        examples = [c for group in self.groups.values() for c in group if c.order is None]
        frozen = [c for group in self.groups.values() for c in group if c.order is not None]
        self.assertEqual((len(examples), len(frozen)), (768, 864))
        self.assertEqual(sum(c.expected for c in examples + frozen), 576)
        for key in ("g0-multi", "g1-multi", "g2-flat"):
            positives = self.groups[key + "-call"]
            for side in ("manual", "near"):
                negative = self.groups[key + "-" + side]
                self.assertEqual([(c.driver, c.name, c.order) for c in positives],
                                 [(c.driver, c.name, c.order) for c in negative])
                self.assertTrue(all(a.source != b.source for a, b in zip(positives, negative, strict=True)))

    def test_twins_are_marked_and_a_call_nobody_copied_is_refused(self):
        rows = [dict(case="100", signature="a", inlined=i) for i in (1, 0)]
        rows.append(dict(case="100", signature="b", inlined=1))
        mark_ambiguous(rows)
        self.assertEqual([r["ambiguous"] for r in rows], [True, True, False])
        copied, written = compiled(1), compiled(0)
        for row in (copied, written):
            self.assertFalse(audit_claim(self.case, row, stats(0), set()))
        self.assertTrue(audit_claim(self.case, copied, stats(1), {self.case.name}))
        with self.assertRaisesRegex(ValueError, "nothing was copied"):
            audit_claim(self.case, written, stats(1), set())

    def test_alternate_stores_change_only_a_manual_caller(self):
        for group in self.groups.values():
            for case in group:
                alternate = manual_store(case)
                if alternate is None:
                    continue
                self.assertEqual(case.side, "manual")
                head, caller = alternate.rsplit("local function " + case.caller, 1)
                self.assertEqual(head, case.source.rsplit("local function " + case.caller, 1)[0])
                self.assertNotIn(case.helper + "(", caller)
                self.assertIn("if false then", caller)
                self.assertNotEqual(case.source, alternate)

    def test_manual_expressions_and_erased_arguments_are_distinct_controls(self):
        expressions, erased = [], []
        for group in self.groups.values():
            for case in group:
                alternate = manual_expression(case)
                if alternate is not None:
                    self.assertEqual(case.side, "manual")
                    original, revised = (s.rsplit("local function " + case.caller, 1)
                                         for s in (case.source, alternate))
                    self.assertEqual(original[0], revised[0])
                    self.assertNotIn(case.helper + "(", revised[1])
                    self.assertNotEqual(original[1], revised[1])
                    expressions.append(alternate)
                variants = list(erased_actuals(case))
                if variants:
                    self.assertEqual(case.expected, 1)
                    self.assertEqual(len(set(variants)), 10)
                    self.assertNotIn(case.source, variants)
                    for variant in variants:
                        self.assertEqual(variant.count("helper("), case.source.count("helper("))
                        self.assertEqual(variant.count("\n"), case.source.count("\n"))
                    erased.extend(variants)
        self.assertEqual((len(expressions), len(erased)), (6, 40))

    def test_argument_audit_compares_reads_effect_order_and_truncation(self):
        def arg(i):
            return dict(type="AstExprLocal", local=dict(name="same", location=i))

        def event(i):
            return dict(type="AstExprCall", func=arg(1), args=[arg(i)], self=False)

        def shape(node):
            return argument_shape(node, {1: 0, 2: 1, 3: 2})

        self.assertNotEqual(shape(event(2)), shape(event(3)))
        self.assertNotEqual(shape(event(2)), shape(dict(type="AstExprGroup", expr=event(2))))
        self.assertNotEqual(shape(dict(type="AstExprIndexName", expr=arg(1), op=".", index="x")),
                            shape(dict(type="AstExprIndexName", expr=arg(1), op=".", index="y")))
        self.assertNotEqual(shape(dict(type="AstExprConstantNumber", value=1)),
                            shape(dict(type="AstExprConstantString", value="1")))
        self.assertNotEqual(shape(dict(type="AstExprConstantNumber", value=0.0)),
                            shape(dict(type="AstExprConstantNumber", value=-0.0)))
        with self.assertRaisesRegex(ValueError, "different binding"):
            shape(event(99))
        for bad in (dict(type="AstExprGlobal"), dict(event(2), self=True)):
            with self.assertRaisesRegex(ValueError, "unsupported"):
                shape(bad)

    def test_extra_actuals_only_change_the_unread_position_control(self):
        pairs = [(c, source) for cases in self.groups.values() for c in cases
                 for source in unused_positions(c)]
        self.assertEqual(len(pairs), 12)
        for case, source in pairs:
            self.assertEqual(case.expected, 1)
            self.assertEqual(case.family, "unused_arg")
            self.assertEqual(case.source.count("tap(m)"), source.count("tap(m)"))
            self.assertNotEqual(case.source, source)

    def test_each_unrecovered_call_counts_once_even_with_many_witnesses(self):
        def evidence(index):
            return {"group": "g", "case": index}

        rows = [dict(evidence(i), inlined=1, audited=i == 0, ambiguous=i == 1) for i in range(6)]
        controls = {"additional_manual_stores": [evidence(2)],
                    "additional_manual_expressions": [evidence(3)],
                    "erased_argument_variants": [evidence(2), evidence(4), evidence(4)]}
        self.assertEqual(account_for_calls(rows, controls),
                         {"recovered": 1, "no_call_twin": 3, "erased_only": 1, "unexplained": 1})
        self.assertEqual(rows[2]["ambiguity_evidence"], ["manual_store", "erased_argument"])
        self.assertEqual(rows[4]["ambiguity_evidence"], ["erased_argument"])
        # A call that is back counts as that, whatever else could have been written.
        rows[1]["audited"] = True
        self.assertEqual(account_for_calls(rows, controls)["recovered"], 2)

    def test_lost_recovery_wrong_prototype_and_unreported_call(self):
        missing = stats(0)
        missing["reconstructed_calls"]["total"] = 1
        for value in (stats(1, helper=3), stats(1, owner=0), stats(2), stats(0), stats(-1), missing):
            with self.assertRaises(ValueError):
                audit_claim(self.case, compiled(1), value, {self.case.name})

    def test_changed_or_missing_inputs_fail_the_lock(self):
        rows = [dict(case="one", signature="a", inlined=0, ambiguous=False)]
        expected = dict(bytecode_sha256=seal([("one", "a")]), ambiguous_positives=0)
        check_lock([self.case], rows, expected)
        for invalid in ([], rows * 2, [dict(rows[0], signature="b")]):
            with self.assertRaisesRegex(ValueError, "bytecode drift"):
                check_lock([self.case], invalid, expected)

    def test_a_shadow_with_the_same_name_is_not_the_helper_or_parameter(self):
        def read(location):
            return dict(type="AstExprLocal", local=dict(name=self.case.helper, location=location))

        def declaration(name, location, **data):
            return dict(type="AstStatLocalFunction", name=dict(name=name, location=location), func=data)

        call = dict(type="AstExprCall", func=read(1), args=[read(6), read(5)])
        tree = dict(body=[declaration(self.case.helper, 1),
                          declaration(self.case.caller, 2, args=[dict(location=5), dict(location=6)], body=[call])])
        self.assertEqual(emitted_arguments(tree, self.case), (1, 0))
        call["args"][1] = read(9)
        self.assertEqual(emitted_arguments(tree, self.case), (1, None))
        call["func"] = read(9)
        with self.assertRaisesRegex(ValueError, "declared helper"):
            emitted_arguments(tree, self.case)
        call["func"] = read(1)
        tree["body"][1]["func"]["body"] = [dict(type="AstExprFunction", body=[call])]
        with self.assertRaisesRegex(ValueError, "declared helper"):
            emitted_arguments(tree, self.case)


if __name__ == "__main__":
    unittest.main()
