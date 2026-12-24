//! `misread`: whether each name of the new core means what the tree says, and
//! what part of the time names take. `MODE+unnamed`: nobody says what the
//! script is called; `MODE+unique`: no name twice.
//! `guess`: each recorded name beside the one the variable gets without it.

use super::Job;
use crate::{
    deserializer::chunk::Chunk,
    engine::{
        input::VerifiedChunk,
        names,
        program::Program,
        run::{self, Workspace},
        tree::{Text, Tree},
    },
};

pub(super) fn run(mode: &str, job: &Job) -> Option<Result<String, String>> {
    let guess = mode == "guess";
    let settings = super::build::settings(if guess { "misread" } else { mode }, "misread", job)?;
    Some(job.input(|VerifiedChunk { mut chunk, facts }| {
        let found = run::in_order(&mut chunk, facts, |chunk, facts, left| {
            let program = Program::with(chunk, facts, settings.key, false);
            let (tree, names) = run::named(&program, left, &settings, &mut Workspace::default(), None)?;
            if guess {
                return Ok(Ok(guesses(tree, chunk)));
            }
            let found = names::misread(&tree, &names, &chunk.string_table);
            Ok(if found.is_empty() { Ok(String::new()) } else { Err(found.join("; ")) })
        });
        found.map_err(super::build::refusal)?
    }))
}

fn guesses(mut tree: Tree, chunk: &Chunk) -> String {
    let recorded: Vec<u32> = tree.locals.iter_mut().map(|local| std::mem::take(&mut local.debug)).collect();
    tree.functions.iter_mut().for_each(|function| (function.method, function.returns) = (false, 0));
    tree.locals.iter_mut().for_each(|local| local.annotation = 0);
    let names = names::assign(&mut tree, &names::Input { chunk, script: None, unique: false, vector3: false, game: false, others: None, reasons: false }, &mut names::Workspace::default())
        .expect("names that are right");
    let text = |text| String::from_utf8_lossy(tree.text(&chunk.string_table, text)).into_owned();
    let known = recorded.into_iter().zip(&names.of).filter(|(recorded, _)| *recorded != 0);
    known.map(|(recorded, &name)| format!("{}\t{}\n", text(Text(recorded - 1)), text(name))).collect()
}
