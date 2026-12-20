//! Binding-level audit of compiler-recorded names, generated only with analysis.
use std::collections::{BTreeMap, BTreeSet};

use ast::{BindingOrigin, LocalRw, RcLocal, SourceBinding, Traverse};
use serde_json::{json, Value};

pub(crate) fn naming_report(report: ast::refine_names::Report, legacy: ast::naming_evidence::Report) -> Value {
    let final_ids: BTreeSet<_> = report.bindings.iter().map(|binding| binding.id).collect();
    let legacy_candidates = json!({
        "enabled": legacy.enabled,
        "contract": "Hint proposals accepted by legacy rules, including losing and subsequently invalidated hints. Evidence does not change selection or transfer between bindings. Pre-candidate conflicting facts may be refused by the rule.",
        "limits": {"bindings": ast::naming_evidence::BINDING_LIMIT, "candidates_per_binding": ast::naming_evidence::CANDIDATE_LIMIT, "name_bytes": ast::naming_evidence::NAME_BYTE_LIMIT},
        "candidate_attempts": legacy.candidate_attempts, "omitted_attempts": legacy.omitted_attempts,
        "binding_budget_exhausted": legacy.binding_budget_exhausted,
        "rows": legacy.bindings.into_iter().map(|binding| json!({
            "binding_id": format!("b{}", binding.id),
            "final_binding_present": final_ids.contains(&binding.id),
            "selected_hint": binding.selected_hint.map(|(name, priority)| json!({
                "name": name, "priority": priority, "tier": ast::NameTier::from_priority(priority).as_str(),
                "weak": ast::NameTier::from_priority(priority) == ast::NameTier::TypeFallback,
            })),
            "invalidations": binding.invalidations, "truncated": binding.truncated,
            "candidates": binding.candidates.into_iter().map(|candidate| json!({
                "name": candidate.name, "priority": candidate.priority, "reason": candidate.rule,
                "rule_site": {"file": candidate.file, "line": candidate.line, "column": candidate.column},
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    });
    json!({
        "schema_version": 2, "phase": "final_binding_graph",
        "evidence": "inferred roles, except explicitly recorded_source_binding candidates",
        "priority": "ordinal rule priority, not a probability or effect proof",
        "legacy_coverage": "bounded proposals and invalidations, keyed by pre-cleanup stable binding identity",
        "legacy_candidates": legacy_candidates,
        "api_naming_metadata": {"version": ast::naming_api::VERSION,
            "compiler_commit": ast::naming_api::COMPILER_COMMIT, "source_path": ast::naming_api::SOURCE_PATH,
            "contract": "inferred positional roles for exact syntactic API members; no runtime callee, type, effect or totality proof"},
        "roblox_naming_metadata": {"version": ast::naming_api::ROBLOX_VERSION,
            "source": ast::naming_api::ROBLOX_SOURCE, "contract": "curated names only; no runtime type or callee proof"},
        "type_evidence_contract": "Bytecode annotations/tags are compiler-recorded representations, not evidence that an author wrote the same annotation. API and usage names are inferred roles; no complex source aliases or generics are invented.",
        "limits": {"nodes": 100000, "bindings": 50000, "depth": 256, "candidates_per_binding": 24, "propagation_rounds": 4},
        "visited_nodes": report.visited_nodes, "bindings": report.binding_count,
        "scopes": report.scope_count, "renamed": report.renamed, "conflicts": report.conflicts,
        "unresolved_calls": report.unresolved_calls, "refused_edges": report.refused_edges,
        "budget_exhausted": report.budget_exhausted,
        "rows": report.bindings.into_iter().map(|binding| json!({
            "binding_id": format!("b{}", binding.id), "before": binding.before,
            "after": binding.after, "kind": binding.kind, "scope": binding.scope,
            "name_tier": binding.name_tier.as_str(), "weak_name": binding.name_tier == ast::NameTier::TypeFallback,
            "status": binding.status,
            "type_evidence": binding.type_evidence.into_iter().map(|e| json!({
                "representation": e.representation, "origin": e.origin, "semantic_proof": false,
            })).collect::<Vec<_>>(),
            "candidates": binding.candidates.into_iter().map(|c| json!({
                "name": c.name, "priority": c.priority, "reason": c.reason, "witness": c.witness,
                "from_binding": c.from_binding.map(|id| format!("b{id}")),
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    })
}

/// Keep only committed synthetic locals from the function bodies actually
/// selected for printing. A later coalescing can remove a temp or attach
/// real storage ancestry, in which case the synthetic ID is not its origin.
fn condition_evaluations(
    traces: &[Box<cfg::provenance::FunctionTrace>],
    locals: &BTreeMap<u64, RcLocal>,
) -> Option<ast::local_producers::Pass> {
    use ast::local_producers::{Ledger, Pass, Role};
    let mut ledger = Ledger::default();
    let ids = traces.iter().flat_map(|trace| trace.condition_evaluations.iter().copied()).collect::<BTreeSet<_>>();
    for id in ids {
        let Some(local) = locals.get(&id) else { continue };
        let metadata = local.0.lock();
        if metadata.3.is_none() && metadata.2.is_empty() {
            ledger.record(local, Role::ConditionEvaluation);
        }
    }
    let introduced_locals = ledger.records.len() + ledger.omitted_records;
    (introduced_locals != 0).then_some(Pass {
        pass: "condition_evaluations",
        rewrite_model: "retained-condition-evaluation-v1",
        introduced_locals,
        ledger,
    })
}

pub(crate) fn provenance_report(
    traces: Vec<Box<cfg::provenance::FunctionTrace>>,
    redirected_inputs: &BTreeMap<u64, u64>,
    body: &mut ast::Block,
    emission_map: ast::emission_map::EmissionMap,
    mut local_producers: Vec<ast::local_producers::Pass>,
    call_origins: ast::call_origins::Report,
    input: &dyn Fn(usize, usize) -> usize,
) -> (Value, Option<Value>) {
    let id = |id| format!("b{id}");
    let ids = |items: &[u64]| items.iter().map(|&item| id(item)).collect::<Vec<_>>();
    let mut locals = BTreeMap::new();
    collect(body, &mut locals, &mut BTreeSet::new());
    let conditions = condition_evaluations(&traces, &locals).map(|pass| {
        let report = json!({"model": pass.rewrite_model, "introduced_locals": pass.introduced_locals,
            "introduced_bindings": pass.ledger});
        local_producers.push(pass);
        report
    });
    // Only diagnostic IDs change, after emission. An unmatched identity
    // remains visible in unknown_origins and marks the lineage incomplete.
    if !redirected_inputs.is_empty() {
        for local in locals.values() {
            if let Some(lineage) = &mut local.0.lock().3 {
                let mut changed = false;
                for origin in &mut lineage.definitions {
                    if let Some(&new) = redirected_inputs.get(origin) {
                        *origin = new;
                        changed = true;
                    }
                }
                if changed {
                    lineage.definitions.sort_unstable();
                    lineage.definitions.dedup();
                }
            }
        }
    }
    let value_provenance = crate::value_provenance::report(&traces, &locals, &emission_map, &local_producers);
    let mut emitted_by_origin: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    let mut emitted = Vec::new();
    let mut known_origins = BTreeSet::new();
    let mut select_origins = BTreeSet::new();
    for trace in &traces {
        known_origins.extend(trace.registers.keys().copied());
        known_origins.extend(trace.definitions.keys().copied());
        select_origins.extend(trace.selects.iter().map(|select| select.binding));
    }
    let mut unlocated = 0;
    let mut incomplete = 0;
    let emitted_ids: BTreeSet<_> = emission_map.bindings.iter().map(|item| item.binding_id).collect();
    let token_count = emission_map.bindings.len();
    let annotation_count = emission_map.annotations.len();
    let opaque_count = emission_map.opaque_regions.len();
    let omitted_count = emission_map.omitted_occurrences;
    let span = |span: ast::formatter::SourceSpan| {
        let position = |p: ast::formatter::SourcePosition| json!({
            "byte_offset": p.byte_offset, "line_one_based": p.line_one_based, "column_one_based": p.column_one_based,
        });
        json!({"start": position(span.start), "end": position(span.end)})
    };
    let (mut search_regions, search_truncated) = ast::reconstruction_search::report();
    for region in &mut search_regions {
        region.start_pc = input(region.caller_prototype, region.start_pc);
        region.end_pc_exclusive = input(region.caller_prototype, region.end_pc_exclusive);
    }
    // A call put back in place of a copy took its instructions.
    search_regions.retain(|region| region.start_pc < region.end_pc_exclusive);
    let reconstructed_calls = json!({
        "schema_version": 2, "model": "committed-call-reconstruction-events-v2",
        "event_limit": ast::call_origins::EVENT_LIMIT,
        "occurrence_limit": ast::emission_map::CALL_OCCURRENCE_LIMIT,
        "callees_limit": ast::call_origins::CALLEE_LIMIT,
        "search_hints": {
            "regions": search_regions, "truncated": search_truncated,
            "pc_limit": ast::reconstruction_search::PC_LIMIT,
            "region_limit": ast::reconstruction_search::REGION_LIMIT,
            "contract": "Shared input instruction lines prioritize helper comparisons within a caller prototype. PC intervals can include auxiliary words. All rivals still require structural/capture/arity proofs. These hints do not map an emitted call to an original source callsite.",
        },
        "events": call_origins.events,
        "omitted_events": call_origins.omitted_events,
        "omitted_callee_registrations": call_origins.omitted_callee_registrations,
        "omitted_occurrences": emission_map.omitted_reconstructed_calls,
        "occurrences": emission_map.reconstructed_calls.into_iter().map(|item| json!({
            "event_id": item.event_id, "span": span(item.span),
            "current_callee_binding": item.current_callee_binding.map(id),
        })).collect::<Vec<_>>(),
        "contract": "Producer events record committed call creation, not original source callsites or a final equivalence certificate. Callee prototype identity is separate from caller instruction origin, which remains unknown. AST copies may emit the same event more than once. No occurrence means removed, replaced, opaque or omitted; absence does not identify which. New Call construction starts unattributed. Events never transfer source/SSA/close/capture evidence.",
    });
    let output_map = json!({
        "schema_version": 1, "model": "final-emission-binding-spans-v1",
        "contract": "Exact final identifier spans reference stable final binding IDs. Follow a binding's lineage to SSA definitions and their lifted statement PC sets for storage ancestry only; those sets are not precise producer PCs for an individual use. No value, close, purity or source-equality proof is inferred.",
        "positions": "Half-open UTF-8 byte offsets; lines and Unicode-scalar columns are one-based; tabs count as one column.",
        "limits": {"occurrences": ast::emission_map::OCCURRENCE_LIMIT, "annotation_text_bytes": ast::emission_map::ANNOTATION_BYTE_LIMIT},
        "omitted_occurrences": omitted_count,
        "bindings": emission_map.bindings.into_iter().map(|item| json!({
            "binding_id": id(item.binding_id), "role": item.role, "span": span(item.span),
        })).collect::<Vec<_>>(),
        "annotations": emission_map.annotations.into_iter().map(|item| {
            let mut row = json!({
                "classification": "emitter_annotation", "text": item.text, "text_truncated": item.truncated,
                "span": span(item.span), "instruction_origin": "unknown",
            });
            if let Some(text) = item.displayed_text { row["displayed_text"] = json!(text); }
            row
        }).collect::<Vec<_>>(),
        "opaque_regions": emission_map.opaque_regions.into_iter().map(|item| json!({
            "reason": item.reason, "span": span(item.span),
        })).collect::<Vec<_>>(),
        "limitations": "Implicit method receiver declarations have no identifier token. Display fallbacks are explicit opaque regions. An absent token is not evidence of dead code, inlining or synthesis. An annotation's text is not promoted to a verified source/proof claim.",
    });
    // Only a committed introduction explains a missing input identity.
    // Retain the original unlocated count and leave the SSA ancestry empty.
    let mut producer_bindings = BTreeMap::new();
    let mut producer_omissions = 0;
    for pass in &local_producers {
        producer_omissions += pass.ledger.omitted_records;
        for (record, producer) in pass.ledger.records.iter().enumerate() {
            producer_bindings.insert(producer.binding_id.as_str(), (pass.pass, record));
        }
    }
    let producer_count = producer_bindings.len();
    let mut unlocated_with_emitter_record = 0usize;
    let bindings_without_tokens = locals.keys().filter(|id| !emitted_ids.contains(id)).count();
    for (binding, local) in locals {
        let local = local.0.lock();
        let key = id(binding);
        let producer = producer_bindings.get(key.as_str());
        let mut row = if let Some(lineage) = &local.3 {
            for &origin in &lineage.definitions { emitted_by_origin.entry(origin).or_default().push(binding); }
            let missing = lineage.definitions.iter().filter(|origin| !known_origins.contains(origin)).copied().collect::<Vec<_>>();
            incomplete += usize::from(lineage.incomplete || !missing.is_empty());
            json!({"binding_id": key, "name": local.0, "lineage": ids(&lineage.definitions),
                "incomplete": lineage.incomplete || !missing.is_empty(), "unknown_origins": ids(&missing),
                "has_conditional_result_ancestry": lineage.definitions.iter().any(|origin| select_origins.contains(origin)),
                "recorded_source_origins": local.2.iter().map(|b| origin_json(&b.origin)).collect::<Vec<_>>(),
            })
        } else {
            unlocated += 1;
            unlocated_with_emitter_record += usize::from(producer.is_some());
            json!({"binding_id": key, "name": local.0, "lineage": [],
                "incomplete": true, "reason": "unattributed_or_synthesized_after_ssa"})
        };
        if let Some((pass, record)) = producer {
            row["emitter_introduction"] = json!({"pass": pass, "record": record});
        }
        emitted.push(row);
    }
    let mapping = |origin| emitted_by_origin.get(&origin).map(|bindings| ids(bindings)).unwrap_or_default();
    let mut source_sites = 0;
    let mut source_sites_with_pc = 0;
    let mut definition_count = 0;
    let mut mapped_definitions = 0;
    let mut dropped_records = 0;
    let mut select_count = 0;
    let functions = traces.into_iter().map(|trace| {
        source_sites += trace.lifted.len();
        source_sites_with_pc += trace.lifted.values().filter(|site| !site.pcs.is_empty()).count();
        definition_count += trace.definitions.len();
        mapped_definitions += trace.definitions.keys().filter(|definition| emitted_by_origin.contains_key(definition)).count();
        dropped_records += trace.dropped_records;
        select_count += trace.selects.len();
        json!({
            "function_id": trace.function_id, "prototype": trace.prototype,
            "instruction_count": trace.instruction_count,
            "dropped_records": trace.dropped_records,
            "registers": trace.registers.values().map(|r| json!({"id": id(r.id), "slot": r.slot, "kind": r.kind,
                "source_bindings": r.source_bindings.iter().map(|b| json!({"name": b.name, "origin": origin_json(&b.origin)})).collect::<Vec<_>>(),
                "final_bindings": mapping(r.id),
            })).collect::<Vec<_>>(),
            "lifted_statements": trace.lifted.values().map(|s| json!({
                "block": s.block, "statement_index": s.index, "instruction_pcs": s.pcs, "source_lines": s.lines,
                "kind": s.kind, "read_registers": ids(&s.read_registers), "written_registers": ids(&s.written_registers),
            })).collect::<Vec<_>>(),
            "definitions": trace.definitions.values().map(|d| json!({"id": id(d.id), "kind": d.kind,
                "original_register": id(d.register), "block": d.block, "statement_index": d.statement,
                "write_index": d.write_index, "dependencies": ids(&d.dependencies),
                "source_bindings": d.source_bindings.iter().map(|b| json!({"name": b.name, "origin": origin_json(&b.origin)})).collect::<Vec<_>>(),
                "final_bindings": mapping(d.id),
                "status": if emitted_by_origin.contains_key(&d.id) { "mapped_storage_ancestry" } else { "no_final_binding_mapping" },
            })).collect::<Vec<_>>(),
            "local_maps": trace.maps.iter().map(|m| json!({"phase": m.phase, "from": id(m.from), "to": id(m.to)})).collect::<Vec<_>>(),
            "value_origins": trace.values.iter().map(|v| json!({"id": v.id,
                "block": v.block, "statement_index": v.statement, "path": v.path,
                "kind": v.kind, "binding_id": v.binding.map(id), "children": v.children,
                "relation": "initial_ssa_value_in_instruction_cluster"})).collect::<Vec<_>>(),
            "inline_events": trace.inlines.iter().map(|e| json!({"phase": e.phase,
                "producer": id(e.producer), "consumer_bindings": ids(&e.consumer_bindings),
                "site_kind": e.site_kind, "exact_final_value_mapping": false})).collect::<Vec<_>>(),
            "conditional_results": trace.selects.iter().map(|s| json!({"phase": s.phase,
                "proof": "two_arm_private_block_join", "branch": s.branch, "join": s.join,
                "binding_id": id(s.binding), "condition_bindings": ids(&s.condition_bindings),
                "then_predecessor": s.then_predecessor, "else_predecessor": s.else_predecessor,
                "then_value": id(s.then_value), "else_value": id(s.else_value), "final_bindings": mapping(s.binding),
            })).collect::<Vec<_>>(),
            "pre_destruct_bindings": ids(&trace.pre_destruct_bindings),
            "post_destruct_bindings": ids(&trace.post_destruct_bindings),
        })
    }).collect::<Vec<_>>();
    let report = json!({"schema_version": 1, "model": "ssa-storage-lineage-v1",
        "limits": {"records_per_function": cfg::provenance::RECORD_LIMIT, "ancestry_per_binding": ast::BindingLineage::LIMIT},
        "origin_granularity": "input instruction clusters per lifted statement and SSA definition write slot; exact final identifier spans link to binding storage ancestry, not nested value producer PCs",
        "contract": "Diagnostic ancestry only. Storage coalescing is not value/source-binding equality. No close, ownership, purity or totality certificate is created or transferred by this trace.",
        "summary": {"functions": functions.len(), "lifted_statements": source_sites, "statements_with_pc": source_sites_with_pc,
            "definitions": definition_count, "definitions_with_final_binding_ancestry": mapped_definitions,
            "final_bindings": emitted.len(), "unlocated_final_bindings": unlocated, "incomplete_lineages": incomplete,
            "unlocated_with_emitter_record": unlocated_with_emitter_record,
            "unlocated_without_emitter_record": unlocated - unlocated_with_emitter_record,
            "conditional_result_records": select_count, "dropped_records": dropped_records,
            "identifier_spans": token_count, "annotation_spans": annotation_count,
            "opaque_output_regions": opaque_count, "omitted_output_occurrences": omitted_count,
            "bindings_without_identifier_tokens": bindings_without_tokens},
        "local_producers": {
            "schema_version": 1, "model": "committed-emitter-local-introductions-v1",
            "records_per_pass": ast::local_producers::RECORD_LIMIT,
            "recorded_introductions": producer_count, "omitted_records": producer_omissions,
            "passes": local_producers,
            "contract": "Explicit committed introductions keyed by final storage identity and linked to exact emitted identifier spans. Input instruction/value ancestry remains unknown unless separately recorded. No source/debug, SSA, close, ownership or effect evidence is copied to these locals. Missing records, including budget omissions and uninstrumented passes, never prove an input local or compiler temporary.",
        },
        "functions": functions, "final_bindings": emitted,
        "output_map": output_map,
        "call_reconstruction": reconstructed_calls,
        "value_provenance": value_provenance,
        "limitations": "Exact final value identity is invalidated by uninstrumented rewrites. Input nested values and committed SSA inline events remain recorded; output regions carry bounded dependency ancestry or explicit unknown. No ancestry is an effect, source-identity, capture or lifetime proof.",
    });
    (report, conditions)
}

fn collect(
    block: &mut ast::Block,
    locals: &mut BTreeMap<u64, RcLocal>,
    protos: &mut BTreeSet<usize>,
) {
    for statement in block.iter_mut() {
        for local in statement.values() {
            locals.insert(local.stable_id(), local.clone());
        }
        statement.post_traverse_rvalues(&mut |value| -> Option<()> {
            if let ast::RValue::Closure(closure) = value {
                let mut function = closure.function.lock();
                if let Some(proto) = function.bytecode_proto_id {
                    protos.insert(proto);
                }
                for parameter in &function.parameters {
                    locals.insert(parameter.stable_id(), parameter.clone());
                }
                collect(&mut function.body, locals, protos);
            }
            None
        });
        match statement {
            ast::Statement::If(branch) => {
                collect(&mut branch.then_block.lock(), locals, protos);
                collect(&mut branch.else_block.lock(), locals, protos);
            }
            ast::Statement::While(loop_) => collect(&mut loop_.block.lock(), locals, protos),
            ast::Statement::Repeat(loop_) => collect(&mut loop_.block.lock(), locals, protos),
            ast::Statement::NumericFor(loop_) => collect(&mut loop_.block.lock(), locals, protos),
            ast::Statement::GenericFor(loop_) => collect(&mut loop_.block.lock(), locals, protos),
            _ => {}
        }
    }
}

fn origin_json(origin: &BindingOrigin) -> Value {
    match origin {
        BindingOrigin::DebugLocal {
            prototype,
            register,
            start_pc,
            end_pc,
        } => json!({
            "kind": "debug_local", "prototype": prototype, "register": register,
            "start_pc": start_pc, "end_pc": end_pc,
        }),
        BindingOrigin::DebugUpvalue { prototype, slot } => json!({
            "kind": "debug_upvalue", "prototype": prototype, "slot": slot,
        }),
        BindingOrigin::Function { prototype } => {
            json!({"kind": "function_name", "prototype": prototype})
        }
    }
}

pub(crate) fn audit(
    chunk: &crate::deserializer::chunk::Chunk,
    body: &mut ast::Block,
    functions: &[crate::upvalue_analysis::FunctionUpvalueAnalysis],
) -> Value {
    let mut locals = BTreeMap::new();
    let mut emitted_protos = BTreeSet::from([chunk.main]);
    collect(body, &mut locals, &mut emitted_protos);
    let mut mapped: BTreeMap<SourceBinding, Vec<Value>> = BTreeMap::new();
    let mut emitted_bindings = Vec::new();
    for (id, local) in locals {
        let local = local.0.lock();
        let chosen = local.source_name();
        for binding in &local.2 {
            mapped.entry(binding.clone()).or_default().push(json!({
                "binding_id": format!("b{id}"), "emitted_name": local.0,
                "chosen_source_name": chosen,
                "exact_spelling": chosen == Some(binding.name.as_str()) && local.0.as_deref() == chosen,
            }));
        }
        emitted_bindings.push(json!({"binding_id": format!("b{id}"), "name": local.0,
            "name_provenance": if chosen.is_some() { "recorded" } else if local.2.is_empty() { "inferred_or_generated" } else { "ambiguous" },
            "origins": local.2.iter().map(|b| origin_json(&b.origin)).collect::<Vec<_>>() }));
    }
    let mut records = Vec::new();
    let mut record = |prototype: usize, index: usize, origin: BindingOrigin| {
        let bytes = index.checked_sub(1).and_then(|i| chunk.string_table.get(i));
        let valid_name = bytes
            .and_then(|raw| std::str::from_utf8(raw).ok())
            .filter(|name| ast::valid_source_name(name));
        let binding = valid_name.map(|name| SourceBinding {
            origin: origin.clone(),
            name: name.to_string(),
        });
        let mut emitted = binding
            .as_ref()
            .and_then(|b| mapped.get(b))
            .cloned()
            .unwrap_or_default();
        if matches!(origin, BindingOrigin::Function { .. }) && emitted.is_empty() {
            if let Some(name) = valid_name {
                for function in functions.iter().filter(|f| f.proto_id == prototype) {
                    for occurrence in &function.occurrences {
                        if let Some(display) = &occurrence.display_name {
                            if display == name
                                || display.ends_with(&format!(".{name}"))
                                || display.ends_with(&format!(":{name}"))
                            {
                                emitted.push(json!({"function_id": function.function_id,
                                    "occurrence_id": occurrence.occurrence_id,
                                    "mapping_kind": "named_function_occurrence", "emitted_name": display,
                                    "chosen_source_name": name, "exact_spelling": true,
                                    "span": occurrence.span}));
                            }
                        }
                    }
                }
            }
        }
        let reason = if valid_name.is_none() {
            "invalid_source_name"
        } else if !emitted_protos.contains(&prototype) {
            "prototype_not_emitted"
        } else if emitted.is_empty() {
            "no_proven_binding_mapping"
        } else if emitted.iter().all(|b| b["chosen_source_name"].is_null()) {
            "conflicting_source_bindings"
        } else {
            "mapped"
        };
        records.push(json!({"origin": origin_json(&origin),
            "recorded_name": bytes.map(|b| String::from_utf8_lossy(b).into_owned()),
            "status": reason, "emitted_bindings": emitted}));
    };
    for (prototype, function) in chunk.functions.iter().enumerate() {
        if function.function_name != 0 {
            record(
                prototype,
                function.function_name,
                BindingOrigin::Function { prototype },
            );
        }
        for local in &function.debug_locals {
            record(
                prototype,
                local.name_index,
                BindingOrigin::DebugLocal {
                    prototype,
                    register: local.register,
                    start_pc: local.start_pc,
                    end_pc: local.end_pc,
                },
            );
        }
        for (slot, &index) in function.debug_upvalue_name_indices.iter().enumerate() {
            record(
                prototype,
                index,
                BindingOrigin::DebugUpvalue { prototype, slot },
            );
        }
    }
    let mapped_count = records.iter().filter(|r| r["status"] == "mapped").count();
    json!({"schema_version": 1, "recorded_names": records.len(), "mapped_names": mapped_count,
        "unmapped_names": records.len() - mapped_count, "records": records, "bindings": emitted_bindings})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_surviving_condition_bindings_without_input_ancestry_are_reported() {
        let kept = RcLocal::default();
        let removed = RcLocal::default();
        let merged = RcLocal::default();
        merged.record_definition_lineage();
        let locals = BTreeMap::from([
            (kept.stable_id(), kept.clone()),
            (merged.stable_id(), merged.clone()),
        ]);
        let mut t = Box::new(cfg::provenance::FunctionTrace::new(0, "root:p0".into()));
        t.condition_evaluation(&merged);
        t.condition_evaluation(&removed);
        t.condition_evaluation(&kept);
        let pass = condition_evaluations(&[t], &locals).unwrap();
        assert_eq!(pass.introduced_locals, 1);
        assert_eq!(pass.ledger.records[0].binding_id, format!("b{}", kept.stable_id()));
        assert!(condition_evaluations(&[], &locals).is_none());
    }
}
