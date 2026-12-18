//! Loops that leave through another loop's code. Both were refused ("residual
//! goto/label would be invalid Luau"); the EMI fuzzer found them.

fn decompile(bytecode: &[u8]) -> String {
    luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default())
        .expect("the loops are structured")
}

/// A `repeat` holding a `return`, inside `while true` with two `break`s,
/// inside a `for`: Luau sends the `repeat`'s exit straight to the `for`'s
/// next iteration, past the `while`. That jump is no `continue` of the `for`:
/// the `while` stands between. Compiled with `luau-compile --binary -O1 -g1`.
#[test]
fn a_repeat_whose_exit_leaves_two_loops() {
    let source = decompile(include_bytes!("fixtures/loop_exit_past_two_loops.luaubc"));
    assert!(source.contains("return true"), "{source}");
    assert_eq!(source.matches("break").count(), 3, "{source}");
}

/// `repeat while true do ... end until c` at -O0: both loops start at one
/// instruction, so they share a header until the `repeat` gets its own.
/// Compiled with `luau-compile --binary -O0 -g1`.
#[test]
fn a_repeat_and_a_while_on_one_instruction() {
    let source = decompile(include_bytes!("fixtures/repeat_around_while_O0.luaubc"));
    assert!(source.contains("repeat\n\t\twhile true do"), "{source}");
    assert!(source.contains("until not D"), "{source}");
}

/// The fuzzer's own mutant of the ppm arithmetic coder, at -O0 -g2.
#[test]
fn the_ppm_mutant_decompiles() {
    decompile(include_bytes!("fixtures/one_pass_around_while_O0g2.luaubc"));
}
