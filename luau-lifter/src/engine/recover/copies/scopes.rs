//! What the registers of a caller hold where a copy stands.

use super::{
    jump_target, length, opcode, operations,
    words::{self, Word},
};
use crate::{
    deserializer::chunk::Chunk,
    instruction::Instruction,
    op_code::OpCode::*,
    temporaries::{self, Access, Registers},
};

/// One operation, and what it does to the registers.
pub(super) struct Step {
    pub pc: usize,
    pub reads: Registers,
    pub writes: Registers,
    next: Option<usize>,
    target: Option<usize>,
}

/// What the registers of a function are for, at each instruction.
pub(super) struct Scopes {
    /// Read before they are written again.
    pub live: Vec<Registers>,
    /// Maybe shared with a closure.
    pub shared: Vec<Registers>,
    /// Of a local that was declared and not used since.
    pub declared: Vec<Registers>,
    pub steps: Vec<Step>,
    /// (where it leads, the jump), in order.
    pub jumps: Vec<(usize, usize)>,
}

pub(super) fn takes_open(instruction: Instruction) -> bool {
    matches!(
        instruction,
        Instruction::BC {
            op_code: LOP_CALL | LOP_CALLFB | LOP_RETURN,
            b: 0,
            ..
        } | Instruction::BC {
            op_code: LOP_SETLIST,
            c: 0,
            ..
        }
    )
}

impl Scopes {
    /// Of a function whose every instruction is known. `copied` tells the code
    /// of other functions.
    pub fn of(
        chunk: &Chunk<'_>,
        function: usize,
        copied: impl Fn(usize) -> bool,
    ) -> Option<Self> {
        let code = &chunk.functions[function].instructions;
        let mut live = vec![Registers::default(); code.len() + 1];
        let mut shared = vec![Registers::default(); code.len() + 1];
        let mut open = None;
        let mut steps = Vec::new();
        let mut jumps = Vec::new();
        let mut locals = Vec::new();
        let mut declared = shared.clone();
        let mut held = false;
        for pc in operations(code) {
            let (mut reads, mut writes) = (Registers::default(), Registers::default());
            let mut opened = Registers::default();
            let mut visit = |access: Access, register: u8| match access {
                Access::Write => writes.insert(register),
                Access::Read | Access::Copy => reads.insert(register),
            };
            let known = match code[pc] {
                // Its call is an operation of its own here.
                Instruction::BC {
                    op_code: LOP_NAMECALL | LOP_NAMECALLUDATA,
                    a,
                    b,
                    ..
                } => {
                    visit(Access::Read, b);
                    visit(Access::Write, a);
                    visit(Access::Write, a.checked_add(1)?);
                    true
                }
                instruction => {
                    temporaries::accesses(code, pc, open, &mut visit)
                        || opcode(instruction) == LOP_COVERAGE
                }
            };
            for capture in pc + 1..pc + length(code, pc) {
                if let Instruction::BC {
                    op_code: LOP_CAPTURE,
                    a: kind @ (0 | 1),
                    b,
                    ..
                } = code[capture]
                {
                    // A function that names itself takes the register it was just
                    // put in.
                    if !writes.contains(b) {
                        reads.insert(b);
                    }
                    if kind == 1 {
                        opened.insert(b);
                    }
                }
            }
            let closed = match code[pc] {
                Instruction::BC {
                    op_code: LOP_CLOSEUPVALS,
                    a,
                    ..
                } => Some(a),
                _ => None,
            };
            if !known {
                return None;
            }
            if takes_open(code[pc]) {
                open = None;
            }
            if let Instruction::BC {
                op_code: LOP_CALL | LOP_CALLFB,
                a,
                c: 0,
                ..
            }
            | Instruction::BC {
                op_code: LOP_GETVARARGS,
                a,
                b: 0,
                ..
            } = code[pc]
            {
                open = Some(a);
            }
            let (word, next) = match opcode(code[pc]) {
                LOP_GETVARARGS | LOP_PREPVARARGS => (Word::Nothing, pc + 1),
                _ => words::read(chunk, function, pc)?,
            };
            let falls = !matches!(
                word,
                Word::Return { .. } | Word::Act(words::Act { falls: false, .. })
            );
            let target = match word {
                Word::Test { target, .. } => Some(target),
                Word::Act(act) => act.target,
                _ => None,
            };
            let next = falls.then_some(next);
            let declares = opcode(code[pc]) == LOP_LOADNIL && !copied(pc);
            held |= declares || opened != Registers::default();
            jumps.extend(jump_target(code, pc).map(|target| (target, pc)));
            locals.push((opened, closed, declares));
            steps.push(Step {
                pc,
                reads,
                writes,
                next,
                target,
            });
        }
        let mut changed = held;
        while changed {
            changed = false;
            for (&(opened, closed, declares), step) in locals.iter().zip(&steps) {
                let &Step {
                    pc,
                    reads,
                    writes,
                    next,
                    target,
                } = step;
                let idle = if declares {
                    declared[pc].either(&writes)
                } else {
                    declared[pc].without(&writes).without(&reads)
                };
                let mut after = shared[pc].either(&opened);
                if let Some(from) = closed {
                    for register in shared[pc].iter().filter(|&register| register >= from) {
                        after.remove(register);
                    }
                }
                for successor in next.into_iter().chain(target) {
                    let held = shared.get_mut(successor)?;
                    let met = held.either(&after);
                    changed |= met != *held;
                    *held = met;
                    let held = &mut declared[successor];
                    let met = held.either(&idle);
                    changed |= met != *held;
                    *held = met;
                }
            }
        }
        let mut changed = true;
        while changed {
            changed = false;
            for step in steps.iter().rev() {
                let pc = step.pc;
                let mut after = Registers::default();
                for successor in step.next.into_iter().chain(step.target) {
                    after = after.either(live.get(successor)?);
                }
                let before = after.without(&step.writes).either(&step.reads).either(&shared[pc]);
                if before != live[pc] {
                    live[pc] = before;
                    changed = true;
                }
            }
        }
        jumps.sort_unstable();
        Some(Self {
            live,
            shared,
            declared,
            steps,
            jumps,
        })
    }
}
