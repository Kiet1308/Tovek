//! Copies of functions that may fall off their end, where the result is nil, and of
//! functions that return what a call gives, which a copy cuts to one value.
//!
//! The accompanying source was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g1 --fflags=false deinline_fall_off.luau`.

const BYTECODE: &[u8] = include_bytes!("fixtures/deinline_fall_off.luaubc");

#[test]
fn falling_off_and_call_returning_helpers_rebuild() {
    let source = luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("fixture decompiles");
    assert!(source.contains("= getEquippedAsset()"), "{source}");
    assert!(source.contains("if not verify("), "{source}");
    assert!(source.contains("= getAsset("), "{source}");
}
