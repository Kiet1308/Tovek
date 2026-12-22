//! Which source lines the arguments of a call and the items of a list start
//! on. An operand is evaluated once the one in the register before its own is,
//! so it starts at the word behind the one that wrote that register last.

use super::*;
use crate::instruction::Instruction;

#[derive(Default)]
pub(super) struct Written {
    /// Whether the function stands on more than one line.
    on: bool,
    /// By register: the word behind the last one that wrote it, or stored into
    /// the table it holds.
    ends: Vec<u32>,
    /// By register: the word behind the constructor it holds, or behind the
    /// last SETLIST into that.
    begins: Vec<u32>,
    /// By register: the line of the constructor it holds.
    constructed: Vec<u32>,
    /// The register open results start in.
    open: u8,
    /// Each SETLIST so far whose items start lines, with its run of `items`.
    lists: Vec<(OpId, Span)>,
    items: Vec<u32>,
}

impl Written {
    pub fn start(&mut self, ir: &Ir) {
        self.on = ir.lines.iter().any(|&line| line != ir.lines[0]);
        if self.on {
            self.ends.clear();
            self.ends.resize(256, 0);
            self.begins.clear();
            self.begins.resize(256, 0);
            self.constructed.clear();
            self.constructed.resize(256, 0);
            self.lists.clear();
            self.items.clear();
        }
    }

    /// The lines of the operands in the registers `first..end`, evaluated from
    /// the word `begin` on, if one of them starts below `top`.
    fn operands(&self, ir: &Ir, begin: u32, first: usize, end: usize, start: u32, top: u32, mut each: impl FnMut(u32, u32)) {
        let line = |mut pc: usize| {
            while matches!(ir.code.get(pc), Some(Instruction::BC { op_code: LOP_NOP, .. })) {
                pc += 1;
            }
            ir.lines.get(pc).copied().unwrap_or(0)
        };
        let lines = (first..end.min(256)).enumerate().map(|(index, register)| {
            (index as u32, line(if index == 0 { begin } else { self.ends[register - 1] } as usize))
        });
        if start != 0 && top != 0 && lines.clone().any(|(_, line)| line > top && line >= start) {
            lines.filter(|&(_, line)| line != 0 && line >= start).for_each(|(index, line)| each(index, line));
        }
    }

    /// Follows the words of an operation that is done.
    pub fn after(&mut self, ir: &Ir, id: OpId) {
        if !self.on {
            return;
        }
        let op = ir.op(id);
        if let Form::Restored(call) = op.form {
            for reg in ir.restored[call as usize].results.iter().filter(|reg| reg.0 != u8::MAX) {
                self.ends[usize::from(reg.0)] = op.end.0;
            }
            return;
        }
        for pc in op.pc.index()..op.end.index() {
            let next = pc as u32 + 1;
            match ir.code[pc] {
                Instruction::BC { op_code, a, b, c, .. } => match op_code {
                    LOP_NOP | LOP_PREPVARARGS | LOP_NATIVECALL | LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2
                    | LOP_FASTCALL2K | LOP_FASTCALL3 | LOP_FASTPCALL | LOP_CLOSEUPVALS | LOP_CAPTURE | LOP_SETGLOBAL
                    | LOP_SETUPVAL | LOP_NEWCLASSMEMBER | LOP_RETURN => {}
                    LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN | LOP_SETUDATAKS => self.ends[usize::from(b)] = next,
                    LOP_CALL | LOP_CALLFB | LOP_GETVARARGS => {
                        let count = if op_code == LOP_GETVARARGS { b } else { c };
                        let end = (usize::from(a) + usize::from(count).max(2) - 1).min(256);
                        self.ends[usize::from(a)..end].fill(next);
                        if count == 0 {
                            self.open = a;
                        }
                    }
                    LOP_NAMECALL | LOP_NAMECALLUDATA => {
                        self.ends[usize::from(a)] = next;
                        self.ends[(usize::from(a) + 1) & 255] = next;
                    }
                    _ => {
                        self.ends[usize::from(a)] = next;
                        if op_code == LOP_NEWTABLE {
                            self.constructed[usize::from(a)] = ir.lines[pc];
                        }
                        if matches!(op_code, LOP_NEWTABLE | LOP_SETLIST) {
                            self.begins[usize::from(a)] = next;
                        }
                    }
                },
                Instruction::AD {
                    op_code: op_code @ (LOP_LOADN | LOP_LOADK | LOP_GETIMPORT | LOP_DUPTABLE | LOP_NEWCLOSURE | LOP_DUPCLOSURE),
                    a,
                    ..
                } => {
                    self.ends[usize::from(a)] = next;
                    if op_code == LOP_DUPTABLE {
                        self.begins[usize::from(a)] = next;
                    }
                }
                _ => {}
            }
        }
    }

    /// Notes the lines of the items a SETLIST takes, before it is done.
    pub fn list(&mut self, ir: &Ir, id: OpId) {
        let Instruction::BC { a: table, b: first, c: count, .. } = ir.word(id) else { return };
        if !self.on {
            return;
        }
        let end = if count == 0 { usize::from(self.open) + 1 } else { usize::from(first) + usize::from(count) - 1 };
        // The constructor, or its SETLIST before this one.
        let begin = self.begins[usize::from(table)];
        let start = begin.checked_sub(1).map_or(0, |pc| ir.lines[pc as usize]);
        let from = self.items.len();
        let mut items = std::mem::take(&mut self.items);
        self.operands(ir, begin, usize::from(first), end, start, self.constructed[usize::from(table)], |index, line| {
            items.resize(from + index as usize, 0);
            items.push(line);
        });
        self.items = items;
        if self.items.len() != from {
            self.lists.push((id, Span::between(from, self.items.len())));
        }
    }

    /// The line an item of a SETLIST starts on, if not all of them are on that
    /// of the constructor. Zero: nobody knows.
    pub fn item(&self, list: OpId, index: usize) -> Option<u32> {
        let at = self.lists.binary_search_by_key(&list, |&(id, _)| id).ok().filter(|_| self.on)?;
        Some(self.items[self.lists[at].1.range()].get(index).copied().unwrap_or(0))
    }
}

impl Builder<'_, '_> {
    /// Notes the arguments of a call that start lines of their own.
    pub(super) fn argument_lines(&mut self, id: OpId, call: Id) {
        let written = &self.work.written;
        if !written.on {
            return;
        }
        let ir = self.ir;
        let op = ir.op(id);
        let method = op.code == LOP_NAMECALL;
        let pc = op.pc.index() + 2 * usize::from(method);
        let Instruction::BC { a, b, .. } = ir.code[pc] else { unreachable!("a call") };
        let end = if b == 0 { usize::from(written.open) + 1 } else { usize::from(a) + usize::from(b) };
        let line = ir.lines[pc];
        let begin = written.ends[usize::from(a)];
        let parts = &mut self.tree.parts;
        let first = usize::from(a) + 1 + usize::from(method);
        written.operands(ir, begin, first, end, line, line, |index, line| parts.push((call, index, line)));
        // The object of a chain is called in its own register.
        if method
            && let Instruction::BC { a, b, .. } = ir.code[op.pc.index()]
            && a == b
            && begin.checked_sub(1).is_some_and(|pc| ir.lines[pc as usize] < ir.lines[op.pc.index()])
        {
            parts.push((call, RECEIVER, ir.lines[op.pc.index()]));
        }
    }
}
