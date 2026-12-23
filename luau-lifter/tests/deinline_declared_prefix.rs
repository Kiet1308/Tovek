//! A copy of a function that starts with a statement and then chooses its result:
//! `local n = tonumber(value) if not n then return 4 end return math.clamp(...)`,
//! also where that result stands in the middle of an argument list.
//!
//! The accompanying source was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g1 --fflags=false deinline_declared_prefix.luau`.

const BYTECODE: &[u8] = include_bytes!("fixtures/deinline_declared_prefix.luaubc");

#[test]
fn declared_selects_after_a_prefix_rebuild_their_helper_call() {
    let source = luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("fixture decompiles");
    assert_eq!(source.matches("= clampDepthValue(").count(), 2, "{source}");
    assert!(source.contains(":SetAttribute(\"ChainDepthLimit\", clampDepthValue("), "{source}");
}
