//! A helper occupying one expression inside a larger caller. A nested
//! debug interval only nominates the span. Compare the operation streams
//! up to a bijection on registers and prove that only the returned slot
//! crosses the exit. At commit require one matching *current* AST subtree.
//! The surrounding code, allocations and stores are never reconstructed.

use super::{Atom, Choice, Function, Projection, ProtoId, evidence};
use crate::deserializer::constant::Constant;
use crate::engine::{
    analysis,
    ir::{Definition, FunctionIr, OpId, opcode},
};
use crate::instruction::Instruction;
use crate::op_code::OpCode::*;
use crate::reconstruction_candidates::parameters::inner;
use ast::{LocalRw, RValue, RcLocal, Statement, Traverse};
use std::ops::Range;
pub(super) mod closure;

pub(super) fn possible(f: &Function) -> bool {
    f.debug_locals.len() <= 128
        && f.debug_locals
            .iter()
            .any(|d| inner(f, d) && d.end_pc + 1 < f.instructions.len())
}

pub(super) fn eligible(h: &Function, c: &Function) -> bool {
    h.instructions.len() >= 2
        && h.instructions.len() < c.instructions.len()
        && matches!(
            h.instructions.last(),
            Some(Instruction::BC {
                op_code: LOP_RETURN,
                b: 2,
                ..
            })
        )
        && !h.debug_locals.is_empty()
        && h.debug_locals.len() <= 128
}

/// This path admits only register arguments already resident on entry.
/// A pending call, lifted store or missing binding cannot supply a name.
fn aliases(h: &Function, c: &Function) -> Option<(Range<usize>, Vec<Atom>)> {
    let first = evidence::parameter(h, 0)?.name_index;
    // An inlined closure returns through an extra MOVE to the enclosing
    // result slot. Check that copy explicitly in the closure verifier.
    let width = h.instructions.len() - usize::from(opcode(h.instructions[0]) != LOP_NEWCLOSURE);
    let mut spans = c.debug_locals.iter().filter(|d| {
        d.name_index == first
            && inner(c, d)
            && d.end_pc + 1 < c.instructions.len()
            && d.end_pc - d.start_pc == width
    });
    let d = spans.next()?;
    if spans.next().is_some() {
        return None;
    }
    let mut inputs = Vec::with_capacity(h.num_parameters as usize);
    let mut distinct = false;
    for slot in 0..h.num_parameters {
        let name = evidence::parameter(h, slot)?.name_index;
        let mut matches = c
            .debug_locals
            .iter()
            .filter(|a| a.start_pc == d.start_pc && a.end_pc == d.end_pc && a.name_index == name);
        let reg = matches.next()?.register;
        if matches.next().is_some() || inputs.contains(&Atom::Argument(reg)) {
            return None;
        }
        distinct |= evidence::parameter(c, reg)?.name_index != name;
        inputs.push(Atom::Argument(reg));
    }
    distinct.then_some((d.start_pc..d.end_pc, inputs))
}

fn literal(h: &Function, a: usize, c: &Function, b: usize) -> bool {
    match (h.constants.get(a), c.constants.get(b)) {
        (Some(Constant::String(a)), Some(Constant::String(b))) => *a != 0 && a == b,
        (Some(Constant::Number(a)), Some(Constant::Number(b))) => a.to_bits() == b.to_bits(),
        (Some(Constant::Boolean(a)), Some(Constant::Boolean(b))) => a == b,
        (Some(Constant::Nil), Some(Constant::Nil)) => true,
        _ => false,
    }
}

/// All register reads and writes are compared separately. Never compare
/// prototype-local constant indices as if they were chunk identifiers.
fn immediate(h: &Function, a: Instruction, c: &Function, b: Instruction) -> bool {
    if opcode(a) != opcode(b) {
        return false;
    }
    match (a, b) {
        (
            Instruction::BC {
                op_code,
                b: x,
                c: y,
                aux: k,
                ..
            },
            Instruction::BC {
                b: u, c: v, aux: l, ..
            },
        ) => match op_code {
            LOP_MOVE | LOP_LOADNIL | LOP_NOT | LOP_MINUS | LOP_LENGTH | LOP_ADD | LOP_SUB
            | LOP_MUL | LOP_DIV | LOP_IDIV | LOP_MOD | LOP_POW | LOP_AND | LOP_OR | LOP_CONCAT
            | LOP_GETTABLE => true,
            LOP_LOADB => x == u && y == v,
            LOP_GETTABLEN => y == v,
            LOP_GETTABLEKS | LOP_SETTABLEKS | LOP_LOADKX => literal(h, k as usize, c, l as usize),
            LOP_ADDK | LOP_SUBK | LOP_MULK | LOP_DIVK | LOP_IDIVK | LOP_MODK | LOP_POWK
            | LOP_ANDK | LOP_ORK => literal(h, y as usize, c, v as usize),
            LOP_SUBRK | LOP_DIVRK => literal(h, x as usize, c, u as usize),
            _ => false,
        },
        (
            Instruction::AD {
                op_code,
                d: x,
                aux: k,
                ..
            },
            Instruction::AD { d: y, aux: l, .. },
        ) => match op_code {
            LOP_LOADN => x == y,
            LOP_LOADK => literal(h, x as usize, c, y as usize),
            LOP_JUMP | LOP_JUMPIF | LOP_JUMPIFNOT => x >= 0 && x == y,
            LOP_JUMPIFEQ | LOP_JUMPIFNOTEQ | LOP_JUMPIFLE | LOP_JUMPIFNOTLE | LOP_JUMPIFLT
            | LOP_JUMPIFNOTLT => x >= 0 && x == y && k >> 8 == l >> 8,
            LOP_DUPTABLE => match (h.constants.get(x as usize), c.constants.get(y as usize)) {
                (Some(Constant::Table(a)), Some(Constant::Table(b))) => {
                    a.len() == b.len()
                        && a.len() <= 32
                        && a.iter().zip(b).all(|(&x, &y)| literal(h, x, c, y))
                }
                _ => false,
            },
            _ => false,
        },
        _ => false,
    }
}

/// Only a straight prefix may precede the region. Every transfer within
/// it remains internal or reaches its unique exit at the next instruction.
fn bounded(ir: &FunctionIr<'_>, range: &Range<usize>) -> bool {
    ir.edges.iter().all(|edge| {
        let from = ir.blocks[edge.source.index()].ops.end as usize;
        let to = ir.blocks[edge.target.index()].ops.start as usize;
        if to < from {
            return false;
        }
        if from <= range.start {
            to == from
        } else if from <= range.end {
            to <= range.end
        } else {
            true
        }
    })
}

fn validate(
    h: &Function,
    original: &FunctionIr<'_>,
    actual: &FunctionIr<'_>,
    c: &Function,
    span: Range<usize>,
    args: &[Atom],
) -> Option<()> {
    if !actual.closures.is_empty() || !original.closures.is_empty() {
        return None;
    }
    let first = *actual.by_pc.get(span.start)?;
    let last = *actual.by_pc.get(span.end)?;
    if actual.ops.get(first.index())?.pc.index() != span.start
        || actual.ops.get(last.index())?.pc.index() != span.end
    {
        return None;
    }
    let range = first.index()..last.index();
    if range.len() + 1 != original.ops.len() || !bounded(actual, &range) {
        return None;
    }
    let mut registers = [None; 64];
    for (i, arg) in args.iter().enumerate() {
        let Atom::Argument(reg) = *arg else {
            return None;
        };
        registers[i] = Some(reg);
    }
    let mut defined = 0u64;
    for (i, at) in range.clone().enumerate() {
        let (a, b) = (OpId(i as u32), OpId(at as u32));
        let (op, copy) = (original.op(a), actual.op(b));
        if op.pc.index() + span.start != copy.pc.index()
            || op.end.index() + span.start != copy.end.index()
            || !immediate(h, original.instruction(a), c, actual.instruction(b))
            || op.writes.len() != copy.writes.len()
            || original.operands(a).len() != actual.operands(b).len()
        {
            return None;
        }
        if opcode(original.instruction(a)) == LOP_SETTABLEKS {
            // Only an initialization of this very slice's allocation can
            // be a field of the returned literal. Do not hide a write to
            // an argument or another object inside a value expression.
            let object = *original.operands(a).first()?;
            let Definition::Result(allocation) = original.value(object).definition else {
                return None;
            };
            if opcode(original.instruction(allocation)) != LOP_DUPTABLE {
                return None;
            }
        }
        for (&x, &y) in original.operands(a).iter().zip(actual.operands(b)) {
            let input = original.value(x).reg.0;
            let from = actual.value(y);
            if registers[input as usize] != Some(from.reg.0) {
                return None;
            }
            // A matching slot alone is insufficient after a reassignment.
            match (original.value(x).definition, from.definition) {
                (Definition::Parameter, Definition::Parameter) => (),
                (Definition::Result(def), Definition::Result(source))
                    if def.index() + range.start == source.index() =>
                {
                    ()
                }
                (
                    Definition::Join {
                        block: left,
                        inputs: xs,
                    },
                    Definition::Join {
                        block: right,
                        inputs: ys,
                    },
                ) if original.blocks[left.index()].ops.start + first.0
                    == actual.blocks[right.index()].ops.start
                    && xs.len() == ys.len() =>
                {
                    ()
                }
                _ => return None,
            }
        }
        for (x, y) in op.writes.indices().zip(copy.writes.indices()) {
            let (reg, into) = (original.values[x].reg.0, actual.values[y].reg.0);
            if reg < h.num_parameters || into < c.num_parameters {
                return None;
            }
            let slot = &mut registers[reg as usize];
            if slot.is_none() && defined & (1 << into) != 0 {
                return None;
            }
            if *slot.get_or_insert(into) != into {
                return None;
            }
            defined |= 1 << into;
        }
    }
    let &[value] = original.operands(OpId(range.len() as u32)) else {
        return None;
    };
    let result = registers[original.value(value).reg.0 as usize]?;
    if defined & (1 << result) == 0 {
        return None;
    }
    // Scan later operations in order. A later overwrite in a branch
    // cannot clear a slot on paths bypassing that write. Inspect reaching
    // definitions (including joins) instead of relying on textual order.
    let inside = |def| match def {
        Definition::Result(id) => range.contains(&id.index()),
        Definition::Join { block, .. } => {
            range.contains(&(actual.blocks[block.index()].ops.start as usize))
        }
        _ => false,
    };
    let mut live_out = false;
    let mut use_after = |id| {
        let value = actual.value(id);
        if !inside(value.definition) {
            return true;
        }
        live_out = true;
        value.reg.0 == result
    };
    for at in range.end..actual.ops.len() {
        if !actual
            .operands(OpId(at as u32))
            .iter()
            .copied()
            .all(&mut use_after)
        {
            return None;
        }
    }
    for value in &actual.values {
        if let Definition::Join { inputs, block } = value.definition
            && actual.blocks[block.index()].ops.start >= last.0
            && !actual.incoming[inputs.indices()]
                .iter()
                .all(|arg| use_after(arg.value))
        {
            return None;
        }
    }
    live_out.then_some(())
}

pub(super) fn candidate(
    helper: usize,
    h: &Function,
    c: &Function,
    def: ProtoId,
    site: ProtoId,
) -> Option<Choice> {
    if !super::summary::eligible(h)
        || !super::summary::eligible(c)
        || !eligible(h, c)
        || !possible(c)
    {
        return None;
    }
    let (span, args) = aliases(h, c)?;
    let original = analysis::build(def, h).ok()?;
    let actual = analysis::build(site, c).ok()?;
    let child = if original.closures.is_empty() {
        validate(h, &original, &actual, c, span.clone(), &args)?;
        None
    } else {
        if span.start != 0 {
            return None;
        }
        Some(closure::verify(&original, &actual, &args, span.end)?)
    };
    Some(Choice {
        helper,
        args,
        outputs: 1,
        eager: 0,
        read_after: None,
        projection: Projection::All,
        evidence: evidence::Evidence::Embedded {
            start: span.start,
            end: span.end,
            child,
            by_capture: false,
        },
    })
}

/// Compare the expression that would actually be printed. A competing
/// occurrence, an unproved read, or a later write to an argument means we
/// cannot pick a subtree. Only the chosen value is replaced. The caller's
/// surrounding evaluation order, allocation shape and result pack remain.
pub(super) fn replace(
    caller: &mut ast::Function,
    helper: &ast::Function,
    callee: &RcLocal,
    proto: usize,
    args: &[Atom],
    child: Option<ProtoId>,
) -> bool {
    if helper.parameters.len() != args.len() || !helper.orphans.is_empty() {
        return false;
    }
    let Some(params) = args
        .iter()
        .map(|arg| match arg {
            Atom::Argument(i) => caller.parameters.get(*i as usize).cloned(),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    if let Some(child) = child {
        return closure::replace(caller, helper, child, callee, proto, &params).is_some();
    }
    let [Statement::Return(ret)] = &helper.body.0[..] else {
        return false;
    };
    let [
        expr @ (RValue::Binary(_)
        | RValue::Unary(_)
        | RValue::Table(_)
        | RValue::Index(_)
        | RValue::IfExpression(_)),
    ] = &ret.values[..]
    else {
        return false;
    };
    if expr.nests_deeper_than(ast::MAX_INLINED_DEPTH) {
        return false;
    }
    let mut expected = expr.clone();
    if !expected.visit_local_reads_mut(&mut |value| {
        let Some(i) = helper.parameters.iter().position(|p| p == value) else {
            return false;
        };
        *value = params[i].clone();
        true
    }) {
        return false;
    }
    let mut hits = 0;
    let refused = caller.body.any_statement(&mut |statement| {
        if statement.any_local_write(&mut |local| params.contains(local)) {
            return true;
        }
        statement.traverse_rvalues_ref(&mut |value| hits += usize::from(*value == expected));
        hits > 1
    });
    if refused || hits != 1 {
        return false;
    }
    for statement in &mut caller.body.0 {
        if statement
            .post_traverse_rvalues(&mut |value| {
                if *value != expected {
                    return None;
                }
                let args = params.iter().cloned().map(RValue::Local).collect();
                let mut call = ast::Call::inferred_helper(callee.clone(), proto, args);
                call.one_result = true;
                if let Some(origin) = ast::node_origins::value(value) {
                    call.node_origin.merge(origin);
                }
                *value = call.into();
                Some(())
            })
            .is_some()
        {
            return true;
        }
    }
    false
}
