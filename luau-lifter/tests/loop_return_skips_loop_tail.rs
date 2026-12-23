//! A `return` in a `while` of a copied function jumps past the code behind the loop,
//! which the other ways out of it run. That code has tests of its own, so it stands
//! once, under a flag that the `return` sets.
//!
//! The accompanying source was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g1 --fflags=false loop_return_skips_loop_tail.luau`.

const BYTECODE: &[u8] = include_bytes!("fixtures/loop_return_skips_loop_tail.luaubc");

#[test]
fn loop_return_past_a_branching_tail_structures_under_a_flag() {
    // As calls the copies need no flag.
    let options = luau_lifter::DecompileOptions { no_deinline: true, ..Default::default() };
    let source = luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, options)
        .expect("fixture decompiles");
    assert!(!source.contains("goto"), "{source}");
    assert!(source.contains("\t\tfound = true\n\t\t\t\tbreak\n"), "{source}");
    assert!(source.contains("\t\tif not found and i > 2 then print(\"big\") end\n"), "{source}");
}
