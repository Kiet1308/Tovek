//! Compiled with luau-compile --binary --fflags=false -O1 -g1.

use luau_lifter::{ControlFlowOutputPolicy, DecompileOptions, EngineOptions, Libraries, Request};

fn source(libraries: Libraries, control_flow_policy: ControlFlowOutputPolicy) -> String {
    let base = DecompileOptions {
        control_flow_policy,
        ..Default::default()
    };
    let settings = EngineOptions::from(base).with_libraries(libraries);
    let mut job = Request::new(include_bytes!("fixtures/builtin_profiles.luaubc"), 1);
    job.settings = EngineOptions::from_flag_bits(settings.bits()).unwrap();
    job.execute().unwrap().source
}

#[test]
fn library_replacement_and_control_flow_are_independent() {
    for control in [
        ControlFlowOutputPolicy::StrictNoSyntheticControl,
        ControlFlowOutputPolicy::AllowCertifiedDispatcher,
    ] {
        let portable = source(Libraries::Replaceable, control);
        let standard = source(Libraries::Standard, control);
        let compatibility = source(Libraries::Compatibility, control);
        assert!(portable.contains("return (math.abs("), "{portable}");
        assert!(portable.contains("((math.max("), "{portable}");
        assert!(standard.contains("return math.abs("), "{standard}");
        assert!(!standard.contains("((math.max("), "{standard}");
        // Nobody replaces the libraries unless the request says so.
        assert_eq!(compatibility, standard);
        for text in [portable, standard, compatibility] {
            assert!(text.contains("return (math.modf("), "{text}");
        }
    }
}

/// A call through a builtin and the call it falls back to are one.
#[test]
fn a_builtin_and_its_fallback_are_one_call() {
    let (source, _, report) =
        crate::reports::traced(Request::new(include_bytes!("fixtures/builtin_profiles.luaubc"), 1));
    assert_eq!(report.functions.len(), 4);
    for call in ["math.abs(", "math.modf(", "math.max("] {
        assert_eq!(source.matches(call).count(), 1, "{source}");
    }
}
