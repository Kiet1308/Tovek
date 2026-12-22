//! Rebuild from docs/failure_fixtures/{fastcall_fallback_prefix_write,
//! semantic_roundtrip/incoming_operand_read_timing}.luau with luau-compile
//! --binary -O1 -g0 --fflags=false --vector-lib=vector --vector-ctor=create.

use luau_lifter::{DecompileOptions, EngineOptions, Libraries, Request, engine::Engine};

const PREFIX: &[u8] = include_bytes!("fixtures/fastcall_fallback_prefix_write_O1g0.luaubc");
const OPERANDS: &[u8] = include_bytes!("fixtures/incoming_operand_read_timing_O1g0.luaubc");

/// The source, which no report changes.
fn check(bytes: &[u8], engine: Engine, libraries: Libraries) -> String {
    let mut job = Request::new(bytes, 1);
    job.settings = job.settings.with_libraries(libraries);
    job.settings.engine = engine;
    let plain = job.execute().unwrap().source;
    job.analysis = true;
    assert_eq!(plain, job.execute().unwrap().source);
    job.settings = EngineOptions::from(DecompileOptions {
        emit_binding_provenance: true,
        ..Default::default()
    })
    .with_libraries(libraries);
    job.settings.engine = engine;
    assert_eq!(plain, job.execute().unwrap().source);
    plain
}

/// `argument()` stores into a variable a closure shares, and the function of a
/// library call is looked up behind its arguments: written in place, the call
/// does the same, whatever the libraries are.
#[test]
fn a_late_lookup_needs_no_snapshot_of_the_argument() {
    for engine in [Engine::General, Engine::Adaptive] {
        for libraries in [Libraries::Compatibility, Libraries::Replaceable, Libraries::Standard] {
            let source = check(PREFIX, engine, libraries);
            assert!(source.contains("return math.max(fn(), 2), fn"), "{source}");
        }
    }
}

/// An upvalue is in a register before the call beside it runs, so it is read
/// first where it is written first, as in the source.
#[test]
fn mutable_captures_are_read_before_their_sibling_call() {
    for engine in [Engine::General, Engine::Adaptive] {
        let source = check(OPERANDS, engine, Libraries::Replaceable);
        for pattern in [
            "return { [key] = callback(fn2) }",
            "v2[v] = callback(",
            "v3.field = callback(",
            "v3[v4] = callback(",
            "return v[callback(",
            "return v + callback(",
            "return v == callback(",
            "return v < callback(",
            "return math.max(v, (callback(",
            "return max(v, (callback(",
            "return v:method(callback(",
        ] {
            assert!(source.contains(pattern), "{pattern} in {source}");
        }
    }
}

#[test]
fn receiver_report_is_stable_when_detailed_tracing_is_enabled() {
    let mut job = Request::new(include_bytes!("fixtures/dead_self_update.luaubc"), 1);
    job.analysis = true;
    let before = job.execute().unwrap();
    job.settings = EngineOptions::from(DecompileOptions {
        emit_binding_provenance: true,
        ..Default::default()
    });
    let after = job.execute().unwrap();
    assert_eq!(before.source, after.source);
    let receivers = before.upvalue_analysis.unwrap().call_receivers.unwrap();
    assert_eq!(receivers["introduced_locals"], 2);
    assert_eq!(
        receivers,
        after.upvalue_analysis.unwrap().call_receivers.unwrap()
    );
}
