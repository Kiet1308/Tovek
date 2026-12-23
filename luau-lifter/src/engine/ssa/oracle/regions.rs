//! Any words of a function as a call: the function around them has to be the
//! same as without it.

use super::*;

/// A place for a value of the function as it is.
fn place(ir: &Ir<'_>, id: ValueId) -> Place {
    let value = ir.value(id);
    match value.definition {
        Definition::Parameter => Place::Entered { pc: Pc(0), reg: value.reg },
        Definition::Result(op) => Place::Made { pc: ir.op(op).pc, reg: value.reg },
        Definition::Join { block, .. } => Place::Entered { pc: ir.op(OpId(ir.block(block).ops.start)).pc, reg: value.reg },
    }
}

/// The words `start..end` as a call that gets every value they read and gives
/// every register they write, or none if control enters or leaves elsewhere.
pub(in crate::engine::ssa) fn region(ir: &Ir<'_>, start: OpId, end: OpId) -> Option<Restored> {
    let (first, last) = (ir.op(start).pc, ir.op(end).pc);
    // It has words, and control gets behind it.
    if first == last || !ir.block(ir.op(end).block).live {
        return None;
    }
    let across = |pack: &Pack| pack.producer < start && pack.consumer.known() && pack.consumer >= end;
    if ir.packs.iter().any(across) {
        return None;
    }
    let inside = |pc: usize| (first.index()..last.index()).contains(&pc);
    for op in &ir.ops {
        let word = ir.code[op.pc.index()];
        let here = inside(op.pc.index());
        if here && (word.code == LOP_RETURN || !ir.block(op.block).live || op.consumes.known() != op.produces.known() && op.consumes.known()) {
            return None;
        }
        let jumps = match op.form {
            Form::For { step, .. } if inside(ir.op(step).pc.index()) != here => return None,
            _ if word.code == LOP_LOADB => word.c != 0,
            Form::Boolean(_) | Form::Dead | Form::Restored(_) => false,
            _ => word.d() != 0 && matches!(word.code, LOP_JUMP | LOP_JUMPX | LOP_JUMPBACK | LOP_JUMPIF | LOP_JUMPIFNOT
                | LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT
                | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS | LOP_FORNPREP | LOP_FORNLOOP
                | LOP_FORGPREP | LOP_FORGPREP_NEXT | LOP_FORGPREP_INEXT | LOP_FORGLOOP),
        };
        if jumps {
            let to = target(ir, op.pc.index(), if word.code == LOP_LOADB { i32::from(word.c) } else { word.d() });
            if here != inside(to) && to != last.index() && !(to == first.index() && !here) || !here && to != first.index() && inside(to) {
                return None;
            }
        }
        // A library call is not cut from its fast path.
        let fast = matches!(word.code, LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3);
        let group = op.pc.0 + 1..=op.pc.0 + 1 + u32::from(word.c);
        if fast && (group.contains(&first.0) || group.contains(&last.0)) {
            return None;
        }
        // Nor is `f { ... }` from the table it makes.
        if word.code == LOP_FINCONSTRUCT && ir.block(op.block).live {
            let call = ir.by_pc[op.pc.index() + 1];
            let made = ir.maker(ir.operands(call)[1]).map_or(op.pc, |table| ir.op(table).pc);
            let group = made.0 + 1..=op.pc.0 + 1;
            if group.contains(&first.0) || group.contains(&last.0) {
                return None;
            }
        }
        // A pack belongs to one side.
        if op.produces.known() && here && !ir.packs[op.produces.index()].consumer.index().lt(&end.index()) && ir.packs[op.produces.index()].consumer.known() {
            return None;
        }
        if op.consumes.known() && here && ir.packs[op.consumes.index()].producer < start {
            return None;
        }
    }
    let mut values: Vec<ValueId> = (start.0..end.0).flat_map(|op| ir.operands(OpId(op))).copied().collect();
    values.sort_unstable();
    values.dedup();
    let within = |value: &ValueId| match ir.value(*value).definition {
        Definition::Result(op) => (start..end).contains(&op),
        // One at the first word meets what comes from above.
        Definition::Join { block, .. } => (start.0 + 1..end.0).contains(&ir.block(block).ops.start),
        Definition::Parameter => false,
    };
    values.retain(|value| !within(value));
    let mut results: Vec<Reg> = (start.0..end.0).flat_map(|op| ir.op(OpId(op)).writes.range()).map(|value| ir.values[value].reg).collect();
    results.sort_unstable();
    results.dedup();
    let arguments = values.iter().map(|&value| place(ir, value)).collect();
    Some(Restored { helper: ir.proto(), start: first, end: last, callee: Callee::Outer { home: ir.proto(), pc: Pc(0) }, member: None, arguments, results, keeps: Vec::new(), held: Vec::new(), exact: true, filled: false })
}

/// Compare a function with the same one where a region is a call: whatever else
/// reads a value reads the same one, and the call gets what the region read.
pub(in crate::engine::ssa) fn compare_region(whole: &Ir<'_>, cut: &Ir<'_>, function: &Function) -> Result<(), String> {
    let (start, end) = (cut.restored[0].start, cut.restored[0].end);
    let of = |ir, function: &Function| Oracle { ir, width: usize::from(function.max_stack_size), enter: Vec::new(), leave: Vec::new() };
    let (a, b) = (of(whole, function), of(cut, function));
    // By the word that wrote it and the register; what the region wrote is one.
    let names = |oracle: &Oracle, value| {
        let ir = oracle.ir;
        let mut names: Vec<_> = oracle.origins(value).iter().map(|&value| {
            let value = ir.values[value as usize];
            let pc = match value.definition {
                Definition::Result(op) => ir.op(op).pc.0,
                _ => u32::MAX,
            };
            (if (start.0..end.0).contains(&pc) { start.0 } else { pc }, value.reg)
        }).collect();
        names.sort_unstable();
        names.dedup();
        names
    };
    let call = cut.by_pc[start.index()];
    // What comes round a loop from the region is not told apart: inside it, a
    // value may be the region's own.
    let foreign = |oracle: &Oracle, value| names(oracle, value).into_iter().filter(|name| name.0 != start.0).collect::<Vec<_>>();
    let read = (whole.by_pc[start.index()].0..whole.by_pc[end.index()].0).flat_map(|op| whole.operands(OpId(op)));
    let mut values: Vec<_> = read.map(|&value| foreign(&a, value)).filter(|names| !names.is_empty()).collect();
    let mut given: Vec<_> = cut.operands(call).iter().map(|&value| foreign(&b, value)).filter(|names| !names.is_empty()).collect();
    given.sort_unstable();
    given.dedup();
    values.sort_unstable();
    values.dedup();
    ensure!(given.iter().all(|value| values.contains(value)), "the call gets {given:?}, the region read {values:?}");
    for (at, op) in cut.ops.iter().enumerate() {
        let other = *whole.op(whole.by_pc[op.pc.index()]);
        if OpId(at as u32) == call || op.code == LOP_RETURN || other.code == LOP_RETURN || op.form == Form::Dead {
            continue;
        }
        ensure!(cut.block(op.block).live == whole.block(other.block).live, "pc {}: live", op.pc.0);
        let (mine, theirs) = (cut.operands(OpId(at as u32)), whole.operands(whole.by_pc[op.pc.index()]));
        ensure!(mine.len() == theirs.len(), "pc {}: {} operands", op.pc.0, mine.len());
        for (&mine, &theirs) in mine.iter().zip(theirs) {
            let (mine, theirs) = (names(&b, mine), names(&a, theirs));
            let from = |names: &[(u32, Reg)]| names.iter().any(|name| name.0 == start.0);
            // What passed the region by may be lost: it is a result now.
            let right = if from(&mine) { from(&theirs) || theirs.iter().any(|name| mine.iter().any(|mine| mine.1 == name.1)) } else { mine == theirs };
            ensure!(right, "pc {}: {mine:?} is not {theirs:?}", op.pc.0);
        }
    }
    Ok(())
}
