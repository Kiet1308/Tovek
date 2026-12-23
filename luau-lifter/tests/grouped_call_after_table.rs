//! `local t = ({})` before `(setmetatable)(t, ...)` would need a `;`: Luau
//! reads the second line as a call of the first. The name alone does as well.
//!
//! The accompanying source was compiled with
//! `luau-compile --binary -O0 -g0 --fflags=false grouped_call_after_table.luau`.

use luau_lifter::Request;

#[test]
fn a_statement_in_parentheses_is_no_call_of_the_one_before() {
    let bytecode = include_bytes!("fixtures/grouped_call_after_table_O0.luaubc");
    let source = Request::new(bytecode, 1).execute().expect("fixture decompiles").source;
    assert!(source.contains(" = ({})\nsetmetatable("), "{source}");
    assert!(source.contains("local METATABLE = table.freeze({ __index = "), "{source}");
}
