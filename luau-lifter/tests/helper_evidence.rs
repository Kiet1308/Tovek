//! Reports describe the checked bytecode matcher, before later AST cleanup.
use luau_lifter::{
    Request,
    engine::{CallFrames, EngineReport},
};

#[test]
fn decisions_are_in_result_order_and_follow_the_request() {
    let mut job = Request::new(include_bytes!("fixtures/inlined_pairs.luaubc"), 1);
    let text = job.execute().unwrap().source;
    let mut report = EngineReport::default();
    let observed = job.execute_with_report(&mut report).unwrap();
    assert_eq!(observed.source, text);
    assert_eq!(report.closed_helpers.len(), 1);
    let d = &report.closed_helpers[0];
    assert_eq!(d.caller, 1);
    assert_eq!(d.attempt, 1);
    assert_eq!(d.candidates, [0]);
    assert_eq!(d.committed, [0, 0]);
    assert_eq!(d.reason, "committed");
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
