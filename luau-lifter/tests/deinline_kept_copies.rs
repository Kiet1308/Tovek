//! Copies that stay code: what a call would share, hold or reach is not the
//! copy's.
//!
//! The accompanying source was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g1 deinline_kept_copies.luau`.

const BYTECODE: &[u8] = include_bytes!("fixtures/deinline_kept_copies.luaubc");

#[test]
fn copies_a_call_does_not_stand_for_stay() {
    let source = luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("the open constructor is no argument");
    // Only some of the literal's copies match: no call of it.
    assert!(!source.contains("= bindk("), "{source}");
    // A function capturing a loop's variable goes nowhere outside the loop.
    assert!(!source.contains("\nlocal function fn"), "{source}");
    assert!(source.contains("\"shadow:\" .. i"), "{source}");
}
