//! Functions that had more variables, one after the other, than Luau has room
//! for at once. Which of them stood in a block nothing tells; the output needs
//! blocks of its own, and each has to end where a statement does.
//!
//! Built with `luau-compile --binary -O2 -g2 --fflags=false`, `crowded_calls`
//! with `-g0`, `crowded_loops`, `crowded_blocks` and `crowded_registers` with
//! `-O1 -g0`.

fn decompile(bytecode: &[u8]) -> String {
    luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).expect("fixture decompiles")
}

/// The block ended at the test inside the chosen argument, above the rest of
/// the statement; what was left was a function without any expression in it.
#[test]
fn a_block_ends_behind_the_statement_whose_argument_is_chosen() {
    let source = decompile(include_bytes!("fixtures/crowded_choice.luaubc"));
    let block = "\t\tcell = object:set(if not flip then 3 else a):get(cell > 1 and held or -held)\n\tend\n";
    assert!(source.contains(block), "{source}");
}

/// A block began in the statement in front of a rest that a flag skips and
/// ended behind it: the script was refused.
#[test]
fn a_block_holds_a_rest_that_is_skipped_as_a_whole() {
    decompile(include_bytes!("fixtures/crowded_rest.luaubc"));
}

/// 120 variables and a call of 100 arguments leave no room for the 60 above
/// them. One number for the whole function said they did, and Luau refused the
/// output: out of registers.
#[test]
fn a_long_call_counts_where_it_stands() {
    let source = decompile(include_bytes!("fixtures/crowded_arguments.luaubc"));
    assert!(source.contains("\tdo\n\t\tlocal q0 = f(0)\n"), "{source}");
    assert!(source.contains("\tdo\n\t\tlocal p0 = f(0)\n"), "{source}");
}

/// With more than 128 registers taken Luau copies nothing. Calls left there
/// were taken for a script in which it never does, and no call was put back.
#[test]
fn calls_left_for_want_of_registers_say_nothing() {
    let source = decompile(include_bytes!("fixtures/crowded_calls.luaubc"));
    assert!(source.contains("\tlist[i] = fn(text) -- inferred equivalent call\n"), "{source}");
}

/// The last block in a `repeat` ends in the bytecode's block that begins the
/// condition too, and `count` is needed until the loop is over, not only in its
/// first statement. Both functions came out with one variable for many.
#[test]
fn blocks_in_and_around_loops_without_a_header() {
    let source = decompile(include_bytes!("fixtures/crowded_loops.luaubc"));
    assert!(source.contains("\t\t\tif callback() then\n\t\t\t\tv = v2\n\t\t\tend\n"), "{source}");
    assert!(source.contains("\t\t\t)\n\t\tend\n\tuntil result == 3\n"), "{source}");
    assert!(source.contains("\n\tlocal count = 0\n\tlocal result = callback()\n\n\trepeat\n\t\tcount += 1\n\n\t\tdo\n"), "{source}");
    assert_eq!(source.matches("do\n").count(), 6, "{source}");
}

/// `local a1, _, _, ..., a100 = f()` takes the room of 100 variables, two of which
/// are read. No blocks of one length are enough for the first function: it needs
/// two in a third. In the second the sum is over with a loop that never goes round,
/// and so with code that never runs.
#[test]
fn blocks_inside_of_blocks_and_behind_a_loop_that_never_goes_round() {
    let source = decompile(include_bytes!("fixtures/crowded_blocks.luaubc"));
    assert_eq!(source.matches("\n\t\tdo\n").count(), 2, "{source}");
    assert!(source.contains("\n\t\tend\n\n\t\tcallback(v, v2)\n\tend\n\n\tdo\n"), "{source}");
    let (above, below) = source.split_once("\n\tdo\n\t\tlocal v = 0\n\t\tfor i = 1, callback() do\n").expect("a block for the sum");
    assert!(above.ends_with("local function fn2(callback)"), "{source}");
    assert!(below.contains("\n\t\t\treturn\n\t\tend\n\tend\n\n\tdo\n"), "{source}");
}

/// 150 parameters and calls of about 100 arguments. The first block begins with
/// the function, and it was thought to be over with the parameters; the room a
/// `for x in` has for a second variable was not counted. Luau refused the output:
/// out of registers.
#[test]
fn registers_beside_the_parameters_and_in_loops() {
    let source = decompile(include_bytes!("fixtures/crowded_registers.luaubc"));
    let (blocks, loops) = source.split_once("\nend\n\nlocal function ").expect("two functions");
    assert!(blocks.matches("\n\tdo\n").count() >= 2, "{source}");
    assert_eq!(loops.matches("\n\t\t\tdo\n").count(), 2, "{source}");
}
