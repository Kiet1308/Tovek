//! What the jumps were in the source. Until the part is there: a function
//! without any.

use super::*;

#[derive(Default)]
pub(in crate::engine) struct Workspace;

pub(in crate::engine) fn flow(
    ir: &Ir<'_>,
    _: &Operands,
    _: &mut Workspace,
    plan: &mut Plan,
    ranges: &mut Ranges,
) -> Result<(), Fault> {
    if ir.blocks.len() > 1 {
        return Err(Pc(0).fault("control flow is not there yet"));
    }
    plan.chosen.resize(ir.values.len(), ChoiceId::NONE);
    plan.ends.push(End::Return);
    plan.line.push(BlockId(0));
    ranges.ranges.clear();
    ranges.ranges.push(Range { parent: 0, depth: 0, opener: OpId::NONE, first: BlockId(0), end: BlockId(1), around: None });
    ranges.of.clear();
    ranges.of.push(0);
    Ok(())
}
