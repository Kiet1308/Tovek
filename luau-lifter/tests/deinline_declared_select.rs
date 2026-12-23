//! A copy of a function whose two returns became one value, `c and K or B`, also
//! with a constant that the caller has under a name of its own.
//!
//! The accompanying source was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g1 --fflags=false deinline_declared_select.luau`.

const BYTECODE: &[u8] = include_bytes!("fixtures/deinline_declared_select.luaubc");

#[test]
fn declared_selects_rebuild_their_helper_call() {
    let source = luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("fixture decompiles");
    assert_eq!(source.matches("= horizontal(").count(), 3, "{source}");
    assert!(!source.contains("and \"flat\" or"), "{source}");
}
