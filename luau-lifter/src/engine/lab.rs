//! Ways to run parts of the new core on files while it is being built. Goes
//! with the old engine. `cargo run --example lab -- MODE LIST`.

use super::{Request, bridge, names, print};
use crate::{DecompileArtifact, DecompileFailure, deserializer::chunk::Chunk};
use std::{
    cell::{Cell, RefCell},
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    time::Instant,
};

/// Takes the final program of the old engine in place of its printer.
type Tap = fn(&Chunk, &ast::Block) -> Result<String, String>;

thread_local! {
    static TAP: Cell<Option<Tap>> = const { Cell::new(None) };
    static SCRIPT: RefCell<Option<String>> = const { RefCell::new(None) };
}

pub(super) fn tap(chunk: &Chunk, body: &ast::Block) -> Option<Result<DecompileArtifact, DecompileFailure>> {
    let printed = TAP.get()?(chunk, body);
    Some(printed.map(|source| DecompileArtifact { source, upvalue_analysis: None }).map_err(DecompileFailure::message))
}

/// One file through one part: its text, or why there is none. `MODE+compact`:
/// in the compact style; `MODE+unnamed`: nobody says what the script is called.
pub fn run(mode: &str, bytecode: &[u8], key: u8, name: Option<&str>) -> Result<String, String> {
    let (mode, compact) = mode.strip_suffix("+compact").map_or((mode, false), |mode| (mode, true));
    let (mode, name) = mode.strip_suffix("+unnamed").map_or((mode, name), |mode| (mode, None));
    SCRIPT.set(name.map(str::to_owned));
    let options = crate::DecompileOptions { compact_style: compact, ..Default::default() };
    let request = Request { script_name: name, settings: options.into(), ..Request::new(bytecode, key) };
    TAP.set(match mode {
        "old" => None,
        "bridge" => Some(bridged),
        "print" => Some(printed),
        "print-time" => Some(timed),
        "names" => Some(named),
        "misread" => Some(misread),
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

static TIMES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

static NAMING: AtomicU64 = AtomicU64::new(0);
static HOT: AtomicU64 = AtomicU64::new(0);

/// What a mode measured on all files so far.
pub fn report() -> Option<String> {
    let naming = NAMING.swap(0, Relaxed);
    if naming != 0 {
        return Some(format!("names {:.1} ms, again {:.1} ms", naming as f64 / 1e6, HOT.swap(0, Relaxed) as f64 / 1e6));
    }
    let [old, new] = TIMES.each_ref().map(|time| time.load(Relaxed) as f64 / 1e6);
    (new > 0.0).then(|| format!("old printer {old:.1} ms, new {new:.1} ms: {:.2} times as fast", old / new))
}

/// The old and the new printer alone, the best of some runs of each.
fn timed(chunk: &Chunk, body: &ast::Block) -> Result<String, String> {
    let bridge::Bridged { tree, names, .. } = bridge::bridge(body, &chunk.string_table)?;
    let best = |print: &dyn Fn() -> String| {
        (0..7).map(|_| {
            let start = Instant::now();
            std::hint::black_box(print());
            start.elapsed().as_nanos() as u64
        }).min().unwrap_or(0)
    };
    let length = body.to_string().len();
    let old = best(&|| {
        let mut text = String::with_capacity(length);
        ast::formatter::Formatter::format(body, &mut text, Default::default()).expect("a string takes all");
        text
    });
    let spelling = print::Spelling::default();
    let new = best(&|| print::print(&tree, &names, &chunk.string_table, &spelling, usize::MAX).unwrap_or_default());
    for (total, time) in TIMES.iter().zip([old, new]) {
        total.fetch_add(time, Relaxed);
    }
    Ok(String::new())
}

/// The names of [`names`] in place of the old ones.
fn renamed(chunk: &Chunk, body: &ast::Block) -> Result<(super::tree::Tree, names::Names), String> {
    let bridge::Bridged { mut tree, .. } = bridge::bridge(body, &chunk.string_table)?;
    for function in &mut tree.functions {
        (function.method, function.returns) = (false, 0);
    }
    tree.locals.iter_mut().for_each(|local| local.annotation = 0);
    SCRIPT.with_borrow(|script| {
        let start = Instant::now();
        let mut names = names::assign(&mut tree, &names::Input { chunk, script: script.as_deref(), unique: false });
        NAMING.fetch_add(start.elapsed().as_nanos() as u64, Relaxed);
        if std::env::var_os("HOT").is_some() {
            let best = (0..9).map(|_| {
                let start = Instant::now();
                names = names::assign(&mut tree, &names::Input { chunk, script: script.as_deref(), unique: false });
                start.elapsed().as_nanos() as u64
            }).min().unwrap_or(0);
            HOT.fetch_add(best, Relaxed);
        }
        Ok((tree, names))
    })
}

fn named(chunk: &Chunk, body: &ast::Block) -> Result<String, String> {
    let (tree, names) = renamed(chunk, body)?;
    print::print(&tree, &names, &chunk.string_table, &print::Spelling::default(), usize::MAX).ok_or("too long".into())
}

/// Whether every name means what the tree says, and whether the types are
/// those the old engine writes.
fn misread(chunk: &Chunk, body: &ast::Block) -> Result<String, String> {
    let bridge::Bridged { tree: old, .. } = bridge::bridge(body, &chunk.string_table)?;
    let (tree, names) = renamed(chunk, body)?;
    let mut found = names::misread(&tree, &names, &chunk.string_table);
    let types = |tree: &super::tree::Tree| {
        let text = |at: u32| at.checked_sub(1).map(|at| String::from_utf8_lossy(tree.text(&chunk.string_table, super::tree::Text(at))).into_owned());
        let results = tree.functions.iter().map(|function| text(function.returns));
        results.chain(tree.locals.iter().map(|local| text(local.annotation))).collect::<Vec<_>>()
    };
    found.extend(types(&old).iter().zip(&types(&tree)).filter(|(a, b)| a != b).map(|(a, b)| format!("type {a:?} is now {b:?}")));
    if found.is_empty() { Ok(String::new()) } else { Err(found.join("; ")) }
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
