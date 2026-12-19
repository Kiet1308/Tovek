//! Lower residual CFGs and link closure arguments only after every worker
//! has published its own body. Keep numeric diagnostics in occurrence order.

use super::{
    Context,
    lift::{Handle, ID_STRIDE, Unit, Units, Work},
};
use crate::{
    DecompileDiagnostic, collect_linked_upvalue_bindings, decompile_function, folded_capture_slots,
    prof, unsupported_structuring_sentinel,
};
use ast::link_upvalues::link_upvalues;
use by_address::ByAddress;
use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use std::collections::BTreeMap;
use triomphe::Arc;

pub(super) struct Helpers {
    pub chunk_orphans: Vec<(ast::RcLocal, ast::Closure)>,
    pub nested_orphans: bool,
    pub named_store_folds: bool,
    pub twins: Vec<(Handle, Handle, Vec<ast::RcLocal>)>,
    pub twin_slots: Vec<usize>,
    pub loaded_constants: ast::closure_identity::LoadedConstants,
}

pub(super) struct Lineage {
    pub linked_upvalue_bindings: BTreeMap<String, Vec<Vec<ast::RcLocal>>>,
    // Both alternatives have the same function identity. Exactly one is
    // published for a closure site, chosen together with its printed body.
    pub traces: super::trace::Selection,
}

pub(super) struct Freshness {
    pub copies: usize,
    pub folded: bool,
}

pub(super) struct Linked {
    pub body: ast::Block,
    pub helpers: Helpers,
    pub diagnostics: Vec<DecompileDiagnostic>,
    pub lineage: Lineage,
    pub freshness: Freshness,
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

pub(super) fn lower(
    ctx: &Context<'_, '_>,
    units: Units,
    profile_context: &Option<ast::telemetry::Context>,
) -> Linked {
    let Units {
        lifted,
        twins,
        loaded_constants,
    } = units;
    let facts = ctx.facts;
    let chunk = &facts.chunk;
    let capture_effects = &facts.captures;
    let inlined_prototypes = &facts.inlined;
    let held_copies = &facts.contains_copies;
    let self_updates = &facts.self_updates;
    let options = ctx.options;
    let sharing = ctx.sharing;
    let loops_apart = ctx.loops_apart;
    let emit_upvalue_analysis = ctx.request.analysis;
    let main = Arc::clone(&lifted.first().unwrap().0);
    // Lifting (above) minted ids below the stride. Each function has a
    // disjoint, stride-spaced id range keyed by its position in the
    // deterministic lift order, so the ids it mints are independent of
    // scheduling once the loop is parallelized, and lifting can number a
    // single block's versions. STRIDE is far above any plausible
    // per-function local count. The output does NOT depend on the absolute
    // id values (only on the per-function creation ORDER, which is
    // thread-independent), so no post-merge renumber is needed.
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
    let decompile_one = |(func_idx, (ast_function, function, upvalues_in)): (usize, Unit)| {
        use std::panic;
        let mut function = match function {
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
        function.loops_apart = loops_apart;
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

                let mut body = ast_function.lock();
                body.body
                    .0
                    .push(ast::Comment::new("failed to decompile".into()).into());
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
    let decompiled = crate::engine::schedule::functions(
        lifted,
        total_instructions,
        |(_, work, _)| work.weight(),
        decompile_one,
    );
    drop(par_timer);
    drop(profile_parallel);
    let mut function_diagnostics = Vec::new();
    let mut function_traces = Vec::new();
    let mut upvalues = FxHashMap::default();
    for (function, values, diagnostic, trace) in decompiled {
        if emit_upvalue_analysis && options.emit_binding_provenance {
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
    let mut twin_slots = Vec::new();
    let twins = twins
        .into_iter()
        .map(|(original, twin, primary)| {
            // Every lowered unit published an entry, including a refused one.
            let inputs = upvalues
                .remove(&ByAddress(twin.clone()))
                .expect("lifted presentation body");
            if !function_traces.is_empty() {
                twin_slots.push(primary);
            }
            (original, twin, inputs)
        })
        .collect::<Vec<_>>();
    // Keyed by every function body: kept, it would make each body look
    // shared to the passes that copy a shared one before changing it.
    drop(upvalues);
    Linked {
        body,
        helpers: Helpers {
            chunk_orphans,
            nested_orphans,
            named_store_folds,
            twins,
            twin_slots,
            loaded_constants,
        },
        diagnostics: function_diagnostics,
        lineage: Lineage {
            linked_upvalue_bindings,
            traces: super::trace::Selection {
                bodies: function_traces,
                ..Default::default()
            },
        },
        freshness: Freshness {
            copies: fresh_copies,
            folded: !folded_slots.is_empty(),
        },
    }
}
