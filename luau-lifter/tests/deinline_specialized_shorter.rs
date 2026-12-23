//! A copy that lost a branch to a constant argument, at its start or later, is
//! shorter than the function and still a copy of it.
//!
//! The accompanying source was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g1 --fflags=false deinline_specialized_shorter.luau`.

const BYTECODE: &[u8] = include_bytes!("fixtures/deinline_specialized_shorter.luaubc");

#[test]
fn a_copy_shortened_by_a_constant_argument_rebuilds() {
    let source = luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("fixture decompiles");
    assert!(source.contains("helper(false)"), "{source}");
    assert!(source.contains("helper(true)"), "{source}");
    assert!(source.contains("leading(false)"), "{source}");
    assert!(source.contains("leading(true)"), "{source}");
}
