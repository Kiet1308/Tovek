//! Match a returning helper against the guarded assignment left at an
//! inline site. Compiler lines nominate the candidate. Two separate path
//! replays establish equal decisions, evaluations and the first result.

mod program;

use crate::{
    Assign, Block, Call, LValue, RValue, RcLocal, Statement, Traverse,
    deinline_safety::CaptureSafety,
};
use program::{Event, Value};
use rustc_hash::{FxHashMap, FxHashSet};

/// An owner's single compiler copy of a small returning helper.
pub struct Candidate {
    pub owner: usize,
    pub helper: usize,
    pub lines: Vec<u32>,
}

struct Target {
    proto: usize,
    object: usize,
    binding: RcLocal,
    parameters: usize,
    events: Vec<Event>,
}

fn solve(helper: &Target, site: &[Event]) -> Option<Vec<RcLocal>> {
    if helper.events.len() != site.len() {
        return None;
    }
    let mut args = vec![None; helper.parameters];
    let mut pair = |a: &Value, b: &Value| {
        if let Value::Formal(i) = a {
            let Value::Local(local) = b else { return false };
            args[*i].get_or_insert_with(|| local.clone()) == local
        } else {
            a == b
        }
    };
    for (a, b) in helper.events.iter().zip(site) {
        let same = match (a, b) {
            (Event::Compute(op, args), Event::Compute(other, actual)) => {
                op == other
                    && args.len() == actual.len()
                    && args.iter().zip(actual).all(|(a, b)| pair(a, b))
            }
            (Event::Test(a), Event::Test(b)) | (Event::Result(a), Event::Result(b)) => pair(a, b),
            (Event::Else, Event::Else) | (Event::End, Event::End) => true,
            _ => false,
        };
        if !same {
            return None;
        }
    }
    args.into_iter().collect()
}

struct Walk<'a> {
    safety: CaptureSafety,
    writes: FxHashMap<RcLocal, usize>,
    candidates: FxHashMap<usize, Vec<&'a Candidate>>,
    helpers: FxHashSet<usize>,
    active: Vec<Target>,
    claimed: FxHashSet<(usize, usize)>,
    fuel: usize,
}

impl Walk<'_> {
    fn declare(&mut self, statement: &Statement) {
        let Statement::Assign(assign) = statement else {
            return;
        };
        let ([LValue::Local(local)], [RValue::Closure(closure)]) =
            (&assign.left[..], &assign.right[..])
        else {
            return;
        };
        if !assign.prefix
            || self.writes.get(local) != Some(&1)
            || !self.safety.never_reassigned(local)
        {
            return;
        }
        let f = closure.function.lock();
        let Some(proto) = f.bytecode_proto_id else {
            return;
        };
        if !self.helpers.contains(&proto) || f.is_variadic || self.safety.reads_frames(&f.body.0) {
            return;
        }
        let Some((events, None)) = program::trace(&f.body.0, Some(&f.parameters), &self.safety)
        else {
            return;
        };
        self.active.push(Target {
            proto,
            binding: local.clone(),
            object: triomphe::Arc::as_ptr(&closure.function.0) as usize,
            parameters: f.parameters.len(),
            events,
        });
    }

    fn candidate(
        &mut self,
        item: &Statement,
        owner: usize,
        object: usize,
    ) -> Option<(RcLocal, Call)> {
        let candidates = self.candidates.get(&owner)?;
        let Statement::If(branch) = item else {
            return None;
        };
        let line = branch
            .node_origin
            .1
            .first()
            .or_else(|| crate::source_lines::value(&branch.condition).first())?;
        let relevant = |target: &&Target| {
            candidates.iter().any(|candidate| {
                target.proto == candidate.helper && candidate.lines.contains(&line)
            })
        };
        if !self.active.iter().any(|target| relevant(&target)) {
            return None;
        }
        self.fuel = self.fuel.checked_sub(1)?;
        let (events, Some(result)) =
            program::trace(std::slice::from_ref(item), None, &self.safety)?
        else {
            return None;
        };
        if !self.safety.register_of(&result, Some(object))
            || self.safety.closure_written(&result)
            || !self.safety.stable(&RValue::Local(result.clone()))
        {
            return None;
        }
        let mut matched = None;
        for target in self.active.iter().filter(relevant) {
            if target.binding == result || !self.safety.copies_agree_at(target.object, Some(object))
            {
                continue;
            }
            let Some(args) = solve(target, &events) else {
                continue;
            };
            if matched.is_some() {
                return None;
            }
            matched = Some((target, args));
        }
        let (target, args) = matched?;
        if !self.claimed.insert((owner, target.proto)) {
            return None;
        }
        let call = Call::inferred_helper(
            target.binding.clone(),
            target.proto,
            args.into_iter().map(RValue::Local).collect(),
        );
        Some((result, call))
    }

    fn block(&mut self, body: &mut Block, owner: usize, object: usize, depth: usize) {
        if self.fuel == 0 || depth >= 96 {
            return;
        }
        let outer = self.active.len();
        let mut replaced_declarations = Vec::new();
        for i in 0..body.0.len() {
            if let Some((result, call)) = self.candidate(&body[i], owner, object) {
                let mut assign = Assign::new(
                    vec![result.clone().into()],
                    vec![RValue::Select(call.into())],
                );
                if let Statement::If(old) = &body[i] {
                    assign.node_origin = old.node_origin.snapshot();
                }
                if i != 0
                    && matches!(&body[i - 1], Statement::Assign(decl) if decl.prefix
                    && decl.right.is_empty() && matches!(&decl.left[..], [LValue::Local(local)] if local == &result))
                {
                    assign.prefix = true;
                    replaced_declarations.push(i - 1);
                }
                body.0[i] = assign.into();
                continue;
            }
            let item = &body[i];
            item.traverse_rvalues_ref(&mut |value| {
                if let RValue::Closure(closure) = value {
                    let mut f = closure.function.lock();
                    if let Some(id) = f.bytecode_proto_id {
                        let address = triomphe::Arc::as_ptr(&closure.function.0) as usize;
                        self.block(&mut f.body, id, address, depth + 1);
                    }
                }
            });
            crate::functions::child_blocks(item, &mut |child| {
                self.block(child, owner, object, depth + 1)
            });
            self.declare(item);
        }
        for index in replaced_declarations.into_iter().rev() {
            body.0.remove(index);
        }
        self.active.truncate(outer);
    }
}

pub fn restore(body: &mut Block, main: usize, pairs: &[Candidate], relax_frames: bool) -> usize {
    if pairs.is_empty() || pairs.len() > 256 || !crate::functions::unshared(body) {
        return 0;
    }
    let safety = CaptureSafety::new(body);
    if !safety.complete()
        || safety.dynamic_environment()
        || safety.unresolved_debug_reference()
        || !relax_frames && safety.call_frames_untracked()
    {
        return 0;
    }
    let mut candidates = FxHashMap::<usize, Vec<_>>::default();
    for pair in pairs {
        candidates.entry(pair.owner).or_default().push(pair);
    }
    let mut walk = Walk {
        safety,
        candidates,
        writes: crate::expr_deinline::chunk_write_counts(body),
        helpers: pairs.iter().map(|p| p.helper).collect(),
        active: Vec::new(),
        claimed: FxHashSet::default(),
        fuel: 128,
    };
    walk.block(body, main, 0, 0);
    walk.claimed.len()
}
