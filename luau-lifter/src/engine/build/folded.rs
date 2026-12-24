//! With full debug information a function still takes the variables whose reads
//! Luau replaced by the constant they hold. Such an upvalue is never touched,
//! so some literal of the function was that variable, and says more by its
//! name. Only a literal nobody writes by accident is taken for it.
//!
//! A function that takes nothing but constants and variables of the script is
//! one object for all turns of a loop where Luau compiles it again. If the
//! bytecode makes it anew, any literal that can have been the variable is.

use super::*;
use crate::instruction::Word;

#[derive(Default)]
pub(super) struct Folded {
    /// By variable of the tree: the constant it always is. `...` if it is none.
    constants: Vec<Expr>,
    /// The upvalues of this function that nothing reads.
    unread: Vec<(Expr, Local)>,
    /// No literal of this function has a name yet, and one has to.
    anew: bool,
    /// The variables of the script are the first ones.
    pub top: usize,
    /// Its outermost loops, by word.
    loops: Vec<(usize, usize)>,
}

impl Folded {
    pub fn begin(&mut self, program: &Program) {
        self.constants.clear();
        self.loops.clear();
        if !program.exact {
            return;
        }
        self.loops = loops(program);
    }

    /// The script itself is built.
    pub fn script(&mut self, tree: &Tree) {
        self.top = tree.locals.len();
    }

    /// Notes what a variable holds that is stored once.
    pub fn note(&mut self, local: Local, value: Expr) {
        if matches!(value, Expr::True | Expr::False | Expr::Number(_) | Expr::String(_)) {
            self.constants.resize(self.constants.len().max(local.index() + 1), Expr::VarArg);
            self.constants[local.index()] = value;
        }
    }

    /// Begins a function of the tree.
    pub fn start(&mut self, program: &Program, ir: &Ir, tree: &Tree, function: FnId) {
        self.unread.clear();
        self.anew = false;
        if self.constants.is_empty() {
            return;
        }
        let Function { parent, pc, captures, .. } = tree.functions[function.index()];
        let mut outside = true;
        for (slot, local) in tree.bindings[captures.range()].iter().enumerate() {
            let value = self.constants.get(local.index()).copied().unwrap_or(Expr::VarArg);
            let touches = |word: &Word| {
                matches!(*word,
                    Word { code: LOP_GETUPVAL | LOP_SETUPVAL, b, .. } | Word { code: LOP_CAPTURE, a: 2, b, .. }
                        if usize::from(b) == slot)
            };
            if ir.code.iter().any(touches) {
                outside &= local.index() < self.top;
            } else if value != Expr::VarArg {
                self.unread.push((value, *local));
            }
        }
        if outside && !self.unread.is_empty() {
            let pc = pc as usize;
            let around = self.loops.partition_point(|around| around.1 < pc);
            let again = parent != FnId(0) || self.loops.get(around).is_some_and(|around| around.0 <= pc);
            let made = program.function(ProtoId(tree.functions[parent.index()].proto)).instructions[pc];
            self.anew = again && matches!(made, Word { code: LOP_NEWCLOSURE, .. });
        }
    }

    /// No literal of this function was a variable.
    pub fn is_done(&self) -> bool {
        self.unread.is_empty()
    }

    /// The one variable a literal can have been.
    pub fn name(&self, value: Expr) -> Option<Local> {
        let mut same = self.unread.iter().filter(|unread| is_same(unread.0, value));
        same.next().filter(|_| same.next().is_none()).map(|unread| unread.1)
    }
}

/// The outermost loops of the script, by word.
pub(super) fn loops(program: &Program) -> Vec<(usize, usize)> {
    let mut loops: Vec<(usize, usize)> = Vec::new();
    for (pc, word) in program.function(program.main()).instructions.iter().enumerate() {
        let back = match *word {
            Word { code: LOP_JUMPBACK | LOP_FORNLOOP | LOP_FORGLOOP | LOP_JUMPX, .. } => word.d(),
            _ => continue,
        };
        let Some(head) = (pc + 1).checked_add_signed(back as isize).filter(|&head| head <= pc) else { continue };
        while loops.last().is_some_and(|inner| inner.0 >= head) {
            loops.pop();
        }
        loops.push((head, pc));
    }
    loops
}

/// `0` and `-0` are equal and not the same.
fn is_same(a: Expr, b: Expr) -> bool {
    match (a, b) {
        (Expr::Number(a), Expr::Number(b)) => a.to_bits() == b.to_bits(),
        _ => a == b,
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
    pub(super) fn unfolded(&mut self, op: OpId, value: Expr) -> Expr {
        let anew = self.work.folded.anew;
        if !anew && !tells(value) {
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
        if key || of.code == LOP_POWK {
            return value;
        }
        let folded = &mut self.work.folded;
        let any = || folded.unread.iter().find(|unread| anew && is_same(unread.0, value)).map(|unread| unread.1);
        match folded.name(value).filter(|_| tells(value) && !short).or_else(any) {
            Some(local) => {
                folded.anew = false;
                Expr::Local(local)
            }
            None => value,
        }
    }
}
