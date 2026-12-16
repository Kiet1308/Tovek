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
        assert!(
            compatibility.contains("return (math.abs("),
            "{compatibility}"
        );
        for text in [portable, standard, compatibility] {
            assert!(text.contains("return (math.modf("), "{text}");
        }
    }
}
