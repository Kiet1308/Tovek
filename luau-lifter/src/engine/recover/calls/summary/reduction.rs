//! A counted reduction is one symbolic event. Reuse the ordinary forward
//! checker for the numeric loop protocol and all loop-carried versions.
//! Neither the trip count nor a sample of the updates stands in for a proof.

use super::{Atom, Operator, Summary, Token, constant};
use crate::{
    deserializer::function::Function,
    engine::{
        analysis,
        ir::*,
        plan::{self, Action},
        verify,
    },
    instruction::Instruction,
    op_code::OpCode::*,
};

pub(super) fn read(id: ProtoId, function: &Function) -> Option<Summary> {
    let ir = analysis::for_output(id, function).ok()?;
    let [before, body, next, after] = &ir.blocks[..] else {
        return None;
    };
    if body.ops.len() != 1 || next.ops.len() != 1 || !ir.closures.is_empty() || !ir.packs.is_empty()
    {
        return None;
    }
    let proposal = plan::propose(&ir).ok()?;
    let checked = verify::check_evaluation(&ir, proposal, Evaluation::default()).ok()?;
    let (_, plan) = checked.parts();
    let [cycle] = &plan.carried[..] else {
        return None;
    };
    let prep = ir.op(cycle.head);
    let Form::For(pair) = prep.form else {
        return None;
    };
    if !pair.numeric
        || cycle.merge.is_some()
        || cycle.head.0 + 1 != before.ops.end
        || cycle.update.0 != body.ops.start
        || cycle.advance.0 != next.ops.start
    {
        return None;
    }

    // No evaluation outside the recurrence except parameters, literals
    // and copies. Read the exact initial value and all three bounds.
    let mut values = vec![None; ir.values.len()];
    for i in 0..function.num_parameters {
        values[usize::from(i)] = Some(Atom::Argument(i));
    }
    for i in before.ops.start as usize..cycle.head.index() {
        let op = &ir.ops[i];
        if op.writes.len() != 1 {
            return None;
        }
        let value = match ir.instruction(OpId(i as u32)) {
            Instruction::BC {
                op_code: LOP_MOVE, ..
            } => {
                let [input] = plan.inputs(op) else {
                    return None;
                };
                values[input.index()]?
            }
            Instruction::AD {
                op_code: LOP_LOADN,
                d,
                ..
            } => Atom::Number(f64::from(d).to_bits()),
            Instruction::AD {
                op_code: LOP_LOADK,
                d,
                ..
            } => constant(function.constants.get(d as usize)?)?,
            Instruction::BC {
                op_code: LOP_LOADKX,
                aux,
                ..
            } => constant(function.constants.get(aux as usize)?)?,
            _ => return None,
        };
        values[op.writes.start as usize] = Some(value);
    }
    let [initial, limit, stride] = plan.inputs(prep) else {
        return None;
    };
    let args = [
        values[cycle.initial.index()]?,
        values[initial.index()]?,
        values[limit.index()]?,
        values[stride.index()]?,
    ];

    // The body has exactly one operation. Even for ADD or MUL the two
    // orders can call a metamethod with different operands.
    let operator = Operator::arithmetic(opcode(ir.instruction(cycle.update)))?;
    let [a, b] = plan.inputs(ir.op(cycle.update)) else {
        return None;
    };
    let counter = ValueId(prep.writes.start);
    let entry = cycle.entry?;
    let counter_first = if (*a, *b) == (entry, counter) {
        false
    } else if (*a, *b) == (counter, entry) {
        true
    } else {
        return None;
    };

    let ret = after.ops.end.checked_sub(1)? as usize;
    if !(after.ops.start as usize..ret).all(|i| plan.steps[i].action == Action::Forward)
        || plan.steps[ret].action != Action::Return
        || plan.inputs(&ir.ops[ret]) != [cycle.exit?]
    {
        return None;
    }
    Some(Summary {
        parameters: function.num_parameters,
        results: 1,
        tokens: vec![
            Token::Reduction {
                operator,
                counter_first,
                args: Box::new(args),
            },
            Token::Return(vec![Atom::Event(0)]),
        ],
        snapshots: Vec::new(),
        before_read: None,
        open: false,
        result_pcs: None,
    })
}
