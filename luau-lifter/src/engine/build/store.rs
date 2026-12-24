//! Operations that are statements, and values that go to variables.

use super::*;

impl Builder<'_, '_> {
    /// Says what an operation says in the program.
    pub(super) fn act(&mut self, id: OpId) {
        match self.plan.acts[id.index()] {
            Act::Nothing | Act::Forward => {}
            Act::Place => {
                let value = self.value(id);
                self.hold(id, value);
            }
            Act::Store => self.store(id),
            Act::Literal(literal) | Act::Entry(literal) => {
                if self.plan.literals[literal.index()].last == id {
                    self.finish_literal(literal);
                }
            }
            Act::Statement => self.statement(id),
            Act::Compound { read } => self.compound(id, read),
            Act::Multiple(at) => self.multiple(id, at),
        }
    }

    /// Keeps what an operation gives for its reader.
    fn hold(&mut self, id: OpId, value: Id) {
        let op = self.ir.op(id);
        match op.writes.len() {
            0 if op.produces.known() => self.work.packs[op.produces.index()] = value,
            0 => {}
            1 => self.work.built[op.writes.start as usize] = value,
            _ => self.work.built[op.writes.range()].fill(value),
        }
    }

    /// The variable a result goes to: one of its own if nothing reads it.
    pub(super) fn stored_in(&mut self, value: ValueId) -> Local {
        match self.plan.variable[value.index()] {
            VarId::NONE => {
                self.tree.locals.push(Variable { register: u8::MAX, ..Variable::default() });
                Local(self.tree.locals.len() as u32 - 1)
            }
            var => self.local_of(var),
        }
    }

    fn declares(&self, value: ValueId, at: OpId) -> bool {
        self.plan.var(value).is_some_and(|var| var.home == Home::At(at))
    }

    /// The results of an operation go to their variables.
    fn store(&mut self, id: OpId) {
        let ir = self.ir;
        let op = ir.op(id);
        let lines = self.lines(id);
        let named = |value: usize| self.plan.variable[value].known();
        let Some(last) = op.writes.range().rev().find(|&value| named(value)) else {
            let value = self.value(id);
            return self.discard(value, lines);
        };
        let writes = op.writes.start as usize..last + 1;
        if let [first] = [writes.start]
            && first == last
        {
            let value = ValueId(first as u32);
            let made = self.value(id);
            return self.put(value, made, id, lines);
        }
        // `local` takes all of the results or none.
        let declares = writes.clone().all(|value| !named(value) || self.declares(ValueId(value as u32), id));
        let value = self.value(id);
        let values = self.list(&[value]);
        if declares {
            let start = self.tree.bindings.len();
            for at in writes {
                let local = self.stored_in(ValueId(at as u32));
                self.tree.bindings.push(local);
            }
            let names = List { start: start as u32, len: (self.tree.bindings.len() - start) as u32 };
            return self.draft(Stmt::Declare { names, values }, lines, 1, false);
        }
        let base = self.work.list.len();
        for at in writes {
            let known = named(at);
            let at = ValueId(at as u32);
            let local = self.stored_in(at);
            if !known || self.declares(at, id) {
                self.declare_alone(local);
            }
            self.tree.locals[local.index()].assigned = true;
            let target = self.local(local);
            self.work.list.push(target);
        }
        let targets = self.take_list(base);
        self.draft(Stmt::Assign { targets, values }, lines, 1, false);
    }

    /// How many values a variable takes.
    pub(super) fn stores(&mut self, var: VarId) -> u32 {
        self.work.shape.counts.of(self.ir, self.plan, var).0
    }

    /// Whether a variable never holds anything but its one value: a closure may
    /// store in one that is shared.
    fn keeps_value(&mut self, var: VarId) -> bool {
        self.stores(var) == 1 && !self.plan.vars[var.index()].shared
    }

    /// Stores into the variable of a value with the statement at `at`.
    pub(super) fn put(&mut self, value: ValueId, expr: Id, at: OpId, lines: Lines) {
        let var = self.plan.variable[value.index()];
        let local = self.local_of(var);
        let made = self.tree.expr(expr);
        if self.program.is_exact(self.ir.proto()) && self.keeps_value(var) {
            self.work.folded.note(local, made);
        }
        self.tree.locals[local.index()].constant = matches!(
            made,
            Expr::Nil | Expr::True | Expr::False | Expr::Number(_) | Expr::Integer(_) | Expr::String(_) | Expr::Vector(_)
        ) && self.stores(var) == 1;
        match made {
            Expr::Function(function) => {
                self.work.holder[function.index()] = local;
                if self.keeps_value(var) {
                    self.holds(local, function);
                }
            }
            // `local floor = math.floor`
            Expr::Field { .. } | Expr::Global(_)
                if self.library(expr).is_some_and(crate::builtins::gives_one) && self.keeps_value(var) =>
            {
                self.holds(local, GIVES_ONE);
            }
            Expr::Number(number) if !self.work.numbers.is_empty() && self.keeps_value(var) => {
                self.work.numbers[var.index()] = number;
            }
            _ => {}
        }
        if let Expr::Class(class) = self.tree.expr(expr) {
            self.holds_class(local, class);
            if self.keeps_value(var) {
                self.holds(local, CLASS);
            }
        }
        if self.declares(value, at) {
            let names = self.names(&[local]);
            // A nil that nothing reads only says that the variable is there.
            let silent = self.tree.expr(expr) == Expr::Nil && self.ir.value(value).reads == 0;
            if self.tree.expr(expr) == Expr::Nil && self.tree.first_classes && self.tree.locals[local.index()].class != 0 {
                return;
            }
            let values = if silent { List::EMPTY } else { self.list(&[expr]) };
            if !self.work.hints.is_empty() {
                self.note_copy(local, expr);
            }
            if self.work.bare.is_some() {
                self.note_table(local, expr, values);
            }
            return self.draft(Stmt::Declare { names, values }, lines, 1, false);
        }
        self.tree.locals[local.index()].assigned = true;
        self.assign(Expr::Local(local), expr, lines);
    }

    /// `class A` stores into an `A`: a variable with such a store is called so.
    fn holds_class(&mut self, local: Local, class: u32) {
        let variable = &mut self.tree.locals[local.index()];
        if variable.class == 0 {
            variable.class = self.tree.classes[class as usize].name.0 + 1;
        }
        self.classes -= 1;
    }

    /// `target = value`, or `target op= operand` where the value is made of
    /// what the target holds.
    fn assign(&mut self, target: Expr, value: Id, lines: Lines) {
        if let Expr::Binary { op, left, right } = self.tree.expr(value)
            && op >= Binary::Concat
            && self.is_place(self.tree.expr(left), target, right)
        {
            return self.draft(Stmt::Compound { op, target: left, value: right }, lines, 1, false);
        }
        self.note_store(target);
        let target = self.place(target, Lines::default());
        let (targets, values) = (self.list(&[target]), self.list(&[value]));
        self.draft(Stmt::Assign { targets, values }, lines, 1, false);
    }

    /// Whether `target` is where `read` got its value from, whatever computing
    /// `operand` does in between.
    fn is_place(&self, read: Expr, target: Expr, operand: Id) -> bool {
        let same = |a: Id, b: Id| {
            let constant = |expr| matches!(expr, Expr::Number(_) | Expr::Integer(_) | Expr::True | Expr::False);
            let held = |expr| match expr {
                // A register both name, or a variable nothing stores into meanwhile.
                Expr::Local(local) => self.is_quiet(operand) || self.is_steady(local),
                _ => false,
            };
            self.tree.expr(a) == self.tree.expr(b) && (constant(self.tree.expr(a)) || held(self.tree.expr(a)))
        };
        match (read, target) {
            (Expr::Field { base: a, name }, Expr::Field { base: b, name: other }) => name == other && same(a, b),
            (Expr::Index { base: a, key }, Expr::Index { base: b, key: other }) => same(a, b) && same(key, other),
            (Expr::Local(_) | Expr::Global(_), _) => read == target,
            _ => false,
        }
    }

    /// Whether calls leave a variable of this function, or from outside, as it is
    /// for a store that reads it twice.
    fn is_steady(&self, local: Local) -> bool {
        let captures = &self.tree.bindings[self.tree.functions[self.function.index()].captures.range()];
        let slots = self.program.slots(self.ir.proto());
        captures.iter().position(|&capture| capture == local).is_none_or(|slot| slots.get(slot).is_some_and(|slot| slot.readonly))
    }

    /// Something nothing takes: a call as it is, anything else for what
    /// evaluating it may do.
    pub(super) fn discard(&mut self, value: Id, lines: Lines) {
        let stmt = match self.tree.expr(value) {
            Expr::Call { .. } | Expr::Method { .. } => Stmt::Call(value),
            _ => {
                self.tree.locals.push(Variable { register: u8::MAX, ..Variable::default() });
                let names = self.names(&[Local(self.tree.locals.len() as u32 - 1)]);
                Stmt::Declare { names, values: self.list(&[value]) }
            }
        };
        self.draft(stmt, lines, 1, false);
    }

    /// A store, or a call for nothing.
    fn statement(&mut self, id: OpId) {
        let lines = self.lines(id);
        let op = self.ir.op(id);
        match op.code {
            LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN | LOP_SETGLOBAL | LOP_SETUPVAL => {
                let target = self.target(id);
                let value = self.read(id, op.reads.len() - 1);
                match (self.tree.expr(value), target) {
                    (Expr::Class(class), Expr::Local(local)) => self.holds_class(local, class),
                    (Expr::Class(class), Expr::Global(name)) if self.tree.classes[class as usize].name == name => self.classes -= 1,
                    _ => {}
                }
                self.assign(target, value, lines);
            }
            LOP_SETLIST if op.consumes.known() => self.fill(id, lines),
            // A statement stands between the items and their table.
            LOP_SETLIST => {
                let first = self.ir.word(id).aux;
                for at in 1..op.reads.len() {
                    let value = self.read(id, at);
                    let base = self.read(id, 0);
                    let key = self.tree.leaf(Expr::Number(f64::from(first) + at as f64 - 1.0));
                    self.assign(Expr::Index { base, key }, value, lines);
                }
            }
            LOP_MOVE => self.store(id),
            _ => {
                let value = self.value(id);
                self.discard(value, lines);
            }
        }
    }

    /// The same with a call at the end, all results of which are items. Only
    /// `table.pack` tells how many there are when some are nil.
    fn fill(&mut self, id: OpId, lines: Lines) {
        let start = self.work.drafts.len();
        let base = self.work.list.len();
        self.read_all(id, 1);
        self.cut_last(base, None, true);
        let args = self.take_list(base);
        let [table, pack, n] = ["table", "pack", "n"].map(|name| {
            self.tree.texts.push(name);
            Text((self.program.chunk.string_table.len() + self.tree.texts.len()) as u32 - 1)
        });
        let [items, at] = [false, true].map(|loops| {
            self.tree.locals.push(Variable { register: u8::MAX, loops, ..Variable::default() });
            Local(self.tree.locals.len() as u32 - 1)
        });
        let library = self.tree.leaf(Expr::Global(table));
        let callee = self.push(Expr::Field { base: library, name: pack }, lines);
        let packed = Expr::Call { callee, args: args.start, count: args.len as u16, marks: CallMarks::default() };
        let packed = self.push(packed, lines);
        let (names, values) = (self.names(&[items]), self.list(&[packed]));
        self.draft(Stmt::Declare { names, values }, lines, 1, false);
        let from = self.tree.leaf(Expr::Number(1.0));
        let list = self.local(items);
        let to = self.push(Expr::Field { base: list, name: n }, lines);
        let body = self.work.drafts.len();
        let key = self.local(at);
        let list = self.local(items);
        let value = self.push(Expr::Index { base: list, key }, lines);
        let first = f64::from(self.ir.word(id).aux);
        let mut key = self.local(at);
        if first != 1.0 {
            let before = self.tree.leaf(Expr::Number(first - 1.0));
            key = self.push(Expr::Binary { op: Binary::Add, left: before, right: key }, lines);
        }
        let filled = self.read(id, 0);
        self.assign(Expr::Index { base: filled, key }, value, lines);
        let body = self.close_block(body, Around::Loop);
        self.draft(Stmt::Count { local: at, from, to, step: NONE, body }, lines, 2, false);
        let size = self.size_from(start) + 1;
        let block = self.close_block(start, Around::Arm);
        self.draft(Stmt::Do(block), lines, size, false);
    }

    /// What a store writes to.
    fn target(&mut self, id: OpId) -> Expr {
        let ir = self.ir;
        let word = ir.word(id);
        match ir.op(id).code {
            LOP_SETGLOBAL => Expr::Global(self.name(id, word.aux as usize)),
            LOP_SETUPVAL => {
                let local = self.upvalue(word.b);
                self.tree.locals[local.index()].assigned = true;
                Expr::Local(local)
            }
            LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN => self.path(id, word),
            LOP_MOVE => {
                let local = self.stored_in(ValueId(ir.op(id).writes.start));
                self.tree.locals[local.index()].assigned = true;
                Expr::Local(local)
            }
            _ => {
                self.fail(id, "a store into nothing");
                Expr::Nil
            }
        }
    }

    /// `base[key] op= operand`. The base is evaluated once: where the old
    /// value is read.
    fn compound(&mut self, id: OpId, read: OpId) {
        let mut lines = self.lines(read);
        lines.include(self.lines(id));
        let op = self.ir.op(id);
        let value = self.read(id, op.reads.len() - 1);
        match self.tree.expr(value) {
            Expr::Binary { op, left, right } if op >= Binary::Concat => {
                self.draft(Stmt::Compound { op, target: left, value: right }, lines, 1, false);
            }
            _ => self.fail(id, "a store that is no compound assignment"),
        }
    }

    /// Several stores as one statement, said at the last of them.
    fn multiple(&mut self, id: OpId, at: u32) {
        let plan = self.plan;
        let Multiple { stores, call } = plan.multiples[at as usize];
        let stores = &plan.stores[stores.range()];
        let of = |builder: &Self, store: OpId| ValueId(builder.ir.op(store).writes.start);
        let declares = stores.iter().all(|&store| {
            !self.ir.op(store).writes.is_empty() && (self.declares(of(self, store), id) || self.declares(of(self, store), store))
        });
        let base = self.work.list.len();
        for &store in stores {
            let target = if Multiple::makes(self.ir, store) {
                let local = self.stored_in(of(self, store));
                self.tree.locals[local.index()].assigned = true;
                Expr::Local(local)
            } else {
                self.target(store)
            };
            self.note_store(target);
            let target = self.place(target, Lines::default());
            self.work.list.push(target);
        }
        let targets = self.take_list(base);
        if call.known() {
            let value = self.work.built[self.ir.op(call).writes.start as usize];
            if value == NONE {
                return self.fail(id, "results nothing gives");
            }
            self.work.list.push(value);
        } else {
            for &store in stores {
                let value = if Multiple::makes(self.ir, store) {
                    self.value(store)
                } else {
                    self.read(store, self.ir.op(store).reads.len() - 1)
                };
                self.work.list.push(value);
            }
            // As many values as targets: each is one.
        }
        let values = self.take_list(base);
        let lines = self.lines(if call.known() { call } else { id });
        if declares {
            let start = self.tree.bindings.len();
            for &store in stores {
                let local = self.stored_in(of(self, store));
                let var = self.plan.variable[of(self, store).index()];
                self.tree.locals[local.index()].assigned = var.known() && self.stores(var) > 1;
                self.tree.bindings.push(local);
            }
            let names = List { start: start as u32, len: stores.len() as u32 };
            return self.draft(Stmt::Declare { names, values }, lines, 1, false);
        }
        self.draft(Stmt::Assign { targets, values }, lines, 1, false);
    }

    /// The values of a `return` that `test` goes to, which begins at `from`.
    /// What meets there is what comes this way, if there is one: `v = a() or b`
    /// and `if v then return v` have two.
    pub(super) fn returned_from(&mut self, from: OpId, test: NodeId, id: OpId) -> List {
        let ir = self.ir;
        let first = ir.op(from).block;
        let last = if test.known() { self.last_of(test) } else { first };
        let end = ir.op(id).block;
        // The edges to it. Between its source and the `return` are only jumps.
        let way = |edge: usize| {
            let mut way = [EdgeId::NONE; 8];
            way[0] = EdgeId(edge as u32);
            let mut steps = 1;
            loop {
                let next = ir.edges[way[steps - 1].index()].target;
                if next == end {
                    return Some((way, steps));
                }
                let next = ir.blocks.get(next.index()).filter(|next| next.out.len() == 1 && next.ops.len() == 1)?;
                *way.get_mut(steps)? = EdgeId(next.out.start);
                steps += 1;
            }
        };
        let ways = || (first.0..=last.0).flat_map(|block| ir.block(BlockId(block)).out.range()).filter_map(way);
        if ways().next().is_none() {
            self.fail(from, "a `return` the jump does not lead to");
            return List::EMPTY;
        }
        // The constant a value without a variable is, by its words, or what
        // nobody changes.
        let constant = |value: ValueId| {
            let maker = ir.maker(value).filter(|_| !self.plan.variable[value.index()].known())?;
            let word = ir.word(maker);
            match word.code {
                LOP_LOADNIL => Some((maker, (word.code, 0, 0, 0))),
                LOP_LOADB => Some((maker, (word.code, word.b, 0, 0))),
                LOP_LOADN | LOP_LOADK => Some((maker, (word.code, word.b, word.c, word.aux))),
                LOP_GETUPVAL | LOP_GETIMPORT | LOP_GETGLOBAL if ir.op(maker).effect == Effect::Pure => {
                    Some((maker, (word.code, word.b, word.c, word.aux)))
                }
                _ => None,
            }
        };
        let base = self.work.list.len();
        // The test may have stored what it chose.
        let stored = if test.known() { self.kept(test).map(|kept| kept.0) } else { None };
        for &read in self.plan.operands(ir.op(id)) {
            let mut brought = ways().map(|(way, steps)| {
                way[..steps].iter().rev().fold(read, |value, &edge| match ir.value(value).definition {
                    _ if Some(value) == stored => value,
                    Definition::Join { block, .. } if block == ir.edges[edge.index()].target => ir.input(value, edge),
                    _ => value,
                })
            });
            let first = brought.next().expect("a way");
            let same = |other| other == first || constant(first).zip(constant(other)).is_some_and(|(a, b)| a.1 == b.1);
            let one = brought.all(same);
            // A constant that is loaded there is written here as well. Anything
            // else has run by now, and its variable has it.
            let value = match constant(first).filter(|_| one) {
                Some((maker, _)) if self.work.built[first.index()] == NONE => self.value(maker),
                Some(_) => self.chosen(first),
                None if one && self.plan.variable[first.index()].known() => self.chosen(first),
                None => self.chosen(read),
            };
            self.work.list.push(value);
        }
        self.cut_last(base, None, false);
        self.take_list(base)
    }

    /// The values of a `return`.
    pub(super) fn returned(&mut self, id: OpId) -> List {
        let base = self.work.list.len();
        self.read_all(id, 0);
        self.cut_last(base, None, self.ir.op(id).consumes.known());
        self.take_list(base)
    }
}
