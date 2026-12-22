//! `read`, `analysis` (the stage this replaces), `program`, `ssa` for time;
//! `ssa-check` (the oracle), `regions` (calls put back over any code), `native`
//! (ranges with and without names) for truth; `ir`, `holds`, `graph` to look at.

use super::Job;
use crate::{
    deserializer::chunk::Chunk,
    engine::{
        analysis,
        input::Input,
        program::Program,
        ssa::{self, ProtoId, Workspace, dump::dump, oracle},
    },
};

pub(super) fn run(mode: &str, job: &Job) -> Option<Result<String, String>> {
    let show: fn(&Chunk, u8) -> Result<String, String> = match mode {
        "read" => |_, _| Ok(String::new()),
        "analysis" => |chunk, _| Ok(old_analysis(chunk)),
        "program" => |chunk, key| {
            let program = Program::new(chunk, key, false);
            let shared = program.protos.iter().filter(|proto| proto.shares_lines).count();
            Ok(format!("{shared} of {} functions on lines of others\n", program.protos.len()))
        },
        "ssa" => |chunk, key| functions(chunk, key, |_, _| Ok(String::new())),
        "ssa-warm" => |chunk, key| {
            thread_local!(static WORK: std::cell::RefCell<Workspace> = Default::default());
            let program = Program::new(chunk, key, false);
            WORK.with_borrow_mut(|work| {
                for id in 0..chunk.functions.len() as u32 {
                    let ir = ssa::build(&program, ProtoId(id), &[], work).map_err(|fault| fault.reason)?;
                    work.recycle(ir);
                }
                Ok(String::new())
            })
        },
        "ssa-check" => |chunk, key| {
            functions(chunk, key, |_, ir| {
                oracle::check(ir, &chunk.functions[ir.proto as usize]).map(|()| String::new())
            })
        },
        "ir" => |chunk, key| functions(chunk, key, |_, ir| Ok(dump(ir))),
        "graph" => |chunk, key| functions(chunk, key, |_, ir| Ok(graph(ir))),
        "holds" => |chunk, key| Ok(holds(&Program::new(chunk, key, false))),
        "regions" => regions,
        "native" => return Some(native(job.bytecode, job.key)),
        _ => return None,
    };
    Some(job.chunk(show))
}

/// The stage `ssa` replaces, alone.
fn old_analysis(chunk: &Chunk) -> String {
    let mut workspace = analysis::Workspace::default();
    let refused = chunk.functions.iter().enumerate().filter(|(id, function)| {
        workspace.with_output(crate::engine::ir::ProtoId(*id as u32), function, |_| Ok(())).is_err()
    });
    refused.map(|(id, _)| format!("{id}\n")).collect()
}

/// Every function through `ssa::build` and then `show`.
pub(super) fn functions<'a>(
    chunk: &'a Chunk<'a>,
    key: u8,
    mut show: impl FnMut(&Program, &ssa::Ir) -> Result<String, String>,
) -> Result<String, String> {
    let program = Program::new(chunk, key, false);
    let mut workspace = Workspace::default();
    let mut out = String::new();
    for id in 0..chunk.functions.len() as u32 {
        let ir = ssa::build(&program, ProtoId(id), &[], &mut workspace)
            .map_err(|fault| format!("prototype {id}, pc {}: {}", fault.pc.0, fault.reason))?;
        out += &show(&program, &ir).map_err(|error| format!("prototype {id}: {error}"))?;
        workspace.recycle(ir);
    }
    Ok(out)
}

/// The function in each upvalue, and what else is known of it.
fn holds(program: &Program<'_>) -> String {
    let show = |id| {
        let slots = program.slots(ProtoId(id)).iter().enumerate();
        let held = |at| program.holds(ProtoId(id), at as u8);
        slots.map(|(at, slot)| format!("p{id} u{at} {:?} {slot:?}\n", held(at))).collect::<String>()
    };
    (0..program.protos.len() as u32).map(show).collect()
}

/// The blocks of a function as JSON, for a planner outside: the first word, the
/// last operation and its form, and the edges.
fn graph(ir: &ssa::Ir) -> String {
    let blocks = ir.blocks.iter().enumerate().map(|(at, block)| {
        let id = ssa::BlockId(at as u32);
        let last = ir.op(ir.end(id));
        let form = match last.form {
            ssa::Form::Boolean(_) => "boolean".into(),
            ssa::Form::For { step, .. } => format!("for {}", ir.op(step).block.0),
            ssa::Form::Step => "step".into(),
            _ => format!("{:?}", last.code),
        };
        let edges: Vec<_> = ir.successors(id).iter().map(|edge| edge.target.0).collect();
        format!("[{},{},{},\"{form}\",{edges:?}]", ir.ops[block.ops.start as usize].pc.0, block.live, last.pc.0)
    });
    format!("[{},[{}]]\n", ir.proto, blocks.collect::<Vec<_>>().join(","))
}

/// Which variable each value is, by the ranges of native code against those a
/// debugger gets: a chunk that has both tells them twice.
fn native(bytecode: &[u8], key: u8) -> Result<String, String> {
    let read = |named: bool| match Input::read(bytecode, key, Default::default()) {
        Ok(Input::Program(program)) => {
            let mut chunk = program.into_chunk();
            if !named {
                chunk.functions.iter_mut().for_each(|function| function.debug_locals.clear());
            }
            Some(chunk)
        }
        _ => return None,
    };
    let (Some(named), Some(plain)) = (read(true), read(false)) else { return Err("no program".into()) };
    let (named, plain) = (Program::new(&named, key, false), Program::new(&plain, key, false));
    let mut workspace = Workspace::default();
    let mut out = String::new();
    for id in 0..named.protos.len() as u32 {
        if named.ranges(ProtoId(id)).is_empty() || plain.ranges(ProtoId(id)).is_empty() {
            continue;
        }
        let a = ssa::build(&named, ProtoId(id), &[], &mut workspace).map_err(|fault| fault.reason)?;
        let b = ssa::build(&plain, ProtoId(id), &[], &mut workspace).map_err(|fault| fault.reason)?;
        for (at, (x, y)) in a.values.iter().zip(&b.values).enumerate() {
            let of = |ir: &ssa::Ir, value: &ssa::Value| value.range.known().then(|| ir.ranges[value.range.index()].end.0);
            let (known, found) = (of(&a, x), of(&b, y));
            let parameter = known == Some(a.code.len() as u32) && x.reg.0 < a.parameters;
            let verdict = match (known, found) {
                _ if parameter => continue,
                (None, None) => "temporary",
                (Some(x), Some(y)) if x == y => "variable",
                (Some(_), None) => "MISSED",
                (None, Some(_)) => "TAKEN",
                _ => "OTHER",
            };
            let line = a.maker(ssa::ValueId(at as u32)).map_or(0, |op| a.line(op));
            out += &format!("{verdict} p{id} v{at} r{} {:?} line {line}\n", x.reg.0, x.definition);
        }
        workspace.recycle(a);
        workspace.recycle(b);
    }
    Ok(out)
}

/// Regions of every function as restored calls.
fn regions(chunk: &Chunk, key: u8) -> Result<String, String> {
    let program = Program::new(chunk, key, false);
    let mut workspace = Workspace::default();
    let mut tried = 0;
    // Any numbers do, if they are the same next time.
    let mut random = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = |below: usize| {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        (random % below as u64) as u32
    };
    for (id, function) in chunk.functions.iter().enumerate() {
        let id = ProtoId(id as u32);
        let whole = ssa::build(&program, id, &[], &mut workspace).map_err(|fault| fault.reason)?;
        for _ in 0..12 {
            let start = next(whole.ops.len());
            let end = start + 1 + next(24);
            if end as usize >= whole.ops.len() {
                continue;
            }
            let Some(call) = oracle::region(&whole, ssa::OpId(start), ssa::OpId(end)) else { continue };
            tried += 1;
            let calls = [call];
            let cut = ssa::build(&program, id, &calls, &mut Workspace::default())
                .map_err(|fault| format!("{} at {} in {}: {:?}", fault.reason, fault.pc.0, id.0, calls[0]))?;
            oracle::compare_region(&whole, &cut, function).map_err(|error| format!("{error} in {}: {:?}", id.0, calls[0]))?;
        }
        workspace.recycle(whole);
    }
    Ok(format!("{tried}\n"))
}
