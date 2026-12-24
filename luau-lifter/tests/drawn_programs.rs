//! Programs drawn from a grammar that the output did not match,
//! or was refused for, reduced to what each was about.

fn function(name: &str) -> String {
    let bytecode = include_bytes!("fixtures/drawn_programs.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).expect("decompiles");
    let start = source.find(&format!(".{name}(")).unwrap_or_else(|| panic!("{name}: {source}"));
    let end = source[start..].find("\nend\n").expect("the function ends");
    source[start..start + end].to_owned()
}

#[test]
fn what_a_closure_stores_in_has_no_known_kind() {
    let source = function("stored_by_a_closure");
    assert!(source.contains("\tlocal _ = v <= v\n"), "{source}");
    assert!(source.contains("v2 and true, not not v2, v + 1"), "{source}");
}

#[test]
fn a_loop_can_ask_with_a_table() {
    let source = function("table_in_a_condition");
    assert!(source.contains("while callback({ x = 1, callback2() }) do\n"), "{source}");
}

#[test]
fn an_entry_behind_an_item_stays_in_the_table() {
    let source = function("entry_behind_an_item");
    assert!(source.contains("1000,") && source.contains("k = -1") && !source.contains(".k = "), "{source}");
}

/// `tostring` gives a text, so nobody can tell when the entry is stored.
#[test]
fn a_text_for_a_key_cannot_raise() {
    let source = function("text_for_a_key");
    assert!(source.contains("{ [text] = Object, nil, callback() }"), "{source}");
}

#[test]
fn a_break_goes_on_out_of_the_loop_around_it() {
    let source = function("breaks_in_a_row");
    // As the source has it, one `break` behind the other and no flag between them.
    assert!(source.contains("\n\t\t\tbreak\n\t\tend\n\n\t\tbreak\n\tend\n\tcallback(1)") && !source.contains("found"), "{source}");
}

#[test]
fn a_return_is_no_continue_that_nothing_can_reach() {
    let source = function("return_in_a_repeat");
    assert!(source.contains("\t\t\tcallback(2)\n\t\t\treturn\n\t\tend\n"), "{source}");
    assert!(source.ends_with("\tuntil callback(4)"), "{source}");
}

/// A variable alone is read by the operation it is an operand of, behind the
/// call beside it.
#[test]
fn a_choice_between_a_variable_and_itself_reads_it_where_it_stands() {
    let bytecode = include_bytes!("fixtures/drawn_at_o0.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).expect("decompiles");
    assert!(source.contains("print((if ready then count else count) + fn(), "), "{source}");
}

/// A list behind a loop without an end has no operands to look at. Compiled at
/// `-O2 -g0`.
#[test]
fn a_list_nothing_gets_to_is_no_place_for_a_call() {
    let bytecode = include_bytes!("fixtures/list_nothing_reaches.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).expect("decompiles");
    assert!(source.contains("\t\tp += fn(p) -- inferred equivalent call\n"), "{source}");
}

/// `fn` gives one value until a closure stores another function in it. Compiled
/// at `-O1 -g1`.
#[test]
fn a_function_a_closure_replaces_can_give_more() {
    let bytecode = include_bytes!("fixtures/function_stored_by_a_closure.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).expect("decompiles");
    assert!(source.contains("print((get()))") && source.contains("return { (get()) }"), "{source}");
}

/// Copied into place, a table is in a variable that a closure has before its
/// entries are looked up, as it is when `state = make()` is compiled again. The
/// code of a function whose variable is another one by then is no call of it.
#[test]
fn copied_functions_and_the_variables_closures_have() {
    let bytecode = include_bytes!("fixtures/drawn_at_o2.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).expect("decompiles");
    assert!(source.contains("\tstate = make() -- inferred equivalent call\n"), "{source}");
    assert!(source.contains("\t\tc = game:Get(Beta.find(\"1\"))\n"), "{source}");
    assert_eq!(source.matches("inferred").count(), 4, "{source}");
}

/// Luau lets a function that was copied into place take `value` itself, though
/// the next turn stores in it: the source needs a copy there.
#[test]
fn a_closure_gets_a_copy_of_what_is_stored_again() {
    let bytecode = include_bytes!("fixtures/copy_for_a_closure.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).expect("decompiles");
    assert!(source.contains("\t\t\tlocal v2 = v\n") && source.contains("coroutine.yield(v2)"), "{source}");
    // Only there.
    assert!(source.contains("coroutine.yield(p)"), "{source}");
}

/// Neither the constant nor the function a variable begins with is all it ever
/// has if a closure stores in it.
#[test]
fn what_a_closure_stores_in_is_no_constant_and_no_known_function() {
    let source = function("stored_by_the_handler");
    assert!(source.contains("\tcallback((fn(") && source.ends_with(" ^ 2)))"), "{source}");
}

/// What the next turn tests goes round with the jump back, and is read once more
/// where the function ends. Built with `luau-compile --binary -O1 -g0`.
#[test]
fn a_chosen_value_that_goes_round_may_be_read_at_the_end() {
    let bytecode = include_bytes!("fixtures/drawn_without_lines.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).expect("decompiles");
    assert!(source.contains("\t\tp = if p then Object else {}\n\tuntil count >= 3\n"), "{source}");
}

#[test]
fn a_value_chosen_before_a_break_stays_in_its_loop() {
    let source = function("chosen_before_a_break");
    assert!(source.contains("= true\n") && source.contains("= false\n") && source.matches("break\n").count() == 2, "{source}");
}

#[test]
fn a_return_behind_the_close_of_its_variable_was_written() {
    let source = function("returns_of_a_shared_variable");
    assert_eq!(source.matches("return count").count(), 2, "{source}");
}

#[test]
fn a_function_whose_register_is_used_again_cannot_be_called() {
    let source = function("gone_behind_its_arm");
    assert!(!source.contains("inferred") && source.contains("return Item, Item\n"), "{source}");
}

/// The call is made once, whichever of the two values is returned.
#[test]
fn what_two_ways_return_is_in_a_variable() {
    let source = function("returned_on_two_ways");
    assert_eq!(source.matches("callback()").count(), 1, "{source}");
    assert!(source.contains(" = callback() or p\n") && source.contains("then return v end"), "{source}");
}

/// `i * -4` and `(i - 1) * -4` would be `-0` on the first turn.
#[test]
fn a_loop_written_out_counts_down_from_zero_without_a_sign() {
    let bytecode = include_bytes!("fixtures/drawn_at_o2.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).expect("decompiles");
    assert!(source.contains("for i = 1, 3 do\n\tEmit(4 - i * 4, i)\nend"), "{source}");
    // Nor is `0` the same as `-0`.
    assert!(source.contains("Emit(0)\nEmit(-0)\nEmit(-0)"), "{source}");
}

/// `log(key) and nil and { 1, 2 } or { 3 }`: Luau keeps the code of the first
/// table, which nothing reaches. Compiled at `-O2 -g1`.
#[test]
fn a_table_nothing_reaches_fills_no_other() {
    let bytecode = include_bytes!("fixtures/table_never_made.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).expect("decompiles");
    assert!(source.contains("\tlog(key)\n\tlocal list2 = { { 3 }, nil }\n\tlist[1] = list2\n"), "{source}");
}
