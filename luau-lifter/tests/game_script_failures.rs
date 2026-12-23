//! Shapes of game scripts that once were refused, or never finished.
//!
//! Each `fixtures/<name>.luau` was compiled with Luau 0.745:
//! `luau-compile --binary -O2 -g1 <name>.luau`.

fn decompile(bytecode: &[u8]) -> String {
    luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).expect("fixture decompiles")
}

/// Past 64 such tests the code after them was copied into both arms of each,
/// so memory grew without bound (#10).
#[test]
fn long_guard_chain_shares_its_tail() {
    let source = decompile(include_bytes!("fixtures/long_guard_chain.luaubc"));
    assert_eq!(source.matches("return true").count(), 80);
    assert!(source.lines().count() < 1500, "{}", source.lines().count());
}

/// "residual goto/label would be invalid Luau" (#11, #12); the `while` helper
/// decompiled, but lost what its second loop found. Its copies, left as they are.
#[test]
fn a_return_from_a_loop_skips_the_code_after_it() {
    let bytecode = include_bytes!("fixtures/loop_return_past_code.luaubc");
    let options = luau_lifter::DecompileOptions { no_deinline: true, ..Default::default() };
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, options).expect("fixture decompiles");
    assert!(!source.contains("controlFlowState"), "{source}");
    let body = source.split("local function useWhile(").nth(1).expect("useWhile").split("\nend").next().unwrap();
    let found = body.split("print(\"while\", ").nth(1).expect("the result is printed").split('.').next().unwrap();
    let region = body.split("\n\tif not found then\n").nth(1).expect("the rest of the helper runs where the first loop found nothing");
    let second = region.split("in list2 do\n").nth(1).expect("its second loop");
    assert!(second.contains(&format!("\t{found} = item\n")), "the second loop's result is lost:\n{source}");
}

/// "an open SETLIST without a proved native constructor" (#11).
#[test]
fn nested_lists_ending_in_open_calls_stay_constructors() {
    let source = decompile(include_bytes!("fixtures/table_open_list_nested.luaubc"));
    assert!(!source.contains("table.pack"), "{source}");
}

/// "cannot preserve open call results across an operation" (#11).
#[test]
fn builtins_take_open_call_results() {
    let source = decompile(include_bytes!("fixtures/fastpcall_open_arguments.luaubc"));
    for call in [".FireServer, functions, many())", ".max(many())"] {
        assert!(source.contains(call), "{call} missing:\n{source}");
    }
}

/// "residual goto/label would be invalid Luau".
#[test]
fn loops_only_a_return_leaves() {
    let source = decompile(include_bytes!("fixtures/loops_without_exit.luaubc"));
    assert!(!source.contains("controlFlowState"), "{source}");
    assert_eq!(source.matches("while true do").count(), 3, "{source}");
    assert!(source.contains("\n\t\t\t\treturn v.name\n"), "{source}");
}

/// "residual goto/label would be invalid Luau".
#[test]
fn inlined_returns_out_of_loops_meet_other_paths() {
    let source = decompile(include_bytes!("fixtures/inlined_loop_results.luaubc"));
    assert!(!source.contains("controlFlowState"), "{source}");
    assert!(source.contains("= first(item) -- inferred equivalent call\n\t\tcallback(function()\n"), "{source}");
    assert!(source.contains("\tdropFirst()\n\tprint(\"dropped\")"), "{source}");
}

/// "an open SETLIST without a proved native constructor".
#[test]
fn list_items_with_loops_stay_constructors() {
    let source = decompile(include_bytes!("fixtures/list_item_loops.luaubc"));
    for list in ["{ \"type\", p, table.unpack(names(items)) }", "{ total(list), math.max(total(list2), 1) }", "{ tostring(check(p2)) }"] {
        assert!(source.contains(list), "{list} missing:\n{source}");
    }
}

/// "residual goto/label would be invalid Luau" past some length, a copy of
/// the rest of the chain in both parts of each test before that.
#[test]
fn elseif_tests_with_inlined_calls_stay_a_chain() {
    let source = decompile(include_bytes!("fixtures/elseif_inlined_tests.luaubc"));
    assert!(source.lines().count() < 150, "expanded to {} lines", source.lines().count());
    assert_eq!(source.matches("\telseif char == ").count(), 14, "{source}");
    assert_eq!(source.matches(" and peek() == ").count(), 15, "{source}");
}

/// A panic. Compiled at `-O1 -g1`.
#[test]
fn a_captured_parameter_nothing_reads() {
    let source = decompile(include_bytes!("fixtures/captured_parameter_unread.luaubc"));
    assert!(source.contains("(p)\n\tp = v.load()\n\treturn function()\n\t\treturn p, v.generation\n"), "{source}");
}

/// "residual goto/label would be invalid Luau". Compiled at `-O2 -g0`.
#[test]
fn a_captured_variable_is_not_the_loops_own() {
    let source = decompile(include_bytes!("fixtures/captured_loop_value.luaubc"));
    // Made anew on each trip, the variable may be one value: Luau shares no
    // closure that captures it.
    assert!(source.contains("\n\t\tlocal v = if type(item) == \"number\" then item else item.x\n"), "{source}");
}

/// "residual goto/label would be invalid Luau" (fuzzing): `local n = 0.5`
/// takes a register the `for` loop before held, and a closure captures it
/// by reference (an assignment Luau dropped as dead code). Its value is
/// assigned no earlier value of the loop's: a variable of its own. Declared
/// apart from its value it is stored into for Luau too, which would share the
/// function between all calls otherwise.
#[test]
fn a_captured_variable_in_a_loop_register_is_its_own() {
    let source = decompile(include_bytes!("fixtures/captured_after_loop.luaubc"));
    assert!(source.contains("\tfor i = 1, 10 do\n\t\temit(i)\n\tend\n\tlocal v\n\tv = 0.5\n"), "{source}");
}

/// "an open SETLIST without a proved native constructor" (fuzzing): the last of
/// the items before the call in between is itself a rebuilt call, of one value.
#[test]
fn a_call_between_the_items_of_an_open_list() {
    let source = decompile(include_bytes!("fixtures/open_list_after_call.luaubc"));
    assert!(!source.contains("table.pack"), "{source}");
    assert!(source.contains("rest(\"c\")"), "{source}");
}
