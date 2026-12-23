//! A closure the bytecode makes anew, over a variable Luau gave another name.
//!
//! The accompanying source was compiled with
//! `luau-compile --binary -O1 -g1 --fflags=false fresh_closure_o1_without_dupclosure.luau`.
//! At -O1 `local f = print` in the loop is the register of the `print` above
//! it, so nothing in the code tells the two names apart, and the output has
//! one. Nothing stores into that one, so Luau would share one function between
//! all turns: it is declared first and stored into behind that.

use luau_lifter::{DecompileOptions, try_decompile_bytecode_artifact_with_diagnostics};

const BYTECODE: &[u8] = include_bytes!("fixtures/fresh_closure_o1_without_dupclosure.luaubc");

#[test]
fn the_fresh_literal_takes_the_variable_of_the_script() {
    let artifact =
        try_decompile_bytecode_artifact_with_diagnostics(BYTECODE, 1, None, DecompileOptions::default())
            .expect("decompiles");
    let source = &artifact.source;
    // The name of the global is free for the value of it.
    assert!(source.starts_with("local print2\nprint2 = print\n"), "{source}");
    // Still made on every turn, behind the counter it is stored at.
    assert!(source.contains("\ti += 1\n\n\tfunctions[i] = function(p)\n\t\tprint2(p)\n\tend\n"), "{source}");
}

/// Luau put the constant into the function and still gives it the variable, so
/// that each turn makes another one. Without it all turns would share one. What
/// is made once keeps the constant. Built with `luau-compile --binary -O1 -g2`.
#[test]
fn a_function_made_on_every_turn_keeps_the_variable_it_was_given() {
    let bytecode = include_bytes!("fixtures/fresh_over_a_constant.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    assert!(source.contains("return TRIES"), "{source}");
    assert!(source.contains("\tlocal TRIES = 3\n"), "{source}");
    assert!(source.contains("return 4\n"), "{source}");
}

/// The bytecode stores into `choice` twice, so each run of `fresh` makes a new
/// function. The output has one value for it, and stores that behind the
/// declaration. What is stored once stays with it. A loop that Luau wrote out
/// takes the same object twice: it has one name.
#[test]
fn a_function_is_new_or_one_object_as_in_the_bytecode() {
    let bytecode = include_bytes!("fixtures/one_function_or_a_new_one.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    assert!(source.contains("local item\nitem = if tonumber(\"1\") == 1 then list[1] else list[2]\n"), "{source}");
    assert!(source.contains("local text = tostring(17)\n"), "{source}");
    assert!(source.contains("[1] = fn,") && source.contains("[2] = fn,") && source.matches("return 7").count() == 1, "{source}");
}

/// The code of `read` stands in the function that `nested` returns, which takes
/// the variable `selected` for it and so is a new one each time. With the call
/// there it takes `read` alone. Where Luau copies `read` again it still is new;
/// what is too large for that has to name the variable. Built with
/// `luau-compile --binary -O2 -g0`.
#[test]
fn a_function_keeps_the_variable_that_makes_it_new() {
    let small = include_bytes!("fixtures/new_function_with_a_call_put_back.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(small, 1, None, Default::default()).unwrap();
    assert!(source.contains("\treturn function()\n\t\treturn fn() -- inferred equivalent call\n"), "{source}");
    let large = include_bytes!("fixtures/new_function_with_a_large_copy.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(large, 1, None, Default::default()).unwrap();
    assert!(source.contains("\treturn function(p)\n\t\tlocal _ = v\n\t\treturn fn(p) -- inferred equivalent call\n"), "{source}");
}
