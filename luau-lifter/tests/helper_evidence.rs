//! Reports describe the checked bytecode matcher, before later AST cleanup.
use luau_lifter::{
    Request,
    engine::{CallFrames, EngineReport},
};

#[test]
fn decisions_are_in_result_order_and_follow_the_request() {
    // Without line info: the bytecode itself shows no calls to put back.
    let mut job = Request::new(include_bytes!("fixtures/inlined_intermediate.luaubc"), 1);
    let text = job.execute().unwrap().source;
    let mut report = EngineReport::default();
    let observed = job.execute_with_report(&mut report).unwrap();
    assert_eq!(observed.source, text);
    let decisions: Vec<_> = report.closed_helpers.iter().map(|d| (d.caller, d.attempt, d.reason)).collect();
    assert_eq!(decisions, [(1, 1, "committed"), (5, 1, "committed")]);
    for d in &report.closed_helpers {
        assert_eq!(d.candidates, [d.caller - 1]);
        assert_eq!(d.committed, [d.caller - 1]);
    }
    assert_eq!(report.omitted_helper_decisions, 0);
    assert_eq!(
        observed.source.matches("inferred equivalent call").count(),
        2
    );
    job.settings.frames = CallFrames::Preserve;
    let unmodified = job.execute_with_report(&mut report).unwrap();
    assert!(report.closed_helpers.is_empty());
    assert_eq!(report.omitted_helper_decisions, 0);
    assert!(!unmodified.source.contains("inferred equivalent call"));
}
