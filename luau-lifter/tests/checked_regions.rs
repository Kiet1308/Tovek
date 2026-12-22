//! The input is compiled with --binary --fflags=false -O2 -g1.
//! The returned function reads a mutable upvalue and consumes a vararg
//! pack before returning the callback's two fixed results in reverse order.

use crate::reports::traced;
use luau_lifter::{
    DecompileOptions, EngineOptions, Request,
    engine::{Engine, EngineReport},
};

/// The binding of a name, in the only function that has it.
fn binding<'a>(trace: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
    let mut found = trace["final_bindings"].as_array().unwrap().iter().filter(|row| row["name"] == name);
    let first = found.next().expect("a variable of that name");
    assert!(found.next().is_none(), "{name} is not the only one");
    first
}

#[test]
fn a_checked_function_links_into_its_parent_and_keeps_the_shared_counter() {
    let mut job = Request::new(include_bytes!("fixtures/guarded_results.luaubc"), 1);
    job.settings.engine = Engine::General;
    let old = job.execute().unwrap().source;
    job.settings.engine = Engine::Adaptive;
    let (source, trace, report) = traced(job);
    assert_eq!(source, old);
    assert!(source.contains("count += 1"), "{source}");
    assert!(source.contains("local v, v2 = callback(...)"), "{source}");
    assert!(source.contains("return v2, v, count"), "{source}");
    assert_eq!(report.functions.len(), 3);
    // One call stores both.
    let (first, second) = (binding(&trace, "v"), binding(&trace, "v2"));
    assert_eq!(first["definition_pcs"].as_array().unwrap().len(), 1);
    assert_eq!(first["definition_pcs"], second["definition_pcs"]);
    assert_eq!(first["function_id"], second["function_id"]);
    assert_ne!(first["function_id"], binding(&trace, "count")["function_id"]);
}

#[test]
fn request_limits_reject_before_returning_a_partial_artifact() {
    use luau_lifter::engine::Limits;
    let bytes = include_bytes!("fixtures/guarded_results.luaubc");
    let mut job = Request::new(bytes, 1);
    let mut report = EngineReport::default();
    for trace in [false, true] {
        job.analysis = trace;
        job.settings = DecompileOptions {
            emit_binding_provenance: trace,
            ..Default::default()
        }
        .into();
        let normal = job.execute().unwrap();
        let size = normal.source.len();
        let limits = Limits {
            output_bytes: size,
            input_bytes: bytes.len(),
            ..Default::default()
        };
        let at_limit = job.execute_with_limits(limits, Some(&mut report)).unwrap();
        assert_eq!(at_limit, normal);
        assert_eq!(report.attempts, 1);
        for (code, budget) in [
            (
                "output_bytes",
                Limits {
                    output_bytes: size - 1,
                    ..limits
                },
            ),
            (
                "input_bytes",
                Limits {
                    input_bytes: bytes.len() - 1,
                    ..limits
                },
            ),
            (
                "expanded_words",
                Limits {
                    expanded_words: 2,
                    ..limits
                },
            ),
            (
                "instances",
                Limits {
                    instances: 2,
                    ..limits
                },
            ),
            (
                "closure_depth",
                Limits {
                    closure_depth: 2,
                    ..limits
                },
            ),
            (
                "attempts",
                Limits {
                    attempts: 0,
                    ..limits
                },
            ),
        ] {
            let failure = job
                .execute_with_limits(budget, Some(&mut report))
                .unwrap_err();
            assert_eq!(failure.diagnostics[0].stage, "budget");
            assert_eq!(failure.diagnostics[0].code, code);
            if code != "output_bytes" {
                assert_eq!(report.attempts, 0);
            }
        }
        assert_eq!(normal, job.execute().unwrap());
    }
}

#[test]
fn a_limited_batch_retains_order_and_isolates_refusals() {
    use luau_lifter::{BatchInput, decompile_batch_with_limits, engine::BatchLimits};
    let sample = include_bytes!("fixtures/guarded_results.luaubc");
    let small = b"\0example";
    let items =
        [small.as_slice(), sample.as_slice(), small.as_slice()].map(|bytecode| BatchInput {
            bytecode,
            encode_key: 1,
            script_name: Some("Job"),
        });
    let mut limits = BatchLimits::default();
    limits.parallel_input_bytes = 4;
    limits.request.input_bytes = small.len();
    let results = decompile_batch_with_limits(&items, EngineOptions::default(), limits);
    assert_eq!(results.len(), 3);
    assert_eq!(results[0], results[2]);
    assert!(results[0].as_ref().unwrap().contains("example"));
    assert!(results[1].as_ref().unwrap_err().contains("input_bytes"));
}

#[test]
fn checked_diamonds_record_both_incoming_definitions_without_replacing_older_writes() {
    let (source, trace, report) = traced(Request::new(include_bytes!("fixtures/checked_branches.luaubc"), 1));
    assert_eq!(report.functions.len(), 7);
    assert!(source.contains("if not ("), "{source}");
    let chosen = binding(&trace, "v");
    assert!(source.contains("local v = if p then callback() else callback2()\n"), "{source}");
    assert_eq!(chosen["definition_pcs"].as_array().unwrap().len(), 2, "{chosen}");
    // The parameter keeps what it was given where the test fails.
    assert!(source.contains("if p then\n\t\tvalue = callback()\n\tend\n\treturn value\n"), "{source}");
    for value in trace["final_bindings"].as_array().unwrap().iter().filter(|row| row["name"] == "value") {
        assert_eq!(value["definition_pcs"].as_array().unwrap().len(), 1, "{value}");
    }
}

#[test]
fn checked_and_general_parents_keep_the_same_closure_identities() {
    let mut job = Request::new(include_bytes!("fixtures/checked_captures.luaubc"), 1);
    let identities = |job| {
        let (source, trace, _) = traced(job);
        let rows = trace["functions"].as_array().unwrap();
        let mut ids: Vec<_> = rows.iter().map(|row| row["function_id"].as_str().unwrap().to_owned()).collect();
        ids.sort();
        (source, ids)
    };
    let checked = identities(job);
    job.settings.engine = Engine::General;
    assert_eq!(checked, identities(job));
    let ids = checked.1;
    assert_eq!(ids.len(), 11);
    assert!(ids.iter().any(|s| s.ends_with("/p9@pc2:p7")));
    assert!(ids.iter().any(|s| s.ends_with("/p9@pc6:p8")));
}

#[test]
fn mixed_template_stores_and_a_trailing_open_list_keep_their_order() {
    let job = Request::new(include_bytes!("fixtures/checked_tables.luaubc"), 1);
    let mut report = EngineReport::default();
    let text = job.execute_with_report(&mut report).unwrap().source;
    assert!(
        report
            .functions
            .iter()
            .any(|r| r.prototype == 0 && r.path == "region")
    );
    assert!(text.contains("first = callback(\"a\")"), "{text}");
    assert!(
        text.contains("callback(\"one\"), callback(\"tail\")"),
        "{text}"
    );
    assert!(text.contains("{ \"start\", ... }"), "{text}");
    assert!(text.contains(".value = callback("), "{text}");
    assert!(text.contains(".next = "), "{text}");
}

#[test]
fn verified_for_protocols_preserve_explicit_single_results_and_zero_trip_values() {
    let job = Request::new(include_bytes!("fixtures/checked_iteration.luaubc"), 1);
    let mut report = EngineReport::default();
    let source = job.execute_with_report(&mut report).unwrap().source;
    for prototype in 0..=5 {
        assert!(
            report
                .functions
                .iter()
                .any(|row| row.prototype == prototype && row.path == "region"),
            "{report:?}"
        );
    }
    assert_eq!(source.matches(" in (callback()) do").count(), 1, "{source}");
    assert!(source.contains(" in callback() do"), "{source}");
    assert!(source.contains(" in next, "), "{source}");
    assert!(source.contains(" in ipairs("), "{source}");
    assert!(source.contains(" in pairs("), "{source}");
    assert!(source.contains("\t\tsum2 += item\n"), "{source}");
}

#[test]
fn a_discarded_call_and_an_unread_one_result_binding_keep_distinct_spelling() {
    let source = Request::new(include_bytes!("fixtures/unused_imports.luaubc"), 1)
        .execute()
        .unwrap()
        .source;
    assert!(source.starts_with("local Types = require(script.Parent.Types)\nlocal TweenService = game:GetService(\"TweenService\")\nrequire(script.Parent.Bootstrap)\n"),"{source}");
}

#[test]
fn ordinary_imports_survive_constructor_stores_without_stealing_the_return_register() {
    let (output, _, report) = traced(Request::new(include_bytes!("fixtures/import_constructor.luaubc"), 1));
    assert_eq!(report.functions.len(), 2);
    assert!(output.starts_with("local METATABLE = table.freeze({\n\t__index = {\n\t\tkind = \"Clock\",\n"), "{output}");
    assert!(output.contains("\tlocal v = table.freeze({\n\t\tname = callback(\"first\"),\n"), "{output}");
    assert_eq!(output.matches("callback(").count(), 2);
    assert!(output.contains("return v, METATABLE"));
}

#[test]
fn loop_updates_do_not_rebind_a_snapshot_read_after_the_guard() {
    let (plain, _, _) = traced(Request::new(include_bytes!("fixtures/checked_reductions.luaubc"), 1));
    let body = plain.split("local function previous(").nth(1).unwrap();
    assert!(
        body.contains("local v = foundItem\n\t\tif item then\n\t\t\tfoundItem = item\n\t\tend\n\t\tcallback(v, foundItem)\n"),
        "{body}"
    );
}

#[test]
fn while_headers_have_distinct_entry_and_back_edges_without_synthetic_instructions() {
    let (output, trace, _) = traced(Request::new(include_bytes!("fixtures/checked_while.luaubc"), 1));
    assert_eq!(output.matches("while ").count(), 4, "{output}");
    assert!(output.contains("while callback() do"), "{output}");
    assert!(output.contains("p = p.child"), "{output}");
    // The walking variable starts as the parameter and is stored once a turn.
    let node = binding(&trace, "v");
    assert!(output.contains("local v = p\n") && output.contains("v = v.next\n"), "{output}");
    assert_eq!(node["definition_pcs"].as_array().unwrap().len(), 2, "{node}");
}

#[test]
fn early_exits_are_explicit_and_keep_inner_and_outer_steps_separate() {
    let (output, _, report) = traced(Request::new(include_bytes!("fixtures/checked_exits.luaubc"), 1));
    assert_eq!(report.functions.len(), 6);
    // What an exit skips stands behind it or in the arm it does not take.
    for body in [
        "if callback2(i) then\n\t\t\tbreak\n\t\tend\n\t\tif i % 2 ~= 0 then\n\t\t\tcallback(i)\n\t\tend\n\tend\n",
        "if item then\n\t\t\tcallback(i, item)\n\t\t\tif item == \"end\" then\n\t\t\t\tbreak\n",
        "if callback(item) then\n\t\t\t\tbreak\n\t\t\tend\n\t\tend\n\t\tcallback(\"next\")\n",
        "if item ~= 0 then\n\t\t\tif item < 0 then\n\t\t\t\tbreak\n\t\t\tend\n\t\t\tcallback(i, item)\n",
        "while callback() and not callback2() do\n\t\tif not callback3() then\n\t\t\tcallback4()\n",
    ] {
        assert!(output.contains(body), "{body} in {output}");
    }
}

/// luau-compile --binary --fflags=false -O0 -g1 unused_nil.luau
#[test]
fn unused_nil_preserves_the_result_contract_of_neighboring_imports() {
    let (output, _, _) = traced(Request::new(include_bytes!("fixtures/unused_nil_O0g1.luaubc"), 1));
    assert!(output.starts_with("local TweenService = game:GetService(\"TweenService\")\nlocal Types = require(script.Types)"),"{output}");
    assert_eq!(output.matches("callback()").count(), 1);
}

/// luau-compile --binary --fflags=false -O2 -g2 module_imports.luau
#[test]
fn a_module_import_keeps_its_result_only_when_the_bytecode_requests_it() {
    let (output, trace, _) = traced(Request::new(include_bytes!("fixtures/module_imports.luaubc"), 1));
    assert_eq!(output.trim(), include_str!("fixtures/module_imports.luau").replace("\r\n", "\n").trim());
    for name in ["Library", "Storage"] {
        assert_eq!(binding(&trace, name)["source"]["name"], name);
    }
}

/// A key that is a name is written as one, whatever the size the table had.
#[test]
fn a_name_in_brackets_is_a_field_among_computed_keys() {
    let (source, _, _) = traced(Request::new(include_bytes!("fixtures/store_hash.luaubc"), 1));
    let stores = "\tlocal v = {}\n\tv[p.a] = \"first\"\n\tv[p.b] = \"second\"\n\tv.default = \"last\"\n";
    assert_eq!(source.matches(stores).count(), 2, "{source}");
}

#[test]
fn conditional_constructor_roles_require_the_same_binding_and_the_present_arm() {
    let mut job = Request::new(include_bytes!("fixtures/guarded_fields.luaubc"), 1);
    let (plain, _, _) = traced(job);
    assert!(plain.contains("local function new(value, rate, limit)"), "{plain}");
    assert!(plain.contains("Limit = if limit ~= nil then limit else"), "{plain}");
    assert!(plain.contains("\treturn setmetatable({\n"), "{plain}");
    let different = plain.split("local function changed(").nth(1).unwrap();
    assert!(different.starts_with("current, target,"), "{different}");
    assert!(!different.lines().next().unwrap().contains("limit"), "{different}");
    job.analysis = true;
    job.settings = EngineOptions::from(DecompileOptions { emit_binding_provenance: true, ..Default::default() });
    let told = job.execute().unwrap().upvalue_analysis.unwrap().name_inference.unwrap();
    let reason = |name: &str| {
        let mut rows = told["bindings"].as_array().unwrap().iter().filter(|row| row["name"] == name);
        rows.next().expect("a variable of that name")["reason"].clone()
    };
    assert_eq!((reason("limit"), reason("p2")), ("its_uses".into(), "generated".into()));
}

#[test]
fn checked_relations_spell_the_evaluation_order_and_keep_negation() {
    let (text, _, report) = traced(Request::new(include_bytes!("fixtures/checked_order.luaubc"), 1));
    assert_eq!(report.functions.len(), 9);
    assert!(text.contains("\nend\n\nlocal function atLeast("), "{text}");
    assert!(
        text.contains("return callback(\"left\") > callback(\"right\")"),
        "{text}"
    );
    assert!(text.contains("if p.score >= p2.score then"), "{text}");
    assert!(
        text.contains("return callback(\"first\") < callback(\"last\")"),
        "{text}"
    );
    assert!(
        text.contains("return not (a.limit >= b.limit)"),
        "{text}"
    );
    assert!(
        text.contains("return table.unpack(list, 1, last)"),
        "{text}"
    );
}

#[test]
fn decoded_windows_keep_every_slot_and_diagnostic_across_mixed_budgets() {
    use luau_lifter::{BatchInput, decompile_batch_with_limits, engine::BatchLimits};
    let a = include_bytes!("fixtures/guarded_results.luaubc");
    let b = include_bytes!("fixtures/checked_branches.luaubc");
    let items = [
        (a.as_slice(), 1, "Alpha"),
        (&[99, 1, 2][..], 1, "bad"),
        (b.as_slice(), 1, "Beta"),
        (b"\0example".as_slice(), 1, "message"),
        (a, 1, "Alpha"),
        (b, 1, "Gamma"),
        (a, 203, "wrong_key"),
        (&[][..], 1, "empty"),
        (a, 1, "Delta"),
    ]
    .map(|(bytecode, encode_key, name)| BatchInput {
        bytecode,
        encode_key,
        script_name: Some(name),
    });
    let settings = EngineOptions::default();
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(4)
        .stack_size(8 << 20)
        .build()
        .unwrap();
    for cap in [usize::MAX, 16] {
        let mut limits = BatchLimits::default();
        limits.request.output_bytes = cap;
        let expected = items
            .iter()
            .map(|item| {
                Request {
                    bytecode: item.bytecode,
                    encode_key: item.encode_key,
                    script_name: item.script_name,
                    settings,
                    analysis: false,
                }
                .execute_with_limits(limits.request, None)
                .map(|r| r.source)
                .map_err(|e| e.message)
            })
            .collect::<Vec<_>>();
        assert!(expected[1].is_err());
        assert_eq!(expected[0].is_ok(), cap > 16);
        for (bytes, working) in [
            (0, 0),
            (1 << 20, 0),
            (250, 96 << 10),
            (1 << 20, 128 << 10),
            (1 << 20, 8 << 20),
            (usize::MAX, usize::MAX),
        ] {
            limits.parallel_input_bytes = bytes;
            limits.parallel_work_bytes = working;
            let actual = pool.install(|| decompile_batch_with_limits(&items, settings, limits));
            assert_eq!(
                actual, expected,
                "input={bytes} working={working} output={cap}"
            );
        }
    }
}

/// `luau-compile --binary --fflags=false -O1 -g2 compound_stores.luau`: what is
/// evaluated once and what twice, and which side of an operator stands first.
#[test]
fn a_store_is_compound_where_its_place_is_evaluated_once() {
    let (source, _, _) = traced(Request::new(include_bytes!("fixtures/compound_stores.luaubc"), 1));
    assert_eq!(source, include_str!("fixtures/compound_stores.luau").replace("\r\n", "\n").trim_end());
}
