//! Multiline input built with -O2 -g1 and single-line input with -O2 -g2,
//! both with --fflags=false. Each has a hand-written negative control.

use luau_lifter::{DecompileOptions, EngineOptions, Request};

#[test]
fn record_keys_determine_argument_order_and_a_written_twin_stays_a_table() {
    let bytes = include_bytes!("fixtures/inlined_record.luaubc");
    let source = recover(bytes, false, true);
    assert!(source.contains("makePoint(1, 2)"), "{source}");
    assert!(source.contains("makePoint(-3, 4)"), "{source}");
    assert_eq!(source.matches("{ y = 4, x = -3 }").count(), 1, "{source}");
    assert_eq!(source, recover(bytes, true, true));
    assert_eq!(recover(bytes, false, false).matches("x = -3").count(), 2);
}

fn recover(bytes: &[u8], trace: bool, enabled: bool) -> String {
    let mut job = Request::new(bytes, 1);
    job.analysis = trace;
    job.settings = EngineOptions::from(DecompileOptions {
        emit_binding_provenance: trace,
        no_deinline: !enabled,
        ..Default::default()
    });
    job.execute().unwrap().source
}

#[test]
fn fixed_pack_hole_and_permuted_arguments_survive_projection() {
    let bytes = include_bytes!("fixtures/inlined_tuple.luaubc");
    let output = recover(bytes, false, true);
    assert!(output.contains("return project(p3, p, p2)"), "{output}");
    assert_eq!(
        output.matches("inferred equivalent call").count(),
        1,
        "{output}"
    );
    assert!(output.contains("return p2, nil, p3, p"), "{output}");
    assert_eq!(output, recover(bytes, true, true));
    assert!(!recover(bytes, false, false).contains("inferred equivalent call"));
}

#[test]
fn a_choice_on_the_only_line_of_a_chunk_may_be_anybodys() {
    let bytes = include_bytes!("fixtures/inlined_single_line.luaubc");
    let output = recover(bytes, false, true);
    // One line tells nothing, and the helper has no name, text or variable of
    // its own: `choose` holds a copy of it, `manual` was written like that.
    assert!(!output.contains("inferred equivalent call"), "{output}");
    assert!(output.contains("local result = if enabled then value else 13\n\treturn result\n"), "{output}");
    assert!(output.contains("local function manual(enabled, value)\n"), "{output}");
    assert_eq!(output, recover(bytes, true, true));
}

#[test]
fn project_method_return_and_keep_an_eager_callback() {
    let bytes = include_bytes!("fixtures/inlined_results.luaubc");
    let source = recover(bytes, false, true);
    for text in [
        "return (send(object, p))",
        "return choose(p, callback(p2))",
        "return optional(p)",
    ] {
        assert!(source.contains(text), "{source}");
    }
    assert_eq!(source.matches("callback(p2)").count(), 1);
    assert_eq!(source, recover(bytes, true, true));
}

#[test]
fn two_disjoint_projections_restore_both_calls_in_order() {
    let bytes = include_bytes!("fixtures/inlined_pairs.luaubc");
    let source = recover(bytes, false, true);
    assert!(source.contains("= swap(p, p2)"), "{source}");
    assert!(source.contains("swap(p3, p4)"), "{source}");
    assert!(source.contains("return p2, p, p4, p3"), "{source}");
    assert_eq!(
        source.matches("inferred equivalent call").count(),
        2,
        "{source}"
    );
    assert_eq!(source, recover(bytes, true, true));
}

#[test]
fn early_return_and_guarded_assignment_restore_the_same_helper() {
    for (bytes, name) in [
        (
            include_bytes!("fixtures/guarded_capture.luaubc").as_slice(),
            "prepare(",
        ),
        (
            include_bytes!("fixtures/guarded_short_circuit.luaubc").as_slice(),
            "lookup(",
        ),
    ] {
        let source = recover(bytes, false, true);
        assert_eq!(source.matches(name).count(), 2, "{source}");
        assert_eq!(source, recover(bytes, true, true));
        assert_eq!(source.matches("inferred equivalent call").count(), 1);
        let mut request = Request::new(bytes, 1);
        request.settings.frames = luau_lifter::engine::CallFrames::Preserve;
        assert!(
            !request
                .execute()
                .unwrap()
                .source
                .contains("inferred equivalent call")
        );
    }
}

#[test]
fn specialization_of_a_recursive_capture_needs_standard_type() {
    let bytes = include_bytes!("fixtures/inlined_recursive_capture.luaubc");
    let mut job = Request::new(bytes, 1);
    job.settings = job
        .settings
        .with_libraries(luau_lifter::Libraries::Replaceable);
    let portable = job.execute().unwrap().source;
    assert_eq!(
        portable.matches("local function visit(").count(),
        2,
        "{portable}"
    );
    job.settings = job
        .settings
        .with_libraries(luau_lifter::Libraries::Standard);
    let standard = job.execute().unwrap().source;
    assert_eq!(
        standard.matches("local function visit(").count(),
        1,
        "{standard}"
    );
    assert!(standard.contains("return collect("), "{standard}");
}

#[test]
fn indirect_stack_observation_is_an_explicit_tradeoff() {
    use luau_lifter::engine::CallFrames;
    let method = include_bytes!("fixtures/indirect_debug_reader.luaubc").as_slice();
    // luau-compile --binary -O2 -g1 --fflags=false frames_counted_by_a_callback.luau
    let callback = include_bytes!("fixtures/frames_counted_by_a_callback.luaubc").as_slice();
    for (bytes, frames, calls) in [
        // `lookup` calls a method, and no function here is stored by its name.
        (method, CallFrames::Conservative, 1),
        (method, CallFrames::Preserve, 0),
        (method, CallFrames::Relaxed, 1),
        // The callback may be the function that counts frames.
        (callback, CallFrames::Conservative, 0),
        (callback, CallFrames::Preserve, 0),
        (callback, CallFrames::Relaxed, 2),
    ] {
        let mut job = Request::new(bytes, 1);
        job.settings.frames = frames;
        let source = job.execute().unwrap().source;
        assert_eq!(source.contains("-- inferred equivalent call"), calls != 0, "{source}");
        let counted = source.matches("inferred from this helper").count();
        assert_eq!(counted, usize::from(calls != 0), "{source}");
        assert!(calls == 0 || source.contains(&format!("-- {calls} equivalent call")), "{source}");
        assert!(source.contains("debug.info(3, "), "{source}");
    }
}

/// `string.gsub` calls the function it is given, and nothing if that is a text.
#[test]
fn the_library_runs_no_function_that_counts_frames() {
    // luau-compile --binary -O2 -g1 frames_counted_beside_the_library.luau
    let source = Request::new(include_bytes!("fixtures/frames_counted_beside_the_library.luaubc"), 1).execute().unwrap().source;
    assert!(source.contains("last(") && source.matches("inferred equivalent call").count() == 1, "{source}");
    assert!(source.contains("local function last(text: string) -- 1 equivalent call inferred"), "{source}");
}
