//! Functions that had more variables, one after the other, than Luau has room
//! for at once. Which of them stood in a block nothing tells; the output needs
//! blocks of its own, and each has to end where a statement does.
//!
//! Built with `luau-compile --binary -O2 -g2 --fflags=false`, `crowded_calls` and
//! `crowded_restored` with `-g0`, `crowded_loops`, `crowded_blocks`,
//! `crowded_registers`, `crowded_exactly`, `crowded_nested`, `crowded_leaving` and
//! `refused/crowded_beside` with `-O1 -g0`,
//! `crowded_together` with `-O1 -g1`, `crowded_constants` and
//! `refused/crowded_inner` with `-O0 -g0`.
//! `crowded_restored` went through `scripts/roblox_opcodes.py`.

fn decompile(bytecode: &[u8]) -> String {
    luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).expect("fixture decompiles")
}

/// How many blocks each function has.
fn blocks(source: &str) -> Vec<usize> {
    source.split("\nlocal function ").skip(1).map(|function| function.matches("\tdo\n").count()).collect()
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
    assert!(source.contains("\t\tif callback() then\n\t\t\tv = v2\n\t\tend\n"), "{source}");
    // What stands last in its loop ends with that.
    assert!(source.contains("\t\t)\n\tuntil result == 3\n"), "{source}");
    assert!(source.contains("\n\tlocal count = 0\n\tlocal result = callback()\n\n\trepeat\n\t\tcount += 1\n\n\t\tdo\n"), "{source}");
    assert_eq!(source.matches("do\n").count(), 5, "{source}");
}

/// `local a1, _, _, ..., a100 = f()` takes the room of 100 variables, two of which
/// are read. No blocks of one length are enough for the first function: it needs
/// two in a third. In the second the sum is over with a loop that never goes round,
/// and so with code that never runs.
#[test]
fn blocks_inside_of_blocks_and_behind_a_loop_that_never_goes_round() {
    let source = decompile(include_bytes!("fixtures/crowded_blocks.luaubc"));
    assert_eq!(source.matches("\n\t\tdo\n").count(), 2, "{source}");
    assert!(source.contains("\n\t\tend\n\n\t\tcallback(v, v2)\n\tend\n\n\tlocal v, "), "{source}");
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
    assert_eq!(blocks.matches("\n\tdo\n").count(), 2, "{source}");
    assert_eq!(loops.matches("\n\t\t\tdo\n").count(), 1, "{source}");
}

/// Every function has one kind of statement that takes all registers there are, or
/// all but a few, below one to three variables whose blocks ended. If one too many
/// is counted, the script is refused; if one too few, a block is missing without
/// which Luau is out of registers.
#[test]
fn registers_are_counted_as_luau_gives_them_out() {
    let source = decompile(include_bytes!("fixtures/crowded_exactly.luaubc"));
    let expected = [
        2, 1, 2, 1, 1, 1, 2, 2, 1, 1, 1, 1, 1, 2, 2, 1, 3, 2, 1, 1, 1, 3, 1, 1, 3, 1, 0, 0, 1, 2, 1, 1, 1, 3, 2, 3, 2,
        3, 0, 0, 0, 0,
    ];
    assert_eq!(blocks(&source), expected, "{source}");
}

/// `local a, b = c, d + 1` has the registers of both before it works out the first.
/// They were not counted, and Luau refused the output: out of registers.
#[test]
fn variables_declared_together_have_their_registers_first() {
    let source = decompile(include_bytes!("fixtures/crowded_together.luaubc"));
    assert_eq!(blocks(&format!("\n{source}")), [2, 0, 2, 0, 2, 0], "{source}");
    assert_eq!(source.matches("local item, sum = ").count(), 2, "{source}");
}

/// A `do` around the variable of the first question ended with that question for the
/// count, and with the whole `if` in the text: Luau refused it. No block is needed.
#[test]
fn what_an_if_that_only_leaves_asks_first_is_there_for_the_second() {
    let source = decompile(include_bytes!("fixtures/crowded_leaving.luaubc"));
    assert_eq!(blocks(&source), [0, 0], "{source}");
}

/// What has no room is refused. These came out as text that Luau refuses.
#[test]
fn what_takes_one_register_more_than_there_are_is_refused() {
    let bytecodes: [&[u8]; 2] =
        [include_bytes!("fixtures/refused/crowded_beside.luaubc"), include_bytes!("fixtures/refused/crowded_inner.luaubc")];
    for bytecode in bytecodes {
        let refused = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default());
        assert!(refused.is_err_and(|why| why.contains("more variables at once than Luau has room for")));
    }
}

/// `"a" and f() and p` is written without its constant, and counted like that.
#[test]
fn constants_that_decide_nothing_are_not_counted_either() {
    let source = decompile(include_bytes!("fixtures/crowded_constants.luaubc"));
    assert_eq!(blocks(&source), [0, 1], "{source}");
}

/// The constants a call passes on have registers when it is put back, and none in
/// the bytecode. In the last function `local v` stands above an `if` that takes
/// all other registers for its test.
#[test]
fn a_call_that_is_put_back_takes_registers_for_all_its_arguments() {
    let bytecode = include_bytes!("fixtures/crowded_restored.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 203, None, Default::default()).expect("fixture decompiles");
    assert_eq!(source.matches(" -- inferred equivalent call\n").count(), 2, "{source}");
    assert_eq!(blocks(&source), [0, 1, 1, 1], "{source}");
    assert!(source.contains("\n\tend\n\n\tlocal v\n\n\tif fn(\n"), "{source}");
}

/// The block needed in the first function is as short as the one around it. In the
/// second nothing but the long call follows it in the loop. In the third the
/// variables of two blocks have the same registers: each two were read as one, and
/// no block can end between them then.
#[test]
fn blocks_beside_and_inside_of_blocks() {
    let source = decompile(include_bytes!("fixtures/crowded_nested.luaubc"));
    assert_eq!(blocks(&source), [2, 1, 2], "{source}");
    let inner = "\n\t\tdo\n\t\t\tlocal result2 = fn(result)\n\t\t\tfn(result2, result2)\n\t\tend\n";
    assert!(source.contains(inner), "{source}");
}
