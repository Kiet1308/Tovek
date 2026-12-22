//! `misread`: whether each name of the new core means what the tree says, and
//! what part of the time names take. `MODE+unnamed`: nobody says what the
//! script is called; `MODE+unique`: no name twice.
//! `own`: the values in registers that name themselves.

use super::Job;
use crate::engine::{
    names,
    program::Program,
    run::{self, Workspace},
    ssa::{Ir, ValueId},
};

pub(super) fn run(mode: &str, job: &Job) -> Option<Result<String, String>> {
    if mode == "own" {
        return Some(job.chunk(|chunk, key| super::ssa::functions(chunk, key, |program, ir| Ok(own(program, ir)))));
    }
    let settings = super::build::settings(mode, "misread", job)?;
    Some(job.chunk(|chunk, _| {
        let program = Program::new(chunk, settings.key, false);
        let (tree, names) = run::named(&program, &settings, &mut Workspace::default()).map_err(super::build::refusal)?;
        let found = names::misread(&tree, &names, &chunk.string_table);
        if found.is_empty() { Ok(String::new()) } else { Err(found.join("; ")) }
    }))
}

fn own(program: &Program, ir: &Ir) -> String {
    let values = (0..ir.values.len() as u32).map(ValueId).filter(|&value| ir.maker(value).is_some());
    values
        .filter_map(|value| {
            let own = names::meaningful(program, ir, value, &|_| None)?;
            Some(format!(
                "p{} pc {} r{}: {} {}\n",
                ir.proto,
                ir.op(ir.maker(value)?).pc.0,
                ir.value(value).reg.0,
                own.name,
                own.rank
            ))
        })
        .collect()
}
