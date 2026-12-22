//! `local t = ({})` before `(setmetatable)(t, ...)` would need a `;`: Luau
//! reads the second line as a call of the first. The name alone does as well.
//!
//! The accompanying source was compiled with
//! `luau-compile --binary -O0 -g0 --fflags=false grouped_call_after_table.luau`.

use luau_lifter::{Request, engine::Engine};

#[test]
fn a_statement_in_parentheses_is_no_call_of_the_one_before() {
    let bytecode = include_bytes!("fixtures/grouped_call_after_table_O0.luaubc");
    for engine in [Engine::Adaptive, Engine::General] {
        let mut job = Request::new(bytecode, 1);
        job.settings.engine = engine;
        let source = job.execute().expect("fixture decompiles").source;
        assert!(source.contains(" = ({})\nsetmetatable("), "{engine:?}: {source}");
        assert!(source.contains("local METATABLE = table.freeze({ __index = "), "{engine:?}: {source}");
    }
}
