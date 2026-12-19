//! `return make(...)`, where `make` was inlined, hands the varargs on.
//!
//! The accompanying source was compiled with
//! `luau-compile --binary -O2 -g0 --fflags=false varargs_handed_on.luau`.

use luau_lifter::{Request, engine::Engine};

#[test]
fn a_call_takes_the_varargs_its_copy_declared() {
    let bytecode = include_bytes!("fixtures/varargs_handed_on.luaubc");
    for engine in [Engine::Adaptive, Engine::General] {
        let mut job = Request::new(bytecode, 1);
        job.settings.engine = engine;
        let source = job.execute().expect("fixture decompiles").source;
        assert_eq!(source.matches("(...) -- inferred equivalent call\n").count(), 2, "{engine:?}: {source}");
        // A local nothing declares prints with the name it has inside.
        assert!(!source.contains("UNNAMED"), "{engine:?}: {source}");
    }
}
