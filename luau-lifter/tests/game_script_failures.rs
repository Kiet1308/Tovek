//! Shapes of game scripts that failed whole or never finished (#10, #11, #12).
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
/// decompiled, but lost what its second loop found.
#[test]
fn a_return_from_a_loop_skips_the_code_after_it() {
    let source = decompile(include_bytes!("fixtures/loop_return_past_code.luaubc"));
    assert!(!source.contains("controlFlowState"), "{source}");
    let body = source.split("local function useWhile(").nth(1).expect("useWhile").split("\nend").next().unwrap();
    let found = body.split("print(\"while\", ").nth(1).expect("the result is printed").split('.').next().unwrap();
    let region = body.split("\n\tif flag then\n").nth(1).expect("the rest of the helper runs under a flag");
    assert!(region.contains(&format!("\n\t\t{found} = ")), "the second loop's result is lost:\n{source}");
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
    for call in [".FireServer, v2, many())", ".max(many())"] {
        assert!(source.contains(call), "{call} missing:\n{source}");
    }
}
