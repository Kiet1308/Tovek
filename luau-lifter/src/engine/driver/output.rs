//! Read-only emission and optional artifact reconciliation. No failed
//! writer can publish a partial source map or a reconstruction report.

use super::{Context, finalize::Presentation, link::Lineage};
use crate::{DecompileArtifact, DecompileFailure, source_recovery, upvalue_analysis};

pub(super) struct Printed {
    pub source: String,
    source_occurrences: Vec<ast::formatter::ClosureSourceOccurrence>,
    emission_map: ast::emission_map::EmissionMap,
}

pub(super) fn write(
    ctx: &Context<'_, '_>,
    body: &ast::Block,
    output_limit: usize,
) -> Result<Printed, DecompileFailure> {
    let options = ctx.options;
    let emit_upvalue_analysis = ctx.request.analysis;
    let total_instructions = ctx.facts.pc_count;
    let (out, source_occurrences, emission_map) = {
        ptime!(S_FORMAT);
        let mut output = crate::engine::budget::Output::new(
            total_instructions.saturating_mul(24).max(256),
            output_limit,
        );
        let group_empty_tables = !ctx.request.settings.no_table_hint_parens;
        let (occurrences, emission_map) = if emit_upvalue_analysis {
            ast::formatter::write_with_emission_map_table_hints(
                body,
                &mut output,
                Default::default(),
                options.emit_binding_provenance,
                options.compact_annotations,
                group_empty_tables,
            )
            .map_err(|_| output.error())?
        } else {
            ast::formatter::Formatter::format_with_table_hints(
                body,
                &mut output,
                Default::default(),
                group_empty_tables,
            )
            .map_err(|_| output.error())?;
            (Vec::new(), Default::default())
        };
        (output.source, occurrences, emission_map)
    };
    Ok(Printed {
        source: out,
        source_occurrences,
        emission_map,
    })
}

pub(super) fn assemble(
    ctx: &Context<'_, '_>,
    mut body: ast::Block,
    printed: Printed,
    raw_upvalue_analysis: Option<upvalue_analysis::RawUpvalueAnalysis>,
    lineage: Lineage,
    legacy_naming: ast::naming_evidence::Report,
    presentation: Presentation,
    call_origins: ast::call_origins::Scope,
) -> DecompileArtifact {
    let Printed {
        source: out,
        source_occurrences,
        emission_map,
    } = printed;
    let Lineage {
        linked_upvalue_bindings,
        traces,
    } = lineage;
    let Presentation {
        local_producers,
        name_inference,
        conditional_lowering,
        evaluation_order,
        materialize_vectors,
        table_open_list_snapshots,
    } = presentation;
    let options = ctx.options;
    let capture_effects = ctx.facts.input_captures.as_ref().unwrap_or(&ctx.facts.captures);
    let chunk = &ctx.facts.chunk;
    let upvalue_analysis = raw_upvalue_analysis.map(|raw| {
        let mut analysis = upvalue_analysis::reconcile_bindings(
            raw,
            &linked_upvalue_bindings,
            &out,
            &source_occurrences,
        );
        // The name audits are detailed reports, as binding provenance
        // is: a sidecar holds the upvalue facts a tool asks for.
        if options.emit_binding_provenance {
            analysis.source_recovery = Some(source_recovery::audit(
                chunk,
                &mut body,
                &analysis.functions,
            ));
            analysis.name_inference = Some(source_recovery::naming_report(
                name_inference,
                legacy_naming,
            ));
        }
        analysis.capture_effects = Some(capture_effects.report());
        analysis.conditional_lowering = conditional_lowering;
        analysis.evaluation_order = evaluation_order;
        analysis.materialize_vectors = materialize_vectors;
        analysis.table_open_list_snapshots = table_open_list_snapshots;
        let introduced = |name: &str| {
            let pass = local_producers.iter().find(|pass| pass.pass == name)?;
            Some(serde_json::json!({
                "model": pass.rewrite_model,
                "introduced_locals": pass.introduced_locals,
                "introduced_bindings": pass.ledger,
            }))
        };
        analysis.call_receivers = introduced("call_receivers");
        analysis.called_literals = introduced("called_literals");
        if options.emit_binding_provenance {
            let (provenance, conditions) = source_recovery::provenance_report(
                traces
                    .bodies
                    .into_iter()
                    .flatten()
                    .map(|mut trace| {
                        ctx.facts.restored.locate(&mut trace);
                        trace
                    })
                    .collect(),
                &traces.redirected,
                &mut body,
                emission_map,
                local_producers,
                call_origins.take_report(),
                &|prototype, pc| ctx.facts.restored.origin(prototype, pc),
            );
            analysis.binding_provenance = Some(provenance);
            analysis.condition_evaluations = conditions;
        }
        analysis
    });
    DecompileArtifact {
        source: out,
        upvalue_analysis,
    }
}
