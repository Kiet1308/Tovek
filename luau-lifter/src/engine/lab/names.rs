//! `names`: the old engine's final program with the names of the new core.
//! `misread`: whether each name means what the tree says, and whether the types
//! are those the old engine writes. `MODE+unnamed`: nobody says what the script
//! is called; `MODE+unique`: no name twice. With `HOT` set, `names` also times a run that has just been done.
//! `own`: the values in registers that name themselves.

use super::Job;
use crate::{
    deserializer::chunk::Chunk,
    engine::{
        bridge, names, print,
        program::Program,
        ssa::{Ir, ValueId},
        tree,
    },
};
use std::{
    cell::{Cell, RefCell},
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    time::Instant,
};

thread_local! {
    static SCRIPT: RefCell<Option<String>> = const { RefCell::new(None) };
    static UNIQUE: Cell<bool> = const { Cell::new(false) };
}

static FIRST: AtomicU64 = AtomicU64::new(0);
static AGAIN: AtomicU64 = AtomicU64::new(0);

/// What naming took on all files so far.
pub(super) fn report() -> Option<String> {
    let [first, again] = [&FIRST, &AGAIN].map(|time| time.swap(0, Relaxed) as f64 / 1e6);
    (first != 0.0).then(|| format!("names {first:.1} ms, again {again:.1} ms"))
}

pub(super) fn run(mode: &str, job: &Job) -> Option<Result<String, String>> {
    if mode == "own" {
        return Some(job.chunk(|chunk, key| super::ssa::functions(chunk, key, |program, ir| Ok(own(program, ir)))));
    }
    let (mode, name) = mode.strip_suffix("+unnamed").map_or((mode, job.name), |mode| (mode, None));
    let (mode, unique) = mode.strip_suffix("+unique").map_or((mode, false), |mode| (mode, true));
    UNIQUE.set(unique);
    let tap = match mode {
        "names" => named,
        "misread" => misread,
        _ => return None,
    };
    SCRIPT.set(name.map(str::to_owned));
    Some(super::tree::tapped(job, false, Some(tap)))
}

fn renamed(chunk: &Chunk, body: &ast::Block) -> Result<(tree::Tree, names::Names), String> {
    let bridge::Bridged { mut tree, .. } = bridge::bridge(body, &chunk.string_table)?;
    for function in &mut tree.functions {
        (function.method, function.returns) = (false, 0);
    }
    tree.locals.iter_mut().for_each(|local| local.annotation = 0);
    SCRIPT.with_borrow(|script| {
        let input = names::Input { chunk, script: script.as_deref(), unique: UNIQUE.get() };
        let mut timed = || {
            let start = Instant::now();
            let names = names::assign(&mut tree, &input);
            (names, start.elapsed().as_nanos() as u64)
        };
        let (names, time) = timed();
        FIRST.fetch_add(time, Relaxed);
        if std::env::var_os("HOT").is_some() {
            AGAIN.fetch_add((0..9).map(|_| timed().1).min().unwrap_or(0), Relaxed);
        }
        Ok((tree, names))
    })
}

fn named(chunk: &Chunk, body: &ast::Block) -> Result<String, String> {
    let (tree, names) = renamed(chunk, body)?;
    print::print(&tree, &names, &chunk.string_table, &print::Spelling::default(), usize::MAX).ok_or("too long".into())
}

fn misread(chunk: &Chunk, body: &ast::Block) -> Result<String, String> {
    let bridge::Bridged { tree: old, .. } = bridge::bridge(body, &chunk.string_table)?;
    let (tree, names) = renamed(chunk, body)?;
    let mut found = names::misread(&tree, &names, &chunk.string_table);
    let types = |tree: &tree::Tree| {
        let text = |at: u32| {
            at.checked_sub(1)
                .map(|at| String::from_utf8_lossy(tree.text(&chunk.string_table, tree::Text(at))).into_owned())
        };
        let results = tree.functions.iter().map(|function| text(function.returns));
        results.chain(tree.locals.iter().map(|local| text(local.annotation))).collect::<Vec<_>>()
    };
    let types = types(&old).into_iter().zip(types(&tree)).filter(|(a, b)| a != b);
    found.extend(types.map(|(a, b)| format!("type {a:?} is now {b:?}")));
    if found.is_empty() { Ok(String::new()) } else { Err(found.join("; ")) }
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
