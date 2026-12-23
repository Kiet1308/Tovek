//! A function with little code of its own is known by the variables around it that it
//! uses. Where several fit the same code, the one that covers most of it is called.
//!
//! The accompanying source was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g1 --fflags=false deinline_outer_anchor.luau`.

const BYTECODE: &[u8] = include_bytes!("fixtures/deinline_outer_anchor.luaubc");

#[test]
fn outer_locals_anchor_helpers_and_the_longest_match_wins() {
    let source = luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("fixture decompiles");
    assert!(source.contains("emit(instance.Smoke)"), "{source}");
    assert!(source.contains(":FindFirstChild(\"Beams\"))"), "{source}");
    assert!(source.contains("purchase(nil)"), "{source}");
}
