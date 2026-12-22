//! `old`, `bridge`, `print`: the old engine, its final program as a tree, and
//! that tree through the new printer. `MODE+compact`: in the compact style.

use super::Job;
use crate::{
    DecompileArtifact, DecompileFailure,
    deserializer::chunk::Chunk,
    engine::{Request, bridge, build::again, print, tree},
};
use std::cell::Cell;

/// Takes the final program of the old engine in place of its printer.
type Tap = fn(&Chunk, &ast::Block) -> Result<String, String>;

thread_local! { static TAP: Cell<Option<Tap>> = const { Cell::new(None) }; }

pub(in crate::engine) fn tap(chunk: &Chunk, body: &ast::Block) -> Option<Result<DecompileArtifact, DecompileFailure>> {
    let printed = TAP.get()?(chunk, body);
    Some(printed.map(|source| DecompileArtifact { source, upvalue_analysis: None }).map_err(DecompileFailure::message))
}

pub(super) fn run(mode: &str, job: &Job) -> Option<Result<String, String>> {
    let (mode, compact) = mode.strip_suffix("+compact").map_or((mode, false), |mode| (mode, true));
    let tap: Option<Tap> = match mode {
        "old" => None,
        "bridge" => Some(bridged),
        "print" => Some(printed),
        _ => return None,
    };
    Some(match tap {
        Some(tap) => through(job, compact, tap),
        None => execute(job, compact),
    })
}

/// Shows the final program of the old engine in its own way.
pub(super) fn through(job: &Job, compact: bool, tap: Tap) -> Result<String, String> {
    TAP.set(Some(tap));
    let done = execute(job, compact);
    TAP.set(None);
    done
}

fn execute(job: &Job, compact: bool) -> Result<String, String> {
    let options = crate::DecompileOptions { compact_style: compact, ..Default::default() };
    let request = Request { script_name: job.name, settings: options.into(), ..Request::new(job.bytecode, job.key) };
    // The one comment of the old printer that has no place in the tree.
    request.execute().map(|done| done.source.replace(" -- parallel", "")).map_err(|failure| failure.message)
}

pub(super) fn shaped(chunk: &Chunk, body: &ast::Block) -> Result<String, String> {
    let bridge::Bridged { mut tree, mut names, .. } = bridge::bridge(body, &chunk.string_table)?;
    again(&mut tree, false);
    let counter = tree::Text((chunk.string_table.len() + tree.texts.len()) as u32);
    tree.texts.push("i".into());
    names.of.resize(tree.locals.len(), counter);
    print::print(&tree, &names, &chunk.string_table, &print::Spelling::default(), usize::MAX).ok_or("too long".into())
}

/// The new printer behind the bridge.
fn printed(chunk: &Chunk, body: &ast::Block) -> Result<String, String> {
    let bridge::Bridged { tree, names, .. } = bridge::bridge(body, &chunk.string_table)?;
    print::print(&tree, &names, &chunk.string_table, &print::Spelling::default(), usize::MAX).ok_or("too long".into())
}

/// What the bridge makes, checked for what every user of a tree relies on.
fn bridged(chunk: &Chunk, body: &ast::Block) -> Result<String, String> {
    let bridge::Bridged { tree, names, .. } = bridge::bridge(body, &chunk.string_table)?;
    for at in 0..tree.exprs.len() as u32 {
        let mut below = true;
        tree.operands(tree::Id(at), &mut |operand| below &= operand.0 < at);
        if !below {
            return Err("an operand stands behind its user".into());
        }
    }
    let ordered = tree.parts.is_sorted_by_key(|&(call, part, _)| (call, part));
    if !ordered || names.of.len() != tree.locals.len() || tree.expr_lines.len() != tree.exprs.len() || tree.stmt_lines.len() != tree.stmts.len() {
        return Err("the tables of the tree do not fit each other".into());
    }
    Ok(format!("{} expressions, {} statements, {} locals", tree.exprs.len(), tree.stmts.len(), tree.locals.len()))
}
