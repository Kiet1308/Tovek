//! The input is compiled with --binary --fflags=false -O2 -g1.
//! The returned function reads a mutable upvalue and consumes a vararg
//! pack before returning the callback's two fixed results in reverse order.

use luau_lifter::{
    DecompileOptions, EngineOptions, Request,
    engine::{Engine, EngineReport},
};

#[test]
fn a_checked_function_links_into_its_parent_and_keeps_the_shared_counter() {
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
            .any(|row| row.prototype == 1 && row.path == "region")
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
    let mut job = Request::new(include_bytes!("fixtures/checked_branches.luaubc"), 1);
    let original = job.execute().unwrap();
    let mut report = EngineReport::default();
    job.analysis = true;
    job.settings = EngineOptions::from(DecompileOptions {
        emit_binding_provenance: true,
        ..Default::default()
    });
    let observed = job.execute_with_report(&mut report).unwrap();
    assert_eq!(observed.source, original.source);
    assert_eq!(
        report
            .functions
            .iter()
            .filter(|r| r.prototype < 5 && r.path == "region")
            .count(),
        5
    );
    assert!(observed.source.contains("if not ("), "{}", observed.source);
    let data = observed
        .upvalue_analysis
        .unwrap()
        .binding_provenance
        .unwrap();
    for prototype in [2, 4] {
        let f = data["functions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["prototype"] == prototype)
            .unwrap();
        let selects = f["conditional_results"].as_array().unwrap();
        assert_eq!(selects.len(), 1);
        let join = &selects[0];
        assert_ne!(join["then_value"], join["else_value"]);
        let definitions = f["definitions"].as_array().unwrap();
        let output = definitions
            .iter()
            .find(|d| d["id"] == join["binding_id"])
            .unwrap();
        assert_eq!(output["kind"], "ssa_block_parameter");
        let inputs = output["dependencies"].as_array().unwrap();
        assert_eq!(inputs.len(), 2);
        for key in ["then_value", "else_value"] {
            assert!(inputs.contains(&join[key]));
            assert!(
                definitions.iter().any(|d| d["id"] == join[key])
                    || f["registers"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|r| r["id"] == join[key])
            );
        }
        assert!(!join["final_bindings"].as_array().unwrap().is_empty());
    }
}

#[test]
fn checked_and_general_parents_keep_the_same_closure_identities() {
    let mut job = Request::new(include_bytes!("fixtures/checked_captures.luaubc"), 1);
    job.analysis = true;
    job.settings = EngineOptions::from(DecompileOptions {
        emit_binding_provenance: true,
        ..Default::default()
    });
    let mut report = EngineReport::default();
    let checked = job.execute_with_report(&mut report).unwrap();
    assert!(
        report
            .functions
            .iter()
            .filter(|row| row.prototype < 10)
            .all(|row| row.path == "region")
    );
    assert_eq!(report.functions.len(), 11);
    job.settings.engine = Engine::General;
    let general = job.execute().unwrap();
    assert_eq!(checked.source, general.source);
    let identities = |output: luau_lifter::DecompileArtifact| {
        let analysis = output.upvalue_analysis.unwrap().binding_provenance.unwrap();
        let mut ids = analysis["functions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["function_id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        ids.sort();
        ids
    };
    let ids = identities(checked);
    assert_eq!(ids.len(), 11);
    assert_eq!(ids, identities(general));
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
    assert!(source.contains("total +="), "{source}");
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
    let mut job = Request::new(include_bytes!("fixtures/import_constructor.luaubc"), 1);
    let mut report = EngineReport::default();
    let plain = job.execute_with_report(&mut report).unwrap();
    assert_eq!(report.functions.len(), 2);
    assert!(
        report.functions.iter().all(|f| f.path == "region"),
        "{report:?}"
    );
    let output = plain.source;
    assert!(output.contains("class.kind = \"Clock\""), "{output}");
    assert!(
        output.contains("table.freeze({ __index = class })"),
        "{output}"
    );
    assert!(output.contains("local frozen = table.freeze({"), "{output}");
    assert_eq!(output.matches("callback(").count(), 2);
    assert!(output.contains("return frozen, METATABLE"));
    job.analysis = true;
    job.settings = EngineOptions::from(DecompileOptions {
        emit_binding_provenance: true,
        ..Default::default()
    });
    let traced = job.execute().unwrap();
    assert_eq!(traced.source, output);
    let summary = &traced.upvalue_analysis.unwrap().binding_provenance.unwrap()["summary"];
    assert_eq!(summary["incomplete_lineages"], 0);
}

#[test]
fn loop_updates_do_not_rebind_a_snapshot_read_after_the_guard() {
    let mut job = Request::new(include_bytes!("fixtures/checked_reductions.luaubc"), 1);
    let mut report = EngineReport::default();
    let plain = job.execute_with_report(&mut report).unwrap().source;
    for prototype in 0..4 {
        let row = report
            .functions
            .iter()
            .find(|r| r.prototype == prototype)
            .unwrap();
        assert_eq!(row.path, "region", "{row:?}");
    }
    let body = plain.split("local function previous(").nth(1).unwrap();
    assert!(body.contains("local v2 = v"), "{body}");
    assert!(body.contains("callback(v2, v)"), "{body}");
    job.analysis = true;
    job.settings = EngineOptions::from(DecompileOptions {
        emit_binding_provenance: true,
        ..Default::default()
    });
    let traced = job.execute().unwrap();
    assert_eq!(plain, traced.source);
    let bindings = traced.upvalue_analysis.unwrap().binding_provenance.unwrap();
    assert_eq!(bindings["summary"]["incomplete_lineages"], 0);
}

#[test]
fn while_headers_have_distinct_entry_and_back_edges_without_synthetic_instructions() {
    let mut job = Request::new(include_bytes!("fixtures/checked_while.luaubc"), 1);
    let mut report = EngineReport::default();
    let output = job.execute_with_report(&mut report).unwrap().source;
    assert_eq!(output.matches("while ").count(), 4, "{output}");
    assert!(output.contains("while callback() do"), "{output}");
    assert!(output.contains("p = p.child"), "{output}");
    assert_eq!(
        report
            .functions
            .iter()
            .filter(|f| f.prototype < 4 && f.path == "region")
            .count(),
        4
    );
    job.analysis = true;
    job.settings = EngineOptions::from(DecompileOptions {
        emit_binding_provenance: true,
        ..Default::default()
    });
    let artifact = job.execute().unwrap();
    assert_eq!(artifact.source, output);
    let trace = artifact
        .upvalue_analysis
        .unwrap()
        .binding_provenance
        .unwrap();
    assert_eq!(trace["summary"]["incomplete_lineages"], 0);
    let statements = trace["functions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["prototype"] == 0)
        .unwrap()["lifted_statements"]
        .as_array()
        .unwrap();
    assert_eq!(
        statements
            .iter()
            .flat_map(|s| s["instruction_pcs"].as_array().unwrap())
            .filter(|pc| **pc == 0)
            .count(),
        1
    );
}

#[test]
fn early_exits_are_explicit_and_keep_inner_and_outer_steps_separate() {
    let mut job = Request::new(include_bytes!("fixtures/checked_exits.luaubc"), 1);
    let mut report = EngineReport::default();
    let output = job.execute_with_report(&mut report).unwrap().source;
    assert_eq!(
        report
            .functions
            .iter()
            .filter(|r| r.prototype < 5 && r.path == "region")
            .count(),
        5
    );
    assert_eq!(
        output.lines().filter(|l| l.trim() == "break").count(),
        5,
        "{output}"
    );
    assert_eq!(
        output.lines().filter(|l| l.trim() == "continue").count(),
        2,
        "{output}"
    );
    let inner = output
        .split("local function nested")
        .nth(1)
        .unwrap()
        .split("local function skip")
        .next()
        .unwrap();
    assert!(
        inner.contains("\n\t\tend\n\t\tcallback(\"next\")"),
        "{inner}"
    );
    job.analysis = true;
    job.settings = EngineOptions::from(DecompileOptions {
        emit_binding_provenance: true,
        ..Default::default()
    });
    assert_eq!(job.execute().unwrap().source, output);
}

/// luau-compile --binary --fflags=false -O0 -g1 unused_nil.luau
#[test]
fn unused_nil_preserves_the_result_contract_of_neighboring_imports() {
    let mut job = Request::new(include_bytes!("fixtures/unused_nil_O0g1.luaubc"), 1);
    let mut report = EngineReport::default();
    let output = job.execute_with_report(&mut report).unwrap().source;
    assert!(report.functions.iter().all(|r| r.path == "region"));
    assert!(output.starts_with("local TweenService = game:GetService(\"TweenService\")\nlocal Types = require(script.Types)"),"{output}");
    assert_eq!(output.matches("callback()").count(), 1);
    job.analysis = true;
    job.settings = EngineOptions::from(DecompileOptions {
        emit_binding_provenance: true,
        ..Default::default()
    });
    let trace = job.execute().unwrap();
    assert_eq!(output, trace.source);
    let binding = trace.upvalue_analysis.unwrap().binding_provenance.unwrap();
    assert_eq!(binding["summary"]["incomplete_lineages"], 0);
}

/// luau-compile --binary --fflags=false -O2 -g2 module_imports.luau
#[test]
fn cfg_keeps_a_module_import_result_only_when_the_bytecode_requests_it() {
    let mut job = Request::new(include_bytes!("fixtures/module_imports.luaubc"), 1);
    let mut report = EngineReport::default();
    let output = job.execute_with_report(&mut report).unwrap().source;
    assert_eq!(report.functions[0].reason, "debug_ranges");
    assert_eq!(
        output.trim(),
        include_str!("fixtures/module_imports.luau")
            .replace("\r\n", "\n")
            .trim()
    );
    job.analysis = true;
    job.settings = EngineOptions::from(DecompileOptions {
        emit_binding_provenance: true,
        ..Default::default()
    });
    let artifact = job.execute().unwrap();
    assert_eq!(artifact.source, output);
    let trace = artifact
        .upvalue_analysis
        .unwrap()
        .binding_provenance
        .unwrap();
    assert_eq!(trace["summary"]["unlocated_final_bindings"], 0);
    assert_eq!(trace["summary"]["incomplete_lineages"], 0);
}

#[test]
fn a_zero_hash_allocation_preserves_bracketed_data_stores() {
    let mut job = Request::new(include_bytes!("fixtures/store_hash.luaubc"), 1);
    let source = job.execute().unwrap().source;
    assert_eq!(
        source.matches("[\"default\"] = \"last\"").count(),
        1,
        "{source}"
    );
    assert_eq!(source.matches(".default = \"last\"").count(), 1, "{source}");
    job.analysis = true;
    job.settings = EngineOptions::from(DecompileOptions {
        emit_binding_provenance: true,
        ..Default::default()
    });
    assert_eq!(source, job.execute().unwrap().source);
}

#[test]
fn conditional_constructor_roles_require_the_same_binding_and_the_present_arm() {
    let bytes = include_bytes!("fixtures/guarded_fields.luaubc");
    let mut job = Request::new(bytes, 1);
    let plain = job.execute().unwrap().source;
    assert!(
        plain.contains("function new(initial, rate, limit)"),
        "{plain}"
    );
    assert!(
        plain.contains("Limit = if limit ~= nil then limit else"),
        "{plain}"
    );
    assert!(plain.contains("local object = setmetatable({\n"), "{plain}");
    let different = plain.split("function changed(").nth(1).unwrap();
    assert!(different.starts_with("current, target,"), "{different}");
    assert!(
        !different.lines().next().unwrap().contains("limit"),
        "{different}"
    );
    job.analysis = true;
    job.settings = EngineOptions::from(DecompileOptions {
        emit_binding_provenance: true,
        ..Default::default()
    });
    let artifact = job.execute().unwrap();
    assert_eq!(artifact.source, plain);
    let report = artifact.upvalue_analysis.unwrap().name_inference.unwrap();
    let trace = report.to_string();
    for reason in [
        "defaulted_record_parameter",
        "initial_state_and_target",
    ] {
        assert!(trace.contains(reason), "{reason} missing");
    }
}

#[test]
fn checked_relations_spell_the_evaluation_order_and_keep_negation() {
    let job = Request::new(include_bytes!("fixtures/checked_order.luaubc"), 1);
    let mut report = EngineReport::default();
    let text = job.execute_with_report(&mut report).unwrap().source;
    for prototype in 0..=4 {
        assert!(
            report
                .functions
                .iter()
                .any(|f| f.prototype == prototype && f.path == "region"),
            "{report:?}"
        );
    }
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
        text.contains("return not (value.limit >= p.limit)"),
        "{text}"
    );
    assert!(
        text.contains("return table.unpack(list, 1, count)"),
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

#[test]
fn parallel_checked_lift_matches_serial_byte_for_byte() {
    let fixtures: &[(&str, &[u8])] = &[
        ("guarded_results", include_bytes!("fixtures/guarded_results.luaubc")),
        ("checked_branches", include_bytes!("fixtures/checked_branches.luaubc")),
    ];
    let pool1 = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .stack_size(8 << 20)
        .build()
        .unwrap();
    let pool4 = rayon::ThreadPoolBuilder::new()
        .num_threads(4)
        .stack_size(8 << 20)
        .build()
        .unwrap();
    for &(name, bytes) in fixtures {
        for trace in [false, true] {
            let mut job = Request::new(bytes, 1);
            job.analysis = trace;
            job.settings = EngineOptions::from(DecompileOptions {
                emit_binding_provenance: trace,
                ..Default::default()
            });
            job.settings.engine = Engine::Adaptive;
            let (serial, serial_report) = pool1.install(|| {
                let mut report = EngineReport::default();
                let out = job.execute_with_report(&mut report).unwrap();
                (out, report)
            });
            for _ in 0..3 {
                let (parallel, parallel_report) = pool4.install(|| {
                    let mut report = EngineReport::default();
                    let out = job.execute_with_report(&mut report).unwrap();
                    (out, report)
                });
                assert_eq!(parallel.source, serial.source, "{name} trace={trace}");
                assert_eq!(
                    parallel.upvalue_analysis, serial.upvalue_analysis,
                    "{name} trace={trace}"
                );
                assert_eq!(
                    parallel_report
                        .functions
                        .iter()
                        .map(|r| (r.prototype, r.path, r.reason))
                        .collect::<Vec<_>>(),
                    serial_report
                        .functions
                        .iter()
                        .map(|r| (r.prototype, r.path, r.reason))
                        .collect::<Vec<_>>(),
                    "{name} trace={trace}"
                );
            }
        }
    }
}
