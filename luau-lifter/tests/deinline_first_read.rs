//! An argument that runs code stands in the call again when the function reads the
//! parameter once and before anything else: Luau computes it right before the copy,
//! so the order stays. Of two functions that do the same (one calls the other) the
//! one that needs no such argument is called.
//!
//! The accompanying source was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g1 --fflags=false deinline_first_read.luau`.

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
fn a_trace_has_every_function_once_and_every_call_that_came_back() {
    let (source, trace, report) = crate::reports::traced(luau_lifter::Request::new(BYTECODE, 1));
    let calls = source.matches("-- inferred equivalent call").count();
    assert_eq!(trace["call_reconstruction"]["events"].as_array().unwrap().len(), calls);
    assert!(report.calls.by_lines && report.calls.total() == calls, "{report:?}");
}
