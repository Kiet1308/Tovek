//! Code whose blocks somebody moved. `moved_blocks.luaubc` is what
//! Luau (bytecode version 9, -O1 -g0) made of the program beside it; in the others
//! the same blocks lie in another order, with a jump wherever one no longer
//! falls into the next.

use luau_lifter::Request;

fn output(bytecode: &[u8]) -> String {
    Request::new(bytecode, 1).execute().expect("the fixture decompiles").source
}

#[test]
fn moved_blocks_read_as_if_nobody_had_moved_them() {
    let source = output(include_bytes!("fixtures/moved_blocks.luaubc"));
    assert!(source.contains("\t\tif count % 2 == 0 or count == 5 then\n\t\t\tcontinue\n"), "{source}");
    assert_eq!(output(include_bytes!("fixtures/moved_blocks_few.luaubc")), source);
    assert_eq!(output(include_bytes!("fixtures/moved_blocks_all.luaubc")), source);
}

/// Loops that are left from a loop inside, and one that never turns: what
/// follows is told from an arm that returns.
#[test]
fn loops_that_are_left_early_end_where_they_did() {
    let source = output(include_bytes!("fixtures/moved_loops.luaubc"));
    assert!(source.contains("\t\tfor _ = 1, count do\n\t\t\treturn items.first\n\t\tend\n\tuntil ready()\n"), "{source}");
    assert_eq!(output(include_bytes!("fixtures/moved_loops_all.luaubc")), source);
}

/// Control enters each loop at its test and in its body: what runs up to the
/// test stands in front of the loop once more, as it did in the source.
#[test]
fn a_loop_entered_at_two_places_gets_one_entry() {
    let source = output(include_bytes!("fixtures/moved_loops_entered_twice.luaubc"));
    let drain = "\tif flag then\n\t\tstate.size -= 1\n\t\treport(\"taken\", state.size)\n\tend\n\n\twhile p < state.size do\n\t\treport(\"next\", state.first)\n\t\tstate.size -= 1\n\t\treport(\"taken\", state.size)\n\tend\n";
    assert!(source.contains(drain), "{source}");
    let rows = "\t\t\tsum += 3\n\t\tend\n\n\t\twhile sum < list[i] and not ready(sum) do\n\t\t\tfor j = 1, 3 do\n\t\t\t\treport(i, j)\n\t\t\tend\n\n\t\t\tsum += 3\n\t\tend\n";
    assert!(source.contains(rows), "{source}");
}

/// Most ways out of the outer loop lead to the `return` in the inner one, but
/// that reads a variable which nobody has behind the loops.
#[test]
fn what_reads_the_variable_of_a_loop_stands_in_it() {
    let source = output(include_bytes!("fixtures/moved_loops_two_exits.luaubc"));
    let inner = "\t\treport(i <= i % size)\n\t\treturn low + size\n\tend\nuntil turns >= 1 or not (total <= low)";
    assert!(source.ends_with(inner), "{source}");
}

/// Every jump to that `return` is one already.
#[test]
fn a_return_that_nothing_falls_into_is_not_skipped() {
    let source = output(include_bytes!("fixtures/moved_return_behind_loop.luaubc"));
    assert!(source.ends_with("\t\tif i == 2 then\n\t\t\treturn i\n\t\tend\n\n\t\treport(i)\n\tend\nend"), "{source}");
}
