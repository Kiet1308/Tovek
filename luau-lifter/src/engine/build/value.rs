//! What an operation computes, as an expression over those built before it.

use super::*;
use crate::deserializer::constant::Constant;

/// In [`Workspace::built`]: somebody has taken the expression.
const TAKEN: u32 = 1 << 31;

impl Builder<'_, '_> {
    // ---- operands

    /// A value where it is read: the expression that waits, or its variable.
    pub(super) fn chosen(&mut self, value: ValueId) -> Id {
        let var = self.plan.variable[value.index()];
        if var.known() {
            return self.local(self.local_of(var));
        }
        match self.work.built[value.index()] {
            NONE => self.met(value),
            built if built.0 & TAKEN == 0 => {
                self.work.built[value.index()] = Id(built.0 | TAKEN);
                built
            }
            built => self.again(Id(built.0 & !TAKEN)),
        }
    }

    /// One that is part of another expression is only met where it is read.
    #[cold]
    fn met(&mut self, value: ValueId) -> Id {
        let choice = self.plan.chosen[value.index()];
        if choice.known() {
            let id = self.choice(choice);
            self.work.built[value.index()] = Id(id.0 | TAKEN);
            return id;
        }
        self.fail(self.op, "a value nothing makes");
        self.tree.leaf(Expr::Nil)
    }

    /// A constant several operations read is written at each.
    fn again(&mut self, id: Id) -> Id {
        match self.tree.expr(id) {
            leaf @ (Expr::Nil | Expr::True | Expr::False | Expr::Number(_) | Expr::Integer(_) | Expr::String(_)
            | Expr::Vector(_) | Expr::Local(_) | Expr::Global(_)) => self.tree.leaf(leaf),
            // Written again it would run again.
            _ => {
                self.fail(self.op, "an expression that is written twice");
                id
            }
        }
    }

    /// An operand that is called, indexed or asked for a method.
    pub(super) fn prefix(&mut self, op: OpId) -> Id {
        let id = self.read(op, 0);
        if self.gives_many(id) { self.tree.around(Expr::One(id), Lines::default(), id) } else { id }
    }

    pub(super) fn local(&mut self, local: Local) -> Id {
        self.tree.leaf(Expr::Local(local))
    }

    pub(super) fn read(&mut self, op: OpId, operand: usize) -> Id {
        self.chosen(self.plan.operands(self.ir.op(op))[operand])
    }

    /// Puts the operands of an operation from one on, and what is open at
    /// their end, among the waiting arguments.
    pub(super) fn read_all(&mut self, op: OpId, first: usize) {
        let of = self.ir.op(op);
        let values = &self.plan.operands(of)[first..];
        let mut last = NONE;
        for &value in values {
            let id = self.chosen(value);
            // All results of a call are one expression where they stand.
            if id != last {
                self.work.list.push(id);
                last = id;
            }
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

    /// The string a constant is, by its number.
    #[inline]
    pub(super) fn name(&mut self, op: OpId, constant: usize) -> Text {
        match self.ir.constants.get(constant) {
            Some(&Constant::String(name)) if name != 0 => Text(name as u32 - 1),
            _ => {
                self.fail(op, "a name that is no string");
                Text(0)
            }
        }
    }

    #[inline]
    pub(super) fn constant(&mut self, op: OpId, constant: Option<&Constant>) -> Expr {
        match constant {
            Some(&Constant::String(text)) if text != 0 => Expr::String(Text(text as u32 - 1)),
            Some(&Constant::Number(number)) => self.number(number),
            _ => self.rare_constant(op, constant),
        }
    }

    pub(super) fn number(&mut self, number: f64) -> Expr {
        if number as i64 as f64 != number {
            self.tree.fractions.push(number);
        }
        Expr::Number(number)
    }

    fn rare_constant(&mut self, op: OpId, constant: Option<&Constant>) -> Expr {
        // As the shortest decimal that reads back as the narrow number.
        let wide = |part: f32| if part.is_finite() { part.to_string().parse().expect("a number") } else { f64::from(part) };
        let vector = match constant {
            Some(&Constant::Nil) => return Expr::Nil,
            Some(&Constant::Boolean(value)) => return boolean(value),
            Some(&Constant::Integer(number)) => return Expr::Integer(number),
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

    /// A constant an operation names, as an operand of it.
    fn named(&mut self, op: OpId, constant: usize) -> Id {
        let expr = self.constant(op, self.ir.constants.get(constant));
        self.leaf(op, expr)
    }

    /// A constant or name where it is read.
    fn leaf(&mut self, op: OpId, leaf: Expr) -> Id {
        let leaf = if self.work.folded.is_done() { leaf } else { self.unfolded(op, leaf) };
        self.tree.leaf(leaf)
    }

    // ---- operations

    /// An operation as an expression, its operands taken where they wait.
    pub(super) fn value(&mut self, id: OpId) -> Id {
        let ir = self.ir;
        let op = ir.op(id);
        let word = ir.word(id);
        // What the second operand is that the operation names itself.
        let named = usize::from(word.c);
        let binary = match op.code {
            LOP_LOADK => return self.named(id, if word.code == LOP_LOADKX { word.aux as usize } else { word.d() as usize }),
            LOP_LOADN => return self.leaf(id, Expr::Number(word.d().into())),
            LOP_LOADB => return self.leaf(id, boolean(word.b != 0)),
            LOP_LOADNIL => return self.leaf(id, Expr::Nil),
            LOP_GETUPVAL => {
                let local = self.upvalue(word.b);
                return self.leaf(id, Expr::Local(local));
            }
            LOP_GETGLOBAL => {
                let name = self.name(id, word.aux as usize);
                return self.leaf(id, Expr::Global(name));
            }
            LOP_GETVARARGS if self.function == FnId(0) && ir.parameters != 0 => return self.rest(self.lines(id)),
            LOP_GETVARARGS => return self.leaf(id, Expr::VarArg),
            LOP_GETIMPORT => return self.import(id, word.aux),
            LOP_GETTABLE | LOP_GETTABLEKS | LOP_GETTABLEN => {
                let path = self.path(id, word);
                return self.place(path, self.lines(id));
            }
            LOP_CALL if let Form::Restored(call) = op.form => return self.restored(id, call),
            LOP_CALL | LOP_NAMECALL => return self.call(id),
            LOP_MOVE => return self.read(id, 0),
            LOP_NEWCLOSURE | LOP_DUPCLOSURE => return self.closure(id, ir.sites(op)[0], self.lines(id)),
            LOP_NEWCLASS => return self.class(id, self.lines(id)),
            LOP_NEWTABLE | LOP_DUPTABLE => {
                let items = self.items(id, &[]);
                let table = self.push(Expr::Table { items }, self.lines(id));
                self.note_bare(id, table);
                return table;
            }
            LOP_CONCAT => {
                let lines = self.lines(id);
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
                let value = self.read(id, 0);
                // `a ~= b`, also where somebody wrote `not (a == b)`.
                if let (Unary::Not, Expr::Binary { op: Binary::Equal | Binary::NotEqual, .. }) = (kind, self.tree.expr(value)) {
                    return self.negate(value);
                }
                return self.tree.around(Expr::Unary { op: kind, value }, self.lines(id), value);
            }
            LOP_AND | LOP_ANDK | LOP_OR | LOP_ORK => {
                let left = self.read(id, 0);
                let right = if op.reads.len() == 1 { self.named(id, named) } else { self.read(id, 1) };
                return self.join(matches!(op.code, LOP_AND | LOP_ANDK), left, right, self.lines(id));
            }
            LOP_ADD | LOP_ADDK => Binary::Add,
            LOP_SUB | LOP_SUBK | LOP_SUBRK => Binary::Sub,
            LOP_MUL | LOP_MULK => Binary::Mul,
            LOP_DIV | LOP_DIVK | LOP_DIVRK => Binary::Div,
            LOP_IDIV | LOP_IDIVK => Binary::IDiv,
            LOP_MOD | LOP_MODK => Binary::Mod,
            LOP_POW | LOP_POWK => Binary::Pow,
            _ if let Form::Boolean(comparison) = op.form => {
                let test = self.test(id);
                return if comparison.negate { self.negate(test) } else { test };
            }
            _ => {
                self.fail(id, "an operation that has no value");
                return self.tree.leaf(Expr::Nil);
            }
        };
        let operand = self.read(id, 0);
        let (left, right) = if matches!(op.code, LOP_SUBRK | LOP_DIVRK) {
            (self.named(id, usize::from(word.b)), operand)
        } else if op.reads.len() == 1 {
            (operand, self.named(id, named))
        } else {
            (operand, self.read(id, 1))
        };
        if op.code == LOP_POWK
            && let Expr::Number(exponent) = self.tree.expr(right)
            && let Some(base) = self.folded(self.plan.operands(op)[0], left)
            && let Some(number) = power(base, exponent)
        {
            let number = self.number(number);
            return self.tree.leaf(number);
        }
        self.push(Expr::Binary { op: binary, left, right }, self.lines(id))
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

    /// Adds what [`Self::path`] or a variable is.
    pub(super) fn place(&mut self, place: Expr, lines: Lines) -> Id {
        match place {
            Expr::Field { base, .. } => self.tree.around(place, lines, base),
            Expr::Local(_) => self.tree.leaf(place),
            _ => self.push(place, lines),
        }
    }

    /// `base.name`, `base[key]`: what a read or a store of a table names.
    pub(super) fn path(&mut self, id: OpId, word: Word) -> Expr {
        let base = self.prefix(id);
        match self.ir.op(id).code {
            LOP_GETTABLEKS | LOP_SETTABLEKS => Expr::Field { base, name: self.name(id, key_of(word)) },
            LOP_GETTABLEN | LOP_SETTABLEN => {
                let key = self.tree.leaf(Expr::Number(f64::from(word.c) + 1.0));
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
        self.tree.texts.push("select");
        let callee = self.tree.leaf(Expr::Global(name));
        let first = self.tree.leaf(Expr::Number(f64::from(self.ir.parameters) + 1.0));
        let all = self.tree.leaf(Expr::VarArg);
        let args = self.list(&[first, all]).start;
        self.push(Expr::Call { callee, args, count: 2, marks: CallMarks::default() }, lines)
    }

    fn import(&mut self, id: OpId, path: u32) -> Id {
        let name = |builder: &mut Self, at: u32| builder.name(id, (path >> (20 - 10 * at)) as usize & 1023);
        let root = name(self, 0);
        let mut value = self.tree.leaf(Expr::Global(root));
        let last = path >> 30;
        for at in 1..last {
            let name = name(self, at);
            // The last step has the lines, as any other read.
            let lines = if at + 1 == last { self.lines(id) } else { Lines::default() };
            value = self.tree.around(Expr::Field { base: value, name }, lines, value);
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
            LOP_JUMPXEQKNIL => (Binary::Equal, self.tree.leaf(Expr::Nil)),
            LOP_JUMPXEQKB => {
                let value = boolean(ir.word(id).aux & 1 != 0);
                (Binary::Equal, self.tree.leaf(value))
            }
            LOP_JUMPXEQKN | LOP_JUMPXEQKS => {
                (Binary::Equal, self.named(id, ir.word(id).aux as usize & 0xff_ffff))
            }
            _ => {
                self.fail(id, "a test of nothing");
                return left;
            }
        };
        let (kind, left, right) = if self.stands_reversed(id, kind, left, right) {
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
    /// `a > b` is `b < a` for Luau. A constant reads better as the second. The
    /// order of evaluation tells the rest, but a variable is read by the
    /// comparison itself: then what is tested stands first, its bound second.
    fn stands_reversed(&mut self, id: OpId, kind: Binary, left: Id, right: Id) -> bool {
        let constant = |id| {
            matches!(
                self.tree.expr(id),
                Expr::Nil | Expr::True | Expr::False | Expr::Number(_) | Expr::Integer(_) | Expr::String(_) | Expr::Vector(_)
            )
        };
        match (constant(left), constant(right)) {
            (true, second) => return !second,
            (false, true) => return false,
            (false, false) => {}
        }
        let own = |id| match self.tree.expr(id) {
            Expr::Local(local) if local >= self.first => Some(VarId(local.0 - self.first.0)),
            _ => None,
        };
        let (one, other) = (own(left), own(right));
        if kind == Binary::Equal || one.is_none() && other.is_none() {
            return self.plan.reversed[id.index()];
        }
        let mut later = false;
        if let (Some(one), Some(other)) = (one, other) {
            // `if distance < nearest then nearest = distance`
            let (inside, outside) = (self.is_of_loop(one), self.is_of_loop(other));
            if inside != outside {
                return outside;
            }
            later = other < one;
        }
        let (first, second) = (self.bound(id, 0, left), self.bound(id, 1, right));
        second < first || second == first && later
    }

    /// How much an operand of a comparison looks like the bound something is
    /// tested against: a counter not at all, what was just computed hardly, a
    /// constant most.
    fn bound(&mut self, op: OpId, operand: usize, id: Id) -> u8 {
        let called = |id| matches!(self.tree.expr(id), Expr::Call { .. } | Expr::Method { .. });
        match self.tree.expr(id) {
            Expr::Local(local) => {
                let Variable { loops, assigned, parameter, constant, .. } = self.tree.locals[local.index()];
                let own = local >= self.first;
                let value = self.plan.operands(self.ir.op(op))[operand];
                let length = self.ir.maker(value).is_some_and(|maker| self.ir.op(maker).code == LOP_LENGTH);
                match () {
                    () if loops && own => 0,
                    () if constant => 8,
                    () if assigned || own && self.stores(VarId(local.0 - self.first.0)) > 1 => 1,
                    () if length || !own => 6,
                    () if parameter => 4,
                    () => 3,
                }
            }
            Expr::Call { .. } | Expr::Method { .. } => 2,
            Expr::Binary { left, right, .. } if called(left) || called(right) => 2,
            Expr::Binary { .. } | Expr::Unary { op: Unary::Minus, .. } => 5,
            Expr::Unary { .. } => 6,
            Expr::Field { name, .. } => match self.program.chunk.string_table.get(name.index()).map(|name| &name[..]) {
                Some(b"Magnitude" | b"magnitude") => 2,
                Some([b'M' | b'm', b'A' | b'a', b'X' | b'x', ..] | [b'M' | b'm', b'I' | b'i', b'N' | b'n', ..]) => 7,
                _ => 4,
            },
            _ => 4,
        }
    }

    /// Whether a variable is declared in the innermost loop that is open.
    fn is_of_loop(&self, var: VarId) -> bool {
        let start = self.work.open.iter().rev().find_map(|open| match *open {
            Open::Loop { head, .. } => Some(OpId(self.ir.block(head).ops.start)),
            Open::For { header, .. } => Some(header),
            _ => None,
        });
        let home = match self.plan.vars[var.index()].home {
            Home::Parameter => return false,
            Home::At(op) | Home::Before(op) | Home::Loop(op) => op,
        };
        start.is_some_and(|start| home >= start)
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

/// The constant that names the field an operation reads or stores, or the
/// method it calls.
pub(super) fn key_of(word: Word) -> usize {
    match word.code {
        // The rest is a cache of the running program.
        LOP_GETUDATAKS | LOP_SETUDATAKS | LOP_NAMECALLUDATA => word.aux as usize & 0xffff,
        _ => word.aux as usize,
    }
}

pub(super) fn boolean(value: bool) -> Expr {
    if value { Expr::True } else { Expr::False }
}
