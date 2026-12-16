//! The input is compiled with --binary --fflags=false -O2 -g1.
//! The returned function reads a mutable upvalue and consumes a vararg
//! pack before returning the callback's two fixed results in reverse order.

use luau_lifter::{
    DecompileOptions, EngineOptions, Request,
    engine::{Engine, EngineReport},
};

#[test]
fn a_checked_function_links_into_its_general_parent() {
    let mut job = Request::new(include_bytes!("fixtures/guarded_results.luaubc"), 1);
    job.settings.engine = Engine::General;
    let old = job.execute().unwrap().source;
    let mut report = EngineReport::default();
    job.settings.engine = Engine::Adaptive;
    let source = job.execute_with_report(&mut report).unwrap().source;
    assert_eq!(source, old);
    assert!(source.contains("count += 1"), "{source}");
    assert!(source.contains("local v, v2 = callback(...)"), "{source}");
    assert!(source.contains("return v2, v, count"), "{source}");
    assert_eq!(report.attempts, 1);
    assert_eq!(report.functions.len(), 3);
    assert!(
        report
            .functions
            .iter()
            .any(|row| row.prototype == 0 && row.path == "region")
    );
    assert!(
        report
            .functions
            .iter()
            .any(|row| row.prototype == 1 && row.path == "cfg")
    );
    job.analysis = true;
    job.settings = EngineOptions::from(DecompileOptions {
        emit_binding_provenance: true,
        ..Default::default()
    });
    job.settings.engine = Engine::Adaptive;
    let traced = job.execute().unwrap();
    assert_eq!(traced.source, source);
    let provenance = traced.upvalue_analysis.unwrap().binding_provenance.unwrap();
    let functions = provenance["functions"].as_array().unwrap();
    assert_eq!(functions.len(), 3);
    let child = functions
        .iter()
        .find(|f| f["function_id"].as_str().unwrap().ends_with(":p0"))
        .unwrap();
    let call = child["lifted_statements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| {
            s["source_lines"] == serde_json::json!([8])
                && s["written_registers"].as_array().unwrap().len() == 2
        })
        .expect("two call outputs at line 8");
    let results = child["definitions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["block"] == call["block"] && d["statement_index"] == call["statement_index"])
        .count();
    assert_eq!(results, 2);
}
