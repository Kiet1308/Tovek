//! Which functions are one object wherever and how often they are made, and
//! which a new one each time: `==`, a key, a list of handlers tell.
//!
//! From `-O1` on Luau makes one object of a function that takes nothing but
//! constants and variables of the script that nothing stores into. Where the
//! bytecode makes a new one every time, the source had some variable there
//! that changes, and the output may have lost that: two stores became one
//! value, or the variable of a loop was another name for one outside. Then one
//! of the variables is declared first and stored into behind that: `local tag`
//! and `tag = 7`. For Luau it changes, and so the function is new.
//!
//! With full debug information a constant is a variable like others: Luau puts
//! it into the function and gives it the variable too, if its code names it.
//!
//! Where the bytecode has one object at several places of a function, that has
//! a name above all of them.

use super::*;

/// Luau copies functions that cost no more, whatever they are given.
const COPIED: usize = 25;

/// Gives each function that stands at several places a variable.
pub(super) fn once(tree: &mut Tree, again: &mut Vec<FnId>) {
    again.sort_unstable();
    again.dedup();
    let mut added = Vec::new();
    for &function in again.iter() {
        let places = (0..tree.exprs.len()).filter(|&at| tree.exprs[at] == Expr::Function(function));
        let places: Vec<Id> = places.map(|at| Id(at as u32)).collect();
        let count = |stmt: usize| {
            let mut count = 0;
            visit(tree, vec![Part::Stmt(stmt)], false, &mut |id, _| count += usize::from(places.contains(&id)));
            count
        };
        let mut body = tree.functions[tree.functions[function.index()].parent.index()].body;
        let above = loop {
            let Some(at) = body.range().find(|&at| count(at) != 0) else { break None };
            // Into the one block that has all of them.
            let all = count(at) == places.len();
            let inner = blocks(tree, tree.stmts[at]).into_iter().find(|inner| all && inner.range().map(count).sum::<usize>() == places.len());
            match inner {
                Some(inner) => body = inner,
                None => break Some(at),
            }
        };
        let Some(above) = above.filter(|_| places.len() > 1) else { continue };
        let local = Local(tree.locals.len() as u32);
        tree.locals.push(Variable { register: u8::MAX, ..Variable::default() });
        places.iter().for_each(|place| tree.exprs[place.index()] = Expr::Local(local));
        let value = tree.add(Expr::Function(function));
        tree.args.push(value);
        tree.bindings.push(local);
        let last = |all: usize| List { start: all as u32 - 1, len: 1 };
        added.push((above, Stmt::Declare { names: last(tree.bindings.len()), values: last(tree.args.len()) }));
    }
    if !added.is_empty() {
        added.sort_by_key(|new| new.0);
        tree.insert(&added);
    }
}

/// `top`: the variables of the script are the first ones. `holds`: beside
/// [`Tree::locals`], the one function each ever holds.
pub(super) fn keep(program: &Program, tree: &mut Tree, top: usize, holds: &[FnId]) {
    if !program.optimized {
        return;
    }
    let made = |tree: &Tree, function: &Function| {
        let home = ProtoId(tree.functions[function.parent.index()].proto);
        program.function(home).instructions.get(function.pc as usize).map(|word| word.code)
    };
    let full = program.chunk.functions.iter().any(|function| function.has_debug_info);
    // By function: whether Luau makes one object of it as the output stands.
    let mut one = vec![true; tree.functions.len()];
    let mut apart: Vec<Local> = Vec::new();
    let mut named = Vec::new();
    // What stands in a loop of the script: words, and variables.
    let mut looped = None;
    // Variables of functions the bytecode has one object of.
    let mut fixed = None;
    // Methods, and with private members all that stands in them, are always new.
    let mut in_class = vec![false; if tree.classes.is_empty() { 0 } else { tree.functions.len() }];
    for method in (0..tree.classes.len() as u32).flat_map(|class| tree.methods(class)) {
        if let Expr::Function(method) = tree.expr(method) {
            in_class[method.index()] = true;
        }
    }
    for at in 1..tree.functions.len() {
        let function = tree.functions[at];
        if !in_class.is_empty() {
            in_class[at] |= !tree.first_classes && in_class[function.parent.index()];
            if in_class[at] {
                one[at] = false;
                continue;
            }
        }
        let takes = function.captures.range();
        let keeps = |&local: &Local| {
            // One without a name is a class for its private members alone.
            let Some(&Variable { assigned, constant, class, .. }) = tree.locals.get(local.index()) else { return false };
            let held = holds.get(local.index()).filter(|held| held.index() < one.len());
            assigned
                // The first line of the script stores a nil in it.
                || tree.first_classes && class != 0
                || !constant
                    && local.index() >= top
                    && held.is_none_or(|held| held.index() != at && !one[held.index()])
        };
        if let Some(kept) = tree.bindings[takes.clone()].iter().copied().find(keeps) {
            // A call that was put back takes the function it calls, and maybe
            // nothing is left that changes. With lines only what the compiler
            // copied is a call, and it copies it again.
            let calls = !tree.restored.is_empty() && tree.expr_lines.is_empty() && function.parent != FnId(0);
            let mut changes = !calls || made(tree, &function) != Some(LOP_NEWCLOSURE);
            if !changes {
                let outside = |local: &Local| {
                    let holder = holds.get(local.index()).and_then(|held| tree.functions.get(held.index()));
                    tree.bindings[takes.clone()].contains(local) || holder.is_some_and(|held| held.parent.index() < at)
                };
                visit(tree, vec![Part::Block(function.body)], true, &mut |id, expr| {
                    changes = changes || match expr {
                        Expr::Local(local) => outside(&local) && keeps(&local),
                        Expr::Call { .. } => tree.restored.binary_search_by_key(&id, |call| call.0).is_ok_and(|call| {
                            tree.functions.get(tree.restored[call].1.index()).is_some_and(|called| {
                                tree.bindings[called.captures.range()].iter().any(keeps) && cost(tree, called.body) <= COPIED
                            })
                        }),
                        _ => false,
                    };
                });
            }
            one[at] = false;
            if !changes {
                named.push((FnId(at as u32), kept));
            }
            continue;
        }
        if takes.is_empty() {
            continue;
        }
        if made(tree, &function) != Some(LOP_NEWCLOSURE) || tree.bindings[takes.clone()].contains(&NO_LOCAL) {
            continue;
        }
        let (words, inside) = looped.get_or_insert_with(|| (folded::loops(program), in_loops(tree)));
        let turns = |&local: &Local| !tree.locals[local.index()].constant && inside.binary_search(&local).is_ok();
        if tree.bindings[takes.clone()].iter().any(turns) {
            one[at] = false;
            continue;
        }
        let around = words.partition_point(|around| around.1 < function.pc as usize);
        if function.parent == FnId(0) && words.get(around).is_none_or(|around| function.pc as usize <= around.0) {
            continue;
        }
        let fixed = fixed.get_or_insert_with(|| {
            let shared = tree.functions[1..].iter().filter(|other| made(tree, other) == Some(LOP_DUPCLOSURE));
            let mut fixed: Vec<Local> = shared.flat_map(|other| &tree.bindings[other.captures.range()]).copied().collect();
            fixed.sort_unstable();
            fixed
        });
        let mut said = Vec::new();
        visit(tree, vec![Part::Block(function.body)], true, &mut |_, expr| {
            if let Expr::Local(local) = expr {
                said.push(local);
            }
        });
        // Constants of a function or a loop, with a name.
        let own = |local: &&Local| {
            tree.locals[local.index()].constant && (local.index() >= top || inside.binary_search(local).is_ok())
        };
        let own: Vec<Local> = tree.bindings[takes.clone()].iter().filter(own).filter(|_| full).copied().collect();
        if let Some(&first) = own.first() {
            if !own.iter().any(|local| said.contains(local)) {
                named.push((FnId(at as u32), first));
            }
            one[at] = false;
            continue;
        }
        let slots = program.slots(ProtoId(function.proto));
        // What is exported as a function or a class never changes.
        let changes = tree.bindings[takes].iter().zip(slots);
        let changes = changes.filter(|(local, _)| fixed.binary_search(local).is_err() && !tree.locals[local.index()].exported);
        // One that its code names, that changed in the source, and rather no
        // function.
        let best = changes.max_by_key(|(local, slot)| {
            let free = holds.get(local.index()).is_none_or(|held| held.index() >= one.len());
            (said.contains(local), slot.root.is_some_and(|root| root.shared), free)
        });
        if let Some((&local, _)) = best {
            if !said.contains(&local) {
                named.push((FnId(at as u32), local));
            }
            tree.locals[local.index()].assigned = true;
            tree.locals[local.index()].constant = false;
            apart.push(local);
            one[at] = false;
        }
    }
    if apart.is_empty() && named.is_empty() {
        return;
    }
    let mut added = Vec::new();
    for at in 0..tree.stmts.len() {
        let Stmt::Declare { names, values } = tree.stmts[at] else { continue };
        if values.is_empty() || !tree.bindings[names.range()].iter().any(|local| apart.contains(local)) {
            continue;
        }
        let targets: Vec<Id> = names.range().map(|name| tree.add(Expr::Local(tree.bindings[name]))).collect();
        let targets = {
            tree.args.extend(&targets);
            List { start: tree.args.len() as u32 - names.len, len: names.len }
        };
        added.push((at, Stmt::Declare { names, values: List::EMPTY }));
        tree.say_instead(at, Stmt::Assign { targets, values });
    }
    // Luau folded what the function did with the variable, all of it: then
    // nothing but this says that it has one.
    for (function, local) in named {
        let value = tree.add(Expr::Local(local));
        tree.args.push(value);
        tree.bindings.push(Local(tree.locals.len() as u32));
        tree.locals.push(Variable { register: u8::MAX, ..Variable::default() });
        let last = |all: usize| List { start: all as u32 - 1, len: 1 };
        let says = Stmt::Declare { names: last(tree.bindings.len()), values: last(tree.args.len()) };
        let body = tree.functions[function.index()].body;
        if body.is_empty() {
            tree.functions[function.index()].body = List { start: tree.stmts.len() as u32, len: 1 };
            tree.say(says, Lines::default());
        } else {
            added.push((body.start as usize, says));
        }
    }
    added.sort_by_key(|new| new.0);
    tree.insert(&added);
}

/// What a copy of some code costs Luau at the most, loops aside.
fn cost(tree: &Tree, body: List) -> usize {
    let mut cost = 0;
    let mut open = vec![body];
    while let Some(body) = open.pop() {
        cost += 2 * body.range().len();
        open.extend(tree.block(body).iter().flat_map(|&stmt| blocks(tree, stmt)));
    }
    visit(tree, vec![Part::Block(body)], false, &mut |_, expr| {
        cost += match expr {
            Expr::Table { items } => 10 + items.range().len(),
            Expr::Function(_) => 10,
            Expr::Call { count, .. } | Expr::Method { count, .. } => 4 + usize::from(count),
            Expr::Select { arms, .. } => arms.range().len(),
            Expr::Field { .. } | Expr::Index { .. } | Expr::Global(_) | Expr::Unary { .. } | Expr::Binary { .. } => 1,
            Expr::And(list) | Expr::Or(list) => list.range().len(),
            _ => 0,
        };
    });
    cost
}

/// The variables that live in a loop of the script.
fn in_loops(tree: &Tree) -> Vec<Local> {
    let mut inside = Vec::new();
    let mut open = vec![(tree.functions[0].body, false)];
    while let Some((body, turns)) = open.pop() {
        for &stmt in tree.block(body) {
            let mut turns = turns;
            match stmt {
                Stmt::Declare { names, .. } if turns => inside.extend(&tree.bindings[names.range()]),
                Stmt::Count { local, .. } => inside.push(local),
                Stmt::Each { names, .. } => inside.extend(&tree.bindings[names.range()]),
                _ => {}
            }
            turns |= matches!(stmt, Stmt::While { .. } | Stmt::Repeat { .. } | Stmt::Count { .. } | Stmt::Each { .. });
            open.extend(blocks(tree, stmt).into_iter().map(|inner| (inner, turns)));
        }
    }
    inside.sort_unstable();
    inside
}

/// The blocks right inside a statement.
fn blocks(tree: &Tree, stmt: Stmt) -> Vec<List> {
    match stmt {
        Stmt::If { arms, other } => tree.arms[arms.range()].iter().map(|arm| arm.body).chain([other]).collect(),
        Stmt::While { body, .. }
        | Stmt::Repeat { body, .. }
        | Stmt::Count { body, .. }
        | Stmt::Each { body, .. }
        | Stmt::Do(body) => vec![body],
        _ => Vec::new(),
    }
}

pub(super) enum Part {
    Block(List),
    Stmt(usize),
    Expr(Id),
}

/// Calls `look` with every expression in some parts of the tree. `functions`:
/// also with those in functions there.
pub(super) fn visit(tree: &Tree, mut open: Vec<Part>, functions: bool, look: &mut impl FnMut(Id, Expr)) {
    let all = |list: List| tree.list(list).iter().copied().map(Part::Expr);
    while let Some(part) = open.pop() {
        match part {
            Part::Block(body) => open.extend(body.range().map(Part::Stmt)),
            Part::Stmt(at) => {
                let stmt = tree.stmts[at];
                open.extend(blocks(tree, stmt).into_iter().map(Part::Block));
                match stmt {
                    Stmt::Declare { values, .. } | Stmt::Return(values) | Stmt::Each { values, .. } => open.extend(all(values)),
                    Stmt::Assign { targets, values } => open.extend(all(targets).chain(all(values))),
                    Stmt::Compound { target, value, .. } => open.extend([target, value].map(Part::Expr)),
                    Stmt::Call(id) | Stmt::While { test: id, .. } | Stmt::Repeat { until: id, .. } => open.push(Part::Expr(id)),
                    Stmt::If { arms, .. } => open.extend(tree.arms[arms.range()].iter().map(|arm| Part::Expr(arm.test))),
                    Stmt::Count { from, to, step, .. } => {
                        open.extend([from, to, step].into_iter().filter(|&id| id != NONE).map(Part::Expr));
                    }
                    Stmt::Break | Stmt::Continue | Stmt::Do(_) => {}
                }
            }
            Part::Expr(id) => {
                let expr = tree.expr(id);
                look(id, expr);
                match expr {
                    Expr::Function(function) if functions => open.push(Part::Block(tree.functions[function.index()].body)),
                    _ => tree.operands(id, &mut |operand| open.push(Part::Expr(operand))),
                }
            }
        }
    }
}
