//! A checked [`Plan`] as statements and expressions. All that is decided here
//! is how they are written: [`shape`] says which form an `if`, a loop and a
//! block take, [`select`] how conditions and chosen values read.
//!
//! The operations are walked once, in order. A value that stands where it is
//! read is built at its operation and waits for its reader, so every expression
//! stands behind its operands and nothing here recurses. The statements of the
//! blocks that are still open wait on one stack; a block that ends takes its
//! own off the top of it.

mod anew;
mod call;
mod closure;
mod exports;
mod folded;
mod grown;
mod hints;
mod lines;
mod lost;
mod select;
mod shape;
mod store;
mod table;
mod types;
mod value;

use super::{decide::*, program::Program, ssa::*, tree::*};
use crate::{deserializer::constant::Constant, op_code::OpCode::*};

/// A statement of a block that is still open.
#[derive(Clone, Copy, Debug)]
pub(super) struct Draft {
    pub stmt: Stmt,
    /// What the tree says of it, if it is known by now.
    pub row: Row,
    /// All the lines of it and of what is inside, no `end` counted.
    pub span: Lines,
    /// How many statements it is, nested ones included.
    pub size: u32,
    /// Control never goes on behind it.
    pub leaves: bool,
}

/// What a block is the body of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Around {
    Function,
    /// `for`, `while`: a jump to the end of it is a `continue`.
    Loop,
    Repeat,
    /// An arm or a `do`: what is around it is still open.
    Arm,
}

/// What is known of a statement of a closed block beside the tree.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Closed {
    pub span: Lines,
    pub size: u32,
    pub leaves: bool,
}

/// A statement whose inside is being written.
#[derive(Clone, Copy, Debug)]
enum Open {
    /// `start`: its first draft; `other`: the first of its `else`, once that
    /// is reached.
    If { test: NodeId, head: OpId, arm: BlockId, split: BlockId, after: BlockId, start: usize, other: Option<usize> },
    Loop { kind: LoopKind, head: BlockId, latch: BlockId, start: usize },
    /// The loop variables are those the header writes.
    For { header: OpId, latch: BlockId, start: usize, values: List },
    Choice { id: ChoiceId, last: BlockId },
    /// A statement that stands behind the last block of its test, and the first
    /// jump of that. `choice`: the value tested is kept as well.
    Test { end: End, head: OpId, last: BlockId, choice: ChoiceId },
    Scope { last: OpId, start: usize },
    /// Between the exits and the place they go to.
    Tail { id: TailId, body: Option<usize> },
}

/// Storage that goes from function to function.
#[derive(Default)]
pub(in crate::engine) struct Workspace {
    pub(super) drafts: Vec<Draft>,
    /// Beside [`Tree::stmts`].
    pub(super) closed: Vec<Closed>,
    pub(super) shape: shape::Scratch,
    open: Vec<Open>,
    /// By value: the expression that waits for its reader.
    built: Vec<Id>,
    packs: Vec<Id>,
    /// By variable, in a function that has powers: the number it always is, or
    /// NaN.
    numbers: Vec<f64>,
    /// `local x` alone, by the operation of the statement below; above a loop
    /// without a header by its step.
    before: Vec<(OpId, VarId)>,
    before_loops: Vec<(OpId, VarId)>,
    /// The trees of the choices whose value is tested as well, and the values.
    kept: Vec<(NodeId, ValueId)>,
    /// The same choices by their first test.
    kept_heads: Vec<(OpId, ChoiceId)>,
    /// Arguments of what is being built, the innermost last.
    list: Vec<Id>,
    /// The lines the operands of what is being built start on.
    starts: Vec<u32>,
    /// The table made last if it is written as `{}`, and its room for a list.
    bare: Option<(Id, u32)>,
    // ---- of the whole tree
    hints: hints::Hints,
    folded: folded::Folded,
    /// Beside [`Tree::locals`], up to the last one that has any: the one
    /// function it ever holds.
    holds: Vec<FnId>,
    /// Beside [`Tree::functions`]: the variable that holds it.
    holder: Vec<Local>,
    /// Tables whose functions calls put back name: the function that makes it,
    /// the word there, and the variable.
    tables: Vec<(FnId, Pc, Local)>,
    lost: lost::Lost,
    /// Functions that stand at one more place each.
    again: Vec<FnId>,
}

/// How long the arrays of a tree are.
struct Mark([usize; 13]);

impl Mark {
    fn of(tree: &Tree) -> Self {
        Self([
            tree.exprs.len(), tree.args.len(), tree.items.len(), tree.parts.len(), tree.arms.len(), tree.stmts.len(),
            tree.bindings.len(), tree.locals.len(), tree.functions.len(), tree.vectors.len(), tree.texts.len(),
            tree.classes.len(), tree.members.len(),
        ])
    }

    fn exprs(&self) -> usize {
        self.0[0]
    }

    /// Takes everything out again that was written since.
    fn restore(&self, tree: &mut Tree, work: &mut Workspace) {
        let [exprs, args, items, parts, arms, stmts, bindings, locals, functions, vectors, texts, classes, members] = self.0;
        tree.exprs.truncate(exprs);
        tree.expr_lines.truncate(exprs);
        tree.args.truncate(args);
        tree.items.truncate(items);
        tree.parts.truncate(parts);
        tree.arms.truncate(arms);
        tree.stmts.truncate(stmts);
        tree.stmt_lines.truncate(stmts);
        tree.bindings.truncate(bindings);
        tree.locals.truncate(locals);
        tree.functions.truncate(functions);
        tree.vectors.truncate(vectors);
        tree.texts.truncate(texts);
        tree.classes.truncate(classes);
        tree.members.truncate(members);
        tree.restored.truncate(tree.restored.partition_point(|&(call, _)| (call.0 as usize) < exprs));
        work.closed.truncate(stmts);
        work.holds.truncate(locals);
        work.holder.truncate(functions);
        work.again.retain(|function| function.index() < functions);
        work.tables.retain(|table| (table.2.0 as usize) < locals);
        work.hints.forget(Local(locals as u32));
    }
}

/// How many values each variable takes and how many operations read it, once
/// somebody asks.
#[derive(Default)]
pub(super) struct Counts {
    known: bool,
    all: Vec<(u32, u32)>,
}

impl Counts {
    fn of(&mut self, ir: &Ir, plan: &Plan, var: VarId) -> (u32, u32) {
        if !std::mem::replace(&mut self.known, true) {
            self.all.clear();
            // The last place takes those without a variable.
            let none = plan.vars.len();
            self.all.resize(none + 1, (0, 0));
            for (variable, value) in plan.variable.iter().zip(&ir.values) {
                let (stores, reads) = &mut self.all[variable.index().min(none)];
                *stores += 1;
                *reads += value.reads;
            }
        }
        self.all[var.index()]
    }
}

const NO_FUNCTION: FnId = FnId(u32::MAX);
/// In the place of the function a variable holds: a class.
const CLASS: FnId = FnId(u32::MAX - 2);
/// A function of a library that gives one result.
const GIVES_ONE: FnId = FnId(u32::MAX - 3);
const NO_LOCAL: Local = Local(u32::MAX);

impl Workspace {
    /// Begins the tree of a chunk with the function that is the script.
    pub fn begin(&mut self, program: &Program, no_nan: bool, tree: &mut Tree) {
        self.shape.no_nan = no_nan;
        self.closed.clear();
        self.holds.clear();
        self.holder.clear();
        self.tables.clear();
        self.hints.clear();
        self.folded.begin(program);
        self.lost.clear(program.protos.len());
        self.again.clear();
        closure::declare(program, tree, self, program.main(), FnId(0), Pc(0), List::EMPTY);
        tree.native = closure::is_native(program);
        tree.first_classes = program.chunk.first_classes;
        tree.begin(program.distinct_lines != 0);
    }

    /// Ends the tree when all its functions are written.
    pub fn finish(&mut self, program: &Program, tree: &mut Tree) {
        self.hints.finish(tree, &program.chunk.string_table);
        if !program.guarded.is_empty() {
            call::finish(tree);
        }
        exports::find(program, tree);
        anew::once(tree, &mut self.again);
        anew::keep(program, tree, self.folded.top, &self.holds);
        self.finish_lost(tree, program.chunk.string_table.len());
    }
}

pub(super) struct Builder<'x, 'a> {
    pub program: &'a Program<'a>,
    pub ir: &'x Ir<'a>,
    pub plan: &'x Plan,
    pub tree: &'x mut Tree,
    pub work: &'x mut Workspace,
    pub function: FnId,
    /// The first variable of the function in the tree. The others follow in the
    /// order of the plan.
    first: Local,
    /// Whether closures share any.
    shares: bool,
    /// The word the statement being read begins at, and the lines of it so far.
    since: u32,
    more: Lines,
    /// How far the walk is, and the lines of that operation.
    op: OpId,
    here: Lines,
    next_before: usize,
    next_scope: usize,
    /// The next operation that one of these two or the end of the innermost
    /// scope waits for.
    next_start: u32,
    next_close: u32,
    next_loop: usize,
    next_tail: usize,
    /// Classes that no statement has taken yet.
    classes: u32,
    /// See [`Ir::free_after`].
    next_free: usize,
    fault: Option<Fault>,
}

/// Writes a function that [`closure::declare`] or [`Workspace::begin`] put into
/// the tree. The functions it makes stand behind all others then, in order.
/// Nothing is left of one that cannot be written.
pub(in crate::engine) fn function<'a>(
    program: &'a Program<'a>,
    ir: &Ir<'a>,
    plan: &Plan,
    function: FnId,
    tree: &mut Tree,
    work: &mut Workspace,
) -> Result<(), Fault> {
    let mark = Mark::of(tree);
    let mut builder = Builder {
        program,
        ir,
        plan,
        tree,
        work,
        function,
        first: Local(0),
        shares: plan.vars.iter().any(|var| var.shared),
        since: 0,
        more: Lines::default(),
        op: OpId(0),
        here: Lines::default(),
        next_before: 0,
        next_scope: 0,
        next_start: 0,
        next_close: u32::MAX,
        next_loop: 0,
        next_tail: 0,
        classes: 0,
        next_free: 0,
        fault: None,
    };
    builder.start();
    for block in 0..ir.blocks.len() as u32 {
        builder.block(BlockId(block));
    }
    builder.enter(BlockId(ir.blocks.len() as u32));
    let body = builder.close_block(0, Around::Function);
    if builder.classes != 0 {
        builder.fail(OpId(0), "a class where no source has one");
    }
    if let Some(fault) = builder.fault {
        mark.restore(tree, work);
        return Err(fault);
    }
    if function == FnId(0) {
        work.folded.script(tree);
    }
    tree.functions[function.index()].body = body;
    let calls = tree.restored.partition_point(|&(call, _)| (call.0 as usize) < mark.exprs());
    for &(_, called) in &tree.restored[calls..] {
        if let Some(helper) = tree.functions.get_mut(called.index()) {
            helper.restored += 1;
        }
    }
    Ok(())
}

impl Builder<'_, '_> {
    fn start(&mut self) {
        let (program, ir, plan) = (self.program, self.ir, self.plan);
        let work = &mut *self.work;
        work.drafts.clear();
        work.open.clear();
        work.list.clear();
        work.bare = None;
        work.built.clear();
        work.built.resize(ir.values.len(), NONE);
        work.packs.clear();
        work.packs.resize(ir.packs.len(), NONE);
        work.shape.counts.known = false;
        work.shape.first = self.tree.exprs.len();
        work.numbers.clear();
        if program.proto(ir.proto()).ops.has(LOP_POWK) {
            work.numbers.resize(plan.vars.len(), f64::NAN);
        }
        work.folded.start(program, ir, self.tree, self.function);
        work.before.clear();
        work.before_loops.clear();
        let parameters = self.tree.bindings.len() as u32;
        self.first = Local(self.tree.locals.len() as u32);
        for (at, var) in plan.vars.iter().enumerate() {
            self.tree.locals.push(Variable {
                debug: ir.ranges.get(var.range.index()).map_or(0, |range| range.name),
                parameter: var.home == Home::Parameter,
                loops: matches!(var.home, Home::Loop(_)),
                captured: var.shared,
                invented: var.invented,
                register: if var.invented { u8::MAX } else { var.reg.0 },
                ..Variable::default()
            });
            if let Home::Before(op) = var.home {
                let steps = ir.op(op).form == Form::Step;
                if steps { &mut work.before_loops } else { &mut work.before }.push((op, VarId(at as u32)));
            }
        }
        if program.chunk.first_classes && program.proto(ir.proto()).ops.has(LOP_NEWCLASS) {
            for op in ir.ops.iter().filter(|op| op.code == LOP_NEWCLASS && !op.writes.is_empty()) {
                let var = plan.variable[op.writes.start as usize];
                if let Some(Constant::ClassShape(shape)) = ir.constants.get(ir.code[op.pc.index()].aux as usize)
                    && var.known()
                    && let Some(&Constant::String(name)) = ir.constants.get(shape.name)
                {
                    self.tree.locals[self.first.index() + var.index()].class = name as u32;
                }
            }
        }
        for (&Named { pc, .. }, made) in ir.named() {
            let made = ir.op(made);
            if !made.closure.known()
                && let Some(var) = plan.variable.get(made.writes.start as usize).filter(|var| var.known())
            {
                work.tables.push((self.function, pc, Local(self.first.0 + var.0)));
            }
        }
        work.kept.clear();
        work.kept_heads.clear();
        for (at, choice) in plan.choices.iter().enumerate().filter(|(_, choice)| choice.kind == ChoiceKind::Kept) {
            work.kept.push((choice.tree, choice.output));
            work.kept_heads.push((choice.head, ChoiceId(at as u32)));
        }
        work.kept.sort_unstable();
        work.kept_heads.sort_unstable();
        // Those at one place have the order of their registers, as in the source.
        let order = |&(op, var): &(OpId, VarId)| (op, plan.vars[var.index()].reg, var);
        work.before.sort_unstable_by_key(order);
        work.before_loops.sort_unstable_by_key(order);
        // Every parameter has a place in the list, read or not.
        for reg in 0..ir.parameters {
            let local = match plan.variable.get(usize::from(reg)) {
                Some(&var) if var.known() => Local(self.first.0 + var.0),
                _ => {
                    self.tree.locals.push(Variable { parameter: true, register: reg, ..Variable::default() });
                    Local(self.tree.locals.len() as u32 - 1)
                }
            };
            self.tree.bindings.push(local);
        }
        let parameters = List { start: parameters, len: u32::from(ir.parameters) };
        if self.function != FnId(0) {
            self.tree.functions[self.function.index()].parameters = parameters;
        } else if ir.parameters != 0 {
            // A script has no list to name them in.
            let all = self.tree.leaf(Expr::VarArg);
            let values = self.list(&[all]);
            let stmt = Stmt::Declare { names: parameters, values };
            let row = self.tree.row(stmt, Lines::default());
            self.work.drafts.push(Draft { stmt, row, span: Lines::default(), size: 1, leaves: false });
        }
        self.hint();
    }

    /// Native code records the types of variables in place of their names.
    fn hint(&mut self) {
        if !self.program.proto(self.ir.proto()).typed {
            return;
        }
        self.annotate();
        let types = self.program.function(self.ir.proto()).type_info.as_ref();
        let first = self.program.chunk.string_table.len();
        for typed in types.iter().flat_map(|types| &types.local_types).filter(|typed| typed.end_pc > typed.start_pc) {
            let name = super::names::type_hint(typed.type_tag, &self.program.chunk.userdata_type_names);
            let Some(name) = name else { continue };
            // It begins at its initializer, or right behind it.
            let made = |pc: usize| {
                let op = self.ir.ops.get(self.ir.op_at(Pc(pc as u32)).index())?;
                op.writes.range().find(|&value| self.ir.values[value].reg.0 == typed.register)
            };
            let Some(at) = typed.start_pc.checked_sub(1).and_then(made).or_else(|| made(typed.start_pc)) else { continue };
            let var = self.plan.variable[at];
            if var.known() {
                let text = (first + self.tree.texts.len()) as u32 + 1;
                let local = self.local_of(var);
                let local = &mut self.tree.locals[local.index()];
                if local.debug == 0 && local.hint == 0 && !local.parameter {
                    local.hint = text;
                    self.tree.texts.push(&name);
                }
            }
        }
    }

    // ---- control

    fn block(&mut self, id: BlockId) {
        self.enter(id);
        let block = *self.ir.block(id);
        if !block.live {
            return;
        }
        for at in block.ops.start..block.ops.end {
            let op = OpId(at);
            self.here = match self.ir.free_after(op, &mut self.next_free) {
                Some((first, last)) => Lines { first, last },
                None => self.lines_as_recorded(op),
            };
            self.op = op;
            self.more.include(self.here);
            if at >= self.next_start {
                self.begin_statement(op);
            }
            self.act(op);
            // What the last operation does to control is said below, in its scope.
            if at == self.next_close && at + 1 != block.ops.end {
                self.close_scopes(at + 1);
            }
        }
        self.end(id, self.op);
        self.close_scopes(block.ops.end);
    }

    /// The scopes and lone declarations that stand above the statement at `op`.
    fn begin_statement(&mut self, op: OpId) {
        while let Some(scope) = self.plan.scopes.get(self.next_scope).filter(|scope| scope.first <= op) {
            self.work.open.push(Open::Scope { last: scope.last, start: self.work.drafts.len() });
            self.next_scope += 1;
            self.next_close = scope.last.0;
        }
        while let Some(&(_, var)) = self.work.before.get(self.next_before).filter(|before| before.0 <= op) {
            self.next_before += 1;
            self.declare_alone(self.local_of(var));
        }
        let scope = self.plan.scopes.get(self.next_scope).map_or(u32::MAX, |scope| scope.first.0);
        self.next_start = self.work.before.get(self.next_before).map_or(scope, |before| scope.min(before.0.0));
    }

    /// A new statement begins at a word.
    pub(super) fn begins(&mut self, word: Pc) {
        self.since = word.0;
        self.more = Lines::default();
    }

    pub(super) fn declare_alone(&mut self, local: Local) {
        if self.tree.locals[local.index()].class != 0 && self.tree.first_classes {
            // The class declares it, for the code above as well.
            return;
        }
        let names = self.names(&[local]);
        // It is on no line of its own that anything tells.
        self.work.drafts.push(Draft {
            stmt: Stmt::Declare { names, values: List::EMPTY },
            row: Row { sort: Sort::Bare, ..Row::default() },
            span: Lines::default(),
            size: 1,
            leaves: false,
        });
    }

    /// Those that end above an operation.
    fn close_scopes(&mut self, behind: u32) {
        while let Some(&Open::Scope { last, start }) = self.work.open.last()
            && last.0 < behind
        {
            self.work.open.pop();
            let span = self.span_from(start);
            let size = self.size_from(start) + 1;
            let leaves = self.work.drafts.last().is_some_and(|last| last.leaves);
            let body = self.close_block(start, Around::Arm);
            if !body.is_empty() {
                self.work.drafts.push(Draft { stmt: Stmt::Do(body), row: Row::later(Lines::default()), span, size, leaves });
            }
            let around = self.work.open.iter().rev().find_map(|open| if let Open::Scope { last, .. } = open { Some(last.0) } else { None });
            self.next_close = around.unwrap_or(u32::MAX);
        }
    }

    pub(super) fn span_from(&self, start: usize) -> Lines {
        let mut span = Lines::default();
        self.work.drafts[start..].iter().for_each(|draft| span.include(draft.span));
        span
    }

    pub(super) fn size_from(&self, start: usize) -> u32 {
        self.work.drafts[start..].iter().map(|draft| draft.size).sum()
    }

    /// Ends what does not reach into this block, and begins what starts here.
    fn enter(&mut self, block: BlockId) {
        while let Some(last) = self.work.open.last_mut() {
            match *last {
                Open::If { test, head, arm, split, after, start, ref mut other } => {
                    if block == arm {
                        // The lines of the test are none of the first statement below it.
                        self.since = self.ir.op(OpId(self.ir.block(block).ops.start)).pc.0;
                        self.more = Lines::default();
                    }
                    if block < split {
                        break;
                    }
                    let other = *other.get_or_insert(self.work.drafts.len());
                    if block < after {
                        break;
                    }
                    self.work.open.pop();
                    self.close_if(test, head, start, other);
                }
                Open::Loop { kind, latch, start, .. } => {
                    if block <= latch {
                        break;
                    }
                    self.work.open.pop();
                    self.close_loop(kind, start);
                }
                Open::For { header, latch, start, values } => {
                    if block <= latch {
                        break;
                    }
                    self.work.open.pop();
                    self.close_for(header, start, values);
                }
                Open::Choice { last, .. } | Open::Test { last, .. } => {
                    if block <= last {
                        break;
                    }
                    self.fail(self.op, "a choice that does not end");
                    self.work.open.pop();
                }
                Open::Tail { id, ref mut body } => {
                    let tail = self.plan.tails[id.index()];
                    if block < tail.tail {
                        break;
                    }
                    let begins = self.work.drafts.len();
                    let body = *body.get_or_insert(begins);
                    if block < tail.join {
                        // Those around it that begin here have it inside.
                        for open in self.work.open.iter_mut().rev() {
                            match open {
                                Open::Tail { id, body, .. } if self.plan.tails[id.index()].tail <= block => {
                                    body.get_or_insert(begins);
                                }
                                _ => break,
                            }
                        }
                        break;
                    }
                    self.work.open.pop();
                    self.close_tail(id, body);
                }
                Open::Scope { .. } => {
                    // It may end in a block that never runs, where a loop goes round.
                    let open = self.work.open.len();
                    self.close_scopes(self.ir.block(block).ops.start);
                    if self.work.open.len() == open {
                        break;
                    }
                }
            }
        }
        if self.plan.tails.is_empty() && self.plan.loops.get(self.next_loop).is_none_or(|next| next.head != block) {
            return;
        }
        // What begins here, the outer first.
        loop {
            let lasting = self.plan.loops.get(self.next_loop).filter(|lasting| lasting.head == block && lasting.kind != LoopKind::For);
            let around = |tail: &&Tail| tail.body <= block && lasting.is_none_or(|lasting| tail.tail > lasting.latch);
            if let Some(tail) = self.plan.tails.get(self.next_tail).filter(around) {
                if tail.join > block {
                    self.open_tail(TailId(self.next_tail as u32), block);
                }
                self.next_tail += 1;
                continue;
            }
            let Some(&Loop { latch, kind, .. }) = lasting else { break };
            if let LoopKind::While { body, .. } = kind {
                // What stands at the operations of the condition is the loop.
                self.begin_statement(OpId(self.ir.block(body).ops.start.max(1) - 1));
            }
            self.next_loop += 1;
            let step = self.ir.end(latch);
            let first = self.work.before_loops.partition_point(|before| before.0 < step);
            for at in first..self.work.before_loops.len() {
                let (op, var) = self.work.before_loops[at];
                if op != step {
                    break;
                }
                self.declare_alone(self.local_of(var));
            }
            self.work.open.push(Open::Loop { kind, head: block, latch, start: self.work.drafts.len() });
        }
    }

    /// What the last operation of a block does to control.
    fn end(&mut self, block: BlockId, op: OpId) {
        let mut end = self.plan.ends[block.index()];
        let mut op = op;
        match self.work.open.last() {
            Some(&Open::Choice { id, last }) if last == block => {
                self.work.open.pop();
                self.finish_choice(id);
            }
            Some(&Open::Test { end: then, head, last, choice }) if last == block => {
                self.work.open.pop();
                if choice.known() {
                    self.finish_choice(choice);
                }
                (end, op) = (then, head);
            }
            _ => {
                if let End::If { test, .. } | End::Leave { test, .. } | End::Idle(test) = end
                    && test.known()
                {
                    let heads = &self.work.kept_heads;
                    let choice = heads.binary_search_by_key(&op, |kept| kept.0).map_or(ChoiceId::NONE, |at| heads[at].1);
                    let last = self.last_of(test);
                    if last != block && (choice.known() || !matches!(end, End::If { .. })) {
                        return self.work.open.push(Open::Test { end, head: op, last, choice });
                    }
                    if choice.known() {
                        self.finish_choice(choice);
                    }
                }
            }
        }
        match end {
            End::Next | End::Gone | End::Operand | End::Step => {}
            // The lines of a test are none of the first statement below it.
            End::Header => self.begins(self.ir.op(self.op).end),
            End::Choose(id) => {
                let choice = self.plan.choices[id.index()];
                if choice.last == block {
                    self.finish_choice(id);
                } else {
                    self.work.open.push(Open::Choice { id, last: choice.last });
                }
            }
            End::If { test, arm, split, after } => {
                let start = self.work.drafts.len();
                self.work.open.push(Open::If { test, head: op, arm, split, after, start, other: None });
            }
            End::Leave { how, test } => self.leave(how, test, op),
            End::Idle(test) => {
                if test.known() {
                    self.close_idle(test, op);
                }
            }
            End::For => {
                self.open_for(op);
                self.begins(self.ir.op(self.op).end);
            }
            End::Return => {
                let mut list = self.returned(op);
                if self.function == FnId(0) && self.work.open.is_empty() {
                    list = self.module(list);
                }
                // Off the end of the function control returns anyway.
                if !list.is_empty() || op.index() + 1 != self.ir.ops.len() {
                    self.draft(Stmt::Return(list), self.lines(op), 1, true);
                }
            }
        }
    }

    /// The last block of a condition: its tests stand in the order of the code.
    fn last_of(&self, mut node: NodeId) -> BlockId {
        loop {
            node = match self.plan.nodes[node.index()] {
                Node::Test(op) => return self.ir.op(op).block,
                Node::Value { edge, .. } => return self.ir.edges[edge.index()].source,
                Node::Not(node) | Node::And(_, node) | Node::Or(_, node) | Node::Select(_, _, node) => node,
            };
        }
    }

    fn leave(&mut self, how: Leave, test: NodeId, op: OpId) {
        let stmt = match how {
            Leave::Break => Stmt::Break,
            Leave::Continue => Stmt::Continue,
            Leave::Return(at) => Stmt::Return(self.returned_from(op, test, at)),
            Leave::Past(id) => return self.leave_past(id, test, op),
        };
        if test.known() {
            self.close_leave(stmt, test, op);
        } else {
            let lines = if matches!(stmt, Stmt::Return(_)) { self.lines(op) } else { Lines::default() };
            self.draft(stmt, lines, 1, true);
        }
    }

    fn finish_choice(&mut self, id: ChoiceId) {
        let Choice { head, output, .. } = self.plan.choices[id.index()];
        let value = self.choice(id);
        if self.plan.variable[output.index()].known() {
            self.put(output, value, head, Lines::default());
        } else {
            self.work.built[output.index()] = value;
        }
    }

    /// A jump past the statements of a tail. In a loop it is a `break`; what
    /// else has to be skipped is the flow's to nest.
    fn leave_past(&mut self, id: TailId, test: NodeId, op: OpId) {
        let start = self.work.drafts.len();
        let tail = self.plan.tails[id.index()];
        let var = tail.how.flag();
        let flag = self.local_of(var);
        self.tree.locals[flag.index()].assigned = true;
        let (target, value) = (self.local(flag), self.tree.leaf(Expr::True));
        let (targets, values) = (self.list(&[target]), self.list(&[value]));
        self.draft(Stmt::Assign { targets, values }, Lines::default(), 1, false);
        // The loop the exit leaves is the innermost one around it.
        let looped = self.work.open.iter().rev().find_map(|open| match *open {
            Open::Loop { .. } | Open::For { .. } => Some(true),
            Open::Tail { id: other, .. } if other == id => Some(false),
            _ => None,
        });
        if looped == Some(true) {
            self.draft(Stmt::Break, Lines::default(), 1, true);
        }
        if test.known() {
            let end = self.work.drafts.len();
            self.close_if(test, op, start, end);
        }
    }

    fn open_tail(&mut self, id: TailId, block: BlockId) {
        let tails = &self.plan.tails;
        let tail = tails[id.index()];
        // The first tail with a flag declares it, above all its exits.
        let var = tail.how.flag();
        if !tails[..id.index()].iter().any(|tail| tail.how.flag() == var) {
            let value = self.tree.leaf(Expr::False);
            let (names, values) = (self.names(&[self.local_of(var)]), self.list(&[value]));
            let stmt = Stmt::Declare { names, values };
            self.work.drafts.push(Draft { stmt, row: Row::later(Lines::default()), span: Lines::default(), size: 1, leaves: false });
        }
        // What another exit skips from here on may be all this one starts
        // with: then it lies inside, and the declaration above it.
        let start = self.work.drafts.len();
        let mut at = self.work.open.len();
        while at > 0
            && let Open::Tail { id: inner, body: Some(body) } = &mut self.work.open[at - 1]
            && tails[inner.index()].tail == block
            && tails[inner.index()].join <= tail.tail
        {
            *body = start;
            at -= 1;
        }
        self.work.open.insert(at, Open::Tail { id, body: None });
    }

    /// `drafts[body..]` is what the exits skip.
    fn close_tail(&mut self, id: TailId, body: usize) {
        match self.plan.tails[id.index()].how {
            How::Flag(var) => {
                let value = self.local(self.local_of(var));
                let test = self.negate(value);
                self.enclose_if(test, body);
            }
            How::Further(var) => {
                let test = self.local(self.local_of(var));
                let start = self.work.drafts.len();
                self.draft(Stmt::Break, Lines::default(), 1, true);
                self.enclose_if(test, start);
            }
        }
    }

    /// The value a condition tests, if it is that of a choice which is written
    /// by now, and whether it tests the value or its opposite.
    pub(super) fn kept(&self, node: NodeId) -> Option<(ValueId, bool)> {
        let (node, holds) = match self.plan.nodes[node.index()] {
            Node::Not(node) => (node, false),
            _ => (node, true),
        };
        let kept = &self.work.kept;
        Some((kept[kept.binary_search_by_key(&node, |kept| kept.0).ok()?].1, holds))
    }

    fn open_for(&mut self, header: OpId) {
        let Some(&Loop { latch, kind: LoopKind::For, .. }) = self.plan.loops.get(self.next_loop) else {
            return self.fail(header, "a header without its loop");
        };
        self.next_loop += 1;
        let base = self.work.list.len();
        self.read_all(header, 0);
        if let Form::For { numeric: true, .. } = self.ir.op(header).form {
            // One is the step a `for` has without one.
            if self.tree.expr(self.work.list[base + 2]) == Expr::Number(1.0) {
                self.work.list[base + 2] = NONE;
            }
        } else if self.calls_next(header, base) {
            self.work.list[base + 2] = self.tree.add(Expr::One(self.work.list[base + 2]));
        }
        let values = self.take_list(base);
        self.work.open.push(Open::For { header, latch, start: self.work.drafts.len(), values });
    }

    /// Whether a loop is over `next, t, nil`. For `next, t` the VM walks through the
    /// table by itself, and here it calls `next` each turn: another order, and
    /// other turns, if the loop stores in the table.
    fn calls_next(&self, header: OpId, base: usize) -> bool {
        let op = self.ir.op(header);
        let next = |id: Id| match self.tree.expr(id) {
            Expr::Global(name) => self.bytes(name) == b"next",
            _ => false,
        };
        op.code == LOP_FORGPREP
            && self.program.optimized
            && matches!(self.work.list[base..], [first, _, last] if next(first) && self.tree.expr(last) == Expr::Nil)
    }

    fn close_for(&mut self, header: OpId, start: usize, values: List) {
        // What goes round has the line of the header.
        self.begins(self.ir.op(self.op).end);
        let mut span = self.lines(header);
        let inside = self.span_from(start);
        // Its `end` has a line of its own, unless all is on that of the header.
        let below = u32::from(inside.last > span.last);
        span.include(inside);
        span.last += below;
        let size = self.size_from(start) + 1;
        let body = self.close_block(start, Around::Loop);
        let op = self.ir.op(header);
        let base = self.tree.bindings.len();
        for value in op.writes.range() {
            let local = self.stored_in(ValueId(value as u32));
            self.tree.locals[local.index()].loops = true;
            self.tree.bindings.push(local);
        }
        let stmt = if let Form::For { numeric: true, .. } = op.form {
            let &[from, to, step] = self.tree.list(values) else { unreachable!("three of them") };
            let local = self.tree.bindings.pop().expect("a counter");
            Stmt::Count { local, from, to, step, body }
        } else {
            let names = List { start: base as u32, len: op.writes.len() as u32 };
            Stmt::Each { names, values, body }
        };
        self.work.drafts.push(Draft { stmt, row: Row::later(Lines::default()), span, size, leaves: false });
    }

    // ---- what the parts share

    /// What a variable of the plan is in the tree.
    pub(super) fn local_of(&self, var: VarId) -> Local {
        Local(self.first.0 + var.0)
    }

    pub(super) fn fail(&mut self, op: OpId, reason: &'static str) {
        let pc = self.ir.ops.get(op.index()).map_or(Pc(0), |op| op.pc);
        self.fault.get_or_insert(pc.fault(reason));
    }

    /// Adds a statement without a body to the block that is open. Inlined, so
    /// that it is told apart where it is made.
    #[inline(always)]
    pub(super) fn draft(&mut self, stmt: Stmt, mut lines: Lines, size: u32, leaves: bool) {
        let mut span = self.more;
        self.begins(self.ir.op(self.op).end);
        span.include(lines);
        // A call put back stands somewhere below the statement before it.
        let above = self.work.drafts.last().map_or(0, |above| above.span.last);
        if (lines.first..lines.last).contains(&above) {
            lines.first = above + 1;
            span.first = span.first.max(above + 1);
        }
        let row = self.tree.row(stmt, lines);
        self.work.drafts.push(Draft { stmt, row, span, size, leaves });
    }

    #[inline(always)]
    pub(super) fn push(&mut self, expr: Expr, lines: Lines) -> Id {
        self.tree.push(expr, lines)
    }

    #[inline(always)]
    pub(super) fn list(&mut self, ids: &[Id]) -> List {
        let start = self.tree.args.len() as u32;
        self.tree.args.extend_from_slice(ids);
        List { start, len: ids.len() as u32 }
    }

    /// The waiting arguments from `base` on as a list of the tree.
    pub(super) fn take_list(&mut self, base: usize) -> List {
        if self.work.list.len() == base {
            // `return` alone is told by it.
            return List::EMPTY;
        }
        let start = self.tree.args.len();
        let count = self.work.list.len() - base;
        // Most are few: so many are copied always, and what is too much falls
        // off again.
        const FEW: usize = 8;
        self.work.list.extend_from_slice(&[NONE; FEW]);
        if count <= FEW
            && let Some(few) = self.work.list[base..].first_chunk::<FEW>()
        {
            self.tree.args.extend_from_slice(few);
        } else {
            self.tree.args.extend_from_slice(&self.work.list[base..]);
        }
        self.tree.args.truncate(start + count);
        self.work.list.truncate(base);
        List { start: start as u32, len: count as u32 }
    }

    #[inline(always)]
    pub(super) fn names(&mut self, locals: &[Local]) -> List {
        let start = self.tree.bindings.len() as u32;
        self.tree.bindings.extend_from_slice(locals);
        List { start, len: locals.len() as u32 }
    }

    pub(super) fn line(&self, op: OpId) -> u32 {
        if self.ir.foreign.is_empty() { self.ir.recorded(op) } else { self.ir.about(op).0 }
    }

    /// The lines of the words of an operation. Most ask for the one at hand.
    pub(super) fn lines(&self, op: OpId) -> Lines {
        if op == self.op { self.here } else { self.lines_of(op) }
    }

    fn lines_of(&self, op: OpId) -> Lines {
        match self.ir.free(op) {
            Some((first, last)) => Lines { first, last },
            None => self.lines_as_recorded(op),
        }
    }

    /// Inlined for the walk, which asks for every operation.
    #[inline(always)]
    fn lines_as_recorded(&self, op: OpId) -> Lines {
        if self.ir.lines.is_empty() {
            return Lines::default();
        }
        // The words of one instruction have one line, and what stands between
        // the first and the last of several lies between them.
        let op = self.ir.op(op);
        let words = &self.ir.lines[op.pc.index()..op.end.index()];
        let (Some(&first), Some(&last)) = (words.first(), words.last()) else { return Lines::default() };
        let mut lines = Lines::at(first);
        lines.include(Lines::at(last));
        lines
    }
}
