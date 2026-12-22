//! Restore an entire inlined helper when all paths and all result positions
//! match a single immutable lexical declaration. Partial slices and unknown
//! operations remain available to the established structural de-inliners.

mod embedded;
mod evidence;
mod factories;
#[cfg(test)]
mod index_tests;
mod nested;
mod records;
mod registers;
mod select;
mod signature;
mod summary;

use super::super::{facts::Facts, ir::ProtoId};
use crate::deserializer::{chunk::Chunk, function::Function};
use ast::{Block, LValue, RValue, RcLocal, Statement};
use rustc_hash::FxHashSet;
use std::cell::OnceCell;
use summary::{Atom, Projection, Summary};

/// Bytecode relationships which can require a declaration to survive
/// lifting even without its debug name. These witnesses are disjoint:
/// factories create a child, register copies cannot create one.
struct Invocation {
    owner: usize,
    args: Vec<Atom>,
    eager: usize,
    evidence: evidence::Evidence,
}

#[derive(Default)]
pub(in crate::engine) struct RetainedCalls {
    enabled: bool,
    by_caller: rustc_hash::FxHashMap<usize, Invocation>,
    bindings: Vec<usize>,
}

impl RetainedCalls {
    pub(in crate::engine) fn find(facts: &Facts<'_>) -> Self {
        let mut found = Self::default();
        let chunk = &facts.chunk;
        if !(3..=4096).contains(&chunk.functions.len()) || chunk.version != 9 {
            return found;
        }
        factories::collect(chunk, &mut found);
        found.enabled = !chunk
            .string_table
            .iter()
            .any(|s| matches!(*s, b"debug" | b"traceback"));
        if found.enabled {
            registers::collect(facts, &mut found);
        }
        found.bindings.sort_unstable();
        found.bindings.dedup();
        found
    }

    fn retain(&mut self, caller: usize, site: Invocation) {
        self.bindings.extend([caller, site.owner]);
        self.by_caller.insert(caller, site);
    }

    pub(in crate::engine) fn keeps(&self, id: usize) -> bool {
        !self.bindings.is_empty() && self.bindings.binary_search(&id).is_ok()
    }

    fn owner(&self, id: usize) -> Option<usize> {
        self.by_caller.get(&id).map(|site| site.owner)
    }

    fn choice(&self, caller: usize, helper: usize, owner: usize) -> Option<Choice> {
        let site = self.by_caller.get(&caller)?;
        (site.owner == owner).then(|| Choice {
            helper,
            outputs: 1,
            eager: site.eager,
            read_after: None,
            args: site.args.clone(),
            evidence: site.evidence,
            projection: Projection::All,
        })
    }
}

struct Declaration {
    binder: u64,
    statement: usize,
    proto: ProtoId,
    summary: OnceCell<Option<Summary>>,
    omitted: OnceCell<Option<Summary>>,
    shape: OnceCell<signature::Shape>,
}

impl Declaration {
    fn summary(&self, chunk: &Chunk<'_>) -> Option<&Summary> {
        self.summary
            .get_or_init(|| Summary::read(self.proto, &chunk.functions[self.proto.index()]))
            .as_ref()
    }
}

struct Proposal {
    target: usize,
    calls: Vec<Choice>,
    candidates: Vec<usize>,
}

#[derive(Clone, Debug)]
struct Choice {
    helper: usize,
    outputs: usize,
    eager: usize,
    read_after: Option<summary::ReadAfter>,
    args: Vec<Atom>,
    evidence: evidence::Evidence,
    projection: Projection,
}

impl Choice {
    /// Called only after an observer has reserved a decision slot.
    fn explain(&self, prototype: usize) -> crate::engine::observe::HelperMatch {
        use crate::engine::observe::{HelperArgument, HelperMatch};
        let (evidence, embedded_pcs, child_prototype) = match self.evidence {
            evidence::Evidence::PrivateLine => ("private_line", None, None),
            evidence::Evidence::InnerParameter => ("inner_parameter", None, None),
            evidence::Evidence::EagerArguments => ("eager_arguments", None, None),
            evidence::Evidence::UnusedEffect => ("equivalent_unread_argument", None, None),
            evidence::Evidence::ArgumentSchedule => ("argument_schedule", None, None),
            evidence::Evidence::ResultCopy => ("reserved_result_copy", None, None),
            evidence::Evidence::Intermediate => ("retained_intermediate", None, None),
            evidence::Evidence::UnreadSchedule => ("reserved_unread_argument", None, None),
            evidence::Evidence::Embedded {
                start,
                end,
                child,
                by_capture,
            } => (
                if by_capture {
                    "closure_capture"
                } else {
                    "embedded_interval"
                },
                Some([start, end]),
                child.map(|p| p.index()),
            ),
        };
        HelperMatch {
            prototype,
            evidence,
            embedded_pcs,
            child_prototype,
            arguments: self
                .args
                .iter()
                .map(|&arg| match arg {
                    Atom::Argument(slot) => HelperArgument::Parameter { slot },
                    Atom::Snapshot(ordinal) => HelperArgument::Eager { ordinal },
                    Atom::Event(_) => HelperArgument::Unknown,
                    Atom::Boolean(_) | Atom::Number(_) | Atom::Nil | Atom::Text(_) => {
                        HelperArgument::Literal
                    }
                })
                .collect(),
            results: match (self.outputs, self.projection, embedded_pcs) {
                (0, _, _) => "discard",
                (_, Projection::First, _) => "first",
                (_, _, Some(_)) => "scalar",
                _ => "all",
            },
            retained_read_pc: self.read_after.map(|r| r.pc.index()),
        }
    }
}

fn binding(statement: &Statement) -> Option<(&RcLocal, &ast::Closure)> {
    let Statement::Assign(assign) = statement else {
        return None;
    };
    let ([LValue::Local(local)], [RValue::Closure(closure)]) =
        (&assign.left[..], &assign.right[..])
    else {
        return None;
    };
    (assign.prefix && closure.upvalues.is_empty()).then_some((local, closure))
}

fn declarations(body: &Block, facts: &Facts<'_>) -> Vec<Declaration> {
    let chunk = &facts.chunk;
    let mut unique = FxHashSet::default();
    let mut repeated = FxHashSet::default();
    let mut declarations = Vec::new();
    for (statement, item) in body.iter().enumerate() {
        let Some((local, closure)) = binding(item) else {
            continue;
        };
        let f = closure.function.lock();
        let Some(id) = f.bytecode_proto_id else {
            continue;
        };
        if !unique.insert(id) {
            repeated.insert(id);
            continue;
        }
        let Some(proto) = chunk.functions.get(id) else {
            continue;
        };
        let named = summary::eligible(proto)
            && f.name
                .as_ref()
                .is_some_and(|name| ast::valid_source_name(name));
        if f.closure_constant.is_none()
            || (!named && !facts.retained_calls().keeps(id))
            || f.parameters.len() != usize::from(proto.num_parameters)
        {
            continue;
        }
        declarations.push(Declaration {
            binder: local.stable_id(),
            statement,
            proto: ProtoId(id as u32),
            summary: OnceCell::new(),
            omitted: OnceCell::new(),
            shape: OnceCell::new(),
        });
    }
    declarations.retain(|d| !repeated.contains(&d.proto.index()));
    declarations
}

// Record only numeric identities. An observer never holds an AST node
// or invokes a solver, and never changes the order of the competitors.
struct Audit<'a> {
    report: Option<&'a mut crate::engine::observe::EngineReport>,
    declarations: &'a [Declaration],
}

impl Audit<'_> {
    fn decision(
        &mut self,
        target: usize,
        candidates: &[usize],
        calls: &[Choice],
        reason: &'static str,
    ) {
        if let Some(report) = &mut self.report {
            let proto = |i: usize| self.declarations[i].proto.index();
            report.helper(
                proto(target),
                candidates.iter().copied().map(proto),
                calls.iter().map(|c| c.explain(proto(c.helper))),
                reason,
            );
        }
    }
}

fn proposals(
    decls: &[Declaration],
    facts: &Facts<'_>,
    audit: &mut Audit<'_>,
    mut fuel: usize,
) -> Vec<Proposal> {
    let mut index = evidence::Index::default();
    let mut proposed = Vec::new();
    for (target, caller) in decls.iter().enumerate() {
        let candidates = (!facts.inlined[caller.proto.index()])
            .then(|| index.candidates(caller.proto, facts))
            .flatten();
        index.insert(target, caller, facts);
        let Some(mut candidates) = candidates else {
            if !facts.inlined[caller.proto.index()] {
                audit.decision(target, &[], &[], "nomination_budget");
            }
            continue;
        };
        let linked = facts.retained_calls().owner(caller.proto.index());
        if let Some(owner) = linked
            && let Some(helper) = decls[..target]
                .iter()
                .position(|d| d.proto.index() == owner)
            && let Err(at) = candidates.binary_search(&helper)
        {
            candidates.insert(at, helper);
        }
        if candidates.is_empty() {
            continue;
        }
        let c = &facts.chunk.functions[caller.proto.index()];
        let embedded = embedded::possible(c);
        let site = caller.summary(&facts.chunk);
        if site.is_none() && !embedded && linked.is_none() {
            audit.decision(target, &[], &[], "unsupported_summary");
            continue;
        };
        let request = site.map(signature::Shape::required);
        let before_read = site.and_then(|s| s.before_read.as_deref());
        let statement = before_read.map(|(effects, _)| signature::Shape::required(effects));
        candidates.retain(|&index| {
            let helper = &decls[index];
            if linked == Some(helper.proto.index()) {
                return true;
            }
            let shape = helper.shape.get_or_init(|| {
                signature::Shape::offered(&facts.chunk.functions[helper.proto.index()])
            });
            request.is_some_and(|s| shape.permits(s))
                || statement.is_some_and(|s| shape.permits(s))
                || embedded && embedded::eligible(&facts.chunk.functions[helper.proto.index()], c)
        });
        if candidates.is_empty() || candidates.len() > 32 {
            audit.decision(
                target,
                &[],
                &[],
                if candidates.is_empty() {
                    "incompatible_shape"
                } else {
                    "competition_budget"
                },
            );
            continue;
        }
        // Budget the complete competition before matching its first
        // participant. No prefix of an unresolved set may win.
        let Some(remaining) = fuel.checked_sub(candidates.len()) else {
            audit.decision(target, &candidates, &[], "search_budget");
            break;
        };
        fuel = remaining;
        let mut matches = candidates.iter().copied().filter_map(|helper| {
            let callee = &decls[helper];
            if let Some(choice) =
                facts
                    .retained_calls()
                    .choice(caller.proto.index(), helper, callee.proto.index())
            {
                return Some(choice);
            }
            let h = &facts.chunk.functions[callee.proto.index()];
            let solve = |pattern: &Summary| {
                let (site, read_after) = match (pattern.width(), before_read) {
                    (0, Some((effects, tail))) => (effects, Some(*tail)),
                    _ => (site?, None),
                };
                let prefix = pattern.prefix(site)?;
                let (args, evidence) = if let Some(args) =
                    pattern.solve(site, |slot| evidence::erased_argument(h, c, slot, prefix))
                {
                    let witness =
                        evidence::witness(facts, callee.proto, caller.proto, &args, prefix)?;
                    (args, witness)
                } else {
                    let args = evidence::unused_effect(
                        facts,
                        callee.proto,
                        caller.proto,
                        pattern,
                        site,
                        prefix,
                    )?;
                    (args, evidence::Evidence::UnusedEffect)
                };
                if read_after.is_some_and(|tail| {
                    !tail.outside(facts, callee.proto, caller.proto, &args, evidence)
                }) {
                    return None;
                }
                let projection = pattern.projection(site)?;
                pattern.certifies(&args, site).then_some(Choice {
                    helper,
                    outputs: site.width(),
                    eager: prefix.len(),
                    read_after,
                    args,
                    evidence,
                    projection,
                })
            };
            callee
                .summary(&facts.chunk)
                .and_then(solve)
                .or_else(|| {
                    callee
                        .omitted
                        .get_or_init(|| Summary::omitted(callee.proto, h))
                        .as_ref()
                        .and_then(solve)
                })
                .or_else(|| {
                    if !embedded {
                        return None;
                    }
                    embedded::candidate(helper, h, c, callee.proto, caller.proto)
                })
        });
        let calls = match matches.next() {
            Some(only) if matches.next().is_none() => vec![only],
            Some(_) => {
                audit.decision(target, &candidates, &[], "ambiguous_helper");
                continue;
            }
            None => {
                let Some(group) =
                    site.and_then(|s| select::pack(decls, target, &candidates, s, facts))
                else {
                    audit.decision(target, &candidates, &[], "no_unique_expansion");
                    continue;
                };
                group
            }
        };
        proposed.push(Proposal {
            target,
            calls,
            candidates,
        });
    }
    proposed
}

/// Removing an inlined interval retires its private aliases. An embedded
/// expression must not clear a different copy's unrelated debug interval.
fn restore_parameters(
    chunk: &Chunk<'_>,
    f: &Function,
    id: usize,
    parameters: &[RcLocal],
    removed: Option<(usize, usize)>,
) {
    for (slot, parameter) in parameters.iter().enumerate() {
        let Some(debug) = evidence::parameter(f, slot as u8) else {
            continue;
        };
        let Some(bytes) = chunk.string_table.get(debug.name_index - 1) else {
            continue;
        };
        let Ok(name) = std::str::from_utf8(bytes) else {
            continue;
        };
        if !ast::valid_source_name(name) {
            continue;
        }
        let mut local = parameter.0.lock();
        local.2.retain(|b| {
            !matches!(b.origin, ast::BindingOrigin::DebugLocal { prototype,start_pc,end_pc,.. }
          if prototype == id && removed.is_none_or(|span|span==(start_pc,end_pc)))
        });
        local.add_source_binding(ast::SourceBinding {
            name: name.into(),
            origin: ast::BindingOrigin::DebugLocal {
                prototype: id,
                register: slot as u8,
                start_pc: 0,
                end_pc: debug.end_pc,
            },
        });
    }
}

pub(in crate::engine) fn eligible(body: &Block, facts: &Facts<'_>) -> bool {
    body.len() >= 2 && facts.retained_calls().enabled
}

pub(in crate::engine) fn records(body: &mut Block, facts: &Facts<'_>) -> usize {
    records::restore(body, facts)
}

pub(in crate::engine) fn nested(body: &Block, facts: &Facts<'_>) -> usize {
    nested::restore(body, facts)
}

pub(in crate::engine) fn whole_functions(
    body: &mut Block,
    facts: &Facts<'_>,
    report: Option<&mut crate::engine::observe::EngineReport>,
) -> usize {
    let chunk = &facts.chunk;
    let decls = declarations(body, facts);
    if decls.len() < 2 {
        return 0;
    }
    let mut audit = Audit {
        report,
        declarations: &decls,
    };
    let proposed = proposals(&decls, facts, &mut audit, 512);
    if proposed.is_empty() || !ast::functions::unshared(body) {
        for p in &proposed {
            audit.decision(p.target, &p.candidates, &[], "shared_body");
        }
        return 0;
    }
    let used = proposed
        .iter()
        .flat_map(|p| p.calls.iter().map(|choice| choice.helper))
        .collect::<FxHashSet<_>>();
    let writes = ast::expr_deinline::chunk_write_counts(body);
    let mut count = 0;
    let mut removed_closure = false;
    for proposal in proposed {
        let mut refused =
            |reason| audit.decision(proposal.target, &proposal.candidates, &[], reason);
        // Do not simultaneously rewrite a helper needed by another proof.
        if used.contains(&proposal.target) {
            refused("overlapping_helper");
            continue;
        }
        let site = &decls[proposal.target];
        let Some((target, closure)) = binding(&body[site.statement]) else {
            refused("changed_binding");
            continue;
        };
        if target.stable_id() != site.binder || writes.get(target) != Some(&1) {
            refused("changed_binding");
            continue;
        }
        let mut caller = closure.function.lock();
        if caller.bytecode_proto_id != Some(site.proto.index())
            || caller.is_variadic
            || !caller.orphans.is_empty()
        {
            refused("changed_caller");
            continue;
        }
        let live_helper = |choice: &Choice| {
            let helper = &decls[choice.helper];
            let (local, child) = binding(&body[helper.statement])?;
            if helper.statement >= site.statement
                || helper.binder != local.stable_id()
                || writes.get(local) != Some(&1)
                || local == target
                || caller.parameters.contains(local)
                || std::ptr::eq(&*closure.function.0, &*child.function.0)
            {
                return None;
            }
            Some((local, child, helper.proto.index()))
        };
        if let [choice] = &proposal.calls[..]
            && let evidence::Evidence::Embedded {
                start,
                end,
                child: returned,
                ..
            } = choice.evidence
        {
            let Some((local, child, proto)) = live_helper(choice) else {
                refused("changed_binding");
                continue;
            };
            let pattern = child.function.lock();
            if pattern.bytecode_proto_id != Some(proto)
                || !embedded::replace(&mut caller, &pattern, local, proto, &choice.args, returned)
            {
                refused("changed_expression");
                continue;
            }
            restore_parameters(
                chunk,
                &chunk.functions[site.proto.index()],
                site.proto.index(),
                &caller.parameters,
                Some((start, end)),
            );
            ast::telemetry::count("calls_embedded", 1);
            removed_closure |= returned.is_some();
            count += 1;
            audit.decision(
                proposal.target,
                &proposal.candidates,
                &proposal.calls,
                "committed",
            );
            continue;
        }
        let Some(summary) = site.summary(chunk) else {
            refused("unsupported_summary");
            continue;
        };
        // Revalidate every participant against the same module revision.
        // Neither bindings nor producer events change until the last passes.
        let validated = proposal
            .calls
            .iter()
            .map(|choice| {
                let (local, function, proto) = live_helper(choice)?;
                if function.function.lock().bytecode_proto_id != Some(proto) {
                    return None;
                }
                let args = arguments(
                    &choice.args,
                    summary,
                    choice.eager,
                    &caller.parameters,
                    &chunk.string_table,
                )?;
                let read = match choice.read_after {
                    Some(tail) if proposal.calls.len() == 1 && choice.outputs == 0 => {
                        Some(tail.materialize(&caller.parameters, &chunk.string_table)?)
                    }
                    Some(_) => return None,
                    None => None,
                };
                Some((local.clone(), proto, args, read))
            })
            .collect::<Option<Vec<_>>>();
        let Some(validated) = validated else {
            refused("invalidated_expansion");
            continue;
        };
        let f = &chunk.functions[site.proto.index()];
        restore_parameters(chunk, f, site.proto.index(), &caller.parameters, None);
        let mut statements = Vec::with_capacity(validated.len());
        let mut results = Vec::with_capacity(summary.width());
        for (i, ((callee, proto, args, read), choice)) in
            validated.into_iter().zip(&proposal.calls).enumerate()
        {
            let call = ast::Call::inferred_helper(callee, proto, args);
            if choice.outputs == 0 {
                statements.push(call.into());
                results.extend(read);
            } else if i + 1 == proposal.calls.len() {
                results.push(match choice.projection {
                    Projection::All => call.into(),
                    Projection::First => RValue::Select(call.into()),
                });
            } else {
                // Only the last expression can deliver more than one value.
                let mut names = Vec::with_capacity(choice.outputs);
                for _ in 0..choice.outputs {
                    let result = RcLocal::default();
                    names.push(result.clone().into());
                    results.push(result.into());
                }
                let mut assign = ast::Assign::new(names, vec![call.into()]);
                assign.prefix = true;
                statements.push(assign.into());
            }
            let counter = match choice.evidence {
                evidence::Evidence::PrivateLine => "calls_private_line",
                evidence::Evidence::InnerParameter => "calls_inner_parameter",
                evidence::Evidence::EagerArguments => "calls_eager_arguments",
                evidence::Evidence::UnusedEffect => "calls_equivalent_unread_argument",
                evidence::Evidence::ArgumentSchedule => "calls_argument_schedule",
                evidence::Evidence::ResultCopy => "calls_reserved_result_copy",
                evidence::Evidence::Intermediate => "calls_retained_intermediate",
                evidence::Evidence::UnreadSchedule => "calls_reserved_unread_argument",
                evidence::Evidence::Embedded { .. } => {
                    unreachable!("embedded expression already committed")
                }
            };
            ast::telemetry::count(counter, 1);
            count += 1;
        }
        if !results.is_empty() {
            statements.push(ast::Return::new(results).into());
        }
        caller.body = Block(statements);
        audit.decision(
            proposal.target,
            &proposal.candidates,
            &proposal.calls,
            "committed",
        );
    }
    if removed_closure {
        // Release the disappeared child and its captures before any
        // ownership-sensitive downstream pass traverses the function set.
        ast::functions::refresh(body);
    }
    count
}

fn arguments(
    args: &[Atom],
    summary: &Summary,
    eager: usize,
    parameters: &[RcLocal],
    strings: &[&[u8]],
) -> Option<Vec<RValue>> {
    if !summary.replays_arguments(args, eager) {
        return None;
    }
    args.iter()
        .map(|&arg| {
            let Atom::Snapshot(index) = arg else {
                return arg.argument(parameters, strings);
            };
            summary.argument_value(index, parameters, strings)
        })
        .collect()
}

/// Limit the control-sensitive matcher to unique inline witnesses for
/// helpers with a guarded exit and a method dispatch.
pub(in crate::engine) fn guarded(body: &mut Block, facts: &Facts<'_>, relax_frames: bool) -> usize {
    use crate::{instruction::Instruction, op_code::OpCode::*};
    let Some(copies) = &facts.copies else {
        return 0;
    };
    let mut pairs = Vec::new();
    for (&(owner, helper), &count) in &copies.copies {
        let (owner, helper) = (owner as usize, helper as usize);
        if count != 1 || owner == helper || owner == facts.chunk.main {
            continue;
        }
        let Some(f) = facts.chunk.functions.get(helper) else {
            continue;
        };
        if f.num_upvalues == 0
            || f.num_parameters == 0
            || f.is_vararg
            || f.instructions.len() > 96
            || f.function_name == 0
        {
            continue;
        }
        let mut returns = 0;
        let mut method = false;
        for &op in &f.instructions {
            match op {
                Instruction::BC {
                    op_code: LOP_RETURN,
                    ..
                } => returns += 1,
                Instruction::BC {
                    op_code: LOP_NAMECALL,
                    ..
                } => method = true,
                _ => {}
            }
        }
        if !method || returns < 2 {
            continue;
        }
        let mut lines: Vec<_> = facts
            .source_lines(helper)
            .iter()
            .flatten()
            .copied()
            .filter(|&line| line != 0)
            .collect();
        lines.sort_unstable();
        lines.dedup();
        pairs.push(ast::deinline::guarded::Candidate {
            owner,
            helper,
            lines,
        });
    }
    ast::deinline::guarded::restore(body, facts.chunk.main, &pairs, relax_frames)
}
