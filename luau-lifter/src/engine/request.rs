//! What a caller asks for, around the core: options, limits, refusals and
//! reports.

use super::{
    EngineReport, Libraries, Limits, Request, budget,
    input::{Input, VerifiedChunk},
    report::Route,
    run::{self, Settings, Stop, Workspace},
};
use crate::{
    DecompileArtifact, DecompileDiagnostic, DecompileFailure,
    deserializer::{chunk::Chunk, constant::Constant},
    stats,
    upvalue_analysis::RawUpvalueAnalysis,
};
use std::cell::RefCell;

thread_local! { static WORK: RefCell<Option<Box<Workspace>>> = RefCell::default(); }

/// The storage a thread keeps is as large as its largest script needs, some
/// 200 bytes for a word. That of a larger one than this is given back: few are,
/// and with many threads it would add up.
const KEPT_WORDS: usize = 16 << 10;

/// See [`crate::forget_storage`].
pub(super) fn forget_storage() {
    WORK.set(None);
}

fn give_back(work: Box<Workspace>, words: usize) {
    if words <= KEPT_WORDS {
        WORK.set(Some(work));
    }
}

pub(super) fn run<'a>(
    request: Request<'a>,
    limits: Limits,
    mut report: Option<&mut EngineReport>,
    prepared: Option<Result<Input<'a>, DecompileFailure>>,
) -> Result<DecompileArtifact, DecompileFailure> {
    let options = request.settings.options();
    if options.compact_annotations && !(request.analysis && options.emit_binding_provenance) {
        return Err(DecompileFailure::message("compact annotations require an artifact API with binding provenance"));
    }
    let input = match prepared.unwrap_or_else(|| Input::read(request.bytecode, request.encode_key, limits))? {
        Input::CompilerMessage(message) => {
            let source = compiler_message(&message);
            if source.len() > limits.output_bytes {
                return Err(budget::exceeded("output_bytes"));
            }
            return Ok(DecompileArtifact { source, upvalue_analysis: None });
        }
        Input::Program(input) => input,
    };
    if limits.attempts == 0 {
        return Err(budget::exceeded("attempts"));
    }
    let VerifiedChunk { mut chunk, facts } = input;
    // `getfenv(1)["a b"]` reads another global than the one that is meant.
    if facts.hidden && names_the_environment(&chunk) {
        return Err(DecompileFailure::message("a global name no identifier spells, in a chunk that names getfenv or setfenv"));
    }
    let words = facts.expansion.words;
    let settings = Settings {
        key: request.encode_key,
        script: request.script_name,
        calls: !options.no_deinline,
        frames: request.settings.frames,
        replaceable: request.settings.libraries() == Libraries::Replaceable,
        no_nan: options.assume_no_nan,
        unique: options.dont_reuse_var,
        compact: options.compact_style,
        longest: limits.output_bytes,
    };
    if let Some(report) = report.as_deref_mut() {
        report.attempts = 1;
    }
    // Taken, not borrowed: what a panic leaves behind is no good for the next.
    let mut work = WORK.take().unwrap_or_default();
    if !request.analysis && report.is_none() && !stats::enabled() {
        let done = run::in_order(&mut chunk, facts, |chunk, facts| run::source(chunk, facts, &settings, &mut work));
        give_back(work, words);
        return done.map(|source| DecompileArtifact { source, upvalue_analysis: None }).map_err(refusal);
    }
    let brief = options.compact_annotations;
    let done = run::in_order(&mut chunk, facts, |chunk, facts| run::seen(chunk, facts, &settings, brief, &mut work));
    give_back(work, words);
    let seen = done.map_err(|stop| {
        if let (Some(report), &Stop::Refused(proto, fault)) = (report.as_deref_mut(), &stop) {
            report.functions = vec![Route::refused(&chunk, proto, fault.pc, fault.reason)];
        }
        refusal(stop)
    })?;
    let told = EngineReport { attempts: 1, functions: seen.routes(&chunk), calls: seen.calls() };
    if stats::enabled() {
        stats::record(request.script_name, told.clone());
    }
    if let Some(report) = report {
        *report = told;
    }
    let raw = request.analysis.then(|| RawUpvalueAnalysis::build(&chunk));
    let upvalue_analysis = raw.map(|raw| seen.analysis(&chunk, raw, options.emit_binding_provenance));
    Ok(DecompileArtifact { source: seen.text, upvalue_analysis })
}

/// Whether code names getfenv or setfenv, as a global or as a key
/// (`_G.setfenv`). The name of a variable is none in code.
fn names_the_environment(chunk: &Chunk) -> bool {
    chunk.functions.iter().flat_map(|function| &function.constants).any(|constant| match *constant {
        Constant::String(index) => index
            .checked_sub(1)
            .and_then(|index| chunk.string_table.get(index))
            .is_some_and(|name| matches!(*name, b"getfenv" | b"setfenv")),
        _ => false,
    })
}

fn refusal(stop: Stop) -> DecompileFailure {
    let Stop::Refused(proto, fault) = stop else { return budget::exceeded("output_bytes") };
    let message = format!("prototype {}, pc {}: {}", proto.0, fault.pc.0, fault.reason);
    let diagnostic = DecompileDiagnostic {
        stage: "core".into(),
        code: fault.reason.into(),
        function: format!("p{}", proto.0),
        message: message.clone(),
    };
    DecompileFailure { message, diagnostics: vec![diagnostic] }
}

/// A script Roblox could not compile is stored as a zero version byte and the
/// compiler's message, which is not Luau. Written as comments, one per line:
/// a lone `\r` ends a Luau comment as `\n` does, so both split lines.
fn compiler_message(message: &str) -> String {
    let mut source = String::from("-- Roblox could not compile this script");
    let message = message.replace("\r\n", "\n");
    let message = message.trim_end_matches(['\n', '\r']);
    if !message.is_empty() {
        source.push(':');
        for line in message.split(['\n', '\r']) {
            source.push_str(if line.is_empty() { "\n--" } else { "\n-- " });
            source.push_str(line);
        }
    }
    source
}
