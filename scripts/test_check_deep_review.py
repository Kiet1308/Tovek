import collections
import contextlib
import io
import json
from pathlib import Path
import tempfile
import types
import unittest
from unittest.mock import patch

import check_deep_review as review


def observed(stdout, exit_code=0, stderr=''):
    return dict(exit_code=exit_code, stdout=stdout, stderr=stderr)


def mismatch():
    return dict(ca='case', input_optimization=0, output_optimization=1, debug=0, status='failed', goc=observed('before\n'),
                sau_sua=observed('event\nafter\n'), source_at_output_optimization=observed('event\nafter\n'))


KEY = review.profile_key(mismatch())


class DeepReviewTests(unittest.TestCase):
    def test_at_another_level_the_output_may_do_what_the_source_does_there(self):
        row = mismatch()
        review.classify(row, {})
        self.assertEqual(row['status'], 'compiler_sensitive')
        # A line number of the source is none of the output.
        row = mismatch()
        row['sau_sua']['stderr'], row['source_at_output_optimization']['stderr'] = 'subject:12: x\n', 'subject:99: x\r\n'
        review.classify(row, {})
        self.assertEqual(row['status'], 'compiler_sensitive')
        for change in (dict(stdout='after\nevent\n'), dict(stderr='different error\n'), dict(exit_code=1)):
            with self.subTest(change=change):
                row = mismatch()
                row['sau_sua'].update(change)
                review.classify(row, {})
                self.assertEqual(row['status'], 'failed')

    def test_a_limit_is_reviewed_and_never_at_the_level_of_the_input(self):
        def third():
            return dict(mismatch(), source_at_output_optimization=observed('source\n'))
        row = third()
        review.classify(row, {KEY: 'reviewed'})
        self.assertEqual(row['status'], 'cross_level_limit')
        row = dict(third(), output_optimization=0)
        review.classify(row, {review.profile_key(row): 'reviewed'})
        self.assertEqual(row['status'], 'failed')
        review.load_limits(review.CROSS_LEVEL_LIMITS)
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'limits.json'
            profile = dict(ca='case', input_optimization=0, output_optimization=1, debug=0, why='reviewed')
            for change, valid in (({}, True), (dict(why=''), False), (dict(output_optimization=0), False)):
                path.write_text(json.dumps(dict(profiles=[profile | change])))
                if valid:
                    self.assertEqual(review.load_limits(path), {KEY: 'reviewed'})
                else:
                    self.assertRaises(ValueError, review.load_limits, path)

    def test_only_a_named_refusal_without_output_is_expected(self):
        with tempfile.TemporaryDirectory() as directory:
            args = types.SimpleNamespace(work=Path(directory), vm=Path('vm'), lifter=Path('lifter'))
            for refusal, outcome, expected in [(None, observed('', 1, 'exact refusal'), 'failed'),
                                               ('exact refusal', observed('', 1, 'exact refusal'), 'expected_refusal'),
                                               ('another refusal', observed('', 1, 'exact refusal'), 'failed'),
                                               ('exact refusal', observed('return', 1, 'exact refusal'), 'failed')]:
                with self.subTest(refusal=refusal, outcome=outcome), patch.object(review, 'compile_source'), \
                        patch.object(review, 'run', side_effect=[observed('before\n'), outcome]), \
                        contextlib.redirect_stdout(io.StringIO()):
                    row = review.check(args, 'case', 'return 1', '', 0, 0, output_optimization=1, refusal=refusal)
                    self.assertEqual(row['status'], expected)
                    self.assertNotIn('sau_sua', row)

    def test_replaced_libraries_are_told_to_the_decompiler(self):
        names = {name for name, *_ in review.cross_optimization_cases()} | {'vector_mixed_call_paths_same_opt'}
        self.assertLessEqual(review.REPLACED, names)
        with tempfile.TemporaryDirectory() as directory:
            args = types.SimpleNamespace(work=Path(directory), vm=Path('vm'), lifter=Path('lifter'))
            for name, given in (('case', False), (min(review.REPLACED), True)):
                runs = [observed('a\n'), observed('return 1'), observed('a\n')]
                with patch.object(review, 'compile_source'), patch.object(review, 'run', side_effect=runs) as run, \
                        contextlib.redirect_stdout(io.StringIO()):
                    self.assertEqual(review.check(args, name, 'return 1', '', 0, 0)['status'], 'passed')
                self.assertEqual('--preserve-builtin-arity' in run.call_args_list[1].args[0], given)

    def test_successful_exit_does_not_hide_stderr_or_event_changes(self):
        with tempfile.TemporaryDirectory() as directory:
            args = types.SimpleNamespace(work=Path(directory), vm=Path('vm'), lifter=Path('lifter'))
            for before, output in [
                ('first\nsecond\n', observed('second\nfirst\n')),
                ('first\nsecond\n', observed('first\nsecond\n', stderr='different error')),
                ('subject:12\n', observed('subject:99\n')),
                ('event\n', observed(' event\n')),
                ('event\n', observed('event\n\n')),
            ]:
                with patch.object(review, 'compile_source'), \
                        patch.object(review, 'run', side_effect=[observed(before), observed('return 1'), output]), \
                        contextlib.redirect_stdout(io.StringIO()):
                    row = review.check(args, 'case', 'return 1', '', 0, 0, output_optimization=1)
                    self.assertEqual(row['status'], 'failed')
                    self.assertEqual(row['failure_stage'], 'runtime_comparison')

    def test_invalid_utf8_bytes_remain_distinct_through_run_and_check(self):
        results = [types.SimpleNamespace(returncode=0, stdout=stdout, stderr=b'')
                   for stdout in (b'\xff\n', b'return 1', b'\xfe\n')]
        with tempfile.TemporaryDirectory() as directory:
            args = types.SimpleNamespace(work=Path(directory), vm=Path('vm'), lifter=Path('lifter'))
            with patch.object(review, 'compile_source'), \
                    patch.object(review.subprocess, 'run', side_effect=results), \
                    contextlib.redirect_stdout(io.StringIO()):
                row = review.check(args, 'binary_output', 'return 1', '', 0, 0, output_optimization=1)
            self.assertEqual(row['status'], 'failed')
            self.assertEqual(row['failure_stage'], 'runtime_comparison')
            self.assertEqual(row['goc']['stdout'].encode('utf-8', errors='surrogateescape'), b'\xff\n')
            self.assertEqual(row['sau_sua']['stdout'].encode('utf-8', errors='surrogateescape'), b'\xfe\n')
            saved = json.loads(next(args.work.glob('*/result.json')).read_text())
            self.assertEqual(saved['goc'], row['goc'])
            self.assertEqual(saved['sau_sua'], row['sau_sua'])

    def test_matrix_exercises_all_pairs_and_needs_every_limit(self):
        def checked(args, name, source, driver, optimization, debug, limits, **kwargs):
            row = dict(ca=name, input_optimization=optimization, output_optimization=kwargs['output_optimization'],
                       debug=debug, group='test', status='passed')
            if review.profile_key(row) == ('case', 0, 2, 2):
                row['status'] = 'cross_level_limit' if review.profile_key(row) in limits else 'failed'
            return row

        with tempfile.TemporaryDirectory() as directory:
            args = types.SimpleNamespace(work=Path(directory), workers=2)
            for known, failed in [([], True), ([('case', 0, 2, 2)], False), ([('case', 0, 2, 2), ('case', 0, 1, 0)], True)]:
                with patch.object(review, 'load_limits', return_value={key: 'reviewed' for key in known}), \
                        patch.object(review, 'cross_optimization_cases', return_value=[('case', '', '', False)]), \
                        patch.object(review, 'check', side_effect=checked), contextlib.redirect_stdout(io.StringIO()):
                    self.assertEqual(review.run_cross_optimization(args), failed)
                rows = json.loads((args.work / 'results.json').read_text())
                expected = {('case', source, output, debug) for source in range(3) for output in range(3) for debug in (0, 2)}
                self.assertEqual(collections.Counter(map(review.profile_key, rows)), collections.Counter(expected))


if __name__ == '__main__':
    unittest.main()
