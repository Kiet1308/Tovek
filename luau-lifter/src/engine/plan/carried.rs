//! The first and subsequent trips of a for loop, and the zero-trip and
//! normal exits, meet the same pair of values. Use one binding for that
//! recurrence when there is a single, unconditional update in the body.

use super::super::ir::*;
use crate::op_code::OpCode::*;

#[derive(Clone, Copy, Debug)]
pub(in crate::engine) struct Recurrence {
    pub head: OpId,
    pub advance: OpId,
    pub initial: ValueId,
    pub update: OpId,
    pub entry: Option<ValueId>,
    pub exit: Option<ValueId>,
}

impl Recurrence {
    pub fn versions(self, ir: &FunctionIr<'_>) -> impl Iterator<Item = ValueId> {
        self.entry
            .into_iter()
            .chain([ValueId(ir.op(self.update).writes.start)])
            .chain(self.exit)
    }
}

/// Return false for a normal branch join. A loop with additional incoming
/// paths must instead use the full edge-copy scheduler.
pub(super) fn collect(
    ir: &FunctionIr<'_>,
    all: &mut Vec<Recurrence>,
    output: ValueId,
    block: BlockId,
    inputs: Span,
) -> Result<bool, Issue> {
    let [a, b] = &ir.incoming[inputs.indices()] else {
        return Ok(false);
    };
    let first = ir.edges[a.edge.index()].source;
    let last = ir.edges[b.edge.index()].source;
    let head = OpId(ir.blocks[first.index()].ops.end - 1);
    let advance = OpId(ir.blocks[last.index()].ops.end - 1);
    let Form::For(pair) = ir.op(head).form else {
        return Ok(false);
    };
    if !matches!(ir.op(advance).form, Form::Advance) {
        return Ok(false);
    }
    let bad = || {
        ir.op(head)
            .pc
            .issue(Refusal::Unsupported("complex_recurrence"))
    };
    let Definition::Result(update) = ir.value(b.value).definition else {
        return Err(bad());
    };
    if !ir.closures.is_empty()
        || first.0 + 2 != last.0
        || ir.op(update).block.0 != first.0 + 1
        || ir.op(update).writes.len() != 1
        || ir.value(output).reg >= pair.base
        || !matches!(ir.value(a.value).definition, Definition::Parameter)
            && !matches!(ir.value(a.value).definition,Definition::Result(seed) if seed<head && opcode(ir.instruction(seed))!=LOP_MOVE)
    {
        return Err(bad());
    }
    let record = if let Some(index) = all.iter().position(|r| r.update == update) {
        let record = &mut all[index];
        if record.head != head || record.initial != a.value || record.advance != advance {
            return Err(bad());
        }
        record
    } else {
        if all.len() >= 16 {
            return Err(ir.op(head).pc.issue(Refusal::Budget("recurrences")));
        }
        all.push(Recurrence {
            head,
            advance,
            initial: a.value,
            update,
            entry: None,
            exit: None,
        });
        all.last_mut().unwrap()
    };
    let location = if block.0 == first.0 + 1 {
        &mut record.entry
    } else if block.0 == last.0 + 1 {
        &mut record.exit
    } else {
        return Err(bad());
    };
    if location.replace(output).is_some() {
        return Err(bad());
    }
    Ok(true)
}
