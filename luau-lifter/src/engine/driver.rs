//! Request lifetime, validated input and retry policy. The job owns exactly
//! one mutable module at a time. An unsuccessful attempt drops all mutable
//! analyses and scopes before the next one starts.

mod calls;
mod finalize;
pub(super) mod lift;
mod link;
mod output;
mod route;
mod simplify;
mod trace;

use super::{EngineReport, Request, facts::Facts, input::Input};
use crate::{
    DecompileArtifact, DecompileFailure, DecompileOptions, compile_error_source, prof, profile,
    stats, upvalue_analysis, vector_spelling,
};
use ast::coalesce_locals::Sharing;

pub(super) fn run<'a>(
    request: Request<'a>,
    limits: super::Limits,
    report: Option<&mut EngineReport>,
    prepared: Option<Result<Input<'a>, DecompileFailure>>,
) -> Result<DecompileArtifact, DecompileFailure> {
    let mut options = request.settings.options();
    if request.settings.frames == super::CallFrames::Preserve {
        options.no_deinline = true;
        options.no_synth_helpers = true;
    }
    if options.compact_annotations && !(request.analysis && options.emit_binding_provenance) {
        return Err(DecompileFailure::message(
            "compact annotations require an artifact API with binding provenance",
        ));
    }
    let _total_timer = prof::Timer::new(&prof::TOTAL);
    let profile_context = profile::context(request.script_name, request.bytecode);
    let _profile_context = ast::telemetry::enter(profile_context.clone());
    let _profile_file = ast::telemetry::Span::new("DECOMPILE");
    let libraries = request.settings.libraries();
    let assumed = super::recover::copies::Assumed {
        watched: request.settings.frames == super::CallFrames::Relaxed,
        standard: libraries == super::Libraries::Standard || request.encode_key == 203 && libraries != super::Libraries::Replaceable,
    };
    ast::telemetry::count("input_bytes", request.bytecode.len() as u64);
    let (mut facts, mut raw) = {
        let _span = ast::telemetry::Span::new("DESER_LIFT");
        let _timer = prof::Timer::new(&prof::DESER_LIFT);
        match prepared
            .unwrap_or_else(|| Input::read(request.bytecode, request.encode_key, limits))?
        {
            Input::CompilerMessage(msg) => {
                let mut output = super::budget::Output::new(msg.len(), limits.output_bytes);
                compile_error_source(&msg, &mut output).map_err(|_| output.error())?;
                return Ok(DecompileArtifact {
                    source: output.source,
                    upvalue_analysis: None,
                });
            }
            Input::Program(input) => {
                let calls = (!options.no_deinline).then_some((assumed, &[][..]));
                Facts::build(input, request.analysis, calls)?
            },
        }
    };
    let mut sharing = Default::default();
    let mut calls = Default::default();
    let mut loops_apart = false;
    let mut stats_report = EngineReport::default();
    let mut remaining = limits.attempts;
    // Functions that failed with calls put back in them.
    let mut kept = Vec::new();
    let mut report = report.or_else(|| stats::enabled().then_some(&mut stats_report));
    loop {
        remaining = remaining
            .checked_sub(1)
            .ok_or_else(|| super::budget::exceeded("attempts"))?;
        let _calls = ast::set_list::keep_calls_apart(calls);
        if let Some(report) = report.as_deref_mut() {
            report.attempts += 1;
        }
        let ctx = Context::new(request, &facts, options, sharing, loops_apart, calls);
        match attempt(
            &ctx,
            &mut raw,
            &profile_context,
            limits.output_bytes,
            report.as_deref_mut(),
        ) {
            Ok(artifact) => return Ok(artifact),
            Err(Stop::Sharing(next)) => sharing = next,
            Err(Stop::Compact) => options.compact_style = true,
            Err(Stop::Failure(failure)) if !loops_apart && failure.message == RESIDUAL_CONTROL => loops_apart = true,
            // A call may not fit where the code it stands for does: once more
            // with that code as it is, in the functions that failed if they
            // are known, and else in all.
            Err(stop @ (Stop::List(_) | Stop::Failure(_))) if facts.restored.any() => {
                if ast::env_flag!("MEDAL_TRACE_RESTORE") {
                    eprintln!("RESTORE given up: {stop:?}");
                }
                let Input::Program(input) =
                    Input::read(request.bytecode, request.encode_key, limits)?
                else {
                    unreachable!("the same bytecode was read before");
                };
                let failed = match &stop {
                    Stop::Failure(failure) => failure.diagnostics.iter()
                        .filter_map(|diagnostic| diagnostic.function.strip_prefix('p')?.parse().ok())
                        .filter(|&function: &usize| facts.restored.calls.get(function).is_some_and(|calls| !calls.is_empty()))
                        .collect(),
                    _ => Vec::new(),
                };
                let calls = (!failed.is_empty() && kept.is_empty()).then(|| {
                    kept = failed;
                    (assumed, &kept[..])
                });
                (facts, _) = Facts::build(input, false, calls)?;
                sharing = Default::default();
            }
            Err(Stop::List(next)) => calls = next,
            Err(Stop::Failure(error)) => return Err(error),
        }
    }
}

/// What is said where some control flow has no source form.
const RESIDUAL_CONTROL: &str = "control-flow structuring failed: residual goto/label would be invalid Luau";

#[derive(Debug)]
enum Stop {
    Failure(DecompileFailure),
    Sharing(Sharing),
    Compact,
    List(ast::set_list::Calls),
}

impl From<DecompileFailure> for Stop {
    fn from(error: DecompileFailure) -> Self {
        Self::Failure(error)
    }
}

struct Context<'a, 'input> {
    request: Request<'a>,
    facts: &'a Facts<'input>,
    options: DecompileOptions,
    sharing: Sharing,
    /// See [`cfg::function::Function::loops_apart`].
    loops_apart: bool,
    calls: ast::set_list::Calls,
    globals: std::sync::Arc<ast::ChunkGlobals>,
    vector_spelling: ast::materialize_vectors::VectorSpelling,
}

const _: fn() = || {
    fn assert_sync<T: Sync>() {}
    assert_sync::<Context<'_, '_>>();
};

impl<'a, 'input> Context<'a, 'input> {
    fn adaptive_calls(&self) -> bool {
        self.request.settings.engine == super::Engine::Adaptive
            && !self.options.no_deinline
            && self.calls != ast::set_list::Calls::Inlined
    }

    fn retained_calls(&self) -> Option<&super::recover::calls::RetainedCalls> {
        self.adaptive_calls().then(|| self.facts.retained_calls())
    }

    fn new(
        request: Request<'a>,
        facts: &'a Facts<'input>,
        options: DecompileOptions,
        sharing: Sharing,
        loops_apart: bool,
        calls: ast::set_list::Calls,
    ) -> Self {
        let mut globals = facts.globals.clone();
        if sharing > ast::coalesce_locals::Sharing::Deferred {
            std::sync::Arc::make_mut(&mut globals)
                .defined_on
                .fill(u32::MAX);
        }
        if request.encode_key == 203 && !globals.reused_registers {
            std::sync::Arc::make_mut(&mut globals).reused_registers = true;
        }
        let vector_spelling = vector_spelling(&globals, request.encode_key == 203);
        Self {
            request,
            facts,
            options,
            sharing,
            loops_apart,
            calls,
            globals,
            vector_spelling,
        }
    }

    fn dump(&self, stage: &str, body: &ast::Block) {
        static DUMP_STAGES: std::sync::LazyLock<Option<String>> =
            std::sync::LazyLock::new(|| std::env::var("MEDAL_DUMP_AST_STAGES").ok());
        let dump_stages = &*DUMP_STAGES;
        if dump_stages.as_deref().is_some_and(|selection| {
            selection == "all"
                || selection
                    .split(',')
                    .any(|selected| selected.trim() == stage)
        }) {
            eprintln!(
                "---- AST-STAGE {stage} {} ----\n{body}\n---- END AST-STAGE {stage} ----",
                self.request.script_name.unwrap_or("?")
            );
        }
    }
}

fn attempt(
    ctx: &Context<'_, '_>,
    raw: &mut Option<upvalue_analysis::RawUpvalueAnalysis>,
    profile: &Option<ast::telemetry::Context>,
    output_limit: usize,
    mut report: Option<&mut EngineReport>,
) -> Result<DecompileArtifact, Stop> {
    ast::reset_local_ids();
    let stats_scope = ast::reconstruction_stats::enter(stats::enabled());
    let call_origins =
        ast::call_origins::enter(ctx.request.analysis && ctx.options.emit_binding_provenance);
    let _search = ctx.facts.search();
    let _evidence = ast::deinline::evidence::enter_shared(ctx.facts.copies.clone());

    let units = lift::prepare(ctx, report.as_deref_mut(), profile);
    let link::Linked {
        mut body,
        helpers,
        diagnostics,
        mut lineage,
        freshness,
    } = link::lower(ctx, units, profile);
    ctx.dump("linked", &body);

    // The function index uses this root address. Keep the block stationary
    // until the guard is dropped and refresh only across topology changes.
    let functions = ast::functions::Chunk::of(&body);
    let functions = calls::recover(
        ctx,
        &mut body,
        helpers,
        &mut lineage,
        functions,
        report.as_deref_mut(),
    );
    let mut local_producers = Vec::new();
    ast::local_declarations::join_first_values(&mut body);
    let kept = functions_in_variables(&ctx.facts.chunk);
    let named = ast::called_literals::name_called_literals(&mut body, &|prototype| kept.contains(&prototype));
    local_producers.extend(named.filter(|_| ctx.request.analysis));
    let (functions, names) = simplify::run(ctx, &mut body, functions, &mut local_producers);
    finalize::check_control(&body, ctx.facts.chunk.main, diagnostics)?;
    let presentation = finalize::prepare(ctx, &mut body, freshness, local_producers)?;
    drop(functions);

    let printed = output::write(ctx, &body, output_limit)?;
    if stats::enabled() {
        stats::record(
            ctx.request.script_name,
            stats_scope.finish_with_owner(&body, Some(ctx.facts.chunk.main)),
            report.as_deref().cloned().unwrap_or_default(),
        );
    }
    Ok(output::assemble(
        ctx,
        body,
        printed,
        raw.take(),
        lineage,
        names,
        presentation,
        call_origins,
    ))
}

/// The prototypes whose closure the bytecode copies out of the register it was
/// made in: that register was a variable.
fn functions_in_variables(chunk: &crate::deserializer::chunk::Chunk) -> rustc_hash::FxHashSet<usize> {
    use crate::{deserializer::constant::Constant, instruction::Instruction, op_code::OpCode, temporaries::{Access, accesses}};
    let mut kept = rustc_hash::FxHashSet::default();
    for function in &chunk.functions {
        let code = &function.instructions;
        for (pc, instruction) in code.iter().enumerate() {
            let Instruction::AD { op_code: op_code @ (OpCode::LOP_NEWCLOSURE | OpCode::LOP_DUPCLOSURE), a, d, .. } = *instruction else { continue };
            let prototype = match op_code {
                OpCode::LOP_NEWCLOSURE => function.functions.get(d as usize).copied(),
                _ => match function.constants.get(d as usize) { Some(&Constant::Closure(prototype)) => Some(prototype), _ => None },
            };
            for next in pc + 1..code.len() {
                if matches!(code[next], Instruction::BC { op_code: OpCode::LOP_MOVE, b, .. } if b == a) {
                    kept.extend(prototype);
                    break;
                }
                let mut written = false;
                accesses(code, next, None, &mut |access, register| written |= register == a && matches!(access, Access::Write));
                if written { break; }
            }
        }
    }
    kept
}
