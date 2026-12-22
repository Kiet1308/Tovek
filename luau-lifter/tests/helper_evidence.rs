//! Which calls were put back, by the function they stand in and the one they
//! call.
use crate::reports::traced;
use luau_lifter::{
    Request,
    engine::{CallFrames, EngineReport, OwnedCalls},
};

#[test]
fn calls_are_told_by_owner_and_helper_and_follow_the_request() {
    let calls = |owner, helper, arguments| OwnedCalls { owner, helper, arguments, calls: 1 };
    let mut job = Request::new(include_bytes!("fixtures/inlined_results.luaubc"), 1);
    let (source, _, report) = traced(job);
    assert_eq!(report.calls.by_owner, [calls(1, 0, 2), calls(3, 2, 2), calls(5, 4, 1)], "{source}");
    assert!(report.calls.by_lines);
    assert_eq!(source.matches("inferred equivalent call").count(), 3);
    // Without line info a function written twice is a call of the first.
    let (source, _, report) = traced(Request::new(include_bytes!("fixtures/inlined_intermediate.luaubc"), 1));
    assert_eq!(report.calls.by_owner, [calls(2, 1, 1), calls(3, 2, 1)], "{source}");
    assert!(!report.calls.by_lines);
    job.settings.frames = CallFrames::Preserve;
    let mut report = EngineReport::default();
    let unmodified = job.execute_with_report(&mut report).unwrap();
    assert_eq!(report.calls.total(), 0);
    assert!(!unmodified.source.contains("inferred equivalent call"));
}
