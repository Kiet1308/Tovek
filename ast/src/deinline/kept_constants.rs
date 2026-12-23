//! Constant arguments a copied helper's closure captures.
//!
//! Luau folds a constant argument where the helper's body reads it, and
//! loads it into a register of its own for a closure capturing it:
//!
//! ```lua
//! local name = "Level"
//! fetch(player, "Level"):andThen(function(value) show(name, value) end)
//! ```
//!
//! for `initStat(player, "Level")`. The declaration stands for no statement
//! of the helper, so it is out of the tree while copies are matched, and a
//! closure capturing it matches as one capturing the constant
//! (`unify_closure`). The declarations closures still need go back after.

use rustc_hash::FxHashMap;

use super::{count_local_reads, declared_by_source, nested_blocks};
use crate::{functions, Assign, Block, LValue, Literal, RValue, RcLocal, Statement, Upvalue};

pub(crate) type Kept = FxHashMap<RcLocal, Literal>;

/// `local v = <constant>`, as the source did not declare it.
fn constant(statement: &Statement) -> Option<(&RcLocal, &Literal)> {
    let Statement::Assign(assign) = statement else { return None };
    match (assign.left.as_slice(), assign.right.as_slice()) {
        ([LValue::Local(local)], [value @ RValue::Literal(literal)])
            if assign.prefix && !assign.parallel && !declared_by_source(local, value, None) => Some((local, literal)),
        _ => None,
    }
}

/// Whether the statements after `local`'s declaration use it only as a copy
/// the closures in the first of them capture. `last`: the last of them that
/// mentions it at all, if any.
fn captured_only(after: &[Statement], local: &RcLocal, last: Option<usize>) -> bool {
    let Some(at) = after.iter().position(|statement| constant(statement).is_none()) else { return false };
    let holder = &after[at];
    let (mut captured, mut other) = (false, false);
    functions::values(holder, &mut |value| match value {
        RValue::Local(read) => other |= read == local,
        RValue::Closure(closure) => for upvalue in &closure.upvalues {
            match upvalue {
                Upvalue::Copy(copied) => captured |= copied == local,
                Upvalue::Ref(shared) => other |= shared == local,
            }
        },
        _ => {}
    });
    // Nothing past the holder mentions it: no need to look there.
    let reach = if last.is_none_or(|last| last <= at) { &after[..=at] } else { after };
    captured && !other
        && nested_blocks(holder).next().is_none()
        && (reach.len() == at + 1 || !super::local_queries::reads(&after[at + 1..], local))
        && reach.iter().all(|statement| crate::LocalRw::visit_local_writes(statement, &mut |written| written != local))
}

/// The index of the last statement of `statements` that mentions each local,
/// in its nested blocks and captures too: one walk, where asking after each
/// declaration walked the rest of the block each time.
fn last_mentions(statements: &[Statement]) -> FxHashMap<RcLocal, usize> {
    fn record(statement: &Statement, at: usize, last: &mut FxHashMap<RcLocal, usize>) {
        let mut note = |local: &RcLocal| { last.insert(local.clone(), at); true };
        crate::LocalRw::visit_local_reads(statement, &mut note);
        crate::LocalRw::visit_local_writes(statement, &mut note);
        functions::child_blocks(statement, &mut |child| for nested in &child.0 { record(nested, at, last) });
    }
    let mut last = FxHashMap::default();
    for (at, statement) in statements.iter().enumerate() {
        record(statement, at, &mut last);
    }
    last
}

/// Take the declarations out of `body` and the functions below it.
pub(super) fn take(body: &mut Block) -> Kept {
    fn find(block: &Block, kept: &mut Kept) {
        let mut last = None;
        for (index, statement) in block.0.iter().enumerate() {
            if let Some((local, literal)) = constant(statement)
                && captured_only(&block.0[index + 1..], local,
                    last.get_or_insert_with(|| last_mentions(&block.0)).get(local).and_then(|&at: &usize| at.checked_sub(index + 1)))
            {
                kept.insert(local.clone(), literal.clone());
            }
            functions::child_blocks(statement, &mut |child| find(child, kept));
        }
    }
    fn remove(block: &mut Block, kept: &Kept) {
        block.0.retain(|statement| constant(statement).is_none_or(|(local, _)| !kept.contains_key(local)));
        for statement in &block.0 {
            nested_blocks(statement).for_each(|child| remove(&mut child.lock(), kept));
        }
    }
    let mut kept = Kept::default();
    functions::each_ref(body, |body| find(body, &mut kept));
    if !kept.is_empty() {
        functions::each(body, |body, _| remove(body, &kept));
    }
    kept
}

/// Put the declarations closures of `body` need back, right before them.
pub(super) fn restore(body: &mut Block, kept: &Kept) {
    fn block(body: &mut Block, kept: &Kept) {
        let mut index = 0;
        while index < body.0.len() {
            let mut needed: Vec<RcLocal> = Vec::new();
            functions::closures(&body.0[index], &mut |closure| for upvalue in &closure.upvalues {
                let (Upvalue::Copy(local) | Upvalue::Ref(local)) = upvalue;
                if kept.contains_key(local) && !needed.contains(local) {
                    needed.push(local.clone());
                }
            });
            for local in needed {
                let mut declaration = Assign::new(vec![local.clone().into()], vec![kept[&local].clone().into()]);
                declaration.prefix = true;
                body.0.insert(index, declaration.into());
                index += 1;
            }
            nested_blocks(&body.0[index]).for_each(|child| block(&mut child.lock(), kept));
            index += 1;
        }
    }
    if !kept.is_empty() {
        functions::each(body, |body, _| block(body, kept));
    }
}

#[cfg(test)]
mod tests {
    use super::{restore, take};
    use crate::{Assign, Block, Call, Closure, Function, Global, Literal, Local, RValue, RcLocal, Statement, Upvalue};
    use triomphe::Arc;

    fn declare(local: &RcLocal) -> Statement {
        let mut assign = Assign::new(vec![local.clone().into()], vec![Literal::String(b"Level".to_vec()).into()]);
        assign.prefix = true;
        assign.into()
    }

    fn call(arguments: Vec<RValue>) -> Statement {
        Call::new(Global::from("f").into(), arguments).into()
    }

    #[test]
    fn only_a_constant_captured_by_the_next_statement_leaves_and_comes_back() {
        for (upvalue, read, taken) in [(true, false, true), (false, false, false), (true, true, false)] {
            let local = RcLocal::new(Local::new(Some("name".to_string())));
            let capture = if upvalue { Upvalue::Copy(local.clone()) } else { Upvalue::Ref(local.clone()) };
            let closure = RValue::Closure(Closure {
                node_origin: Default::default(),
                function: by_address::ByAddress(Arc::new(parking_lot::Mutex::new(Function::default()))),
                upvalues: vec![capture],
            });
            let mut block = Block(vec![declare(&local), call(vec![closure]), call(if read { vec![local.clone().into()] } else { vec![] })]);
            let before = block.to_string();
            let kept = take(&mut block);
            assert_eq!(kept.contains_key(&local), taken);
            assert_eq!(block.0.len(), if taken { 2 } else { 3 });
            restore(&mut block, &kept);
            assert_eq!(block.to_string(), before);
        }
    }
}
