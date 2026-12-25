//! 220 times `do local a = f(i); t[i] = g(i) + a end`, with one name (`same_name`) or
//! a name for each block (`distinct_names`). A function may have 200 locals: the
//! blocks stay, and each local in its own.
//!
//! The accompanying sources were compiled with Luau c2ec0d4:
//! `luau-compile --binary -O1 -g2 --fflags=false locals_over_limit_*.luau`.

const SAME_NAME: &[u8] = include_bytes!("fixtures/locals_over_limit_same_name.luaubc");
const DISTINCT_NAMES: &[u8] = include_bytes!("fixtures/locals_over_limit_distinct_names.luaubc");

fn decompile(bytecode: &[u8]) -> String {
    luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default())
        .expect("fixture decompiles")
}

/// The top-level declarations: those of the `do` blocks are scoped.
fn top_level_declarations(source: &str) -> usize {
    source.lines().filter(|line| line.starts_with("local ")).count()
}

#[test]
fn locals_of_one_name_keep_that_name_in_do_blocks() {
    let source = decompile(SAME_NAME);
    assert!(top_level_declarations(&source) < 200, "{source}");
    assert!(source.contains("\ndo\n\tlocal a = f(1)\n\tt[1] = g(1) + a\nend\n"), "{source}");
    // Nothing takes room behind the last one: it ends with the script.
    assert!(source.contains("\ndo\n\tlocal a = f(218)\n\tt[218] = g(218) + a\nend\nlocal a = f(219)\n"), "{source}");
}

#[test]
fn locals_of_many_names_keep_their_names_in_do_blocks() {
    let source = decompile(DISTINCT_NAMES);
    assert!(top_level_declarations(&source) < 200, "{source}");
    assert!(source.contains("\ndo\n\tlocal item1 = f(1)\n\tt[1] = g(1) + item1\nend\n"), "{source}");
}

/// `local kept, short = make()` with two blocks of 120 locals below: no block can
/// begin at the second name of a statement and leave the first outside.
#[test]
fn a_block_takes_all_a_statement_declares() {
    let source = decompile(include_bytes!("fixtures/results_above_many_locals.luaubc"));
    assert!(source.contains("local v, v2 = make()\nprint(v2)\n\ndo\n\tlocal result = make()\n"), "{source}");
    assert_eq!(source.matches("do\n").count(), 1, "{source}");
    assert!(source.ends_with("\n)\nprint(v)"), "{source}");
}

#[test]
fn retry_analysis_is_deterministic_and_does_not_leak_between_calls() {
    let options = luau_lifter::DecompileOptions {
        emit_binding_provenance: true,
        ..Default::default()
    };
    for bytecode in [SAME_NAME, DISTINCT_NAMES] {
        let first = luau_lifter::try_decompile_bytecode_artifact_with_options(
            bytecode, 1, None, options,
        ).expect("retry with provenance succeeds");
        assert!(first.upvalue_analysis.is_some());
        let plain = decompile(bytecode);
        let second = luau_lifter::try_decompile_bytecode_artifact_with_options(
            bytecode, 1, None, options,
        ).expect("later retry with provenance succeeds");
        assert_eq!(first.source, plain);
        assert_eq!(first.source, second.source);
        assert_eq!(
            serde_json::to_value(first.upvalue_analysis).unwrap(),
            serde_json::to_value(second.upvalue_analysis).unwrap(),
        );
    }
}

/// Roblox's compiler gives the register of a variable away once nothing reads
/// it any more, so a register that is used again is another variable. Here that
/// makes 20 more names than Luau has room for, and none of them can be put in a
/// block: what comes out of each module is there to the end. Then a register is
/// one variable, and all else reads as ever. It was a function in the plain
/// style, `do local load = load; module = load(2) end`.
///
/// `more_variables_than_room.luau`, `-O1 -g0`, then `scripts/roblox_opcodes.py`.
#[test]
fn a_register_is_one_variable_where_there_is_room_for_no_more() {
    let bytecode = include_bytes!("fixtures/more_variables_than_room.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 203, None, Default::default())
        .expect("fixture decompiles");
    assert_eq!(top_level_declarations(&source), 191, "{source}");
    assert!(source.contains("local loaded = load(2)\nlocal field0 = loaded.field0\n"), "{source}");
    assert!(source.contains("\nloaded = load(3)\nlocal "), "{source}");
    assert!(!source.contains("do\n"), "{source}");
}

/// "more variables at once than Luau has room for": a function that a call put
/// back names could be called by every closure made behind it, so all of them
/// lived to the end of the script. Those that are called only where they are
/// made last until then.
///
/// `functions_called_in_their_blocks.luau`, `-O2 -g0`.
#[test]
fn a_function_called_where_it_is_made_goes_with_its_block() {
    let source = decompile(include_bytes!("fixtures/functions_called_in_their_blocks.luaubc"));
    assert!(top_level_declarations(&source) < 200, "{source}");
    assert_eq!(source.matches(" -- inferred equivalent call").count(), 210, "{source}");
    assert!(source.contains("\tfn(fn2)\n\tfn(fn2(v, 208)) -- inferred equivalent call\nend\n"), "{source}");
}

/// Two variables one after the other had one register, below a call of 62
/// arguments and beside 191 parameters. Both in scope to the end would need one
/// register more than Luau has. Built with `-O1 -g2`.
#[test]
fn variables_leave_room_for_the_registers_of_a_call() {
    let source = decompile(include_bytes!("fixtures/registers_over_limit.luaubc"));
    assert!(source.contains("\tdo\n\t\tlocal x = t[1]\n"), "{source}");
}
