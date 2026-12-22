"""Check the calls that were put back: where they stand and what they call."""
import bisect
import re


def compact_annotation(text):
    """The short comment for a full one, as --compact-annotations prints it."""
    if text == 'inferred equivalent call':
        return 'inferred call'
    if re.fullmatch(r'\d+ equivalent calls? inferred from this helper', text):
        return 'inferred helper'
    return None


def validate(trace, source=None):
    report = trace['call_reconstruction']
    errors = []
    def require(ok, reason):
        if not ok and len(errors) < 20: errors.append('call reconstruction: ' + reason)
    def integer(value): return type(value) is int and value >= 0
    try:
        events, occurrences = report['events'], report['occurrences']
        prototypes = {f['prototype'] for f in trace['functions']}
        final = {b['binding_id'] for b in trace['final_bindings']}
        for index, event in enumerate(events):
            require(set(event) == {'event_id', 'callee_prototype'}, 'unknown event evidence fields')
            require(type(event['event_id']) is int and event['event_id'] == index, 'event IDs are not in the order of the text')
            require(integer(event['callee_prototype']) and event['callee_prototype'] in prototypes, 'callee prototype is not in the program')
        seen, order, used = set(), [], set()
        line_starts = [0] + [index + 1 for index, byte in enumerate(source) if byte == 10] if source is not None else []
        for occurrence in occurrences:
            require(set(occurrence) == {'event_id', 'span', 'current_callee_binding'}, 'unknown occurrence evidence fields')
            require(integer(occurrence['event_id']) and occurrence['event_id'] < len(events), 'occurrence has no event')
            used.add(occurrence['event_id'])
            callee = occurrence['current_callee_binding']
            require(callee is None or callee in final, 'current callee is not a final binding')
            span = occurrence['span']
            start, end = span['start']['byte_offset'], span['end']['byte_offset']
            require(integer(start) and integer(end) and start < end, 'invalid call span')
            require((start, end) not in seen, 'call span repeated')
            seen.add((start, end)); order.append((start, -end))
            if source is not None:
                require(end <= len(source), 'call span outside source')
                for position in (span['start'], span['end']):
                    offset = position['byte_offset']
                    line = bisect.bisect_right(line_starts, offset)
                    column = len(source[line_starts[line - 1]:offset].decode('utf-8')) + 1
                    require(position['line_one_based'] == line and position['column_one_based'] == column, 'call position coordinates differ')
        require(order == sorted(order), 'call occurrences unsorted')
        require(used == set(range(len(events))), 'an event without an occurrence')
    except (KeyError, TypeError, ValueError, IndexError, UnicodeError) as error:
        require(False, 'malformed report: ' + type(error).__name__)
    return errors


def occurrences_at(trace, offset):
    report = trace['call_reconstruction']
    events = {row['event_id']: row for row in report['events']}
    return [dict(occurrence=row, event=events[row['event_id']])
            for row in report['occurrences']
            if row['span']['start']['byte_offset'] <= offset < row['span']['end']['byte_offset']]


def validate_parser_calls(trace, source, tree):
    report = trace['call_reconstruction']
    if not report['occurrences']: return []
    starts = [0] + [i + 1 for i, byte in enumerate(source) if byte == 10]
    def bounds(location):
        a, b, c, d = (int(n) for n in re.findall(r'\d+', location))
        return starts[a] + b, starts[c] + d
    calls = {}
    def walk(node):
        if isinstance(node, dict):
            if node.get('type') == 'AstExprCall':
                calls[bounds(node['location'])] = node
            for child in node.values(): walk(child)
        elif isinstance(node, list):
            for child in node: walk(child)
    walk(tree)
    tokens = {(t['span']['start']['byte_offset'], t['span']['end']['byte_offset']): t['binding_id']
              for t in trace['output_map']['bindings']}
    errors = []
    for row in report['occurrences']:
        extent = row['span']['start']['byte_offset'], row['span']['end']['byte_offset']
        node = calls.get(extent)
        if node is None:
            errors.append('reconstructed call span is not an exact parser call')
        else:
            func, callee = node['func'], row['current_callee_binding']
            # None: a function of a table is called through it.
            if (func['type'] != 'AstExprIndexName' if callee is None else
                    func['type'] != 'AstExprLocal' or tokens.get(bounds(func['location'])) != callee):
                errors.append('reconstructed callee disagrees with parser binding')
    return errors[:20]
