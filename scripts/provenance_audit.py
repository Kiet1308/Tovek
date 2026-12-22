#!/usr/bin/env python3
"""Validate optional binding records and exact output/previous-metadata preservation.

This checks trace consistency, not value equivalence. It streams manifest-selected
sidecars; abandoned content-addressed files are not counted a second time.
"""
import argparse
import collections
import json
import pathlib
import re

from roadmap_v2 import sha256
from emission_map_audit import validate_emission_map


ROLES = {'exit_flag', 'counter_of_a_loop_written_out', 'result_nothing_reads',
         'capture_from_code_that_is_gone', 'function_nothing_creates'}


def validate_trace(trace, metadata=None):
    from call_reconstruction import validate as validate_call_reconstruction
    errors = validate_call_reconstruction(trace)
    def require(ok, reason):
        if not ok and len(errors) < 20:
            errors.append(reason)

    require(trace['schema_version'] == 2, 'unsupported schema')
    functions = {f['function_id']: f for f in trace['functions']}
    require(len(functions) == len(trace['functions']), 'duplicate function')
    final = {b['binding_id']: b for b in trace['final_bindings']}
    require(len(final) == len(trace['final_bindings']), 'duplicate final binding')
    require(list(final) == sorted(final, key=lambda bid: int(bid[1:])), 'final bindings unordered')
    for bid, b in final.items():
        require(re.fullmatch(r'b(0|[1-9]\d*)', bid) is not None, 'invalid binding ID')
        function = functions.get(b['function_id'])
        require(function is not None, 'binding of a function that is not there')
        words = function['instruction_count'] if function else 0
        pcs = b['definition_pcs']
        require(pcs == sorted(set(pcs)), 'PC set unordered or repeated')
        require(all(type(pc) is int and 0 <= pc < words for pc in pcs), 'PC outside function')
        role = b.get('introduced')
        require((b['register'] is None) == (role is not None), 'a binding without a register has to say why')
        require(role is None or role in ROLES and not pcs, 'unknown or stored introduced binding')
        if 'source' in b:
            source = b['source']
            require(role != 'exit_flag', 'a recorded name for a binding that was made up')
            require(source['name'] and 0 <= source['start_pc'] <= source['end_pc'] <= words, 'invalid recorded range')
    introduced = [dict(binding_id=bid, role=b['introduced']) for bid, b in final.items() if 'introduced' in b]
    require(trace['summary']['final_bindings'] == len(final) and trace['summary']['introduced'] == len(introduced),
            'binding summary differs')
    if metadata is not None:
        require(metadata['introduced_locals'] == introduced, 'introduced locals differ')
        named = metadata['name_inference']['bindings']
        require([(row['binding_id'], row['name']) for row in named] == [(bid, b['name']) for bid, b in final.items()],
                'name reasons do not cover the bindings')
        records = metadata['source_recovery']['bindings']
        require([row['binding_id'] for row in records] == list(final), 'recorded names do not cover the bindings')
    return errors


def manifest(root):
    data = json.loads((root / '.tovek-analysis/manifest.json').read_text(encoding='utf-8'))
    entries = {r['script_path']: r for r in data['scripts']}
    if len(entries) != len(data['scripts']):
        raise ValueError('duplicate manifest script identity')
    return data, entries


def sidecar(root, entry):
    path = (root / entry['sidecar_path']).resolve()
    if not path.is_relative_to(root.resolve()) or sha256(path) != entry['sidecar_sha256']:
        raise ValueError('invalid sidecar path or hash')
    return json.loads(path.read_text(encoding='utf-8'))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ('before', 'after', 'report'):
        parser.add_argument('--' + name, type=pathlib.Path, required=True)
    args = parser.parse_args()
    am, a = manifest(args.before)
    bm, b = manifest(args.after)
    source_paths = set(am['generated_source_paths']) | set(bm['generated_source_paths'])
    source_set_equal = set(am['generated_source_paths']) == set(bm['generated_source_paths'])
    changed_sources = [p for p in sorted(source_paths) if not (args.before / p).is_file()
                       or not (args.after / p).is_file() or (args.before / p).read_bytes() != (args.after / p).read_bytes()]
    totals, rows, examples = collections.Counter(), [], []
    for key in sorted(a.keys() | b.keys()):
        row = {'script_path': key, 'status': 'passed'}
        if key not in a or key not in b:
            rows.append(row | {'status': 'missing_metadata'})
            continue
        left, right = sidecar(args.before, a[key]), sidecar(args.after, b[key])
        # The detailed reports exist only with --emit-binding-provenance.
        ignored = {'binding_provenance', 'source_recovery', 'name_inference', 'introduced_locals', 'analysis_id', 'decompile_option_bits'}
        if {k: v for k, v in left.items() if k not in ignored} != {k: v for k, v in right.items() if k not in ignored}:
            row['status'] = 'prior_metadata_changed'
        if left['decompile_option_bits'] & ~16 != right['decompile_option_bits'] & ~16:
            row['status'] = 'source_options_changed'
        trace = right.get('binding_provenance')
        if trace is None:
            row['status'] = 'missing_trace'
        else:
            errors = validate_trace(trace, right)
            source_path = (args.after / right['source_path']).resolve()
            if not source_path.is_relative_to(args.after.resolve()) or sha256(source_path) != right['source_sha256']:
                errors.append('invalid mapped source path or hash')
            else:
                errors.extend(validate_emission_map(trace, source_path.read_bytes()))
            if errors:
                row.update(status='invalid_trace', errors=errors)
            row['summary'] = trace['summary']
            totals.update(trace['summary'])
            if key.startswith('conditional_O2_'):
                examples.append({'script_path': key, 'trace': trace})
        rows.append(row)
    report = {'schema_version': 1, 'summary': {'scripts': len(rows), 'source_files': len(source_paths),
              'source_set_equal': source_set_equal, 'source_files_changed': len(changed_sources),
              'status': dict(collections.Counter(r['status'] for r in rows)), **totals},
              'before_manifest_sha256': sha256(args.before / '.tovek-analysis/manifest.json'),
              'after_manifest_sha256': sha256(args.after / '.tovek-analysis/manifest.json'),
              'changed_sources': changed_sources, 'rows': rows, 'examples': examples,
              'contract': 'Exact source bytes and all prior sidecar fields except analysis identity/options and the detailed name reports are preserved. Trace checks cover PC bounds, ID uniqueness, recorded ranges and the reason of every binding without a register. No semantic proof is inferred from them.'}
    args.report.parent.mkdir(parents=True, exist_ok=True)
    args.report.write_text(json.dumps(report, indent=1) + '\n', encoding='utf-8', newline='\n')
    print(json.dumps(report['summary'], indent=2))
    return int(not rows or not source_set_equal or bool(changed_sources) or any(r['status'] != 'passed' for r in rows))


if __name__ == '__main__':
    raise SystemExit(main())
