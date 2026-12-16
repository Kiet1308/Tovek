//! Restore an entire inlined helper when all paths and all result positions
//! match a single immutable lexical declaration. Partial slices and unknown
//! operations remain available to the established structural de-inliners.

mod evidence;
mod records;
mod summary;

use super::super::{facts::Facts, ir::ProtoId};
use crate::deserializer::{chunk::Chunk, function::Function};
use ast::{Block, LValue, RValue, RcLocal, Statement};
use rustc_hash::FxHashSet;
use std::cell::OnceCell;
use summary::{Atom, Summary};

struct Declaration {
    statement: usize,
    proto: ProtoId,
    summary: OnceCell<Option<Summary>>,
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
    helper: usize,
    args: Vec<Atom>,
    evidence: evidence::Evidence,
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

fn declarations(body: &Block, chunk: &Chunk<'_>) -> Vec<Declaration> {
    let mut unique = FxHashSet::default();
    let mut repeated = FxHashSet::default();
    let mut declarations = Vec::new();
    for (statement, item) in body.iter().enumerate() {
        let Some((_, closure)) = binding(item) else {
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
        if f.closure_constant.is_none()
            || !summary::eligible(proto)
            || f.parameters.len() != usize::from(proto.num_parameters)
            || f.name
                .as_ref()
                .is_none_or(|name| !ast::valid_source_name(name))
        {
            continue;
        }
        declarations.push(Declaration {
            statement,
            proto: ProtoId(id as u32),
            summary: OnceCell::new(),
        });
    }
    declarations.retain(|d| !repeated.contains(&d.proto.index()));
    declarations
}

fn proposals(decls: &[Declaration], facts: &Facts<'_>) -> Vec<Proposal> {
    let mut index = evidence::Index::default();
    let mut proposed = Vec::new();
    let mut fuel = 512usize;
    for (target, caller) in decls.iter().enumerate() {
        let candidates = index.candidates(caller.proto, facts);
        index.insert(target, caller, facts);
        if facts.inlined[caller.proto.index()] {
            continue;
        }
        let Some(candidates) = candidates else {
            continue;
        };
        if candidates.is_empty() {
            continue;
        }
        let Some(remaining) = fuel.checked_sub(candidates.len()) else {
            break;
        };
        fuel = remaining;
        let Some(site) = caller.summary(&facts.chunk) else {
            continue;
        };
        let mut matches = candidates.into_iter().filter_map(|helper| {
            let callee = &decls[helper];
            let pattern = callee.summary(&facts.chunk)?;
            let args = pattern.solve(site)?;
            let evidence = evidence::witness(facts, callee.proto, caller.proto, &args)?;
            pattern.certifies(&args, site).then_some(Proposal {
                target,
                helper,
                args,
                evidence,
            })
        });
        if let Some(only) = matches.next()
            && matches.next().is_none()
        {
            proposed.push(only);
        }
    }
    proposed
}

/// Deleting a complete inlined interval also removes its private aliases.
/// Keep only the enclosing parameter's own debug lifetime on that binding.
fn restore_parameters(chunk: &Chunk<'_>, f: &Function, id: usize, parameters: &[RcLocal]) {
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
        local.2.retain(|b| !matches!(b.origin, ast::BindingOrigin::DebugLocal { prototype, .. } if prototype == id));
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
    let chunk = &facts.chunk;
    if chunk.functions.len() < 3
        || chunk.functions.len() > 4096
        || chunk.version != 9
        || body.len() < 2
        || facts.globals.dynamic_environment
        || facts.pc_count > ast::reconstruction_search::PC_LIMIT
        || chunk
            .string_table
            .iter()
            .any(|s| matches!(*s, b"debug" | b"traceback"))
    {
        return false;
    }
    true
}

pub(in crate::engine) fn records(body: &mut Block, facts: &Facts<'_>) -> usize {
    records::restore(body, facts)
}

pub(in crate::engine) fn whole_functions(body: &mut Block, facts: &Facts<'_>) -> usize {
    let chunk = &facts.chunk;
    let decls = declarations(body, chunk);
    if decls.len() < 2 {
        return 0;
    }
    let proposed = proposals(&decls, facts);
    if proposed.is_empty() || !ast::functions::unshared(body) {
        return 0;
    }
    let used = proposed.iter().map(|p| p.helper).collect::<FxHashSet<_>>();
    let writes = ast::expr_deinline::chunk_write_counts(body);
    let mut count = 0;
    for proposal in proposed {
        // Do not simultaneously rewrite a helper needed by another proof.
        if used.contains(&proposal.target) {
            continue;
        }
        let helper = &decls[proposal.helper];
        let site = &decls[proposal.target];
        if helper.statement >= site.statement {
            continue;
        }
        let Some((callee, function)) = binding(&body[helper.statement]) else {
            continue;
        };
        if writes.get(callee) != Some(&1)
            || function.function.lock().bytecode_proto_id != Some(helper.proto.index())
        {
            continue;
        }
        let Some((target, closure)) = binding(&body[site.statement]) else {
            continue;
        };
        if writes.get(target) != Some(&1) {
            continue;
        }
        let mut caller = closure.function.lock();
        if caller.bytecode_proto_id != Some(site.proto.index())
            || caller.is_variadic
            || !caller.orphans.is_empty()
            || caller.parameters.iter().any(|param| param == callee)
        {
            continue;
        }
        let Some(arguments) = proposal
            .args
            .iter()
            .map(|arg| arg.argument(&caller.parameters))
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        let f = &chunk.functions[site.proto.index()];
        restore_parameters(chunk, f, site.proto.index(), &caller.parameters);
        let call = ast::Call::inferred_helper(callee.clone(), helper.proto.index(), arguments);
        // The summary has one fixed arity on every exit. A bare tail call
        // therefore returns exactly those slots, including any trailing nil.
        caller.body = Block(vec![ast::Return::new(vec![call.into()]).into()]);
        let counter = match proposal.evidence {
            evidence::Evidence::PrivateLine => "calls_private_line",
            evidence::Evidence::InnerParameter => "calls_inner_parameter",
        };
        ast::telemetry::count(counter, 1);
        count += 1;
    }
    count
}
