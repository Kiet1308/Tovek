//! `return make(...)`, where `make` was inlined, hands the varargs on.
//!
//! The accompanying source was compiled with
//! `luau-compile --binary -O2 -g0 --fflags=false varargs_handed_on.luau`.

use luau_lifter::Request;

#[test]
fn a_call_takes_the_varargs_its_copy_declared() {
    let bytecode = include_bytes!("fixtures/varargs_handed_on.luaubc");
    let source = Request::new(bytecode, 1).execute().expect("fixture decompiles").source;
    assert_eq!(source.matches("(...) -- inferred equivalent call\n").count(), 2, "{source}");
    // A local nothing declares prints with the name it has inside.
    assert!(!source.contains("UNNAMED"), "{source}");
}
