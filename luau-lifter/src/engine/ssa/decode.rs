//! Words to operations. What Luau writes as one step becomes one operation.

use super::{kinds::USUAL, *};
use crate::classes;

/// The call a FASTCALL stands for, while the words between them are read.
#[derive(Clone, Copy)]
pub(super) struct Fast {
    call: u32,
    pub builtin: u8,
    base: u8,
    /// The registers of the operands.
    operands: [u8; 3],
    count: u8,
}

/// What an operation between a fast path and its plain call is to that.
pub(super) enum Role {
    Call,
    /// Loads what is called.
    Function,
    /// Copies an operand to where the plain call wants it.
    Operand,
    Other,
}

/// Whether an operation does nothing a source could say.
pub(super) fn is_nothing(code: OpCode) -> bool {
    matches!(code, LOP_NOP | LOP_PREPVARARGS | LOP_COVERAGE | LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K
        | LOP_FASTCALL3 | LOP_FASTPCALL)
}

impl Builder<'_, '_> {
    /// The copy a call stands for that a word begins or lies in.
    pub(super) fn region(&self, pc: u32) -> Option<u32> {
        let restored = self.ir.restored;
        if restored.is_empty() {
            return None;
        }
        let at = restored.partition_point(|call| call.end.0 <= pc);
        restored.get(at).filter(|call| call.start.0 <= pc).map(|_| at as u32)
    }

    /// The operation a word begins, as far as the words of it tell. `jumps`:
    /// whether it moves control. `fast`: the call a fast path was read for.
    pub(super) fn decode(&self, pc: u32, jump: Option<&Jump>, fast: &mut Option<Fast>) -> Op {
        let code = self.ir.code;
        let word = code[pc as usize];
        let usual = USUAL[word.code as usize];
        let mut op = Op {
            pc: Pc(pc),
            end: Pc(pc + u32::from(usual.words)),
            block: BlockId(0),
            code: usual.code,
            effect: usual.effect,
            form: Form::Plain,
            reads: Span::default(),
            writes: Span::default(),
            produces: PackId::NONE,
            consumes: PackId::NONE,
            closure: SiteId::NONE,
            builtin: None,
        };
        if let Some(call) = fast {
            match call.role(pc, word) {
                Role::Call => {
                    op.builtin = Some(call.builtin);
                    *fast = None;
                }
                Role::Function => op.builtin = Some(call.builtin),
                Role::Operand => op.form = Form::Dead,
                Role::Other => {}
            }
        }
        if let Some(jump) = jump {
            (op.code, op.form) = (jump.code, jump.form);
            return op;
        }
        match word.code {
            code if is_nothing(code) => {
                op.form = Form::Dead;
                if !matches!(code, LOP_NOP | LOP_PREPVARARGS | LOP_COVERAGE) {
                    *fast = self.fast(pc, op.end.0, word);
                }
            }
            LOP_FINCONSTRUCT => op.form = Form::Dead,
            LOP_NEWCLASS => {
                if let Some(last) = classes::methods(code, pc as usize).last() {
                    op.end.0 = last.member as u32 + 2;
                }
            }
            LOP_NAMECALL | LOP_NAMECALLUDATA => {
                op.end.0 += 1 + u32::from(code[op.end.index()].code.has_aux());
            }
            LOP_NEWCLOSURE | LOP_DUPCLOSURE => {
                let captures = code[op.end.index()..].iter().take_while(|&&word| word.code == LOP_CAPTURE);
                op.end.0 += captures.count() as u32;
            }
            // Every other one is a jump of its own.
            LOP_JUMP => (op.code, op.form, op.end) = (LOP_NOP, Form::Dead, Pc(pc + 2)),
            _ => {
                if let Some(result) = comparison(word, code, op.end.index()) {
                    op.form = Form::Boolean(result);
                    op.end.0 += 2;
                }
            }
        }
        if op.form == Form::Dead {
            op.effect = Effect::Pure;
        }
        op
    }

    /// The operation a call put back stands for.
    pub(super) fn call_of(&self, region: u32) -> Op {
        let Restored { start, end, .. } = self.ir.restored[region as usize];
        Op { pc: start, end, code: LOP_CALL, effect: Effect::Call, form: Form::Restored(region), ..EMPTY }
    }

    /// The fast path at `pc` and the plain call after it are one call if the
    /// words between only copy its operands and load the function.
    pub(super) fn fast(&self, pc: u32, first: u32, word: Word) -> Option<Fast> {
        let code = self.ir.code;
        let call = pc + 1 + u32::from(word.c);
        let plain = *code.get(call as usize)?;
        if !matches!(plain.code, LOP_CALL | LOP_CALLFB) {
            return None;
        }
        let (operands, count) = match word.code {
            LOP_FASTCALL1 | LOP_FASTCALL2K => ([word.b, 0, 0], 1),
            LOP_FASTCALL2 => ([word.b, word.aux as u8, 0], 2),
            LOP_FASTCALL3 => ([word.b, word.aux as u8, (word.aux >> 8) as u8], 3),
            _ => ([0; 3], 0),
        };
        let builtin = if word.code == LOP_FASTPCALL { PCALL + word.a.min(1) } else { word.a };
        let fast = Fast { call, builtin, base: plain.a, operands, count };
        let (mut at, mut loaded) = (first, false);
        while at < call {
            let next = code[at as usize];
            let callee = next.a == plain.a;
            let fits = match next.code {
                LOP_GETIMPORT | LOP_GETGLOBAL | LOP_GETUPVAL => callee && !loaded,
                LOP_GETTABLEKS => callee && (loaded == (next.b == plain.a)),
                LOP_MOVE => callee && !loaded || fast.copies(next),
                // Operands that are constants have no register before.
                LOP_LOADB if next.c != 0 => false,
                LOP_LOADK | LOP_LOADKX | LOP_LOADN | LOP_LOADB | LOP_LOADNIL => next.a > plain.a,
                LOP_GETVARARGS => next.b == 0 && next.a > plain.a,
                _ => false,
            };
            if !fits {
                return None;
            }
            loaded |= callee;
            at += 1 + u32::from(next.code.has_aux());
        }
        (at == call && loaded).then_some(fast)
    }
}

impl Fast {
    pub fn role(&self, pc: u32, word: Word) -> Role {
        match word.code {
            _ if pc == self.call => Role::Call,
            _ if word.a == self.base => Role::Function,
            LOP_MOVE if self.copies(word) => Role::Operand,
            _ => Role::Other,
        }
    }

    /// Whether a MOVE puts an operand where the plain call wants it.
    fn copies(&self, word: Word) -> bool {
        let index = word.a.wrapping_sub(self.base).wrapping_sub(1);
        index < self.count && self.operands[usize::from(index)] == word.b
    }
}
