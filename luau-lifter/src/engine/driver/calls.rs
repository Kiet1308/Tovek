//! Module-wide helper reconstruction, capture repairs and the transition
//! from SSA binding identity to the first naming pass.

use super::{
    Context,
    link::{Helpers, Lineage},
};

pub(super) fn recover(
    ctx: &Context<'_, '_>,
    body: &mut ast::Block,
    helpers: Helpers,
    lineage: &mut Lineage,
    functions: ast::functions::Chunk,
    report: Option<&mut crate::engine::observe::EngineReport>,
) -> Option<ast::functions::Chunk> {
    let Helpers {
        mut chunk_orphans,
        nested_orphans,
        named_store_folds,
        twins,
        twin_slots,
        loaded_constants,
    } = helpers;
    let options = ctx.options;
    let request = ctx.request;
    let script_name = request.script_name;
    let facts = ctx.facts;
    let globals = &ctx.globals;
    let adaptive_calls = ctx.adaptive_calls();
    let recover_calls = adaptive_calls && crate::engine::recover::calls::eligible(body, facts);
    if recover_calls {
        let _span = ast::telemetry::Span::new("RECOVER_CLOSED_CALLS");
        let changed = crate::engine::recover::calls::whole_functions(body, facts, report);
        ast::telemetry::count("closed_helper_calls", changed as u64);
    }
    // `r = c and x or d and y or r` from the jumps Luau compiles it
    // to, before the de-inliners compare helpers with their copies; and
    // `v or d` however its tests came out.
    ast::conditional_expressions::fold_value_chains(body);
    ast::normalize_conditions::fold_self_tests(body);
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
    // The `if`s the source left empty, which no cleanup below drops.
    let source_empty = ast::cleanup_final::empty_ifs(body);
    // Whether cross-jumping the tree as it stands changes nothing.
    let mut settled;
    {
        let _t = crate::prof::Timer::new(&crate::prof::S_FACTOR_INITIAL);
        let span = ast::telemetry::Span::ast("S_FACTOR_INITIAL", body, true);
        let changed = ast::factor_common_tails::factor_common_tails(body);
        ast::telemetry::count("changed_calls", u64::from(changed));
        span.finish_ast(body, true);
        if changed {
            ast::functions::refresh(body);
        }
        settled = !changed;
    }
    loop {
        ast::telemetry::count("deinline_factor_iterations", 1);
        let mut rewritten = false;
        if !options.no_deinline && ast::set_list::rebuilt_calls() != ast::set_list::Calls::Inlined {
            let _t = crate::prof::Timer::new(&crate::prof::S_DEINLINE);
            let span = ast::telemetry::Span::ast("S_DEINLINE", body, true);
            // A literal kept aside back in the tree is scanned again.
            loop {
                let run = ast::deinline::deinline_orphans_in_with_literal_numbers(
                    body,
                    &mut chunk_orphans,
                    nested_orphans,
                    !options.assume_standard_libraries,
                );
                rewritten |= run.changed;
                if !run.again {
                    break;
                }
            }
            span.finish_ast(body, true);
        }
        // Replacing an inlined region by a call can make formerly
        // different branch tails identical. Cross-jump those fresh
        // tails, then let de-inline consume any newly exposed site.
        let changed = {
            let _t = crate::prof::Timer::new(&crate::prof::S_FACTOR_FIXEDPOINT);
            let span = ast::telemetry::Span::ast("S_FACTOR_FIXEDPOINT", body, true);
            // The fixed-point check is part of each iteration. Keep
            // skipped walks distinct from a walk that changed nothing.
            let changed = if settled && !rewritten {
                ast::telemetry::count("skipped_settled", 1);
                false
            } else {
                ast::factor_common_tails::factor_common_tails(body)
            };
            ast::telemetry::count("changed_calls", u64::from(changed));
            span.finish_ast(body, true);
            changed
        };
        if !changed {
            break;
        }
        settled = false;
        ast::functions::refresh(body);
    }
    // Tails moved out of both arms can leave an `if` with nothing in it.
    let mut emptied = false;
    ast::functions::each(body, |body, _| emptied |= ast::cleanup_final::remove_empty_ifs(body, &source_empty));
    if emptied {
        ast::functions::refresh(body);
    }
    // Give enclosing statement calls first choice of their original
    // constructors. Commit only records left after statement recovery.
    // Guarded regions have their own per-helper stack and capture proof.
    if adaptive_calls && !facts.globals.dynamic_environment {
        let guards = crate::engine::recover::calls::guarded(
            body,
            facts,
            request.settings.frames == crate::engine::CallFrames::Relaxed,
        );
        ast::telemetry::count("guarded_helper_calls", guards as u64);
    }
    if recover_calls {
        if crate::engine::present::standard_libraries(options, globals) {
            let changed = crate::engine::recover::calls::nested(body, facts);
            if changed > 0 {
                ast::functions::refresh(body);
                ast::telemetry::count("nested_closure_calls", changed as u64);
            }
        }
        let _span = ast::telemetry::Span::new("RECOVER_RECORD_CALLS");
        let changed = crate::engine::recover::calls::records(body, facts);
        ast::telemetry::count("record_helper_calls", changed as u64);
    }
    {
        // The function-name folds the SSA inliner left for the
        // de-inliner: `M.F = F` -> `function M.F` where no call of
        // `F` was rebuilt.
        let _span = ast::telemetry::Span::new("S_FOLD_FUNCTION_NAMES");
        if named_store_folds {
            ast::fold_function_names::fold_function_names(body);
            ast::functions::refresh(body);
        }
    }
    ctx.dump("statement_deinline", body);
    let traces = &mut lineage.traces;
    if ast::link_upvalues::take_twins_observing(body, twins, |index| {
        if let Some(&primary) = twin_slots.get(index) {
            traces.install(primary);
        }
    }) {
        ast::functions::refresh(body);
    }
    // Keep the original ordering across all other occurrences. Never merge
    // the definitions of the unused alternative into the chosen body.
    for primary in twin_slots {
        traces.bodies[primary + 1] = None;
    }
    ast::conditional_expressions::fold_boolean_operands(body);
    // Tier-B fallback for terminal continuations that cannot be hoisted
    // through every structured branch. It has its own bounded fixed point;
    // running de-inline again was measured byte-identical on the corpus.
    if !options.no_synth_helpers {
        ptime!(S_SYNTH_HELPERS);
        if ast::synthesize_terminal_helpers::synthesize_terminal_helpers(body) > 0 {
            ast::functions::refresh(body);
        }
    }
    {
        ptime!(S_CLEANUP_RETURNS);
        ast::functions::ControlWork::select(body).returns();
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
        loaded_constants.share(body);
        ast::materialize_value_captures::materialize_value_captures(body);
    }
    if !options.no_deinline {
        ptime!(S_ARITH_DEINLINE);
        let span = ast::telemetry::Span::ast("S_ARITHMETIC_DEINLINE_EARLY", body, true);
        ast::expr_deinline::arithmetic_deinline_early(body);
        span.finish_ast(body, true);
    }
    ctx.dump("arithmetic_deinline", body);
    ast::reroll_loops::reroll_unrolled_loops(body, globals);
    {
        ptime!(S_REHOIST_CONSTANTS);
        ast::rehoist_constants::rehoist_constants(body);
    }
    if options.synthesize_arithmetic_loops {
        ptime!(S_REROLL_ARITHMETIC);
        ast::functions::unowned(body, |body| {
            ast::reroll_arithmetic::reroll_arithmetic(body);
        });
    }
    // `x, y = f()` before naming sees the call's results land in `x, y`.
    ast::fold_tuple_copies::fold_tuple_copies(body);
    functions.owning_no_locals()
}
