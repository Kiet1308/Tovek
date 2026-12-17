//! Which source lines the arguments of a call, and the items of a list, start
//! on: every expression Luau compiles sets the line of its instructions.

use rustc_hash::FxHashMap;

use crate::{instruction::Instruction, op_code::OpCode};
use OpCode::*;

/// By the pc of a CALL or SETLIST some of whose operands start below its
/// first line: (operand, line) of each whose line is known.
pub(crate) fn operand_lines(instructions: &[Instruction], lines: &[Option<u32>]) -> FxHashMap<usize, Vec<(u32, u32)>> {
    let mut found = FxHashMap::default();
    if lines.iter().all(|line| *line == lines[0]) {
        return found;
    }
    // Where the instruction that last wrote each register ends. An operand
    // is evaluated once the one in the register before its own is, and
    // writes no register below its own.
    let mut written = [0; 256];
    let mut receiver = 0;
    let mut chained = None;
    let mut open = 0;
    let line = |mut pc: usize| {
        while matches!(instructions.get(pc), Some(Instruction::BC { op_code: LOP_NOP, .. })) { pc += 1; }
        lines.get(pc).copied().flatten()
    };
    // The line of the constructor each register holds, whose items may take
    // several SETLISTs.
    let mut constructed = [None; 256];
    // The operands in `first..end`, evaluated from `begin` on, of what stands
    // on `top`.
    let operands = |written: &[usize; 256], begin: usize, first: usize, end: usize, start: Option<u32>, top: Option<u32>| -> Option<Vec<(u32, u32)>> {
        let (start, top) = (start?, top?);
        let operands = (first..end.min(256)).enumerate().filter_map(|(index, register)| {
            let line = line(if index == 0 { begin } else { written[register - 1] }).filter(|line| *line >= start)?;
            Some((index as u32, line))
        });
        // Most sites fit one line. Only replay the register lookup and
        // allocate a complete list if a later line actually needs it.
        operands.clone().any(|(_, line)| line > top).then(|| operands.collect())
    };
    for (pc, instruction) in instructions.iter().enumerate() {
        match *instruction {
            Instruction::BC { op_code, a, b, c, .. } => match op_code {
                LOP_NOP | LOP_PREPVARARGS | LOP_NATIVECALL | LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K
                | LOP_FASTCALL3 | LOP_FASTPCALL | LOP_CLOSEUPVALS | LOP_CAPTURE | LOP_SETGLOBAL | LOP_SETUPVAL | LOP_SETTABLE
                | LOP_SETTABLEKS | LOP_SETTABLEN | LOP_SETUDATAKS | LOP_NEWCLASSMEMBER | LOP_RETURN => {}
                LOP_CALL | LOP_CALLFB => {
                    let end = if b == 0 { usize::from(open) + 1 } else { usize::from(a) + usize::from(b) };
                    // NAMECALL fetches the method once the arguments are evaluated.
                    let method = pc.checked_sub(2).is_some_and(|before| matches!(instructions[before],
                        Instruction::BC { op_code: LOP_NAMECALL | LOP_NAMECALLUDATA, a: base, .. } if base == a));
                    let begin = if method { receiver } else { written[usize::from(a)] };
                    let first = usize::from(a) + 1 + usize::from(method);
                    let mut operands = operands(&written, begin, first, end, lines[pc], lines[pc]);
                    if method && let Some(line) = chained.take() {
                        operands.get_or_insert_default().push((ast::source_lines::RECEIVER, line));
                    }
                    if let Some(operands) = operands { found.insert(pc, operands); }
                    for register in usize::from(a)..(usize::from(a) + usize::from(c).max(2) - 1).min(256) { written[register] = pc + 1; }
                    if c == 0 { open = a; }
                }
                LOP_NAMECALL | LOP_NAMECALLUDATA => {
                    // The receiver of a chain is called in its own register.
                    let called = written[usize::from(a)].checked_sub(1).and_then(|pc| lines[pc]);
                    if a == b && called < lines[pc] { chained = lines[pc]; }
                    receiver = written[usize::from(a)];
                    written[usize::from(a)] = pc + 1;
                    written[(usize::from(a) + 1) & 255] = pc + 1;
                }
                LOP_SETLIST => {
                    let end = if c == 0 { usize::from(open) + 1 } else { usize::from(b) + usize::from(c) - 1 };
                    // The constructor, or its SETLIST before this one.
                    let begin = written[usize::from(a)];
                    let start = begin.checked_sub(1).and_then(|pc| lines[pc]);
                    let more = begin.checked_sub(1).is_some_and(|before| matches!(instructions[before],
                        Instruction::BC { op_code: LOP_SETLIST, a: table, .. } if table == a));
                    if !more { constructed[usize::from(a)] = start; }
                    let top = constructed[usize::from(a)];
                    if let Some(operands) = operands(&written, begin, usize::from(b), end, start, top) { found.insert(pc, operands); }
                    written[usize::from(a)] = pc + 1;
                }
                LOP_GETVARARGS => {
                    for register in usize::from(a)..(usize::from(a) + usize::from(b).max(2) - 1).min(256) { written[register] = pc + 1; }
                    if b == 0 { open = a; }
                }
                _ => written[usize::from(a)] = pc + 1,
            },
            Instruction::AD { op_code: LOP_LOADN | LOP_LOADK | LOP_GETIMPORT | LOP_DUPTABLE | LOP_NEWCLOSURE | LOP_DUPCLOSURE, a, .. } =>
                written[usize::from(a)] = pc + 1,
            _ => {}
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bc(op_code: OpCode, a: u8, b: u8, c: u8) -> Instruction {
        Instruction::BC { op_code, a, b, c, aux: 0 }
    }

    #[test]
    fn call_and_list_hints_preserve_holes_and_the_full_prefix_before_a_break() {
        let hints = [None, Some(1), Some(2), Some(3)];
        for list in [false, true] {
            for n in 0..=6 {
                let mut code = vec![bc(if list { LOP_NEWTABLE } else { LOP_LOADNIL }, 0, 0, 0)];
                if list { code.push(bc(LOP_NOP, 0, 0, 0)); }
                let start = code.len();
                code.extend((1..=n).map(|r| bc(LOP_LOADNIL, r, 0, 0)));
                let pc = code.len();
                code.push(if list { bc(LOP_SETLIST, 0, 1, n + 1) } else { bc(LOP_CALL, 0, n + 1, 2) });
                let mut lines = vec![Some(2); code.len()];
                for mut mask in 0..4usize.pow(u32::from(n)) {
                    let mut expected = Vec::new();
                    for i in 0..usize::from(n) {
                        let line = hints[mask % 4];
                        mask /= 4;
                        lines[start + i] = line;
                        if let Some(line) = line.filter(|&line| line >= 2) {
                            expected.push((i as u32, line));
                        }
                    }
                    let expected = expected.iter().any(|&(_, line)| line > 2).then_some(expected);
                    let actual = operand_lines(&code, &lines);
                    assert_eq!(actual.get(&pc), expected.as_ref(), "{lines:?}");
                    assert_eq!(actual.len(), usize::from(expected.is_some()));
                }
            }
        }
    }
}
