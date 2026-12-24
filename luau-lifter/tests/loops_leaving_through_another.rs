//! Loops that leave through the code of another loop.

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
    // The loop inside ends at its test, and the one around it right behind.
    assert!(source.contains("\t\t\t\tuntil not D\n\n\t\t\t\tbreak\n"), "{source}");
    assert_eq!(source.matches("break").count(), 2, "{source}");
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

/// The same loops over globals alone: no local passes through the header of the
/// `repeat`, which stays a block of its own all the same.
#[test]
fn a_repeat_and_a_while_that_change_no_local() {
    let source = decompile(include_bytes!("fixtures/repeat_around_while_globals_O0.luaubc"));
    assert!(source.contains("repeat\n\twhile true do"), "{source}");
}

/// The fuzzer's own mutant of the ppm arithmetic coder, at -O0 -g2.
#[test]
fn the_ppm_mutant_decompiles() {
    decompile(include_bytes!("fixtures/one_pass_around_while_O0g2.luaubc"));
}

/// The variable of a `for` joined one outside its body: no `for` declares that.
/// Compiled with `luau-compile --binary -O2`, at -g0 and -g1.
#[test]
fn a_loop_variable_that_goes_out() {
    for bytecode in [&include_bytes!("fixtures/loop_variable_taken_out_g0.luaubc")[..], include_bytes!("fixtures/loop_variable_taken_out_g1.luaubc")] {
        let source = decompile(bytecode);
        assert!(source.contains("print(\"each\", "), "{source}");
        assert!(!source.contains("controlFlowState"), "{source}");
    }
}

/// Three loops that start at one instruction. Compiled with
/// `luau-compile --binary -O0 -g0`.
#[test]
fn two_repeats_and_a_while_on_one_instruction() {
    let source = decompile(include_bytes!("fixtures/three_loops_on_one_instruction_O0.luaubc"));
    for end in ["until not E", "until not D"] {
        assert!(source.contains(end), "{source}");
    }
}

/// The `return` in a loop gives the same as the ones around it. A test above the
/// loop was taken to jump to it, into the loop: refused, "a loop that ends in
/// another statement". Compiled with `luau-compile --binary -O1 -g1`.
#[test]
fn a_test_above_a_loop_does_not_jump_to_the_return_in_it() {
    let source = decompile(include_bytes!("fixtures/loop_above_a_return.luaubc"));
    assert!(source.contains("\t\t\tv:use()\n\t\t\treturn\n\t\tend\n\telseif "), "{source}");
    assert!(source.contains("\t\t\titem:drop()\n\t\t\treturn\n\t\tend\n\tend\nend\n"), "{source}");
}

/// The choice that `until` reads is one store. As statements, one of them was
/// skipped by a `continue`: refused, "a statement in the condition of a loop".
/// Compiled with `luau-compile --binary -O1 -g0`.
#[test]
fn nothing_skips_the_store_that_until_reads() {
    let source = decompile(include_bytes!("fixtures/until_reads_what_is_chosen_above.luaubc"));
    assert!(!source.contains("continue"), "{source}");
    assert!(source.contains(" or object2.last\n\tuntil object2.closed or object == p\n"), "{source}");
}

/// `returned_from_two_loops`: behind the loops a `return` gives the same register,
/// but not the variable of the outer one.
#[test]
fn a_return_of_an_outer_variable_leaves_both_loops() {
    let bytecode = include_bytes!("fixtures/returned_from_two_loops.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    assert!(source.contains("\tfor i = 0, 1 do\n\t\tfor _ in items do\n\t\t\tcallback()\n\t\t\treturn i\n\t\tend\n\tend\n"), "{source}");
    assert!(source.ends_with("\treturn true\nend"), "{source}");
}

/// `loop_left_by_its_else`: the `break` of the `else` is the test of the loop, and
/// nothing is left of it that a flag would have to skip.
#[test]
fn a_break_that_the_test_says_is_nowhere_else() {
    let source = decompile(include_bytes!("fixtures/loop_left_by_its_else.luaubc"));
    assert!(source.ends_with("\twhile p <= 0 do\n\t\tcallback(p)\n\t\tp = 1\n\tend\nend"), "{source}");
}
