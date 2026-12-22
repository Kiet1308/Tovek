//! `read`, `analysis` (the stage this replaces), `program`, `ssa`, `ssa-check`, `ir`.

use super::Job;
use crate::{
    deserializer::chunk::Chunk,
    engine::{
        analysis,
        program::Program,
        ssa::{self, ProtoId, Workspace, dump::dump, oracle},
    },
};

pub(super) fn run(mode: &str, job: &Job) -> Option<Result<String, String>> {
    let show: fn(&Chunk, u8) -> Result<String, String> = match mode {
        "read" => |_, _| Ok(String::new()),
        "analysis" => |chunk, _| Ok(old_analysis(chunk)),
        "program" => |chunk, key| Ok(Program::new(chunk, key, false).creations.len().to_string()),
        "ssa" => |chunk, key| functions(chunk, key, |_, _| Ok(String::new())),
        "ssa-check" => |chunk, key| {
            functions(chunk, key, |_, ir| {
                oracle::check(ir, &chunk.functions[ir.proto as usize]).map(|()| String::new())
            })
        },
        "ir" => |chunk, key| functions(chunk, key, |_, ir| Ok(dump(ir))),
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
