//! Ways to run parts of the new core on files while it is being built. Goes
//! with the old engine. `cargo run --example lab -- MODE LIST`.

use super::{Request, bridge, names};
use crate::{DecompileArtifact, DecompileFailure, deserializer::chunk::Chunk};
use std::cell::Cell;

/// Takes the final program of the old engine in place of its printer, or leaves
/// it to that.
type Tap = fn(&Chunk, &ast::Block) -> Option<Result<String, String>>;

thread_local! {
    static TAP: Cell<Option<Tap>> = const { Cell::new(None) };
    static SCRIPT: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// What [`names::assign`] took so far, in nanoseconds.
pub static NAMING: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(super) fn tap(chunk: &Chunk, body: &ast::Block) -> Option<Result<DecompileArtifact, DecompileFailure>> {
    let printed = TAP.get()?(chunk, body)?;
    Some(printed.map(|source| DecompileArtifact { source, upvalue_analysis: None }).map_err(DecompileFailure::message))
}

/// One file through one part: its text, or why there is none. `MODE+compact`:
/// in the compact style.
pub fn run(mode: &str, bytecode: &[u8], key: u8, name: Option<&str>) -> Result<String, String> {
    let (mode, compact) = mode.strip_suffix("+compact").map_or((mode, false), |mode| (mode, true));
    // `MODE+unnamed`: nobody says what the script is called.
    let (mode, name) = mode.strip_suffix("+unnamed").map_or((mode, name), |mode| (mode, None));
    SCRIPT.set(name.map(str::to_owned));
    let options = crate::DecompileOptions { compact_style: compact, ..Default::default() };
    let request = Request { script_name: name, settings: options.into(), ..Request::new(bytecode, key) };
    TAP.set(match mode {
        "old" => None,
        "bridge" => Some(|chunk, body| Some(bridged(chunk, body))),
        "names" => Some(|chunk, body| named(chunk, body, false)),
        "misread" => Some(|chunk, body| named(chunk, body, true)),
        _ => return Err(format!("no mode {mode}")),
    });
    // The one comment of the old printer that has no place in the tree.
    request.execute().map(|done| done.source.replace(" -- parallel", "")).map_err(|failure| failure.message)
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

/// Gives the old printer the names of [`names`], or says what is wrong with them.
fn named(chunk: &Chunk, body: &ast::Block, check: bool) -> Option<Result<String, String>> {
    let bridge::Bridged { mut tree, locals, .. } = match bridge::bridge(body, &chunk.string_table) {
        Ok(bridged) => bridged,
        Err(error) => return Some(Err(error)),
    };
    let strings = &chunk.string_table;
    let returns = |tree: &super::tree::Tree| {
        let text = |at: u32| at.checked_sub(1).map(|at| String::from_utf8_lossy(tree.text(strings, super::tree::Text(at))).into_owned());
        let results = tree.functions.iter().map(|function| text(function.returns));
        results.chain(tree.locals.iter().map(|local| text(local.annotation))).collect::<Vec<_>>()
    };
    let before = returns(&tree);
    let names = SCRIPT.with_borrow(|script| {
        let start = std::time::Instant::now();
        let names = names::assign(&mut tree, &names::Input { chunk, script: script.as_deref(), unique: false });
        NAMING.fetch_add(start.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
        names
    });
    if check {
        let mut found = names::misread(&tree, &names, strings);
        let after = returns(&tree);
        found.extend(before.iter().zip(&after).filter(|(a, b)| a != b).map(|(a, b)| format!("type {a:?} is now {b:?}")));
        return Some(if found.is_empty() { Ok(String::new()) } else { Err(found.join("; ")) });
    }
    for (local, &name) in locals.iter().zip(&names.of) {
        local.0.0.lock().0 = Some(String::from_utf8_lossy(tree.text(strings, name)).into_owned());
    }
    None
}
