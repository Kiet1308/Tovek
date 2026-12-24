//! `--stats-json`: the calls put back and how each function went, per script.
//! Each completed decompilation adds its script; [`write_json`] writes them
//! all, sorted by name, when the process finishes. Off by default: an
//! unrequested run computes nothing.

use std::{
    io::{self, BufWriter, Write},
    path::PathBuf,
    sync::{Mutex, OnceLock},
};

use crate::engine::EngineReport;

struct Sink {
    path: PathBuf,
    /// The name of a script decompiled without one (the single-file CLI).
    unnamed: String,
    scripts: Mutex<Vec<(String, EngineReport)>>,
}

static SINK: OnceLock<Sink> = OnceLock::new();

/// Collect stats for every script this process decompiles, for `path`.
pub fn enable(path: PathBuf, unnamed: String) {
    let _ = SINK.set(Sink { path, unnamed, scripts: Mutex::default() });
}

pub fn enabled() -> bool {
    // Bare wasm has no files to write them to, so the code for them can go.
    !cfg!(all(target_arch = "wasm32", target_os = "unknown")) && SINK.get().is_some()
}

pub(crate) fn record(script: Option<&str>, engine: EngineReport) {
    if let Some(sink) = SINK.get() {
        let name = script.unwrap_or(&sink.unnamed).to_string();
        sink.scripts.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push((name, engine));
    }
}

/// Write the collected scripts. Call after all workers joined.
pub fn write_json() -> io::Result<()> {
    let Some(sink) = SINK.get() else { return Ok(()) };
    let mut scripts = std::mem::take(&mut *sink.scripts.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
    scripts.sort_by(|a, b| a.0.cmp(&b.0));
    let export = serde_json::json!({
        "schema": "tovek-stats/3",
        "contract": "reconstructed_calls counts the calls put back where the compiler had copied a function, as printed: inlined if the line info shows the copies, statement if the code alone does. calls_by_helper lists them by the function they call, calls_by_owner also by the function they stand in and the arguments written. A matching count cannot prove the position or arguments of a source call. The members that are always zero or empty belong to passes of older versions.",
        "scripts": scripts.iter().map(|(script, engine)| script_json(script, engine)).collect::<Vec<_>>(),
    });
    let mut writer = BufWriter::new(std::fs::File::create(&sink.path)?);
    serde_json::to_writer_pretty(&mut writer, &export)?;
    writer.write_all(b"\n")?;
    writer.flush()
}

fn script_json(script: &str, engine: &EngineReport) -> serde_json::Value {
    let calls = &engine.calls;
    let total = calls.total();
    let (inlined, statement) = if calls.by_lines { (total, 0) } else { (0, total) };
    serde_json::json!({
        "script": script,
        "reconstructed_calls": {
            "total": total, "inlined": inlined, "statement": statement, "expression": 0, "arithmetic": 0,
        },
        "synthesized_calls": 0,
        "helpers": {"reconstructed": calls.by_helper.len(), "synthesized": 0},
        "calls_by_helper": calls.by_helper,
        "calls_by_owner": calls.by_owner,
        "omitted_owner_calls": 0,
        "refused_helpers": {},
        "refused_sites": {},
        "engine": engine,
    })
}
