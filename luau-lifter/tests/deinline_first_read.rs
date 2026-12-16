//! An argument that runs code still rebuilds its helper call when the body
//! reads the parameter first.
//!
//! The accompanying source was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g1 --fflags=false deinline_first_read.luau`.
//! Luau evaluates such an argument into the parameter's register right before
//! the inlined body, so `helper(arg)` keeps the original order whenever the
//! parameter is read once, as the body's first observable step (Roblox
//! `CameraUtils` `toSCurveSpace(math.abs(axis))`, `ClickToMoveDisplay`
//! `getTrailDotScale(distance, TrailDotSize)` with a reassigned upvalue). A
//! helper whose body is another's, inlined (`shiftHue` over `warp`), still
//! wins its sites: stable arguments outrank a reordered one.

const BYTECODE: &[u8] = include_bytes!("fixtures/deinline_first_read.luaubc");

#[test]
fn a_first_read_argument_rebuilds_its_call() {
    let source = luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("fixture decompiles");
    assert!(source.contains("= toCurveSpace(math.abs("), "{source}");
    assert_eq!(source.matches("= shiftHue(").count(), 1, "{source}");
    assert_eq!(source.matches("= warp(").count(), 1, "{source}");
    assert_eq!(source.matches("= trailScale(").count(), 1, "{source}");
}

#[test]
fn helper_trace_uses_exactly_the_body_published_for_each_occurrence() {
    use luau_lifter::{DecompileOptions, EngineOptions, Request, engine::Engine};
    use std::collections::BTreeSet;
    for engine in [Engine::Adaptive, Engine::General] {
        let mut job = Request::new(BYTECODE, 1);
        job.settings.engine = engine;
        let plain = job.execute().unwrap();
        job.analysis = true;
        job.settings = EngineOptions::from(DecompileOptions {
            emit_binding_provenance: true,
            ..Default::default()
        });
        job.settings.engine = engine;
        let artifact = job.execute().unwrap();
        assert_eq!(plain.source, artifact.source);
        let metadata = artifact.upvalue_analysis.unwrap();
        let trace = metadata.binding_provenance.unwrap();
        let functions = trace["functions"].as_array().unwrap();
        let identities = functions.iter().map(|f| f["function_id"].as_str().unwrap()).collect::<BTreeSet<_>>();
        assert_eq!(identities.len(), functions.len());
        assert_eq!(identities.len(), metadata.functions.len());
        assert_eq!(trace["summary"]["unlocated_final_bindings"], 0);
        assert_eq!(trace["summary"]["incomplete_lineages"], 0);
        for binding in trace["final_bindings"].as_array().unwrap() {
            assert!(!binding["lineage"].as_array().unwrap().is_empty(), "{binding}");
        }
    }
}
