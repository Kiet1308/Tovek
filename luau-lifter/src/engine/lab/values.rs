//! `decide`: every function planned. `plan`: the operations with what is said
//! of each. `source`: the whole through build, names and print. With `+plain`:
//! in the plain style.

use super::Job;
use crate::{
    deserializer::chunk::Chunk,
    engine::{
        build,
        decide::{self, *},
        names, print,
        program::Program,
        ssa::{self, *},
        tree::{FnId, Tree},
    },
};
use std::fmt::Write;

pub(super) fn run(mode: &str, job: &Job) -> Option<Result<String, String>> {
    let (mode, style) = mode.strip_suffix("+plain").map_or((mode, Style::Readable), |mode| (mode, Style::Plain));
    Some(match mode {
        "decide" => job.chunk(|chunk, key| planned(chunk, key, style, |_, _| Ok(String::new()))),
        "plan" => job.chunk(|chunk, key| planned(chunk, key, style, |ir, plan| Ok(told(ir, plan)))),
        "source" => job.chunk(|chunk, key| source(chunk, key, style, job.name)),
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
    mut show: impl FnMut(&Ir, &Plan) -> Result<String, String>,
) -> Result<String, String> {
    let program = Program::new(chunk, key, false);
    let (mut values, mut work) = (ssa::Workspace::default(), decide::Workspace::default());
    let (mut out, mut failed) = (String::new(), None);
    for id in 0..chunk.functions.len() as u32 {
        let ir = ssa::build(&program, ProtoId(id), &[], &mut values).map_err(|fault| said(id, fault))?;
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
        values.recycle(ir);
    }
    failed.map_or(Ok(out), Err)
}

fn source(chunk: &Chunk, key: u8, style: Style, script: Option<&str>) -> Result<String, String> {
    let program = Program::new(chunk, key, false);
    let (mut tree, mut work) = (Tree::default(), build::Workspace::default());
    let (mut values, mut plans) = (ssa::Workspace::default(), decide::Workspace::default());
    work.begin(&program, &mut tree);
    let mut at = 0;
    while at < tree.functions.len() {
        let id = ProtoId(tree.functions[at].proto);
        let ir = ssa::build(&program, id, &[], &mut values).map_err(|fault| said(id.0, fault))?;
        let plan = decide(&program, &ir, style, &mut plans).map_err(|fault| said(id.0, fault))?;
        build::function(&program, &ir, &plan, FnId(at as u32), &mut tree, &mut work)
            .map_err(|fault| said(id.0, fault))?;
        plans.recycle(plan);
        values.recycle(ir);
        at += 1;
    }
    let names = names::assign(&mut tree, &names::Input { chunk, script, unique: false });
    print::print(&tree, &names, &chunk.string_table, &print::Spelling::default(), usize::MAX).ok_or("too long".into())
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
