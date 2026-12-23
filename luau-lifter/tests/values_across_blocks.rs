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
//! and `loop_beside_the_capture` with `-O1 -g2`, `two_tables_after_a_block`
//! with `-O0 -g1`, `method_of_a_long_string` with `-O2 -g2`,
//! `loop_beside_a_capture_without_lines` with `-O1 -g0`,
//! `captures_in_two_branches`, `tests_of_a_known_value` and
//! `key_stored_again_between_items` with `-O1 -g1`, `test_with_one_target`
//! with `-O1 -g1`, `method_call_on_a_helper_line` with `-O2 -g1`,
//! `open_list_after_inlined_items` with `-O2 -g0`,
//! `choice_of_two_lines_among_keys` with `-O0 -g1`,
//! `second_name_of_a_loop_variable` with `-O1 -g2`,
//! `value_between_loop_arms` with `-O2 -g1`, `chosen_in_native_code` with
//! `-O2 -g1 -t1`.

use luau_lifter::{
    DecompileOptions, Request,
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
        assert!(source.contains("\tfor key in { total } do\n\t\treport(limit)\n"), "{source}");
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
        assert!(source.contains("local third = { 1, [1] = 5, 2, if ready then yes else no }\n"), "{source}");
        assert!(source.contains("local fourth = { 1, 2, [7] = 1000, if ready then yes else no, 5 }\n"), "{source}");
    });
}

/// "an open SETLIST without a proved native constructor": the key of `[1] =
/// x` is loaded into the register of a local declared without a value in a
/// `do` block above. It was taken for a store into that local, which kept
/// the constructor in pieces.
#[test]
fn a_key_in_the_register_of_an_ended_local_is_no_store_into_it() {
    outputs(include_bytes!("fixtures/key_in_the_register_of_an_ended_local.luaubc"), |source| {
        assert!(source.contains("[1] = 5e-324, \"x\", k = 3, more() }\n"), "{source}");
        assert!(source.contains("[1] = 5e-324, \"x\", [\"nil\"] = tostring(true), more(4, 0) }\n"), "{source}");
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

/// "an open SETLIST without a proved native constructor": the items and keys
/// of two tables go into the registers of locals declared without a value in
/// a block that ended. A table made since stands in a register below those,
/// which a local still in scope would not allow: they are temporaries, also
/// where a test among the items puts a join between one and its only read.
#[test]
fn items_above_two_tables_are_no_stores_into_ended_locals() {
    outputs(include_bytes!("fixtures/two_tables_after_a_block.luaubc"), |source| {
        assert!(source.contains(" = { make() == 1, 2, [1] = 5e-324, \"x\", k = 3, more() }\n"), "{source}");
        assert!(source.contains(", more(1, 2) == true, select(\"#\", ...), [1] = 5e-324, \"x\", [\"nil\"] = tostring(true), more(4, 0) }\n"), "{source}");
    });
}

/// A constant loaded on a line above the call that reads it was taken for a
/// variable's (`local text = "kept"`, then `text = text:sub(2, 3)`). A long
/// string starts a line above the method called on it: it is the operand,
/// and the table it goes into needs no variable beside it.
#[test]
fn a_string_of_two_lines_is_the_operand_of_its_method() {
    outputs(include_bytes!("fixtures/method_of_a_long_string.luaubc"), |source| {
        assert!(source.contains(" [1.5] = (\"long\\nstring\"):sub(3, 3), "), "{source}");
        assert!(!source.contains("constructorValue"), "{source}");
        assert!(source.contains("local text = \"kept\"\nreport(text)\ntext = text:sub(2, 3)\n"), "{source}");
    });
}

/// Without line information any function may have been inlined elsewhere,
/// and the values of a variable before its capture were then left apart.
#[test]
fn a_loop_beside_the_capture_needs_no_line_information() {
    outputs(include_bytes!("fixtures/loop_beside_a_capture_without_lines.luaubc"), |source| {
        assert!(source.contains("\t\tfor _ = 1, math.min(#b, 4) do\n\t\t\tb ..= piece\n\t\tend\n"), "{source}");
        assert!(source.trim_end().ends_with("report(b)"), "{source}");
    });
}

/// Two closures took one variable, each in its own arm of an `if`, and the
/// variable ended after both: no block has both open, so what the second arm
/// stored after its closure went to a variable the closure never saw.
#[test]
fn closures_in_two_arms_hold_one_variable() {
    outputs(include_bytes!("fixtures/captures_in_two_branches.luaubc"), |source| {
        assert!(source.contains("\tv -= 1\n\tbump(2)\n\tv -= 1\n"), "{source}");
    });
}

/// Inside `if value == "a"` the value is known, which printed `"a" == "b"`,
/// `nil ~= nil` and `check("a")`. The variable stands in every test and call.
#[test]
fn a_known_value_stays_a_variable() {
    outputs(include_bytes!("fixtures/tests_of_a_known_value.luaubc"), |source| {
        assert!(source.contains("\t\tif kind == \"b\" then\n\t\t\treport(p)\n\t\tend\n"), "{source}");
        assert!(source.contains("\t\tif kind == \"a\" then\n\t\t\treport(\"same\")\n"), "{source}");
        assert!(source.contains("\t\tif check(kind) then\n\t\t\treport(kind < p)\n"), "{source}");
        assert!(source.contains("\tif kind == nil then\n\t\tif kind ~= nil then\n\t\t\treport(\"never\")\n\t\tend\n"), "{source}");
        assert!(source.contains("\t\t\tv = false\n\t\telseif kind == \"attribute\" then\n\t\t\tlocal v2 = p[key]\n\t\t\tv = shaped(v2, v2)\n"), "{source}");
    });
}

/// "array allocation padding that could overwrite an explicit key": a
/// constructor gives a key twice, and the values of the items after the
/// second store were still statements between that store and the items.
#[test]
fn a_key_given_twice_stays_in_its_constructor() {
    outputs(include_bytes!("fixtures/key_stored_again_between_items.luaubc"), |source| {
        for entry in ["[3] = \"first\",", "make(),", "[3] = \"second\","] {
            assert!(source.contains(entry), "{source}");
        }
    });
}

/// "residual goto/label would be invalid Luau": a jump with both targets in
/// one place hands the join one value twice. That was a choice, `c and i or
/// i`, and its result a store into the counter of the `for` around it.
#[test]
fn a_jump_with_one_target_chooses_nothing() {
    outputs(include_bytes!("fixtures/test_with_one_target.luaubc"), |source| {
        assert!(source.contains("\t\tprobe(v)\n\t\treport(\"kept\", 5, false, 7)\n"), "{source}");
        assert!(source.contains("\tfor _ = 3, 1 do\n"), "{source}");
    });
}

/// A panic where a method call is lifted: with the helper, the call of it and
/// a method call on one line, the call that ends the method call was taken
/// for a copy of `make(first, second)`, and the call of the helper put in
/// between NAMECALL and its CALL. What `apply` did is a call of `build`, which
/// Luau copied as well.
#[test]
fn the_call_of_a_method_is_no_copy_of_a_helper() {
    outputs(include_bytes!("fixtures/method_call_on_a_helper_line.luaubc"), |source| {
        assert!(source.contains("\tbuild(key, value) -- inferred equivalent call\n\tsignal.Touched:Connect(function(_) end)\n"), "{source}");
    });
}

/// "an open SETLIST without a proved native constructor": the stores of a
/// list's items stood further below the table than the passes looked that
/// move it to them. The one item that calls keeps its place in a local; the
/// locals nothing assigns on the way need no copy.
#[test]
fn a_list_reaches_its_open_end_past_long_items() {
    outputs(include_bytes!("fixtures/open_list_after_inlined_items.luaubc"), |source| {
        assert!(source.contains("\tother(\"o36\"),\n}"), "{source}");
        assert!(source.matches("local constructorValue").count() <= 2, "{source}");
    });
}

/// "an open SETLIST without a proved native constructor": an item that an
/// `if` of two lines chooses, between two keys. The lines call a value made
/// a line above its reader a variable, and inside a constructor there is
/// none; and `1 / 0` before it was taken for a call the choice may not pass.
#[test]
fn an_item_of_two_lines_is_no_variable() {
    outputs(include_bytes!("fixtures/choice_of_two_lines_among_keys.luaubc"), |source| {
        assert!(source.contains("\t{ 1, \"a\" }, [-1] = make(), 1 / 0, "), "{source}");
        assert!(source.contains("\t[true] = math.huge, tail(2, 1),\n}\nreport(v)"), "{source}");
    });
}

/// "residual goto/label would be invalid Luau": `local alias = index` takes no
/// register, so two names cover one register at once. The value the loop
/// entered with then had no name, took that of a copy made of it below, and
/// was another variable than the one the `for` counts.
#[test]
fn a_second_name_of_a_loop_variable_is_the_same_variable() {
    outputs(include_bytes!("fixtures/second_name_of_a_loop_variable.luaubc"), |source| {
        assert!(source.contains("\tfor index = 3, 1 do\n\t\twhile ready() do\n\t\tend\n"), "{source}");
        assert!(source.contains("\t\trepeat\n\t\t\tcount += 1\n\t\tuntil limit <= count\n"), "{source}");
    });
}

/// `if on and first(list)`, with `first` inlined and returning from a loop in
/// a loop. What it returned was declared in the loop, so it was nil again by
/// the time it was tested.
#[test]
fn a_value_a_loop_leaves_behind_is_declared_above_it() {
    outputs(include_bytes!("fixtures/value_between_loop_arms.luaubc"), |source| {
        assert!(source.contains("if callback and first(items) then true else false -- inferred equivalent call\n"), "{source}");
        assert!(source.contains("\tif p and first(items) then -- inferred equivalent call\n"), "{source}");
    });
    let mut job = Request::new(include_bytes!("fixtures/value_between_loop_arms.luaubc"), 1);
    job.settings = DecompileOptions { no_deinline: true, ..Default::default() }.into();
    let source = job.execute().unwrap().source;
    let copies = source.split("\t\tlocal foundItem\n\t\trepeat\n").skip(1).collect::<Vec<_>>();
    assert_eq!(copies.len(), 2, "{source}");
    for copy in copies {
        assert!(copy.contains("\t\t\t\tfoundItem = item\n") && copy.contains("\n\t\tif foundItem then\n"), "{source}");
    }
}

/// "a chosen value that is not there where the program goes on": the value an
/// inner test chooses is in the register of the variable the outer one stores
/// into. Native code records that for both, and they were made one variable.
#[test]
fn a_value_chosen_inside_another_is_no_value_of_its_variable() {
    outputs(include_bytes!("fixtures/chosen_in_native_code.luaubc"), |source| {
        assert!(source.contains("return if days >= 1 then days .. \"d\" elseif hours >= 1 then hours .. \"h\" else seconds .. \"s\"\n"), "{source}");
        assert!(source.contains("return days .. (days > 1 and \" days\" or \" day\")\n"), "{source}");
        assert_eq!(source.matches("local ").count(), 2, "{source}");
    });
}
