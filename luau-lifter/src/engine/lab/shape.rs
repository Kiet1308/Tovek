//! `shape`: the final program of the old engine, every block closed again.

use super::{Job, tree::tapped};
use crate::{
    deserializer::chunk::Chunk,
    engine::{bridge, build::again, print, tree::Text},
};

pub(super) fn run(mode: &str, job: &Job) -> Option<Result<String, String>> {
    (mode == "shape").then(|| tapped(job, false, Some(shaped)))
}

fn shaped(chunk: &Chunk, body: &ast::Block) -> Result<String, String> {
    let bridge::Bridged { mut tree, mut names, .. } = bridge::bridge(body, &chunk.string_table)?;
    again(&mut tree, false);
    let counter = Text((chunk.string_table.len() + tree.texts.len()) as u32);
    tree.texts.push("i".into());
    names.of.resize(tree.locals.len(), counter);
    print::print(&tree, &names, &chunk.string_table, &print::Spelling::default(), usize::MAX).ok_or("too long".into())
}
