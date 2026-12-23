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

/// -O0 and -O2, -g0. The key of an entry whose value is chosen, a chosen value
/// inside `and` and `or`, and the operands behind a constant that decides, which
/// Luau leaves in the code: none of them ends the literal.
#[test]
fn a_chosen_value_stays_in_its_table() {
    let slow = output(include_bytes!("fixtures/combined_choice_in_table_O0.luaubc"));
    assert!(slow.contains("n = v and (if v3 then 3 else v2 or v) or 1,\n"), "{slow}");
    let fast = output(include_bytes!("fixtures/combined_choice_in_table_O2.luaubc"));
    assert!(fast.contains("n = v and (if v3 then 3 else v2 or v) or 1,\n"), "{fast}");
    assert!(fast.contains("d = v2 or not Next(v2) or \"x y\",\n\tNext(2),\n"), "{fast}");
    for source in [slow, fast] {
        assert!(source.contains("local v4 = v and (if v3 then v2 else v) or 1\n"), "{source}");
    }
}
