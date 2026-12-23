//! A `return` in a loop can share its instruction with one outside. It ends the
//! function; it is no second way on from the loop, whose end has another `return`.
//!
//! The fixture is bytecode of version 13 as Roblox encodes it: its first byte is
//! the version, not a line break.

const EVENTS: &[u8] = include_bytes!("fixtures/events_shared_return.luaubc");
// Source: docs/failure_fixtures/semantic_roundtrip/loop_shared_return.luau,
// compiled with --binary -O2 -g1 --fflags=false. The semantic runner also
// compiles and executes all three optimization levels against the original.
const LOOPS: &[u8] = include_bytes!("fixtures/loop_shared_return.luaubc");

#[test]
fn events_shared_loop_return_is_source_shaped() {
    let source = luau_lifter::try_decompile_bytecode_with_options(
        EVENTS, 203, Some("Events"), Default::default(),
    ).expect("Events decompiles without a synthetic dispatcher");
    for marker in ["goto ", "::", "controlFlowState", "GenericFor", "NumFor"] {
        assert!(!source.contains(marker), "{marker}:\n{source}");
    }
    assert!(source.contains("sendEventsInArray("), "{source}");
    assert!(source.contains("for ") && source.contains(" in pairs("), "{source}");
    assert_eq!(source.matches("getClientTsAdjusted(").count(), 3,
        "the existing definition and both reconstructed timestamp calls:\n{source}");
}

#[test]
fn shared_returns_in_loop_variants_are_source_shaped() {
    let source = luau_lifter::try_decompile_bytecode_with_options(
        LOOPS, 1, None, Default::default(),
    ).expect("shared returns in generic/numeric/while/repeat and nested/sequential loops");
    for marker in ["goto ", "controlFlowState", "GenericFor", "NumFor"] {
        assert!(!source.contains(marker), "{marker}:\n{source}");
    }
 }
