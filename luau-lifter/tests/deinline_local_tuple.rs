//! Copies of functions that return their own locals, several at once: the locals of
//! the caller have taken their place. A returned variable that a closure shares is
//! only what it held then, and a function that just makes a closure is known by the
//! closure it makes.
//!
//! The accompanying source was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g1 --fflags=false deinline_local_tuple.luau`.

const BYTECODE: &[u8] = include_bytes!("fixtures/deinline_local_tuple.luaubc");

#[test]
fn helpers_returning_their_locals_rebuild() {
    let source = luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("fixture decompiles");
    assert!(source.contains(" = makeTrack(CurrentCamera) -- inferred equivalent call\n"), "{source}");
    assert!(source.contains(" = makeTrack(instance) -- inferred equivalent call\n"), "{source}");
    assert!(source.contains(" = makeTrack(instance2) -- inferred equivalent call\n"), "{source}");
    assert!(source.contains("local bump, count = counter()"), "{source}");
    assert!(source.contains("local frameClock = FrameClock()"), "{source}");
    assert!(source.contains(" = toNames(instance2:GetChildren()) -- inferred equivalent call\n\tprint(names, "), "{source}");
}
