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
    assert_eq!(
        recover(bytes, false, false)
            .matches("{ y = 4, x = -3 }")
            .count(),
        2
    );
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
fn overlapping_debug_ranges_explain_the_inlined_parameters_only() {
    let bytes = include_bytes!("fixtures/inlined_single_line.luaubc");
    let output = recover(bytes, false, true);
    assert!(
        output.contains("return selectOr(value, enabled)"),
        "{output}"
    );
    assert_eq!(
        output.matches("inferred equivalent call").count(),
        1,
        "{output}"
    );
    assert_eq!(output, recover(bytes, true, true));
}
