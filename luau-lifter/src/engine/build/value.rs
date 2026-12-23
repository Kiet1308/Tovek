//! What an operation computes, as an expression over those built before it.

use super::*;
use crate::deserializer::constant::Constant;

impl Builder<'_, '_> {
    // ---- operands

    /// A value where it is read: the expression that waits, or its variable.
    pub(super) fn chosen(&mut self, value: ValueId) -> Id {
        match self.plan.variable[value.index()] {
            VarId::NONE => {
                let built = self.work.built[value.index()];
                if built != NONE {
                    // A constant several operations read is written at each.
                    let of = self.ir.value(value);
                    return if of.reads + of.joined > 1 { self.again(built) } else { built };
                }
                // One that is part of another expression is only met here.
                if let choice = self.plan.chosen[value.index()]
                    && choice.known()
                {
                    let id = self.choice(choice);
                    self.work.built[value.index()] = id;
                    return id;
                }
                self.fail(self.op, "a value nothing makes");
                self.push(Expr::Nil, Lines::default())
            }
            var => self.local(self.work.locals[var.index()]),
        }
    }

    fn again(&mut self, id: Id) -> Id {
        match self.tree.expr(id) {
            leaf @ (Expr::Nil | Expr::True | Expr::False | Expr::Number(_) | Expr::Integer(_) | Expr::String(_)
            | Expr::Vector(_) | Expr::Local(_) | Expr::Global(_)) => self.push(leaf, Lines::default()),
            _ => id,
        }
    }

    /// An operand that is called, indexed or asked for a method.
    pub(super) fn prefix(&mut self, op: OpId) -> Id {
        let id = self.read(op, 0);
        if self.gives_many(id) { self.push(Expr::One(id), Lines::default()) } else { id }
    }

    pub(super) fn local(&mut self, local: Local) -> Id {
        self.push(Expr::Local(local), Lines::default())
    }

    pub(super) fn read(&mut self, op: OpId, operand: usize) -> Id {
        self.chosen(self.plan.operands(self.ir.op(op))[operand])
    }

    /// Puts the operands of an operation from one on, and what is open at
    /// their end, among the waiting arguments.
    pub(super) fn read_all(&mut self, op: OpId, first: usize) {
        let of = self.ir.op(op);
        let values = &self.plan.operands(of)[first..];
        let mut packed = OpId::NONE;
        for &value in values {
            // All results of a call are one expression where they stand.
            let maker = self.ir.maker(value).filter(|&maker| {
                self.ir.op(maker).writes.len() > 1 && !self.plan.variable[value.index()].known()
            });
            if let Some(maker) = maker {
                if maker == packed {
                    continue;
                }
                packed = maker;
            }
            let id = self.chosen(value);
            self.work.list.push(id);
        }
        if of.consumes.known() {
            let id = self.work.packs[of.consumes.index()];
            if id == NONE {
                self.fail(op, "open results nothing makes");
            } else {
                self.work.list.push(id);
            }
        }
    }

    // ---- constants

    pub(super) fn text(&mut self, op: OpId, constant: Option<&Constant>) -> Text {
        match constant {
            Some(&Constant::String(name)) if name != 0 => Text(name as u32 - 1),
            _ => {
                self.fail(op, "a name that is no string");
                Text(0)
            }
        }
    }

    pub(super) fn constant(&mut self, op: OpId, constant: Option<&Constant>) -> Expr {
        // As the shortest decimal that reads back as the narrow number.
        let wide = |part: f32| if part.is_finite() { part.to_string().parse().expect("a number") } else { f64::from(part) };
        let vector = match constant {
            Some(&Constant::Nil) => return Expr::Nil,
            Some(&Constant::Boolean(value)) => return boolean(value),
            Some(&Constant::Number(number)) => return Expr::Number(number),
            Some(&Constant::Integer(number)) => return Expr::Integer(number),
            Some(&Constant::String(text)) if text != 0 => return Expr::String(Text(text as u32 - 1)),
            Some(&Constant::Vector(x, y, z, w)) => [wide(x), wide(y), wide(z), wide(w)],
            Some(&Constant::VectorD(x, y, z, w)) => [x, y, z, w],
            _ => {
                self.fail(op, "a constant source cannot write");
                return Expr::Nil;
            }
        };
        self.tree.vectors.push(vector);
        Expr::Vector(self.tree.vectors.len() as u32 - 1)
    }

    /// The constant an operation names, as an operand of it.
    fn named(&mut self, op: OpId) -> Id {
        let ir = self.ir;
        let expr = self.constant(op, ir.constant(op));
        let expr = self.unfolded(op, expr);
        self.push(expr, Lines::default())
    }

    // ---- operations

    /// An operation as an expression, its operands taken where they wait.
    pub(super) fn value(&mut self, id: OpId) -> Id {
        let ir = self.ir;
        let op = ir.op(id);
        let lines = self.lines(id);
        let word = Word::from(ir.word(id));
        if let Form::Restored(call) = op.form {
            return self.restored(id, call);
        }
        if let Form::Boolean(comparison) = op.form {
            let test = self.test(id);
            return if comparison.negate { self.negate(test) } else { test };
        }
        let expr = match op.code {
            LOP_MOVE => return self.read(id, 0),
            LOP_GETVARARGS if self.function == FnId(0) && self.ir.parameters != 0 => return self.rest(lines),
            LOP_LOADNIL | LOP_LOADB | LOP_LOADN | LOP_LOADK | LOP_GETGLOBAL | LOP_GETUPVAL | LOP_GETVARARGS => {
                let leaf = match op.code {
                    LOP_LOADNIL => Expr::Nil,
                    LOP_LOADB => boolean(word.b != 0),
                    LOP_LOADN => Expr::Number(word.d.into()),
                    LOP_LOADK => self.constant(id, ir.constant(id)),
                    LOP_GETGLOBAL => Expr::Global(self.text(id, ir.constant(id))),
                    LOP_GETUPVAL => Expr::Local(self.upvalue(word.b)),
                    _ => Expr::VarArg,
                };
                let leaf = self.unfolded(id, leaf);
                return self.push(leaf, Lines::default());
            }
            LOP_GETIMPORT => return self.import(id, word.aux, lines),
            LOP_GETTABLE | LOP_GETTABLEKS | LOP_GETTABLEN => self.path(id, word),
            LOP_NEWCLOSURE | LOP_DUPCLOSURE => return self.closure(id, ir.sites(op)[0], lines),
            LOP_NEWCLASS => return self.class(id, lines),
            LOP_NEWTABLE | LOP_DUPTABLE => {
                let items = self.items(id, &[]);
                let table = self.push(Expr::Table { items }, lines);
                self.note_bare(id, table);
                return table;
            }
            LOP_CALL | LOP_NAMECALL => return self.call(id),
            LOP_CONCAT => {
                let base = self.work.list.len();
                self.read_all(id, 0);
                let mut right = self.work.list.pop().expect("two operands");
                while self.work.list.len() > base
                    && let Some(left) = self.work.list.pop()
                {
                    let expr = Expr::Binary { op: Binary::Concat, left, right };
                    // The first operator has the lines, as every other one.
                    let first = self.work.list.len() == base;
                    right = self.push(expr, if first { lines } else { Lines::default() });
                }
                return right;
            }
            LOP_NOT | LOP_MINUS | LOP_LENGTH => {
                let kind = match op.code {
                    LOP_NOT => Unary::Not,
                    LOP_MINUS => Unary::Minus,
                    _ => Unary::Length,
                };
                Expr::Unary { op: kind, value: self.read(id, 0) }
            }
            LOP_AND | LOP_ANDK | LOP_OR | LOP_ORK => {
                let left = self.read(id, 0);
                let right = if op.reads.len() == 1 { self.named(id) } else { self.read(id, 1) };
                return self.join(matches!(op.code, LOP_AND | LOP_ANDK), left, right, lines);
            }
            code => {
                let kind = match code {
                    LOP_ADD | LOP_ADDK => Binary::Add,
                    LOP_SUB | LOP_SUBK | LOP_SUBRK => Binary::Sub,
                    LOP_MUL | LOP_MULK => Binary::Mul,
                    LOP_DIV | LOP_DIVK | LOP_DIVRK => Binary::Div,
                    LOP_IDIV | LOP_IDIVK => Binary::IDiv,
                    LOP_MOD | LOP_MODK => Binary::Mod,
                    LOP_POW | LOP_POWK => Binary::Pow,
                    _ => {
                        self.fail(id, "an operation that has no value");
                        return self.push(Expr::Nil, lines);
                    }
                };
                let operand = self.read(id, 0);
                let (left, right) = if matches!(code, LOP_SUBRK | LOP_DIVRK) {
                    (self.named(id), operand)
                } else if op.reads.len() == 1 {
                    (operand, self.named(id))
                } else {
                    (operand, self.read(id, 1))
                };
                if code == LOP_POWK
                    && let Expr::Number(exponent) = self.tree.expr(right)
                    && let Some(base) = self.folded(self.plan.operands(op)[0], left)
                    && let Some(number) = power(base, exponent)
                {
                    return self.push(Expr::Number(number), Lines::default());
                }
                Expr::Binary { op: kind, left, right }
            }
        };
        self.push(expr, lines)
    }

    /// The number Luau makes of an operand when it compiles the output.
    fn folded(&self, value: ValueId, id: Id) -> Option<f64> {
        let var = self.plan.variable[value.index()];
        if var.known() {
            return self.work.numbers.get(var.index()).copied().filter(|number| !number.is_nan());
        }
        let expr = self.tree.expr(id);
        if let Expr::Number(number) = expr {
            return Some(number);
        }
        let maker = self.ir.op(self.ir.maker(value)?);
        // Of two operands one may be a constant the operation names.
        let side = |id: Id, at: usize| match (self.plan.operands(maker), self.tree.expr(id)) {
            (_, Expr::Number(number)) => Some(number),
            (&[one], _) => self.folded(one, id),
            (operands, _) => self.folded(*operands.get(at)?, id),
        };
        Some(match expr {
            Expr::Unary { op: Unary::Minus, value } => -side(value, 0)?,
            Expr::Binary { op, left, right } => {
                let (left, right) = (side(left, 0)?, side(right, 1)?);
                match op {
                    Binary::Add => left + right,
                    Binary::Sub => left - right,
                    Binary::Mul => left * right,
                    Binary::Div => left / right,
                    _ => return None,
                }
            }
            _ => return None,
        })
    }

    /// `base.name`, `base[key]`: what a read or a store of a table names.
    pub(super) fn path(&mut self, id: OpId, word: Word) -> Expr {
        let base = self.prefix(id);
        match self.ir.op(id).code {
            LOP_GETTABLEKS | LOP_SETTABLEKS => {
                let ir = self.ir;
                Expr::Field { base, name: self.text(id, ir.constant(id)) }
            }
            LOP_GETTABLEN | LOP_SETTABLEN => {
                let key = self.push(Expr::Number(f64::from(word.c) + 1.0), Lines::default());
                Expr::Index { base, key }
            }
            _ => {
                let key = self.read(id, 1);
                // `t["a b"]` is a field whatever the instruction.
                match self.tree.expr(key) {
                    Expr::String(name) => Expr::Field { base, name },
                    _ => Expr::Index { base, key },
                }
            }
        }
    }

    /// What a script was given behind its parameters: `...` is all of it.
    fn rest(&mut self, lines: Lines) -> Id {
        let name = Text((self.program.chunk.string_table.len() + self.tree.texts.len()) as u32);
        self.tree.texts.push("select".into());
        let callee = self.push(Expr::Global(name), Lines::default());
        let first = self.push(Expr::Number(f64::from(self.ir.parameters) + 1.0), Lines::default());
        let all = self.push(Expr::VarArg, Lines::default());
        let args = self.list(&[first, all]).start;
        self.push(Expr::Call { callee, args, count: 2, marks: CallMarks::default() }, lines)
    }

    fn import(&mut self, id: OpId, path: u32, lines: Lines) -> Id {
        let constants = self.ir.constants;
        let name = |at: u32| constants.get((path >> (20 - 10 * at)) as usize & 1023);
        let root = self.text(id, name(0));
        let mut value = self.push(Expr::Global(root), Lines::default());
        for at in 1..path >> 30 {
            let name = self.text(id, name(at));
            // The last step has the lines, as any other read.
            let lines = if at + 1 == path >> 30 { lines } else { Lines::default() };
            value = self.push(Expr::Field { base: value, name }, lines);
        }
        value
    }

    /// `left and right`, `left or right`: one node whatever the order they
    /// were joined in.
    pub(super) fn join(&mut self, and: bool, left: Id, right: Id, lines: Lines) -> Id {
        let base = self.work.list.len();
        let mut all = lines;
        for id in [left, right] {
            match self.tree.expr(id) {
                Expr::And(list) if and => {
                    self.work.list.extend_from_slice(&self.tree.args[list.range()]);
                    all.include(self.tree.lines_of(id));
                }
                Expr::Or(list) if !and => {
                    self.work.list.extend_from_slice(&self.tree.args[list.range()]);
                    all.include(self.tree.lines_of(id));
                }
                _ => self.work.list.push(id),
            }
        }
        let list = self.take_list(base);
        self.push(if and { Expr::And(list) } else { Expr::Or(list) }, all)
    }

    /// What a conditional jump tests, as it is when true.
    pub(super) fn test(&mut self, id: OpId) -> Id {
        let ir = self.ir;
        let op = ir.op(id);
        let lines = self.lines(id);
        let left = self.read(id, 0);
        let (kind, right) = match op.code {
            LOP_JUMPIF | LOP_JUMPIFNOT => return left,
            LOP_JUMPIFEQ | LOP_JUMPIFNOTEQ => (Binary::Equal, self.read(id, 1)),
            LOP_JUMPIFLT | LOP_JUMPIFNOTLT => (Binary::Less, self.read(id, 1)),
            LOP_JUMPIFLE | LOP_JUMPIFNOTLE => (Binary::LessEqual, self.read(id, 1)),
            LOP_JUMPXEQKNIL => (Binary::Equal, self.push(Expr::Nil, Lines::default())),
            LOP_JUMPXEQKB => {
                let value = boolean(Word::from(ir.word(id)).aux & 1 != 0);
                (Binary::Equal, self.push(value, Lines::default()))
            }
            LOP_JUMPXEQKN | LOP_JUMPXEQKS => (Binary::Equal, self.named(id)),
            _ => {
                self.fail(id, "a test of nothing");
                return left;
            }
        };
        let (kind, left, right) = if self.stands_reversed(id, left, right) {
            match kind {
                Binary::Less => (Binary::Greater, right, left),
                Binary::LessEqual => (Binary::GreaterEqual, right, left),
                _ => (kind, right, left),
            }
        } else {
            (kind, left, right)
        };
        self.push(Expr::Binary { op: kind, left, right }, lines)
    }

    /// Whether the right operand of a comparison stands first in the source:
    /// `a > b` is `b < a` for Luau. A constant reads better as the second.
    fn stands_reversed(&self, id: OpId, left: Id, right: Id) -> bool {
        let constant = |id| {
            matches!(
                self.tree.expr(id),
                Expr::Nil | Expr::True | Expr::False | Expr::Number(_) | Expr::Integer(_) | Expr::String(_) | Expr::Vector(_)
            )
        };
        match (constant(left), constant(right)) {
            (true, second) => !second,
            (false, true) => false,
            (false, false) => self.plan.reversed[id.index()],
        }
    }
}

/// What the VM makes of a power it has a shorter way for, if folding it gives
/// another number: a last bit, or the sign of a zero.
fn power(base: f64, exponent: f64) -> Option<f64> {
    let done = match exponent {
        2.0 => base * base,
        3.0 => base * base * base,
        0.5 => base.sqrt(),
        _ => return None,
    };
    (done.to_bits() != base.powf(exponent).to_bits()).then_some(done)
}

pub(super) fn boolean(value: bool) -> Expr {
    if value { Expr::True } else { Expr::False }
}
