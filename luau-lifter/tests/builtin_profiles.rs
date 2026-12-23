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
        // Copied to where a constant is passed, Luau would work the call out by
        // itself, whoever replaced the function.
        assert!(portable.contains("return ((math.abs)("), "{portable}");
        assert!(portable.contains("(((math.max)("), "{portable}");
        assert!(standard.contains("return math.abs("), "{standard}");
        assert!(!standard.contains("((math.max("), "{standard}");
        // Nobody replaces the libraries unless the request says so.
        assert_eq!(compatibility, standard);
        assert!(portable.contains("return ((math.modf)("), "{portable}");
        for text in [standard, compatibility] {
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

/// `local abs = (math.abs)`: Luau does not see what `abs` is there. A host
/// that replaces the function sees all results of the call.
#[test]
fn a_call_that_is_not_fast_stays_so_where_libraries_are_replaced() {
    for (libraries, call) in [(Libraries::Standard, "return abs("), (Libraries::Replaceable, "return (abs)(")] {
        let mut job = Request::new(include_bytes!("fixtures/import_argument_order.luaubc"), 1);
        job.settings = job.settings.with_libraries(libraries);
        let source = job.execute().unwrap().source;
        assert!(source.contains("local abs = math.abs\n") && source.contains(call), "{source}");
    }
}

/// Luau works out `math.max(1, 2)` and never asks for the function, also where
/// it copies the call to a place that gives a constant. Built with
/// `luau-compile --binary -O2 -g0`.
#[test]
fn a_call_of_constants_stays_a_call_where_libraries_are_replaced() {
    for (libraries, calls) in
        [(Libraries::Standard, ["math.max(1, 2)", "math.abs(value)"]), (Libraries::Replaceable, ["(math.max)(1, 2)", "(math.abs)(value)"])]
    {
        let mut job = Request::new(include_bytes!("fixtures/replaced_library_constants.luaubc"), 1);
        job.settings = job.settings.with_libraries(libraries);
        let source = job.execute().unwrap().source;
        assert!(calls.iter().all(|call| source.contains(call)), "{source}");
    }
}
