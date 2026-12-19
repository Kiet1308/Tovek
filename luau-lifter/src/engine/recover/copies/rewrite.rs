//! Put the calls in and move every address behind them.

use super::{jump_target, opcode};
use crate::{deserializer::function::Function, instruction::Instruction, op_code::OpCode::*};
use std::{cmp::Reverse, ops::Range};

/// What goes first where several edits start in one place.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Rank {
    /// One more capture of the closure made before it.
    Capture,
    /// The function of a call, by how many edits were made before: the call
    /// around others loads its own first.
    Load(Reverse<usize>),
    Replace,
}

/// Code whose registers from one on move up or down.
pub(super) struct Shift {
    pub code: Range<usize>,
    pub from: u8,
    pub by: i16,
    /// How many edits were made before it: what they put there moves too.
    pub edits: usize,
}

pub(super) struct Edit {
    pub start: usize,
    pub end: usize,
    pub code: Vec<Instruction>,
    pub line: Option<u32>,
    /// The call among `code`.
    pub call: Option<usize>,
    pub rank: Rank,
}

pub(super) fn apply(
    f: &mut Function,
    lines: &mut Vec<Option<u32>>,
    mut edits: Vec<Edit>,
    shifts: &[Shift],
    calls: &mut Vec<u32>,
    origins: &mut Option<Vec<u32>>,
) {
    // The locals of a copy go with it.
    let within = |start: usize, end: usize| {
        edits.iter().any(|edit| edit.call.is_some() && edit.start <= start && end <= edit.end)
    };
    f.debug_locals.retain(|local| !within(local.start_pc, local.end_pc));
    if let Some(types) = &mut f.type_info {
        types.local_types.retain(|local| !within(local.start_pc, local.end_pc));
    }
    let mut old = std::mem::take(&mut f.instructions);
    let raised = shift(f, &mut old, &mut edits, shifts);
    edits.sort_by_key(|edit| (edit.start, edit.rank));
    let earlier = origins.take();
    let origin = |pc: usize| match &earlier {
        Some(origins) => origins[pc],
        None => pc as u32,
    };
    let size = old.len() + edits.iter().map(|edit| edit.code.len()).sum::<usize>();
    let mut code = Vec::with_capacity(size);
    let mut new_lines = Vec::with_capacity(size);
    let mut new_origins = Vec::with_capacity(size);
    let mut new_calls = Vec::new();
    // Where each old word went; one inside a copy, to the call. Only a word
    // that stays has an address of its own.
    let mut moved = vec![0usize; old.len() + 1];
    let mut stays = vec![true; old.len() + 1];
    let mut placed = moved.clone();
    let mut top = usize::from(f.max_stack_size) + raised;
    let mut pending = edits.iter().peekable();
    let mut pc = 0;
    loop {
        // A jump to this place runs what edits put here, but for a capture of
        // the closure above.
        let here = pc;
        let mut entry = None;
        while let Some(edit) = pending.next_if(|edit| edit.start == here && pc == here) {
            if edit.rank != Rank::Capture {
                entry.get_or_insert(code.len());
            }
            moved[edit.start..edit.end].fill(code.len());
            stays[edit.start..edit.end].fill(false);
            for (index, &instruction) in edit.code.iter().enumerate() {
                if edit.call == Some(index) {
                    new_calls.push(code.len() as u32);
                }
                if let Instruction::BC {
                    op_code: LOP_CALL,
                    a,
                    b,
                    c,
                    ..
                } = instruction
                {
                    top = top.max(usize::from(a) + usize::from(b.max(c)).max(1));
                }
                code.push(instruction);
                new_lines.push(edit.line);
                new_origins.push(origin(edit.start.min(old.len() - 1)));
            }
            pc = edit.end;
        }
        moved[here] = entry.unwrap_or(code.len());
        if pc != here {
            continue;
        }
        if pc == old.len() {
            break;
        }
        placed[pc] = code.len();
        code.push(old[pc]);
        new_lines.push(lines[pc]);
        new_origins.push(origin(pc));
        pc += 1;
    }
    let mut pc = 0;
    while pc < old.len() {
        if stays[pc]
            && let Some(target) = jump_target(&old, pc).filter(|&target| target <= old.len())
        {
            let here = placed[pc];
            let offset = moved[target] as i64 - here as i64 - 1;
            // What each function may grow by keeps every offset in its field.
            match &mut code[here] {
                Instruction::BC { c, .. } => *c = u8::try_from(offset).unwrap(),
                Instruction::AD { d, .. } => *d = i16::try_from(offset).unwrap(),
                Instruction::E { e, .. } => *e = offset as i32,
            }
        }
        pc += 1 + usize::from(opcode(old[pc]).has_aux());
    }
    *calls = calls
        .iter()
        .filter(|&&call| stays[call as usize])
        .map(|&call| placed[call as usize] as u32)
        .chain(new_calls)
        .collect();
    calls.sort_unstable();
    let range = |start: &mut usize, end: &mut usize| {
        *start = moved[(*start).min(old.len())];
        *end = moved[(*end).min(old.len())];
        start < end
    };
    f.debug_locals
        .retain_mut(|local| range(&mut local.start_pc, &mut local.end_pc));
    if let Some(types) = &mut f.type_info {
        types
            .local_types
            .retain_mut(|local| range(&mut local.start_pc, &mut local.end_pc));
    }
    f.max_stack_size = top.min(255) as u8;
    f.instructions = code;
    *lines = new_lines;
    new_origins.push(origin(old.len()));
    *origins = Some(new_origins);
}

/// Move the registers, and say by how many the frame grows at most.
fn shift(f: &mut Function, code: &mut [Instruction], edits: &mut [Edit], shifts: &[Shift]) -> usize {
    let mut raised = vec![0i32; if shifts.is_empty() { 0 } else { code.len() }];
    for shift in shifts {
        let renamed = |register: &mut u8| {
            if *register >= shift.from {
                *register = (i16::from(*register) + shift.by) as u8;
            }
        };
        for instruction in &mut code[shift.code.clone()] {
            registers(instruction, renamed);
        }
        for raised in &mut raised[shift.code.clone()] {
            *raised += i32::from(shift.by.max(0));
        }
        for edit in &mut edits[..shift.edits] {
            if shift.code.contains(&edit.start) {
                edit.code.iter_mut().for_each(|instruction| registers(instruction, renamed));
            }
        }
        for local in f.debug_locals.iter_mut().filter(|local| shift.code.contains(&local.start_pc)) {
            renamed(&mut local.register);
        }
        if let Some(types) = &mut f.type_info {
            for local in types.local_types.iter_mut().filter(|local| shift.code.contains(&local.start_pc)) {
                renamed(&mut local.register);
            }
        }
    }
    raised.into_iter().max().unwrap_or(0) as usize
}

/// Every register an instruction names.
fn registers(instruction: &mut Instruction, mut visit: impl FnMut(&mut u8)) {
    let mut within = |aux: &mut u32, byte: u32| {
        let mut register = (*aux >> byte) as u8;
        visit(&mut register);
        *aux = *aux & !(0xff << byte) | u32::from(register) << byte;
    };
    match instruction {
        Instruction::BC { op_code, a, b, c, aux } => match op_code {
            LOP_NOP | LOP_PREPVARARGS | LOP_COVERAGE | LOP_FASTCALL | LOP_FASTPCALL => {}
            LOP_CAPTURE if *a == 2 => {}
            LOP_FASTCALL1 | LOP_FASTCALL2K | LOP_CAPTURE => visit(b),
            LOP_FASTCALL2 => {
                within(aux, 0);
                visit(b);
            }
            LOP_FASTCALL3 => {
                within(aux, 0);
                within(aux, 8);
                visit(b);
            }
            LOP_MOVE | LOP_GETTABLEKS | LOP_SETTABLEKS | LOP_GETTABLEN | LOP_SETTABLEN | LOP_GETUDATAKS
            | LOP_SETUDATAKS | LOP_NAMECALL | LOP_NAMECALLUDATA | LOP_ADDK | LOP_SUBK | LOP_MULK | LOP_DIVK
            | LOP_MODK | LOP_POWK | LOP_IDIVK | LOP_ANDK | LOP_ORK | LOP_NOT | LOP_MINUS | LOP_LENGTH
            | LOP_SETLIST => {
                visit(a);
                visit(b);
            }
            LOP_GETTABLE | LOP_SETTABLE | LOP_ADD | LOP_SUB | LOP_MUL | LOP_DIV | LOP_MOD | LOP_POW
            | LOP_IDIV | LOP_AND | LOP_OR | LOP_CONCAT => {
                visit(a);
                visit(b);
                visit(c);
            }
            LOP_SUBRK | LOP_DIVRK => {
                visit(a);
                visit(c);
            }
            // The others have one, and counts, slots or constants.
            _ => visit(a),
        },
        Instruction::AD { op_code, a, aux, .. } => match op_code {
            LOP_JUMP | LOP_JUMPBACK => {}
            LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE
            | LOP_JUMPIFNOTLT => {
                within(aux, 0);
                visit(a);
            }
            _ => visit(a),
        },
        Instruction::E { .. } => {}
    }
}
