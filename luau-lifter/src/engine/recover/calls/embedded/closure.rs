//! Rebuild a returned fresh closure in place. Both creation sites have
//! to target the very same prototype. Equal text or names are insufficient
//! for closure identity, and a cell capture cannot stand in for a copy.

use super::{Atom, FunctionIr, ProtoId, RValue, RcLocal, Statement};
use crate::engine::ir::{Capture, Definition, OpId, ValueId, opcode};
use crate::op_code::OpCode::{LOP_MOVE, LOP_NEWCLOSURE};
use ast::{LValue, Upvalue};

fn creation<'a>(ir: &'a FunctionIr<'_>) -> Option<(ProtoId, &'a [Capture])> {
    let [site] = ir.closures.as_slice() else {
        return None;
    };
    if site.shared_constant
        || site.op != OpId(0)
        || ir.blocks.len() != 1
        || opcode(ir.instruction(site.op)) != LOP_NEWCLOSURE
        || ir.op(site.op).writes.len() != 1
    {
        return None;
    }
    Some((site.child, &ir.captures[site.captures.indices()]))
}

fn parameter(ir: &FunctionIr<'_>, capture: Capture) -> Option<u8> {
    let Capture::Value(id) = capture else {
        return None;
    };
    let value = ir.value(id);
    (value.definition == Definition::Parameter).then_some(value.reg.0)
}

/// With stripped symbols the shared child can witness a fresh closure
/// copy. Recover parameter order from capture slots, not register numbers.
/// The same boundary proof used for debug intervals must still accept it.
pub(in crate::engine::recover::calls) fn by_capture(
    helper: &FunctionIr<'_>,
    caller: &FunctionIr<'_>,
    arity: u8,
) -> Option<(Vec<Atom>, ProtoId, usize)> {
    let (_, formal) = creation(helper)?;
    let (_, actual) = creation(caller)?;
    if !(1..=16).contains(&arity)
        || formal.len() != usize::from(arity)
        || formal.len() != actual.len()
    {
        return None;
    }
    let mut slots = vec![None; formal.len()];
    for (&from, &to) in formal.iter().zip(actual) {
        let slot = usize::from(parameter(helper, from)?);
        let arg = Atom::Argument(parameter(caller, to)?);
        if slots.get_mut(slot)?.replace(arg).is_some() {
            return None;
        }
    }
    let args = slots.into_iter().collect::<Option<Vec<_>>>()?;
    let end = caller.ops.get(1)?.end.index();
    let child = verify(helper, caller, &args, end)?;
    Some((args, child, end))
}

pub(super) fn verify(
    h: &FunctionIr<'_>,
    c: &FunctionIr<'_>,
    args: &[Atom],
    end: usize,
) -> Option<ProtoId> {
    let (child, captures) = creation(h)?;
    let (other, actual) = creation(c)?;
    if h.ops.len() != 2
        || c.ops.len() < 3
        || other != child
        || captures.len() != actual.len()
        || captures.len() != args.len()
        || opcode(c.instruction(OpId(1))) != LOP_MOVE
        || c.ops[1].end.index() != end
        || c.ops[1].writes.len() != 1
    {
        return None;
    }
    for ir in [h, c] {
        let value = ValueId(ir.ops[0].writes.start);
        if ir.operands(OpId(1)) != [value] || ir.value(value).uses != 1 {
            return None;
        }
    }
    if c.value(ValueId(c.ops[1].writes.start)).uses == 0 {
        return None;
    }
    let mut seen = 0u32;
    for (&original, &copy) in captures.iter().zip(actual) {
        let slot = parameter(h, original)?;
        let actual = parameter(c, copy)?;
        if args.get(slot as usize) != Some(&Atom::Argument(actual)) || seen & (1 << slot) != 0 {
            return None;
        }
        seen |= 1 << slot;
    }
    Some(child)
}

fn declaration(item: &Statement) -> Option<(&RcLocal, &ast::Closure)> {
    let Statement::Assign(def) = item else {
        return None;
    };
    let ([LValue::Local(name)], [RValue::Closure(closure)]) = (&def.left[..], &def.right[..])
    else {
        return None;
    };
    (def.prefix && !def.parallel && !def.compound && !def.reads_own_target())
        .then_some((name, closure))
}

pub(super) fn replace(
    caller: &mut ast::Function,
    helper: &ast::Function,
    child: ProtoId,
    callee: &RcLocal,
    proto: usize,
    params: &[RcLocal],
) -> Option<()> {
    let [init, Statement::Return(ret)] = &helper.body.0[..] else {
        return None;
    };
    let (name, ctor) = declaration(init)?;
    let (_, copy) = declaration(caller.body.first()?)?;
    if !matches!(&ret.values[..],[RValue::Local(g)] if g==name)
        || ctor.upvalues.len() != params.len()
        || copy.upvalues.len() != params.len()
    {
        return None;
    }
    for closure in [ctor, copy] {
        let f = closure.function.lock();
        if f.bytecode_proto_id != Some(child.index()) || f.closure_constant.is_some() {
            return None;
        }
    }
    for (from, to) in ctor.upvalues.iter().zip(&copy.upvalues) {
        let (Upvalue::Copy(a), Upvalue::Copy(b)) = (from, to) else {
            return None;
        };
        let index = helper.parameters.iter().position(|p| p == a)?;
        if params.get(index) != Some(b) {
            return None;
        }
    }
    let mut call = ast::Call::inferred_helper(
        callee.clone(),
        proto,
        params.iter().cloned().map(RValue::Local).collect(),
    );
    call.one_result = true;
    call.node_origin.merge(&copy.node_origin);
    caller.body[0].as_assign_mut().unwrap().right[0] = ast::Select::Call(call).into();
    Some(())
}
