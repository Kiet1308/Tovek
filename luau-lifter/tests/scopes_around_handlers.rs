//! A function with more locals than Luau allows gets `do ... end` around some
//! of them, never around one that a later function still calls.
//!
//! The accompanying source was compiled with
//! `luau-compile --binary -O2 -g0 --fflags=false scopes_around_handlers.luau`.

#[test]
fn a_function_that_handlers_call_stays_in_their_scope() {
    let bytecode = include_bytes!("fixtures/scopes_around_handlers.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default())
        .expect("fixture decompiles");
    assert!(source.contains("do\n\tlocal "), "nothing got a scope: {source}");
    // The function and both handlers are in one, a level below the rest.
    assert!(source.contains("\n\tlocal function fn() -- 3 equivalent calls inferred from this helper\n"), "{source}");
    assert!(source.contains("\n\tb.Touched:Connect(function()\n\t\tfn() "), "{source}");
}
