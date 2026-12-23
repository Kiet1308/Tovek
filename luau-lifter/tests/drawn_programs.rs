//! Programs that `scripts/grammar_fuzz.py` drew and the output did not match,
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
    assert!(source.contains("\tlocal _ = v2 <= v2\n"), "{source}");
    assert!(source.contains("v3 and true, not not v3, v2 + 1"), "{source}");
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
    assert!(source.contains("\n\t\tlocal found = false\n\t\twhile true do\n"), "{source}");
    assert!(source.contains("\n\t\tif found then\n\t\t\tbreak\n\t\tend\n\tend\n"), "{source}");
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
    assert!(source.contains("print((if true then count else count) + fn(), count)"), "{source}");
}

/// A list behind a loop without an end has no operands to look at. Compiled at
/// `-O2 -g0`.
#[test]
fn a_list_nothing_gets_to_is_no_place_for_a_call() {
    let bytecode = include_bytes!("fixtures/list_nothing_reaches.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).expect("decompiles");
    assert!(source.contains("\t\tp += p * 2\n"), "{source}");
}

/// `fn` gives one value until a closure stores another function in it. Compiled
/// at `-O1 -g1`.
#[test]
fn a_function_a_closure_replaces_can_give_more() {
    let bytecode = include_bytes!("fixtures/function_stored_by_a_closure.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).expect("decompiles");
    assert!(source.contains("print((fn()))") && source.contains("return { (fn()) }"), "{source}");
}

/// Copied into place, a table is in a variable that a closure has before its
/// entries are looked up, and the code of a function whose variable is another
/// one by then is no call of it.
#[test]
fn copied_functions_and_the_variables_closures_have() {
    let bytecode = include_bytes!("fixtures/drawn_at_o2.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).expect("decompiles");
    assert!(source.contains("\tstate = {}\n\tstate[1] = Beta.Item\n"), "{source}");
    assert!(source.contains("\t\tc = game:Get(Beta.find(\"1\"))\n"), "{source}");
    assert_eq!(source.matches("inferred").count(), 2, "{source}");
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
