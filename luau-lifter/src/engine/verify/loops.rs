//! Re-derive both instruction targets, the trip variables and the three
//! iterator arguments from the VM words. Normalization is only allowed
//! when the private protocol slots do not escape into the source.

use super::super::{
    ir::*,
    plan::{Action, RegionPlan, flow},
};
use crate::{instruction::Instruction, op_code::OpCode::*};

pub(super) fn check(
    ir: &FunctionIr<'_>,
    plan: &RegionPlan,
    id: OpId,
    step: BlockId,
    packed: bool,
) -> Result<(), Issue> {
    let head = ir.op(id);
    let Form::For(pair) = head.form else {
        return Err(head.pc.issue(Refusal::Unsafe("for_pair")));
    };
    let bad = || head.pc.issue(Refusal::Unsupported("for_protocol"));
    let advance = &ir.blocks[step.index()];
    if advance.ops.len() != 1 {
        return Err(bad());
    }
    let update = OpId(advance.ops.start);
    let last = ir.op(update);
    let Instruction::AD {
        op_code,
        a: base,
        d: skip,
        ..
    } = ir.instruction(id)
    else {
        return Err(bad());
    };
    let Instruction::AD {
        op_code: next,
        a,
        d: back,
        aux,
    } = ir.instruction(update)
    else {
        return Err(bad());
    };
    let numeric = op_code == LOP_FORNPREP;
    let expected = if numeric { last.end } else { last.pc };
    let target = head.end.index().checked_add_signed(skip as isize);
    // The jump past a numeric loop may follow the one after it.
    if target != Some(expected.index()) && !numeric {
        return Err(bad());
    }
    if numeric != pair.numeric
        || a != base
        || pair.base.0 != base
        || pair.step != last.pc
        || next != if numeric { LOP_FORNLOOP } else { LOP_FORGLOOP }
        || !matches!(last.form, Form::Advance)
        // A body that always leaves (`return` at its end) never goes round
        // again: nothing reaches the step but the first call it stands for.
        || plan.steps[update.index()].action != if ir.unreachable(step) { Action::Omit } else { Action::Advance }
        || (last.pc.index() + 1).checked_add_signed(back as isize) != Some(head.end.index())
        || last.reads.len() != 0
        || last.writes.len() != 0
    {
        return Err(bad());
    }
    let [exit, first] = ir.successors(head.block) else {
        return Err(bad());
    };
    let [repeat, done] = ir.successors(step) else {
        return Err(bad());
    };
    if exit.kind != EdgeKind::Taken
        || first.kind != EdgeKind::Fallthrough
        || repeat.kind != EdgeKind::Taken
        || done.kind != EdgeKind::Fallthrough
        || first.target.index() != head.block.index() + 1
        || repeat.target != first.target
        || flow::landing(ir, done.target.index()) != flow::landing(ir, exit.target.index())
        || done.target.index() != step.index() + 1
    {
        return Err(bad());
    }
    if numeric {
        if packed || pair.count != 1 {
            return Err(bad());
        }
    } else {
        let inext = op_code == LOP_FORGPREP_INEXT;
        if pair.count == 0
            || aux != (u32::from(pair.count) | (u32::from(inext) << 31))
            || (op_code != LOP_FORGPREP && pair.count > 2)
        {
            return Err(bad());
        }
    }
    let slots = if numeric {
        [base + 2, base, base + 1]
    } else {
        [base, base + 1, base + 2]
    };
    if head.reads.len() != 3
        || !ir
            .operands(id)
            .iter()
            .zip(slots)
            .all(|(&v, r)| ir.value(v).reg.0 == r)
        || head.writes.len() != usize::from(pair.count)
    {
        return Err(bad());
    }
    let visible = usize::from(base) + if numeric { 2 } else { 3 };
    let limit = visible + head.writes.len();
    if head
        .writes
        .indices()
        .enumerate()
        .any(|(n, s)| usize::from(ir.values[s].reg.0) != visible + n)
    {
        return Err(bad());
    }
    if packed {
        let producer = OpId(id.0.checked_sub(1).ok_or_else(bad)?);
        let source = ir.op(producer);
        if source.block != head.block
            || source.writes.len() != 3
            || plan.steps[producer.index()].action != Action::Iterator
            || !plan
                .inputs(head)
                .iter()
                .zip(source.writes.indices())
                .all(|(&v, s)| v.index() == s && ir.value(v).uses == 1)
        {
            return Err(head.pc.issue(Refusal::Unsafe("iterator_pack")));
        }
    }
    // Every visible variable belongs only to the body of this trip.
    // A fresh scratch register may replace a frame slot after the exit.
    // Variables outside the private frame are followed on their own. An
    // inner loop may own scratch above this frame. The body may store in a
    // variable of a generic loop: the next trip starts from the control slot.
    // The one of a numeric loop is its counter.
    let private = usize::from(base)..if numeric { limit } else { visible };
    for index in id.index() + 1..update.index() {
        let op = &ir.ops[index];
        if op
            .writes
            .indices()
            .any(|v| private.contains(&usize::from(ir.values[v].reg.0)))
        {
            return Err(op.pc.issue(Refusal::Unsupported("loop_carried_store")));
        }
        for &read in &ir.reads[op.reads.indices()] {
            let v = ir.value(read);
            let r = usize::from(v.reg.0);
            let valid = match v.definition {
                _ if r < usize::from(base) => continue,
                Definition::Result(source) if source == id => (visible..limit).contains(&r),
                Definition::Result(source) => r >= visible && source > id,
                Definition::Join { block, .. } => r >= visible && block > head.block,
                _ => false,
            };
            if !valid {
                return Err(op.pc.issue(Refusal::Unsafe("private_iterator_read")));
            }
        }
    }
    for op in &ir.ops[update.index() + 1..] {
        if ir.reads[op.reads.indices()].iter().any(|&read| {
            let v = ir.value(read);
            v.reg.0 >= base
                && match v.definition {
                    Definition::Result(source) => source <= update,
                    Definition::Join { block, .. } => block <= step,
                    _ => true,
                }
        }) {
            return Err(op.pc.issue(Refusal::Unsafe("iterator_escape")));
        }
    }
    Ok(())
}
