//! Rebuild from docs/failure_fixtures/{fastcall_fallback_prefix_write,
//! semantic_roundtrip/incoming_operand_read_timing}.luau with luau-compile
//! --binary -O1 -g0 --fflags=false --vector-lib=vector --vector-ctor=create.

use luau_lifter::{DecompileOptions, EngineOptions, Libraries, Request, engine::Engine};

const PREFIX: &[u8] = include_bytes!("fixtures/fastcall_fallback_prefix_write_O1g0.luaubc");
const OPERANDS: &[u8] = include_bytes!("fixtures/incoming_operand_read_timing_O1g0.luaubc");

fn check(bytes: &[u8], engine: Engine, libraries: Libraries, count: usize) -> String {
    let mut job = Request::new(bytes, 1);
    job.settings = job.settings.with_libraries(libraries);
    job.settings.engine = engine;
    let plain = job.execute().unwrap().source;
    job.analysis = true;
    let simple = job.execute().unwrap();
    assert_eq!(plain, simple.source);
    job.settings = EngineOptions::from(DecompileOptions {
        emit_binding_provenance: true,
        ..Default::default()
    })
    .with_libraries(libraries);
    job.settings.engine = engine;
    let traced = job.execute().unwrap();
    assert_eq!(plain, traced.source);
    let sidecar = traced.upvalue_analysis.unwrap();
    assert_eq!(
        sidecar.evaluation_order,
        simple.upvalue_analysis.unwrap().evaluation_order
    );
    let bindings = sidecar.binding_provenance.unwrap();
    let summary = &bindings["summary"];
    assert_eq!(summary["unlocated_without_emitter_record"], 0);
    assert_eq!(summary["unlocated_with_emitter_record"], summary["unlocated_final_bindings"]);
    assert!(summary["unlocated_with_emitter_record"].as_u64().unwrap() >= count as u64);
    let group = bindings["local_producers"]["passes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["pass"] == "evaluation_order");
    if count == 0 {
        assert!(sidecar.evaluation_order.is_none() && group.is_none());
        return plain;
    }
    let report = sidecar.evaluation_order.unwrap();
    let group = group.unwrap();
    assert_eq!(report["introduced_locals"], count);
    assert_eq!(group["introduced_locals"], count);
    assert_eq!(group["records"], report["introduced_bindings"]["records"]);
    for (record, entry) in group["records"].as_array().unwrap().iter().enumerate() {
        assert_eq!(entry["role"], "evaluation_snapshot");
        let final_binding = bindings["final_bindings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["binding_id"] == entry["binding_id"])
            .unwrap();
        assert_eq!(
            final_binding["emitter_introduction"],
            serde_json::json!({"pass":"evaluation_order","record":record})
        );
        assert_eq!(final_binding["lineage"], serde_json::json!([]));
    }
    plain
}

#[test]
fn late_lookup_keeps_the_snapshot_unless_the_libraries_are_stable() {
    for engine in [Engine::General, Engine::Adaptive] {
        for libraries in [Libraries::Compatibility, Libraries::Replaceable] {
            let source = check(PREFIX, engine, libraries, 1);
            assert!(source.contains("local argument1 = fn()"), "{source}");
            assert!(
                source.contains("return math.max(argument1, 2), fn"),
                "{source}"
            );
        }
        let standard = check(PREFIX, engine, Libraries::Standard, 0);
        assert!(
            standard.contains("return math.max(fn(), 2), fn"),
            "{standard}"
        );
    }
}

#[test]
fn mutable_captures_are_read_before_their_sibling_call() {
    // Read above the constructor it is a key of, one is a local of the source.
    for (engine, count, stored) in [
        (Engine::General, 15, "receiver7[key8] = callback("),
        (Engine::Adaptive, 14, "receiver6[key7] = callback("),
    ] {
        let source = check(OPERANDS, engine, Libraries::Replaceable, count);
        for pattern in ["local operand", "local receiver", "local key", stored] {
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
