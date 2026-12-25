//! How many registers each statement takes above the variables, counted as Luau
//! gives them out: from the text, whatever the bytecode had. A value has its
//! register before what it is made of gets any, a call has those of all its
//! arguments one after the other, and a variable is read where it is. One too few,
//! and Luau refuses what is written; one too many, and we do.

use super::{limits::ROOM, *};
use crate::{deserializer::constant::Constant, engine::program::is_name, op_code::OpCode::*};

/// The registers Luau has for variables and what stands above them.
pub(super) const REGISTERS: usize = 255;
/// Those of a loop that counts.
pub(super) const LOOP: usize = 3;
/// So many items of a list are stored at once.
const ITEMS: usize = 16;

/// A statement that needs more registers above the variables than Luau has
/// beside [`ROOM`] of them: a long list of arguments, and the loops around it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Need {
    pub at: OpId,
    pub range: u32,
    /// How many variables fewer there can be.
    pub more: usize,
}

/// Where a value goes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Into {
    /// Into the next register, which is for it alone.
    New,
    /// Into one that is there for it, with others above.
    Given,
    /// Into a variable, which is not touched before the value is there.
    Variable,
}

/// How many registers of its statement are taken where a value begins, or the
/// results of a call, and where that statement stands; none: where the
/// operation is.
#[derive(Clone, Copy, Debug)]
struct Spot {
    taken: usize,
    into: Into,
    stands: OpId,
}

impl Spot {
    fn new(taken: usize, stands: OpId) -> Self {
        Self { taken, into: Into::New, stands }
    }

    fn given(taken: usize, stands: OpId) -> Self {
        Self { taken, into: Into::Given, stands }
    }

    /// So many are taken once the value has its own.
    fn behind(self) -> usize {
        self.taken + usize::from(self.into == Into::New)
    }

    /// What is worked out step by step goes into a register first.
    fn whole(self) -> Self {
        Self { into: if self.into == Into::Variable { Into::New } else { self.into }, ..self }
    }
}

/// What becomes of a part of `a and b or c`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kept {
    /// It is the value.
    Whole,
    /// It is, if it is true, or if it is not.
    If(bool),
    /// It is only tested, in a register of its own.
    Nothing,
}

impl Kept {
    /// The same of the two sides of an `and` or, with `true`, an `or`.
    fn sides(self, or: bool) -> [Self; 2] {
        match self {
            Self::Whole => [Self::If(or), Self::Whole],
            Self::If(truth) if truth != or => [Self::Nothing, self],
            _ => [self; 2],
        }
    }
}

/// A part of a condition or of a chosen value.
#[derive(Clone, Copy)]
struct Part {
    node: NodeId,
    kept: Kept,
    /// Where the value goes that is chosen here.
    spot: Spot,
    /// The registers that are taken where a test begins.
    next: usize,
    /// It is an operand of a chain of `and`, or with `true`, of `or`.
    chain: Option<bool>,
}

/// How `if a then b else true` and its like are written without the `if`.
struct Joined {
    /// `not a or b`: what is denied, as one value in a register of its own.
    denied: Option<NodeId>,
    /// `not (a < b)` in a chain of others takes one more.
    more: usize,
    /// It is one operation, as with a variable `b`.
    one: bool,
}

pub(super) fn needs(program: &Program<'_>, ir: &Ir<'_>, ranges: &Ranges, plan: &Plan) -> Vec<Need> {
    let mut hidden: Vec<usize> = Vec::with_capacity(ranges.ranges.len());
    for range in &ranges.ranges {
        let around = if range.depth == 0 { 0 } else { hidden[range.parent as usize] };
        let header =
            range.around.filter(|&around| plan.loops[around as usize].kind == LoopKind::For).map(|_| ir.op(range.opener));
        hidden.push(
            around
                + header.map_or(0, |header| match header.form {
                    // The variable is the counter itself: what is stored later has one of its own.
                    Form::For { numeric: true, .. } => LOOP - 1,
                    // `for k in t` has room for a second variable.
                    _ => LOOP + usize::from(header.writes.len() == 1),
                }),
        );
    }
    let written = written(ir, plan);
    let mut count = Count {
        program,
        ir,
        ranges,
        plan,
        gives_truth: gives_truth(ir, plan, &written),
        written,
        hidden,
        values: vec![None; ir.values.len()],
        packs: vec![None; ir.packs.len()],
        done: vec![false; ir.ops.len()],
        asked: vec![VarId::NONE; ranges.ranges.len()],
        parts: Vec::new(),
        rooms: Vec::with_capacity(plan.literals.len()),
        needs: Vec::new(),
    };
    count.lists();
    count.conditions();
    for at in (0..ir.ops.len()).rev() {
        if !count.done[at] {
            count.operation(OpId(at as u32));
            count.settle();
        }
    }
    count.needs.sort_by_key(|need| need.at);
    count.needs
}

/// Whether a value is a constant, and which way a test of it goes.
fn truth(ir: &Ir<'_>, plan: &Plan, value: ValueId) -> Option<bool> {
    let maker = ir.maker(value).filter(|_| !plan.variable[value.index()].known())?;
    match ir.op(maker).code {
        _ if ir.op(maker).form != Form::Plain => None,
        LOP_LOADNIL => Some(false),
        LOP_LOADB => Some(ir.word(maker).b != 0),
        LOP_LOADN | LOP_LOADK => Some(true),
        _ => None,
    }
}

/// What asks for a value, and not how two of them compare.
fn asks(ir: &Ir<'_>, test: OpId) -> bool {
    matches!(ir.op(test).code, LOP_JUMPIF | LOP_JUMPIFNOT)
}

/// By node: the part that is written for it, as `a` for `true and a`. What a node
/// is made of has a lower number.
fn written(ir: &Ir<'_>, plan: &Plan) -> Vec<NodeId> {
    let mut written: Vec<NodeId> = Vec::with_capacity(plan.nodes.len());
    for (at, &node) in plan.nodes.iter().enumerate() {
        let truth = |part: NodeId| match plan.nodes[written[part.index()].index()] {
            Node::Value { value, .. } => truth(ir, plan, value),
            Node::Test(op) if asks(ir, op) => truth(ir, plan, plan.operands(ir.op(op))[0]),
            _ => None,
        };
        let part = match node {
            Node::And(first, second) => truth(first).map(|truth| if truth { second } else { first }),
            Node::Or(first, second) => truth(first).map(|truth| if truth { first } else { second }),
            Node::Select(test, first, second) => truth(test).map(|truth| if truth { first } else { second }),
            _ => None,
        };
        let part = part.map(|part| written[part.index()]);
        written.push(part.unwrap_or(NodeId(at as u32)));
    }
    written
}

/// By node: whether what it gives is `true` or `false` in any case.
fn gives_truth(ir: &Ir<'_>, plan: &Plan, written: &[NodeId]) -> Vec<bool> {
    let mut gives: Vec<bool> = Vec::with_capacity(written.len());
    for part in written {
        let of = |node: NodeId| gives[written[node.index()].index()];
        gives.push(match plan.nodes[part.index()] {
            Node::Test(op) => !asks(ir, op),
            Node::And(first, second) | Node::Or(first, second) => of(first) && of(second),
            node => matches!(node, Node::Not(_)),
        });
    }
    gives
}

struct Count<'x, 'a> {
    program: &'x Program<'a>,
    ir: &'x Ir<'a>,
    ranges: &'x Ranges,
    plan: &'x Plan,
    written: Vec<NodeId>,
    gives_truth: Vec<bool>,
    /// By range: the registers of the loops around that no variable has.
    hidden: Vec<usize>,
    /// Where values and the open results of calls go; a reader comes behind all it
    /// reads.
    values: Vec<Option<Spot>>,
    packs: Vec<Option<Spot>>,
    /// By operation: all is said of it.
    done: Vec<bool>,
    /// By range: the variable whose truth lets it run.
    asked: Vec<VarId>,
    parts: Vec<Part>,
    /// By literal: the registers a list has from its start for the items it
    /// stores at once.
    rooms: Vec<usize>,
    needs: Vec<Need>,
}

impl Count<'_, '_> {
    /// So many registers are taken in the statement that stands there.
    fn need(&mut self, count: usize, at: OpId) {
        let range = self.ranges.of[self.ir.op(at).block.index()];
        let more = (count + self.hidden[range as usize]).saturating_sub(REGISTERS - ROOM);
        if more > 0 {
            self.needs.push(Need { at, range, more });
        }
    }

    /// A value goes to where its reader wants it, which sees through a copy. A
    /// variable stays where it is.
    fn give(&mut self, mut value: ValueId, spot: Spot) {
        while let Some(copy) = self.ir.maker(value).filter(|copy| self.plan.acts[copy.index()] == Act::Forward) {
            value = self.plan.operands(self.ir.op(copy))[0];
        }
        self.choose(value, spot, Kept::Whole);
    }

    fn choose(&mut self, value: ValueId, spot: Spot, kept: Kept) {
        self.need(spot.behind(), spot.stands);
        let above = |other: Spot| (other.behind(), other.taken) >= (spot.behind(), spot.taken);
        if self.is_named(value) || self.values[value.index()].is_some_and(above) {
            return;
        }
        self.values[value.index()] = Some(spot);
        if let Some(choice) = self.plan.choices.get(self.plan.chosen[value.index()].index()) {
            self.part(choice.tree, spot, kept);
        }
    }

    fn part(&mut self, node: NodeId, spot: Spot, kept: Kept) {
        self.parts.push(Part { node, kept, spot, next: spot.behind(), chain: None });
    }

    fn is_named(&self, value: ValueId) -> bool {
        self.plan.variable[value.index()].known()
    }

    fn is_constant(&self, value: ValueId) -> bool {
        truth(self.ir, self.plan, value).is_some()
    }

    fn node(&self, id: NodeId) -> Node {
        self.plan.nodes[self.written[id.index()].index()]
    }

    /// How a choice is written, if not as an `if`: where one of the two is `true` or
    /// `false`, and what asks is denied or gives one of these itself.
    fn joined(&self, test: NodeId, first: NodeId, second: NodeId) -> Option<Joined> {
        let (negated, other) = match () {
            () if self.is_boolean(first, false) => (true, second),
            () if self.is_boolean(second, true) => (true, first),
            () if self.is_boolean(first, true) => (false, second),
            () if self.is_boolean(second, false) => (false, first),
            () => return None,
        };
        let (negated, test) = match self.node(test) {
            Node::Not(of) if !negated => (true, of),
            _ => (negated, test),
        };
        let asked = |more| Joined { denied: None, more, one: false };
        match self.node(test) {
            Node::Test(op) if self.equals(op) => Some(asked(0)),
            _ if !negated => self.gives_truth[test.index()].then(|| asked(0)),
            Node::And(..) | Node::Or(..) if let Some(more) = self.distributed(test) => Some(asked(more)),
            _ => Some(Joined { denied: Some(test), more: 0, one: self.is_plain(other) }),
        }
    }

    /// `not (a or b)` is written as `not a and not b` if one of them says so in a
    /// word, or if there are few and all are short: how many more registers are
    /// taken then where one of them begins.
    fn distributed(&self, node: NodeId) -> Option<usize> {
        let whole = std::mem::discriminant(&self.node(node));
        let compares = |node: NodeId| matches!(self.node(node), Node::Test(op) if self.compares(op) || self.equals(op));
        let (mut open, mut count) = (vec![node], 0);
        let (mut simple, mut short, mut more) = (false, true, 0);
        while let Some(part) = open.pop() {
            match self.node(part) {
                Node::And(first, second) | Node::Or(first, second) if std::mem::discriminant(&self.node(part)) == whole => {
                    open.extend([first, second]);
                    continue;
                }
                Node::Test(op) if self.equals(op) => simple = true,
                Node::Not(of) if compares(of) => simple = true,
                Node::Test(op) if !self.compares(op) => {
                    let value = self.plan.operands(self.ir.op(op))[0];
                    short &= self.is_named(value)
                        || self.ir.maker(value).is_some_and(|maker| {
                            matches!(
                                self.ir.op(maker).code,
                                LOP_CALL
                                    | LOP_NAMECALL
                                    | LOP_GETTABLE
                                    | LOP_GETTABLEKS
                                    | LOP_GETTABLEN
                                    | LOP_GETIMPORT
                                    | LOP_GETGLOBAL
                                    | LOP_GETUPVAL
                            )
                        });
                }
                // `not (a < b)`
                _ => (short, more) = (false, 1),
            }
            count += 1;
        }
        (simple || short && count <= 3).then_some(more)
    }

    /// Whether a part of a choice is a constant that counts as true.
    fn is_true(&self, node: NodeId) -> bool {
        let Node::Value { value, .. } = self.node(node) else { return false };
        self.is_constant(value)
            && !self.is_boolean(node, false)
            && self.ir.maker(value).is_some_and(|maker| self.ir.op(maker).code != LOP_LOADNIL)
    }

    /// Whether a part of a choice is `true`, or `false`.
    fn is_boolean(&self, node: NodeId, truth: bool) -> bool {
        let Node::Value { value, .. } = self.node(node) else { return false };
        let maker = self.ir.maker(value).filter(|_| !self.is_named(value));
        maker.is_some_and(|maker| self.ir.op(maker).code == LOP_LOADB && (self.ir.word(maker).b != 0) == truth)
    }

    /// Whether a part of a choice is a variable or a constant.
    fn is_plain(&self, node: NodeId) -> bool {
        let Node::Value { value, .. } = self.node(node) else { return false };
        let copied = self.ir.maker(value).map(|maker| self.ir.op(maker)).filter(|maker| maker.code == LOP_MOVE);
        let value = if self.is_named(value) { value } else { copied.map_or(value, |copy| self.plan.operands(copy)[0]) };
        self.is_named(value) || self.is_constant(value)
    }

    /// The operation that joins a value from texts where it is read.
    fn joins(&self, value: ValueId) -> Option<OpId> {
        self.ir.maker(value).filter(|&maker| !self.is_named(value) && self.ir.op(maker).code == LOP_CONCAT)
    }

    /// Whether an operation is one with `==` or `~=`.
    fn equals(&self, id: OpId) -> bool {
        matches!(
            self.ir.op(id).code,
            LOP_JUMPIFEQ | LOP_JUMPIFNOTEQ | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS
        )
    }

    fn compares(&self, id: OpId) -> bool {
        let op = self.ir.op(id);
        matches!(op.form, Form::Boolean(_))
            || matches!(op.code, LOP_JUMPIFEQ | LOP_JUMPIFNOTEQ | LOP_JUMPIFLT | LOP_JUMPIFNOTLT | LOP_JUMPIFLE | LOP_JUMPIFNOTLE)
    }

    /// Whether a variable that an operation stores into begins there.
    fn is_declared(&self, value: usize, at: OpId) -> bool {
        self.plan.var(ValueId(value as u32)).is_none_or(|var| var.home == Home::At(at))
    }

    /// The conditions of statements, and the chosen values that are stored.
    fn conditions(&mut self) {
        let plan = self.plan;
        for &end in &plan.ends {
            let (End::If { test, .. } | End::Leave { test, .. } | End::Idle(test)) = end else { continue };
            // Some are left without a question.
            if !test.known() {
                continue;
            }
            // `if a == b then return true end return false` is written as a value.
            let value = matches!(end, End::If { arm, split, .. } if [arm, split].iter().any(|&block| {
                self.ir.blocks.get(block.index()).is_some_and(|block| self.ir.op(OpId(block.ops.start)).code == LOP_LOADB)
            }));
            self.condition(test, usize::from(value));
            let of = if let Node::Not(of) = self.node(test) { of } else { test };
            if let (End::If { arm, split, .. }, Node::Test(op)) = (end, self.node(of))
                && matches!(self.ir.op(op).code, LOP_JUMPIF | LOP_JUMPIFNOT)
                && arm != split
            {
                self.asked[self.ranges.of[arm.index()] as usize] = plan.variable[plan.operands(self.ir.op(op))[0].index()];
            }
        }
        for lasting in &plan.loops {
            if let LoopKind::While { test, .. } | LoopKind::Repeat { test, .. } = lasting.kind {
                self.condition(test, 0);
            }
        }
        for choice in &plan.choices {
            if !self.is_named(choice.output) {
                continue;
            }
            let declared = self.is_declared(choice.output.index(), choice.head);
            let into = if declared { Into::New } else { Into::Variable };
            let spot = self.below(choice.tree, Spot { into, ..Spot::new(0, choice.head) });
            self.part(choice.tree, spot, Kept::Whole);
        }
        self.settle();
    }

    /// `local x = if a then b else c` may be written as an `if` below `local x`.
    fn below(&self, mut node: NodeId, spot: Spot) -> Spot {
        // The value may be another choice.
        while let Node::Value { value, .. } = self.node(node)
            && let Some(inner) = self.plan.choices.get(self.plan.chosen[value.index()].index()).filter(|_| !self.is_named(value))
        {
            node = inner.tree;
        }
        match self.node(node) {
            Node::Select(test, first, second) if spot.into == Into::New && self.joined(test, first, second).is_none() => {
                Spot { taken: spot.taken + 1, into: Into::Variable, ..spot }
            }
            _ => spot,
        }
    }

    fn condition(&mut self, node: NodeId, next: usize) {
        if node.known() {
            let spot = Spot::given(next, OpId::NONE);
            self.parts.push(Part { node, kept: Kept::Nothing, spot, next, chain: None });
        }
    }

    /// What the parts of conditions and chosen values need.
    fn settle(&mut self) {
        while let Some(Part { node, kept, mut spot, mut next, chain }) = self.parts.pop() {
            // `a and b` is worked out in a register, `if a then b else c` in the variable.
            let joined = match self.node(node) {
                Node::Select(test, first, second) => self.joined(test, first, second),
                _ => None,
            };
            let beside = match self.node(node) {
                Node::And(..) | Node::Or(..) => true,
                // `if a then 1 else c` is written as `a and 1 or c`.
                Node::Select(_, first, _) => joined.as_ref().map_or_else(|| self.is_true(first), |joined| !joined.one),
                _ => false,
            };
            if beside && spot.into == Into::Variable {
                spot = spot.whole();
                next = next.max(spot.behind());
            }
            let part = |node, kept| Part { node, kept, spot, next, chain: None };
            // A value of its own, in the next register.
            let value_at = |node, at| Part { node, kept: Kept::Whole, spot: Spot::new(at, spot.stands), next: at + 1, chain: None };
            let value = |node| value_at(node, next);
            match self.node(node) {
                Node::Test(op) => self.test(op, kept, spot, next),
                Node::Value { value, .. } => self.give(value, spot),
                // `not (a == b)` is written as `a ~= b`.
                Node::Not(of)
                    if kept == Kept::Nothing || matches!(self.node(of), Node::Test(op) if self.equals(op)) =>
                {
                    self.parts.push(part(of, kept));
                }
                Node::Not(of) => self.parts.push(value(of)),
                Node::And(first, second) | Node::Or(first, second) => {
                    let or = matches!(self.node(node), Node::Or(..));
                    let sides = kept.sides(or);
                    // `f(a) and b` is one operation if `b` is a variable or a
                    // constant, `f(a) and b and c` is not.
                    let one = chain != Some(or) && self.is_plain(second) && self.is_slow(first);
                    self.parts.push(if one { value(first) } else { Part { chain: Some(or), ..part(first, sides[0]) } });
                    self.parts.push(Part { chain: Some(or), ..part(second, sides[1]) });
                }
                Node::Select(test, first, second) => {
                    let whole = part(node, Kept::Whole);
                    self.parts.push(match joined {
                        Some(Joined { denied: Some(of), one, .. }) => value_at(of, next + usize::from(one)),
                        joined => {
                            let next = next + joined.map_or(0, |joined| joined.more);
                            Part { node: test, kept: Kept::Nothing, next, ..whole }
                        }
                    });
                    self.parts.extend([first, second].map(|node| Part { node, ..whole }));
                }
            }
        }
    }

    /// Whether Luau works out a value before it asks what it is, for `and` and
    /// `or`: any but comparisons and what is made of those.
    fn is_slow(&self, node: NodeId) -> bool {
        match self.node(node) {
            Node::Test(op) => asks(self.ir, op),
            Node::And(..) | Node::Or(..) => false,
            _ => true,
        }
    }

    fn test(&mut self, id: OpId, kept: Kept, spot: Spot, next: usize) {
        let op = self.ir.op(id);
        self.done[id.index()] = true;
        let stands = if spot.stands.known() { spot.stands } else { id };
        match *self.plan.operands(op) {
            [value] if kept != Kept::Nothing && matches!(op.code, LOP_JUMPIF | LOP_JUMPIFNOT) => {
                self.give(value, Spot { stands, ..spot })
            }
            _ => _ = self.one_by_one(id, 0, next, stands),
        }
    }

    /// The operands of an operation from `first` on, each in a register if it is
    /// no variable. Gives how many are taken then.
    fn one_by_one(&mut self, id: OpId, first: usize, mut next: usize, stands: OpId) -> usize {
        let operands = self.plan.operands(self.ir.op(id));
        let reversed = match *operands {
            // A constant stands second.
            [left, right] if self.compares(id) && self.is_constant(left) != self.is_constant(right) => self.is_constant(left),
            _ => self.plan.reversed[id.index()],
        };
        for index in first..operands.len() {
            let read = operands[if reversed { operands.len() - 1 - index } else { index }];
            if !self.is_named(read) {
                self.give(read, Spot::new(next, stands));
                next += 1;
            }
        }
        next
    }

    /// Operands side by side from register `next` on, variables too.
    fn in_a_row(&mut self, id: OpId, first: usize, next: usize, stands: OpId) -> usize {
        let op = self.ir.op(id);
        let operands = &self.plan.operands(op)[first..];
        // More results than that are there already when the last argument is
        // worked out: of `a, b, c = f({ d })`.
        let top = next - first + op.writes.len();
        for (index, &read) in operands.iter().enumerate() {
            let last = index + 1 == operands.len() && next + index + 1 < top;
            self.give(read, if last { Spot::given(top, stands) } else { Spot::new(next + index, stands) });
        }
        if op.consumes.known() {
            self.packs[op.consumes.index()] = Some(Spot::new(next + operands.len(), stands));
        }
        next + operands.len()
    }

    fn operation(&mut self, id: OpId) {
        let (ir, plan, at) = (self.ir, self.plan, id.index());
        let op = ir.op(id);
        let act = plan.acts[at];
        if let Act::Multiple(assignment) = act {
            self.assignment(plan.multiples[assignment as usize], id);
            if self.done[at] {
                return;
            }
        }
        // What this is a part of: the operation that makes it, and where it stands.
        let (maker, own) = match act {
            // Its readers see through it.
            Act::Forward => return,
            Act::Literal(id) | Act::Entry(id) => {
                let literal = plan.literals[id.index()];
                (literal.table, literal.last)
            }
            _ => (id, id),
        };
        let made = ir.op(maker).writes;
        let given = match made.range().next() {
            Some(value) => self.values[value],
            None if act == Act::Place => self.packs[op.produces.index()],
            None => None,
        };
        let is_loop = matches!(op.form, Form::For { .. });
        if given.is_none() && act == Act::Nothing && op.effect != Effect::Control && !is_loop || op.form == Form::Dead {
            return;
        }
        let mut spot = given.unwrap_or_else(|| {
            let begins = made.is_empty() || is_loop || [maker, own].iter().any(|&at| self.is_declared(made.start as usize, at));
            // `if not x then x = f(a) end` is written as `x = x or f(a)`.
            let begins = begins || plan.variable[made.start as usize] == self.asked[self.ranges.of[op.block.index()] as usize];
            Spot { into: if begins { Into::New } else { Into::Variable }, ..Spot::new(0, own) }
        });
        if !spot.stands.known() {
            spot.stands = own;
        }
        let Spot { taken, stands, .. } = spot;
        // A statement by itself has no value of its own.
        let next = if made.is_empty() { taken } else { spot.behind() };
        let last = match (act, op.form, op.code) {
            (Act::Entry(literal), _, LOP_SETLIST) => self.listed(literal, id, spot.whole().behind(), stands),
            (Act::Entry(literal), ..) => {
                let next = spot.whole().behind() + self.rooms[literal.index()];
                self.one_by_one(id, 1, next, stands)
            }
            (Act::Compound { read }, ..) => self.compound(id, read),
            // The first value, the limit and the step; the first is on top.
            (_, Form::For { numeric: true, .. }, _) => {
                for (index, &read) in plan.operands(op).iter().enumerate() {
                    let into = if index == 0 { Spot::new(LOOP - 1, id) } else { Spot::given(LOOP, id) };
                    self.give(read, into);
                }
                LOOP
            }
            (_, Form::For { .. }, _) => {
                let operands = plan.operands(op);
                for (index, &read) in operands.iter().enumerate() {
                    let several = ir.maker(read).is_some_and(|maker| ir.op(maker).writes.len() > 1);
                    let into = if several || index + 1 == LOOP { Spot::new(index, id) } else { Spot::given(LOOP, id) };
                    self.give(read, into);
                }
                LOOP
            }
            (_, Form::Restored(call), _) => self.restored(id, &ir.restored[call as usize], taken, stands),
            (_, _, LOP_NAMECALL) => {
                // Text in backticks is a call above the register of the text.
                let first = if self.is_text(id) { next } else { taken };
                self.give(plan.operands(op)[0], Spot::new(first, stands));
                self.in_a_row(id, 1, first + 2, stands)
            }
            (_, _, LOP_CALL | LOP_RETURN) => self.in_a_row(id, 0, taken, stands),
            // All parts have their registers before the first is worked out.
            (_, _, LOP_CONCAT) => {
                // `a .. (b .. c)` is one with that.
                let mut operands = plan.operands(op).to_vec();
                while let Some(inner) = operands.last().and_then(|&last| self.joins(last)) {
                    self.done[inner.index()] = true;
                    operands.pop();
                    operands.extend(plan.operands(ir.op(inner)));
                }
                let top = next + operands.len();
                for (index, &read) in operands.iter().enumerate() {
                    let into = if index + 1 == operands.len() { Spot::new(top - 1, stands) } else { Spot::given(top, stands) };
                    self.give(read, into);
                }
                top
            }
            // What holds the object takes the field.
            (_, _, LOP_MOVE) => {
                let read = plan.operands(op)[0];
                let choice = plan.choices.get(plan.chosen[read.index()].index()).filter(|_| given.is_none());
                self.give(read, choice.map_or(spot, |choice| self.below(choice.tree, spot)));
                next
            }
            (_, _, LOP_GETTABLEKS) if self.is_field(id) => {
                self.give(plan.operands(op)[0], spot.whole());
                next
            }
            // `not (a == b)`
            (_, _, LOP_NOT) if self.ir.maker(plan.operands(op)[0]).is_some_and(|of| self.equals(of)) => {
                self.give(plan.operands(op)[0], spot);
                next
            }
            (_, _, LOP_AND | LOP_OR) if !self.is_named(plan.operands(op)[1]) => {
                let [first, second] = Kept::Whole.sides(op.code == LOP_OR);
                self.choose(plan.operands(op)[0], spot.whole(), first);
                self.choose(plan.operands(op)[1], spot.whole(), second);
                spot.whole().behind()
            }
            _ => self.one_by_one(id, 0, next, stands),
        };
        self.need(last, stands);
    }

    /// A call put back: its function, then the arguments, of which the bytecode
    /// may have none that is a constant.
    fn restored(&mut self, id: OpId, call: &Restored, taken: usize, stands: OpId) -> usize {
        let operands = self.plan.operands(self.ir.op(id));
        let mut reads = operands[usize::from(matches!(call.callee, Callee::Made(_)))..].iter();
        for (index, argument) in call.arguments.iter().enumerate() {
            if matches!(argument, Place::Made { .. } | Place::Entered { .. })
                && let Some(&read) = reads.next()
            {
                self.give(read, Spot::new(taken + 1 + index, stands));
            }
        }
        taken + 1 + call.arguments.len()
    }

    /// `t[k] op= value`: the old value is where the new one goes.
    fn compound(&mut self, id: OpId, read: OpId) -> usize {
        let operands = self.plan.operands(self.ir.op(id));
        let mut next = 0;
        let (&value, places) = operands.split_last().expect("a store has a value");
        for &place in places.iter().filter(|&&place| !self.plan.variable[place.index()].known()) {
            self.give(place, Spot::new(next, id));
            next += 1;
        }
        self.done[read.index()] = true;
        let joined = self.joins(value).is_some();
        self.give(value, Spot::given(next + usize::from(joined), id));
        next + 1
    }

    /// `t.x, t.y = b, f(c)`: the places come first, then all the values before one
    /// is stored. `local x, y = b, c + 1`: the variables come first.
    fn assignment(&mut self, Multiple { stores, call }: Multiple, id: OpId) {
        let (ir, plan) = (self.ir, self.plan);
        let stores = &plan.stores[stores.range()];
        let is_place = |store: OpId| ir.op(store).writes.is_empty();
        let mut next = 0;
        for &store in stores.iter().filter(|&&store| is_place(store)) {
            let operands = plan.operands(ir.op(store));
            for &place in operands[..operands.len() - 1].iter().filter(|&&place| !plan.variable[place.index()].known()) {
                self.give(place, Spot::new(next, id));
                next += 1;
            }
            self.done[store.index()] = true;
        }
        if call.known() {
            self.values[ir.op(call).writes.start as usize] = Some(Spot::new(next, id));
            return;
        }
        let declares = |store: OpId| !is_place(store) && self.is_declared(ir.op(store).writes.start as usize, id);
        let declared = stores.iter().filter(|&&store| declares(store)).count();
        next += declared;
        for &store in stores {
            let op = ir.op(store);
            let into = match () {
                () if is_place(store) => Into::New,
                () if declared != 0 => Into::Given,
                () => Into::Variable,
            };
            let spot = Spot { taken: next, into, stands: id };
            if Multiple::makes(ir, store) {
                self.values[op.writes.start as usize] = Some(spot);
                continue;
            }
            self.done[store.index()] = true;
            let &value = plan.operands(op).last().expect("a store has a value");
            self.give(value, spot);
            next += usize::from(is_place(store) && !self.is_named(value));
        }
        self.need(next, id);
    }

    fn lists(&mut self) {
        let (ir, plan) = (self.ir, self.plan);
        for literal in &plan.literals {
            let entries = &plan.entries[literal.entries.range()];
            let items = |entry: OpId| match ir.op(entry) {
                op if op.code == LOP_SETLIST => op.reads.len() - 1 + usize::from(op.consumes.known()),
                _ => 0,
            };
            // `{ [1] = a, [2] = b }` is written as `{ a, b }`, if both are plain.
            let numbered = entries.iter().enumerate().all(|(at, &entry)| {
                let is_plain = |value| {
                    let read = ir.maker(value).is_some_and(|maker| ir.op(maker).code == LOP_GETTABLEKS);
                    self.is_named(value) || self.is_constant(value) || read
                };
                ir.op(entry).code == LOP_SETTABLEN
                    && usize::from(ir.word(entry).c) == at
                    && is_plain(plan.operands(ir.op(entry))[1])
            });
            let count = if numbered { entries.len() } else { entries.iter().map(|&entry| items(entry)).sum() };
            self.rooms.push(count.min(ITEMS));
        }
    }

    /// The items of one entry of a table that has its registers up to `table`.
    fn listed(&mut self, literal: LiteralId, id: OpId, table: usize, stands: OpId) -> usize {
        let op = self.ir.op(id);
        let (operands, top) = (&self.plan.operands(op)[1..], table + self.rooms[literal.index()]);
        // The last one of all has the whole room below it.
        let ends = self.plan.literal(literal).last() == Some(&id) && !op.consumes.known();
        for (index, &read) in operands.iter().enumerate() {
            let slot = table + index;
            let last = ends && index + 1 == operands.len() && slot + 1 != top;
            self.give(read, if last { Spot::given(top, stands) } else { Spot::new(slot, stands) });
        }
        if op.consumes.known() {
            self.packs[op.consumes.index()] = Some(Spot::new(table + operands.len(), stands));
        }
        top
    }

    /// The text an operation names.
    fn text(&self, id: OpId) -> Option<&[u8]> {
        match self.ir.constant(id) {
            Some(&Constant::String(text)) => self.program.string(text),
            _ => None,
        }
    }

    /// Whether what an operation names is written as in `t.name`, not `t["a b"]`.
    fn is_field(&self, id: OpId) -> bool {
        self.text(id).is_some_and(is_name)
    }

    /// Whether a call is text in backticks: `("a%*"):format(b)`.
    fn is_text(&self, id: OpId) -> bool {
        let op = self.ir.op(id);
        let operands = self.plan.operands(op);
        let object = self.ir.maker(operands[0]).filter(|_| !self.is_named(operands[0]) && !op.consumes.known());
        let Some(mut rest) = object.and_then(|object| self.text(object)) else { return false };
        let mut places = 0;
        while let Some(at) = rest.iter().position(|&byte| byte == b'%') {
            match rest.get(at + 1) {
                Some(b'*') => places += 1,
                Some(b'%') => {}
                _ => return false,
            }
            rest = &rest[at + 2..];
        }
        self.text(id) == Some(b"format") && places == operands.len() - 1
    }
}
