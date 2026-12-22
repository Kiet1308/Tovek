import copy
import hashlib
import unittest

from call_reconstruction import compact_annotation, occurrences_at, validate, validate_parser_calls
from call_reconstruction_audit import compact_comparison


def fixture():
    source = '-- 界\nlocal f = helper\nf()\nf()'.encode('utf-8')
    def position(offset):
        prefix = source[:offset]
        return dict(byte_offset=offset, line_one_based=prefix.count(b'\n') + 1,
                    column_one_based=len(prefix.rsplit(b'\n', 1)[-1].decode('utf-8')) + 1)
    def span(start, end): return dict(start=position(start), end=position(end))
    def location(start, end):
        a, b = position(start), position(end)
        return f"{a['line_one_based']-1},{a['column_one_based']-1} - {b['line_one_based']-1},{b['column_one_based']-1}"
    offsets = [source.index(b'f()'), source.rindex(b'f()')]
    trace = dict(functions=[dict(prototype=3)], final_bindings=[dict(binding_id='b1'), dict(binding_id='b2')],
        call_reconstruction=dict(events=[dict(event_id=0, callee_prototype=3)],
            occurrences=[dict(event_id=0, current_callee_binding='b1', span=span(offset, offset + 3)) for offset in offsets]),
        output_map=dict(bindings=[dict(binding_id='b1', span=span(offset, offset + 1)) for offset in offsets]))
    tree = [dict(type='AstExprCall', location=location(offset, offset + 3),
                 func=dict(type='AstExprLocal', location=location(offset, offset + 1))) for offset in offsets]
    return trace, source, tree


class CallReconstructionTests(unittest.TestCase):
    def test_compact_translates_output_regions_but_never_input_coordinates(self):
        annotation = 'inferred equivalent call'
        original = ('-- 界\n-- ' + annotation + '\nreturn 7').encode()
        output = '-- 界\n-- inferred call\nreturn 7'.encode()
        def make(source, compact, full=None):
            def position(offset):
                prefix = source[:offset]
                return dict(byte_offset=offset, line_one_based=prefix.count(b'\n') + 1,
                            column_one_based=len(prefix.rsplit(b'\n', 1)[-1].decode()) + 1)
            start = source.index(b'-- ', 3)
            end = source.index(b'\n', start)
            item = dict(text=annotation,
                        span=dict(start=position(start), end=position(end)))
            if compact: item['displayed_text'] = 'inferred call'
            options = 64 if compact else 0
            identity = b'artifact' + b'version' + (1).to_bytes(4, 'little') + options.to_bytes(4, 'little')
            return dict(binding_provenance=dict(output_map=dict(annotations=[item]),
                        final_bindings=[dict(definition_pcs=[end if full is None else full])]),
                        schema_version=1, bytecode_artifact_id='artifact', tovek_version='version',
                        decompile_option_bits=options, source_sha256=hashlib.sha256(source).hexdigest(),
                        analysis_id='sha256:' + hashlib.sha256(identity).hexdigest())
        full = make(original, False)
        compact = make(output, True, full['binding_provenance']['final_bindings'][0]['definition_pcs'][0])
        self.assertEqual(compact_comparison(full, compact, original, output), 1)
        changed = copy.deepcopy(compact)
        changed['binding_provenance']['output_map']['annotations'][0]['span']['end']['byte_offset'] += 1
        with self.assertRaises(ValueError): compact_comparison(full, changed, original, output)
        compact['binding_provenance']['final_bindings'][0]['definition_pcs'][0] -= 1
        with self.assertRaises(ValueError): compact_comparison(full, compact, original, output)

    def test_compact_labels_cover_the_site_comment_and_counted_definitions(self):
        self.assertEqual(compact_annotation('inferred equivalent call'), 'inferred call')
        self.assertEqual(compact_annotation('1 equivalent call inferred from this helper'), 'inferred helper')
        self.assertEqual(compact_annotation('12 equivalent calls inferred from this helper'), 'inferred helper')
        self.assertIsNone(compact_annotation('some equivalent calls inferred from this helper'))

    def test_a_call_printed_twice_is_one_event(self):
        trace, source, tree = fixture()
        self.assertEqual(validate(trace, source), [])
        self.assertEqual(validate_parser_calls(trace, source, tree), [])
        hit = occurrences_at(trace, source.rindex(b'f()'))
        self.assertEqual(hit[0]['event']['callee_prototype'], 3)
        self.assertEqual(occurrences_at(trace, len(source)), [])

    def test_corrupt_evidence_is_rejected(self):
        trace, source, _ = fixture()
        mutations = {
            'duplicate_event': lambda r: r['events'].append(copy.deepcopy(r['events'][0])),
            'dangling_event': lambda r: r['occurrences'][0].update(event_id=1),
            'invented_caller_pc': lambda r: r['events'][0].update(caller_pc=7),
            'unknown_prototype': lambda r: r['events'][0].update(callee_prototype=999),
            'unknown_current_binding': lambda r: r['occurrences'][0].update(current_callee_binding='b999'),
            'no_occurrence': lambda r: r.update(occurrences=[]),
            'duplicate_span': lambda r: r['occurrences'].append(copy.deepcopy(r['occurrences'][0])),
            'reversed_order': lambda r: r['occurrences'].reverse(),
            'clipped_utf8': lambda r: r['occurrences'][0]['span']['start'].update(byte_offset=4),
            'wrong_column': lambda r: r['occurrences'][0]['span']['start'].update(column_one_based=2),
            'boolean_id': lambda r: r['events'][0].update(event_id=False),
        }
        for name, mutate in mutations.items():
            with self.subTest(name=name):
                changed = copy.deepcopy(trace)
                mutate(changed['call_reconstruction'])
                self.assertTrue(validate(changed, source))

    def test_parser_rejects_clipped_call_and_wrong_callee_even_if_ids_exist(self):
        trace, source, tree = fixture()
        trace['call_reconstruction']['occurrences'][0]['current_callee_binding'] = 'b2'
        self.assertEqual(validate(trace, source), [])
        self.assertTrue(validate_parser_calls(trace, source, tree))
        trace, source, tree = fixture()
        end = trace['call_reconstruction']['occurrences'][0]['span']['end']
        end['byte_offset'] -= 1
        end['column_one_based'] -= 1
        self.assertEqual(validate(trace, source), [])
        self.assertTrue(validate_parser_calls(trace, source, tree))


if __name__ == '__main__':
    unittest.main()
