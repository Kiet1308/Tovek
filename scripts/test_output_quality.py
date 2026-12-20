import unittest
from output_quality import analyze_tree, compare_rows, readable_conditionals


def local(name, location):
    return {'type': 'AstLocal', 'name': name, 'location': location}


def read(binding):
    return {'type': 'AstExprLocal', 'local': binding}


def block(*body):
    return {'type': 'AstStatBlock', 'body': list(body)}


def declaration(binding):
    return {'type': 'AstStatLocal', 'vars': [binding], 'values': [{'type': 'AstExprBinary'}]}


class OutputQualityTests(unittest.TestCase):
    def test_the_conditional_gate_keeps_tests_plain_and_lines_short(self):
        flag = {'type': 'AstExprGlobal', 'global': 'flag'}
        select = {'type': 'AstExprIfElse', 'location': '0,7 - 0,39', 'condition': flag,
                  'trueExpr': {'type': 'AstExprCall'}, 'falseExpr': {'type': 'AstExprConstantNil'}}
        tree = block({'type': 'AstStatReturn', 'list': [select]})
        text = 'return if flag then f() else nil'
        self.assertTrue(readable_conditionals(tree, text))
        self.assertFalse(readable_conditionals(tree, ' ' * 90 + text))
        self.assertTrue(readable_conditionals(tree | {'body': [{'type': 'AstStatLocal', 'values': [select]}]}, text))
        # One arm to a line.
        self.assertTrue(readable_conditionals(block({'type': 'AstStatReturn', 'list': [select | {'location': '0,7 - 2,12'}]}),
                                              'return if flag\n\tthen f()\n\telse nil'))
        self.assertFalse(readable_conditionals(block({'type': 'AstStatIf', 'condition': select}), text))
        self.assertFalse(readable_conditionals(block({'type': 'AstStatReturn', 'list': [select | {'condition': select}]}), text))
        # A function in the condition is code of its own.
        inside = {'type': 'AstExprCall', 'args': [{'type': 'AstExprFunction', 'body': tree}]}
        self.assertTrue(readable_conditionals(block({'type': 'AstStatIf', 'condition': inside}), text))

    def test_compact_annotations_do_not_hide_inference_from_quality_counts(self):
        full = analyze_tree(block(), 'f() -- equivalent call inferred; original call site unknown\n')
        compact = analyze_tree(block(), 'f() -- inferred call\n-- inferred helper\n')
        self.assertEqual(full['inferred_call_annotations'], 1)
        self.assertEqual(compact['inferred_call_annotations'], 1)
        self.assertEqual(compact['compact_inferred_call_annotations'], 1)
        self.assertEqual(compact['full_inferred_call_annotations'], 0)
        site = analyze_tree(block(), 'if p and f() then -- inferred equivalent call\n\tg() -- inferred equivalent call\nend\n')
        self.assertEqual(site['full_inferred_call_annotations'], 2)
        self.assertEqual(site['inferred_call_annotations'], 2)

    def test_shadowed_names_and_captured_sole_use_are_separate(self):
        outer, inner = local('v', '1,0'), local('v', '4,0')
        tree = block(declaration(outer), {'type': 'AstExprFunction', 'body': block(
            declaration(inner), read(inner), read(outer))})
        metrics = analyze_tree(tree)
        self.assertEqual(metrics['generated_single_use_AstExprBinary'], 2)
        self.assertEqual(metrics['captured_single_use_AstExprBinary'], 1)
        self.assertEqual(metrics['uncaptured_generated_single_use_AstExprBinary'], 1)

    def test_repeated_use_is_not_a_single_use_candidate(self):
        value = local('v', '1,0')
        metrics = analyze_tree(block(declaration(value), read(value), read(value)))
        self.assertNotIn('single_use_AstExprBinary', metrics)

    def test_per_file_regression_survives_aggregate_improvement_and_missing_files(self):
        def row(path, count):
            return {'path': path, 'status': 'passed', 'metrics': {'temps': count}}
        result = compare_rows([row('a', 10), row('b', 0), row('c', 2)],
                              [row('a', 0), row('b', 1)], ['temps'])
        self.assertEqual(result['gate_failures'], [
            {'path': 'b', 'metric': 'temps', 'delta': 1},
            {'path': 'c', 'reason': 'missing_or_unparsed_current'}])
        self.assertEqual(result['rows'][-1]['status'], 'unmeasured')


if __name__ == '__main__':
    unittest.main()
