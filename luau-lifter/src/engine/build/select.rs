//! How conditions and chosen values read: `and`, `or`, `not` and `if`
//! expressions. Every rule here keeps what is evaluated, in which order, and
//! the value that comes out, also for NaN and for values that are neither
//! `true` nor `false`. What the plan says about control is done by now, so
//! nothing here looks at a jump.
//!
//! There is one way to negate. A condition is negated once, where it is
//! written, and nothing reduces it again behind that.

use super::*;

#[cfg(test)]
mod tests;

/// What becomes of a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Use {
    /// Only its truth counts.
    Test,
    Value,
}

/// How deep a negation goes into a condition before it stays outside.
const DEEP: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Chain {
    And,
    Or,
    Select,
}

/// What is left to do for a tree of nodes, the next on top. What a step makes
/// goes on the list of finished operands.
#[derive(Clone, Copy, Debug)]
enum Step {
    /// `within`: the chain it is an operand of, which takes in its own kind.
    Visit { node: NodeId, wanted: Use, within: Option<Chain> },
    /// The operands from here on are a chain.
    Join { chain: Chain, base: u32, wanted: Use },
    Negate(Use),
}

#[derive(Default)]
pub(in crate::engine) struct Scratch {
    steps: Vec<Step>,
    ready: Vec<Id>,
}

impl Builder<'_, '_> {
    /// A condition, or its negation.
    pub(super) fn condition(&mut self, node: NodeId, holds: bool) -> Id {
        // `local x = a and b  if x then`: the value is there already.
        if let Some((value, same)) = self.kept(node) {
            let value = self.chosen(value);
            return if same == holds { value } else { negate(self.tree, value, Use::Test, self.work.shape.no_nan) };
        }
        let id = self.nodes(node, Use::Test, false);
        if holds { id } else { negate(self.tree, id, Use::Test, self.work.shape.no_nan) }
    }

    /// The value of a choice.
    pub(super) fn choice(&mut self, id: ChoiceId) -> Id {
        use crate::op_code::OpCode::*;
        let Choice { tree, output, .. } = self.plan.choices[id.index()];
        let mut wanted = Use::Value;
        let mut operand = false;
        if !self.plan.variable[output.index()].known()
            && let Some(reader) = self.ir.ops.get(self.ir.value(output).reader.index())
        {
            match reader.code {
                LOP_JUMPIF | LOP_JUMPIFNOT | LOP_NOT if self.ir.value(output).joined == 0 => wanted = Use::Test,
                // `x + (c and 1 or 0)`: an operand of something larger reads
                // better without the words of an `if`.
                LOP_ADD | LOP_SUB | LOP_MUL | LOP_DIV | LOP_MOD | LOP_POW | LOP_IDIV | LOP_ADDK | LOP_SUBK | LOP_MULK
                | LOP_DIVK | LOP_MODK | LOP_POWK | LOP_IDIVK | LOP_SUBRK | LOP_DIVRK | LOP_CONCAT | LOP_MINUS => operand = true,
                _ => {}
            }
        }
        let id = self.nodes(tree, wanted, operand);
        if self.shares && self.is_late(output, id) {
            let yes = add(self.tree, Expr::True);
            let arms = list(self.tree, &[yes, id]);
            return add(self.tree, Expr::Select { arms, other: id });
        }
        id
    }

    /// `x >= low and x < high`: both ends of a range are asked of `x`. It is
    /// read by the comparison itself, whichever side it stands on.
    fn face_one_side(&mut self, operands: &[Id]) {
        let first = self.local_of(VarId(0));
        // The two sides, if they are own variables, and whether `left` is the less.
        let compared = |tree: &Tree, id: Id| match tree.expr(id) {
            Expr::Binary { op: op @ (Binary::Less | Binary::LessEqual | Binary::Greater | Binary::GreaterEqual), left, right } => {
                let own = |id| match tree.expr(id) {
                    Expr::Local(local) if local >= first => Some(local),
                    _ => None,
                };
                Some((own(left), own(right), matches!(op, Binary::Less | Binary::LessEqual)))
            }
            _ => None,
        };
        for pair in operands.windows(2) {
            let (Some(one), Some(other)) = (compared(self.tree, pair[0]), compared(self.tree, pair[1])) else { continue };
            // Turned, both have the same sense and so the other way.
            let turned = match (one, other) {
                _ if one.2 != other.2 => continue,
                ((Some(x), ..), (_, Some(y), _)) if x == y => pair[1],
                ((_, Some(x), _), (Some(y), ..)) if x == y => pair[0],
                _ => continue,
            };
            let Expr::Binary { op, left, right } = self.tree.expr(turned) else { unreachable!("a comparison") };
            let op = match op {
                Binary::Less => Binary::Greater,
                Binary::LessEqual => Binary::GreaterEqual,
                Binary::Greater => Binary::Less,
                _ => Binary::LessEqual,
            };
            self.tree.exprs[turned.index()] = Expr::Binary { op, left: right, right: left };
        }
    }

    /// Whether nothing is left of a choice but a variable that closures store
    /// in: `if true then x else x`. A choice reads it where it stands, `x`
    /// alone is read by the operation it is an operand of, behind all others.
    fn is_late(&self, output: ValueId, id: Id) -> bool {
        let Expr::Local(local) = self.tree.expr(id) else { return false };
        let own = local.0.checked_sub(self.local_of(VarId(0)).0);
        let shared = own.and_then(|own| self.plan.vars.get(own as usize)).is_some_and(|var| var.shared);
        let reader = self.ir.value(output).reader;
        !self.plan.variable[output.index()].known()
            && reader.known()
            && shared
            && !(self.ir.operands(reader).iter().position(|&read| read == output))
                .is_some_and(|index| self.ir.copies_operand(reader, index))
    }

    /// `not` a value, as a boolean.
    pub(super) fn negate(&mut self, id: Id) -> Id {
        negate(self.tree, id, Use::Value, self.work.shape.no_nan)
    }

    fn tested(&mut self, op: OpId, wanted: Use) -> Id {
        let id = self.test(op);
        if wanted == Use::Test { tested(self.tree, id) } else { id }
    }

    fn nodes(&mut self, root: NodeId, wanted: Use, operand: bool) -> Id {
        let no_nan = self.work.shape.no_nan;
        // Most are one test.
        let nodes = &self.plan.nodes;
        match nodes[root.index()] {
            Node::Test(op) => return self.tested(op, wanted),
            Node::Not(node) if let Node::Test(op) = nodes[node.index()] => {
                let id = self.tested(op, Use::Test);
                return negate(self.tree, id, wanted, no_nan);
            }
            _ => {}
        }
        let Scratch { mut steps, mut ready } = std::mem::take(&mut self.work.shape.select);
        steps.push(Step::Visit { node: root, wanted, within: None });
        while let Some(step) = steps.pop() {
            match step {
                Step::Visit { node, wanted, within } => {
                    let mut chain = |chain: Chain, wanted: Use| {
                        if within != Some(chain) {
                            steps.push(Step::Join { chain, base: ready.len() as u32, wanted });
                        }
                        Some(chain)
                    };
                    match self.plan.nodes[node.index()] {
                        Node::Test(op) => {
                            let id = self.tested(op, wanted);
                            ready.push(id);
                        }
                        Node::Value { value, .. } => {
                            let id = self.chosen(value);
                            self.mark_single(id);
                            ready.push(if wanted == Use::Test { tested(self.tree, id) } else { id });
                        }
                        Node::Not(node) => {
                            steps.push(Step::Negate(wanted));
                            steps.push(Step::Visit { node, wanted: Use::Test, within: None });
                        }
                        Node::And(left, right) => {
                            let within = chain(Chain::And, wanted);
                            steps.push(Step::Visit { node: right, wanted, within });
                            steps.push(Step::Visit { node: left, wanted, within });
                        }
                        Node::Or(left, right) => {
                            let within = chain(Chain::Or, wanted);
                            steps.push(Step::Visit { node: right, wanted, within });
                            steps.push(Step::Visit { node: left, wanted, within });
                        }
                        Node::Select(test, value, other) => {
                            let within = chain(Chain::Select, wanted);
                            steps.push(Step::Visit { node: other, wanted, within });
                            steps.push(Step::Visit { node: value, wanted, within: None });
                            steps.push(Step::Visit { node: test, wanted: Use::Test, within: None });
                        }
                    }
                }
                Step::Negate(wanted) => {
                    let id = ready.pop().expect("an operand");
                    ready.push(negate(self.tree, id, wanted, no_nan));
                }
                Step::Join { chain, base, wanted } => {
                    let base = base as usize;
                    let id = match chain {
                        Chain::Select => choose(self.tree, &mut ready, base, wanted, operand, no_nan),
                        _ => {
                            let and = chain == Chain::And;
                            decided(self.tree, &mut ready, base, and);
                            if wanted == Use::Test {
                                without_words(self.tree, &mut ready, base, and);
                            }
                            self.face_one_side(&ready[base..]);
                            join(self.tree, and, &ready[base..])
                        }
                    };
                    ready.truncate(base);
                    ready.push(id);
                }
            }
        }
        let id = ready.pop().expect("a value");
        self.work.shape.select = Scratch { steps, ready };
        id
    }
}

// ---- expressions

/// An expression made of others, which have the lines.
pub(super) fn add(tree: &mut Tree, expr: Expr) -> Id {
    tree.push(expr, Lines::default())
}

pub(super) fn list(tree: &mut Tree, ids: &[Id]) -> List {
    let start = tree.args.len() as u32;
    tree.args.extend_from_slice(ids);
    List { start, len: ids.len() as u32 }
}

/// Without the parentheses that take one result: an operand gives one anyway.
fn single(tree: &Tree, id: Id) -> Id {
    match tree.expr(id) {
        Expr::One(inner) if matches!(tree.expr(inner), Expr::Call { .. } | Expr::Method { .. } | Expr::VarArg) => inner,
        _ => id,
    }
}

/// What a constant is as a test. Only code nobody optimized tests one.
fn known_truth(tree: &Tree, id: Id) -> Option<bool> {
    match tree.expr(id) {
        Expr::True | Expr::Number(_) | Expr::Integer(_) | Expr::String(_) => Some(true),
        Expr::False | Expr::Nil => Some(false),
        _ => None,
    }
}

/// Takes the operands off a chain that say nothing whatever becomes of its
/// value: `true and a`, what stands behind `false and`, and the `true` of
/// `a == b and true`.
fn decided(tree: &Tree, ready: &mut Vec<Id>, base: usize, and: bool) {
    let mut kept = base;
    for at in base..ready.len() {
        let id = ready[at];
        ready[kept] = id;
        match known_truth(tree, id) {
            Some(truth) if truth == and && at + 1 != ready.len() => {}
            Some(truth) if truth != and => {
                kept += 1;
                break;
            }
            _ => kept += 1,
        }
    }
    ready.truncate(kept);
    if let [.., before, last] = ready[base..]
        && tree.expr(last) == if and { Expr::True } else { Expr::False }
        && is_boolean(tree, before)
    {
        ready.pop();
    }
}

/// What only its truth counts of: `a` of `a or false`, and of `not not a`.
fn tested(tree: &mut Tree, mut id: Id) -> Id {
    while let Expr::Unary { op: Unary::Not, value } = tree.expr(id)
        && let Expr::Unary { op: Unary::Not, value } = tree.expr(value)
    {
        id = value;
    }
    let (and, operands) = match tree.expr(id) {
        Expr::And(operands) => (true, operands),
        Expr::Or(operands) => (false, operands),
        _ => return id,
    };
    let mut kept = tree.list(operands).to_vec();
    without_words(tree, &mut kept, 0, and);
    if kept.len() == operands.len as usize { id } else { join(tree, and, &kept) }
}

/// Takes the operands off a test that decide nothing: `a or false`.
fn without_words(tree: &Tree, ready: &mut Vec<Id>, base: usize, and: bool) {
    let mut kept = base;
    for at in base..ready.len() {
        let id = ready[at];
        let says = match tree.expr(id) {
            Expr::True => and,
            Expr::False | Expr::Nil => !and,
            _ => false,
        };
        if !says || kept == base && at + 1 == ready.len() {
            ready[kept] = id;
            kept += 1;
        }
    }
    ready.truncate(kept);
}

/// `a and b and c`, or with `or`. An operand that is such a chain itself gives
/// its operands: the value is that of the last one evaluated either way.
pub(super) fn join(tree: &mut Tree, and: bool, operands: &[Id]) -> Id {
    if let &[one] = operands {
        return one;
    }
    let start = tree.args.len();
    for &id in operands {
        match tree.expr(id) {
            Expr::And(inner) if and => tree.args.extend_from_within(inner.range()),
            Expr::Or(inner) if !and => tree.args.extend_from_within(inner.range()),
            _ => {
                let id = single(tree, id);
                tree.args.push(id);
            }
        }
    }
    let all = List { start: start as u32, len: (tree.args.len() - start) as u32 };
    add(tree, if and { Expr::And(all) } else { Expr::Or(all) })
}

/// The value is `true` or `false`, whatever the operands are.
pub(super) fn is_boolean(tree: &Tree, id: Id) -> bool {
    boolean(tree, id, DEEP)
}

fn boolean(tree: &Tree, id: Id, deep: u32) -> bool {
    match tree.expr(id) {
        Expr::True | Expr::False | Expr::Unary { op: Unary::Not, .. } => true,
        Expr::Binary { op, .. } => is_comparison(op),
        Expr::And(list) | Expr::Or(list) => deep != 0 && tree.list(list).iter().all(|&id| boolean(tree, id, deep - 1)),
        _ => false,
    }
}

fn is_comparison(op: Binary) -> bool {
    use Binary::*;
    matches!(op, Equal | NotEqual | Less | LessEqual | Greater | GreaterEqual)
}

/// A name or a literal: reading it once more runs nothing and gives the same.
pub(super) fn is_plain(tree: &Tree, id: Id) -> bool {
    matches!(
        tree.expr(id),
        Expr::Nil | Expr::True | Expr::False | Expr::Number(_) | Expr::Integer(_) | Expr::String(_) | Expr::Vector(_) | Expr::Local(_)
    )
}

/// Nothing can hook the comparison with it.
pub(super) fn is_literal(tree: &Tree, id: Id) -> bool {
    matches!(tree.expr(id), Expr::Nil | Expr::True | Expr::False | Expr::Number(_) | Expr::Integer(_) | Expr::String(_))
}

/// The lines an expression and all of it carries, without those of a function
/// or table in it. Of one that has such a part and more than [`WALKED`] others
/// those of the first.
pub(super) fn lines_in(tree: &Tree, id: Id) -> Lines {
    match tree.expr_lines.get(id.index()) {
        None => Lines::default(),
        Some(lines) if !lines.reach.asks() => lines.reach.lines(),
        _ => {
            let mut lines = Lines::default();
            walk(tree, id, WALKED, |id| {
                lines.include(tree.lines_of(id));
                true
            });
            lines
        }
    }
}

/// How many parts an expression has, counted up to `most`.
pub(super) fn nodes(tree: &Tree, id: Id, most: u32) -> u32 {
    let mut count = 0;
    walk(tree, id, most, |_| {
        count += 1;
        true
    });
    count
}

/// Whether a value may read a variable: it does, holds a function, or is too
/// large to look through.
pub(super) fn may_read(tree: &Tree, id: Id, local: Local) -> bool {
    !walk(tree, id, WALKED, |id| !matches!(tree.expr(id), Expr::Function(_)) && tree.expr(id) != Expr::Local(local))
}

const WALKED: u32 = 200;

/// Looks at up to `most` parts of an expression until one says no. False if
/// one did or there are more.
fn walk(tree: &Tree, id: Id, most: u32, mut look: impl FnMut(Id) -> bool) -> bool {
    if matches!(tree.expr(id), Expr::Local(_) | Expr::Global(_) | Expr::String(_) | Expr::Number(_)) {
        return most != 0 && look(id);
    }
    let mut left = most;
    let mut open = Vec::with_capacity(16);
    open.push(id);
    while let Some(id) = open.pop() {
        if left == 0 || !look(id) {
            return false;
        }
        left -= 1;
        tree.operands(id, &mut |operand| open.push(operand));
    }
    true
}

/// `-0`, a literal with its sign, or a sum of such would do as well, but only
/// a number that is written there is seen to be no NaN.
fn is_number(tree: &Tree, id: Id) -> bool {
    match tree.expr(id) {
        Expr::Number(number) => !number.is_nan(),
        Expr::Integer(_) => true,
        Expr::Unary { op: Unary::Minus, value } => matches!(tree.expr(value), Expr::Number(number) if !number.is_nan()),
        _ => false,
    }
}

/// The comparison that holds exactly when this one does not. With a NaN
/// neither `a < b` nor `a >= b` holds.
fn opposite(tree: &Tree, id: Id, no_nan: bool) -> Option<Expr> {
    let Expr::Binary { op, left, right } = tree.expr(id) else { return None };
    let op = match op {
        Binary::Equal => Binary::NotEqual,
        Binary::NotEqual => Binary::Equal,
        Binary::Less => Binary::GreaterEqual,
        Binary::LessEqual => Binary::Greater,
        Binary::Greater => Binary::LessEqual,
        Binary::GreaterEqual => Binary::Less,
        _ => return None,
    };
    let exact = matches!(op, Binary::Equal | Binary::NotEqual) || no_nan || is_number(tree, left) && is_number(tree, right);
    exact.then_some(Expr::Binary { op, left, right })
}

/// Whether the negation says no more than the thing itself: `a ~= b` for
/// `a == b`, `x` for `not x`.
fn negates_simply(tree: &Tree, id: Id, wanted: Use, no_nan: bool, deep: u32) -> bool {
    match tree.expr(id) {
        Expr::True | Expr::False => true,
        Expr::And(list) | Expr::Or(list) => {
            deep != 0 && tree.list(list).iter().all(|&id| negates_simply(tree, id, wanted, no_nan, deep - 1))
        }
        Expr::Unary { op: Unary::Not, value } => wanted == Use::Test || is_boolean(tree, value),
        _ => opposite(tree, id, no_nan).is_some(),
    }
}

/// Whether `not a or not b` reads better than `not (a and b)`. It does not
/// where every operand gets parentheses of its own, `not (a < b)`.
fn distributes(tree: &Tree, operands: List, wanted: Use, no_nan: bool) -> bool {
    let operands = tree.list(operands);
    let short = |&id: &Id| {
        matches!(
            tree.expr(id),
            Expr::Local(_) | Expr::Global(_) | Expr::Field { .. } | Expr::Index { .. } | Expr::Call { .. } | Expr::Method { .. }
        )
    };
    operands.iter().any(|&id| negates_simply(tree, id, wanted, no_nan, DEEP)) || operands.len() <= 3 && operands.iter().all(short)
}

/// `not a`, or such alone: `not a or not b`.
pub(super) fn is_denied(tree: &Tree, id: Id) -> bool {
    let denied = |&id: &Id| matches!(tree.expr(id), Expr::Unary { op: Unary::Not, .. });
    match tree.expr(id) {
        Expr::And(list) | Expr::Or(list) => tree.list(list).iter().all(denied),
        _ => denied(&id),
    }
}

/// Whether every part of it says what is not so.
pub(super) fn is_negative(tree: &Tree, id: Id) -> bool {
    match tree.expr(id) {
        Expr::Unary { op: Unary::Not, .. } | Expr::Binary { op: Binary::NotEqual, .. } => true,
        Expr::And(list) | Expr::Or(list) => tree.list(list).iter().all(|&id| {
            matches!(tree.expr(id), Expr::Unary { op: Unary::Not, .. } | Expr::Binary { op: Binary::NotEqual, .. })
        }),
        _ => false,
    }
}

/// Whether a guard with the negation reads as well as the thing itself.
pub(super) fn negates_well(tree: &Tree, id: Id, no_nan: bool) -> bool {
    match tree.expr(id) {
        Expr::And(list) | Expr::Or(list) => distributes(tree, list, Use::Test, no_nan),
        Expr::Binary { .. } => opposite(tree, id, no_nan).is_some(),
        _ => true,
    }
}

/// Whether `not id` reads well as a value: `a ~= b`, `not x`.
pub(super) fn denies_well(tree: &Tree, id: Id, no_nan: bool) -> bool {
    match tree.expr(id) {
        Expr::And(_) | Expr::Or(_) => false,
        Expr::Unary { op: Unary::Not, .. } | Expr::Binary { .. } => negates_simply(tree, id, Use::Value, no_nan, 0),
        _ => true,
    }
}

/// `not id`. As a value it is `true` or `false`.
pub(super) fn negate(tree: &mut Tree, id: Id, wanted: Use, no_nan: bool) -> Id {
    negate_within(tree, id, wanted, no_nan, DEEP)
}

fn negate_within(tree: &mut Tree, id: Id, wanted: Use, no_nan: bool, deep: u32) -> Id {
    match tree.expr(id) {
        Expr::True => return add(tree, Expr::False),
        Expr::False | Expr::Nil => return add(tree, Expr::True),
        Expr::Unary { op: Unary::Not, value } if wanted == Use::Test || is_boolean(tree, value) => return value,
        Expr::And(operands) | Expr::Or(operands) if deep != 0 && distributes(tree, operands, wanted, no_nan) => {
            let and = matches!(tree.expr(id), Expr::And(_));
            let mut all = Vec::with_capacity(operands.len as usize);
            for at in operands.range() {
                let operand = tree.args[at];
                all.push(negate_within(tree, operand, wanted, no_nan, deep - 1));
            }
            return join(tree, !and, &all);
        }
        _ => {}
    }
    if let Some(opposite) = opposite(tree, id, no_nan) {
        return tree.push(opposite, tree.lines_of(id));
    }
    let value = single(tree, id);
    add(tree, Expr::Unary { op: Unary::Not, value })
}

/// The value of tests and values in turn and a last value: `ready[base..]`.
/// An `if` expression, unless one of its forms with `and` and `or` is exact and
/// says it shorter. From the last test up, since what a test chooses between
/// may be one value by then.
fn choose(tree: &mut Tree, ready: &mut Vec<Id>, base: usize, wanted: Use, operand: bool, no_nan: bool) -> Id {
    let mut other = single(tree, ready.pop().expect("a last value"));
    // Tests and values that stay an `if`, the last first.
    let kept = ready.len();
    let mut at = kept;
    while at > base {
        at -= 2;
        let (mut test, mut value) = (ready[at], single(tree, ready[at + 1]));
        if let Some(truth) = known_truth(tree, test) {
            if truth {
                other = value;
                ready.truncate(kept);
            }
            continue;
        }
        // `if x then b else false` for `if not x then false else b`: without
        // the `if` it would be `not not x and b`.
        if ready.len() == kept
            && wanted == Use::Value
            && tree.expr(value) == Expr::False
            && let Expr::Unary { op: Unary::Not, value: bare } = tree.expr(test)
            && !is_boolean(tree, bare)
        {
            (test, value, other) = (bare, other, value);
        }
        if ready.len() == kept
            && let Some(id) = without_if(tree, test, value, other, wanted, operand, no_nan)
        {
            other = id;
            continue;
        }
        ready.push(value);
        ready.push(test);
    }
    if ready.len() == kept {
        return other;
    }
    ready[kept..].reverse();
    if ready.len() - kept == 2
        && tree.expr(ready[kept + 1]) == Expr::Nil
        && tree.expr(other) != Expr::Nil
        && negates_simply(tree, ready[kept], Use::Test, no_nan, 0)
    {
        // The value first, nil as what is left.
        ready[kept] = negate(tree, ready[kept], Use::Test, no_nan);
        std::mem::swap(&mut ready[kept + 1], &mut other);
    }
    let arms = list(tree, &ready[kept..]);
    add(tree, Expr::Select { arms, other })
}

fn without_if(tree: &mut Tree, test: Id, value: Id, other: Id, wanted: Use, operand: bool, no_nan: bool) -> Option<Id> {
    let exact = wanted == Use::Test || is_boolean(tree, test);
    let (then, or) = (tree.expr(value), tree.expr(other));
    // `not x` gives `false` where the arm is taken.
    let bare = match tree.expr(test) {
        Expr::Unary { op: Unary::Not, value } => Some(value),
        _ => None,
    };
    let same = |tree: &Tree, a: Id, b: Id| match (tree.expr(a), tree.expr(b)) {
        // `0` and `-0` are equal and not the same.
        (Expr::Number(a), Expr::Number(b)) => a.to_bits() == b.to_bits(),
        (first, second) => is_plain(tree, a) && first == second,
    };
    match (then, or) {
        // `not a or nil` hides that there are two of them.
        (Expr::False | Expr::True, Expr::Nil) | (Expr::Nil, Expr::True) => return None,
        (Expr::False, Expr::True) => return Some(negate(tree, test, wanted, no_nan)),
        (Expr::True, Expr::False) if exact => return Some(test),
        (_, Expr::False) if exact => return Some(join(tree, true, &[test, value])),
        (Expr::True, _) if exact => return Some(join(tree, false, &[test, other])),
        (Expr::False, _) => {
            let test = negate(tree, test, wanted, no_nan);
            return Some(join(tree, true, &[test, other]));
        }
        (_, Expr::True) => {
            let test = negate(tree, test, wanted, no_nan);
            return Some(join(tree, false, &[test, value]));
        }
        _ => {}
    }
    if same(tree, test, value) || bare.is_some_and(|bare| same(tree, bare, other)) {
        // `if x then x else e`, `if not x then e else x`.
        let (first, last) = if bare.is_some() { (other, value) } else { (value, other) };
        return Some(join(tree, false, &[first, last]));
    }
    if same(tree, test, other) {
        return Some(join(tree, true, &[test, value]));
    }
    if let Some(bare) = bare.filter(|&bare| same(tree, bare, value)) {
        return Some(join(tree, true, &[bare, other]));
    }
    // `if c then b or e else e`.
    if let Expr::Or(list) = then
        && let [rest @ .., last] = tree.list(list)
        && same(tree, *last, other)
    {
        let first = if let &[one] = rest {
            one
        } else {
            let rest = List { start: list.start, len: list.len - 1 };
            add(tree, Expr::Or(rest))
        };
        let first = join(tree, true, &[test, first]);
        return Some(join(tree, false, &[first, other]));
    }
    // Neither is ever `false` or nil.
    let chosen = match then {
        Expr::String(_) => true,
        Expr::Number(_) | Expr::Integer(_) => operand,
        _ => false,
    };
    chosen.then(|| {
        let first = join(tree, true, &[test, value]);
        join(tree, false, &[first, other])
    })
}
