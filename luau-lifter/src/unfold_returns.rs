//! Luau returns where it would jump to a `return`:
//!
//! ```lua
//! local found                  LOADNIL found
//! for _, item in items do      FORGPREP ...
//!     if item.ready then       JUMPIFNOT ...
//!         found = item         MOVE found item
//!         break                RETURN found      <- JUMP to the last RETURN
//!     end
//! end
//! return found                 RETURN found
//! ```
//!
//! The jump comes back where the register is that of a variable the source
//! declares and assigns later, and inside `return a or b and c`, whose other
//! operands jump to the last RETURN with the value they test.

use rustc_hash::FxHashSet;

use crate::{
    deserializer::function::Function,
    instruction::Instruction,
    op_code::OpCode::{
        LOP_FORGLOOP, LOP_FORGPREP, LOP_FORGPREP_INEXT, LOP_FORGPREP_NEXT, LOP_FORNLOOP, LOP_FORNPREP, LOP_JUMP, LOP_JUMPIF,
        LOP_JUMPIFNOT, LOP_LOADNIL, LOP_RETURN,
    },
    temporaries::{accesses, opens, successors, unit_length, Access, Registers},
};

/// `inlined`: the lines of functions Luau inlined, whose copies keep their form.
pub(crate) fn unfold(function: &mut Function, lines: &[Option<u32>], inlined: &[bool]) {
    let returned = |instruction: &Instruction| match *instruction {
        Instruction::BC { op_code: LOP_RETURN, a, b: 2, .. } => Some(a),
        _ => None,
    };
    let returns = function.instructions.iter().enumerate()
        .filter_map(|(pc, instruction)| Some((pc, returned(instruction)?)))
        .collect::<Vec<_>>();
    if returns.len() < 2 { return; }
    let Some(units) = Units::of(&function.instructions) else { return };
    let jumps = returns.iter().enumerate().filter_map(|(index, &(pc, register))| {
        let target = returns[index + 1..].iter().find(|&&(_, other)| other == register)?.0;
        // Its line is that of the statement before the jump.
        let unit = units.at.iter().position(|unit| unit.pc == pc)?;
        if units.chained(function, pc, target, register) { return Some((pc, target)); }
        let before = units.at[..unit].last()?;
        let line = |pc: usize| lines.get(pc).copied().flatten();
        if line(pc)? != line(before.pc + before.length - 1)? || line(target)? <= line(pc)?
            || inlined.get(line(pc)? as usize).is_some_and(|inlined| *inlined) { return None; }
        let stored = units.at[..unit].iter().rposition(|unit| unit.writes.contains(register))?;
        // Stored on the way to it.
        if units.at[stored + 1..=unit].iter().any(|unit| units.leaders.contains(&unit.pc)) { return None; }
        units.declared(function, stored, register).then_some((pc, target))
    }).collect::<Vec<_>>();
    for (pc, target) in jumps {
        let Ok(d) = i16::try_from(target - pc - 1) else { continue };
        function.instructions[pc] = Instruction::AD { op_code: LOP_JUMP, a: 0, d, aux: 0 };
    }
}

/// A loop's back edge to the jump its body begins with goes where that jump
/// does (`for i = 1, n do break end`), so none is left. The same edge, put
/// back to the body, closes the loop again.
pub(crate) fn close_loops(function: &mut Function) {
    let code = &mut function.instructions;
    for step in 0..code.len() {
        let Instruction::AD { op_code: op_code @ (LOP_FORNLOOP | LOP_FORGLOOP), a, d, aux } = code[step] else { continue };
        let Some(target) = (step + 1).checked_add_signed(d as isize) else { continue };
        let Some(body) = code[..step].iter().rposition(|instruction| matches!(*instruction,
            Instruction::AD { op_code: LOP_FORNPREP | LOP_FORGPREP | LOP_FORGPREP_NEXT | LOP_FORGPREP_INEXT, a: base, .. } if base == a))
            .map(|prepare| prepare + 1) else { continue };
        let leaves = target != body && match (code[body], code.get(target)) {
            (Instruction::AD { op_code: LOP_JUMP, d, .. }, _) => (body + 1).checked_add_signed(d as isize) == Some(target),
            // A jump to a `return` is one.
            (Instruction::BC { op_code: LOP_RETURN, a, b, .. }, Some(&Instruction::BC { op_code: LOP_RETURN, a: other, b: count, .. })) =>
                (a, b) == (other, count),
            _ => false,
        };
        if leaves && let Ok(d) = i16::try_from(body as isize - step as isize - 1) {
            code[step] = Instruction::AD { op_code, a, d, aux };
        }
    }
}

struct Unit {
    pc: usize,
    length: usize,
    reads: Registers,
    writes: Registers,
}

struct Units {
    at: Vec<Unit>,
    leaders: FxHashSet<usize>,
}

impl Units {
    /// `None` where an instruction is unknown.
    fn of(instructions: &[Instruction]) -> Option<Self> {
        let mut units = Self { at: Vec::new(), leaders: FxHashSet::default() };
        let mut open = None;
        let mut pc = 0;
        while pc < instructions.len() {
            let mut unit = Unit { pc, length: unit_length(&instructions[pc]), reads: Registers::default(), writes: Registers::default() };
            let known = accesses(instructions, pc, open, &mut |access, register| match access {
                Access::Write => unit.writes.insert(register),
                Access::Read | Access::Copy => unit.reads.insert(register),
            });
            if !known { return None; }
            open = opens(instructions, pc).or(open);
            let next = pc + unit.length;
            successors(instructions, pc, next, &mut |target, _| if target != next { units.leaders.insert(target); });
            pc = next;
            units.at.push(unit);
        }
        Some(units)
    }

    /// Whether `pc` stands between a test of the register that keeps its value
    /// for the RETURN at `target` and that RETURN: both are in one expression.
    fn chained(&self, function: &Function, pc: usize, target: usize, register: u8) -> bool {
        self.leaders.contains(&target) && self.at.iter().take_while(|unit| unit.pc < pc).any(|unit| {
            matches!(function.instructions[unit.pc], Instruction::AD { op_code: LOP_JUMPIF | LOP_JUMPIFNOT, a, d, .. }
                if a == register && (unit.pc + 1).checked_add_signed(isize::from(d)) == Some(target))
        })
    }

    /// Whether the register of the value stored at `stored` is one a `local`
    /// without a value declares, which nothing has read.
    fn declared(&self, function: &Function, stored: usize, register: u8) -> bool {
        let Some(declared) = self.at[..stored].iter().rposition(|unit| matches!(function.instructions[unit.pc],
            Instruction::BC { op_code: LOP_LOADNIL, a, .. } if a == register)) else { return false };
        // `return nil` loads one too.
        let returns = |unit: &Unit| matches!(function.instructions[unit.pc], Instruction::BC { op_code: LOP_RETURN, a, b: 2, .. } if a == register);
        !returns(&self.at[declared + 1])
            && self.at[declared + 1..stored].iter().all(|unit| !unit.reads.contains(register) || returns(unit))
            && !self.at[stored].reads.contains(register)
    }
}
