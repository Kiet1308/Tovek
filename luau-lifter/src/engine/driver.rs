//! Decompile a verified chunk. Only decisions that reduce pressure or
//! preserve a list boundary can restart a plan. The input stays alive and
//! every attempt owns its AST, diagnostics and reconstruction ledgers.

mod route;
use super::{
    Engine, EngineReport, Request,
    facts::Facts,
    input::Input,
    ir::{Pc, Refusal},
};
use crate::*;

pub(super) fn run(
    request: Request<'_>,
    report: Option<&mut EngineReport>,
) -> Result<DecompileArtifact, DecompileFailure> {
    let mut options = request.settings.options();
    if options.compact_annotations && !(request.analysis && options.emit_binding_provenance) {
        return Err(DecompileFailure::message(
            "compact annotations require an artifact API with binding provenance",
        ));
    }
    let _total_timer = prof::Timer::new(&prof::TOTAL);
    let profile_context = profile::context(request.script_name, request.bytecode);
    let _profile_context = ast::telemetry::enter(profile_context.clone());
    let _profile_file = ast::telemetry::Span::new("DECOMPILE");
    ast::telemetry::count("input_bytes", request.bytecode.len() as u64);
    let (facts, mut raw) = {
        let _span = ast::telemetry::Span::new("DESER_LIFT");
        let _timer = prof::Timer::new(&prof::DESER_LIFT);
        match Input::read(request.bytecode, request.encode_key)? {
            Input::CompilerMessage(msg) => {
                return Ok(DecompileArtifact {
                    source: compile_error_source(&msg),
                    upvalue_analysis: None,
                });
            }
            Input::Program(input) => Facts::build(input, request.analysis)?,
        }
    };
    let mut sharing = Default::default();
    let mut calls = Default::default();
    let mut stats_report = EngineReport::default();
    let mut report = report.or_else(|| stats::enabled().then_some(&mut stats_report));
    loop {
        let _calls = ast::set_list::keep_calls_apart(calls);
        if let Some(report) = report.as_deref_mut() {
            report.attempts += 1;
        }
        match attempt(
            &facts,
            request,
            options,
            &mut raw,
            &profile_context,
            sharing,
            report.as_deref_mut(),
        )? {
            DecompileAttempt::Complete(artifact) => return Ok(artifact),
            DecompileAttempt::Retry(next) => sharing = next,
            DecompileAttempt::RetryCompact => options.compact_style = true,
            DecompileAttempt::RetryCalls(next) => calls = next,
        }
    }
}

enum DecompileAttempt {
    Complete(DecompileArtifact),
    Retry(ast::coalesce_locals::Sharing),
    /// Locals sharing all the storage they may still need more than Luau
    /// allows: write branches as `if` expressions, which declare none.
    RetryCompact,
    /// A list constructor did not become one again: rebuild fewer calls.
    RetryCalls(ast::set_list::Calls),
}

enum Work {
    General(Function),
    Checked(Option<Box<cfg::provenance::FunctionTrace>>),
}

impl Work {
    fn weight(&self) -> usize {
        match self {
            Self::General(graph) => graph.graph().node_count(),
            Self::Checked(_) => 0,
        }
    }
}

/// Loaded bytecode can expose an individual function as its entry point.
/// Luau source chunks receive every argument through ... . Bind a fixed
/// prefix once. A variadic entry needs a function boundary so that reads of
/// ... inside it still start after that prefix and preserve trailing nils.
fn as_module_body(function: ast::Function) -> ast::Block {
    if function.parameters.is_empty() {
        return function.body;
    }
    let arguments = ast::RValue::VarArg(ast::VarArg);
    if function.is_variadic {
        let entry = ast::Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(function))),
            upvalues: Vec::new(),
        };
        let invocation = ast::Call::new(entry.into(), vec![arguments]);
        return ast::Block(vec![ast::Return::new(vec![invocation.into()]).into()]);
    }
    let mut body = function.body;
    let params = function
        .parameters
        .into_iter()
        .map(ast::LValue::Local)
        .collect();
    let mut declaration = ast::Assign::new(params, vec![arguments]);
    declaration.prefix = true;
    body.0.insert(0, declaration.into());
    body
}

fn attempt(
    facts: &Facts<'_>,
    request: Request<'_>,
    options: DecompileOptions,
    raw_upvalue_analysis: &mut Option<upvalue_analysis::RawUpvalueAnalysis>,
    profile_context: &Option<ast::telemetry::Context>,
    sharing: ast::coalesce_locals::Sharing,
    mut report: Option<&mut EngineReport>,
) -> Result<DecompileAttempt, DecompileFailure> {
    // The capture and search facts are immutable; the ledgers are per attempt.
    ast::reset_local_ids();
    let stats_scope = ast::reconstruction_stats::enter(stats::enabled());
    let emit_upvalue_analysis = request.analysis;
    let call_origins =
        ast::call_origins::enter(emit_upvalue_analysis && options.emit_binding_provenance);
    let script_name = request.script_name;
    let profile_deser = ast::telemetry::Span::new("DESER_LIFT");
    let deser_timer = prof::Timer::new(&prof::DESER_LIFT);
    let _reconstruction_search = facts.search();
    let _inlined_copies = ast::deinline::evidence::enter_shared(facts.copies.clone());
    let chunk = &facts.chunk;
    let capture_effects = &facts.captures;
    let inlined_prototypes = &facts.inlined;
    let held_copies = &facts.contains_copies;
    let self_updates = &facts.self_updates;
    let lines_known = facts.lines_known;
    let mut globals = facts.globals.clone();
    if sharing > ast::coalesce_locals::Sharing::Deferred {
        std::sync::Arc::make_mut(&mut globals)
            .defined_on
            .fill(u32::MAX);
    }
    let vector_spelling = vector_spelling(&globals, request.encode_key == 203);
    const ID_STRIDE: u64 = 1 << 40;
    let mut lifted = Vec::new();
    let root_function_id = emit_upvalue_analysis.then(|| format!("root:p{}", chunk.main));
    let root_function = Arc::<Mutex<ast::Function>>::default();
    if let Some(root_function_id) = root_function_id.as_ref() {
        let mut root = root_function.lock();
        root.bytecode_proto_id = Some(chunk.main);
        root.bytecode_function_id = Some(root_function_id.clone());
    }
    let mut stack = vec![(root_function, chunk.main, root_function_id)];
    // A function Luau inlined keeps the form of its copies until the
    // calls are rebuilt; one lifted again as if it were none takes its
    // place then. Lines of inlined functions are copies only in others.
    let mut twins = Vec::new();
    let twin_globals = std::cell::OnceCell::new();
    let mut loaded_constants = ast::closure_identity::LoadedConstants::default();
    while let Some((ast_func, func_id, static_function_id)) = stack.pop() {
        ast::reconstruction_search::register_function(Arc::as_ptr(&ast_func) as usize, func_id);
        let lines = facts.source_lines(func_id);
        let typed_locals = {
            let proto = &chunk.functions[func_id];
            let (annotations, hints) = parameter_types_from_bytecode(
                proto.type_info.as_ref(),
                usize::from(proto.num_parameters),
                &chunk.userdata_type_names,
            );
            let mut ast_func = ast_func.lock();
            ast_func.parameter_annotations = annotations;
            ast_func.parameter_name_hints = hints;
            if lines.iter().any(Option::is_some) {
                ast_func.source_lines = ast::source_lines::SourceLines::of(
                    std::iter::once(proto.line_defined as u32)
                        .chain(lines.iter().copied().flatten()),
                );
            }
            typed_local_hints_from_bytecode(proto.type_info.as_ref(), &chunk.userdata_type_names)
        };
        let lifted_start = ast::current_local_id();
        let trace = emit_upvalue_analysis && options.emit_binding_provenance;
        let region = if request.settings.engine == Engine::Adaptive {
            route::lower(
                facts,
                func_id,
                &lines,
                static_function_id.as_deref().filter(|_| trace),
                (lifted.len() as u64 + 1) * ID_STRIDE,
            )
        } else {
            Err(Pc(0).issue(Refusal::Unsupported("general_requested")))
        };
        if let Some(report) = report.as_deref_mut() {
            report.record(
                lifted.len(),
                func_id,
                chunk.functions[func_id].instructions.len(),
                region.as_ref().err().copied(),
            );
        }
        if let Ok(output) = region {
            ast::telemetry::count("region_functions", 1);
            {
                let mut target = ast_func.lock();
                target.parameters = output.parameters;
                target.is_variadic = chunk.functions[func_id].is_vararg;
                target.body = output.body;
            }
            lifted.push((ast_func, Work::Checked(output.trace), output.upvalues));
            continue;
        }
        ast::telemetry::count("cfg_functions", 1);
        let (mut function, upvalues, child_functions) = Lifter::lift_with_lines(
            &chunk.functions,
            &chunk.string_table,
            chunk.version,
            func_id,
            static_function_id,
            &typed_locals,
            emit_upvalue_analysis && options.emit_binding_provenance,
            Some((lifted.len() as u64 + 1) * ID_STRIDE),
            &lines,
        );
        function.lifted_ids = lifted_start..ast::current_local_id();
        function.globals = globals.clone();
        if chunk.functions[func_id].constants.len() > i16::MAX as usize {
            std::sync::Arc::make_mut(&mut function.globals).sized_by_stores = false;
        }
        function.may_hold_closures = !child_functions.is_empty();
        // Unknown without line info.
        function.inlined_elsewhere = inlined_prototypes[func_id] || !lines_known;
        // One holding copies of others would lose the calls rebuilt in it.
        let twin = (inlined_prototypes[func_id]
            && lines_known
            && child_functions.is_empty()
            && !held_copies[func_id])
            .then(|| {
                let twin = Arc::<Mutex<ast::Function>>::default();
                {
                    let (original, mut copy) = (ast_func.lock(), twin.lock());
                    copy.bytecode_proto_id = original.bytecode_proto_id.or(Some(func_id));
                    copy.parameter_annotations = original.parameter_annotations.clone();
                    copy.parameter_name_hints = original.parameter_name_hints.clone();
                    copy.source_lines = original.source_lines;
                }
                twin
            });
        lifted.push((ast_func.clone(), Work::General(function), upvalues));
        if let Some(twin) = twin {
            let lifted_start = ast::current_local_id();
            let (mut function, upvalues, _) = Lifter::lift_with_lines(
                &chunk.functions,
                &chunk.string_table,
                chunk.version,
                func_id,
                None,
                &typed_locals,
                false,
                Some((lifted.len() as u64 + 1) * ID_STRIDE),
                &lines,
            );
            function.lifted_ids = lifted_start..ast::current_local_id();
            function.globals = twin_globals
                .get_or_init(|| {
                    std::sync::Arc::new(ast::ChunkGlobals {
                        inlined_lines: Vec::new(),
                        ..(*globals).clone()
                    })
                })
                .clone();
            function.may_hold_closures = false;
            twins.push((ast_func.clone(), twin.clone()));
            lifted.push((twin, Work::General(function), upvalues));
        }
        // The whole-program decompile order determines the monotonic
        // local-id assignment and thus the generated local names, so it
        // must be deterministic. `child_functions` is already in bytecode
        // (PC) order; sort it by the bytecode `func_index` (a STABLE sort,
        // so PC order breaks any `func_index` ties — the same proto can be
        // instantiated by several closure sites) for a fully reproducible
        // order independent of heap addresses.
        loaded_constants
            .record_prototype(child_functions.iter().map(|(function, _, _)| &function.0));
        for (child, func_index, _) in &child_functions {
            child.0.lock().inlined_by_compiler = inlined_prototypes[*func_index];
        }
        let mut children = child_functions
            .into_iter()
            .map(|(a, f, function_id)| (a.0, f, function_id))
            .collect::<Vec<_>>();
        children.sort_by_key(|&(_, func_index, _)| func_index);
        stack.extend(children);
    }

    let main = Arc::clone(&lifted.first().unwrap().0);
    // Lifting (above) minted ids below the stride. Each function has a
    // disjoint, stride-spaced id range keyed by its position in the
    // deterministic lift order, so the ids it mints are independent of
    // scheduling once the loop is parallelized, and lifting can number a
    // single block's versions. STRIDE is far above any plausible
    // per-function local count. The output does NOT depend on the absolute
    // id values (only on the per-function creation ORDER, which is
    // thread-independent), so no post-merge renumber is needed.
    drop(deser_timer);
    drop(profile_deser);
    let func_count = lifted.len() as u64;
    assert!(ast::current_local_id() < ID_STRIDE);
    let par_timer = prof::Timer::new(&prof::PAR_LOOP_WALL);
    let profile_parallel = ast::telemetry::Span::new("PAR_LOOP_WALL");
    // Decompile every function in parallel. Each function is independent
    // (its only cross-function coupling was the shared monotonic id
    // counter, now made per-function and scheduling-independent via the
    // stride-spaced base above). `catch_unwind` + the process-global quiet
    // panic hook isolate a panicking function without racing; the catch
    // appends an unlowered marker so the final chunk invariant reports a
    // failure instead of accepting a comment-only body.
    // Collect into an index-ordered Vec first so the result is
    // deterministic regardless of completion order, then build the map.
    use rayon::prelude::*;
    let decompile_one = |(func_idx, (ast_function, function, upvalues_in)): (
        usize,
        (Arc<Mutex<ast::Function>>, Work, Vec<ast::RcLocal>),
    )| {
        use std::{fmt::Write, panic};
        let function = match function {
            Work::General(function) => function,
            Work::Checked(trace) => return (ByAddress(ast_function), upvalues_in, None, trace),
        };

        // LOAD-BEARING for both single and batch determinism: every
        // closure that mints an `RcLocal` MUST re-base the thread-local
        // id counter here, as its first act, before any `RcLocal::new`.
        // The base depends only on `func_idx` (deterministic lift order),
        // so a function's ids are independent of the rayon worker that
        // runs it and of any sibling work stolen onto that worker —
        // including, under `decompile_batch`, functions from a *different*
        // script. Do not introduce id minting above this line or move the
        // serial tail into a rayon region without an equivalent re-base.
        ast::set_local_id_base((func_idx as u64 + 1) * ID_STRIDE);
        let function_id = function.id;
        let twin = !function.inlined_elsewhere
            && inlined_prototypes
                .get(function_id)
                .copied()
                .unwrap_or(false);
        let live_self_updates = self_updates.get(function_id).copied().unwrap_or(false)
            || twin && !held_copies.get(function_id).copied().unwrap_or(false);
        let holds_copies = held_copies.get(function_id).copied().unwrap_or(false);
        let readonly_upvalues = capture_effects
            .readonly
            .get(function_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let written_slots = capture_effects
            .refusal
            .is_none()
            .then_some(capture_effects.written.as_slice());
        let _profile_context =
            ast::telemetry::enter(profile_context.as_ref().map(|c| c.prototype(function_id)));
        let _profile_function = ast::telemetry::Span::new("FUNCTION");
        let mut args =
            std::panic::AssertUnwindSafe(Some((ast_function.clone(), function, upvalues_in)));

        // Panic suppression is handled process-globally by
        // install_quiet_panic_hook(). We must NOT swap the global
        // panic hook here: under the parallel `decompile-folder`
        // driver many threads run this concurrently, and racing
        // set_hook/take_hook corrupts the hook. catch_unwind alone
        // isolates the per-function panic.
        let result = panic::catch_unwind(move || {
            let _function_timer = prof::Timer::new(&prof::F_TOTAL);
            let (ast_function, function, upvalues_in) = args.take().unwrap();
            decompile_function(
                ast_function,
                function,
                upvalues_in,
                options.control_flow_policy,
                readonly_upvalues,
                written_slots,
                sharing,
                live_self_updates,
                holds_copies,
            )
        });

        match result {
            Ok(r) => r,
            Err(e) => {
                ast::telemetry::count("panicked_functions", 1);
                let panic_information = match e.downcast::<String>() {
                    Ok(v) => *v,
                    Err(e) => match e.downcast::<&str>() {
                        Ok(v) => v.to_string(),
                        _ => "Unknown Source of Error".to_owned(),
                    },
                };

                let mut message = String::new();
                writeln!(message, "failed to decompile").unwrap();
                // writeln!(message, "function {} panicked at '{}'", function_id, panic_information).unwrap();
                // if let Some(backtrace) = BACKTRACE.with(|b| b.borrow_mut().take()) {
                //     write!(message, "stack backtrace:\n{}", backtrace).unwrap();
                // }

                let mut body = ast_function.lock();
                body.body.extend(
                    message
                        .trim_end()
                        .split('\n')
                        .map(|s| ast::Comment::new(s.to_string()).into()),
                );
                // Keep the per-function isolation guarantee, but do
                // not turn a panic into a successful comment-only
                // function.  The explicit unlowered marker is
                // rejected by the chunk-level invariant after all
                // functions are joined, so this item is reported as
                // a real decompile failure instead of silently
                // dropping its code.
                body.body.extend(unsupported_structuring_sentinel().0);
                drop(body);
                (
                    ByAddress(ast_function),
                    Vec::new(),
                    Some(DecompileDiagnostic {
                        stage: "function".to_string(),
                        code: "panic".to_string(),
                        function: format!("p{function_id}"),
                        message: panic_information,
                    }),
                    None,
                )
            }
        }
    };
    // Handing functions to other workers costs more than a small
    // script's take.
    let total_instructions = facts.pc_count;
    let parallel = total_instructions >= PARALLEL_INSTRUCTIONS;
    let decompiled: Vec<_> = if parallel {
        // Schedule heaviest functions first via a work-stealing atomic cursor so a
        // large function near the end of `lifted` never becomes a straggler, while
        // keeping `func_idx` (local-id base) and result order 100% deterministic.
        use std::sync::atomic::{AtomicUsize, Ordering};
        let total = lifted.len();
        let mut indexed: Vec<(usize, _)> = lifted.into_iter().enumerate().collect();
        indexed.sort_by(|a, b| {
            b.1.1
                .weight()
                .cmp(&a.1.1.weight())
                .then_with(|| a.0.cmp(&b.0))
        });
        let tasks: Vec<Mutex<Option<_>>> = indexed
            .into_iter()
            .map(|item| Mutex::new(Some(item)))
            .collect();
        let results: Vec<Mutex<Option<_>>> = (0..total).map(|_| Mutex::new(None)).collect();
        let next = AtomicUsize::new(0);
        let workers = rayon::current_num_threads().min(total).max(1);
        (0..workers).into_par_iter().for_each(|_| {
            loop {
                let pos = next.fetch_add(1, Ordering::Relaxed);
                if pos >= total {
                    break;
                }
                if let Some((func_idx, item)) = tasks[pos].lock().take() {
                    let res = decompile_one((func_idx, item));
                    *results[func_idx].lock() = Some(res);
                }
            }
        });
        results
            .into_iter()
            .map(|slot| slot.into_inner().unwrap())
            .collect()
    } else {
        lifted.into_iter().enumerate().map(decompile_one).collect()
    };
    drop(par_timer);
    drop(profile_parallel);
    let mut function_diagnostics = Vec::new();
    let mut function_traces = Vec::new();
    let mut upvalues = FxHashMap::default();
    for (function, values, diagnostic, trace) in decompiled {
        if let Some(trace) = trace {
            function_traces.push(trace);
        }
        if let Some(diagnostic) = diagnostic {
            function_diagnostics.push(diagnostic);
        }
        upvalues.insert(function, values);
    }

    // The rayon driver thread participated in the pool, so its thread-local
    // id counter is now left at some function's (scheduling-dependent)
    // strided range. The single-threaded serial tail below runs on this
    // thread; pin the counter to a fixed value above every function range
    // so any local it mints (e.g. `split_reused_loop_local` in name_locals)
    // gets a deterministic id. Today those are all NAMED locals whose
    // rendering is id-independent, but this keeps determinism structural
    // rather than incidental.
    ast::set_local_id_base((func_count + 1) * ID_STRIDE);

    let main = ByAddress(main);
    upvalues.remove(&main);
    let mut main_function = Arc::try_unwrap(main.0).unwrap().into_inner();
    let mut chunk_orphans = std::mem::take(&mut main_function.orphans);
    let mut body = as_module_body(main_function);
    // Whether a nested function kept an orphan aside for the
    // de-inliner, or left a function-name fold to it.
    let (nested_orphans, named_store_folds) =
        upvalues
            .keys()
            .fold((false, false), |(orphans, folds), function| {
                let function = function.0.lock();
                (
                    orphans || !function.orphans.is_empty(),
                    folds || function.named_store_fold,
                )
            });
    let folded_slots = folded_capture_slots(chunk);
    let fresh_copies;
    let mut linked_upvalue_bindings = BTreeMap::new();
    {
        ptime!(S_LINK_UPVALUES);
        link_upvalues(&mut body, &mut upvalues);
        ast::link_upvalues::link_orphans(&mut chunk_orphans, &mut upvalues);
        // Copies of one shared closure constant its cache makes anew
        // on every run, then literals whose captured constant Luau
        // folded, read it again.
        fresh_copies = loaded_constants.mark_uncached_copies(&body);
        ast::folded_captures::read_folded_captures(&mut body, &folded_slots, &upvalues);
        if emit_upvalue_analysis {
            collect_linked_upvalue_bindings(&mut body, &mut linked_upvalue_bindings);
        }
    }
    let twins = twins
        .into_iter()
        .filter_map(|(original, twin)| {
            let inputs = upvalues.remove(&ByAddress(twin.clone()))?;
            Some((original, twin, inputs))
        })
        .collect::<Vec<_>>();
    // Keyed by every function body: kept, it would make each body look
    // shared to the passes that copy a shared one before changing it.
    drop(upvalues);
    // Opt-in, read-only stage snapshots for output-quality investigation.
    // Formatting has no emission observer here and never assigns names.
    static DUMP_STAGES: std::sync::LazyLock<Option<String>> =
        std::sync::LazyLock::new(|| std::env::var("MEDAL_DUMP_AST_STAGES").ok());
    let dump_stages = &*DUMP_STAGES;
    let dump_stage = |stage: &str, body: &ast::Block| {
        if dump_stages.as_deref().is_some_and(|selection| {
            selection == "all"
                || selection
                    .split(',')
                    .any(|selected| selected.trim() == stage)
        }) {
            eprintln!(
                "---- AST-STAGE {stage} {} ----\n{body}\n---- END AST-STAGE {stage} ----",
                script_name.unwrap_or("?")
            );
        }
    };
    dump_stage("linked", &body);
    // The passes below reach every function through this list, made
    // anew where one adds functions and dropped where one counts owners.
    let functions = ast::functions::Chunk::of(&body);
    let recover_calls = request.settings.engine == Engine::Adaptive
        && !options.no_deinline
        && ast::set_list::rebuilt_calls() != ast::set_list::Calls::Inlined
        && super::recover::calls::eligible(&body, facts);
    if recover_calls {
        let _span = ast::telemetry::Span::new("RECOVER_CLOSED_CALLS");
        let changed = super::recover::calls::whole_functions(&mut body, facts);
        ast::telemetry::count("closed_helper_calls", changed as u64);
    }
    // `r = c and x or d and y or r` from the jumps Luau compiles it
    // to, before the de-inliners compare helpers with their copies.
    ast::conditional_expressions::fold_value_chains(&mut body);
    // Reverse continuation cloning introduced while structuring inlined
    // early returns.  This is the structured cross-jumping half of P1:
    // exact common tails are shared before the statement de-inliner tries
    // to recover helper calls from the now-compact regions.
    if ast::env_flag!("MEDAL_DUMP_PRE_DEINLINE") {
        eprintln!(
            "---- PRE-DEINLINE {} ----
    {body}
    ---- END PRE-DEINLINE ----",
            script_name.unwrap_or("?")
        );
    }
    // Whether cross-jumping the tree as it stands changes nothing.
    let mut settled;
    {
        let _t = crate::prof::Timer::new(&crate::prof::S_FACTOR_INITIAL);
        let span = ast::telemetry::Span::ast("S_FACTOR_INITIAL", &body, true);
        let changed = ast::factor_common_tails::factor_common_tails(&mut body);
        ast::telemetry::count("changed_calls", u64::from(changed));
        span.finish_ast(&body, true);
        if changed {
            ast::functions::refresh(&body);
        }
        settled = !changed;
    }
    loop {
        ast::telemetry::count("deinline_factor_iterations", 1);
        let mut rewritten = false;
        if !options.no_deinline && ast::set_list::rebuilt_calls() != ast::set_list::Calls::Inlined {
            let _t = crate::prof::Timer::new(&crate::prof::S_DEINLINE);
            let span = ast::telemetry::Span::ast("S_DEINLINE", &body, true);
            // A literal kept aside back in the tree is scanned again.
            loop {
                let run = ast::deinline::deinline_orphans_in_with_literal_numbers(
                    &mut body,
                    &mut chunk_orphans,
                    nested_orphans,
                    !options.assume_standard_libraries,
                );
                rewritten |= run.changed;
                if !run.again {
                    break;
                }
            }
            span.finish_ast(&body, true);
        }
        // Replacing an inlined region by a call can make formerly
        // different branch tails identical. Cross-jump those fresh
        // tails, then let de-inline consume any newly exposed site.
        let changed = {
            let _t = crate::prof::Timer::new(&crate::prof::S_FACTOR_FIXEDPOINT);
            let span = ast::telemetry::Span::ast("S_FACTOR_FIXEDPOINT", &body, true);
            // The fixed-point check is part of each iteration. Keep
            // skipped walks distinct from a walk that changed nothing.
            let changed = if settled && !rewritten {
                ast::telemetry::count("skipped_settled", 1);
                false
            } else {
                ast::factor_common_tails::factor_common_tails(&mut body)
            };
            ast::telemetry::count("changed_calls", u64::from(changed));
            span.finish_ast(&body, true);
            changed
        };
        if !changed {
            break;
        }
        settled = false;
        ast::functions::refresh(&body);
    }
    // Give enclosing statement calls first choice of their original
    // constructors. Commit only records left after statement recovery.
    if recover_calls {
        let _span = ast::telemetry::Span::new("RECOVER_RECORD_CALLS");
        let changed = super::recover::calls::records(&mut body, facts);
        ast::telemetry::count("record_helper_calls", changed as u64);
    }
    {
        // The function-name folds the SSA inliner left for the
        // de-inliner: `M.F = F` -> `function M.F` where no call of
        // `F` was rebuilt.
        let _span = ast::telemetry::Span::new("S_FOLD_FUNCTION_NAMES");
        if named_store_folds {
            ast::fold_function_names::fold_function_names(&mut body);
            ast::functions::refresh(&body);
        }
    }
    dump_stage("statement_deinline", &body);
    if ast::link_upvalues::take_twins(&body, twins) {
        ast::functions::refresh(&body);
    }
    ast::conditional_expressions::fold_boolean_operands(&mut body);
    // Tier-B fallback for terminal continuations that cannot be hoisted
    // through every structured branch. It has its own bounded fixed point;
    // running de-inline again was measured byte-identical on the corpus.
    if !options.no_synth_helpers {
        ptime!(S_SYNTH_HELPERS);
        if ast::synthesize_terminal_helpers::synthesize_terminal_helpers(&mut body) > 0 {
            ast::functions::refresh(&body);
        }
    }
    {
        ptime!(S_CLEANUP_RETURNS);
        ast::cleanup_returns::return_after_loops(&mut body);
        ast::cleanup_returns::cleanup_redundant_returns(&mut body);
        ast::flatten_guards::flatten_terminal_tail_guards(&mut body);
    }
    // Restore the per-iteration snapshot of a by-value (`Upvalue::Copy`)
    // capture that out-of-SSA coalescing merged onto a mutated (loop)
    // variable (C6). Runs before `name_locals` so the `local snap = L` it
    // mints gets named, and before `inline_temps`/`copy_cleanup` (which then
    // protect it as a captured local).
    //
    // First, inlined copies of one shared closure constant that
    // de-inline left behind become one binding wherever their identity
    // can be compared (`closure_identity`). The closures recorded while
    // lifting tell when no copies exist, which skips the walk.
    {
        ptime!(S_MATERIALIZE);
        loaded_constants.share(&mut body);
        ast::materialize_value_captures::materialize_value_captures(&mut body);
    }
    if !options.no_deinline {
        ptime!(S_ARITH_DEINLINE);
        let span = ast::telemetry::Span::ast("S_ARITHMETIC_DEINLINE_EARLY", &body, true);
        ast::expr_deinline::arithmetic_deinline_early(&mut body);
        span.finish_ast(&body, true);
    }
    dump_stage("arithmetic_deinline", &body);
    ast::reroll_loops::reroll_unrolled_loops(&mut body, &globals);
    {
        ptime!(S_REHOIST_CONSTANTS);
        ast::rehoist_constants::rehoist_constants(&mut body);
    }
    if options.synthesize_arithmetic_loops {
        ptime!(S_REROLL_ARITHMETIC);
        ast::functions::unowned(&mut body, |body| {
            ast::reroll_arithmetic::reroll_arithmetic(body);
        });
    }
    // `x, y = f()` before naming sees the call's results land in `x, y`.
    ast::fold_tuple_copies::fold_tuple_copies(&mut body);
    let functions = functions.owning_no_locals();
    let legacy_naming = {
        ptime!(S_NAME_LOCALS);
        name_locals_with_evidence(
            &mut body,
            true,
            script_name,
            NameLocalOptions {
                dont_reuse_var: options.dont_reuse_var,
                vector_spelling,
            },
            emit_upvalue_analysis && options.emit_binding_provenance,
        )
    };
    dump_stage("named", &body);
    // §2.8: recover OOP colon-method definitions. Runs after name_locals
    // (so first params are named `p`/`pN`) and before inline_temps (whose
    // receiver-deref shapes — `p:sibling()`, `p._field`, `p.field = ..` —
    // this pass keys on must still be present). Renames a genuine
    // receiver param[0] to `self`; the formatter then emits colon-form.
    {
        ptime!(S_RECOVER_METHODS);
        ast::recover_methods::recover_methods(&mut body);
    }
    let functions = functions.unwrap_or_else(|| ast::functions::Chunk::of(&body));
    // `local v = a; if v then v = f(x) end`, left by a call rebuilt in
    // the branch, as `local v = a and f(x)` before temps fold.
    ast::conditional_expressions::fold_self_guards(&mut body);
    {
        ptime!(S_INLINE_TEMPS_1);
        ast::inline_temps::inline_single_use_temps(&mut body);
    }
    dump_stage("inline_temps", &body);
    // V2 keeps branch assignments/returns as statements. Select/phi
    // binding analysis happens before SSA destruction; emission does
    // not need to fold those regions into IfExpression initializers.
    {
        ptime!(S_COND_EXPRS);
        if options.compact_style {
            ast::conditional_expressions::reconstruct_conditional_expressions(&mut body);
        } else {
            ast::conditional_expressions::reconstruct_short_circuit_expressions(&mut body);
        }
    }
    // Expression helpers whose sites are already whole: rebuilt here,
    // the copies Luau made of their arguments fold into the call below
    // like any other argument temp. The later run takes the rest.
    if !options.no_deinline {
        ptime!(S_EXPR_DEINLINE);
        ast::expr_deinline::expr_deinline(&mut body);
    }
    // Rebuild declarative table trees from the leaves upward. Inlining a
    // child table can make a parent's formerly-separated field writes
    // contiguous, so the two monotone passes share capture facts and a
    // fixed point.
    {
        ptime!(S_REBUILD_TABLES);
        ast::inline_temps::rebuild_ui_expression_trees(&mut body);
    }
    dump_stage("ui_rebuild", &body);
    // Calls make property-assignment receivers hard to scan and can
    // already exist before the UI inliner. Restore the single-value
    // receiver temp after all UI-tree collapsing is complete.
    {
        ptime!(S_MATERIALIZE_CALL_RECEIVERS);
        ast::materialize_call_receivers::materialize_call_assignment_receivers(&mut body);
    }
    // Redundant local-copy cleanup (proposal §2.9 A): delete junk
    // `local dst = src` aliases and substitute `src` for `dst`. Runs
    // AFTER the second inline_temps (the copies are only stabilized once
    // all single-use temps + table rebuild are done) and BEFORE
    // expr_deinline (which neither creates nor consumes this idiom). With
    // pass (B) below it reproduces the source `lastStats.floors += 1`.
    {
        ptime!(S_COPY_CLEANUP);
        ast::copy_cleanup::copy_cleanup(&mut body);
    }
    dump_stage("copy_cleanup", &body);
    // Eliminate redundant `x = nil` stores left by SSA phi-node
    // materialization (a predeclared `local x` then explicit `x = nil` on
    // every path it stays nil). A forward "definitely-nil" dataflow deletes
    // a `x = nil` only when x is provably already nil there. Runs after
    // the write-count-gated `inline_single_use_temps`/`copy_cleanup`
    // (whose decisions a write-count change here must not perturb). BEFORE
    // `recover_guard_continue` (which must stay last).
    {
        ptime!(S_ELIMINATE_NIL);
        ast::eliminate_nil::eliminate_redundant_nil(&mut body);
    }
    // Expression-level de-inline (proposal §7): recover small pure scalar
    // helpers that `-O2` inlined as a sub-expression of a caller's
    // condition/RValue. Runs before normalize_conditions: the
    // latter De-Morgans a `not (helper-body)` call-site copy into a
    // disjunction that no longer matches the conjunctive helper body. Run
    // here while both sides retain their reconstructed expression trees; the
    // emitted `not helperName(args)` is then preserved by normalize.
    if !options.no_deinline {
        ptime!(S_EXPR_DEINLINE);
        ast::expr_deinline::expr_deinline(&mut body);
    }
    dump_stage("expression_deinline", &body);
    // Balance only after expression de-inline has had the original
    // scalar tree available for helper matching. Expanding a long
    // conditional before this point would hide recoverable helpers such
    // as `getEffectKind` behind fresh statement-level control flow.
    {
        ptime!(S_REBALANCE_EXPRS);
        ast::rebalance_expressions::rebalance_expressions(&mut body);
    }
    // P5: low-risk final cleanup. This may fold literal boolean branches,
    // so it runs before the final condition normalization/guard passes.
    {
        ptime!(S_CLEANUP_FINAL);
        ast::cleanup_final::cleanup_final(&mut body, script_name);
    }
    dump_stage("cleanup_final", &body);
    // Normalize boolean/condition shapes (proposal §10): collapse
    // reconstructed `if c then a else b` ternaries into and/or/not and
    // De-Morgan `not (...)` conditions. NaN-safe by default (relational
    // complements require proof for both operands) and never calls the
    // generic reducer, so it is safe before recover_guard_continue.
    {
        ptime!(S_NORMALIZE_CONDS);
        ast::terminal_returns::reconstruct_terminal_returns(&mut body);
        dump_stage("terminal_returns", &body);
        ast::canonicalize_branches::canonicalize_branches(&mut body);
        ast::one_pass_loops::unwrap_one_pass_loops(&mut body);
        ast::normalize_conditions::normalize_for_statement_output(&mut body, options.assume_no_nan);
    }
    // MUST remain the last pass that reduces/complements conditions.
    // Later select lowering only wraps values in literal `not`; the
    // manufactured `not (a < b)` would be turned into the NaN-unsafe
    // `a >= b` if any later pass reduced it.
    {
        ptime!(S_GUARD_CONTINUE);
        ast::recover_guard_continue::recover_guard_continue(&mut body);
    }
    // Late conditional/guard reconstruction can expose an already-dead
    // suffix after `return` (and Luau requires return to be last in its
    // block). This cleanup only truncates unreachable statements and
    // removes redundant function-tail void returns; it never rewrites a
    // condition, so the NaN-safety invariant above remains intact.
    {
        ptime!(S_CLEANUP_RETURNS);
        ast::cleanup_returns::return_after_loops(&mut body);
        ast::cleanup_returns::cleanup_redundant_returns(&mut body);
        ast::flatten_guards::flatten_terminal_tail_guards(&mut body);
    }
    dump_stage("final_guards", &body);
    // Presentation-only control flow runs after every helper matcher.
    // It keeps lexical declarations scoped and never complements a
    // comparison or moves a continue across a loop condition.
    ast::cleanup_control_flow::cleanup_control_flow(&mut body);
    dump_stage("final_control_flow", &body);
    // Luau has no `goto` or labels.  The structurer uses them only as an
    // internal edge representation, so allowing either AST node to reach
    // formatting would produce source that Luau cannot parse.  Keep this
    // as a hard chunk-level invariant (including every nested closure): a
    // future unsupported CFG shape must be reported as a decompile error,
    // never silently returned as invalid Luau.
    let residual = ast::functions::any(&body, |body| {
        body.any_statement(&mut |statement| {
            matches!(
                statement,
                ast::Statement::Goto(_)
                    | ast::Statement::Label(_)
                    | ast::Statement::NumForInit(_)
                    | ast::Statement::NumForNext(_)
                    | ast::Statement::GenericForInit(_)
                    | ast::Statement::GenericForNext(_)
            )
        })
    });
    if residual && ast::simplify_gotos::function_tree_has_residual_control(&body) {
        if function_diagnostics.is_empty() {
            function_diagnostics.push(DecompileDiagnostic {
                stage: "final_invariant".to_string(),
                code: "residual_control_flow".to_string(),
                function: format!("root:p{}", chunk.main),
                message: "final AST still contains an internal goto/label or loop marker"
                    .to_string(),
            });
        }
        return Err(DecompileFailure {
            message: "control-flow structuring failed: residual goto/label would be invalid Luau"
                .to_string(),
            diagnostics: function_diagnostics,
        });
    }
    // The final naming graph must not keep RcLocal references alive
    // during earlier cleanup (some passes inspect reference counts).
    // Import cleanup must precede the committed local introductions below.
    ast::fold_import_callees::fold_import_callees(&mut body);
    let mut local_producers = Vec::new();
    // Lower remaining scalar selects at their evaluation point. Only
    // literal `not` break guards are introduced; comparisons are never
    // complemented. No expression cleanup may erase these snapshots.
    let conditional_lowering = if chunk.version == 9 && !options.compact_style {
        ptime!(S_LOWER_SELECTS);
        let report = ast::lower_conditionals::lower_existing_conditionals(&mut body);
        if options.emit_binding_provenance {
            local_producers.push(ast::local_producers::Pass {
                pass: "conditional_lowering",
                rewrite_model: report.model,
                introduced_locals: report.introduced_locals,
                ledger: report.introduced_bindings.clone(),
            });
        }
        ast::telemetry::count("select_input", report.input_selects as u64);
        ast::telemetry::count("select_lowered", report.lowered_selects as u64);
        ast::telemetry::count("select_locals", report.introduced_locals as u64);
        ast::telemetry::count(
            "select_refused_statements",
            report.refused_statements.values().sum::<usize>() as u64,
        );
        ast::telemetry::count(
            "select_budget_exhausted",
            u64::from(report.budget_exhausted),
        );
        emit_upvalue_analysis.then(|| serde_json::to_value(report).expect("finite select report"))
    } else {
        None
    };
    let late_timer = prof::Timer::new(&prof::S_LATE);
    // Actual calls must survive folding; the constructor spellings of
    // bytecode constants below deliberately remain foldable.
    let input_fastcalls = chunk.functions.iter().any(|function| {
        function.instructions.iter().any(|instruction| {
            matches!(
                instruction,
                instruction::Instruction::BC {
                    op_code: op_code::OpCode::LOP_FASTCALL
                        | op_code::OpCode::LOP_FASTCALL1
                        | op_code::OpCode::LOP_FASTCALL2
                        | op_code::OpCode::LOP_FASTCALL2K
                        | op_code::OpCode::LOP_FASTCALL3,
                    ..
                }
            )
        })
    });
    let standard = super::present::standard_libraries(options, &globals);
    let mut census =
        (!standard).then(|| ast::preserve_builtin_calls::Census::of(&body, input_fastcalls));
    if let Some(census) = &census {
        ast::preserve_builtin_calls::preserve_builtin_calls(&mut body, census);
    }
    // Repeating decimals as the fractions the compiler folded. Every
    // pass before this one sees the raw literals, as the de-inliner's
    // constant-folded argument recovery (E2) will need.
    {
        let _span = ast::telemetry::Span::new("S_SPELL_CONSTANTS");
        let numbers = chunk
            .functions
            .iter()
            .flat_map(|function| &function.constants)
            .filter_map(|constant| match constant {
                deserializer::constant::Constant::Number(number) => Some(*number),
                _ => None,
            });
        ast::spell_constants::Fractions::of_constants(numbers).spell(&mut body);
    }
    if standard {
        ast::library_constants::spell_library_constants(&mut body, pristine_libraries(&globals));
    }
    let mut materialize_vectors = None;
    if chunk.functions.iter().any(|function| {
        function.constants.iter().any(|constant| {
            matches!(
                constant,
                deserializer::constant::Constant::Vector(..)
                    | deserializer::constant::Constant::VectorD(..)
            )
        })
    }) {
        census = None;
        if let Some(pass) = ast::materialize_vectors::spell_vectors(&mut body, vector_spelling)
            .map_err(DecompileFailure::message)?
        {
            if emit_upvalue_analysis {
                materialize_vectors = Some(serde_json::json!({
                    "model": pass.rewrite_model, "introduced_locals": pass.introduced_locals,
                    "introduced_bindings": pass.ledger,
                }));
            }
            if options.emit_binding_provenance {
                local_producers.push(pass);
            }
        }
    }
    if options.compact_style {
        let _span = ast::telemetry::Span::new("S_COMPACT_CONDITIONALS");
        census = None;
        ast::compact_conditionals::compact_conditionals(&mut body);
    }
    // A closure the bytecode makes anew stays new where the output
    // would share it (`fresh_closures`).
    if fresh_copies > 0 || may_print_shared_fresh_closures(chunk, !folded_slots.is_empty()) {
        let _span = ast::telemetry::Span::new("S_FRESH_CLOSURES");
        census = None;
        ast::fresh_closures::keep_fresh_closures(&mut body);
    }
    ast::compound_bases::fold_compound_bases(&mut body);
    let contract = super::present::builtin_contract(request.settings.libraries(), chunk, &globals);
    ast::untruncate_arguments::untruncate_with_contract(&mut body, contract, census.as_ref());
    // Preserve unfinished array stores and the original hash allocation.
    // An AUX word reading as an allocation only costs the walk.
    let mut table_open_list_snapshots = None;
    if chunk.functions.iter().any(|function| {
        function.instructions.iter().any(|instruction| {
            matches!(
                instruction,
                instruction::Instruction::BC {
                    op_code: op_code::OpCode::LOP_SETLIST | op_code::OpCode::LOP_NEWTABLE,
                    ..
                }
            )
        })
    }) {
        let _span = ast::telemetry::Span::new("S_RESERVE_TABLE_SLOTS");
        let reservation =
            ast::rebuild_table_literals::reserve_unfolded_table_slots(&mut body, census.as_ref());
        if reservation == Err(ast::rebuild_table_literals::OPEN_LIST_TAIL) {
            if let Some(pass) =
                ast::rebuild_table_literals::snapshot_open_list_constructors(&mut body)
            {
                if emit_upvalue_analysis {
                    table_open_list_snapshots = Some(serde_json::json!({
                        "model": pass.rewrite_model, "introduced_locals": pass.introduced_locals,
                        "introduced_bindings": pass.ledger,
                    }));
                }
                if options.emit_binding_provenance {
                    local_producers.push(pass);
                }
            }
            if let Err(refusal) =
                ast::rebuild_table_literals::reserve_unfolded_table_slots(&mut body, None)
            {
                use ast::set_list::Calls;
                return match ast::set_list::rebuilt_calls() {
                    Calls::Everywhere => Ok(DecompileAttempt::RetryCalls(Calls::OutOfLists)),
                    Calls::OutOfLists => Ok(DecompileAttempt::RetryCalls(Calls::Inlined)),
                    Calls::Inlined => Err(DecompileFailure::message(refusal)),
                };
            }
        } else if reservation == Err(ast::rebuild_table_literals::LARGE_ALLOCATION)
            && !globals.dynamic_environment
            && !globals.unspellable
            && !globals.written.contains(b"table".as_slice())
        {
            ast::rebuild_table_literals::create_large_allocations(&mut body);
            ast::rebuild_table_literals::reserve_unfolded_table_slots(&mut body, None)
                .map_err(DecompileFailure::message)?;
        } else {
            reservation.map_err(DecompileFailure::message)?;
        }
    }
    drop(late_timer);
    // Source `do` blocks the output flattened go back where a function
    // has more locals at once than Luau allows, before the final names
    // see their scopes.
    if ast::coalesce_locals::declared_locals_exceed_limit(&body) {
        ast::coalesce_locals::recoalesce_over_limit_functions(&mut body, sharing);
        if ast::coalesce_locals::declared_locals_exceed_limit(&body) {
            ast::coalesce_locals::scope_declarations_over_limit(&mut body);
        }
    }
    ast::eliminate_nil::inline_unwritten_nils(&mut body);
    let name_inference = {
        ptime!(S_REFINE_NAMES);
        ast::refine_names::refine_final_names(
            &body,
            ast::refine_names::Options {
                dont_reuse_var: options.dont_reuse_var,
                emit_report: emit_upvalue_analysis && options.emit_binding_provenance,
                ..Default::default()
            },
        )
    };
    // Width uses final names; this pass preserves captured writes and
    // introduces no bindings after the naming graph has been dropped.
    if !options.compact_style {
        let _span = ast::telemetry::Span::new("S_READABLE_CONDITIONALS");
        ast::compact_conditionals::readable_conditionals(&mut body);
    }
    // Temporaries left apart for the folding passes may, where some
    // did not fold, push a huge function past the local or register
    // limit, as may source locals of `do` blocks the output flattens:
    // decompile again sharing more storage up front, and last with
    // branches written as `if` expressions. A source Luau refuses is
    // no output.
    let over_limit = if ast::coalesce_locals::declared_locals_exceed_limit(&body) {
        Some("more locals at once than Luau allows (200)")
    } else if ast::register_pressure::registers_exceed_limit(&body) {
        Some("more registers than Luau allows (255)")
    } else {
        None
    };
    if let Some(limit) = over_limit {
        if let Some(next) = sharing.next() {
            ast::telemetry::count("eager_coalescing_retries", 1);
            return Ok(DecompileAttempt::Retry(next));
        }
        if !options.compact_style {
            ast::telemetry::count("compact_style_retries", 1);
            return Ok(DecompileAttempt::RetryCompact);
        }
        return Err(DecompileFailure::message(format!(
            "the output needs {limit}, even with locals sharing storage"
        )));
    }
    // `--!native` compiled the module natively; the hot comment leads
    // the source. A function's `@native` travels on its own node.
    if chunk.functions[chunk.main].flags & deserializer::function::LPF_NATIVE_MODULE != 0 {
        body.0.insert(0, ast::Comment::hot("native").into());
    }
    // No expression/condition mutation is permitted after this point.
    {
        let _span = ast::telemetry::Span::new("S_RETURN_TYPES");
        ast::return_types::annotate(&mut body);
    }
    drop(functions);
    let (out, source_occurrences, emission_map) = {
        ptime!(S_FORMAT);
        if emit_upvalue_analysis {
            ast::formatter::format_with_emission_map_options(
                &body,
                Default::default(),
                options.emit_binding_provenance,
                options.compact_annotations,
            )
            .map_err(|_| DecompileFailure::message("formatting failed"))?
        } else {
            let mut out = String::with_capacity(total_instructions.saturating_mul(32).max(4096));
            ast::formatter::Formatter::format(&body, &mut out, Default::default())
                .expect("a Display implementation returned an error unexpectedly");
            (out, Vec::new(), Default::default())
        }
    };
    if stats::enabled() {
        stats::record(
            script_name,
            stats_scope.finish(&body),
            report.as_deref().cloned().unwrap_or_default(),
        );
    }
    let upvalue_analysis = raw_upvalue_analysis.take().map(|raw| {
        let mut analysis = upvalue_analysis::reconcile_bindings(
            raw,
            &linked_upvalue_bindings,
            &out,
            &source_occurrences,
        );
        // The name audits are detailed reports, as binding provenance
        // is: a sidecar holds the upvalue facts a tool asks for.
        if options.emit_binding_provenance {
            analysis.source_recovery = Some(source_recovery::audit(
                chunk,
                &mut body,
                &analysis.functions,
            ));
            analysis.name_inference = Some(source_recovery::naming_report(
                name_inference,
                legacy_naming,
            ));
        }
        analysis.capture_effects = Some(capture_effects.report());
        analysis.conditional_lowering = conditional_lowering;
        analysis.materialize_vectors = materialize_vectors;
        analysis.table_open_list_snapshots = table_open_list_snapshots;
        if options.emit_binding_provenance {
            analysis.binding_provenance = Some(source_recovery::provenance_report(
                function_traces,
                &mut body,
                emission_map,
                local_producers,
                call_origins.take_report(),
            ));
        }
        analysis
    });
    Ok(DecompileAttempt::Complete(DecompileArtifact {
        source: out,
        upvalue_analysis,
    }))
}
