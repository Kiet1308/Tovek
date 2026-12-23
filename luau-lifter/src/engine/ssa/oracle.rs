//! A second, slow way to the same answers, to compare every [`Ir`] with: sets
//! of the writes that reach each register, spread over the graph until nothing
//! changes, with the operands read off the words by other code. And the graph
//! against the words: every edge must lead where the jump led, with nothing on
//! the way but jumps, or to an equal `return`.

use super::*;

/// Writes by value; a register that holds nothing has [`UNWRITTEN`].
type Writes = Vec<u32>;
const UNWRITTEN: u32 = u32::MAX;

macro_rules! ensure {
    ($that:expr, $($text:tt)+) => {
        if !$that {
            return Err(format!($($text)+));
        }
    };
}

#[cfg(test)]
pub(super) mod regions;

fn merge(into: &mut Writes, from: &Writes) -> bool {
    let before = into.len();
    for write in from {
        if let Err(at) = into.binary_search(write) {
            into.insert(at, *write);
        }
    }
    into.len() != before
}

/// What the words of one operation read and write, in order: `Ok` reads.
fn words(ir: &Ir<'_>, op: &Op, top: Option<u8>) -> Result<Vec<Result<u8, u8>>, String> {
    let mut all = Vec::new();
    let mut pc = op.pc.index();
    if op.code == LOP_NEWCLASS {
        // The closures of its methods stand in a register nothing else sees.
        let Word { a, b, .. } = ir.code[pc];
        all.extend((b != u8::MAX).then_some(Ok(b)));
        all.push(Err(a));
        let captures = ir.code[pc..op.end.index()].iter().filter(|word| word.code == LOP_CAPTURE && word.a < 2);
        all.extend(captures.map(|word| Ok(word.b)));
        return Ok(all);
    }
    while pc < op.end.index() {
        let known = accesses(ir.code, pc, top, &mut |access, reg| {
            all.push(if access == Access::Write { Err(reg) } else { Ok(reg) });
        });
        let word = ir.code[pc];
        ensure!(known || word.code == LOP_JUMPX, "pc {pc}: unknown operands");
        pc += match word.code {
            LOP_NAMECALL | LOP_NAMECALLUDATA => op.end.index() - pc,
            code => 1 + usize::from(code.has_aux()),
        };
    }
    match op.form {
        Form::Boolean(_) => {
            all.pop();
        }
        Form::For { numeric, count, .. } => {
            let base = ir.word(ir.by_pc[op.pc.index()]).a;
            all.clear();
            if numeric {
                all.extend([Ok(base + 2), Ok(base), Ok(base + 1), Err(base + 2)]);
            } else {
                all.extend((0..3).map(|at| Ok(base + at)).chain((3..3 + count).map(|at| Err(base + at))));
            }
        }
        // A function reads nothing where it only goes on.
        _ if op.code == LOP_JUMP || op.code == LOP_JUMPBACK => all.clear(),
        _ => {}
    }
    Ok(all)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Read,
    Write,
}

/// Visits the registers that the word at `pc` reads, then those it writes, a
/// method call with its call. `open`: the first register of open values, if
/// any. False for a word that is not known.
fn accesses(
    instructions: &[Word],
    pc: usize,
    open: Option<u8>,
    visit: &mut impl FnMut(Access, u8),
) -> bool {
    use Access::{Read, Write};
    let Word { code: op_code, a, b, c, aux, .. } = instructions[pc];
    match op_code {
        LOP_NOP | LOP_PREPVARARGS | LOP_NATIVECALL | LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2
        | LOP_FASTCALL2K | LOP_FASTCALL3 | LOP_FASTPCALL | LOP_CLOSEUPVALS | LOP_FINCONSTRUCT => {}
        LOP_CAPTURE => if a < 2 { visit(Read, b) },
        LOP_LOADNIL | LOP_LOADB | LOP_LOADKX | LOP_GETGLOBAL | LOP_GETUPVAL | LOP_NEWTABLE | LOP_CONSTRUCT => visit(Write, a),
        LOP_SETGLOBAL | LOP_SETUPVAL => visit(Read, a),
        LOP_GETTABLE | LOP_ADD | LOP_SUB | LOP_MUL | LOP_DIV | LOP_MOD | LOP_POW | LOP_IDIV | LOP_AND | LOP_OR => {
            visit(Read, b);
            visit(Read, c);
            visit(Write, a);
        }
        LOP_MOVE | LOP_GETTABLEKS | LOP_GETTABLEN | LOP_GETUDATAKS | LOP_ADDK | LOP_SUBK | LOP_MULK | LOP_DIVK | LOP_MODK
        | LOP_POWK | LOP_IDIVK | LOP_ANDK | LOP_ORK | LOP_NOT | LOP_MINUS | LOP_LENGTH => {
            visit(Read, b);
            visit(Write, a);
        }
        LOP_SUBRK | LOP_DIVRK => {
            visit(Read, c);
            visit(Write, a);
        }
        LOP_SETTABLE => {
            visit(Read, b);
            visit(Read, c);
            visit(Read, a);
        }
        LOP_SETTABLEKS | LOP_SETTABLEN | LOP_SETUDATAKS => {
            visit(Read, b);
            visit(Read, a);
        }
        LOP_CONCAT => {
            for register in b..=c { visit(Read, register); }
            visit(Write, a);
        }
        LOP_RETURN => return values(Read, a, b, open, visit),
        LOP_CALL | LOP_CALLFB => {
            visit(Read, a);
            return arguments(a, 1, b, open, visit) && (c == 0 || values(Write, a, c, open, visit));
        }
        LOP_NAMECALL | LOP_NAMECALLUDATA => {
            visit(Read, b);
            let Some(&Word { code: LOP_CALL | LOP_CALLFB, a, b, c, .. }) = instructions.get(pc + 2)
                else { return false };
            return arguments(a, 2, b, open, visit) && (c == 0 || values(Write, a, c, open, visit));
        }
        LOP_SETLIST => {
            visit(Read, a);
            return values(Read, b, c, open, visit);
        }
        LOP_GETVARARGS => return b == 0 || values(Write, a, b, open, visit),
        LOP_LOADN | LOP_LOADK | LOP_GETIMPORT | LOP_DUPTABLE | LOP_NEWCLOSURE | LOP_DUPCLOSURE => visit(Write, a),
        LOP_JUMP | LOP_JUMPBACK => {}
        LOP_JUMPIF | LOP_JUMPIFNOT | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS => visit(Read, a),
        LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT => {
            let Ok(right) = u8::try_from(aux) else { return false };
            visit(Read, a);
            visit(Read, right);
        }
        // The control registers, and what the loop writes. They end their block.
        LOP_FORNPREP | LOP_FORGPREP | LOP_FORGPREP_INEXT | LOP_FORGPREP_NEXT | LOP_FORNLOOP | LOP_FORGLOOP => {
            let results = if op_code == LOP_FORGLOOP { (aux & 0xff) as usize } else { 0 };
            let Ok(last) = u8::try_from(usize::from(a) + 2 + results) else { return false };
            for register in a..=a + 2 { visit(Read, register); }
            for register in a..=last { visit(Write, register); }
        }
        _ => return op_code == LOP_JUMPX,
    }
    true
}

/// The registers from `first` of an operand that counts one more than its
/// values, or 0 for all up to the open ones.
fn values(access: Access, first: u8, count: u8, open: Option<u8>, visit: &mut impl FnMut(Access, u8)) -> bool {
    let first = usize::from(first);
    let end = match (count, open) {
        (0, None) => return false,
        (0, Some(open)) => usize::from(open),
        (count, _) => first + usize::from(count) - 1,
    };
    (first..end).all(|register| u8::try_from(register).map(|register| visit(access, register)).is_ok())
}

/// The arguments of a call on `base`, after the `fixed` registers of its function.
fn arguments(base: u8, fixed: u8, count: u8, open: Option<u8>, visit: &mut impl FnMut(Access, u8)) -> bool {
    let Some(first) = base.checked_add(fixed) else { return false };
    match count {
        0 => values(Access::Read, first, 0, open, visit),
        count => count >= fixed && values(Access::Read, first, count - fixed + 1, open, visit),
    }
}

struct Oracle<'x, 'a> {
    ir: &'x Ir<'a>,
    width: usize,
    /// By block and register, at the start and at the end.
    enter: Vec<Writes>,
    leave: Vec<Writes>,
}

impl Oracle<'_, '_> {
    /// Run one operation over the registers. `read` gets the writes that reach
    /// each operand.
    fn run(&self, id: OpId, held: &mut [Writes], mut read: impl FnMut(&Writes) -> Result<(), String>) -> Result<(), String> {
        let ir = self.ir;
        let op = ir.op(id);
        let word = ir.word(id);
        match op.form {
            Form::Dead => {
                if op.code == LOP_MOVE {
                    held[usize::from(word.a)] = held[usize::from(word.b)].clone();
                }
                return Ok(());
            }
            Form::Step => {
                if word.code != LOP_JUMPBACK {
                    // It writes what its header does.
                    let header = ir.ops.iter().position(|op| matches!(op.form, Form::For { step, .. } if step == id));
                    let header = &ir.ops[header.ok_or("a step without a header")?];
                    for value in header.writes.range() {
                        held[usize::from(ir.values[value].reg.0)] = vec![value as u32];
                    }
                }
                return Ok(());
            }
            Form::Restored(at) => {
                let call = &ir.restored[at as usize];
                let mut pc = op.pc.index();
                while pc < op.end.index() {
                    let known = accesses(ir.code, pc, None, &mut |access, reg| {
                        if access == Access::Write && !call.keeps.contains(&Reg(reg)) {
                            held[usize::from(reg)] = vec![UNWRITTEN];
                        }
                    });
                    let code = ir.code[pc].code;
                    ensure!(known || matches!(code, LOP_JUMPX | LOP_RETURN | LOP_NAMECALL | LOP_NAMECALLUDATA | LOP_CALL | LOP_CALLFB
                        | LOP_SETLIST), "pc {pc}: unknown operands");
                    pc += 1 + usize::from(code.has_aux());
                }
                ensure!(call.results.len() == op.writes.len(), "pc {}: other results", op.pc.0);
                for (value, &reg) in op.writes.range().zip(&call.results) {
                    ensure!(ir.values[value].reg == reg && ir.values[value].definition == Definition::Result(id),
                        "v{value} is no result");
                    if reg.0 != u8::MAX {
                        held[usize::from(reg.0)] = vec![value as u32];
                    }
                }
                return Ok(());
            }
            _ => {}
        }
        let top = op.consumes.known().then(|| {
            let producer = ir.packs[op.consumes.index()].producer;
            ir.word(producer).a
        });
        let mut writes = op.writes.range();
        for access in words(ir, op, top)? {
            match access {
                Ok(reg) => read(&held[usize::from(reg)])?,
                Err(reg) => {
                    let value = writes.next().ok_or_else(|| format!("pc {}: a write is missing", op.pc.0))?;
                    ensure!(ir.values[value].reg == Reg(reg), "pc {}: writes r{reg}", op.pc.0);
                    ensure!(ir.values[value].definition == Definition::Result(id), "v{value} is not of its operation");
                    held[usize::from(reg)] = vec![value as u32];
                }
            }
        }
        ensure!(writes.next().is_none(), "pc {}: a write too many", op.pc.0);
        Ok(())
    }

    fn spread(&mut self) -> Result<(), String> {
        let (ir, width) = (self.ir, self.width);
        loop {
            let mut changed = false;
            for at in (0..ir.blocks.len()).filter(|&at| ir.blocks[at].live) {
                let mut held = self.enter[at * width..][..width].to_vec();
                for op in ir.blocks[at].ops.range() {
                    self.run(OpId(op as u32), &mut held, |_| Ok(()))?;
                }
                for (reg, held) in held.iter().enumerate() {
                    if self.leave[at * width + reg] != *held {
                        self.leave[at * width + reg].clone_from(held);
                    }
                }
                for edge in ir.successors(BlockId(at as u32)) {
                    for (reg, held) in held.iter().enumerate() {
                        changed |= merge(&mut self.enter[edge.target.index() * width + reg], held);
                    }
                }
            }
            if !changed {
                return Ok(());
            }
        }
    }

    /// The writes behind a value, through its joins.
    fn origins(&self, value: ValueId) -> Writes {
        let mut found = Writes::new();
        let (mut todo, mut seen) = (vec![value], std::collections::HashSet::new());
        while let Some(value) = todo.pop() {
            if seen.insert(value) {
                match self.ir.value(value).definition {
                    Definition::Join { .. } => todo.extend(self.ir.inputs(value)),
                    _ => drop(merge(&mut found, &vec![value.0])),
                }
            }
        }
        found
    }
}

/// Where control goes on from a word, by the words alone.
fn follow(ir: &Ir<'_>, mut pc: usize) -> (u32, u32) {
    loop {
        let word = ir.code[pc];
        match word.code {
            LOP_NOP | LOP_COVERAGE | LOP_PREPVARARGS | LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K
            | LOP_FASTCALL3 | LOP_FASTPCALL => pc += 1 + usize::from(word.code.has_aux()),
            LOP_JUMP | LOP_JUMPX if target(ir, pc, word.d()) > pc => pc = target(ir, pc, word.d()),
            LOP_RETURN => return (if word.b == 1 { 0 } else { u32::from(word.a) }, 1 << 16 | u32::from(word.b)),
            _ => return (pc as u32, 0),
        }
    }
}

/// Where a jump word goes, over the trampoline before it if it has one.
fn target(ir: &Ir<'_>, pc: usize, offset: i32) -> usize {
    let near = (pc + 1).wrapping_add_signed(offset as isize);
    match ir.code[near] {
        far if far.code == LOP_JUMPX && offset == -2 => (near + 1).wrapping_add_signed(far.d() as isize),
        _ => near,
    }
}

/// The graph is the one of the words.
fn graph(ir: &Ir<'_>) -> Result<(), String> {
    let mut next = 0;
    for (at, op) in ir.ops.iter().enumerate() {
        ensure!(op.pc.0 == next && op.pc <= op.end, "op {at} leaves a gap");
        ensure!((op.pc.index()..op.end.index()).all(|pc| ir.by_pc[pc].index() == at), "words of op {at}");
        ensure!(ir.blocks[op.block.index()].ops.contains(at), "op {at} is in another block");
        next = op.end.0;
    }
    ensure!(next as usize == ir.code.len(), "words are left out");
    let mut live = vec![false; ir.blocks.len()];
    live[0] = true;
    let mut into = vec![Vec::new(); ir.blocks.len()];
    let mut first = 0;
    for (at, block) in ir.blocks.iter().enumerate() {
        ensure!(block.ops.start == first && !block.ops.is_empty(), "block {at} leaves a gap");
        first = block.ops.end;
        let id = BlockId(at as u32);
        let end = ir.end(id);
        let op = ir.op(end);
        let word = ir.word(end);
        let edges = ir.successors(id);
        ensure!(edges.iter().all(|edge| edge.source == id), "edges of another block");
        for op in block.ops.range() {
            let step = ir.ops[op].form == Form::Step;
            ensure!(!step || op == end.index(), "block {at}: something behind a step");
            ensure!(!step || block.ops.range().all(|other| other == op || ir.ops[other].form == Form::Dead),
                "block {at}: a step has company");
        }
        for edge in edges {
            live[edge.target.index()] |= block.live;
            if block.live {
                into[edge.target.index()].push(EdgeId((block.out.start as usize + into_index(edges, edge)) as u32));
            }
        }
        let starts = |edge: &Edge| ir.ops[ir.block(edge.target).ops.start as usize].pc.index();
        let jumps = |edge: &Edge, to: usize| {
            let from = starts(edge);
            // A `break` above what a turn of the loop shares goes past the close.
            follow(ir, from) == follow(ir, to)
                || ir.code[from].code == LOP_CLOSEUPVALS && follow(ir, from + 1) == follow(ir, to)
        };
        let falls = |edge: &Edge| edge.target.index() == at + 1;
        // A `break` may stop at the close that it jumps past.
        let past_close = |edge: &Edge, to: usize| {
            ir.ops[ir.block(edge.target).ops.range()].iter().find(|op| op.form != Form::Dead)
                .is_some_and(|op| matches!(op.effect, Effect::Close(_)) && follow(ir, op.end.index()) == follow(ir, to))
        };
        let right = match (op.form, word.code, edges) {
            (Form::Boolean(_) | Form::Dead | Form::Restored(_), _, [next]) => falls(next) && next.kind == EdgeKind::Next,
            (Form::For { step, numeric, .. }, _, [exit, body]) => {
                let to = target(ir, op.pc.index(), word.d());
                let behind = ir.op(step).end.index();
                falls(body) && starts(exit) == behind && if numeric { follow(ir, to) == follow(ir, behind) } else { to == ir.op(step).pc.index() }
            }
            (Form::Step, LOP_FORNLOOP | LOP_FORGLOOP, [back, exit]) => {
                let head = ir.ops.iter().find(|op| matches!(op.form, Form::For { step, .. } if step == end)).ok_or("no header")?;
                falls(exit) && back.kind == EdgeKind::Back && starts(back) == head.end.index()
                    && jumps(back, target(ir, op.pc.index(), word.d()))
            }
            (Form::Step, LOP_JUMPBACK, [back]) => back.kind == EdgeKind::Back && starts(back) == target(ir, op.pc.index(), word.d()),
            (Form::Plain, LOP_RETURN, []) => op.code == LOP_RETURN,
            (Form::Plain, LOP_RETURN, [jump]) => op.code == LOP_JUMP && follow(ir, starts(jump)) == follow(ir, op.pc.index()),
            (Form::Plain, LOP_JUMP | LOP_JUMPX | LOP_JUMPBACK, [jump]) => {
                let to = target(ir, op.pc.index(), word.d());
                jump.kind == EdgeKind::Jump && (jumps(jump, to) || past_close(jump, to))
            }
            (Form::Plain, LOP_LOADB, [jump]) if word.c != 0 => {
                jump.kind == EdgeKind::Jump && starts(jump) == op.pc.index() + 1 + usize::from(word.c)
            }
            (Form::Plain, _, [taken, next]) => {
                let to = target(ir, op.pc.index(), word.d());
                taken.kind == EdgeKind::Taken && next.kind == EdgeKind::Fallthrough && falls(next)
                    && (jumps(taken, to) || past_close(taken, to))
            }
            (Form::Plain, _, [next]) => falls(next) && next.kind == EdgeKind::Next,
            // Nothing gets to the last word, which leads nowhere.
            (_, _, []) => !block.live && at + 1 == ir.blocks.len(),
            _ => false,
        };
        ensure!(right, "pc {}: {:?} goes elsewhere: {edges:?}", op.pc.0, op.code);
    }
    for (at, block) in ir.blocks.iter().enumerate() {
        ensure!(block.live == live[at], "block {at} is live: {}", block.live);
        ensure!(ir.entries(BlockId(at as u32)) == into[at], "entries of block {at}");
        let pc = ir.ops[block.ops.start as usize].pc.index();
        for other in 0..ir.blocks.len().min(64) {
            let there = ir.ops[ir.blocks[other].ops.start as usize].pc.index();
            // A block that is one place with another may have been cut in two.
            let same = follow(ir, pc) == follow(ir, there);
            ensure!(!ir.same(BlockId(at as u32), BlockId(other as u32)) || same, "blocks {at} and {other} are not one place");
        }
    }
    Ok(())
}

fn into_index(edges: &[Edge], edge: &Edge) -> usize {
    edges.iter().position(|other| std::ptr::eq(other, edge)).expect("one of them")
}

pub(in crate::engine) fn check(ir: &Ir<'_>, function: &Function) -> Result<(), String> {
    graph(ir)?;
    let width = usize::from(function.max_stack_size);
    let blocks = ir.blocks.len();
    let mut oracle = Oracle { ir, width, enter: vec![Writes::new(); blocks * width], leave: vec![Writes::new(); blocks * width] };
    for reg in 0..width {
        let parameter = reg < usize::from(ir.parameters);
        oracle.enter[reg] = vec![if parameter { reg as u32 } else { UNWRITTEN }];
        ensure!(!parameter || ir.values[reg].reg == Reg(reg as u8) && ir.values[reg].definition == Definition::Parameter,
            "parameter {reg}");
    }
    oracle.spread()?;
    let mut counts = vec![(0, OpId::NONE, 0); ir.values.len()];
    let mut last = (BlockId(0), Reg(0));
    for at in ir.joins as usize..ir.values.len() {
        let id = ValueId(at as u32);
        let Value { definition: Definition::Join { block, .. }, reg, .. } = ir.values[at] else {
            return Err(format!("v{at} is no join"));
        };
        ensure!(at == ir.joins as usize || last < (block, reg), "the joins are out of order");
        last = (block, reg);
        let inputs = ir.inputs(id);
        let mut others = inputs.iter().filter(|&&input| input != id);
        let first = others.next();
        ensure!(others.any(|other| Some(other) != first), "v{at} joins one value");
        for (&input, &edge) in inputs.iter().zip(ir.entries(block)) {
            let source = ir.edges[edge.index()].source;
            let there = &oracle.leave[source.index() * width + usize::from(reg.0)];
            ensure!(oracle.origins(input) == *there, "v{at}: another value comes from block {}", source.0);
            counts[input.index()].2 += 1;
        }
    }
    for (at, block) in ir.blocks.iter().enumerate() {
        let mut held = oracle.enter[at * width..][..width].to_vec();
        for op in block.ops.range() {
            let id = OpId(op as u32);
            let mut reads = ir.operands(id).iter();
            if !block.live {
                ensure!(reads.next().is_none() && ir.op(id).writes.is_empty(), "op {op} is dead but has values");
                continue;
            }
            let pc = ir.op(id).pc.0;
            oracle.run(id, &mut held, |writes| {
                let &value = reads.next().ok_or_else(|| format!("pc {pc}: a read is missing"))?;
                ensure!(oracle.origins(value) == *writes, "pc {pc}: v{} is not what is there: {writes:?}", value.0);
                let count = &mut counts[value.index()];
                count.0 += 1;
                count.1 = id;
                Ok(())
            })?;
            if let Form::Restored(_) = ir.op(id).form {
                // It names its arguments by where they are made.
                for value in reads.by_ref() {
                    let count = &mut counts[value.index()];
                    count.0 += 1;
                    count.1 = id;
                }
            }
            ensure!(reads.next().is_none(), "pc {pc}: a read too many");
        }
    }
    for (at, (value, count)) in ir.values.iter().zip(counts).enumerate() {
        ensure!((value.reads, value.reader, value.joined) == count, "v{at} is counted wrong");
        ensure!(at < ir.joins as usize || value.reads + value.joined > 0, "nothing reads the join v{at}");
    }
    Ok(())
}
