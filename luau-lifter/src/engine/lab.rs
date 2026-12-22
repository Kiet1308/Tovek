//! Ways to run parts of the new core on files while it is being built. Goes
//! with the old engine. `cargo run --example lab -- MODE LIST`.

use super::{Request, bridge, print};
use crate::{DecompileArtifact, DecompileFailure, deserializer::chunk::Chunk};
use std::cell::Cell;

/// Takes the final program of the old engine in place of its printer.
type Tap = fn(&Chunk, &ast::Block) -> Result<String, String>;

thread_local! { static TAP: Cell<Option<Tap>> = const { Cell::new(None) }; }

pub(super) fn tap(chunk: &Chunk, body: &ast::Block) -> Option<Result<DecompileArtifact, DecompileFailure>> {
    let printed = TAP.get()?(chunk, body);
    Some(printed.map(|source| DecompileArtifact { source, upvalue_analysis: None }).map_err(DecompileFailure::message))
}

/// One file through one part: its text, or why there is none. `MODE+compact`:
/// in the compact style.
pub fn run(mode: &str, bytecode: &[u8], key: u8, name: Option<&str>) -> Result<String, String> {
    let (mode, compact) = mode.strip_suffix("+compact").map_or((mode, false), |mode| (mode, true));
    let options = crate::DecompileOptions { compact_style: compact, ..Default::default() };
    let request = Request { script_name: name, settings: options.into(), ..Request::new(bytecode, key) };
    TAP.set(match mode {
        "old" => None,
        "bridge" => Some(bridged),
        "print" => Some(printed),
        _ => return Err(format!("no mode {mode}")),
    });
    // The one comment of the old printer that has no place in the tree.
    request.execute().map(|done| done.source.replace(" -- parallel", "")).map_err(|failure| failure.message)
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
        tree.operands(super::tree::Id(at), &mut |operand| below &= operand.0 < at);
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
