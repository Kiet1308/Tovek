#!/usr/bin/env python3
"""Resolve an emitted identifier offset to its binding and what stores into it."""
import argparse
import json
import pathlib

from provenance_audit import manifest, sidecar, validate_trace
from emission_map_audit import validate_emission_map
from roadmap_v2 import sha256
from call_reconstruction import occurrences_at


def lookup(trace, offset):
    output = trace['output_map']
    contains = lambda span: span['start']['byte_offset'] <= offset < span['end']['byte_offset']
    occurrences = [item for item in output['bindings'] if contains(item['span'])]
    final = {item['binding_id']: item for item in trace['final_bindings']}
    rows = [dict(occurrence=occurrence, binding=final[occurrence['binding_id']]) for occurrence in occurrences]
    return dict(schema_version=2, byte_offset=offset, identifiers=rows,
                reconstructed_calls=occurrences_at(trace, offset),
                annotations=[item for item in output['annotations'] if contains(item['span'])],
                contract='Identifier-to-final-binding mapping is exact at emitted tokens. definition_pcs are all instructions of the function that store into the binding, not the one behind this use.')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--root', type=pathlib.Path, required=True)
    parser.add_argument('--script', required=True)
    parser.add_argument('--byte-offset', type=int, required=True)
    args = parser.parse_args()
    _, entries = manifest(args.root)
    if args.script not in entries:
        parser.error('script identity is absent from the manifest')
    metadata = sidecar(args.root, entries[args.script])
    path = (args.root / metadata['source_path']).resolve()
    if not path.is_relative_to(args.root.resolve()) or sha256(path) != metadata['source_sha256']:
        parser.error('mapped source path/hash mismatch')
    source = path.read_bytes()
    if not 0 <= args.byte_offset < len(source):
        parser.error('byte offset is outside source')
    trace = metadata.get('binding_provenance')
    if not trace:
        parser.error('regenerate metadata with --emit-binding-provenance')
    errors = validate_trace(trace, metadata) + validate_emission_map(trace, source)
    if errors:
        parser.error('; '.join(errors[:5]))
    print(json.dumps(lookup(trace, args.byte_offset), indent=2, ensure_ascii=True))
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
