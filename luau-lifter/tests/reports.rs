//! What is told beside the source. A report describes the text it came with,
//! token by token, and asking for it changes nothing.

use luau_lifter::{
    DecompileArtifact, EMIT_BINDING_PROVENANCE, EngineOptions, Request,
    engine::EngineReport,
    upvalue_analysis::{AnalysisStatus, DecompiledSpan, EmittedSyntaxKind},
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// The program as text, with every report, after a check of all of them.
/// Panics where one contradicts another or the text.
pub fn traced(mut job: Request) -> (String, Value, EngineReport) {
    let plain = job.execute().unwrap().source;
    job.analysis = true;
    let simple = job.execute().unwrap();
    assert_eq!(simple.source, plain, "an analysis changed the text");
    assert!(simple.upvalue_analysis.as_ref().is_none_or(|told| told.binding_provenance.is_none()));

    job.settings = EngineOptions::from_flag_bits(job.settings.bits() | EMIT_BINDING_PROVENANCE).unwrap();
    let mut report = EngineReport::default();
    let traced = job.execute_with_report(&mut report).unwrap();
    assert_eq!(traced.source, plain, "a trace changed the text");
    let trace = check(&traced, &report);
    let (mut simple, mut detailed) = (simple.upvalue_analysis.unwrap(), traced.upvalue_analysis.unwrap());
    for told in [&mut simple, &mut detailed] {
        told.binding_provenance = None;
        told.introduced_locals = None;
        told.name_inference = None;
        told.source_recovery = None;
    }
    assert_eq!(simple, detailed, "a trace changed the rest of the analysis");
    (plain, trace, report)
}

fn rows(value: &Value) -> &[Value] {
    value.as_array().expect("a list")
}

fn number(value: &Value) -> usize {
    value.as_u64().expect("a number") as usize
}

fn check(artifact: &DecompileArtifact, report: &EngineReport) -> Value {
    let text = &artifact.source;
    let told = artifact.upvalue_analysis.as_ref().expect("an analysis");
    let at = |span: &Value| {
        let span: DecompiledSpan = serde_json::from_value(span.clone()).unwrap();
        for end in [span.start, span.end] {
            let before = &text[..end.byte_offset];
            assert_eq!(end.line_one_based, before.matches('\n').count() + 1);
            assert_eq!(end.column_one_based, before.rsplit('\n').next().unwrap().chars().count() + 1);
        }
        &text[span.start.byte_offset..span.end.byte_offset]
    };

    // Every function of the program and no other is an occurrence.
    let mut printed = BTreeSet::new();
    for function in &told.functions {
        assert_eq!(function.emitted, !function.occurrences.is_empty());
        for occurrence in &function.occurrences {
            let shown = at(&serde_json::to_value(occurrence.span).unwrap());
            if occurrence.syntax_kind != EmittedSyntaxKind::ScriptRoot {
                assert!(shown.starts_with("function") || shown.starts_with("@native function"), "{shown}");
                assert!(shown.ends_with("end"), "{shown}");
            }
            if let Some(name) = &occurrence.display_name {
                assert!(text.contains(name.as_str()), "{name}");
            }
            printed.insert(function.function_id.as_str());
        }
        for slot in &function.upvalues {
            assert_eq!(slot.emitted_bindings.len(), function.occurrences.len(), "{}", slot.slot_binding_id);
        }
    }
    assert_eq!(told.status, AnalysisStatus::Complete);

    let trace = told.binding_provenance.clone().expect("a trace");
    assert_eq!(trace["schema_version"], 2);
    let functions: BTreeMap<_, _> = rows(&trace["functions"])
        .iter()
        .map(|row| (row["function_id"].as_str().unwrap(), number(&row["instruction_count"])))
        .collect();
    assert!(printed.iter().all(|id| functions.contains_key(id)));
    assert_eq!(report.attempts, 1);
    assert_eq!(report.functions.len(), functions.len());
    assert!(report.functions.iter().all(|row| row.path == "region" && row.verdict == "accepted"));

    let bindings: BTreeMap<_, _> =
        rows(&trace["final_bindings"]).iter().map(|row| (row["binding_id"].as_str().unwrap(), row)).collect();
    let mut introduced = 0;
    for (id, row) in &bindings {
        let words = functions[row["function_id"].as_str().unwrap()];
        let stores: Vec<_> = rows(&row["definition_pcs"]).iter().map(number).collect();
        assert!(stores.is_sorted_by(|a, b| a < b) && stores.iter().all(|&pc| pc < words), "{row}");
        // What no register holds was made up, and is named as such.
        assert_eq!(row["register"].is_null(), !row["introduced"].is_null(), "{id}: {row}");
        introduced += usize::from(!row["introduced"].is_null());
    }
    let tokens = rows(&trace["output_map"]["bindings"]);
    let mut seen = BTreeSet::new();
    for token in tokens {
        let id = token["binding_id"].as_str().unwrap();
        assert_eq!(at(&token["span"]), bindings[id]["name"].as_str().unwrap());
        seen.insert(id);
    }
    assert_eq!(seen.len(), bindings.len(), "a binding without a token");
    let comments = rows(&trace["output_map"]["annotations"]);
    for comment in comments {
        assert_eq!(at(&comment["span"]), format!("-- {}", comment["text"].as_str().unwrap()));
    }

    let calls = &trace["call_reconstruction"];
    let mut counted: BTreeMap<usize, usize> = BTreeMap::new();
    for place in rows(&calls["occurrences"]) {
        let event = &rows(&calls["events"])[number(&place["event_id"])];
        let shown = at(&place["span"]);
        let (callee, _) = shown.split_once('(').expect("a call");
        assert!(shown.ends_with(')'), "{shown}");
        // A function of a table is called through it, and a method by its name.
        match place["current_callee_binding"].as_str() {
            Some(callee_id) => assert_eq!(bindings[callee_id]["name"], callee),
            None => {
                let from = number(&place["span"]["start"]["byte_offset"]);
                assert!(callee.contains('.') || text[..from].ends_with(':'), "{shown}");
            }
        }
        assert!(report.calls.by_helper.iter().any(|row| row.helper == callee), "{shown}");
        *counted.entry(number(&event["callee_prototype"])).or_default() += 1;
    }
    let mut by_helper: BTreeMap<usize, usize> = BTreeMap::new();
    let mut by_owner = by_helper.clone();
    report.calls.by_helper.iter().for_each(|row| *by_helper.entry(row.proto).or_default() += row.calls);
    report.calls.by_owner.iter().for_each(|row| *by_owner.entry(row.helper).or_default() += row.calls);
    assert!(counted == by_helper && counted == by_owner);
    assert_eq!(report.calls.total(), rows(&calls["occurrences"]).len());
    assert_eq!(
        text.contains("-- inferred equivalent call"),
        report.calls.total() != 0,
        "calls are put back and nothing says so"
    );
    // Each function says how many of them are its own.
    let said = |comment: &Value| comment["text"].as_str().unwrap().split_once(" equivalent call")?.0.parse::<usize>().ok();
    assert_eq!(comments.iter().filter_map(said).sum::<usize>(), report.calls.total(), "{text}");

    assert_eq!(number(&trace["summary"]["final_bindings"]), bindings.len());
    assert_eq!(number(&trace["summary"]["introduced"]), introduced);
    assert_eq!(rows(told.introduced_locals.as_ref().unwrap()).len(), introduced);
    assert_eq!(number(&trace["summary"]["identifier_spans"]), tokens.len());
    assert_eq!(number(&trace["summary"]["annotation_spans"]), comments.len());
    let named = &rows(&told.name_inference.as_ref().unwrap()["bindings"]);
    assert_eq!(named.len(), bindings.len());
    assert!(named.iter().all(|row| bindings[row["binding_id"].as_str().unwrap()]["name"] == row["name"]));
    let recorded = &told.source_recovery.as_ref().unwrap()["records"];
    for record in rows(recorded) {
        assert_eq!(record["status"] == "mapped", !rows(&record["emitted_bindings"]).is_empty(), "{record}");
    }
    trace
}

/// The checks above hold for every program among the fixtures.
#[test]
fn reports_describe_the_text_and_leave_it_alone() {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut count = 0;
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|kind| kind != "luaubc") {
            continue;
        }
        let bytes = std::fs::read(&path).unwrap();
        // Some are made for the key of a client, some to be refused.
        for key in [1, 203] {
            let job = Request::new(&bytes, key);
            if job.execute().is_ok() {
                std::panic::catch_unwind(|| traced(job)).unwrap_or_else(|_| panic!("{} ({key})", path.display()));
                count += 1;
            }
        }
    }
    assert!(count > 200, "{count}");
}
