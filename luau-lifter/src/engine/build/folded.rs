//! With full debug information a function still takes the variables whose reads
//! Luau replaced by the constant they hold. Such an upvalue is never touched,
//! so some literal of the function was that variable, and says more by its
//! name. Only a literal nobody writes by accident is taken for it.

use super::*;
use crate::instruction::Instruction;

#[derive(Default)]
pub(super) struct Folded {
    /// By variable of the tree: the constant it always is. `...` if it is none.
    constants: Vec<Expr>,
    /// The upvalues of this function that nothing reads.
    unread: Vec<(Expr, Local)>,
}

impl Folded {
    pub fn clear(&mut self) {
        self.constants.clear();
    }

    /// Notes what a variable holds that is stored once.
    pub fn note(&mut self, local: Local, value: Expr) {
        if tells(value) {
            self.constants.resize(self.constants.len().max(local.index() + 1), Expr::VarArg);
            self.constants[local.index()] = value;
        }
    }

    /// Begins a function that is given `captures`.
    pub fn start(&mut self, ir: &Ir, captures: &[Local]) {
        self.unread.clear();
        if self.constants.is_empty() {
            return;
        }
        for (slot, local) in captures.iter().enumerate() {
            let value = self.constants.get(local.index()).copied().unwrap_or(Expr::VarArg);
            if value == Expr::VarArg {
                continue;
            }
            let touches = |word: &Instruction| {
                matches!(*word,
                    Instruction::BC { op_code: LOP_GETUPVAL | LOP_SETUPVAL, b, .. } | Instruction::BC { op_code: LOP_CAPTURE, a: 2, b, .. }
                        if usize::from(b) == slot)
            };
            if !ir.code.iter().any(touches) {
                self.unread.push((value, *local));
            }
        }
    }

    /// The one variable a literal can have been.
    pub fn name(&self, value: Expr) -> Option<Local> {
        let mut same = self.unread.iter().filter(|unread| unread.0 == value);
        same.next().filter(|_| same.next().is_none()).map(|unread| unread.1)
    }
}

/// Whether a constant is one of its own, unlike a small number.
fn tells(value: Expr) -> bool {
    match value {
        Expr::String(_) => true,
        Expr::Number(number) => number.fract() != 0.0 || !(-1.0..=16.0).contains(&number),
        _ => false,
    }
}

impl Builder<'_, '_> {
    /// The variable a constant was in the source, where it stands as a value.
    pub(super) fn unfolded(&self, op: OpId, value: Expr) -> Expr {
        if self.work.folded.unread.is_empty() || !tells(value) {
            return value;
        }
        let of = self.ir.op(op);
        // The key of a table reads as a name, not as a value.
        let key = of.writes.range().next().is_some_and(|made| {
            let reader = self.ir.value(ValueId(made as u32)).reader;
            reader.known()
                && matches!(self.ir.op(reader).code, LOP_GETTABLE | LOP_SETTABLE)
                && self.ir.operands(reader)[1].index() == made
        });
        let short = matches!(value, Expr::String(text) if self.bytes(text).len() < 3);
        match self.work.folded.name(value) {
            Some(local) if !key && !short && of.code != LOP_POWK => Expr::Local(local),
            _ => value,
        }
    }
}
