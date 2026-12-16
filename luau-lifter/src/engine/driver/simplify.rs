//! Normalize expression and statement trees after helpers have acquired
//! their lexical binders. Only the first namer can affect method recovery.

use super::Context;
use ast::name_locals::{NameLocalOptions, name_locals_with_evidence};

pub(super) fn run(
    ctx: &Context<'_, '_>,
    body: &mut ast::Block,
    functions: Option<ast::functions::Chunk>,
    local_producers: &mut Vec<ast::local_producers::Pass>,
) -> (ast::functions::Chunk, ast::naming_evidence::Report) {
    let options = ctx.options;
    let script_name = ctx.request.script_name;
    let emit_upvalue_analysis = ctx.request.analysis;
    let vector_spelling = ctx.vector_spelling;
    let legacy_naming = {
        ptime!(S_NAME_LOCALS);
        name_locals_with_evidence(
            body,
            true,
            script_name,
            NameLocalOptions {
                dont_reuse_var: options.dont_reuse_var,
                vector_spelling,
            },
            emit_upvalue_analysis && options.emit_binding_provenance,
        )
    };
    ctx.dump("named", body);
    // §2.8: recover OOP colon-method definitions. Runs after name_locals
    // (so first params are named `p`/`pN`) and before inline_temps (whose
    // receiver-deref shapes — `p:sibling()`, `p._field`, `p.field = ..` —
    // this pass keys on must still be present). Renames a genuine
    // receiver param[0] to `self`; the formatter then emits colon-form.
    {
        ptime!(S_RECOVER_METHODS);
        ast::recover_methods::recover_methods(body);
    }
    let functions = functions.unwrap_or_else(|| ast::functions::Chunk::of(body));
    // `local v = a; if v then v = f(x) end`, left by a call rebuilt in
    // the branch, as `local v = a and f(x)` before temps fold.
    ast::conditional_expressions::fold_self_guards(body);
    {
        ptime!(S_INLINE_TEMPS_1);
        ast::inline_temps::inline_single_use_temps(body);
    }
    ctx.dump("inline_temps", body);
    // V2 keeps branch assignments/returns as statements. Select/phi
    // binding analysis happens before SSA destruction; emission does
    // not need to fold those regions into IfExpression initializers.
    {
        ptime!(S_COND_EXPRS);
        if options.compact_style {
            ast::conditional_expressions::reconstruct_conditional_expressions(body);
        } else {
            ast::conditional_expressions::reconstruct_short_circuit_expressions(body);
        }
    }
    // Expression helpers whose sites are already whole: rebuilt here,
    // the copies Luau made of their arguments fold into the call below
    // like any other argument temp. The later run takes the rest.
    if !options.no_deinline {
        ptime!(S_EXPR_DEINLINE);
        ast::expr_deinline::expr_deinline(body);
    }
    // Rebuild declarative table trees from the leaves upward. Inlining a
    // child table can make a parent's formerly-separated field writes
    // contiguous, so the two monotone passes share capture facts and a
    // fixed point.
    {
        ptime!(S_REBUILD_TABLES);
        ast::inline_temps::rebuild_ui_expression_trees(body);
    }
    ctx.dump("ui_rebuild", body);
    // Calls make property-assignment receivers hard to scan and can
    // already exist before the UI inliner. Restore the single-value
    // receiver temp after all UI-tree collapsing is complete.
    {
        ptime!(S_MATERIALIZE_CALL_RECEIVERS);
        local_producers.extend(ast::materialize_call_receivers::materialize_with_report(
            body,
            emit_upvalue_analysis,
        ));
    }
    // Redundant local-copy cleanup (proposal §2.9 A): delete junk
    // `local dst = src` aliases and substitute `src` for `dst`. Runs
    // AFTER the second inline_temps (the copies are only stabilized once
    // all single-use temps + table rebuild are done) and BEFORE
    // expr_deinline (which neither creates nor consumes this idiom). With
    // pass (B) below it reproduces the source `lastStats.floors += 1`.
    {
        ptime!(S_COPY_CLEANUP);
        ast::copy_cleanup::copy_cleanup(body);
    }
    ctx.dump("copy_cleanup", body);
    // Eliminate redundant `x = nil` stores left by SSA phi-node
    // materialization (a predeclared `local x` then explicit `x = nil` on
    // every path it stays nil). A forward "definitely-nil" dataflow deletes
    // a `x = nil` only when x is provably already nil there. Runs after
    // the write-count-gated `inline_single_use_temps`/`copy_cleanup`
    // (whose decisions a write-count change here must not perturb). BEFORE
    // `recover_guard_continue` (which must stay last).
    {
        ptime!(S_ELIMINATE_NIL);
        ast::eliminate_nil::eliminate_redundant_nil(body);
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
        ast::expr_deinline::expr_deinline(body);
    }
    ctx.dump("expression_deinline", body);
    // Balance only after expression de-inline has had the original
    // scalar tree available for helper matching. Expanding a long
    // conditional before this point would hide recoverable helpers such
    // as `getEffectKind` behind fresh statement-level control flow.
    {
        ptime!(S_REBALANCE_EXPRS);
        ast::rebalance_expressions::rebalance_expressions(body);
    }
    // P5: low-risk final cleanup. This may fold literal boolean branches,
    // so it runs before the final condition normalization/guard passes.
    {
        ptime!(S_CLEANUP_FINAL);
        ast::cleanup_final::cleanup_final(body, script_name);
    }
    ctx.dump("cleanup_final", body);
    // Normalize boolean/condition shapes (proposal §10): collapse
    // reconstructed `if c then a else b` ternaries into and/or/not and
    // De-Morgan `not (...)` conditions. NaN-safe by default (relational
    // complements require proof for both operands) and never calls the
    // generic reducer, so it is safe before recover_guard_continue.
    {
        ptime!(S_NORMALIZE_CONDS);
        ast::terminal_returns::reconstruct_terminal_returns(body);
        ctx.dump("terminal_returns", body);
        ast::canonicalize_branches::canonicalize_branches(body);
        ast::one_pass_loops::unwrap_one_pass_loops(body);
        ast::normalize_conditions::normalize_for_statement_output(body, options.assume_no_nan);
    }
    // MUST remain the last pass that reduces/complements conditions.
    // Later select lowering only wraps values in literal `not`; the
    // manufactured `not (a < b)` would be turned into the NaN-unsafe
    // `a >= b` if any later pass reduced it.
    {
        ptime!(S_GUARD_CONTINUE);
        ast::recover_guard_continue::recover_guard_continue(body);
    }
    // Late conditional/guard reconstruction can expose an already-dead
    // suffix after `return` (and Luau requires return to be last in its
    // block). This cleanup only truncates unreachable statements and
    // removes redundant function-tail void returns; it never rewrites a
    // condition, so the NaN-safety invariant above remains intact.
    {
        ptime!(S_CLEANUP_RETURNS);
        ast::cleanup_returns::return_after_loops(body);
        ast::cleanup_returns::cleanup_redundant_returns(body);
        ast::flatten_guards::flatten_terminal_tail_guards(body);
    }
    ctx.dump("final_guards", body);
    // Presentation-only control flow runs after every helper matcher.
    // It keeps lexical declarations scoped and never complements a
    // comparison or moves a continue across a loop condition.
    ast::cleanup_control_flow::cleanup_control_flow(body);
    ctx.dump("final_control_flow", body);
    (functions, legacy_naming)
}
