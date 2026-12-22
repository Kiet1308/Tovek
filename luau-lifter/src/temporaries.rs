//! Which register temporaries the lifter writes straight into the one
//! statement that reads them, instead of lifting a statement for each.
//!
//! The first sweep of the SSA inliner would make every such move: the
//! temporary is read once, no statement stands between its definition and its
//! reader (a literal may be further away), and that sweep could not have
//! replaced one of its operands first. A temporary not proven so stays a
//! statement for the inliner to judge.

use std::num::NonZeroU32;

use crate::{bytecode_validate::loop_jump_target, instruction::Instruction, op_code::OpCode};
use OpCode::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Registers([u64; 4]);

impl Registers {
    pub fn all() -> Self {
        Self([u64::MAX; 4])
    }

    pub fn both(&self, other: &Self) -> Self {
        Self(std::array::from_fn(|word| self.0[word] & other.0[word]))
    }

    pub fn either(&self, other: &Self) -> Self {
        Self(std::array::from_fn(|word| self.0[word] | other.0[word]))
    }

    pub fn without(&self, other: &Self) -> Self {
        Self(std::array::from_fn(|word| self.0[word] & !other.0[word]))
    }

    /// Those before a register.
    pub fn below(&self, register: u8) -> Self {
        let (full, part) = (usize::from(register >> 6), (1 << (register & 63)) - 1);
        Self(std::array::from_fn(|word| match word.cmp(&full) {
            std::cmp::Ordering::Less => self.0[word],
            std::cmp::Ordering::Equal => self.0[word] & part,
            std::cmp::Ordering::Greater => 0,
        }))
    }

    pub fn iter(self) -> impl Iterator<Item = u8> {
        self.0.into_iter().enumerate().flat_map(|(index, mut word)| {
            std::iter::from_fn(move || {
                let bit = (word != 0).then(|| word.trailing_zeros() as u8)?;
                word &= word - 1;
                Some(index as u8 * 64 + bit)
            })
        })
    }

    pub fn insert(&mut self, register: u8) {
        self.0[usize::from(register >> 6)] |= 1 << (register & 63);
    }

    pub fn remove(&mut self, register: u8) {
        self.0[usize::from(register >> 6)] &= !(1 << (register & 63));
    }

    pub fn contains(&self, register: u8) -> bool {
        self.0[usize::from(register >> 6)] >> (register & 63) & 1 != 0
    }

    pub fn is_empty(&self) -> bool {
        self.0 == [0; 4]
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    Read,
    /// By a MOVE: copy propagation makes the copy's readers read the original.
    Copy,
    Write,
}

/// Visit the registers the statement lifted from `pc` reads, then those it
/// writes. NAMECALL includes its call; a closure's captures are instructions
/// of their own. `open` is the first register of the open values, if any.
/// False when the instruction is not a known one.
pub(crate) fn accesses(
    instructions: &[Instruction],
    pc: usize,
    open: Option<u8>,
    visit: &mut impl FnMut(Access, u8),
) -> bool {
    use Access::{Copy, Read, Write};
    match instructions[pc] {
        Instruction::BC { op_code, a, b, c, .. } => match op_code {
            LOP_NOP | LOP_PREPVARARGS | LOP_NATIVECALL | LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2
            | LOP_FASTCALL2K | LOP_FASTCALL3 | LOP_FASTPCALL | LOP_CLOSEUPVALS => {}
            LOP_CAPTURE => if a < 2 { visit(Read, b) },
            LOP_LOADNIL | LOP_LOADB | LOP_LOADKX | LOP_GETGLOBAL | LOP_GETUPVAL | LOP_NEWTABLE => visit(Write, a),
            LOP_MOVE => {
                visit(Copy, b);
                visit(Write, a);
            }
            LOP_SETGLOBAL | LOP_SETUPVAL => visit(Read, a),
            LOP_GETTABLE | LOP_ADD | LOP_SUB | LOP_MUL | LOP_DIV | LOP_MOD | LOP_POW | LOP_IDIV | LOP_AND | LOP_OR => {
                visit(Read, b);
                visit(Read, c);
                visit(Write, a);
            }
            LOP_GETTABLEKS | LOP_GETTABLEN | LOP_GETUDATAKS | LOP_ADDK | LOP_SUBK | LOP_MULK | LOP_DIVK | LOP_MODK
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
            LOP_NEWCLASSMEMBER => {
                visit(Read, a);
                visit(Read, c);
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
                let Some(&Instruction::BC { op_code: LOP_CALL | LOP_CALLFB, a, b, c, .. }) = instructions.get(pc + 2)
                    else { return false };
                return arguments(a, 2, b, open, visit) && (c == 0 || values(Write, a, c, open, visit));
            }
            LOP_SETLIST => {
                visit(Read, a);
                return values(Read, b, c, open, visit);
            }
            LOP_GETVARARGS => return b == 0 || values(Write, a, b, open, visit),
            _ => return false,
        },
        Instruction::AD { op_code, a, aux, .. } => match op_code {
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
            _ => return false,
        },
        Instruction::E { op_code, .. } => return op_code == LOP_JUMPX,
    }
    true
}

/// Whether an operator writes a register it reads, or one it reads a copy
/// of: construction finds the variable assigned again (`x ..= y`).
pub(crate) fn updates_in_place(instructions: &[Instruction]) -> bool {
    let mut copied_from = [u8::MAX; 256];
    let mut pc = 0;
    while pc < instructions.len() {
        let (mut reads, mut writes) = (Registers::default(), Registers::default());
        let known = accesses(instructions, pc, None, &mut |access, register| match access {
            Access::Write => writes.insert(register),
            Access::Read | Access::Copy => {
                reads.insert(register);
                if copied_from[usize::from(register)] != u8::MAX { reads.insert(copied_from[usize::from(register)]); }
            }
        });
        if !known { return true; }
        let operation = matches!(instructions[pc], Instruction::BC { op_code: LOP_ADD | LOP_SUB | LOP_MUL | LOP_DIV | LOP_MOD
            | LOP_POW | LOP_IDIV | LOP_ADDK | LOP_SUBK | LOP_MULK | LOP_DIVK | LOP_MODK | LOP_POWK | LOP_IDIVK | LOP_SUBRK
            | LOP_DIVRK | LOP_CONCAT, .. });
        if let Instruction::BC { op_code: LOP_MOVE, a, b, .. } = instructions[pc] {
            copied_from[usize::from(a)] = b;
        } else if operation && (0..=u8::MAX).any(|register| writes.contains(register) && reads.contains(register)) {
            return true;
        }
        pc += unit_length(&instructions[pc]);
    }
    false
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

/// The instructions lifted together from `pc` on.
pub(crate) fn unit_length(instruction: &Instruction) -> usize {
    match instruction {
        Instruction::BC { op_code: LOP_NAMECALL | LOP_NAMECALLUDATA, .. } => 3,
        _ => 1,
    }
}

/// The call of a NAMECALL, or the instruction itself.
fn call(instructions: &[Instruction], pc: usize) -> Instruction {
    let instruction = instructions[pc];
    *instructions.get(pc + unit_length(&instruction) - 1).unwrap_or(&instruction)
}

/// The first register of the values the instruction lifted from `pc` leaves open.
pub(crate) fn opens(instructions: &[Instruction], pc: usize) -> Option<u8> {
    match call(instructions, pc) {
        Instruction::BC { op_code: LOP_CALL | LOP_CALLFB, a, c: 0, .. }
        | Instruction::BC { op_code: LOP_GETVARARGS, a, b: 0, .. } => Some(a),
        _ => None,
    }
}

fn reads_open(instructions: &[Instruction], pc: usize) -> bool {
    matches!(call(instructions, pc), Instruction::BC { op_code: LOP_CALL | LOP_CALLFB | LOP_RETURN, b: 0, .. }
        | Instruction::BC { op_code: LOP_SETLIST, c: 0, .. })
}

/// Whether a block this is lifted into keeps a statement after copy propagation
/// (unless its values stay open for another).
fn keeps_statement(instruction: &Instruction) -> bool {
    !matches!(instruction,
        Instruction::BC { op_code: LOP_NOP | LOP_MOVE | LOP_PREPVARARGS | LOP_NATIVECALL | LOP_FASTCALL | LOP_FASTCALL1
            | LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3 | LOP_FASTPCALL | LOP_CLOSEUPVALS | LOP_CAPTURE, .. }
        | Instruction::AD { op_code: LOP_JUMP | LOP_JUMPBACK, .. }
        | Instruction::E { .. })
}

/// The blocks entered from one that ends with the instruction at `pc`, before `end`.
pub(crate) fn successors(instructions: &[Instruction], pc: usize, end: usize, visit: &mut impl FnMut(usize, bool)) {
    let jump = |offset: isize| ((pc + 1) as isize + offset) as usize;
    match instructions[pc] {
        Instruction::BC { op_code: LOP_RETURN, .. } => {}
        Instruction::BC { op_code: LOP_LOADB, c, .. } if c != 0 => visit(jump(c as isize), false),
        Instruction::AD { op_code: LOP_JUMP | LOP_JUMPBACK, d, .. } => visit(jump(d as isize), false),
        Instruction::E { op_code: LOP_JUMPX, e } => visit(jump(e as isize), false),
        Instruction::AD { op_code: LOP_JUMPIF | LOP_JUMPIFNOT, d, .. } => {
            visit(jump(d as isize), true);
            visit(pc + 1, true);
        }
        Instruction::AD { op_code: LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE
            | LOP_JUMPIFNOTLT | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS, d, .. } => {
            visit(jump(d as isize), true);
            visit(pc + 2, true);
        }
        Instruction::AD { op_code: LOP_FORNPREP, a, d, .. } => {
            let exit = loop_jump_target(instructions, pc, d).min(instructions.len());
            if let Some(step) = (pc + 1..exit).find(|&at| matches!(instructions[at],
                Instruction::AD { op_code: LOP_FORNLOOP, a: loop_a, .. } if loop_a == a))
            {
                visit(step, false);
            }
        }
        Instruction::AD { op_code: LOP_FORGPREP | LOP_FORGPREP_INEXT | LOP_FORGPREP_NEXT, d, .. } => {
            visit(loop_jump_target(instructions, pc, d), false);
        }
        Instruction::AD { op_code: LOP_FORNLOOP | LOP_FORGLOOP, d, .. } => {
            visit(loop_jump_target(instructions, pc, d), true);
            visit(pc + 1, true);
        }
        _ => visit(end, false),
    }
}

#[derive(Clone, Copy)]
struct Operand {
    access: Access,
    register: u8,
    /// Of a write: the block reads it twice or more, so it never is a
    /// temporary of one reader.
    shared: bool,
    /// Of a write: the one instruction that reads it, if nothing else can.
    reader: Option<NonZeroU32>,
}

/// The instructions of one lifted statement.
struct Unit {
    pc: usize,
    /// Index of its first operand; the next unit's is the end.
    operands: usize,
    nop: bool,
    opens: bool,
    reads_open: bool,
    /// A CLOSEUPVALS, or a capture by reference.
    cell: bool,
}

#[derive(Clone, Copy, Default)]
struct Uses {
    all: u8,
    /// Not counting MOVEs.
    direct: u8,
    pc: u32,
}

/// The line of every instruction, and the one the function starts on, above
/// which are those of inlined copies.
#[derive(Clone, Copy, Default)]
pub(crate) struct Lines<'a> {
    pub lines: &'a [Option<u32>],
    pub first: u32,
}

/// As the SSA inliner finds it: the value defined at `pc` was a variable's,
/// evaluated above the line of its one reader.
fn evaluated_above(instructions: &[Instruction], lines: Lines, pc: usize, reader: usize) -> bool {
    let (Some(Some(line)), Some(Some(start))) = (lines.lines.get(pc), lines.lines.get(reader)) else { return false };
    line < start && *line >= lines.first
        && !matches!(instructions[pc], Instruction::BC { op_code: LOP_MOVE | LOP_LOADNIL | LOP_LOADB | LOP_LOADKX | LOP_NEWTABLE, .. }
            | Instruction::AD { op_code: LOP_LOADN | LOP_LOADK | LOP_DUPTABLE, .. })
        && match instructions[reader] {
            Instruction::BC { op_code: LOP_NAMECALL | LOP_NAMECALLUDATA, a, b, .. } => a != b,
            Instruction::BC { op_code: LOP_CALL | LOP_CALLFB | LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN | LOP_GETTABLE
                | LOP_GETTABLEKS | LOP_GETTABLEN | LOP_SETUPVAL | LOP_SETGLOBAL | LOP_NOT | LOP_LENGTH | LOP_MOVE, .. } => true,
            Instruction::BC { op_code: LOP_RETURN, b, .. } => b == 2,
            Instruction::AD { op_code: LOP_JUMPIF | LOP_JUMPIFNOT | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS
                | LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT, .. } => true,
            _ => false,
        }
}

/// What becomes of every register a prototype writes, and where the lifting
/// of its statements stands.
pub(crate) struct Plan {
    units: Vec<Unit>,
    operands: Vec<Operand>,
    /// Of each block: its first unit, and whether no other block's statements
    /// can come to stand before its own.
    blocks: Vec<(usize, bool)>,
    /// Captured by reference somewhere.
    captured: Registers,
    written: Registers,
    /// Registers of variables declared nil: the source may assign them.
    declared: Registers,
    /// The unit being lifted, and the block's registers written so far.
    cursor: usize,
    defined: Registers,
    shared: Registers,
    apart: bool,
}

impl Plan {
    /// `starts` are the first instructions of the blocks, in order. `None`
    /// when some instruction is not a known one.
    pub fn new(instructions: &[Instruction], lines: Lines, starts: &[usize], registers: usize) -> Option<Self> {
        let mut plan = Self {
            units: Vec::with_capacity(instructions.len() + 1), operands: Vec::with_capacity(instructions.len() * 2),
            blocks: Vec::with_capacity(starts.len()), captured: Registers::default(), written: Registers::default(),
            declared: Registers::default(),
            cursor: 0, defined: Registers::default(), shared: Registers::default(), apart: false,
        };
        // Read in some block that has not written it yet.
        let mut exposed = Registers::default();
        let mut edges = Vec::new();
        let mut keeps = Vec::new();
        for (block, &start) in starts.iter().enumerate() {
            let end = starts.get(block + 1).copied().unwrap_or(instructions.len());
            let mut defined = Registers::default();
            let mut open = None;
            let (mut pc, mut last, mut kept) = (start, start, false);
            plan.blocks.push((plan.units.len(), true));
            while pc < end {
                let instruction = &instructions[pc];
                let mut unit = Unit { pc, operands: plan.operands.len(), nop: false, opens: false, reads_open: false, cell: false };
                let mut stops = false;
                match *instruction {
                    Instruction::BC { op_code: LOP_NOP, .. } => {
                        unit.nop = true;
                        plan.units.push(unit);
                        pc += 1;
                        continue;
                    }
                    Instruction::BC { op_code: LOP_CALL | LOP_CALLFB | LOP_NAMECALL | LOP_NAMECALLUDATA | LOP_GETVARARGS
                        | LOP_SETLIST | LOP_RETURN, .. } =>
                    {
                        unit.opens = opens(instructions, pc).is_some();
                        unit.reads_open = reads_open(instructions, pc);
                        stops = matches!(instruction, Instruction::BC { op_code: LOP_RETURN, .. });
                    }
                    Instruction::BC { op_code: LOP_LOADB, c, .. } => stops = c != 0,
                    Instruction::BC { op_code: LOP_CAPTURE, a, b, .. } => {
                        unit.cell = a != 0;
                        if a == 1 { plan.captured.insert(b); }
                    }
                    Instruction::BC { op_code: LOP_CLOSEUPVALS, .. } => unit.cell = true,
                    _ => {}
                }
                let mut fits = true;
                let known = accesses(instructions, pc, open, &mut |access, register| {
                    plan.operands.push(Operand { access, register, shared: false, reader: None });
                    fits &= usize::from(register) < registers;
                    if access == Access::Write {
                        defined.insert(register);
                        plan.written.insert(register);
                    } else if !defined.contains(register) {
                        exposed.insert(register);
                    }
                });
                if !known || !fits { return None; }
                if unit.opens { open = opens(instructions, pc) } else if unit.reads_open { open = None }
                kept |= !unit.opens && keeps_statement(instruction);
                last = pc;
                plan.units.push(unit);
                // The rest of the block is not lifted.
                if stops { break; }
                pc += unit_length(instruction);
            }
            if starts.len() > 1 {
                keeps.push(kept);
                // Nothing follows a jump that ends the code, but a block.
                if start < end {
                    successors(instructions, last, end, &mut |target, conditional| {
                        if let Ok(target) = starts.binary_search(&target) { edges.push((block, target, conditional)); }
                    });
                }
            }
        }
        plan.units.push(Unit {
            pc: usize::MAX, operands: plan.operands.len(), nop: false, opens: false, reads_open: false, cell: false,
        });
        if starts.len() > 1 { plan.separate(&edges, &keeps); }
        plan.find_readers(instructions, lines, &exposed, registers);
        Some(plan)
    }

    /// The SSA cleanup appends a block to its only predecessor when that one
    /// leads nowhere else, once blocks without statements are skipped and a
    /// condition whose two ways became one is gone. So a block stays apart when
    /// two others that keep statements reach it, or its only way in is conditional.
    fn separate(&mut self, edges: &[(usize, usize, bool)], keeps: &[bool]) {
        let mut reached = vec![false; keeps.len()];
        let mut work = vec![0];
        while let Some(block) = work.pop() {
            if std::mem::replace(&mut reached[block], true) { continue; }
            let first = edges.partition_point(|edge| edge.0 < block);
            work.extend(edges[first..].iter().take_while(|edge| edge.0 == block).map(|edge| edge.1));
        }
        #[derive(Clone, Copy, Default)]
        struct Ways { count: usize, conditional: bool, keeper: Option<usize>, keepers: bool }
        let mut ways = vec![Ways::default(); keeps.len()];
        // The function's entry is a block of its own, without statements.
        ways[0].count = 1;
        for &(from, target, conditional) in edges.iter().filter(|edge| reached[edge.0]) {
            let ways = &mut ways[target];
            ways.count += 1;
            ways.conditional = conditional;
            if keeps[from] { ways.keepers |= ways.keeper.replace(from).is_some_and(|keeper| keeper != from); }
        }
        for (block, ways) in ways.into_iter().enumerate() {
            self.blocks[block].1 = ways.keepers || (ways.count == 1 && (ways.conditional || block == 0));
        }
    }

    fn find_readers(&mut self, instructions: &[Instruction], lines: Lines, exposed: &Registers, registers: usize) {
        let mut uses = vec![Uses::default(); registers];
        for block in 0..self.blocks.len() {
            let first = self.blocks[block].0;
            let end = self.blocks.get(block + 1).map_or(self.units.len() - 1, |next| next.0);
            if first == end { continue; }
            let returns = matches!(instructions[self.units[end - 1].pc], Instruction::BC { op_code: LOP_RETURN, .. });
            for (register, uses) in uses.iter_mut().enumerate() {
                // A later block may read it.
                *uses = Uses { all: if !returns && exposed.contains(register as u8) { 2 } else { 0 }, ..Uses::default() };
            }
            for unit in (first..end).rev() {
                let pc = self.units[unit].pc as u32;
                // Reads come before writes.
                for operand in self.operands[self.units[unit].operands..self.units[unit + 1].operands].iter_mut().rev() {
                    let uses = &mut uses[usize::from(operand.register)];
                    if operand.access == Access::Write {
                        let uses = std::mem::take(uses);
                        operand.reader = if uses.all == 1 && !evaluated_above(instructions, lines, pc as usize, uses.pc as usize) { NonZeroU32::new(uses.pc) } else { None };
                        if operand.reader.is_none() && matches!(instructions[pc as usize], Instruction::BC { op_code: LOP_LOADNIL, .. }) {
                            self.declared.insert(operand.register);
                        }
                        operand.shared = uses.direct >= 2;
                    } else {
                        uses.all = uses.all.saturating_add(1);
                        uses.direct = uses.direct.saturating_add(u8::from(operand.access == Access::Read));
                        uses.pc = pc;
                    }
                }
            }
        }
    }

    pub fn enter(&mut self, block: usize) {
        (self.cursor, self.apart) = self.blocks[block];
        self.defined = Registers::default();
        self.shared = Registers::default();
    }

    fn operands(&self, unit: usize) -> &[Operand] {
        &self.operands[self.units[unit].operands..self.units[unit + 1].operands]
    }

    /// Pass the units before instruction `pc`.
    pub fn advance(&mut self, pc: usize) {
        while self.units[self.cursor].pc < pc {
            for operand in &self.operands[self.units[self.cursor].operands..self.units[self.cursor + 1].operands] {
                if operand.access != Access::Write { continue; }
                self.defined.insert(operand.register);
                if operand.shared { self.shared.insert(operand.register) } else { self.shared.remove(operand.register) }
            }
            self.cursor += 1;
        }
    }

    /// The one instruction that reads what the current one writes to `register`.
    pub fn reader(&self, register: u8) -> Option<usize> {
        let operand = self.operands(self.cursor).last().filter(|operand| operand.register == register)?;
        operand.reader.filter(|_| !self.is_captured(register) && !self.declared.contains(register)).map(|reader| reader.get() as usize)
    }

    pub fn captures_nothing(&self) -> bool {
        self.captured.is_empty()
    }

    pub fn is_captured(&self, register: u8) -> bool {
        self.captured.contains(register)
    }

    /// Written earlier in the block.
    pub fn is_defined(&self, register: u8) -> bool {
        self.defined.contains(register)
    }

    /// No statement before this one in the block defines `register` for one
    /// reader alone, so the inliner has nothing to put in a read of it here.
    pub fn is_closed(&self, register: u8) -> bool {
        if self.defined.contains(register) {
            self.shared.contains(register)
        } else {
            self.apart || !self.written.contains(register)
        }
    }

    /// Whether the current unit may take pending values: the operands it has
    /// before them must not be cells a moved call could write, and what it
    /// leaves open must belong to the next statement.
    pub fn takes_pending(&self) -> bool {
        let opens = self.units[self.cursor].opens;
        if opens && !self.next_reads_open(self.cursor) { return false; }
        self.captured.is_empty() || !(opens || self.operands(self.cursor).iter()
            .any(|operand| operand.access != Access::Write && self.is_captured(operand.register)))
    }

    fn next_reads_open(&self, unit: usize) -> bool {
        self.units[unit + 1..].iter().find(|unit| !unit.nop).is_some_and(|unit| unit.reads_open)
    }

    /// Whether the current unit's write to `register` may wait for `reader`: a
    /// literal, or a copy of `source` that still holds the same value there.
    /// Neither the inliner's scans nor the capture analysis, which looks at
    /// whether a capture or close comes `first` in its block, may notice.
    pub fn may_wait(&self, instructions: &[Instruction], register: u8, reader: usize, source: Option<u8>, first: bool) -> bool {
        let mut defined = Registers::default();
        let mut unit = self.cursor + 1;
        while self.units[unit].pc < reader {
            if first && self.units[unit].cell { return false; }
            for operand in self.operands(unit) {
                let allowed = match operand.access {
                    Access::Write => {
                        defined.insert(operand.register);
                        source != Some(operand.register)
                    }
                    // A scan from here stays after the definition.
                    Access::Read | Access::Copy => {
                        source.is_some() || defined.contains(operand.register) || self.is_closed(operand.register)
                    }
                };
                if !allowed { return false; }
            }
            unit += 1;
        }
        takes_value(&instructions[reader], register, source.is_none())
            && (source.is_none() || !self.units[unit].opens || self.next_reads_open(unit))
    }
}

/// Whether the lifter reads `register` here as an ordinary operand (and, for a
/// `literal`, one whose place and reduction do not depend on the others').
fn takes_value(instruction: &Instruction, register: u8, literal: bool) -> bool {
    match *instruction {
        Instruction::BC { op_code: LOP_CAPTURE, .. } => false,
        Instruction::BC { op_code: LOP_SETLIST, a, .. } => a != register,
        // A function stored under its own name may move there (`assignment_preserves_function_name`).
        Instruction::BC { op_code: LOP_SETTABLE, c, .. } => !literal || c != register,
        Instruction::BC { op_code: LOP_MOVE | LOP_AND | LOP_OR | LOP_ANDK | LOP_ORK | LOP_NOT | LOP_MINUS | LOP_LENGTH
            | LOP_NEWCLASSMEMBER, .. } => !literal,
        Instruction::BC { .. } => true,
        Instruction::AD { op_code: LOP_JUMPIF | LOP_JUMPIFNOT | LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT
            | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN
            | LOP_JUMPXEQKS, .. } => !literal,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use crate::{deserializer::{constant::Constant, function::Function}, instruction::Instruction, lifter::Lifter, op_code::OpCode::{self, *}};

    fn bc(op_code: OpCode, a: u8, b: u8, c: u8) -> Instruction {
        Instruction::BC { op_code, a, b, c, aux: 0 }
    }

    fn ad(op_code: OpCode, a: u8, d: i16) -> Instruction {
        Instruction::AD { op_code, a, d, aux: 0 }
    }

    /// The statements lifted from all blocks, how many values moved, and where
    /// the versions and first reads of those and of the copies are numbered.
    fn lift(instructions: Vec<Instruction>) -> (Vec<String>, usize, Vec<(usize, bool)>) {
        let first = ast::current_local_id();
        let function = Function { max_stack_size: 8, num_parameters: 2, num_upvalues: 0, is_vararg: false, flags: 0,
            instructions, constants: vec![Constant::String(1), Constant::Number(std::f64::consts::PI)], functions: vec![],
            line_defined: 0, function_name: 0, line_gap_log2: None, line_info_delta: None, abs_line_info_delta: None,
            has_debug_info: false, debug_locals: vec![], debug_upvalue_name_indices: vec![], type_info: None };
        let function = Lifter::lift(&vec![function], &[b"key"], 6, 0, None, &[], false, None).0;
        let mut statements = Vec::new();
        for block in function.graph().node_weights() {
            statements.extend(block.iter().map(|statement| {
                let mut text = statement.to_string();
                for register in 0..8 { text = text.replace(&format!("UNNAMED_{}", first + register), &format!("r{register}")); }
                text
            }));
        }
        let versions = function.moved_versions.iter().flatten().map(|(at, read)| (*at, read.is_some())).collect();
        (statements, function.moved_temporaries.iter().sum(), versions)
    }

    #[test]
    fn temporaries_of_one_reader_move_in_order_of_evaluation() {
        // f(5, t[1])[2], with f and t the parameters.
        let (statements, moved, versions) = lift(vec![
            bc(LOP_MOVE, 2, 0, 0), ad(LOP_LOADN, 3, 5), bc(LOP_GETTABLEN, 4, 1, 0), bc(LOP_CALL, 2, 3, 2),
            bc(LOP_GETTABLEN, 2, 2, 1), bc(LOP_RETURN, 2, 2, 0),
        ]);
        assert_eq!(statements, ["return r0(5, r1[1])[2]"]);
        // The literal, the two fields and the call; the copy never was one.
        assert_eq!(moved, 4);
        // f, its copy, the literal, t, its field, the call and its field.
        assert_eq!(versions, [true, false, false, true, false, false, false].map(|read| (0, read)));
    }

    #[test]
    fn values_read_again_or_out_of_order_stay_statements() {
        // Read twice.
        let (statements, moved, _) = lift(vec![bc(LOP_GETTABLEN, 2, 1, 0), bc(LOP_ADD, 2, 2, 2), bc(LOP_RETURN, 2, 2, 0)]);
        assert_eq!((statements.len(), moved), (2, 1));
        // A register the copy reads is written before its reader.
        let (statements, ..) = lift(vec![
            bc(LOP_MOVE, 2, 0, 0), bc(LOP_GETTABLEN, 0, 1, 0), bc(LOP_CALL, 2, 1, 1), bc(LOP_RETURN, 0, 2, 0),
        ]);
        assert_eq!(statements, ["r2 = r0", "r0 = r1[1]", "r2()", "return r0"]);
        // Only the last evaluated moves; locals are numbered as they are named.
        let (statements, ..) = lift(vec![
            bc(LOP_GETTABLEN, 3, 0, 0), bc(LOP_GETTABLEN, 2, 1, 0), bc(LOP_CALL, 2, 2, 1), bc(LOP_RETURN, 0, 1, 0),
        ]);
        assert_eq!(statements, ["r2 = r0[1]", "r1[1](r2)", "return"]);
        // `math.pi` may run code where it prints, so nothing moves past it.
        let (statements, ..) = lift(vec![
            ad(LOP_LOADK, 2, 1), bc(LOP_GETTABLEN, 3, 1, 0), bc(LOP_CALL, 0, 1, 1), bc(LOP_RETURN, 2, 3, 0),
        ]);
        assert_eq!(statements.len(), 4);
    }

    #[test]
    fn copies_and_literals_wait_only_within_their_block_and_cell() {
        // Captured by reference: the copy is a snapshot of the cell.
        let mut capture = vec![bc(LOP_MOVE, 2, 0, 0), bc(LOP_CALL, 2, 1, 1), bc(LOP_RETURN, 0, 1, 0)];
        assert_eq!(lift(capture.clone()).0, ["r0()", "return"]);
        capture.insert(2, bc(LOP_CAPTURE, 1, 0, 0));
        let plan = super::Plan::new(&capture, Default::default(), &[0], 8).unwrap();
        assert!(plan.is_captured(0) && !plan.is_captured(2));
        // Read by the other block too.
        let (statements, ..) = lift(vec![
            ad(LOP_LOADN, 2, 7), ad(LOP_JUMPIF, 0, 1), bc(LOP_RETURN, 2, 2, 0), bc(LOP_RETURN, 2, 2, 0),
        ]);
        assert!(statements.contains(&"r2 = 7".to_string()), "{statements:?}");
    }

    /// What SSA construction leaves of a function with one upvalue, versions
    /// numbered as they appear, and the register of each.
    fn constructed(instructions: &[Instruction], in_versions: bool) -> (Vec<String>, Vec<usize>, usize) {
        use ast::LocalRw;
        ast::reset_local_ids();
        let functions = vec![Function { max_stack_size: 8, num_parameters: 2, num_upvalues: 1, is_vararg: false, flags: 0,
            instructions: instructions.to_vec(), constants: vec![Constant::String(1)], functions: vec![],
            line_defined: 0, function_name: 0, line_gap_log2: Some(1), line_info_delta: Some(vec![0; instructions.len()]),
            abs_line_info_delta: Some((0..instructions.len()).map(|interval| u32::from(interval == 0)).collect()), has_debug_info: false, debug_locals: vec![],
            debug_upvalue_name_indices: vec![], type_info: None }];
        let (mut function, upvalues, _) = Lifter::lift(&functions, &[b"key"], 6, 0, None, &[], false, in_versions.then_some(1 << 40));
        assert_eq!(function.single_block, in_versions);
        function.lifted_ids = 0..ast::current_local_id();
        ast::set_local_id_base(1 << 40);
        let (_, registers, cells, passed) = cfg::ssa::construct(&mut function, &upvalues);
        assert!(passed.is_empty());
        let mut locals = Vec::<ast::RcLocal>::new();
        let mut texts = Vec::new();
        for statement in function.graph().node_weights().flat_map(|block| block.iter()) {
            for local in statement.values_read().into_iter().chain(statement.values_written()) {
                if !locals.contains(local) { locals.push(local.clone()); }
            }
            texts.push(statement.to_string());
        }
        for (index, local) in locals.iter().enumerate() {
            for text in &mut texts { *text = text.replace(&format!("UNNAMED_{}", local.stable_id()), &format!("v{index}.")); }
        }
        let first = |local: &ast::RcLocal| locals.iter().position(|other| registers.get(other) == registers.get(local)).unwrap();
        (texts, locals.iter().map(first).collect(), cells.iter().map(|cell| cell.1.len()).sum())
    }

    #[test]
    fn one_block_is_lifted_as_construction_writes_it() {
        for (instructions, statements) in [
            // A value moved, a copy, an unread
            // parameter. Updates in place take construction's other way.
            (vec![bc(LOP_GETTABLEN, 2, 1, 0), bc(LOP_MOVE, 3, 1, 0), bc(LOP_CALL, 2, 2, 2), bc(LOP_ADD, 5, 2, 2),
                bc(LOP_MOVE, 4, 5, 0), bc(LOP_CALL, 4, 1, 1), bc(LOP_RETURN, 5, 3, 0)], 4),
            // The upvalue read, written and read again.
            (vec![bc(LOP_GETUPVAL, 2, 0, 0), bc(LOP_ADD, 3, 2, 0), bc(LOP_SETUPVAL, 3, 0, 0), bc(LOP_GETUPVAL, 3, 0, 0),
                bc(LOP_CALL, 3, 1, 1), bc(LOP_RETURN, 0, 1, 0)], 3),
        ] {
            let general = constructed(&instructions, false);
            assert_eq!(constructed(&instructions, true), general);
            assert_eq!(general.0.len(), statements, "{general:?}");
        }
    }

    #[test]
    fn unknown_instructions_and_registers_refuse_a_plan() {
        assert!(super::Plan::new(&[bc(LOP_BREAK, 0, 0, 0)], Default::default(), &[0], 8).is_none());
        assert!(super::Plan::new(&[bc(LOP_MOVE, 8, 0, 0)], Default::default(), &[0], 8).is_none());
        assert!(super::Plan::new(&[bc(LOP_CALL, 0, 0, 1)], Default::default(), &[0], 8).is_none());
        // The block after a last jump has no instructions.
        assert_eq!(lift(vec![bc(LOP_CALL, 0, 1, 1), ad(LOP_JUMPBACK, 0, -2)]).0, ["r0()"]);
    }
}
