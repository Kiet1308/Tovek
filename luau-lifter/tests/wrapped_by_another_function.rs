//! `local before = callback`, and another function that replaces `callback`
//! with one calling `before`: were the two one variable, it would call itself.
//!
//! The accompanying source was compiled with
//! `luau-compile --binary -O1 -g1 --fflags=false wrapped_by_another_function.luau`.

use luau_lifter::Request;

#[test]
fn a_copy_stays_apart_from_a_variable_another_function_replaces() {
    let bytecode = include_bytes!("fixtures/wrapped_by_another_function.luaubc");
    let source = Request::new(bytecode, 1).execute().expect("fixture decompiles").source;
    // The function a local is replaced by calls another local than that.
    assert!(source.contains("\t\tfn = function(...)\n\t\t\treturn fn2(...)\n"), "{source}");
    assert!(source.contains("\t\treturn v2\n") && source.contains("\t\tv = value\n"), "{source}");
}
