//! What a caller asks for, around the core: options, limits, refusals and
//! reports.

use super::{
    EngineReport, Libraries, Limits, Request, budget,
    input::Input,
    report::Route,
    run::{self, Settings, Stop, Workspace},
};
use crate::{
    DecompileArtifact, DecompileDiagnostic, DecompileFailure, chunk_globals, code_names_environment_function,
    compile_error_source, stats, upvalue_analysis::RawUpvalueAnalysis,
};
use std::cell::RefCell;

thread_local! { static WORK: RefCell<Workspace> = RefCell::default(); }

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
            let mut output = budget::Output::new(message.len(), limits.output_bytes);
            compile_error_source(&message, &mut output).map_err(|_| output.error())?;
            return Ok(DecompileArtifact { source: output.source, upvalue_analysis: None });
        }
        Input::Program(input) => input,
    };
    if limits.attempts == 0 {
        return Err(budget::exceeded("attempts"));
    }
    let chunk = input.into_chunk();
    if chunk_globals(&chunk).unspellable && code_names_environment_function(&chunk) {
        return Err(DecompileFailure::message("a global name no identifier spells, in a chunk that names getfenv or setfenv"));
    }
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
    let mut work = WORK.take();
    if !request.analysis && report.is_none() && !stats::enabled() {
        let done = run::source(&chunk, &settings, &mut work);
        WORK.set(work);
        return done.map(|source| DecompileArtifact { source, upvalue_analysis: None }).map_err(refusal);
    }
    let done = run::seen(&chunk, &settings, options.compact_annotations, &mut work);
    WORK.set(work);
    let seen = done.map_err(|stop| {
        if let (Some(report), &Stop::Refused(proto, fault)) = (report.as_deref_mut(), &stop) {
            report.functions = vec![Route::refused(&chunk, proto, fault.pc, fault.reason)];
        }
        refusal(stop)
    })?;
    let told = EngineReport { attempts: 1, functions: seen.routes(&chunk), calls: seen.calls(&chunk.string_table) };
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
