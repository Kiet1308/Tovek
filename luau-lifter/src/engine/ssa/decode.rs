//! Words to operations. What Luau writes as one step becomes one operation, and
//! where a jump goes is written down beside it, as the word it lands on.

use super::{kinds::USUAL, labels::Loop, *};

/// The fields of a word, whatever its layout.
#[derive(Clone, Copy)]
pub(in crate::engine) struct Word {
    pub code: OpCode,
    pub a: u8,
    pub b: u8,
    pub c: u8,
    /// The offset of a jump, or a small number.
    pub d: i32,
    pub aux: u32,
}

impl From<Instruction> for Word {
    #[inline]
    fn from(instruction: Instruction) -> Self {
        match instruction {
            Instruction::BC { op_code, a, b, c, aux } => Self { code: op_code, a, b, c, d: 0, aux },
            Instruction::AD { op_code, a, d, aux } => Self { code: op_code, a, b: 0, c: 0, d: i32::from(d), aux },
            Instruction::E { op_code, e } => Self { code: op_code, a: 0, b: 0, c: 0, d: e, aux: 0 },
        }
    }
}

/// What the compiler can put a longer jump in front of.
const JUMPS: Ops = Ops::of(&[
    LOP_JUMP, LOP_JUMPBACK, LOP_JUMPIF, LOP_JUMPIFNOT, LOP_JUMPIFEQ, LOP_JUMPIFLE, LOP_JUMPIFLT, LOP_JUMPIFNOTEQ,
    LOP_JUMPIFNOTLE, LOP_JUMPIFNOTLT, LOP_JUMPXEQKNIL, LOP_JUMPXEQKB, LOP_JUMPXEQKN, LOP_JUMPXEQKS, LOP_FORNPREP,
    LOP_FORNLOOP, LOP_FORGPREP, LOP_FORGPREP_NEXT, LOP_FORGPREP_INEXT, LOP_FORGLOOP,
]);

/// An operation that stands for itself: no jump, no words that belong to it.
#[derive(Clone, Copy)]
struct Plain {
    /// How many words it takes, or none for all others.
    words: u8,
    /// What it is called: the plain one of several names.
    code: OpCode,
    /// Whether it acts, or does if nothing takes its results.
    acts: bool,
    calls: bool,
}

const PLAIN: [Plain; 256] = {
    let same = [
        LOP_LOADNIL, LOP_LOADN, LOP_LOADK, LOP_MOVE, LOP_GETGLOBAL, LOP_GETUPVAL, LOP_CLOSEUPVALS, LOP_GETIMPORT,
        LOP_GETTABLE, LOP_GETTABLEKS, LOP_GETTABLEN, LOP_ADD, LOP_SUB, LOP_MUL, LOP_DIV, LOP_MOD, LOP_POW, LOP_IDIV,
        LOP_ADDK, LOP_SUBK, LOP_MULK, LOP_DIVK, LOP_MODK, LOP_POWK, LOP_IDIVK, LOP_SUBRK, LOP_DIVRK, LOP_AND, LOP_OR,
        LOP_ANDK, LOP_ORK, LOP_CONCAT, LOP_NOT, LOP_MINUS, LOP_LENGTH, LOP_NEWTABLE, LOP_DUPTABLE, LOP_SETLIST,
        LOP_GETVARARGS, LOP_SETTABLE, LOP_SETTABLEKS, LOP_SETTABLEN, LOP_SETGLOBAL, LOP_SETUPVAL, LOP_NEWCLASSMEMBER,
        LOP_CALL,
    ];
    let renamed = [
        (LOP_LOADKX, LOP_LOADK),
        (LOP_GETUDATAKS, LOP_GETTABLEKS),
        (LOP_SETUDATAKS, LOP_SETTABLEKS),
        (LOP_CALLFB, LOP_CALL),
    ];
    let mut all = [Plain { words: 0, code: LOP_NOP, acts: false, calls: false }; 256];
    let mut at = 0;
    while at < same.len() + renamed.len() {
        let (raw, code) = if at < same.len() { (same[at], same[at]) } else { renamed[at - same.len()] };
        let acts = matches!(code, LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN | LOP_SETGLOBAL | LOP_SETUPVAL | LOP_NEWCLASSMEMBER);
        all[raw as usize] = Plain { words: 1 + raw.has_aux() as u8, code, acts, calls: matches!(code, LOP_CALL) };
        at += 1;
    }
    all
};

/// No jump, or no word.
pub(super) const NOWHERE: u32 = u32::MAX;

/// An operation that may move control, in order.
#[derive(Clone, Copy)]
pub(super) struct Jump {
    pub op: OpId,
    /// How many operations before it act: about the size of the source.
    pub acts: u32,
}

/// The call a FASTCALL stands for, while the words between them are read.
#[derive(Clone, Copy)]
struct Fast {
    call: usize,
    builtin: u8,
    base: u8,
    /// The registers of the operands.
    operands: [u8; 3],
    count: u8,
}

impl Builder<'_, '_> {
    /// `entry`: a loop starts at the first word, so what enters the function
    /// needs a block of its own before it.
    fn words(&mut self, entry: bool) -> Result<(), Fault> {
        let code = self.ir.code;
        self.ir.ops.clear();
        self.ir.by_pc.clear();
        self.work.exits.clear();
        self.work.jumps.clear();
        self.work.loops.clear();
        self.work.headers.clear();
        self.work.pairs.clear();
        self.work.lead.clear();
        self.work.lead.resize(code.len() + 1, false);
        if entry {
            self.push(0, 0, LOP_NOP, Form::Dead, NOWHERE);
        }
        let mut region = 0;
        let mut next_region = self.ir.restored.first().map_or(usize::MAX, |region| region.start.index());
        let mut fast: Option<Fast> = None;
        // Where the JUMPX before this word goes.
        let mut far = None;
        let mut acts = 0;
        let mut pc = 0;
        while pc < code.len() {
            if pc >= next_region {
                let end = self.ir.restored[region].end.index();
                if next_region != pc || end <= pc || end >= code.len() {
                    return Err(Pc(pc as u32).fault("a call over words that are no copy"));
                }
                self.push(pc, end, LOP_CALL, Form::Restored(region as u32), NOWHERE);
                (pc, fast, acts) = (end, None, acts + 1);
                region += 1;
                next_region = self.ir.restored.get(region).map_or(usize::MAX, |region| region.start.index());
                continue;
            }
            let word = Word::from(code[pc]);
            let plain = PLAIN[word.code as usize];
            if plain.words != 0 && fast.is_none() {
                let end = pc + usize::from(plain.words);
                self.push(pc, end, plain.code, Form::Plain, NOWHERE);
                acts += u32::from(plain.acts | (plain.calls & (word.c == 1)));
                pc = end;
                continue;
            }
            let here = Pc(pc as u32);
            let mut end = pc + 1 + usize::from(word.code.has_aux());
            let mut op = if plain.words != 0 { plain.code } else { word.code };
            acts += u32::from(plain.acts | (plain.calls & (word.c == 1)));
            let mut form = Form::Plain;
            let mut builtin = None;
            if let Some(call) = &fast {
                if pc == call.call {
                    builtin = Some(call.builtin);
                    fast = None;
                } else if word.a == call.base {
                    builtin = Some(call.builtin);
                } else if op == LOP_MOVE && call.copies(word) {
                    form = Form::Dead;
                }
            }
            let jump = |d: i32| (pc + 1).wrapping_add_signed(d as isize) as u32;
            let mut target = NOWHERE;
            match op {
                LOP_NOP | LOP_PREPVARARGS | LOP_COVERAGE => form = Form::Dead,
                LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3 | LOP_FASTPCALL => {
                    form = Form::Dead;
                    fast = self.fast(pc, end, word);
                }
                LOP_LOADB if word.c != 0 => target = jump(i32::from(word.c)),
                LOP_NAMECALL | LOP_NAMECALLUDATA => {
                    op = LOP_NAMECALL;
                    let Some(call) = code.get(end).map(|&call| Word::from(call)).filter(|call| {
                        matches!(call.code, LOP_CALL | LOP_CALLFB) && call.a == word.a
                    }) else {
                        return Err(here.fault("a method is not called"));
                    };
                    end += 1 + usize::from(call.code.has_aux());
                    acts += u32::from(call.c == 1);
                }
                LOP_NEWCLOSURE | LOP_DUPCLOSURE => {
                    end += code[end..].iter().take_while(|&&word| opcode(word) == LOP_CAPTURE).count();
                }
                LOP_JUMP => {
                    // JUMP +1; JUMPX far; OP -2: a jump too far for 16 bits.
                    if word.d == 1
                        && let [Instruction::E { op_code: LOP_JUMPX, e }, over, ..] = code[pc + 1..]
                        && matches!(over, Instruction::AD { op_code, d: -2, .. } if JUMPS.has(op_code))
                    {
                        end = pc + 2;
                        self.push(pc, end, LOP_NOP, Form::Dead, NOWHERE);
                        (far, pc) = (Some((pc + 2).wrapping_add_signed(e as isize) as u32), end);
                        continue;
                    }
                    target = jump(word.d);
                }
                LOP_JUMPX => (op, target) = (LOP_JUMP, jump(word.d)),
                LOP_JUMPBACK => target = jump(word.d),
                LOP_JUMPIF | LOP_JUMPIFNOT => target = jump(word.d),
                LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT
                | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS => {
                    if let Some(comparison) = comparison(word, code, end)
                        && !self.work.lead[end]
                        && !self.work.lead[end + 1]
                    {
                        form = Form::Boolean(comparison);
                        end += 2;
                    } else {
                        target = jump(word.d);
                    }
                }
                LOP_FORNPREP | LOP_FORGPREP | LOP_FORGPREP_NEXT | LOP_FORGPREP_INEXT => {
                    target = jump(word.d);
                    form = Form::For { step: OpId::NONE, numeric: op == LOP_FORNPREP, count: 1 };
                }
                LOP_FORNLOOP | LOP_FORGLOOP => (form, target) = (Form::Step, jump(word.d)),
                LOP_CAPTURE => return Err(here.fault("a capture without a closure")),
                LOP_BREAK | LOP_NATIVECALL | LOP_CMPPROTO | LOP__COUNT => {
                    return Err(here.fault("an operation only a running program has"));
                }
                _ => {}
            }
            if end > code.len() {
                return Err(here.fault("an operation is cut off"));
            }
            if target != NOWHERE {
                target = far.take().unwrap_or(target);
                if target as usize >= code.len() {
                    return Err(here.fault("a jump out of the function"));
                }
                if op == LOP_JUMPBACK {
                    if target as usize <= pc {
                        form = Form::Step;
                    } else {
                        // The body starts with a jump this one was sent after:
                        // nothing gets here.
                        op = LOP_JUMP;
                    }
                }
                self.work.lead[target as usize] = true;
            }
            let id = self.push(pc, end, op, form, target);
            if form == Form::Step {
                let start = self.step_start(id);
                self.work.lead[start] = true;
            }
            self.ir.ops[id.index()].builtin = builtin;
            match op {
                LOP_FORNPREP | LOP_FORGPREP | LOP_FORGPREP_NEXT | LOP_FORGPREP_INEXT => self.work.headers.push(id),
                LOP_FORNLOOP | LOP_FORGLOOP => self.close(id, word)?,
                LOP_JUMPBACK => {
                    self.work.loops.push(Loop { head: target, latch: pc as u32, end: end as u32 });
                }
                _ => {}
            }
            if target != NOWHERE || op == LOP_RETURN {
                self.work.lead[end] = true;
                self.work.jumps.push(Jump { op: id, acts });
                acts += u32::from(matches!(form, Form::For { .. } | Form::Plain) && !matches!(op, LOP_JUMP | LOP_LOADB));
            }
            pc = end;
        }
        match self.work.headers.pop() {
            Some(open) => Err(self.ir.op(open).pc.fault("a loop without an end")),
            None => Ok(()),
        }
    }

    /// Where the block of a step begins: at the longer jump it was given, which
    /// is where a `continue` goes.
    pub(super) fn step_start(&self, step: OpId) -> usize {
        let ir = &self.ir;
        let pc = ir.op(step).pc.index();
        match step.0.checked_sub(1).map(|before| ir.op(OpId(before))) {
            // It is the only one that has a JUMPX in it.
            Some(before) if before.end.0 == before.pc.0 + 2 && opcode(ir.code[pc - 1]) == LOP_JUMPX => before.pc.index(),
            _ => pc,
        }
    }

    pub(super) fn decode(&mut self) -> Result<(), Fault> {
        self.words(false)?;
        if self.work.loops.iter().any(|lasting| lasting.head == 0) {
            self.words(true)?;
        }
        Ok(())
    }

    #[inline(always)]
    fn push(&mut self, pc: usize, end: usize, code: OpCode, form: Form, target: u32) -> OpId {
        let ir = &mut self.ir;
        let id = OpId(ir.ops.len() as u32);
        ir.ops.push(Op {
            pc: Pc(pc as u32),
            end: Pc(end as u32),
            block: BlockId(0),
            code,
            effect: if form == Form::Dead { Effect::Pure } else { USUAL[code as usize].effect },
            form,
            reads: Span::default(),
            writes: Span::default(),
            produces: PackId::NONE,
            consumes: PackId::NONE,
            closure: SiteId::NONE,
            builtin: None,
        });
        for _ in pc..end {
            ir.by_pc.push(id);
        }
        self.work.exits.push(target);
        id
    }

    /// A `for` ends with its step. Both jump into each other, so they are one
    /// loop whatever the compiler sent the jumps after.
    fn close(&mut self, step: OpId, word: Word) -> Result<(), Fault> {
        let here = self.ir.op(step).pc;
        let end = self.ir.op(step).end;
        let numeric = word.code == LOP_FORNLOOP;
        let header = self.work.headers.pop().ok_or_else(|| here.fault("the end of a loop without one"))?;
        let head = *self.ir.op(header);
        let first = Word::from(self.ir.code[head.pc.index()]);
        let Form::For { numeric: counts, .. } = head.form else { unreachable!("a header") };
        if first.a != word.a || counts != numeric || !numeric && self.work.exits[header.index()] != here.0 {
            return Err(here.fault("the end of another loop"));
        }
        let count = if numeric { 1 } else { word.aux as u8 };
        if count == 0 || end.index() >= self.ir.code.len() {
            return Err(here.fault("a loop without variables or an end"));
        }
        self.ir.ops[header.index()].form = Form::For { step, numeric, count };
        self.work.pairs.push((step, header));
        self.work.loops.push(Loop { head: head.end.0, latch: here.0, end: end.0 });
        Ok(())
    }

    /// The fast path at `pc` and the plain call after it are one call if the
    /// words between only copy its operands and load the function.
    fn fast(&self, pc: usize, first: usize, word: Word) -> Option<Fast> {
        let code = self.ir.code;
        let call = pc + 1 + usize::from(word.c);
        let plain = Word::from(*code.get(call)?);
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
            let next = Word::from(code[at]);
            let callee = next.a == plain.a;
            let fits = match next.code {
                LOP_GETIMPORT | LOP_GETGLOBAL | LOP_GETUPVAL => callee && !loaded,
                LOP_GETTABLEKS => callee && (loaded == (next.b == plain.a)),
                LOP_MOVE => callee && !loaded || fast.copies(next),
                // Operands that are constants have no register before.
                LOP_LOADK | LOP_LOADKX | LOP_LOADN | LOP_LOADB | LOP_LOADNIL => next.a > plain.a && next.c == 0,
                LOP_GETVARARGS => next.b == 0 && next.a > plain.a,
                _ => false,
            };
            if !fits {
                return None;
            }
            loaded |= callee;
            at += 1 + usize::from(next.code.has_aux());
        }
        (at == call && loaded).then_some(fast)
    }
}

impl Fast {
    /// Whether a MOVE puts an operand where the plain call wants it.
    fn copies(&self, word: Word) -> bool {
        let index = word.a.wrapping_sub(self.base).wrapping_sub(1);
        index < self.count && self.operands[usize::from(index)] == word.b
    }
}

/// `JUMPIFcmp +2; LOADB r x +1; LOADB r y`: the comparison as a value.
fn comparison(word: Word, code: &[Instruction], next: usize) -> Option<Comparison> {
    let jumps_on_true = match word.code {
        LOP_JUMPIFEQ | LOP_JUMPIFLT | LOP_JUMPIFLE => true,
        LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLT | LOP_JUMPIFNOTLE => false,
        _ => word.aux >> 31 == 0,
    };
    let [
        Instruction::BC { op_code: LOP_LOADB, a: result, b, c: 1, .. },
        Instruction::BC { op_code: LOP_LOADB, a: other, b: jumped, c: 0, .. },
        ..,
    ] = *code.get(next..)?
    else {
        return None;
    };
    (word.d == 2 && result == other && b + jumped == 1)
        .then_some(Comparison { result: Reg(result), negate: (b == 1) == jumps_on_true })
}
