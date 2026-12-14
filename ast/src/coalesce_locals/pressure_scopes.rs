//! Recover lexical scopes when several locals die together but one of the
//! declarations between them still has readers. Only a declaration moves.
//! Its initializer and every read and write stay in their original order.

use super::{LOCAL_LIMIT, for_each_reference, jumps, own_locals_exceed_limit};
use crate::{
    Assign, Block, If, LValue, Literal, LocalRw, RValue, RcLocal, Statement, Traverse, Upvalue,
};
use rustc_hash::{FxHashMap, FxHashSet};

struct Bound {
    at: usize,
    end: usize,
    width: usize,
    outside: Option<RcLocal>,
}

struct Run {
    start: usize,
    end: usize,
    saved: usize,
    exports: Vec<(usize, RcLocal)>,
}

impl Run {
    fn rank(&self, needed: usize) -> (usize, usize, usize) {
        (
            needed.saturating_sub(self.saved),
            self.exports.len(),
            self.end - self.start,
        )
    }

    fn apply(self, block: &mut Block) {
        let mut names = Vec::new();
        for (index, local) in self.exports.into_iter().rev() {
            let Statement::Assign(assign) = &mut block.0[index] else {
                unreachable!()
            };
            assign.prefix = false;
            names.push(LValue::Local(local));
        }
        let inner = block.0.drain(self.start..=self.end).collect();
        let scope = If::new(
            Literal::Boolean(true).into(),
            Block(inner),
            Block::default(),
        );
        block.0.insert(self.start, scope.into());
        if !names.is_empty() {
            let mut declaration = Assign::new(names, Vec::new());
            declaration.prefix = true;
            block.0.insert(self.start, declaration.into());
        }
    }
}

#[derive(Default)]
struct Constraints {
    copied: FxHashSet<RcLocal>,
    globals: FxHashSet<Vec<u8>>,
}

impl Constraints {
    fn of(block: &Block) -> Self {
        let mut info = Self::default();
        crate::functions::each_ref(block, |body| {
            body.any_statement(&mut |stmt| {
                stmt.traverse_rvalues_ref(&mut |value| match value {
                    RValue::Global(global) => {
                        info.globals.insert(global.0.to_vec());
                    }
                    RValue::Closure(closure) => {
                        for capture in &closure.upvalues {
                            if let Upvalue::Copy(local) = capture {
                                info.copied.insert(local.clone());
                            }
                        }
                    }
                    _ => {}
                });
                stmt.visit_lvalues(&mut |left| {
                    if let LValue::Global(global) = left {
                        info.globals.insert(global.0.to_vec());
                    }
                    true
                });
                false
            });
        });
        info
    }
}

fn height(stmts: &[Statement], mut active: usize) -> usize {
    let mut peak = active;
    for stmt in stmts {
        let child = match stmt {
            Statement::Assign(a) if a.prefix => {
                active += a.left.len();
                active
            }
            Statement::If(n) => {
                let left = height(&n.then_block.lock().0, active);
                let right = height(&n.else_block.lock().0, active);
                left.max(right)
            }
            Statement::While(n) => height(&n.block.lock().0, active),
            Statement::Repeat(n) => height(&n.block.lock().0, active),
            Statement::NumericFor(n) => height(&n.block.lock().0, active + 1),
            Statement::GenericFor(n) => height(&n.block.lock().0, active + n.res_locals.len()),
            _ => active,
        };
        peak = peak.max(child);
    }
    peak
}

fn choose(block: &Block, active: usize, tail: Option<&RValue>, info: &Constraints) -> Option<Run> {
    let n = block.0.len();
    if n < 2 || block.0.iter().any(jumps) {
        return None;
    }
    let mut first = FxHashMap::default();
    let mut last = FxHashMap::default();
    let mut names = FxHashMap::<String, RcLocal>::default();
    let mut clashes = FxHashSet::default();
    let mut reference = |i, local: &RcLocal| {
        if !first.contains_key(local) {
            first.insert(local.clone(), i);
            if let Some(name) = local.0.lock().0.clone() {
                if let Some(other) = names.insert(name, local.clone()) {
                    clashes.insert(other);
                    clashes.insert(local.clone());
                }
            }
        }
        last.insert(local.clone(), i);
    };
    for (i, stmt) in block.0.iter().enumerate() {
        for_each_reference(stmt, &mut |local| reference(i, local));
    }
    if let Some(condition) = tail {
        condition.visit_local_reads(&mut |local| {
            reference(n, local);
            true
        });
    }
    let mut declarations = Vec::new();
    let mut base = active;
    let mut peak = active;
    let mut heights = Vec::new();
    for (i, stmt) in block.0.iter().enumerate() {
        peak = peak.max(height(std::slice::from_ref(stmt), base));
        if peak <= LOCAL_LIMIT {
            heights.push(peak);
        }
        let Statement::Assign(a) = stmt else { continue };
        if !a.prefix {
            continue;
        }
        base += a.left.len();
        if peak > LOCAL_LIMIT {
            continue;
        }
        let outside = match a.left.as_slice() {
            [LValue::Local(l)]
                if a.right.len() == 1
                    && !a.compound
                    && !a.parallel
                    && first.get(l) == Some(&i)
                    && a.visit_local_reads(&mut |read| read != l)
                    && !info.copied.contains(l)
                    && !clashes.contains(l)
                    && !l
                        .0
                        .lock()
                        .0
                        .as_ref()
                        .is_some_and(|s| info.globals.contains(s.as_bytes())) =>
            {
                Some(l.clone())
            }
            _ => None,
        };
        let end = a
            .left
            .iter()
            .filter_map(|v| v.as_local().and_then(|l| last.get(l).copied()))
            .max()?;
        declarations.push(Bound {
            at: i,
            end,
            width: a.left.len(),
            outside,
        });
    }
    if peak <= LOCAL_LIMIT {
        return None;
    }
    let need = peak - LOCAL_LIMIT;
    let mut best: Option<Run> = None;
    // Only a declaration's last use can improve the choice. At most
    // LOCAL_LIMIT declarations precede the first overflowing statement.
    for bound in &declarations {
        let end = bound.end;
        if end >= heights.len() || end + 1 >= n {
            continue;
        }
        let mut exports = Vec::new();
        let mut saved = 0;
        for d in declarations.iter().rev() {
            if d.at > end {
                continue;
            }
            if d.end > end {
                let Some(l) = &d.outside else { break };
                exports.push((d.at, l.clone()));
                if heights[end] + exports.len() > LOCAL_LIMIT {
                    break;
                }
                continue;
            }
            saved += d.width;
            if saved <= exports.len() {
                continue;
            }
            let candidate = Run {
                start: d.at,
                end,
                saved,
                exports: exports.clone(),
            };
            if best
                .as_ref()
                .is_none_or(|previous| candidate.rank(need) < previous.rank(need))
            {
                best = Some(candidate);
            }
            if saved >= need {
                break;
            }
        }
    }
    best
}

fn reduce(block: &mut Block, mut active: usize, tail: Option<&RValue>, info: &Constraints) {
    if !own_locals_exceed_limit(&block.0, active) {
        return;
    }
    while let Some(run) = choose(block, active, tail, info) {
        run.apply(block);
    }
    for stmt in &mut block.0 {
        match stmt {
            Statement::Assign(a) if a.prefix => active += a.left.len(),
            Statement::If(n) => {
                reduce(&mut n.then_block.lock(), active, None, info);
                reduce(&mut n.else_block.lock(), active, None, info);
            }
            Statement::While(n) => reduce(&mut n.block.lock(), active, None, info),
            Statement::Repeat(n) => reduce(&mut n.block.lock(), active, Some(&n.condition), info),
            Statement::NumericFor(n) => reduce(&mut n.block.lock(), active + 1, None, info),
            Statement::GenericFor(n) => {
                reduce(&mut n.block.lock(), active + n.res_locals.len(), None, info)
            }
            _ => {}
        }
    }
}

pub(super) fn recover(body: &mut Block, parameters: usize) {
    let info = Constraints::of(body);
    reduce(body, parameters, None, &info);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Call, Closure, Function, Global, Local, Return};
    use by_address::ByAddress;
    use parking_lot::Mutex;
    use triomphe::Arc;

    fn named(s: &str) -> RcLocal {
        RcLocal::new(Local::new(Some(s.to_owned())))
    }

    fn declare(local: &RcLocal, value: RValue) -> Statement {
        let mut decl = Assign::new(vec![local.clone().into()], vec![value]);
        decl.prefix = true;
        decl.into()
    }

    fn holds(captures: Vec<Upvalue>, locals: &[&RcLocal]) -> RValue {
        Closure {
            function: ByAddress(Arc::new(Mutex::new(Function {
                body: Block(vec![
                    Return::new(locals.iter().map(|l| RValue::Local((*l).clone())).collect())
                        .into(),
                ]),
                ..Default::default()
            }))),
            upvalues: captures,
            node_origin: Default::default(),
        }
        .into()
    }

    fn crossing(copied: bool, conflict: bool) -> Block {
        let a = named("a");
        let b = named("b");
        let read = named("read");
        let c = named("c");
        let d = named("d");
        let call =
            |n| Call::new(Global::from("step").into(), vec![Literal::Number(n).into()]).into();
        let result = if copied {
            holds(vec![Upvalue::Copy(read.clone())], &[&read])
        } else {
            read.clone().into()
        };
        Block(vec![
            declare(
                &a,
                if conflict {
                    Global::from("read").into()
                } else {
                    call(1.0)
                },
            ),
            declare(&b, call(2.0)),
            declare(
                &read,
                holds(
                    vec![Upvalue::Ref(a.clone()), Upvalue::Ref(b.clone())],
                    &[&a, &b],
                ),
            ),
            Call::new(
                Global::from("log").into(),
                vec![a.clone().into(), b.clone().into()],
            )
            .into(),
            declare(&c, call(3.0)),
            declare(&d, call(4.0)),
            Return::new(vec![result, c.into(), d.into()]).into(),
        ])
    }

    #[test]
    fn a_forward_declaration_keeps_initializers_and_reference_captures_in_order() {
        let mut block = crossing(false, false);
        let base = LOCAL_LIMIT - 4;
        assert!(own_locals_exceed_limit(&block.0, base));
        recover(&mut block, base);
        assert!(!own_locals_exceed_limit(&block.0, base));
        let prefix = block.0[0].as_assign().unwrap();
        assert!(prefix.prefix && prefix.right.is_empty());
        let owner = prefix.left[0].as_local().unwrap();
        let scope = block.0[1].as_if().unwrap();
        assert!(scope.is_scope());
        {
            let body = scope.then_block.lock();
            let initializer = body.0[2].as_assign().unwrap();
            assert!(!initializer.prefix);
            assert_eq!(initializer.left[0].as_local(), Some(owner));
            let RValue::Closure(c) = &initializer.right[0] else {
                panic!()
            };
            assert!(matches!(
                c.upvalues.as_slice(),
                [Upvalue::Ref(_), Upvalue::Ref(_)]
            ));
        }
        let text = block.to_string();
        let mut end = 0;
        for value in ["step(1)", "step(2)", "log(a, b)", "step(3)", "step(4)"] {
            end += text[end..].find(value).expect("call order") + value.len();
        }
        recover(&mut block, base);
        assert_eq!(text, block.to_string());
    }

    #[test]
    fn a_copied_closure_or_an_earlier_global_keeps_its_declaration() {
        for (copied, conflict) in [(true, false), (false, true)] {
            let mut block = crossing(copied, conflict);
            let before = block.to_string();
            recover(&mut block, LOCAL_LIMIT - 4);
            assert_eq!(block.to_string(), before);
        }
    }

    #[test]
    fn an_initializer_reading_its_own_binding_must_stay_put() {
        let mut block = crossing(false, false);
        let read = block.0[2].as_assign().unwrap().left[0]
            .as_local()
            .unwrap()
            .clone();
        block.0[2] = declare(&read, read.clone().into());
        let text = block.to_string();
        recover(&mut block, LOCAL_LIMIT - 4);
        assert_eq!(block.to_string(), text);
    }

    #[test]
    fn no_change_within_budget_or_across_repeat_condition_reads() {
        let mut block = crossing(false, false);
        let text = block.to_string();
        recover(&mut block, LOCAL_LIMIT - 5);
        assert_eq!(block.to_string(), text);
        let a = block.0[0].as_assign().unwrap().left[0]
            .as_local()
            .unwrap()
            .clone();
        let tail = RValue::Local(a);
        let info = Constraints::of(&block);
        assert!(choose(&block, LOCAL_LIMIT - 4, Some(&tail), &info).is_none());
    }
}
