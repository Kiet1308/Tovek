import copy
import json
import pathlib
import shutil
import tempfile
import unittest

from provenance_fixtures import select_audit_rows
from roadmap_v2 import sha256


class FixtureReportChecks(unittest.TestCase):
    def setUp(self):
        self.root = pathlib.Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root, ignore_errors=True)

    def report(self, public=False):
        entries, rows = [], []
        for name in ('open', 'ordinary'):
            source = self.root / f'{name}.luau'
            source.write_text(f'return "{name}"')
            common = dict(repo='repo', file=source.name, source_sha256=sha256(source),
                          group='order', split='development', groups=['order'])
            entries.append(dict(common, name=name, source=source.name))
            rows.append(dict(common, case=name, opt=1, debug=1, status='passed', dataflow={'status': 'unavailable'},
                             source_fidelity={'status': 'unavailable'}))
        path = self.root / ('public.json' if public else 'fixtures.json')
        path.write_text(json.dumps(dict(schema_version=1, optimization_levels=[1], debug_level=1,
                                       debug_levels=[1], negative_controls=[{'case': 'swap'}],
                                       **{'sources' if public else 'cases': entries})))
        counters = dict(total=2, status={'passed': 2}, dataflow={'unavailable': 2}, ast={'unavailable': 2})
        summary = ({'development': counters} if public else
                   dict(total=2, status={'passed': 2}, dataflow={'unavailable': 2}, controls={'passed': 1},
                        groups={'order': {'passed': 2}}))
        return dict(schema_version=1, manifest_path=str(path), manifest_sha256=sha256(path), bytecode_version=9,
                    compiler_flags=['--fflags=false'] if public else ['--binary', '--fflags=false'],
                    lifter_args=[], work=str(self.root), summary=summary, source_groups={'order': counters},
                    controls=[{'case': 'swap', 'opt': 1, 'status': 'passed'}],
                    **{'rows' if public else 'cases': rows})

    def test_a_row_that_did_not_pass_or_is_another_one_fails(self):
        changes = [lambda r: r.update(status='failed'), lambda r: r.update(status='refused'),
                   lambda r: r.update(source_sha256='b' * 64), lambda r: r.update(opt=2), lambda r: r.update(debug=2)]
        for public in (False, True):
            for change in changes:
                with self.subTest(public=public, change=change):
                    report = self.report(public)
                    change(report['rows' if public else 'cases'][1])
                    with self.assertRaises(ValueError):
                        select_audit_rows(report, public=public)

    def test_changed_manifest_options_controls_and_duplicate_profiles_fail(self):
        changes = [lambda r: r.update(manifest_sha256='b' * 64),
                   lambda r: r.update(compiler_flags=['--binary', '--fflags=true']),
                   lambda r: r['controls'][0].update(status='failed'),
                   lambda r: r['cases'].append(copy.deepcopy(r['cases'][0])),
                   lambda r: r['cases'].pop(0)]
        for change in changes:
            report = self.report()
            change(report)
            with self.subTest(change=change), self.assertRaises(ValueError):
                select_audit_rows(report, public=False)

    def test_missing_profiles_are_rejected_even_when_the_summary_is_rewritten(self):
        for public in (False, True):
            for removed in (0, 1):
                for rewrite_summary in (False, True):
                    report = self.report(public)
                    rows = report['rows' if public else 'cases']
                    rows.pop(removed)
                    if rewrite_summary:
                        summary = report['summary']['development'] if public else report['summary']
                        summary.update(total=1, status={rows[0]['status']: 1})
                    with self.subTest(public=public, removed=removed, rewrite_summary=rewrite_summary), \
                            self.assertRaisesRegex(ValueError, 'missing manifest profiles'):
                        select_audit_rows(report, public=public)

    def test_complete_reports_must_have_consistent_summaries(self):
        for public in (False, True):
            for field, value in [('total', 1), ('status', {'passed': 1}), ('dataflow', {'unavailable': 1})]:
                report = self.report(public)
                summary = report['summary']['development'] if public else report['summary']
                summary[field] = value
                with self.subTest(public=public, field=field), self.assertRaises(ValueError):
                    select_audit_rows(report, public=public)
            report = self.report(public)
            if public:
                report['source_groups'] = {}
            else:
                report['controls'] = []
            with self.assertRaises(ValueError):
                select_audit_rows(report, public=public)

    def test_reports_require_a_locked_complete_manifest(self):
        for public in (False, True):
            report = self.report(public)
            self.assertEqual(len(select_audit_rows(report, public=public)), 2)
            for change in [lambda r: r.pop('manifest_path'), lambda r: r.update(manifest_sha256='b' * 64),
                           lambda r: r['rows' if public else 'cases'].pop(),
                           lambda r: r['rows' if public else 'cases'][0].update(source_sha256='b' * 64)]:
                changed = copy.deepcopy(report)
                change(changed)
                with self.subTest(public=public, change=change), self.assertRaises((KeyError, ValueError)):
                    select_audit_rows(changed, public=public)


if __name__ == '__main__':
    unittest.main()
