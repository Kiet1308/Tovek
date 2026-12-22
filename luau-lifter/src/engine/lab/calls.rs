//! `calls`: every call put back, as caller, helper, words, arguments and
//! results. `calls-time`: only the finding. `calls-built`: also build each
//! function with its calls.

use super::Job;
use crate::engine::{
    CallFrames,
    calls::recover,
    program::Program,
    ssa::{self, ProtoId, Workspace, oracle},
};
use std::fmt::Write;

pub(super) fn run(mode: &str, job: &Job) -> Option<Result<String, String>> {
    if !matches!(mode, "calls" | "calls-time" | "calls-built") {
        return None;
    }
    Some(job.chunk(|chunk, key| {
        let program = Program::new(chunk, key, false);
        let recovered = recover(&program, CallFrames::default(), &mut Workspace::default());
        let mut out = String::new();
        for id in (0..program.protos.len() as u32).map(ProtoId).filter(|_| mode != "calls-time") {
            if mode == "calls-built" && !recovered.calls(id).is_empty() {
                let ir = ssa::build(&program, id, recovered.calls(id), &mut Workspace::default())
                    .map_err(|fault| format!("prototype {}, pc {}: {}", id.0, fault.pc.0, fault.reason))?;
                oracle::check(&ir, &chunk.functions[id.index()]).map_err(|error| format!("prototype {}: {error}", id.0))?;
            }
            for call in recovered.calls(id) {
                writeln!(out, "{} {} {}..{} {:?} -> {:?} keeps {:?}", id.0, call.helper.0, call.start.0, call.end.0, call.arguments,
                    call.results.iter().map(|reg| reg.0).collect::<Vec<_>>(),
                    call.keeps.iter().map(|reg| reg.0).collect::<Vec<_>>()).unwrap();
            }
        }
        Ok(out)
    }))
}
