//! A value that a loop worked out, as Luau writes the loop out:
//! `0 + a[1] + a[2] + a[3]`. Each step takes the value of the one before, and
//! nothing else tells them apart but numbers that count.

use super::{alike::*, *};

/// Fewer steps are what anybody writes.
const STEPS: usize = 3;
/// So many operations one step may have.
const LENGTH: usize = 4;

/// What a statement works out: the operations that begin with the value of the
/// next in the list, the last one first.
struct Chain {
    spine: Vec<Id>,
    start: Id,
    /// So many statements above only hold what is worked out so far.
    above: usize,
}

struct Steps {
    chain: Chain,
    length: usize,
    counter: Option<Counter>,
    calls: Vec<Id>,
}

/// Whether a statement that comes next might be the end of such a loop.
pub(super) fn is_chain(tree: &Tree, stmt: Stmt) -> bool {
    let left = |id: Id| match tree.expr(id) {
        Expr::Binary { left, .. } => Some(left),
        _ => None,
    };
    let Some(first) = value(tree, stmt).and_then(left) else { return false };
    match tree.expr(first) {
        Expr::Binary { .. } => true,
        Expr::Local(local) => tree.stmts.last().and_then(|&above| holds(tree, above, local)).is_some_and(|value| left(value).is_some()),
        _ => false,
    }
}

/// The value a statement declares a variable with, and nothing else.
fn holds(tree: &Tree, stmt: Stmt, local: Local) -> Option<Id> {
    let Stmt::Declare { names, .. } = stmt else { return None };
    (names.len == 1 && tree.bindings[names.start as usize] == local).then(|| value(tree, stmt)).flatten()
}

/// The one value that a statement returns or stores in a variable.
fn value(tree: &Tree, stmt: Stmt) -> Option<Id> {
    let one = |list: List| (list.len == 1).then(|| tree.args[list.start as usize]);
    match stmt {
        Stmt::Return(values) => one(values),
        Stmt::Declare { names, values } if names.len == 1 => one(values),
        Stmt::Assign { targets, values } => {
            one(targets).filter(|&target| matches!(tree.expr(target), Expr::Local(_))).and_then(|_| one(values))
        }
        _ => None,
    }
}

/// A block with a loop in place of every value that one worked out.
pub(super) fn find_steps(tree: &mut Tree, closed: &mut Vec<Closed>, block: List, until: Id) -> Option<List> {
    // From the last one up: it has all the steps.
    let (last, first) = block.range().rev().find_map(|at| Some((at, steps(tree, block, until, at)?)))?;
    let mut found = Some(first);
    let mut made: Vec<(Stmt, Lines, Closed)> = Vec::new();
    let mut calls = Vec::new();
    let mut end = block.range().end;
    while end > block.start as usize {
        end -= 1;
        let at = end;
        let steps = if at < last { steps(tree, block, until, at) } else { found.take_if(|_| at == last) };
        let known = (tree.stmts[at], tree.lines_at(at), closed[at]);
        let Some(Steps { chain, length, counter, calls: given_up }) = steps else {
            made.push(known);
            continue;
        };
        calls.extend(given_up);
        end -= chain.above;
        let local = match known.0 {
            Stmt::Declare { names, .. } => tree.bindings[names.start as usize],
            Stmt::Assign { targets, .. } => match tree.expr(tree.args[targets.start as usize]) {
                Expr::Local(local) => local,
                _ => unreachable!("it was looked at"),
            },
            _ => {
                tree.locals.push(Variable { invented: true, register: u8::MAX, ..Variable::default() });
                Local(tree.locals.len() as u32 - 1)
            }
        };
        tree.locals[local.index()].assigned = true;
        tree.locals[local.index()].constant = false;
        let begins = add(tree, tree.expr(chain.start));
        let values = list(tree, &[begins]);
        let begin = if let Stmt::Assign { targets, .. } = known.0 {
            Stmt::Assign { targets, values }
        } else {
            tree.bindings.push(local);
            Stmt::Declare { names: List { start: tree.bindings.len() as u32 - 1, len: 1 }, values }
        };
        let target = add(tree, Expr::Local(local));
        let first = chain.spine[chain.spine.len() - length];
        let step = match tree.expr(first) {
            Expr::Binary { op, right, .. } if length == 1 => Stmt::Compound { op, target, value: right },
            _ => {
                tree.exprs[chain.start.index()] = Expr::Local(local);
                Stmt::Assign { targets: list(tree, &[target]), values: list(tree, &[first]) }
            }
        };
        let body = List { start: tree.stmts.len() as u32, len: 1 };
        tree.say(step, Lines::default());
        let Closed { span, .. } = known.2;
        closed.push(Closed { span, size: 1, leaves: false });
        let passes = chain.spine.len() / length;
        let turns = write_loop(tree, body, passes, counter);
        if let Stmt::Return(_) = known.0 {
            let gives = add(tree, Expr::Local(local));
            made.push((Stmt::Return(list(tree, &[gives])), known.1, known.2));
        }
        made.push((turns, Lines::default(), Closed { span, size: 2, leaves: false }));
        made.push((begin, Lines::default(), Closed { span, size: 1, leaves: false }));
    }
    made.reverse();
    Some(replace(tree, closed, made, calls))
}

fn steps(tree: &Tree, block: List, until: Id, at: usize) -> Option<Steps> {
    let chain = chain(tree, block, until, at)?;
    let spine = &chain.spine;
    let parts = |id: Id| match tree.expr(id) {
        Expr::Binary { op, right, .. } => (op, right),
        _ => unreachable!("only those are on the way"),
    };
    let fixed = |id: Id| matches!(tree.expr(id), Expr::Number(_) | Expr::String(_));
    for length in 1..=LENGTH {
        let steps = spine.len() / length;
        if steps < STEPS {
            return None;
        }
        if spine.len() % length != 0
            || steps > WRITTEN_OUT
            || (length..spine.len()).any(|at| parts(spine[at]).0 != parts(spine[at - length]).0)
        {
            continue;
        }
        // Three terms of a sum say nothing, but nobody adds them to 0, nor puts
        // texts together from the left. And what is made of constants alone reads
        // better in place.
        let begins = matches!(
            (parts(spine[0]).0, tree.expr(chain.start)),
            (Binary::Add, Expr::Number(0.0)) | (Binary::Mul, Expr::Number(1.0)) | (Binary::Concat, Expr::String(_))
        );
        if length == 1 && !begins || (0..length).all(|part| fixed(parts(spine[spine.len() - 1 - part]).1)) {
            continue;
        }
        let first = spine.len() - length;
        let found = counted(tree, steps, |alike, step| {
            (0..length).rev().all(|part| alike.values(parts(spine[first + part]).1, parts(spine[first - step * length + part]).1))
        });
        if let Some((counter, calls)) = found {
            return Some(Steps { length, counter, calls, chain });
        }
    }
    None
}

/// The operations a statement ends with, each the first operand of the next,
/// through variables that hold it for that alone.
fn chain(tree: &Tree, block: List, until: Id, at: usize) -> Option<Chain> {
    let mut spine = Vec::new();
    let mut held: Vec<Local> = Vec::new();
    let mut start = value(tree, tree.stmts[at])?;
    loop {
        match tree.expr(start) {
            Expr::Binary { op, left, .. } if !matches!(op, Binary::Equal | Binary::NotEqual | Binary::Less | Binary::LessEqual | Binary::Greater | Binary::GreaterEqual) => {
                spine.push(start);
                start = left;
            }
            Expr::Local(local) => {
                let above = (at - held.len()).checked_sub(1).filter(|&above| above >= block.start as usize);
                let variable = tree.locals[local.index()];
                let from = above.filter(|_| !variable.captured && !variable.assigned && variable.debug == 0).and_then(|above| {
                    holds(tree, tree.stmts[above], local).filter(|&value| matches!(tree.expr(value), Expr::Binary { .. }))
                });
                let Some(from) = from else { break };
                held.push(local);
                start = from;
            }
            _ => break,
        }
    }
    // Nothing else may read them, or the variable that is stored: a closure sees
    // what is in it after each step.
    let own = match tree.stmts[at] {
        Stmt::Assign { targets, .. } => match tree.expr(tree.args[targets.start as usize]) {
            Expr::Local(local) if tree.locals[local.index()].captured => return None,
            Expr::Local(local) => Some(local),
            _ => None,
        },
        _ => None,
    };
    let rights = spine.iter().filter_map(|&id| if let Expr::Binary { right, .. } = tree.expr(id) { Some(right) } else { None });
    let read = |local: &Local| rights.clone().chain([start]).any(|value| mentions(tree, List::EMPTY, value, &[*local]));
    let behind = List { start: at as u32 + 1, len: block.start + block.len - at as u32 - 1 };
    if own.iter().chain(&held).any(read) || !held.is_empty() && mentions(tree, behind, until, &held) {
        return None;
    }
    Some(Chain { spine, start, above: held.len() })
}
