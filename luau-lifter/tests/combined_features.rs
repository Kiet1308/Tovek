//! Rare forms that only meet in generated programs. Each fixture was compiled
//! by `luau-compile --binary` with the level its test names.

use luau_lifter::Request;

fn output(bytecode: &[u8]) -> String {
    Request::new(bytecode, 1).execute().expect("the fixture decompiles").source
}

/// -O0 -g2. The operands of a comparison nobody reads have no place in the
/// order; what the function before had there must not be taken for theirs.
#[test]
fn a_comparison_nobody_reads_asks_for_no_order() {
    let source = output(include_bytes!("fixtures/combined_unread_comparison.luaubc"));
    assert!(source.contains("\tif ready then\n\tend\n"), "{source}");
}

/// -O1 -g2. A table that stands in its place is no statement, also in the
/// condition of a loop.
#[test]
fn a_table_may_stand_in_the_condition_of_a_loop() {
    let source = output(include_bytes!("fixtures/combined_table_in_condition.luaubc"));
    assert!(source.contains("while not { a = Next() } do\n"), "{source}");
}
