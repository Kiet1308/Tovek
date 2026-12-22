//! Ways to run parts of the new core on files while it is being built. Goes
//! with the old engine. `cargo run --example lab -- MODE LIST`.

use super::{
    Request, analysis,
    input::Input,
    program::Program,
    ssa::{self, ProtoId, Workspace, dump::dump, oracle},
};
use crate::deserializer::chunk::Chunk;

/// One file through one part: its text, or why there is none.
pub fn run(mode: &str, bytecode: &[u8], key: u8, name: Option<&str>) -> Result<String, String> {
    let request = Request { script_name: name, ..Request::new(bytecode, key) };
    if mode == "old" {
        return request.execute().map(|done| done.source).map_err(|failure| failure.message);
    }
    let chunk = match Input::read(bytecode, key, Default::default()).map_err(|failure| failure.message)? {
        Input::CompilerMessage(message) => return Ok(message),
        Input::Program(program) => program.into_chunk(),
    };
    match mode {
        "read" => Ok(String::new()),
        "analysis" => Ok(old_analysis(&chunk)),
        "program" => Ok(Program::new(&chunk, key, false).creations.len().to_string()),
        "ssa" => functions(&chunk, key, |_, _| Ok(String::new())),
        "ssa-check" => functions(&chunk, key, |_, ir| {
            oracle::check(ir, &chunk.functions[ir.proto as usize]).map(|()| String::new())
        }),
        "graph" => functions(&chunk, key, |_, ir| Ok(graph(ir))),
        "ir" => functions(&chunk, key, |_, ir| Ok(dump(ir))),
        _ => Err(format!("no mode {mode}")),
    }
}

/// The stage `ssa` replaces, alone.
fn old_analysis(chunk: &Chunk) -> String {
    let mut workspace = analysis::Workspace::default();
    let refused = chunk.functions.iter().enumerate().filter(|(id, function)| {
        workspace.with_output(super::ir::ProtoId(*id as u32), function, |_| Ok(())).is_err()
    });
    refused.map(|(id, _)| format!("{id}\n")).collect()
}

/// Every function through `ssa::build` and then `show`.
fn functions<'a>(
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
