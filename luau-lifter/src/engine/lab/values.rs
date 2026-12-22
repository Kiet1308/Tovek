//! `decide`: every function planned. `plan`: the plans for a reader. With
//! `+plain`: in the plain style.

use super::Job;
use crate::engine::{
    decide::{Style, Workspace, decide},
    program::Program,
    ssa::{self, ProtoId},
};

pub(super) fn run(mode: &str, job: &Job) -> Option<Result<String, String>> {
    let (mode, plain) = mode.strip_suffix("+plain").map_or((mode, false), |mode| (mode, true));
    let show = match mode {
        "decide" => false,
        "plan" => true,
        _ => return None,
    };
    Some(job.chunk(|chunk, key| {
        let program = Program::new(chunk, key, false);
        let (mut values, mut work) = (ssa::Workspace::default(), Workspace::default());
        let mut out = String::new();
        let mut faults = Vec::new();
        for id in 0..chunk.functions.len() as u32 {
            let ir = ssa::build(&program, ProtoId(id), &[], &mut values)
                .map_err(|fault| format!("prototype {id}, pc {}: {}", fault.pc.0, fault.reason))?;
            let style = if plain { Style::Plain } else { Style::Readable };
            match decide(&program, &ir, style, &mut work) {
                Ok(plan) => {
                    if show {
                        out += &format!("function {id}: {plan:#?}\n");
                    }
                    work.recycle(plan);
                }
                Err(fault) => faults.push(format!("prototype {id}, pc {}: {}", fault.pc.0, fault.reason)),
            }
            values.recycle(ir);
        }
        if faults.is_empty() || show { Ok(out) } else { Err(faults[0].clone()) }
    }))
}
