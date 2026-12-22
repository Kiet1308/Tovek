//! A closure the bytecode makes anew, over a variable Luau gave another name.
//!
//! The accompanying source was compiled with
//! `luau-compile --binary -O1 -g1 --fflags=false fresh_closure_o1_without_dupclosure.luau`.
//! At -O1 `local f = print` in the loop is the register of the `print` above
//! it, so nothing in the code tells the two names apart, and the output has
//! one. Then Luau itself decides by its optimization level whether the literal
//! is a new object on every turn: with -O0 it is, with -O1 all turns share one
//! that takes a variable of the script nothing stores into. No line is added to
//! keep that apart: 7 of 9,000 real scripts have such a literal at all.

use luau_lifter::{DecompileOptions, try_decompile_bytecode_artifact_with_diagnostics};

const BYTECODE: &[u8] = include_bytes!("fixtures/fresh_closure_o1_without_dupclosure.luaubc");

#[test]
fn the_fresh_literal_takes_the_variable_of_the_script() {
    let artifact =
        try_decompile_bytecode_artifact_with_diagnostics(BYTECODE, 1, None, DecompileOptions::default())
            .expect("decompiles");
    let source = &artifact.source;
    // Still made on every turn, behind the counter it is stored at.
    assert!(source.starts_with("local print = print\n"), "{source}");
    assert!(source.contains("\ti += 1\n\n\tv[i] = function(p)\n\t\tprint(p)\n\tend\n"), "{source}");
}

/// Luau put the constant into the function and still gives it the variable, so
/// that each turn makes another one. Without it all turns would share one. What
/// is made once keeps the constant. Built with `luau-compile --binary -O1 -g2`.
#[test]
fn a_function_made_on_every_turn_keeps_the_variable_it_was_given() {
    let bytecode = include_bytes!("fixtures/fresh_over_a_constant.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    assert!(source.contains("return TRIES"), "{source}");
    assert!(source.contains("return 4\n"), "{source}");
}
