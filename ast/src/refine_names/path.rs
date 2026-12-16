//! Name a hierarchy walk only when the loop itself establishes the
//! relationship between a parent, the visited instance and a path.
//! All observations use binding identities from this final graph.

use super::{Candidate, Graph, as_call, local_id, report_witness, string};
use crate::{Block, RValue, RcLocal, Select, Statement};

#[derive(Clone, Copy)]
pub(super) struct Walk {
    receiver: u64,
    root: u64,
    path: Option<u64>,
    timeout: Option<u64>,
    segment: Option<u64>,
    temporary: Option<u64>,
}

fn assigned(statement: &Statement) -> Option<(u64, &RValue, bool)> {
    let Statement::Assign(a) = statement else {
        return None;
    };
    let ([left], [right]) = (&a.left[..], &a.right[..]) else {
        return None;
    };
    (!a.compound && !a.parallel).then_some((left.as_local()?.stable_id(), right, a.prefix))
}

/// Look only in the adjacent run of declarations. Each such run belongs
/// to at most one loop, even in blocks with thousands of sibling loops.
fn initializer(previous: &[Statement], id: u64) -> Option<&RValue> {
    for statement in previous.iter().rev() {
        let (declared, value, true) = assigned(statement)? else {
            return None;
        };
        if id == declared {
            return Some(value);
        }
    }
    None
}

fn split(value: &RValue) -> Option<u64> {
    let (RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call))) = value else {
        return None;
    };
    let [separator] = &call.arguments[..] else {
        return None;
    };
    if call.method != "split"
        || !(string(separator).is_some_and(|s| !s.is_empty())
            || matches!(separator, RValue::Local(_)))
    {
        return None;
    }
    local_id(&call.value)
}

/// One step reassigns the very receiver used for the lookup. The result
/// can also be a distinct local, checked for nil before the reassignment.
struct Step {
    index: usize,
    receiver: u64,
    key: u64,
    temporary: Option<u64>,
    timeout: Option<u64>,
}

impl Step {
    fn of(body: &Block, index: usize) -> Option<Self> {
        let (target, right, declared) = assigned(&body[index])?;
        let (RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call))) = right else {
            return None;
        };
        let timeout = match (call.method.as_str(), call.arguments.as_slice()) {
            ("FindFirstChild" | "WaitForChild", [_]) => None,
            ("WaitForChild", [_, seconds]) => local_id(seconds),
            _ => return None,
        };
        let receiver = local_id(&call.value)?;
        let key = local_id(&call.arguments[0])?;
        let temporary = if target == receiver && !declared {
            None
        } else {
            if !declared
                || !body[index + 1..].iter().take(2).any(|s| {
                    matches!(assigned(s),Some((place,value,false))
                    if place == receiver && local_id(value) == Some(target))
                })
            {
                return None;
            }
            Some(target)
        };
        Some(Self {
            index,
            receiver,
            key,
            temporary,
            timeout,
        })
    }
}

impl Walk {
    pub(super) fn observe(
        previous: &[Statement],
        body: &Block,
        variables: &[RcLocal],
        iterable: &[RValue],
    ) -> Option<Self> {
        if !matches!(previous.last(), Some(Statement::Assign(a)) if a.prefix) {
            return None;
        }
        let mut steps = (0..body.len()).filter_map(|i| Step::of(body, i));
        let step = steps.next()?;
        if steps.next().is_some() {
            return None;
        }
        let root = local_id(initializer(previous, step.receiver)?)?;
        let (path, segment) = match (variables, iterable) {
            // A bare collection may still carry the VM's two nil fillers.
            ([_index, name], [collection, padding @ ..])
                if name.stable_id() == step.key
                    && padding.len() <= 2
                    && padding
                        .iter()
                        .all(|v| matches!(v, RValue::Literal(crate::Literal::Nil))) =>
            {
                let source = match local_id(collection) {
                    Some(id) => initializer(previous, id)?,
                    None => collection,
                };
                (Some(split(source)?), None)
            }
            ([index], []) => {
                let call = as_call(initializer(&body[..step.index], step.key)?)?;
                if !matches!(&*call.value,RValue::Global(g) if g.0==b"select")
                    || !matches!(&call.arguments[..],[RValue::Local(counter),RValue::VarArg(_)] if counter==index)
                {
                    return None;
                }
                (None, Some(step.key))
            }
            _ => return None,
        };
        Some(Self {
            receiver: step.receiver,
            root,
            path,
            timeout: step.timeout,
            segment,
            temporary: step.temporary,
        })
    }
}

impl Graph {
    pub(super) fn apply_walks(&mut self) {
        for w in std::mem::take(&mut self.walks) {
            let Some(object) = self.nodes.get(&w.receiver) else {
                continue;
            };
            if object.kind != "local"
                || object.writes != 2
                || object.ambiguous_owner
                || object.ref_capture
                || !self.immutable(w.root)
                || self.nodes[&w.root].kind != "parameter"
                || w.temporary.is_some_and(|id| !self.immutable(id))
                || w.segment.is_some_and(|id| !self.immutable(id))
                || w.path.is_some_and(|p| p == w.root || !self.immutable(p))
            {
                continue;
            }
            for (id, name) in [
                (Some(w.root), "parent"),
                (Some(w.receiver), "instance"),
                (w.path, "path"),
                (w.timeout, "timeout"),
                (w.segment, "name"),
            ] {
                let Some(id) = id else { continue };
                if id != w.receiver && !self.immutable(id) {
                    continue;
                }
                if self.nodes[&id].source_protected {
                    continue;
                }
                self.candidate(
                    id,
                    Candidate {
                        name: name.into(),
                        priority: 92,
                        reason: "hierarchy_walk",
                        witness: report_witness(self.options.emit_report, || {
                            format!(
                                "b{} follows child names starting at b{}",
                                w.receiver, w.root
                            )
                        }),
                        from_binding: (id != w.receiver).then_some(w.receiver),
                    },
                );
            }
        }
    }
}
