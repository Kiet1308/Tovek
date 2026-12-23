//! Code no jump reaches holds no values, and nothing asks it for one. See the source
//! of the fixture for how the bytecode was made.

#[test]
fn code_after_an_unconditional_return_is_no_panic() {
    let bytecode = include_bytes!("fixtures/unreachable_after_return.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default())
        .expect("a function with unreachable code decompiles");
    assert!(source.contains("local function targetAdded("), "{source}");
    assert!(source.contains(".enabled"), "{source}");
}
