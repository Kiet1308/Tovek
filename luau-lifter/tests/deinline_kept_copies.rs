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
    // The functions handed over are made in the caller, whichever copies share
    // one object.
    assert!(source.contains("\tv2[i] = bindk(h) -- inferred equivalent call\n\tv2[i + 2] = bindk(h) -- inferred equivalent call\n"), "{source}");
    assert!(source.contains("= bindk(function(): number -- inferred equivalent call\n\t\treturn 8\n"), "{source}");
    // A function capturing a loop's variable goes nowhere outside the loop.
    assert!(!source.contains("\nlocal function fn"), "{source}");
    assert!(source.contains("\"shadow:\" .. i"), "{source}");
}
