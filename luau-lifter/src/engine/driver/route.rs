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

/// Reject expensive general cases by opcode before allocating an SSA arena.
pub(super) fn lower(
    context: &super::Context<'_, '_>,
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
    if proto.instructions.len() > 192 || proto.max_stack_size > 64 {
        return Err(Pc(0).issue(Budget("direct_frame")));
    }
    for (i, &insn) in proto.instructions.iter().enumerate() {
        let reason = match opcode(insn) {
            LOP_FORGPREP | LOP_FORGPREP_INEXT | LOP_FORGPREP_NEXT | LOP_FORGLOOP | LOP_FORNPREP
            | LOP_FORNLOOP | LOP_JUMPBACK => "loop",
            LOP_NEWTABLE | LOP_DUPTABLE | LOP_SETLIST => "constructor",
            LOP_FASTPCALL => "builtin_fallback",
            _ => continue,
        };
        return Err(Pc(i as u32).issue(Unsupported(reason)));
    }
    let _profile = ast::telemetry::Span::new("REGION_PLAN");
    let ir = analysis::for_output(ProtoId(function as u32), proto)?;
    let mut proposed = plan::propose(&ir)?;
    proposed.preserve_closures(&ir, facts)?;
    proposed.preserve_layout(&ir, lines);
    proposed.check_cost(&ir, lines)?;
    let checked = {
        let _profile = ast::telemetry::Span::new("VERIFY_PLAN");
        let stable = present::standard_libraries(context.options, &context.globals);
        verify::check_with_imports(&ir, proposed, stable)?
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
    );
    ast::set_local_id_base(outer);
    emitted
}
