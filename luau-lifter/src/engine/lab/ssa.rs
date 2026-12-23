//! `read`, `program`, `ssa` and `ssa-warm` for time; `ssa-check`: the oracle;
//! `ir`, `holds` to look at.

use super::Job;
use crate::{
    deserializer::chunk::Chunk,
    engine::{
        program::Program,
        ssa::{self, ProtoId, Workspace, dump::dump, oracle},
    },
};

pub(super) fn run(mode: &str, job: &Job) -> Option<Result<String, String>> {
    let show: fn(&Chunk, u8) -> Result<String, String> = match mode {
        "read" => |_, _| Ok(String::new()),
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
                    work.recycle(*ir);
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
        "holds" => |chunk, key| Ok(holds(&Program::new(chunk, key, false))),
        _ => return None,
    };
    Some(job.chunk(show))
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
        workspace.recycle(*ir);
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
