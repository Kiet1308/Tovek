//! `decide`: every function planned. `plan`: the operations with what is said
//! of each; `plan+calls` with the calls put back. With `+plain`: in the plain style. `truth`: how often a chunk with
//! recorded variables is planned the same without them.

use super::Job;
use crate::{
    deserializer::chunk::Chunk,
    engine::{
        calls,
        decide::{self, *},
        program::Program,
        ssa::{self, *},
    },
};
use std::{collections::BTreeMap, fmt::Write, sync::Mutex};

/// What `truth` found: how often, and the first places.
static SEEN: Mutex<BTreeMap<String, (usize, Vec<String>)>> = Mutex::new(BTreeMap::new());

pub(super) fn report() -> Option<String> {
    let seen = std::mem::take(&mut *SEEN.lock().expect("the counts"));
    let rows = seen.iter().map(|(what, (count, at))| format!("  {count:7}  {what}   {}\n", at.join("; ")));
    (!seen.is_empty()).then(|| rows.collect())
}

fn note(what: String, at: impl FnOnce() -> String) {
    let mut seen = SEEN.lock().expect("the counts");
    let (count, places) = seen.entry(what).or_default();
    *count += 1;
    if places.len() < 12 {
        places.push(at());
    }
}

pub(super) fn run(mode: &str, job: &Job) -> Option<Result<String, String>> {
    let (mode, style) = mode.strip_suffix("+plain").map_or((mode, Style::Readable), |mode| (mode, Style::Plain));
    Some(match mode {
        "decide" => job.chunk(|chunk, key| planned(chunk, key, style, false, |_, _| Ok(String::new()))),
        "plan+calls" => job.chunk(|chunk, key| planned(chunk, key, style, true, |ir, plan| Ok(told(ir, plan)))),
        "truth" => job.chunk(|chunk, key| Ok(truth(chunk, key, job.name.unwrap_or("?")))),
        "plan" => job.chunk(|chunk, key| planned(chunk, key, style, false, |ir, plan| Ok(told(ir, plan)))),
        _ => return None,
    })
}

fn said(id: u32, fault: Fault) -> String {
    format!("prototype {id}, pc {}: {}", fault.pc.0, fault.reason)
}

/// Every function through `decide` and then `show`; the first failure if any.
fn planned(
    chunk: &Chunk,
    key: u8,
    style: Style,
    restore: bool,
    mut show: impl FnMut(&Ir, &Plan) -> Result<String, String>,
) -> Result<String, String> {
    let program = Program::new(chunk, key, false);
    let (mut values, mut work) = (ssa::Workspace::default(), decide::Workspace::default());
    let (mut out, mut failed) = (String::new(), None);
    let recovered = if restore { calls::recover(&program, Default::default(), &mut values) } else { Default::default() };
    for id in 0..chunk.functions.len() as u32 {
        let ir = ssa::build(&program, ProtoId(id), recovered.calls(ProtoId(id)), &mut values)
            .map_err(|fault| said(id, fault))?;
        match decide(&program, &ir, style, &mut work) {
            Ok(plan) => {
                match show(&ir, &plan) {
                    Ok(text) => out += &text,
                    Err(error) => failed = failed.or(Some(format!("prototype {id}: {error}"))),
                }
                work.recycle(plan);
            }
            Err(fault) => failed = failed.or(Some(said(id, fault))),
        }
        values.recycle(*ir);
    }
    match failed {
        Some(error) if out.is_empty() => Err(error),
        Some(error) => Ok(out + &error),
        None => Ok(out),
    }
}

/// The operations of a function, each with its act, what it stores into and
/// what it reads: `x3` is a variable, `v7` a value that stands in place.
fn told(ir: &Ir, plan: &Plan) -> String {
    let name = |value: ValueId| match plan.variable[value.index()] {
        VarId::NONE => format!("v{}", value.0),
        var => format!("x{}", var.0),
    };
    let list = |values: &[ValueId]| values.iter().map(|&value| name(value)).collect::<Vec<_>>().join(", ");
    let mut out = format!("function {} ({} parameters)\n", ir.proto, ir.parameters);
    for (at, var) in plan.vars.iter().enumerate() {
        writeln!(out, "  x{at} r{} {:?}{}", var.reg.0, var.home, if var.shared { " shared" } else { "" }).unwrap();
    }
    for (at, node) in plan.nodes.iter().enumerate() {
        writeln!(out, "  n{at} {node:?}").unwrap();
    }
    for (at, choice) in plan.choices.iter().enumerate() {
        writeln!(out, "  c{at} {choice:?}").unwrap();
    }
    for around in &plan.loops {
        writeln!(out, "  {around:?}").unwrap();
    }
    for (at, block) in ir.blocks.iter().enumerate().filter(|(_, block)| block.live) {
        writeln!(out, " b{at} line b{} {:?}", plan.line[at].0, plan.ends[at]).unwrap();
        for id in block.ops.range() {
            let op = &ir.ops[id];
            if op.form == Form::Dead {
                continue;
            }
            let written: Vec<_> = op.writes.range().map(|value| ValueId(value as u32)).collect();
            writeln!(
                out,
                "  {id:4} [{}] {:?} {} = {}({}){}",
                ir.line(OpId(id as u32)),
                plan.acts[id],
                list(&written),
                format!("{:?}", op.code).trim_start_matches("LOP_"),
                list(plan.operands(op)),
                if plan.reversed[id] { " reversed" } else { "" },
            )
            .unwrap();
        }
    }
    out
}

/// Plan every function as if nothing was recorded, and compare what is a
/// variable, and which values share one, with the records.
fn truth(chunk: &Chunk, key: u8, name: &str) -> String {
    let real = Program::new(chunk, key, false);
    if !real.exact {
        return String::new();
    }
    let mut blind = Program::new(chunk, key, false);
    blind.exact = false;
    let (mut values, mut work) = (ssa::Workspace::default(), decide::Workspace::default());
    for id in 0..chunk.functions.len() as u32 {
        let Ok(mut ir) = ssa::build(&real, ProtoId(id), &[], &mut values) else { continue };
        let ranges: Vec<RangeId> = ir.values.iter().map(|value| value.range).collect();
        let known = std::mem::take(&mut ir.ranges);
        ir.values.iter_mut().for_each(|value| value.range = RangeId::NONE);
        let Ok(plan) = decide(&blind, &ir, Style::Readable, &mut work) else { continue };
        // By register: the value it was given last, of those in variables.
        let mut last = [ValueId::NONE; 256];
        for (at, value) in ir.values.iter().enumerate() {
            let Definition::Result(maker) = value.definition else { continue };
            let op = ir.op(maker);
            if matches!(op.form, Form::For { .. }) || value.reads == 0 && value.joined == 0 {
                continue;
            }
            let place = || format!("{name} p{id} pc{} r{}", op.pc.0, value.reg.0);
            let (range, var) = (ranges[at], plan.variable[at]);
            // Native code records more than the variable: its initializer too.
            let inside = range.known()
                && known[range.index()].native
                && value.joined == 0
                && value.reads == 1
                && ir
                    .op(value.reader)
                    .writes
                    .range()
                    .next()
                    .is_some_and(|made| ir.values[made].reg == value.reg && ranges[made] == range);
            let code = format!("{:?}", op.code);
            let code = code.trim_start_matches("LOP_");
            if value.joined == 0 {
                let what = match (range.known() && !inside, var.known()) {
                    (true, true) => "local right".into(),
                    (false, false) => "temporary right".into(),
                    (true, false) => format!("local missed: {code} for {:?}", ir.op(value.reader).code),
                    (false, true) => format!(
                        "temporary kept: {code} for {:?} reads {}",
                        ir.op(value.reader).code,
                        value.reads.min(2)
                    ),
                };
                note(what, place);
            }
            let old = std::mem::replace(&mut last[usize::from(value.reg.0)], ValueId(at as u32));
            if old.known()
                && range.known()
                && ranges[old.index()].known()
                && var.known()
                && plan.variable[old.index()].known()
                && !inside
            {
                let together = plan.variable[old.index()] == var;
                let what = match (ranges[old.index()] == range, together) {
                    (true, true) => "same right",
                    (false, false) => "apart right",
                    (true, false) => "one variable taken for two",
                    (false, true) => "two variables taken for one",
                };
                note(what.into(), place);
            }
        }
        work.recycle(plan);
        values.recycle(*ir);
    }
    String::new()
}
