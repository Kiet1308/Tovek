//! The first and subsequent trips of a for loop, and the zero-trip and
//! normal exits, meet the same pair of values. An optional single-arm
//! store also meets the unchanged entry on its bypass edge.

use super::super::ir::*;
use crate::op_code::OpCode::*;

#[derive(Clone, Copy, Debug)]
pub(in crate::engine) struct Recurrence {
    pub head: OpId,
    pub advance: OpId,
    pub initial: ValueId,
    pub update: OpId,
    /// The value just after the conditional. Absent for an unconditional store.
    pub merge: Option<ValueId>,
    pub entry: Option<ValueId>,
    pub exit: Option<ValueId>,
}

impl Recurrence {
    pub fn versions(self, ir: &FunctionIr<'_>) -> impl Iterator<Item = ValueId> {
        self.entry
            .into_iter()
            .chain([ValueId(ir.op(self.update).writes.start)])
            .chain(self.merge)
            .chain(self.exit)
    }
}

/// Leave normal branch joins to the diamond planner. Additional incoming
/// paths must instead use the full edge-copy scheduler.
pub(super) fn collect(
    ir: &FunctionIr<'_>,
    all: &mut Vec<Recurrence>,
    output: ValueId,
    block: BlockId,
    inputs: Span,
) -> Result<(), Issue> {
    let [a, b] = &ir.incoming[inputs.indices()] else {
        return Ok(());
    };
    let first = ir.edges[a.edge.index()].source;
    let last = ir.edges[b.edge.index()].source;
    let advance = OpId(ir.blocks[last.index()].ops.end - 1);
    if opcode(ir.instruction(advance)) == LOP_JUMPBACK && last > block {
        return collect_while(ir, all, output, block, advance, a, b);
    }
    let Some(end) = ir.blocks[first.index()].ops.end.checked_sub(1) else {
        return Ok(());
    };
    let head = OpId(end);
    let Form::For(pair) = ir.op(head).form else {
        return Ok(());
    };
    if !matches!(ir.op(advance).form, Form::Advance) {
        return Ok(());
    }
    let bad = || {
        ir.op(head)
            .pc
            .issue(Refusal::Unsupported("complex_recurrence"))
    };
    let (update, merge) = match ir.value(b.value).definition {
        Definition::Result(writer) => (writer, None),
        Definition::Join {
            block: join,
            inputs,
        } if first < join && join <= last => {
            let [_, changed] = &ir.incoming[inputs.indices()] else {
                return Err(bad());
            };
            let Definition::Result(writer) = ir.value(changed.value).definition else {
                return Err(bad());
            };
            (writer, Some(b.value))
        }
        _ => return Err(bad()),
    };
    if !ir.closures.is_empty()
        || !(first < ir.op(update).block && ir.op(update).block < last)
        || ir.op(update).writes.len() != 1
        || ir.value(output).reg >= pair.base
        || !matches!(ir.value(a.value).definition, Definition::Parameter)
            // Storage::preserve_loop_snapshots pins an initial MOVE at
            // the copy. Updating the accumulator must not update its source.
            && !matches!(ir.value(a.value).definition,Definition::Result(seed) if seed<head)
    {
        return Err(bad());
    }
    let record = if let Some(index) = all.iter().position(|r| r.update == update) {
        let record = &mut all[index];
        if record.head != head
            || record.initial != a.value
            || record.advance != advance
            || record.merge != merge
        {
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
            merge,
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
    Ok(())
}

/// Unlike the FOR protocol a while loop tests the carried value again
/// before leaving. The entry phi itself supplies the final value.
fn collect_while(
    ir: &FunctionIr<'_>,
    all: &mut Vec<Recurrence>,
    output: ValueId,
    block: BlockId,
    advance: OpId,
    initial: &Incoming,
    repeat: &Incoming,
) -> Result<(), Issue> {
    let head = OpId(ir.blocks[block.index()].ops.end - 1);
    let bad = || {
        ir.op(head)
            .pc
            .issue(Refusal::Unsupported("while_transport"))
    };
    let Definition::Result(update) = ir.value(repeat.value).definition else {
        return Err(bad());
    };
    if all.len() >= 16
        || !ir.closures.is_empty()
        || !matches!(
            ir.value(initial.value).definition,
            Definition::Parameter | Definition::Result(_)
        )
        || ir.op(update).block <= block
        || update >= advance
        || ir.op(update).writes.len() != 1
    {
        return Err(bad());
    }
    all.push(Recurrence {
        head,
        advance,
        initial: initial.value,
        update,
        entry: Some(output),
        merge: None,
        exit: None,
    });
    Ok(())
}
