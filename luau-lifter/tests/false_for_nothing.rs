//! `p and p.x == q or false` is false for a missing `p`, not nil.
//!
//! The accompanying source was compiled with
//! `luau-compile --binary -O2 -g1 --fflags=false false_for_nothing.luau`.

use luau_lifter::{Request, engine::Engine};

#[test]
fn a_missing_value_gives_false() {
    let bytecode = include_bytes!("fixtures/false_for_nothing.luaubc");
    for engine in [Engine::Adaptive, Engine::General] {
        let mut job = Request::new(bytecode, 1);
        job.settings.engine = engine;
        let source = job.execute().expect("fixture decompiles").source;
        assert!(source.contains("return p and p.x == p2 or false\n"), "{engine:?}: {source}");
        assert!(source.contains("return vector and (vector.x == p or vector.y == p) or false\n"), "{engine:?}: {source}");
        // The comparison gives the boolean itself.
        assert!(source.contains("return p or p2 == 1\n"), "{engine:?}: {source}");
    }
}
