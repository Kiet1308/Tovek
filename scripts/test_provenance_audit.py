import copy
import unittest

from provenance_audit import validate_trace


def valid_trace():
    return {'schema_version': 2,
            'functions': [{'function_id': 'root:p0', 'prototype': 0, 'instruction_count': 5}],
            'final_bindings': [
                {'binding_id': 'b1', 'name': 'x', 'function_id': 'root:p0', 'register': 0, 'definition_pcs': [0, 3],
                 'source': {'name': 'x', 'start_pc': 1, 'end_pc': 5}},
                {'binding_id': 'b4', 'name': 'done', 'function_id': 'root:p0', 'register': None, 'definition_pcs': [],
                 'introduced': 'exit_flag'}],
            'call_reconstruction': {'events': [], 'occurrences': []},
            'summary': {'final_bindings': 2, 'introduced': 1}}


class TraceChecks(unittest.TestCase):
    def test_accepts_consistent_trace(self):
        self.assertEqual(validate_trace(valid_trace()), [])

    def test_contradictions_are_detected(self):
        first, second = (lambda t: t['final_bindings'][0]), (lambda t: t['final_bindings'][1])
        changes = {
            'pc_outside': lambda t: first(t).update(definition_pcs=[5]),
            'pcs_unordered': lambda t: first(t).update(definition_pcs=[3, 0]),
            'no_register_and_no_reason': lambda t: first(t).update(register=None),
            'register_and_introduced': lambda t: second(t).update(register=2),
            'unknown_role': lambda t: second(t).update(introduced='temporary'),
            'introduced_with_a_store': lambda t: second(t).update(definition_pcs=[1]),
            'unknown_function': lambda t: first(t).update(function_id='root:p1'),
            'range_outside': lambda t: first(t)['source'].update(end_pc=6),
            'duplicate_binding': lambda t: t['final_bindings'].append(copy.deepcopy(first(t))),
            'duplicate_function': lambda t: t['functions'].append(copy.deepcopy(t['functions'][0])),
            'summary': lambda t: t['summary'].update(introduced=0),
            'schema': lambda t: t.update(schema_version=1),
        }
        for name, change in changes.items():
            with self.subTest(name=name):
                trace = valid_trace()
                change(trace)
                self.assertTrue(validate_trace(trace))

    def test_the_other_reports_cover_the_same_bindings(self):
        trace = valid_trace()
        metadata = {'introduced_locals': [{'binding_id': 'b4', 'role': 'exit_flag'}],
                    'name_inference': {'bindings': [{'binding_id': 'b1', 'name': 'x'}, {'binding_id': 'b4', 'name': 'done'}]},
                    'source_recovery': {'bindings': [{'binding_id': 'b1'}, {'binding_id': 'b4'}]}}
        self.assertEqual(validate_trace(trace, metadata), [])
        for key in ('name_inference', 'source_recovery'):
            changed = copy.deepcopy(metadata)
            changed[key]['bindings'].pop()
            self.assertTrue(validate_trace(trace, changed))
        self.assertTrue(validate_trace(trace, metadata | {'introduced_locals': []}))


if __name__ == '__main__':
    unittest.main()
