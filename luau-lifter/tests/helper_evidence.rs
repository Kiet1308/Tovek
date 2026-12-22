//! Which calls were put back, by the function they stand in and the one they
//! call.
use crate::reports::traced;
use luau_lifter::{
    Request,
    engine::{CallFrames, EngineReport, OwnedCalls},
};

#[test]
fn calls_are_told_by_owner_and_helper_and_follow_the_request() {
    // Without line info: the bytecode itself shows no calls to put back.
    let mut job = Request::new(include_bytes!("fixtures/inlined_intermediate.luaubc"), 1);
    let (source, _, report) = traced(job);
    let calls = |owner, helper| OwnedCalls { owner, helper, arguments: 1, calls: 1 };
    assert_eq!(report.calls.by_owner, [calls(1, 0), OwnedCalls { arguments: 2, ..calls(5, 4) }], "{source}");
    assert!(!report.calls.by_lines);
    assert_eq!(source.matches("inferred equivalent call").count(), 2);
    job.settings.frames = CallFrames::Preserve;
    let mut report = EngineReport::default();
    let unmodified = job.execute_with_report(&mut report).unwrap();
    assert_eq!(report.calls.total(), 0);
    assert!(!unmodified.source.contains("inferred equivalent call"));
}
