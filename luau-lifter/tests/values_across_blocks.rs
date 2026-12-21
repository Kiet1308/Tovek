//! A value that takes more than one block to make is still one value: an
//! operand between `and` and `or`, an item of a list, a variable a loop
//! changes before a closure holds it.
//!
//! Each `fixtures/<name>.luau` was compiled with Luau c2ec0d4,
//! `luau-compile --binary`: `select_inside_a_chain` with `-O2 -g1`,
//! `variable_changed_before_its_capture` with `-O2 -g2`,
//! `list_items_chosen_by_a_test` with `-O0 -g2`,
//! `key_in_the_register_of_an_ended_local` and `value_of_a_folded_branch` with
//! `-O0 -g1`, `named_copy_of_a_loop_variable` with `-O1 -g2`,
//! `table_that_reads_its_variable` with `-O2 -g0`, `swap_of_named_variables`
//! and `loop_beside_the_capture` with `-O1 -g2`.

use luau_lifter::{
    Request,
    engine::{Engine, EngineReport},
};

/// What each engine makes of `bytecode` has to pass `check`.
fn outputs(bytecode: &[u8], check: impl Fn(&str)) {
    for engine in [Engine::Adaptive, Engine::General] {
        let mut job = Request::new(bytecode, 1);
        job.settings.engine = engine;
        check(&job.execute().unwrap_or_else(|failure| panic!("{engine:?}: {}", failure.message)).source);
    }
}

/// `g and (if k then m else n) or h` tests the value it chose and may keep
/// it. The region engine took the chosen value for one read twice and left
/// the function to the older path, which stores into the parameters instead.
#[test]
fn a_chosen_value_is_an_operand_of_the_chain_around_it() {
    let mut report = EngineReport::default();
    let source = Request::new(include_bytes!("fixtures/select_inside_a_chain.luaubc"), 1)
        .execute_with_report(&mut report).unwrap().source;
    assert!(report.functions.iter().all(|row| row.path == "region"), "{source}");
    assert!(source.contains("\treturn p and (if p2 then p3 else p4) or p5\n"), "{source}");
    assert!(source.contains("\tprint(\"items:\", p and (if p > 1 then p2 else p3) or p4)\n"), "{source}");
}

/// "residual goto/label would be invalid Luau": what a loop does to a variable
/// before any closure holds it was a value of its own, copied in and out of
/// the variable around the loop, with the copy behind the bounds of the `for`.
#[test]
fn a_loop_changes_the_variable_a_closure_holds_later() {
    outputs(include_bytes!("fixtures/variable_changed_before_its_capture.luaubc"), |source| {
        assert!(source.contains("\tfor index = 1, math.min(#text, 4) do\n\t\ttext ..= piece\n\tend\n\ttext = second\n"), "{source}");
        assert!(source.contains("\tfor _ in { total } do\n\t\treport(limit)\n"), "{source}");
        assert_eq!(source.matches("local ").count(), 4, "{source}");
    });
}

/// An item of a list that an `if` chooses is computed between the table and
/// the store of its items. The older path left it above the table, or stored
/// it after a `nil` kept its place, and the table had no name: its variable
/// starts in the block that follows the choice.
#[test]
fn an_item_a_test_chooses_stands_in_its_list() {
    outputs(include_bytes!("fixtures/list_items_chosen_by_a_test.luaubc"), |source| {
        assert!(source.contains("local first = { make(), \"x\", if ready then yes else no }\n"), "{source}");
        assert!(source.contains("local second = { config.a, ready and yes or no, config.b }\n"), "{source}");
        assert!(source.contains("local third = {\n\t1,\n\t[1] = 5,\n\t2,\n\tif ready then yes else no,\n}\n"), "{source}");
        assert!(source.contains("local fourth = {\n\t1,\n\t2,\n\t[7] = 1000,\n\tif ready then yes else no,\n\t5,\n}\n"), "{source}");
    });
}

/// "an open SETLIST without a proved native constructor": the key of `[1] =
/// x` is loaded into the register of a local declared without a value in a
/// `do` block above. It was taken for a store into that local, which kept
/// the constructor in pieces.
#[test]
fn a_key_in_the_register_of_an_ended_local_is_no_store_into_it() {
    outputs(include_bytes!("fixtures/key_in_the_register_of_an_ended_local.luaubc"), |source| {
        assert!(source.contains("\t[1] = 5e-324,\n\t\"x\",\n\tk = 3,\n\tmore(),\n}\n"), "{source}");
        assert!(source.contains("\t[1] = 5e-324,\n\t\"x\",\n\t[\"nil\"] = tostring(true),\n\tmore(4, 0),\n}\n"), "{source}");
    });
}

/// "residual goto/label would be invalid Luau": the name of a variable belongs
/// to the value its register holds where the variable starts, and that value
/// may be a copy of a loop variable, which keeps its own name. The copy went
/// through every join of the value beside it under both names.
#[test]
fn a_copy_of_a_loop_variable_keeps_its_own_name() {
    outputs(include_bytes!("fixtures/named_copy_of_a_loop_variable.luaubc"), |source| {
        assert_eq!(source.matches("for index = 4, 0, -1 do\n").count(), 2, "{source}");
        assert!(source.contains("\tlocal copy = index\n"), "{source}");
        assert_eq!(source.matches("\t\treturn copy, \"nil\"\n").count(), 2, "{source}");
    });
}

/// A branch that a constant decides leaves one store: the value the
/// declaration above it takes.
#[test]
fn the_store_a_folded_branch_leaves_joins_its_declaration() {
    outputs(include_bytes!("fixtures/value_of_a_folded_branch.luaubc"), |source| {
        assert!(source.starts_with("local v = 0 / 0\nprint(v)\n"), "{source}");
    });
}

/// "an open SETLIST without a proved native constructor": a table assigned to
/// the variable its first item reads. Without line information the older path
/// builds it in that variable, and then took none of the stores below it.
#[test]
fn a_table_takes_its_entries_though_it_reads_its_variable() {
    outputs(include_bytes!("fixtures/table_that_reads_its_variable.luaubc"), |source| {
        assert!(source.contains("\t\tv = {\n\t\t\t(v and tail(1) ~= nil) + 1,\n\t\t\t{ 0 },\n\t\t\t[1] = size(),\n\t\t\ttail(2),\n\t\t}\n"), "{source}");
    });
}

/// `first, second = second, first` gives two variables with names of their
/// own, so neither copy is a value of the other variable. As two statements
/// the second read what the first had replaced, kept in a variable no source
/// has (`second2`), and with loops below, its copies stood in their headers:
/// "residual goto/label would be invalid Luau".
#[test]
fn a_swap_of_named_variables_is_one_statement() {
    outputs(include_bytes!("fixtures/swap_of_named_variables.luaubc"), |source| {
        assert_eq!(source.matches("\tfirst, second = second, first\n").count(), 2, "{source}");
        assert!(source.contains("\tleft, right = right, left\n\treturn left, right\n"), "{source}");
        assert!(source.contains("\tthree, one = one, three\n"), "{source}");
        assert!(!source.contains("second2") && !source.contains("one2"), "{source}");
    });
}

/// "residual goto/label would be invalid Luau": one arm makes the closure
/// that holds the variable, the other changes it in a loop. No capture leads
/// to that loop, so what it does is the variable's too, also where another
/// variable had the register in a block above and a closure held that one.
#[test]
fn a_loop_beside_the_capture_changes_the_same_variable() {
    outputs(include_bytes!("fixtures/loop_beside_the_capture.luaubc"), |source| {
        assert!(source.contains("\t\tfor index = 1, math.min(#text, 4) do\n\t\t\ttext ..= piece\n\t\tend\n"), "{source}");
        assert!(source.contains("\t\t\ttext ..= \"x\"\n"), "{source}");
        assert!(source.trim_end().ends_with("report(text)"), "{source}");
    });
}
