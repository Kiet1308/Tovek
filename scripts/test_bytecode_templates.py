import unittest

from bytecode_dataflow import compare_dataflow
from bytecode_templates import with_templates
from test_bytecode_dataflow import chunk, instruction as op

CONSTANTS = [("str", 1), ("str", 2), ("table", (0, 1)), ("table", (1, 0))]
STRINGS = [b"a", b"b"]


def store(*body, size=2, template=None):
    made = op("DUPTABLE", 2, d=template) if template is not None else op("NEWTABLE", 2, size)
    return chunk([made, *body, op("RETURN", 2, 2)], constants=CONSTANTS, strings=STRINGS)


A, B = op("SETTABLEKS", 0, 2, aux=0), op("SETTABLEKS", 1, 2, aux=1)


class Templates(unittest.TestCase):
    def test_keyed_stores_are_a_template(self):
        self.assertEqual(compare_dataflow(store(A, B), store(A, B, template=2))["status"], "proved")
        # `a = c and x or y` joins before the store of its field.
        branch = (op("JUMPIF", 0, d=2), op("LOADNIL", 3), op("JUMP", d=1), op("LOADB", 3, 1), op("SETTABLEKS", 3, 2, aux=0))
        self.assertEqual(compare_dataflow(store(*branch, B), store(*branch, B, template=2))["status"], "proved")

    def test_a_key_in_a_register_is_one_only_where_it_is_certain(self):
        plain = (op("LOADK", 3, d=0), op("SETTABLE", 0, 2, 3), B)
        self.assertEqual(compare_dataflow(store(*plain), store(A, B, template=2))["status"], "proved")
        chosen = store(op("JUMPIF", 0, d=1), op("LOADK", 3, d=0), op("SETTABLE", 0, 2, 3), B)
        self.assertIs(with_templates(chosen), chosen)
        replaced = store(op("LOADK", 3, d=0), op("MOVE", 3, 0), op("SETTABLE", 0, 2, 3), B)
        self.assertIs(with_templates(replaced), replaced)

    def test_constants_of_a_fresh_table_stand_in_its_template(self):
        constants = [*CONSTANTS, ("bool", True), ("tablek", ((0, 4), (1, -1))), ("nil",), ("tablek", ((0, 6), (1, -1)))]
        def made(*body):
            return chunk([*body, B, op("RETURN", 2, 2)], constants=constants, strings=STRINGS)
        stored = made(op("NEWTABLE", 2, 2), op("LOADB", 3, 1), op("SETTABLEKS", 3, 2, aux=0))
        self.assertEqual(compare_dataflow(stored, made(op("DUPTABLE", 2, d=5)))["status"], "proved")
        self.assertEqual(compare_dataflow(stored, made(op("DUPTABLE", 2, d=7)))["status"], "different")
        false = made(op("NEWTABLE", 2, 2), op("LOADB", 3, 0), op("SETTABLEKS", 3, 2, aux=0))
        self.assertEqual(compare_dataflow(false, made(op("DUPTABLE", 2, d=5)))["status"], "different")

    def test_another_layout_is_another_table(self):
        for other in (store(A, B, size=3), store(B, A), store(A, A), store(A)):
            self.assertNotEqual(compare_dataflow(other, store(A, B, template=2))["status"], "proved")
        self.assertNotEqual(compare_dataflow(store(A, B), store(A, B, template=3))["status"], "proved")

    def test_a_table_something_sees_first_keeps_its_stores(self):
        for seen in (op("MOVE", 3, 2), op("CALL", 2, 1, 1), op("SETTABLEKS", 2, 0, aux=0), op("JUMPIF", 0, d=2),
                     op("JUMP", d=-1), op("CONCAT", 3, 1, 3), op("FASTCALL2", 1, 0, 1, aux=2), op("JUMPIFEQ", 0, d=2, aux=2)):
            made = store(seen, A, B)
            self.assertIs(with_templates(made), made, seen)


if __name__ == "__main__":
    unittest.main()
