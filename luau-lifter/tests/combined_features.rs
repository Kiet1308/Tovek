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
    assert!(source.contains("while #{ a = Next() } ~= count do\n"), "{source}");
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

/// -O1 -g0. `value % value` may run a metamethod, and behind it a function that
/// closures share a variable with finds what that left there; not what the
/// operation stored itself, which the function never does.
#[test]
fn an_update_is_no_copy_of_a_function_that_only_reads() {
    let source = output(include_bytes!("fixtures/combined_update_beside_a_read.luaubc"));
    assert!(source.contains("p %= p\n") && !source.contains("inferred"), "{source}");
}

/// -O2 -g2. `local c, d = nil, nil` is no `pick(true)`: Luau would have added
/// to nil for the third result, though nothing takes it.
#[test]
fn a_result_nothing_takes_is_still_worked_out() {
    let source = output(include_bytes!("fixtures/combined_result_nothing_takes.luaubc"));
    assert!(!source.contains("pick(true)"), "{source}");
    assert!(source.contains("local e, f = pick(true, 7) -- inferred equivalent call\n"), "{source}");
}

/// -O2 -g0. The key may raise before the statements that come next, so the
/// table is closed; how many items the last call gives is known when it is done.
#[test]
fn an_open_list_goes_into_a_closed_table_item_by_item() {
    let source = output(include_bytes!("fixtures/combined_statement_in_an_open_table.luaubc"));
    let filled = "dict[key] = 1\ndict[1] = 2\nlocal result = Next()\nresult += result\ndict.k = result\n\ndo\n\tlocal v2 = table.pack(v, Next(nil, 3, nil))\n\tfor i = 1, v2.n do\n\t\tdict[1 + i] = v2[i]\n\tend\nend\n";
    assert!(source.contains(filled), "{source}");
}

/// -O2 -g2. Luau worked `negate(false)` out, and `negate(-1)` in `never`. The
/// argument of the first can be nil or `false`, which is no argument that says
/// nothing: `never()` gives the other boolean.
#[test]
fn a_call_with_something_false_is_none_with_something_true() {
    let source = output(include_bytes!("fixtures/combined_calls_of_constants.luaubc"));
    assert!(source.contains("print({ k = negate(false), 1 }) -- inferred equivalent call"), "{source}");
}

/// -O2 -g0. A vector raises as a key only if a part of it is no number, as a
/// number does; filling a table that `or` may not ask for is nothing anybody
/// notices.
#[test]
fn keys_raise_as_luau_has_it_and_entries_do_not() {
    let source = output(include_bytes!("fixtures/combined_keys_that_raise.luaubc"));
    assert!(source.contains("\t[vector.create(1, 2, 3)] = value2,\n"), "{source}");
    assert!(source.contains("[(0 / 0)] = 1\nlocal result = Next(1)\nresult += result\n"), "{source}");
    assert!(source.contains("if Next(1) or { 1, 2, 3 } then\n"), "{source}");
}

/// -O1 -g2. Luau closed a variable declared behind one `continue` of a `repeat`
/// only where the turn runs to its end, not in front of another `continue`.
#[test]
fn a_continue_that_closes_nothing_ends_the_scope_all_the_same() {
    let source = output(include_bytes!("fixtures/combined_continue_behind_a_continue.luaubc"));
    assert!(source.contains("\tif count ~= skipped then\n\t\tlocal ok, message = pcall(attempt, count)\n"), "{source}");
    assert!(source.contains("\t\tif not ok then\n\t\t\tprint(\"again\")\n\t\tend\n\tend\nuntil count >= 3\n"), "{source}");
}

/// -O2 -g0. A variable that something is stored in while closures share it is
/// no function that Luau copies, though the function in it does the same.
#[test]
fn no_copy_is_of_a_function_in_a_variable_that_changes() {
    let source = output(include_bytes!("fixtures/combined_function_in_a_shared_variable.luaubc"));
    assert!(source.starts_with("local function fn() -- 3 equivalent calls inferred from this helper\n"), "{source}");
    assert!(source.contains("fn2 = function()\n\tfn() -- inferred equivalent call\nend\n"), "{source}");
}

/// -O2 -g0. Every way to the second function makes the first one, but its scope
/// has ended: the register holds something else.
#[test]
fn a_function_is_not_called_behind_its_scope() {
    let source = output(include_bytes!("fixtures/combined_helper_behind_its_scope.luaubc"));
    assert!(source.contains("function add(x)\n\ttotal = limit + x\nend"), "{source}");
}

/// -O2 -g0. The words that set up the fast path in a copied function make no
/// value, whatever stands where theirs would be.
#[test]
fn words_that_make_nothing_are_no_arguments() {
    let source = output(include_bytes!("fixtures/combined_words_of_a_fast_call.luaubc"));
    assert!(source.contains("\treturn function()\n\t\tfn2(p) -- inferred equivalent call\n\tend\n"), "{source}");
}

/// -O0 -g0. What a choice gives may go right into the operation that ends the
/// function, which has no way on.
#[test]
fn a_chosen_operand_goes_to_the_end_of_the_function() {
    let source = output(include_bytes!("fixtures/combined_choice_handed_to_a_return.luaubc"));
    assert!(source.contains("\tp %= if wide then p2 else Limit\n"), "{source}");
}

/// -O1 -g1. The walk goes back to the first of several targets, where nothing
/// waits for a reader yet.
#[test]
fn an_assignment_may_be_the_first_thing_taken_back() {
    let source = output(include_bytes!("fixtures/combined_targets_of_an_assignment.luaubc"));
    assert!(source.contains("\tprint(v4, v, v4)\n\tlocal _ = v + v4 * v4\n\treturn v\n"), "{source}");
}

/// -O2 -g1. A copy of a copy reads the shared variable where the first one does,
/// which is before the call.
#[test]
fn a_copy_of_a_shared_variable_stays_in_front_of_a_call() {
    let source = output(include_bytes!("fixtures/combined_copy_before_the_closure.luaubc"));
    assert!(source.contains("local v = result\nlocal list = { next(), v, v }\n") && source.ends_with("print(#list)"), "{source}");
}

/// -O1 -g0. Behind the loop only the variable of its last turn is closed, and
/// the `break` jumps past that: it skips nothing.
#[test]
fn a_break_skips_no_close_of_the_last_turn() {
    let source = output(include_bytes!("fixtures/combined_break_above_a_shared_variable.luaubc"));
    assert!(source.starts_with("local count = 0\nrepeat\n") && source.ends_with("\nuntil count >= 3"), "{source}");
    assert!(source.contains("\tif ready() then\n\t\tbreak\n\tend\n"), "{source}");
}

/// -O2 -g2. Luau worked `pick(3)` out: 0. So does `pick(0)` leave 0 in the
/// arm, but it does not get there: no bit of 0 is set.
#[test]
fn an_argument_goes_the_way_the_compiler_went() {
    let source = output(include_bytes!("fixtures/combined_bit_test_that_went_well.luaubc"));
    assert!(source.contains("\nprint(pick(1)) -- inferred equivalent call"), "{source}");
}

/// -O1 -g1. Both operands are one copy of a variable that a closure shares,
/// and that copy is a statement.
#[test]
fn a_copy_that_is_read_twice_is_one_variable() {
    let source = output(include_bytes!("fixtures/combined_copy_read_twice.luaubc"));
    assert!(source.contains("\tlocal v = p\n\tshow(p, v - v, keep)\n"), "{source}");
}

/// -O2 -g0. A function that hands on whatever another one gives has no second
/// result that is nil: the nil is what `quiet` gives, which gives nothing.
#[test]
fn nothing_is_known_behind_open_results() {
    let source = output(include_bytes!("fixtures/combined_nil_behind_open_results.luaubc"));
    assert!(source.contains("\tk = fn2(), -- inferred equivalent call\n"), "{source}");
}

/// -O0 -g0. `first, first = third % first, second`: which of the two is stored
/// last is nothing an assignment says.
#[test]
fn a_variable_is_the_target_of_one_value() {
    let source = output(include_bytes!("fixtures/combined_one_target_twice.luaubc"));
    assert!(source.contains("\tlocal _ = p3 % p\n\tp = p2\n") && !source.contains("p, p ="), "{source}");
}

/// -O1 -g2. Nothing stands in the arms, so the tests jump to the `return`: the
/// same one that the program gets to behind the empty arm.
#[test]
fn an_empty_arm_leads_to_the_return_behind_it() {
    let source = output(include_bytes!("fixtures/combined_empty_arms_before_a_return.luaubc"));
    assert!(source.contains("\tif value and not low and not high then\n\t\tif first then\n"), "{source}");
}

/// -O2 -g0. `v = second() if v then return v end`: the test stored the value,
/// so the `return` reads the variable and calls nothing again.
#[test]
fn a_return_reads_what_its_test_stored() {
    let source = output(include_bytes!("fixtures/combined_return_of_a_kept_choice.luaubc"));
    assert_eq!(source.matches("second()").count(), 1, "{source}");
    assert!(source.contains("\t\t\tif result then\n\t\t\t\treturn result\n"), "{source}");
}

/// -O2 -g1. The first argument was copied in front of the call that changes it.
/// Written as the variable itself the fast path would read it behind that.
#[test]
fn an_argument_of_a_fast_call_is_not_read_too_late() {
    let source = output(include_bytes!("fixtures/combined_argument_before_a_change.luaubc"));
    assert!(source.contains("local v2 = count\nprint(bit32.lshift(v2, "), "{source}");
}

/// -O1 -g1. In `v.Name, v[1] = count, v:step(10)` the field would get what the
/// call leaves in the variable; here it gets what was there before.
#[test]
fn a_field_that_gets_an_older_value_has_a_variable_for_it() {
    let source = output(include_bytes!("fixtures/combined_field_before_a_change.luaubc"));
    assert!(source.contains("local name = count\nv.Name, v[1] = name, v:step(10)\n"), "{source}");
}

/// -O2 -g0. A call that was put back has only its arguments as operands, and
/// constants are none: there is no function to look for among them.
#[test]
fn a_store_goes_into_a_call_of_constants() {
    let source = output(include_bytes!("fixtures/combined_store_into_a_call_of_constants.luaubc"));
    assert!(source.contains("\tlocal result = fn(1) -- inferred equivalent call\n\tresult[1] = 1\n"), "{source}");
}

/// -O2 -g0. Nothing leads to where the function is made, so the code around it
/// has no value for it. It is no function whose calls were copied either.
#[test]
fn a_function_in_dead_code_has_no_value() {
    let source = output(include_bytes!("fixtures/combined_function_in_dead_code.luaubc"));
    assert!(source.starts_with("print(pcall(function() end))"), "{source}");
}

/// -O2 -g1. Behind the endless loop Luau copied `counter`, with the function in
/// there whose calls were copied as well. Nothing leads to that copy either.
#[test]
fn a_copy_in_dead_code_makes_no_function() {
    let source = output(include_bytes!("fixtures/combined_copy_in_dead_code.luaubc"));
    assert_eq!(source.matches("-- inferred equivalent call").count(), 2, "{source}");
}

/// -O2 -g0. Luau makes the table right in `list`, before it reads that for the
/// first item, so the table holds itself. Nobody can have given it a metatable
/// by then, and storing the item is the same.
#[test]
fn a_new_table_may_be_stored_in_itself() {
    let source = output(include_bytes!("fixtures/combined_table_that_holds_itself.luaubc"));
    assert!(source.contains("\tlist = {}\n\tlist[1] = list\n"), "{source}");
}
