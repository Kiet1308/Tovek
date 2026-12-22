from copy import deepcopy
from itertools import product
import unittest

from bytecode_dataflow import compare_dataflow
from bytecode_value_graph import compare_value_graph as compare
from test_bytecode_dataflow import chunk, instruction as op


class PrivateValues(unittest.TestCase):
    def proved(self, a, b):
        result = compare(a, b)
        self.assertEqual(result["status"], "proved", result)
        self.assertEqual(compare(b, a)["status"], "proved")
        return result["summary"]

    def refuse(self, a, b):
        for x, y in ((a, b), (b, a)):
            self.assertEqual(compare(x, y)["status"], "unknown")

    def test_join_tracks_both_predecessors(self):
        def branch(left, right):
            return chunk([op("JUMPIF", 0, d=2), op("MOVE", 3, left), op("JUMP", d=1),
                          op("MOVE", 3, right), op("RETURN", 3, 2)])
        simple = chunk([op("JUMPIF", 0, d=1), op("JUMP", d=0), op("RETURN", 1, 2)])
        self.proved(simple, branch(1, 1))
        self.refuse(simple, branch(1, 0))
        self.refuse(simple, branch(0, 1))
        self.refuse(branch(0, 1), branch(1, 0))

    def test_a_negated_branch_exchanges_its_edges(self):
        def branch(name, yes, no, aux=0):
            return chunk([op(name, 0, d=1 if name in ("JUMPIF", "JUMPIFNOT") else 2, aux=aux),
                          op("RETURN", no, 2), op("RETURN", yes, 2)], constants=[("num", 1.0)])
        self.proved(branch("JUMPIF", 0, 1), branch("JUMPIFNOT", 1, 0))
        self.refuse(branch("JUMPIF", 0, 1), branch("JUMPIFNOT", 0, 1))
        self.proved(branch("JUMPIFLT", 0, 1, 1), branch("JUMPIFNOTLT", 1, 0, 1))
        self.refuse(branch("JUMPIFLT", 0, 1, 1), branch("JUMPIFNOTLE", 1, 0, 1))
        self.proved(branch("JUMPXEQKN", 0, 1), branch("JUMPXEQKN", 1, 0, 1 << 31))

    def test_one_side_may_copy_a_shared_tail(self):
        def tail(*last):
            return chunk([op("JUMPIFNOT", 0, d=3), op("SETGLOBAL", 1, aux=0), *last,
                          op("SETGLOBAL", 0, aux=0), op("RETURN", 1, 2)], constants=[("str", 1)], strings=[b"g"])
        shared, copied = tail(op("JUMP", d=2)), tail(op("RETURN", 1, 2))
        self.proved(shared, copied)
        self.refuse(shared, tail(op("RETURN", 0, 2)))

    def test_loop_requires_fresh_results_and_revisiting_body(self):
        def loop(argument):
            return chunk([op("MOVE", 3, 0), op("MOVE", 4, 0), op("JUMPIFNOT", 1, d=3),
                          op("ADD", 3, argument, 1), op("MOVE", 4, 0),
                          op("JUMPBACK", d=-4), op("RETURN", 3, 2)])
        direct = chunk([op("MOVE", 2, 0), op("JUMPIFNOT", 1, d=2), op("ADD", 2, 2, 1),
                        op("JUMPBACK", d=-3), op("RETURN", 2, 2)])
        self.assertGreater(self.proved(direct, loop(3))["refinements"], 0)
        self.refuse(direct, loop(4))
        self.assertEqual(compare(direct, loop(3), budget=3)["status"], "unknown")
        self.assertEqual(compare_dataflow(direct, loop(3))["status"], "proved")

    def test_distinct_iterations_of_one_site_have_distinct_values(self):
        def loop(returned):
            return chunk([op("MOVE", 2, 0), op("MOVE", 3, 0), op("JUMPIFNOT", 1, d=6),
                          op("MOVE", 3, 2), op("NEWTABLE", 2), op("GETGLOBAL", 1, aux=0),
                          op("JUMPBACK", d=-7), op("RETURN", returned, 2)],
                         constants=[("str", 1)], strings=[b"again"])
        self.refuse(loop(2), loop(3))

    def test_lookup_and_result_keep_their_order_and_arity(self):
        def call(operation, result, count=3):
            return chunk([op("MOVE", 4, 0), op(operation, 4, 4, aux=0), op("MOVE", 5, 1),
                          op("CALL", 4, 2, count), op("RETURN", result, 2)],
                         constants=[("str", 1)], strings=[b"f"])
        direct = chunk([op("GETTABLEKS", 2, 0, aux=0), op("MOVE", 3, 1),
                        op("CALL", 2, 2, 3), op("RETURN", 2, 2)],
                       constants=[("str", 1)], strings=[b"f"])
        self.proved(direct, call("GETTABLEKS", 4))
        self.refuse(direct, call("GETTABLEKS", 5))
        # A second result nothing reads: the callee cannot tell it was asked for.
        self.proved(direct, call("GETTABLEKS", 4, 2))
        self.refuse(direct, call("GETGLOBAL", 4))
        wrong = deepcopy(direct)
        wrong.strings = [b"g"]
        self.refuse(direct, wrong)

    def test_captured_sources_self_and_owner(self):
        def closure(mode, captured):
            parent = chunk([op("MOVE", 3, 0), op("NEWCLOSURE", 2, d=0),
                            op("CAPTURE", mode, captured), op("RETURN", 2, 2)])
            child = chunk([op("GETUPVAL", 0, 0), op("RETURN", 0, 2)], params=0, upvalues=1)
            child.protos[0].id = 1
            parent.protos[0].children = [1]
            parent.protos.append(child.protos[0])
            return parent
        self.proved(closure(0, 0), closure(0, 3))
        self.refuse(closure(0, 0), closure(0, 1))
        self.refuse(closure(0, 0), closure(0, 2))
        self.refuse(closure(1, 0), closure(1, 3))
        external = closure(0, 0)
        external.protos[0].num_upvalues = 1
        self.refuse(external, external)

    def test_generic_loop_changes_the_hidden_index(self):
        def iterator(result):
            return chunk([op("MOVE", 0, 4), op("FORGLOOP", 2, d=2, aux=2),
                          op("RETURN", 0, 1), op("RETURN", result, 2)], params=5)
        self.proved(iterator(4), iterator(4))
        self.refuse(iterator(4), iterator(0))

    def test_concat_invalidates_its_scratch_operands(self):
        def concat(slot):
            return chunk([op("MOVE", 2, 0), op("MOVE", 3, 1),
                          op("CONCAT", 4, 2, 3), op("RETURN", slot, 2)])
        self.proved(concat(4), concat(4))
        self.refuse(concat(2), concat(0))

    def test_fastcall_checks_both_success_and_fallback(self):
        def fast(first, fallback, dest=2):
            return chunk([op("FASTCALL1", 3, first, 3), op("GETGLOBAL", dest, aux=0),
                          op("MOVE", dest + 1, fallback), op("CALL", dest, 2, 2),
                          op("RETURN", dest, 2)], constants=[("str", 1)], strings=[b"f"])
        self.proved(fast(0, 0), fast(0, 0, 7))
        self.refuse(fast(0, 0), fast(1, 0))
        self.refuse(fast(0, 0), fast(0, 1))

    def test_adjacent_pack_needs_the_same_prefix_and_consumer(self):
        def tail(base, prefix, intervening=False):
            code = [op("MOVE", base, prefix), op("MOVE", base + 1, 1),
                    op("CALL", base + 1, 1, 0)]
            if intervening:
                code.append(op("MOVE", base, 0))
            return chunk([*code, op("RETURN", base, 0)])
        self.proved(tail(2, 0), tail(6, 0))
        self.refuse(tail(2, 0), tail(6, 1))
        self.refuse(tail(2, 0), tail(6, 0, True))

    def test_a_silent_cycle_cannot_match_a_return(self):
        cycle = chunk([op("MOVE", 2, 0), op("JUMPBACK", d=-2)])
        self.refuse(cycle, chunk([op("RETURN", 0, 2)]))

    def test_exhaustive_diamond_with_an_independent_value_oracle(self):
        # The two arms each copy argument 0, argument 1 or nil. Compare
        # every program pair, including redundant copies and overwritten nils.
        def copy(dest, src):
            return op("LOADNIL", dest) if src is None else op("MOVE", dest, src)

        programs = []
        for x, y, scratch in product((0, 1, None), (0, 1, None), (2, 3)):
            code = [op("LOADNIL", 4), op("JUMPIF", 0, d=2), copy(scratch, x),
                    op("JUMP", d=1), copy(scratch, y), op("MOVE", 4, scratch), op("RETURN", 4, 2)]
            outcomes = []
            for flag in (False, True):
                args = (flag, "second")
                chosen = y if flag else x
                outcomes.append(None if chosen is None else args[chosen])
            programs.append((chunk(code), outcomes))
        for (a, expected), (b, actual) in product(programs, repeat=2):
            self.assertEqual(compare(a, b)["status"] == "proved", expected == actual)
