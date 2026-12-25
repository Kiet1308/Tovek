//! What the program will say, decided once per function: which values are
//! variables and which stand where they are read, what the jumps were in the
//! source, which stores belong to a table literal. Nothing is written yet. The
//! checks in [`super::check`] prove a [`Plan`] against the [`Ir`] without looking
//! at how it was made, and [`super::build`] only writes it down.
//!
//! The order of the statements is the order of the operations. A statement
//! stands at one operation: a store, a call for nothing, the operation whose
//! results it keeps, the last entry of a literal, the first test of a choice.

pub(in crate::engine) use limits::CROWDED;
pub(in crate::engine) use operands::framed;

use super::{program::Program, ssa::*};
use crate::{deserializer::function::LPF_USES_EXPORT, op_code::OpCode::LOP_NEWCLASS};

mod assign;
mod cells;
pub(in crate::engine) mod flow;
mod limits;
mod literals;
mod operands;
mod order;
mod place;
mod registers;
mod variables;
mod webs;

ids!(
    /// A variable of the function.
    VarId,
    /// A node of a condition or of a chosen value.
    NodeId,
    ChoiceId,
    LiteralId,
    TailId,
);

/// A condition, or a value several tests choose, in evaluation order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) enum Node {
    /// What a conditional jump tests, as it is when true: an operand, or a
    /// comparison.
    Test(OpId),
    /// The value that goes over an edge into the join of the choice.
    Value { value: ValueId, edge: EdgeId },
    Not(NodeId),
    And(NodeId, NodeId),
    Or(NodeId, NodeId),
    /// `if a then b else c`.
    Select(NodeId, NodeId, NodeId),
}

/// A joined value that one expression over several blocks computes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Choice {
    /// The first test.
    pub head: OpId,
    pub tree: NodeId,
    /// The last block of it.
    pub last: BlockId,
    pub output: ValueId,
    pub kind: ChoiceKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) enum ChoiceKind {
    /// Nothing else reaches the join: the straight line goes on there.
    Whole,
    /// Control goes on to a join that other values reach as well.
    Partial,
    /// `x = a and b` and a test of `x`: one outcome takes the value to its
    /// join, the other goes on to compute another.
    Kept,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) enum LoopKind {
    /// `while true`.
    Forever,
    /// The blocks before the body only compute the condition.
    While { test: NodeId, body: BlockId },
    /// The blocks from `test` to the step only compute the condition;
    /// `continue` goes there.
    Repeat { test: NodeId, from: BlockId },
    /// The header is the last operation of the block above the body.
    For,
}

/// A loop: the blocks `head..=latch`, the last one holding only its step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Loop {
    /// First block of the body, or of the condition of a `while`.
    pub head: BlockId,
    pub latch: BlockId,
    pub kind: LoopKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) enum Leave {
    Break,
    Continue,
    /// The `return` word the edge goes to.
    Return(OpId),
    /// Past code that follows, to the join of a tail.
    Past(TailId),
}

/// What the last operation of a block does to control in the source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) enum End {
    /// Goes on with the next statement. Nothing to write.
    Next,
    /// A jump or a `return` that every way to it says itself: nothing is there.
    Gone,
    /// Part of a condition or choice that began above.
    Operand,
    /// The first test of a choice.
    Choose(ChoiceId),
    /// The arm is `arm..split`, the `else` `split..after`; empty if equal.
    If { test: NodeId, arm: BlockId, split: BlockId, after: BlockId },
    /// `if test then break end`; no test: always.
    Leave { how: Leave, test: NodeId },
    /// A test both ways of which lead to the same place: keep what it does.
    Idle(NodeId),
    /// The first test of the condition of a loop.
    Header,
    /// The header of a `for`, its loop is the next one to open.
    For,
    /// The step of a loop.
    Step,
    Return,
}

/// A jump past code: the statement `body..tail` holds exits that skip
/// `tail..join`, a list of statements. Only copies of helpers whose call cannot
/// be put back need it. By where they begin, outer ones first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Tail {
    pub body: BlockId,
    pub tail: BlockId,
    pub join: BlockId,
    pub how: How,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) enum How {
    /// `if not found then tail end`, with a flag the exits set. Several tails
    /// can have one: an exit out of more than one statement skips the rest of
    /// each. The first tail with a flag declares it, `false`, above its body.
    Flag(VarId),
    /// `if found then break end`: the exits of the loop `body..tail` go on out
    /// of the loop around it. Skips nothing by itself: `join` is `tail`.
    Further(VarId),
}

impl How {
    pub fn flag(self) -> VarId {
        let (Self::Flag(flag) | Self::Further(flag)) = self;
        flag
    }
}

/// Where a variable is declared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) enum Home {
    Parameter,
    /// With the statement that stands at this operation, which stores it.
    At(OpId),
    /// `local x` alone, above the statement that stands there.
    Before(OpId),
    /// By the header of a `for`.
    Loop(OpId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Var {
    pub home: Home,
    pub reg: Reg,
    /// Its recorded range, if one tells its name or its scope.
    pub range: RangeId,
    /// Closures share it (REF), so it is a cell of its own.
    pub shared: bool,
    /// Has no register in the bytecode: a flag, or a copy of a value.
    pub invented: bool,
}

/// What an operation is in the printed program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) enum Act {
    /// Says nothing: it is part of another operation, only moves control, or
    /// what it makes is not needed.
    Nothing,
    /// Its value stands at its one reader.
    Place,
    /// A MOVE its readers see through.
    Forward,
    /// Its results go to their variables.
    Store,
    /// The table of a literal: placed or stored where its last entry stands.
    Literal(LiteralId),
    /// A store that is an entry of a literal.
    Entry(LiteralId),
    /// A store, or a call for nothing.
    Statement,
    /// The store of `base[key] op= value`; the read of the old value is `read`.
    Compound { read: OpId },
    /// The last store of an assignment with several targets. The others say
    /// nothing by themselves; an index into [`Plan::multiples`].
    Multiple(u32),
}

/// A table constructor with its entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Literal {
    pub table: OpId,
    /// The operation the finished literal stands at.
    pub last: OpId,
    /// A run of [`Plan::entries`]: keyed stores and SETLISTs in op order.
    pub entries: Span,
}

/// `a, b = b, a`, `t.x, u = f()`: stores that are one statement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Multiple {
    /// The stores as they are written, a run of [`Plan::stores`]; the statement
    /// stands at the last of them by operation. A MOVE stores into the
    /// variable of its result, a SET* into its table, and any other operation
    /// stores what it makes itself.
    pub stores: Span,
    /// The call whose results they take, or none if each has a value.
    pub call: OpId,
}

/// `do ... end` around the statements that stand at `first..=last`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Scope {
    pub first: OpId,
    pub last: OpId,
}

#[derive(Debug, Default)]
pub(in crate::engine) struct Plan {
    // ---- values
    /// Beside [`Ir::reads`]: the value each read means, copies seen through.
    pub reads: Vec<ValueId>,
    /// Beside [`Ir::values`]: the variable a value lives in. None: it stands
    /// where it is read, or nothing needs it.
    pub variable: Vec<VarId>,
    pub vars: Vec<Var>,
    /// Beside [`Ir::ops`].
    pub acts: Vec<Act>,
    /// Beside [`Ir::ops`]: a comparison of which the second operand stands
    /// first: `>` or `>=`, which Luau turns round.
    pub reversed: Vec<bool>,
    pub literals: Vec<Literal>,
    pub entries: Vec<OpId>,
    pub multiples: Vec<Multiple>,
    pub stores: Vec<OpId>,
    pub scopes: Vec<Scope>,
    // ---- control
    pub nodes: Vec<Node>,
    /// In the order of their first tests.
    pub choices: Vec<Choice>,
    /// Beside [`Ir::values`]: the choice that computes all of a joined value.
    pub chosen: Vec<ChoiceId>,
    /// In the order they open, outer ones first.
    pub loops: Vec<Loop>,
    pub tails: Vec<Tail>,
    /// Beside [`Ir::blocks`].
    pub ends: Vec<End>,
    /// Beside [`Ir::blocks`]: the block whose straight line each continues:
    /// both run whenever either does.
    pub line: Vec<BlockId>,
    /// So many variables are in scope at once that one more loop may not fit.
    pub full: bool,
}

/// How much the plan may move. The next one is the answer when a plan of the
/// one before does not pass the checks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::engine) enum Style {
    #[default]
    Readable,
    /// A register that is used again is another variable, also where the compiler
    /// keeps it for one as long as that is in scope: a function with more of them
    /// than Luau has room for had blocks, and one ended there.
    Apart,
    /// A register that is used again is one variable for all it holds: for a
    /// function that has more names than Luau has room for.
    Tight,
    /// One variable per register between the closes of its cells, and nothing
    /// written past an operation with an effect.
    Plain,
}

/// What [`flow`] has to know about values to tell an operand from a statement.
/// Made before it from facts alone; an order that cannot be kept adds a cut.
/// [`Plan::acts`] stand there too, as they are if the control flow has nothing
/// against it: `Place` for all that can be an operand, `Store` and `Statement`
/// for all that cannot.
#[derive(Debug, Default)]
pub(in crate::engine) struct Operands {
    /// Beside [`Ir::values`].
    pub of: Vec<Reading>,
    /// Copies, stores and calls with several results, in order: all that an
    /// assignment with several targets or the read of an old value is made of.
    pub moves: Vec<OpId>,
    /// Where Luau closes what closures share, in order.
    pub closings: Vec<OpId>,
    /// The operations that make a table, in order.
    pub tables: Vec<OpId>,
    /// Beside [`Ir::blocks`]: holds a statement, so it is no operand of a test.
    pub cut: Vec<bool>,
    /// Stores into tables that are no entries, nor is what follows them.
    pub closes: Vec<OpId>,
}

/// What the operations that read a value say about it.
#[derive(Clone, Copy, Debug)]
pub(in crate::engine) struct Reading {
    /// How many operands it is. An operation that says nothing has none, and an
    /// entry of a literal does not read the table.
    pub uses: u32,
    /// The last operation it is an operand of.
    pub reader: OpId,
    /// Has to be a variable, whoever reads it.
    pub forced: bool,
    /// In a variable that closures share.
    pub shared: bool,
    /// A closure has it.
    pub captured: bool,
    /// What the reader tells about it at once.
    pub told: u8,
}

impl Reading {
    pub const NONE: Self =
        Self { uses: 0, reader: OpId::NONE, forced: false, shared: false, captured: false, told: 0 };
}

/// A stretch of the program in which a variable can be declared: the function,
/// an arm, the body of a loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Range {
    /// The range around it; the function's own is its own parent.
    pub parent: u32,
    pub depth: u32,
    /// The statement of the parent it belongs to: the first test of an `if`,
    /// whose arms share it, the header of a `for`, the jump back of any other
    /// loop.
    pub opener: OpId,
    pub first: BlockId,
    pub end: BlockId,
    /// The loop whose body it is, an index into [`Plan::loops`].
    pub around: Option<u32>,
}

/// Where the blocks stand, for whoever decides where variables are declared.
#[derive(Debug, Default)]
pub(in crate::engine) struct Ranges {
    pub ranges: Vec<Range>,
    /// Beside [`Ir::blocks`].
    pub of: Vec<u32>,
}

impl Multiple {
    /// Whether a store makes its value itself.
    pub fn makes(ir: &Ir<'_>, store: OpId) -> bool {
        use crate::op_code::OpCode::*;
        let op = ir.op(store);
        op.writes.len() == 1 && op.code != LOP_MOVE
    }
}

impl Plan {
    pub fn operands(&self, op: &Op) -> &[ValueId] {
        &self.reads[op.reads.range()]
    }

    pub fn var(&self, value: ValueId) -> Option<&Var> {
        self.vars.get(self.variable[value.index()].index())
    }

    /// Both blocks run whenever either does, one straight after the other.
    pub fn straight(&self, a: BlockId, b: BlockId) -> bool {
        self.line[a.index()] == self.line[b.index()]
    }

    pub fn literal(&self, id: LiteralId) -> &[OpId] {
        &self.entries[self.literals[id.index()].entries.range()]
    }

    /// `a, b = b, f()`: Luau stores a local as soon as its value is there, so `f`
    /// may see it in `a` already. It waits for the values behind if one of them
    /// names the local. If nothing runs in them nobody can tell.
    pub fn stores_early(&self, ir: &Ir<'_>, stores: &[OpId], at: usize) -> bool {
        let writes = ir.op(stores[at]).writes;
        let var = if writes.is_empty() { VarId::NONE } else { self.variable[writes.start as usize] };
        let behind = &stores[at + 1..];
        self.vars.get(var.index()).is_some_and(|var| var.shared)
            && behind.iter().any(|&store| self.runs(ir, store))
            && !behind.iter().any(|&store| self.names(ir, store, var))
    }

    /// What makes the operands of an operation in place; else their variables.
    fn parts<'x>(&'x self, ir: &'x Ir<'_>, id: OpId) -> impl Iterator<Item = Result<OpId, VarId>> + 'x {
        ir.operands(id)[..ir.evaluated(ir.op(id))].iter().map(|&read| {
            let maker = ir.maker(read).filter(|maker| matches!(self.acts[maker.index()], Act::Place | Act::Forward));
            let var = self.variable[read.index()];
            maker.ok_or(var)
        })
    }

    /// Whether an operation, with its operands in place, does more than to read
    /// variables and to calculate.
    pub fn runs(&self, ir: &Ir<'_>, id: OpId) -> bool {
        ir.op(id).effect != Effect::Pure || self.parts(ir, id).any(|part| part.is_ok_and(|part| self.runs(ir, part)))
    }

    fn names(&self, ir: &Ir<'_>, id: OpId, var: VarId) -> bool {
        self.parts(ir, id).any(|part| part.map_or_else(|own| own == var, |part| self.names(ir, part, var)))
    }
}

/// Storage that goes from function to function.
#[derive(Default)]
pub(in crate::engine) struct Workspace {
    spare: Vec<Box<Plan>>,
    operands: Operands,
    ranges: Ranges,
    flow: flow::Workspace,
    webs: webs::Webs,
    cells: cells::Cells,
    tables: literals::Tables,
    variables: variables::Variables,
    order: order::Order,
}

impl Workspace {
    /// Take the storage of a plan nobody needs any more.
    pub fn recycle(&mut self, plan: Box<Plan>) {
        // Those that other threads made come here too.
        if self.spare.len() < SPARE {
            self.spare.push(plan);
        }
    }

    /// Begin a function: no condition of it is cut yet.
    pub fn uncut(&mut self, ir: &Ir<'_>) {
        refill(&mut self.operands.cut, ir.blocks.len(), false);
        self.operands.closes.clear();
    }

    pub fn operands(&self) -> &Operands {
        &self.operands
    }

}

/// Decide a function. A plan in the plain style is right by the way it is
/// made; one that is meant to be read may still fail the checks.
pub(in crate::engine) fn decide(
    program: &Program<'_>,
    ir: &Ir<'_>,
    style: Style,
    work: &mut Workspace,
) -> Result<Box<Plan>, Fault> {
    let mut plan = work.spare.pop().unwrap_or_default();
    work.uncut(ir);
    loop {
        control(program, ir, work, &mut plan)?;
        let Workspace { operands, ranges, webs, variables, order, .. } = &mut *work;
        variables.find(program, ir, style, operands, webs, &mut plan, ranges);
        let mut walk = order::Walk::new(program, ir, style, operands, variables, &mut plan, order);
        walk.settle();
        if order.stuck {
            return Err(Pc(0).fault("an order no statements can have"));
        }
        order.cuts.extend(plan.jumped_over(ir).filter(|block| !operands.cut[block.index()]));
        // A statement inside a condition or a chosen value ends it there, and
        // one inside a literal can end that. Each does so once.
        if order.cuts.is_empty() && order.closes.is_empty() {
            break;
        }
        order.cuts.sort_unstable();
        order.cuts.dedup();
        for &block in &order.cuts {
            if std::mem::replace(&mut operands.cut[block.index()], true) {
                return Err(ir.op(OpId(ir.block(block).ops.start)).pc.fault("an order no source has"));
            }
        }
        order.closes.sort_unstable();
        order.closes.dedup();
        for &entry in &order.closes {
            match operands.closes.binary_search(&entry) {
                Ok(_) => return Err(ir.op(entry).pc.fault("an order no literal has")),
                Err(at) => operands.closes.insert(at, entry),
            }
        }
    }
    work.variables.declare(ir, &work.ranges, &work.cells, &mut plan);
    if style == Style::Readable {
        work.variables.together(program, ir, &mut plan);
    }
    let size = program.function(ir.proto()).max_stack_size;
    limits::scopes(program, ir, style, size, &work.operands, &work.variables, &work.ranges, &mut plan)?;
    plan.make_flags();
    Ok(plan)
}

/// The control flow alone, and what it needs to know about the values.
pub(in crate::engine) fn control(program: &Program<'_>, ir: &Ir<'_>, work: &mut Workspace, plan: &mut Plan) -> Result<(), Fault> {
    let Workspace { operands, ranges, flow, webs, cells, tables, .. } = work;
    plan.clear();
    operands.reset(ir);
    webs.reset(ir.values.len());
    cells::find(ir, operands, webs, cells);
    operands.find(ir, plan);
    if program.proto(ir.proto()).ops.has(LOP_NEWCLASS) {
        operands.classes(ir, plan);
    }
    if program.function(ir.proto()).flags & LPF_USES_EXPORT != 0 {
        operands.exports(ir, plan);
    }
    if !operands.tables.is_empty() {
        tables.find(program, ir, &cells.tables, operands, plan);
    }
    flow::flow(ir, operands, flow, plan, ranges)
}

impl Plan {
    /// The blocks of `until` conditions a `continue` goes to that hold a
    /// statement: that is known only when the variables are.
    fn jumped_over<'x>(&'x self, ir: &'x Ir<'_>) -> impl Iterator<Item = BlockId> + 'x {
        self.loops.iter().filter_map(|lasting| {
            let LoopKind::Repeat { from, .. } = lasting.kind else { return None };
            let states = |at: usize| matches!(self.acts[at], Act::Store | Act::Statement | Act::Compound { .. } | Act::Multiple(_));
            let goes_on = |end: &End| matches!(end, End::Leave { how: Leave::Continue, .. });
            (ir.block(from).ops.range().any(states)
                && self.ends[lasting.head.index()..lasting.latch.index()].iter().any(goes_on))
            .then_some(from)
        })
    }

    /// The flags of the tails were only counted: make them variables.
    fn make_flags(&mut self) {
        let base = self.vars.len() as u32;
        for tail in &mut self.tails {
            let (How::Flag(var) | How::Further(var)) = &mut tail.how;
            var.0 += base;
            // Their tail declares them.
            let flag = Var { home: Home::At(OpId::NONE), reg: Reg(u8::MAX), range: RangeId::NONE, shared: false, invented: true };
            self.vars.resize(self.vars.len().max(var.index() + 1), flag);
        }
    }

    fn clear(&mut self) {
        macro_rules! emptied {
            ($($name:ident),+) => {{ $(self.$name.clear();)+ }};
        }
        emptied!(
            reads, variable, vars, acts, reversed, literals, entries, multiples, stores, scopes, nodes, choices, chosen,
            loops, tails, ends, line
        );
    }
}
