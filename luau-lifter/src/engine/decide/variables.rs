//! Which values are one variable, and where it is declared. A register keeps
//! one value at a time, so the values that a join brings together share it
//! without any copy. Beyond those, values of one register are a variable of the
//! source where something proves it: a recorded range, a closure that shares
//! it, a parameter, an update that reads what it replaces. A register that is
//! simply used again is another variable: two short ones read better than one
//! that means two things.

use super::{
    operands::{CLOSE, COUNTS, EASY, MOVED, SEVERAL, STEP},
    webs::Webs,
    *,
};
use crate::op_code::OpCode::{
    LOP_GETGLOBAL, LOP_GETUPVAL, LOP_LOADK, LOP_LOADN, LOP_MOVE, LOP_RETURN, LOP_SETGLOBAL,
};

#[derive(Default)]
pub(super) struct Variables {
    /// By block: part of an expression that begins above it, or of the condition
    /// of a loop. No statement can stand there.
    pub part: Vec<bool>,
    /// By value, if there are choices: only an operand of one of them.
    inner: Vec<bool>,
    /// By recorded range: the first value of it.
    ranged: Vec<ValueId>,
    /// (join, first and last block) of the choices that make one of its inputs.
    partial: Vec<(ValueId, BlockId, BlockId)>,
    /// By register below `top`: what it held last, and the range that was written
    /// in.
    held: Vec<(ValueId, u32)>,
    /// No register from here on holds anything.
    top: usize,
    /// The same for what is read once, which may be no variable.
    passing: Vec<(ValueId, u32)>,
    /// By first value: the variable of all that belong together.
    names: Vec<VarId>,
    /// By variable: how many values it takes.
    counts: Vec<u32>,
    /// By operation, if any: the last store of the assignment it belongs to.
    joint: Vec<OpId>,
    /// (variable, operation) of each store into those that take several values.
    stores: Vec<(VarId, OpId)>,
    /// Copies whose variable had the value before them.
    direct: Vec<OpId>,
    /// Some store is one with the read of the old value.
    pub compounds: bool,
    /// Those that are a variable even if they are alone, in order; all of them if
    /// that was not found out.
    named: Vec<ValueId>,
    /// By first value: the last store into the variable.
    last: Vec<OpId>,
    /// Values that are only another name for a variable, and a value of it.
    copied: Vec<(ValueId, ValueId)>,
    // ---- where they are declared, by variable
    /// The innermost range around all that has to do with it.
    common: Vec<u32>,
    first: Vec<OpId>,
    /// (operation, variable) of those that are declared with a value, in order.
    declared: Vec<(OpId, VarId)>,
}

impl Variables {
    pub(super) fn find(
        &mut self,
        program: &Program<'_>,
        ir: &Ir<'_>,
        style: Style,
        operands: &mut Operands,
        webs: &mut Webs,
        plan: &mut Plan,
        ranges: &Ranges,
    ) {
        self.joined(ir, webs, plan);
        self.inside(ir, operands, plan);
        self.recorded(ir, operands, webs, plan);
        if program.is_exact(ir.proto()) && !program.function(ir.proto()).has_debug_info {
            self.parameters(ir, operands, webs);
        }
        self.direct.clear();
        self.compounds = false;
        if style != Style::Plain {
            let Self { inner, direct, compounds, .. } = self;
            assign::Finder { ir, operands, webs, plan, inner, direct, compounds }.find();
        }
        if style == Style::Plain {
            self.registers(ir, operands, webs, plan);
            self.named.clear();
        } else if program.is_exact(ir.proto()) {
            self.named.clear();
        } else {
            self.evidence(program, ir, style, operands, webs, plan, ranges);
        }
        if style != Style::Plain && !program.is_exact(ir.proto()) {
            self.copies(ir, operands, webs, plan);
        }
        self.number(ir, operands, webs, plan);
        self.direct.iter().for_each(|copy| plan.acts[copy.index()] = Act::Forward);
        assign::finish(plan);
        self.stores(ir, plan, webs.any());
        for (copy, of) in self.copied.drain(..) {
            plan.variable[copy.index()] = plan.variable[of.index()];
        }
    }

    /// `local b = a`, if neither is stored again behind it and no closure
    /// shares one: two names for one thing.
    fn copies(&mut self, ir: &Ir<'_>, operands: &Operands, webs: &mut Webs, plan: &mut Plan) {
        self.counts.clear();
        for &id in &operands.moves {
            let (at, op) = (id.index(), ir.op(id));
            if op.code != LOP_MOVE || plan.acts[at] != Act::Store || op.writes.len() != 1 {
                continue;
            }
            if self.counts.is_empty() {
                self.counts.resize(ir.values.len(), 0);
                self.last.clear();
                self.last.resize(ir.values.len(), OpId(0));
                for value in (0..ir.values.len() as u32).map(ValueId) {
                    let root = webs.root(value).index();
                    self.counts[root] += 1;
                    if let Some(store) = ir.maker(value) {
                        self.last[root] = self.last[root].max(store);
                    }
                }
            }
            let (copy, of) = (ValueId(op.writes.start), ir.reads[op.reads.start as usize]);
            let steady = |webs: &mut Webs, value: ValueId| {
                self.counts[webs.root(value).index()] == 1
                    && !operands.of[value.index()].shared
                    && !matches!(ir.value(value).definition, Definition::Join { .. })
            };
            let named = operands.of[of.index()].forced || ir.value(of).definition == Definition::Parameter;
            let named = named && steady(webs, of);
            // Stored for the last time above. A closure would see what a loop
            // stores on its next turn.
            let root = webs.root(of).index();
            let done = self.counts[root] > 1
                && self.last[root].index() < at
                && !operands.of[of.index()].shared
                && !operands.of[copy.index()].captured
                && !plan.chosen[of.index()].known();
            if (named || done) && ir.value(copy).joined == 0 && !self.is_inner(copy.index()) && steady(webs, copy) {
                plan.acts[at] = Act::Nothing;
                self.copied.push((copy, of));
            }
        }
    }

    /// Values that meet are one variable, unless an expression computes which
    /// of them it is.
    fn joined(&mut self, ir: &Ir<'_>, webs: &mut Webs, plan: &Plan) {
        self.partial.clear();
        for choice in plan.choices.iter().filter(|choice| choice.kind != ChoiceKind::Whole) {
            self.partial.push((choice.output, ir.op(choice.head).block, choice.last));
        }
        self.partial.sort_unstable();
        for at in ir.joins as usize..ir.values.len() {
            let join = ValueId(at as u32);
            let Definition::Join { block, .. } = ir.values[at].definition else { continue };
            if plan.chosen[at].known() {
                continue;
            }
            let from = self.partial.partition_point(|choice| choice.0 < join);
            for (&edge, &input) in ir.entries(block).iter().zip(ir.inputs(join)) {
                let source = ir.edges[edge.index()].source;
                let above = self.partial[from..].partition_point(|&(output, head, _)| (output, head) <= (join, source));
                if above == 0 || self.partial[from + above - 1].2 < source {
                    webs.join(join, input);
                }
            }
        }
    }

    /// No statement can stand inside a choice: what is made there is part of
    /// it, and so is what its first test takes along.
    fn inside(&mut self, ir: &Ir<'_>, operands: &Operands, plan: &Plan) {
        self.part.clear();
        self.part.extend(plan.ends.iter().map(|end| *end == End::Operand));
        for around in &plan.loops {
            if let LoopKind::While { body, .. } = around.kind {
                self.part[around.head.index()..body.index()].fill(true);
            }
        }
        for choice in &plan.choices {
            self.part[ir.op(choice.head).block.index() + 1..=choice.last.index()].fill(true);
        }
        self.inner.clear();
        if plan.choices.is_empty() {
            return;
        }
        self.inner.resize(ir.values.len(), false);
        let mut done = 0;
        for choice in &plan.choices {
            for &read in ir.operands(choice.head) {
                self.inner[read.index()] |=
                    operands.of[read.index()].reader == choice.head && !operands.of[read.index()].forced;
            }
            // The boolean of its comparison is loaded above that.
            let (head, last) = (ir.op(choice.head).block, choice.last);
            if let Definition::Join { block, .. } = ir.value(choice.output).definition {
                for (&edge, &input) in ir.entries(block).iter().zip(ir.inputs(choice.output)) {
                    let source = ir.edges[edge.index()].source;
                    self.inner[input.index()] |= (head..=last).contains(&source) && !operands.of[input.index()].forced;
                }
            }
            let first = ir.block(head).ops.end.max(done);
            done = done.max(ir.block(choice.last).ops.end);
            for op in ir.ops[first as usize..done.max(first) as usize].iter().filter(|op| !op.writes.is_empty()) {
                self.inner[op.writes.range()].fill(true);
            }
        }
    }

    fn is_inner(&self, value: usize) -> bool {
        self.inner.get(value) == Some(&true)
    }

    /// All values of a recorded range.
    fn recorded(&mut self, ir: &Ir<'_>, operands: &Operands, webs: &mut Webs, plan: &Plan) {
        if ir.ranges.is_empty() {
            return;
        }
        self.ranged.clear();
        self.ranged.resize(ir.ranges.len(), ValueId::NONE);
        for (at, value) in ir.values.iter().enumerate().filter(|(_, value)| value.range.known()) {
            // An operand of the initializer is none of them.
            let free = !operands.of[at].forced;
            let apart = match value.definition {
                Definition::Parameter => false,
                Definition::Result(_) => {
                    free && (value.joined == 0 || self.is_inner(at)) || !operands.used(ir, ValueId(at as u32))
                }
                Definition::Join { .. } => free && plan.chosen[at].known() && self.is_inner(at),
            };
            if apart {
                continue;
            }
            let first = &mut self.ranged[value.range.index()];
            if first.known() {
                webs.join(*first, ValueId(at as u32));
            } else {
                *first = ValueId(at as u32);
            }
        }
    }

    /// Native code records the types of all variables but the parameters: what is
    /// stored in the register of one, and is no variable by itself, goes to it.
    fn parameters(&self, ir: &Ir<'_>, operands: &Operands, webs: &mut Webs) {
        for (at, value) in ir.values[..ir.joins as usize].iter().enumerate() {
            let Reading { forced, shared, captured, .. } = operands.of[at];
            let stored = matches!(value.definition, Definition::Result(_)) && forced && (shared || !captured);
            if stored && value.reg.0 < ir.parameters && !value.range.known() && operands.used(ir, ValueId(at as u32)) {
                webs.join(ValueId(value.reg.0.into()), ValueId(at as u32));
            }
        }
    }

    /// One variable for all that a register ever holds, but what closures or
    /// loops have and what stands right before its reader.
    fn registers(&mut self, ir: &Ir<'_>, operands: &mut Operands, webs: &mut Webs, plan: &Plan) {
        // Several results stand at their reader together, or none does.
        for (at, op) in ir.ops.iter().enumerate().filter(|(_, op)| op.writes.len() > 1) {
            let reader = operands.of[op.writes.start as usize].reader;
            if plan.acts[at] == Act::Place && !place::next(ir, plan, OpId(at as u32), reader) {
                operands.of[op.writes.range()].iter_mut().for_each(|of| of.forced = true);
            }
        }
        self.held.clear();
        self.held.resize(256, (ValueId::NONE, 0));
        // By first value: it belongs together with one of those.
        self.counts.clear();
        self.counts.resize(ir.values.len(), 0);
        let of_loop = |value: &Value| matches!(value.definition, Definition::Result(op) if matches!(ir.op(op).form, Form::For { .. }));
        for (at, value) in ir.values.iter().enumerate() {
            if operands.of[at].shared || operands.of[at].captured || of_loop(value) {
                self.counts[webs.root(ValueId(at as u32)).index()] = 1;
            }
        }
        for (at, value) in ir.values.iter().enumerate() {
            let own = self.is_inner(at)
                || !operands.used(ir, ValueId(at as u32)) && !matches!(value.definition, Definition::Parameter)
                || self.counts[webs.root(ValueId(at as u32)).index()] != 0
                || match value.definition {
                    Definition::Parameter => false,
                    Definition::Join { .. } => plan.chosen[at].known() && !operands.of[at].forced,
                    Definition::Result(op) => {
                        matches!(plan.acts[op.index()], Act::Nothing | Act::Statement)
                            || !operands.of[at].forced && self.part[ir.op(op).block.index()]
                            // One of many items, whose registers are used again
                            // before the table is there.
                            || operands.of[at].uses == 1
                                && matches!(plan.acts[operands.of[at].reader.index()], Act::Entry(_))
                            || !operands.of[at].forced
                                && value.joined == 0
                                && place::next(ir, plan, op, operands.of[at].reader)
                    }
                };
            if own {
                continue;
            }
            let held = &mut self.held[usize::from(value.reg.0)].0;
            if held.known() {
                webs.join(*held, ValueId(at as u32));
            }
            *held = ValueId(at as u32);
        }
    }

    fn held(&self, reg: usize) -> (ValueId, u32) {
        if reg < self.top { self.held[reg] } else { (ValueId::NONE, 0) }
    }

    fn put(&mut self, reg: usize, held: (ValueId, u32)) {
        if reg >= self.top {
            self.held[self.top..reg].fill((ValueId::NONE, 0));
            self.top = reg + 1;
        }
        self.held[reg] = held;
    }

    /// Without records: what the registers tell. A register belongs to a
    /// parameter for good, and an update stores into the variable it reads.
    /// Any other value is a store only if the compiler keeps the register of a
    /// variable for all of its scope; the scopes of an inlined function end
    /// without a trace.
    fn evidence(
        &mut self,
        program: &Program<'_>,
        ir: &Ir<'_>,
        style: Style,
        operands: &mut Operands,
        webs: &mut Webs,
        plan: &Plan,
        ranges: &Ranges,
    ) {
        let keeps = match style {
            Style::Tight => true,
            Style::Apart => false,
            _ => program.keeps_registers && !program.proto(ir.proto()).shares_lines,
        };
        let width = usize::from(program.function(ir.proto()).max_stack_size);
        if self.held.len() < width {
            self.held.resize(width, (ValueId::NONE, 0));
        }
        self.top = usize::from(ir.parameters);
        for reg in 0..self.top {
            self.held[reg] = (ValueId(reg as u32), 0);
        }
        refill(&mut self.passing, width, (ValueId::NONE, 0));
        self.named.clear();
        self.named.extend((0..u32::from(ir.parameters)).map(ValueId));
        let mut backwards = false;
        let mut closings = operands.closings.iter().copied().peekable();
        for (at, block) in ir.blocks.iter().enumerate().filter(|(_, block)| block.live) {
            let (range, part) = (ranges.of[at], self.part[at]);
            for join in ir.joins(BlockId(at as u32)) {
                if !plan.chosen[join.index()].known() || operands.of[join.index()].forced {
                    self.hold(ir, operands, webs, ranges, join, range, keeps, None);
                }
            }
            let (first, last) = (block.ops.start as usize, block.ops.end as usize - 1);
            for value in ir.ops[first].writes.start as usize..ir.ops[last].writes.end as usize {
                while let Some(close) = closings.next_if(|close| ir.op(*close).writes.start as usize <= value) {
                    self.close(ir, close, plan.ends[at]);
                }
                let Reading { uses, reader, told, .. } = operands.of[value];
                // Nearly all: an operand of an operation right behind it, in a
                // register no variable is in.
                let reg = usize::from(ir.values[value].reg.0);
                if (told & (CLOSE | EASY) == CLOSE | EASY) & (reg >= usize::from(ir.parameters)) & !keeps
                    && !self.held(reg).0.known()
                    && !(told & STEP != 0 && self.goes_on(ir, operands, plan, self.passing[reg].0, ValueId(value as u32)))
                {
                    self.passing[reg] =
                        if part || self.is_inner(value) { (ValueId::NONE, 0) } else { (ValueId(value as u32), range) };
                    continue;
                }
                let header = told & COUNTS != 0;
                if !operands.used(ir, ValueId(value as u32)) && !header {
                    // What it takes to make it can be noticed.
                    if operands.of[value].forced {
                        self.named.push(ValueId(value as u32));
                    }
                    continue;
                }
                // The register of a parameter is written by `p = ...` alone.
                if reg < usize::from(ir.parameters) {
                    operands.of[value].forced |= reader.known() && !self.is_inner(value) && !part;
                }
                let maker = ir.maker(ValueId(value as u32)).expect("what an operation makes");
                if (keeps || told & (MOVED | STEP) != 0 || self.held(reg).0.known())
                    && self.replaces(program, ir, operands, webs, plan, ranges, maker, range, keeps)
                {
                    operands.of[value].forced = true;
                    // So the one before was a variable.
                    let passing = std::mem::replace(&mut self.passing[reg], (ValueId::NONE, 0));
                    if !self.held(reg).0.known() {
                        operands.of[passing.0.index()].forced = true;
                        self.named.push(passing.0);
                        backwards = true;
                        self.put(reg, passing);
                    }
                }
                let forced = operands.of[value].forced;
                if forced || header {
                    self.named.push(ValueId(value as u32));
                }
                // One that is read once may stand where it is read. Where a variable
                // keeps its register, those above such a one are free.
                if !header && (!forced && uses <= 1 && ir.values[value].joined == 0 || self.is_inner(value)) {
                    if keeps {
                        self.top = self.top.min(reg);
                    } else if reg < self.top {
                        self.held[reg] = (ValueId::NONE, 0);
                    }
                    let statement = !self.is_inner(value) && !part && told & SEVERAL == 0;
                    self.passing[reg] = if statement { (ValueId(value as u32), range) } else { (ValueId::NONE, 0) };
                    continue;
                }
                let computed = (told & SEVERAL == 0).then_some((ir.op(maker), plan));
                // The variables of a `for` are gone behind its body.
                let range = if header { ranges.of[at + 1] } else { range };
                self.hold(ir, operands, webs, ranges, ValueId(value as u32), range, keeps, computed);
            }
            while let Some(close) = closings.next_if(|close| close.index() <= last) {
                self.close(ir, close, plan.ends[at]);
            }
        }
        if backwards {
            self.named.sort_unstable();
            self.named.dedup();
        }
        self.named.extend((ir.joins..ir.values.len() as u32).map(ValueId));
    }

    /// What closures shared ends here, and its register is free, unless the next
    /// word is a way out from below it.
    fn close(&mut self, ir: &Ir<'_>, close: OpId, end: End) {
        let op = ir.op(close);
        let leaves = close.0 + 2 == ir.block(op.block).ops.end && matches!(end, End::Leave { .. } | End::Return);
        if let Effect::Close(Reg(low)) = op.effect
            && !leaves
            && usize::from(low) < self.top
        {
            self.held[usize::from(low)..self.top].fill((ValueId::NONE, 0));
        }
    }

    /// `x = f(x)`: whether a value read once is a store all the same. It lands
    /// in the register of the variable it is made of, where no operand would be.
    /// Where a register goes to the next variable at once, only the copy of a
    /// result says so: a new variable would have it where the call left it.
    fn replaces(
        &self,
        program: &Program<'_>,
        ir: &Ir<'_>,
        operands: &Operands,
        webs: &Webs,
        plan: &Plan,
        ranges: &Ranges,
        id: OpId,
        range: u32,
        keeps: bool,
    ) -> bool {
        let op = ir.op(id);
        let value = op.writes.start as usize;
        let Reading { uses, reader, told, .. } = operands.of[value];
        if op.writes.len() != 1 || uses == 0 || ir.values[value].joined != 0 {
            return false;
        }
        let reg = usize::from(ir.values[value].reg.0);
        // A copy made for a closure is in no register of the function.
        if reg >= self.passing.len() {
            return false;
        }
        let held = self.held(reg);
        // Only a call leaves its result above the variable it is for.
        let copied = (op.code == LOP_MOVE).then(|| ir.operands(id)[0]);
        let call = copied.and_then(|copied| ir.maker(copied)).filter(|&made| {
            ir.op(made).effect == Effect::Call && ir.op(made).writes.len() == 1
        });
        let moved = call.is_some();
        let goes_on = |old: ValueId| told & STEP != 0 && self.goes_on(ir, operands, plan, old, ValueId(value as u32));
        let passing = self.passing[reg];
        let (old, around) = if held.0.known() || !(moved || goes_on(passing.0)) { held } else { passing };
        let goes_on = goes_on(old);
        let is_step = || self.is_step(ir, operands, webs, old, ValueId(value as u32));
        old.known()
            && !self.is_inner(value)
            && !self.part[op.block.index()]
            && ![value, old.index()].iter().any(|&at| operands.of[at].captured && !operands.of[at].shared)
            && ranges.encloses(around, range)
            && (ranges.one_loop(ir, old, around, range) || is_step())
            // `return f(x)`, if that is all the same. The last of several steps
            // stays one like the others.
            && (goes_on && webs.follows(old)
                || uses != 1
                || !(ir.op(reader).code == LOP_RETURN
                    && ir.op(reader).reads.len() == 1
                    && call.is_none_or(|call| place::gives_one(program, ir, call))))
            && (self.reads(ir, operands, webs, plan, op, old, 8)
                // `x = f()`
                || keeps && moved && held.0.known())
    }

    /// `sum = sum + f()`: whether a value may be the next one of what was read
    /// once and is still in its register. A copy is no variable worth a step, and
    /// `count += 1` goes through a register where `count` has none. A constant is
    /// where several steps start: `1200 * scale` says it at once.
    fn goes_on(&self, ir: &Ir<'_>, operands: &Operands, plan: &Plan, old: ValueId, value: ValueId) -> bool {
        let (Some(before), Some(maker)) = (ir.maker(old), ir.maker(value)) else { return false };
        let next = ir.value(value).reader;
        let back = |store: OpId, read: OpId| {
            matches!(plan.acts[store.index()], Act::Compound { read: old } if old == read)
                || (ir.op(store).code, ir.op(read).code) == (LOP_SETGLOBAL, LOP_GETGLOBAL)
        };
        let reg = ir.value(value).reg;
        let starts = match ir.op(before).code {
            LOP_MOVE | LOP_GETUPVAL => false,
            LOP_LOADN | LOP_LOADK => made_of(ir, operands, value).any(|made| ir.value(made).reg == reg),
            _ => true,
        };
        starts && (before..=maker).contains(&ir.value(old).reader) && !(next.known() && back(next, before))
    }

    /// `x += a` above `x = x * b % c`: whether what is made of a value in the
    /// register of a variable is the next value of that.
    fn is_step(&self, ir: &Ir<'_>, operands: &Operands, webs: &Webs, old: ValueId, value: ValueId) -> bool {
        webs.one(value, old) || made_of(ir, operands, value).any(|made| webs.one(made, old))
    }

    /// Put a value into its register, and join it with the variable there if
    /// it is the next value of that.
    fn hold(
        &mut self,
        ir: &Ir<'_>,
        operands: &Operands,
        webs: &mut Webs,
        ranges: &Ranges,
        value: ValueId,
        range: u32,
        keeps: bool,
        computed: Option<(&Op, &Plan)>,
    ) {
        let reg = ir.value(value).reg;
        let (old, around) = match reg.0 < ir.parameters {
            true => (ValueId(u32::from(reg.0)), 0),
            false => self.held(usize::from(reg.0)),
        };
        // A closure takes a value only of a variable with no other.
        let taken = |value: ValueId| operands.of[value.index()].captured && !operands.of[value.index()].shared;
        // What a loop reads again on its next turn is not stored there.
        let updates = |(op, plan): (&Op, &Plan)| {
            ranges.one_loop(ir, old, around, range) && self.reads(ir, operands, webs, plan, op, old, 8)
        };
        // A call put back can take a value its copy had taken before this one.
        let over = |old: ValueId| {
            let last = operands.of[old.index()].reader;
            let called = last.known() && matches!(ir.op(last).form, Form::Restored(_));
            !called || !ir.maker(value).is_some_and(|maker| last > maker)
        };
        let stored = old.known()
            && over(old)
            && ranges.encloses(around, range)
            && (reg.0 < ir.parameters || !taken(old) && !taken(value) && (keeps || computed.is_some_and(updates)));
        if stored {
            webs.join(old, value);
        }
        // What a loop leaves in a variable belongs to all of it.
        let one = stored || old.known() && ranges.encloses(around, range) && webs.one(old, value);
        self.put(usize::from(reg.0), (value, if one { around } else { range }));
    }

    /// Whether the expression an operation computes reads a value. What stands
    /// in a register of its own is a variable, and not part of it. So is what
    /// stands on a line above or, where there are lines, on none that is known.
    fn reads(
        &self,
        ir: &Ir<'_>,
        operands: &Operands,
        webs: &Webs,
        plan: &Plan,
        op: &Op,
        wanted: ValueId,
        depth: u32,
    ) -> bool {
        let line = ir.lines.get(op.pc.index()).copied().unwrap_or(0);
        ir.reads[op.reads.range()].iter().any(|&read| {
            webs.one(read, wanted)
                || depth != 0
                    && ir.maker(read).is_some_and(|maker| {
                        matches!(plan.acts[maker.index()], Act::Place | Act::Forward)
                            && (line == 0 || ir.line(maker) >= line)
                            && place::evidence(ir, read, operands.of[read.index()].reader) == place::Frame::Operand
                            && self.reads(ir, operands, webs, plan, ir.op(maker), wanted, depth - 1)
                    })
        })
    }

    /// Give a number to each variable and tell every value its own.
    fn number(&mut self, ir: &Ir<'_>, operands: &Operands, webs: &mut Webs, plan: &mut Plan) {
        refill(&mut plan.variable, ir.values.len(), VarId::NONE);
        // What nobody can notice and nobody reads is not stored.
        let silent = |plan: &Plan, value: &Value| {
            matches!(value.definition, Definition::Result(op)
                if plan.acts[op.index()] == Act::Nothing && !matches!(ir.op(op).form, Form::For { .. }))
        };
        let joined = webs.any();
        if joined || self.named.is_empty() {
            self.named.clear();
            self.named.extend((0..ir.values.len() as u32).map(ValueId));
        }
        if joined {
            self.counts.clear();
            self.counts.resize(ir.values.len(), 0);
            self.names.clear();
            self.names.resize(ir.values.len(), VarId::NONE);
            for (at, value) in ir.values.iter().enumerate() {
                if !silent(plan, value) {
                    self.counts[webs.root(ValueId(at as u32)).index()] += 1;
                }
            }
        }
        for &id in &self.named {
            let (at, value) = (id.index(), ir.value(id));
            if silent(plan, value) {
                continue;
            }
            let (own, home) = match value.definition {
                Definition::Parameter => (true, Home::Parameter),
                Definition::Result(op) => match ir.op(op).form {
                    Form::For { .. } => (true, Home::Loop(op)),
                    // Of several results those that nothing reads have none.
                    _ => (
                        operands.of[at].forced
                            && plan.acts[op.index()] != Act::Statement
                            && (ir.op(op).writes.len() == 1 || operands.used(ir, id)),
                        Home::At(op),
                    ),
                },
                Definition::Join { .. } => (!plan.chosen[at].known() || operands.of[at].forced, Home::At(OpId::NONE)),
            };
            let new = VarId(plan.vars.len() as u32);
            let var = if joined {
                let root = webs.root(id).index();
                if !own && self.counts[root] < 2 {
                    continue;
                }
                if !self.names[root].known() {
                    self.names[root] = new;
                }
                self.names[root]
            } else if own {
                new
            } else {
                continue;
            };
            if var == new {
                plan.vars.push(Var { home, reg: value.reg, range: RangeId::NONE, shared: false, invented: false });
            }
            plan.variable[at] = var;
            let about = &mut plan.vars[var.index()];
            about.shared |= operands.of[at].shared;
            if !about.range.known() {
                about.range = value.range;
            }
            if let Definition::Result(op) = value.definition
                && matches!(plan.acts[op.index()], Act::Place | Act::Forward | Act::Statement)
            {
                plan.acts[op.index()] = Act::Store;
            }
        }
    }

    /// Where the variables that take several values are stored.
    fn stores(&mut self, ir: &Ir<'_>, plan: &Plan, joined: bool) {
        self.joint.clear();
        if !plan.multiples.is_empty() {
            self.joint.resize(ir.ops.len(), OpId::NONE);
            for assignment in &plan.multiples {
                let stores = &plan.stores[assignment.stores.range()];
                let last = stores.iter().copied().max().expect("two stores or more");
                stores.iter().for_each(|store| self.joint[store.index()] = last);
            }
        }
        self.counts.clear();
        self.stores.clear();
        // Then each has one value, and one store.
        if !joined && plan.choices.is_empty() {
            return;
        }
        let joint = std::mem::take(&mut self.joint);
        self.counts.resize(plan.vars.len(), 0);
        let mut store = |var: VarId, op: OpId| {
            if var.known() {
                self.counts[var.index()] += 1;
                self.stores.push((var, op));
            }
        };
        for reg in 0..ir.parameters {
            store(plan.variable[usize::from(reg)], OpId(0));
        }
        for (value, &var) in ir.values[..ir.joins as usize].iter().zip(&plan.variable) {
            if let Definition::Result(op) = value.definition
                && var.known()
            {
                store(var, stands(plan, &joint, op));
            }
        }
        for choice in &plan.choices {
            store(plan.variable[choice.output.index()], choice.head);
        }
        let Self { counts, stores, .. } = self;
        stores.retain(|&(var, _)| counts[var.index()] > 1);
        stores.sort_unstable();
        self.joint = joint;
    }

    /// Whether some copy only says that its variable has the value already.
    pub(super) fn copies_directly(&self) -> bool {
        !self.direct.is_empty()
    }

    pub(super) fn takes_several(&self, var: VarId) -> bool {
        self.counts.get(var.index()).is_some_and(|&count| count > 1)
    }

    /// The first store into a variable behind an operation.
    pub(super) fn next_store(&self, var: VarId, after: OpId) -> OpId {
        if !self.takes_several(var) {
            return OpId::NONE;
        }
        let at = self.stores.partition_point(|&store| store <= (var, after));
        self.stores.get(at).filter(|store| store.0 == var).map_or(OpId::NONE, |store| store.1)
    }

    /// The range a variable is declared in.
    pub(super) fn range(&self, var: usize) -> u32 {
        self.common[var]
    }

    /// Declare each variable with its first store, if that stands above and
    /// around all others and all reads; else above the statement that holds
    /// them all.
    pub(super) fn declare(&mut self, ir: &Ir<'_>, ranges: &Ranges, cells: &cells::Cells, plan: &mut Plan) {
        self.first.clear();
        self.first.extend(plan.vars.iter().map(|var| match var.home {
            Home::At(op) if op.known() => stands(plan, &self.joint, op),
            _ => OpId::NONE,
        }));
        let several = self.stores.iter().copied();
        let choices = plan.choices.iter().map(|choice| (plan.variable[choice.output.index()], choice.head));
        for (var, op) in several.chain(choices.filter(|(var, _)| var.known())) {
            let first = &mut self.first[var.index()];
            *first = op.min(*first);
        }
        let one = ranges.ranges.len() == 1;
        refill(&mut self.common, plan.vars.len(), 0);
        if !one {
            self.reach(ir, ranges, cells, plan);
        }
        for (at, var) in plan.vars.iter_mut().enumerate() {
            if matches!(var.home, Home::Parameter | Home::Loop(_)) {
                continue;
            }
            let (common, first) = (self.common[at], self.first[at]);
            let range = if one { 0 } else { ranges.of[ir.op(first).block.index()] };
            var.home = if range == common {
                Home::At(first)
            } else {
                Home::Before(ranges.below(ir, &plan.tails, common, range))
            };
        }
        declare_together(ir, plan);
        for at in 0..plan.vars.len() {
            if let Home::Before(below) = plan.vars[at].home {
                plan.vars[at].home = Home::Before(in_order(ir, plan, plan.vars[at].reg, below));
            }
        }
    }

    /// Find declarations on one line, of registers in a row, that were one
    /// statement. When a variable that closures share is stored matters.
    pub(super) fn together(&mut self, program: &Program<'_>, ir: &Ir<'_>, plan: &mut Plan) {
        self.declared.clear();
        if ir.lines.is_empty() {
            return;
        }
        self.declared.extend(plan.vars.iter().enumerate().filter_map(|(at, var)| match var.home {
            Home::At(op) if op.known() && !var.shared => Some((op, VarId(at as u32))),
            _ => None,
        }));
        self.declared.sort_unstable();
        let place = |plan: &Plan, (op, var): (OpId, VarId)| (ir.op(op).block, ir.line(op), plan.vars[var.index()].reg.0);
        let mut start = 0;
        for end in 1..=self.declared.len() {
            let goes_on = self.declared.get(end).is_some_and(|&next| {
                let ((block, line, reg), next) = (place(plan, self.declared[end - 1]), place(plan, next));
                line != 0 && (block, line, reg.wrapping_add(1)) == next
            });
            if !goes_on {
                if end - start > 1 {
                    assign::together(program, ir, plan, &self.declared[start..end]);
                }
                start = end;
            }
        }
    }

    /// Find the innermost range around all that has to do with each variable.
    fn reach(&mut self, ir: &Ir<'_>, ranges: &Ranges, cells: &cells::Cells, plan: &Plan) {
        let of = |op: OpId| ranges.of[ir.op(op).block.index()];
        for (common, &first) in self.common.iter_mut().zip(&self.first) {
            if first.known() {
                *common = of(first);
            }
        }
        let common = &mut self.common;
        let mut touch = |var: VarId, range: u32| {
            if let Some(common) = common.get_mut(var.index())
                && *common != range
            {
                *common = ranges.common(*common, range);
            }
        };
        self.stores.iter().for_each(|&(var, op)| touch(var, of(op)));
        for choice in &plan.choices {
            touch(plan.variable[choice.output.index()], of(choice.head));
        }
        // What comes round a loop has to be there before it.
        for (at, value) in ir.values.iter().enumerate().skip(ir.joins as usize) {
            if let Definition::Join { block, .. } = value.definition
                && !plan.chosen[at].known()
            {
                touch(plan.variable[at], ranges.entering(plan, block));
            }
        }
        for &(value, head) in &cells.kept {
            touch(plan.variable[value.index()], ranges.entering(plan, head));
        }
        // Most reads are of no variable, or of one all of the function has. Both
        // are asked at once: what has no variable is one more of those.
        let none = common.len();
        common.push(0);
        for (block, &range) in ir.blocks.iter().zip(&ranges.of) {
            let reads = ir.ops[block.ops.start as usize].reads.start..ir.ops[block.ops.end as usize - 1].reads.end;
            for read in &plan.reads[reads.start as usize..reads.end as usize] {
                let common = &mut common[plan.variable[read.index()].index().min(none)];
                if (*common != 0) & (*common != range) {
                    *common = ranges.common(*common, range);
                }
            }
        }
        common.truncate(none);
    }
}

/// The operation a statement stands at that has the result of another.
fn stands(plan: &Plan, joint: &[OpId], op: OpId) -> OpId {
    match (plan.acts[op.index()], joint.get(op.index())) {
        (Act::Literal(id), _) => plan.literals[id.index()].last,
        (_, Some(&last)) if last.known() => last,
        _ => op,
    }
}

/// A variable that is declared alone stands above the declarations right before
/// its statement that have registers above its own, as it does in the source.
/// Not above a function or a table, which are long.
fn in_order(ir: &Ir<'_>, plan: &Plan, reg: Reg, below: OpId) -> OpId {
    let Some(op) = ir.ops.get(below.index()) else { return below };
    let mut first = below;
    for id in (ir.block(op.block).ops.start..below.0).rev().map(OpId) {
        match plan.acts[id.index()] {
            Act::Nothing | Act::Place | Act::Forward => {}
            Act::Store if !ir.op(id).closure.known() => {
                let declared = plan.var(ValueId(ir.op(id).writes.start));
                if !declared.is_some_and(|var| var.home == Home::At(id) && var.reg > reg) {
                    break;
                }
                first = id;
            }
            _ => break,
        }
    }
    first
}

/// What the last reader of a value makes of it, what the last one of that makes,
/// and so on.
fn made_of<'x>(ir: &'x Ir<'_>, operands: &'x Operands, value: ValueId) -> impl Iterator<Item = ValueId> + 'x {
    let next = |value: &ValueId| {
        let reader = operands.of[value.index()].reader;
        (reader.known() && ir.op(reader).writes.len() == 1).then(|| ValueId(ir.op(reader).writes.start))
    };
    std::iter::successors(next(&value), next).take(31)
}

/// A `local` takes all targets of an assignment or none.
fn declare_together(ir: &Ir<'_>, plan: &mut Plan) {
    for assignment in &plan.multiples {
        let stores = &plan.stores[assignment.stores.range()];
        let last = stores.iter().copied().max().expect("two stores or more");
        let var = |plan: &Plan, store: OpId| {
            let made = ir.op(store).writes;
            (!made.is_empty()).then(|| plan.variable[made.start as usize])
        };
        let here = |plan: &Plan, store: &OpId| {
            var(plan, *store).is_some_and(|var| plan.vars[var.index()].home == Home::At(last))
        };
        if stores.iter().all(|store| here(plan, store)) {
            continue;
        }
        for at in assignment.stores.range() {
            let store = plan.stores[at];
            if here(plan, &store)
                && let Some(var) = var(plan, store)
            {
                plan.vars[var.index()].home = Home::Before(last);
            }
        }
    }
}

impl Ranges {
    /// Whether one range is the other or has it inside.
    pub(super) fn encloses(&self, outer: u32, inner: u32) -> bool {
        let (outer, inner) = (&self.ranges[outer as usize], &self.ranges[inner as usize]);
        outer.first <= inner.first && inner.end <= outer.end && outer.depth <= inner.depth
    }

    /// Whether a store in `range` stands in the loop where the variable of `old`
    /// is declared, or where it got this value.
    fn one_loop(&self, ir: &Ir<'_>, old: ValueId, around: u32, range: u32) -> bool {
        let block = match ir.value(old).definition {
            Definition::Join { block, .. } => block,
            Definition::Result(op) => ir.op(op).block,
            Definition::Parameter => return self.around(range).is_none(),
        };
        let wanted = self.around(range);
        self.around(around) == wanted || self.around(self.of[block.index()]) == wanted
    }

    /// The innermost loop around a range.
    fn around(&self, mut range: u32) -> Option<u32> {
        loop {
            let at = &self.ranges[range as usize];
            if at.around.is_some() || at.depth == 0 {
                return at.around;
            }
            range = at.parent;
        }
    }

    fn common(&self, mut a: u32, b: u32) -> u32 {
        while !self.encloses(a, b) {
            a = self.ranges[a as usize].parent;
        }
        a
    }

    /// The range a block is entered from: of the first block of a loop, the one
    /// around the loop.
    fn entering(&self, plan: &Plan, block: BlockId) -> u32 {
        let mut range = self.of[block.index()];
        while let Some(around) = self.ranges[range as usize].around
            && plan.loops[around as usize].head == block
        {
            range = self.ranges[range as usize].parent;
        }
        range
    }

    /// Above the statement of the outer range that has the inner one inside.
    fn below(&self, ir: &Ir<'_>, tails: &[Tail], outer: u32, mut inner: u32) -> OpId {
        let start = |block: BlockId| OpId(ir.block(block).ops.start);
        loop {
            while self.ranges[inner as usize].parent != outer {
                inner = self.ranges[inner as usize].parent;
            }
            let range = &self.ranges[inner as usize];
            // What a jump skips begins with its first statement, so above it is
            // above what jumps, and that can be skipped by another one.
            let skipped = tails.iter().find(|tail| range.opener == start(range.first) && tail.tail == range.first);
            let Some(tail) = skipped else { return range.opener };
            inner = self.of[tail.body.index()];
            if inner == outer || !self.encloses(outer, inner) {
                return start(tail.body);
            }
        }
    }
}
