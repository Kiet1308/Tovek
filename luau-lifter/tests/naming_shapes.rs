//! A single source compiled with -O2 and two debug levels.

use luau_lifter::{DecompileOptions, Request};

#[test]
fn proposal_strength_yields_to_source_evidence_and_disagreement() {
    for (bytes, parameter) in [
        (
            include_bytes!("fixtures/name_role_evidence1.luaubc").as_slice(),
            "tweenInfo",
        ),
        (
            include_bytes!("fixtures/name_role_evidence2.luaubc").as_slice(),
            "info",
        ),
    ] {
        let mut job = Request::new(bytes, 1);
        let plain = job.execute().unwrap().source;
        for pattern in [
            "local Package = script.Parent.Parent",
            "require(Package.Sources.First)",
            "local METATABLE = table.freeze({ __index = class })",
            &format!("function duration({parameter})"),
            "function ambiguous(data)",
        ] {
            assert!(plain.contains(pattern), "{pattern}\n{plain}");
        }
        job.settings = DecompileOptions {
            emit_binding_provenance: true,
            ..Default::default()
        }
        .into();
        job.analysis = true;
        assert_eq!(plain, job.execute().unwrap().source);
    }
}
