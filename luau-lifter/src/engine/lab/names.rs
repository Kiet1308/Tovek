//! `misread`: whether each name of the new core means what the tree says, and
//! what part of the time names take. `MODE+unnamed`: nobody says what the
//! script is called; `MODE+unique`: no name twice.
//! `guess`: each recorded name beside the one the variable gets without it.
//! `own`: the values in registers that name themselves.

use super::Job;
use crate::{
    deserializer::chunk::Chunk,
    engine::{
        names,
        program::Program,
        run::{self, Workspace},
        ssa::{Ir, ValueId},
        tree::{Text, Tree},
    },
};

pub(super) fn run(mode: &str, job: &Job) -> Option<Result<String, String>> {
    if mode == "own" {
        return Some(job.chunk(|chunk, key| super::ssa::functions(chunk, key, |program, ir| Ok(own(program, ir)))));
    }
    let guess = mode == "guess";
    let settings = super::build::settings(if guess { "misread" } else { mode }, "misread", job)?;
    Some(job.chunk(|chunk, _| {
        let program = Program::new(chunk, settings.key, false);
        let (tree, names) = run::named(&program, &settings, &mut Workspace::default(), None).map_err(super::build::refusal)?;
        if guess {
            return Ok(guesses(tree, chunk));
        }
        let found = names::misread(&tree, &names, &chunk.string_table);
        if found.is_empty() { Ok(String::new()) } else { Err(found.join("; ")) }
    }))
}

fn guesses(mut tree: Tree, chunk: &Chunk) -> String {
    let recorded: Vec<u32> = tree.locals.iter_mut().map(|local| std::mem::take(&mut local.debug)).collect();
    tree.functions.iter_mut().for_each(|function| (function.method, function.returns) = (false, 0));
    tree.locals.iter_mut().for_each(|local| local.annotation = 0);
    let names = names::assign(&mut tree, &names::Input { chunk, script: None, unique: false })
        .expect("names that are right");
    let text = |text| String::from_utf8_lossy(tree.text(&chunk.string_table, text)).into_owned();
    let known = recorded.into_iter().zip(&names.of).filter(|(recorded, _)| *recorded != 0);
    known.map(|(recorded, &name)| format!("{}\t{}\n", text(Text(recorded - 1)), text(name))).collect()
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
