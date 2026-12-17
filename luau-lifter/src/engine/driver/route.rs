//! Choose a single function implementation before general lifting.

use super::super::{
    analysis,
    ir::*,
    plan,
    present::{
        self,
        emit::{self, Materialized},
    },
    verify,
};
use crate::op_code::OpCode::*;

#[derive(Default)]
pub(super) struct Workspace<'a> {
    analysis: analysis::Workspace<'a>,
    planner: plan::Workspace,
    verifier: verify::Workspace,
}

/// Reject expensive general cases by opcode before allocating an SSA arena.
pub(super) fn lower<'a>(
    context: &super::Context<'a, '_>,
    workspace: &mut Workspace<'a>,
    function: usize,
    lines: &[Option<u32>],
    static_name: Option<&str>,
    id_base: u64,
) -> Result<Materialized, Issue> {
    use Refusal::{Budget, Unsupported};
    let facts = context.facts;
    let proto = &facts.chunk.functions[function];
    if facts.inlined[function] || facts.contains_copies[function] {
        return Err(Pc(0).issue(Unsupported("helper_region")));
    }
    if !proto.debug_locals.is_empty()
        || !proto.debug_upvalue_name_indices.is_empty()
        || proto
            .type_info
            .as_ref()
            .is_some_and(|t| !t.local_types.is_empty())
    {
        return Err(Pc(0).issue(Unsupported("debug_ranges")));
    }
    if !analysis::fits_direct(proto) {
        return Err(Pc(0).issue(Budget("direct_frame")));
    }
    for (i, &insn) in proto.instructions.iter().enumerate() {
        let reason = match opcode(insn) {
            LOP_FASTPCALL => "builtin_fallback",
            _ => continue,
        };
        return Err(Pc(i as u32).issue(Unsupported(reason)));
    }
    let _profile = ast::telemetry::Span::new("REGION_PLAN");
    workspace
        .analysis
        .with_output(ProtoId(function as u32), proto, |ir| {
            let mut proposed = plan::propose_in(ir, &mut workspace.planner)?;
            proposed.preserve_closures(ir, facts, context.retained_calls())?;
            proposed.preserve_layout(ir, lines);
            let evaluation = Evaluation {
                stable_builtins: present::standard_libraries(context.options, &context.globals),
                readonly: facts
                    .captures
                    .readonly
                    .get(function)
                    .map_or(&[], Vec::as_slice),
            };
            proposed.arrange(ir, evaluation, lines)?;
            proposed.check_cost(ir, lines)?;
            let checked = {
                let _profile = ast::telemetry::Span::new("VERIFY_PLAN");
                verify::check_in(ir, proposed, evaluation, &mut workspace.verifier)?
            };
            // No local is allocated until a plan passes. Save the allocator so
            // synthetic register identities in a trace cannot affect the next job.
            let outer = ast::current_local_id();
            ast::set_local_id_base(id_base);
            let emitted = emit::emit(
                &checked,
                &facts.chunk,
                lines,
                static_name,
                context.options.emit_binding_provenance,
                facts.chunk.version == 9 && facts.globals.sized_by_stores,
            );
            ast::set_local_id_base(outer);
            checked.recycle(&mut workspace.planner);
            emitted
        })
}
