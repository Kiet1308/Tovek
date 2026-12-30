//! Freeze the behavior-affecting presentation choices. Validate scope
//! and pressure after all introductions and before handing off to the writer.

use super::{Context, Stop, link::Freshness};
use crate::{
    DecompileDiagnostic, DecompileFailure, deserializer, instruction,
    may_print_shared_fresh_closures, op_code, pristine_libraries, prof,
};

pub(super) struct Presentation {
    pub local_producers: Vec<ast::local_producers::Pass>,
    pub name_inference: ast::refine_names::Report,
    pub conditional_lowering: Option<serde_json::Value>,
    pub evaluation_order: Option<serde_json::Value>,
    pub materialize_vectors: Option<serde_json::Value>,
    pub table_open_list_snapshots: Option<serde_json::Value>,
}

pub(super) fn check_control(
    body: &ast::Block,
    main: usize,
    mut function_diagnostics: Vec<DecompileDiagnostic>,
) -> Result<(), DecompileFailure> {
    // Luau has no `goto` or labels.  The structurer uses them only as an
    // internal edge representation, so allowing either AST node to reach
    // formatting would produce source that Luau cannot parse.  Keep this
    // as a hard chunk-level invariant (including every nested closure): a
    // future unsupported CFG shape must be reported as a decompile error,
    // never silently returned as invalid Luau.
    let residual = ast::functions::any(body, |body| {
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
    if residual && ast::simplify_gotos::function_tree_has_residual_control(body) {
        if function_diagnostics.is_empty() {
            function_diagnostics.push(DecompileDiagnostic {
                stage: "final_invariant".to_string(),
                code: "residual_control_flow".to_string(),
                function: format!("root:p{}", main),
                message: "final AST still contains an internal goto/label or loop marker"
                    .to_string(),
            });
        }
        return Err(DecompileFailure {
            message: super::RESIDUAL_CONTROL.to_string(),
            diagnostics: function_diagnostics,
        });
    }
    Ok(())
}

pub(super) fn prepare(
    ctx: &Context<'_, '_>,
    body: &mut ast::Block,
    freshness: Freshness,
    mut local_producers: Vec<ast::local_producers::Pass>,
) -> Result<Presentation, Stop> {
    let options = ctx.options;
    let request = ctx.request;
    let chunk = &ctx.facts.chunk;
    let globals = &ctx.globals;
    let sharing = ctx.sharing;
    let vector_spelling = ctx.vector_spelling;
    let emit_upvalue_analysis = request.analysis;
    // The final naming graph must not keep RcLocal references alive
    // during earlier cleanup (some passes inspect reference counts).
    // Import cleanup must precede the committed local introductions below.
    if crate::engine::present::standard_libraries(options, globals) {
        ast::fold_import_callees::fold_import_callees(body);
    } else if request.settings.no_group_builtins {
        ast::fold_import_callees::fold_ordered_import_callees_ungrouped(body);
    } else {
        ast::fold_import_callees::fold_ordered_import_callees(body);
    }
    // Lower remaining scalar selects at their evaluation point. Only
    // literal `not` break guards are introduced; comparisons are never
    // complemented. No expression cleanup may erase these snapshots.
    let conditional_lowering = if chunk.version == 9 && !options.compact_style {
        ptime!(S_LOWER_SELECTS);
        let report = ast::lower_conditionals::lower_existing_conditionals(body);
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
    let standard = crate::engine::present::standard_libraries(options, &globals);
    let mut evaluation_order = None;
    if chunk.version == 9
        && ctx
            .facts
            .captures
            .written
            .iter()
            .flatten()
            .any(|&written| written)
        && let Some(pass) = ast::protect_reads::protect_reads(body, standard)
    {
        if emit_upvalue_analysis {
            evaluation_order = Some(serde_json::json!({
                "model": pass.rewrite_model,
                "introduced_locals": pass.introduced_locals,
                "introduced_bindings": pass.ledger,
            }));
        }
        if options.emit_binding_provenance {
            local_producers.push(pass);
        }
    }
    let mut census =
        (!standard).then(|| ast::preserve_builtin_calls::Census::of(body, input_fastcalls));
    if !request.settings.no_group_builtins
        && let Some(census) = &census
    {
        ast::preserve_builtin_calls::preserve_builtin_calls(body, census);
    }
    // At `-O0` no operator takes a constant: POW stays POW.
    if let Some(far) = computed_powers(chunk) {
        ast::computed_powers::keep_computed_powers(body, chunk.main, &far, pristine_libraries(globals).math);
    }
    // `debug.info(f, "n")`, of a bytecode that has names. A game asks for its
    // logs, and `local function f` reads better.
    let has = |name: &[u8]| chunk.string_table.contains(&name);
    let asks_names = |options: &&[u8]| options.contains(&b'n') && options.iter().all(|option| b"slnaf".contains(option));
    if request.encode_key != 203 && has(b"debug") && has(b"info") && chunk.string_table.iter().any(asks_names)
        && chunk.functions.iter().any(|function| function.function_name != 0)
    {
        ast::keep_functions_unnamed(body);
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
        ast::spell_constants::Fractions::of_constants(numbers).spell(body);
    }
    // Nobody reads `1e999` or `1.5707963267948966`. Roblox's own compiler folds
    // `math`; of another host nothing says that it has one.
    let mut spelled = pristine_libraries(&globals);
    spelled.vector3 &= standard;
    if standard || request.encode_key == 203 && request.settings.libraries() != crate::engine::Libraries::Replaceable {
        ast::library_constants::spell_library_constants(body, spelled);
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
        if let Some(pass) = ast::materialize_vectors::spell_vectors(body, vector_spelling)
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
        ast::compact_conditionals::compact_conditionals(body);
    }
    // A closure the bytecode makes anew stays new where the output
    // would share it (`fresh_closures`).
    if freshness.copies > 0 || may_print_shared_fresh_closures(chunk, freshness.folded) {
        let _span = ast::telemetry::Span::new("S_FRESH_CLOSURES");
        census = None;
        ast::fresh_closures::keep_fresh_closures(body);
    }
    ast::compound_bases::fold_compound_bases(body);
    ast::fold_tuple_copies::fold_stores(body);
    ast::cleanup_returns::share_copied_returns(body);
    let inlines = ctx.facts.restored.any() || ctx.facts.inlined.contains(&true);
    let contract = crate::engine::present::builtin_contract(
        request.settings.libraries(),
        chunk,
        globals,
        inlines,
    );
    ast::untruncate_arguments::untruncate_with_contract(body, contract, census.as_ref());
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
            ast::rebuild_table_literals::reserve_unfolded_table_slots(body, census.as_ref());
        if reservation == Err(ast::rebuild_table_literals::OPEN_LIST_TAIL) {
            if let Some(pass) = ast::rebuild_table_literals::snapshot_open_list_constructors(body) {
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
                ast::rebuild_table_literals::reserve_unfolded_table_slots(body, None)
            {
                use ast::set_list::Calls;
                return match ast::set_list::rebuilt_calls() {
                    Calls::Everywhere => Err(Stop::List(Calls::OutOfLists)),
                    Calls::OutOfLists => Err(Stop::List(Calls::Inlined)),
                    Calls::Inlined => Err(DecompileFailure::message(refusal).into()),
                };
            }
        } else if reservation == Err(ast::rebuild_table_literals::LARGE_ALLOCATION)
            && !globals.dynamic_environment
            && !globals.unspellable
            && !globals.written.contains(b"table".as_slice())
        {
            ast::rebuild_table_literals::create_large_allocations(body);
            ast::rebuild_table_literals::reserve_unfolded_table_slots(body, None)
                .map_err(DecompileFailure::message)?;
        } else {
            reservation.map_err(DecompileFailure::message)?;
        }
    }
    drop(late_timer);
    // Source `do` blocks the output flattened go back where a function
    // has more locals at once than Luau allows, before the final names
    // see their scopes.
    // A `do` block keeps every local its own, named for what it holds;
    // sharing storage puts unrelated values in one variable no name fits,
    // so it comes second.
    if ast::coalesce_locals::declared_locals_exceed_limit(body) {
        ast::coalesce_locals::scope_declarations_over_limit(body);
        if ast::coalesce_locals::declared_locals_exceed_limit(body) {
            ast::coalesce_locals::recoalesce_over_limit_functions(body, sharing);
            if ast::coalesce_locals::declared_locals_exceed_limit(body) {
                ast::coalesce_locals::scope_declarations_over_limit(body);
            }
        }
    }
    ast::eliminate_nil::inline_unwritten_nils(body);
    if ctx.request.settings.recover_method_calls {
        if ctx.request.settings.no_group_builtins {
            ast::recover_method_calls::finish_method_calls_relaxed(body);
        } else {
            ast::recover_method_calls::finish_method_calls(body);
        }
    }
    if ctx.request.settings.no_group_builtins {
        ast::cleanup_final::cleanup_readability(body);
    }
    let name_inference = {
        ptime!(S_REFINE_NAMES);
        ast::refine_names::refine_final_names(
            body,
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
        ast::compact_conditionals::readable_conditionals(body);
    }
    ast::cleanup_returns::restore_empty_branches(body);
    ast::cleanup_final::drop_unused_results(body);
    // Temporaries left apart for the folding passes may, where some
    // did not fold, push a huge function past the local or register
    // limit, as may source locals of `do` blocks the output flattens:
    // decompile again sharing more storage up front, and last with
    // branches written as `if` expressions. A source Luau refuses is
    // no output.
    let over_limit = if ast::coalesce_locals::declared_locals_exceed_limit(body) {
        Some("more locals at once than Luau allows (200)")
    } else if ast::register_pressure::registers_exceed_limit(body) {
        Some("more registers than Luau allows (255)")
    } else {
        None
    };
    if let Some(limit) = over_limit {
        if let Some(next) = sharing.next() {
            ast::telemetry::count("eager_coalescing_retries", 1);
            return Err(Stop::Sharing(next));
        }
        if !options.compact_style {
            ast::telemetry::count("compact_style_retries", 1);
            return Err(Stop::Compact);
        }
        return Err(DecompileFailure::message(format!(
            "the output needs {limit}, even with locals sharing storage"
        ))
        .into());
    }
    // `--!native` compiled the module natively; the hot comment leads
    // the source. A function's `@native` travels on its own node.
    if chunk.functions[chunk.main].flags & deserializer::function::LPF_NATIVE_MODULE != 0 {
        body.0.insert(0, ast::Comment::hot("native").into());
    }
    if ast::env_flag!("MEDAL_CHECK_NAMES") {
        for misread in ast::name_scopes::misread_names(body) {
            eprintln!("NAMES {misread}");
        }
    }
    // No expression/condition mutation is permitted after this point.
    {
        let _span = ast::telemetry::Span::new("S_RETURN_TYPES");
        ast::return_types::annotate(body);
    }
    Ok(Presentation {
        evaluation_order,
        local_producers,
        name_inference,
        conditional_lowering,
        materialize_vectors,
        table_open_list_snapshots,
    })
}

/// The exponents past the first 256 constants of their function
/// ([`ast::computed_powers`]). `None` where the output computes every power as
/// the bytecode did.
fn computed_powers(chunk: &deserializer::chunk::Chunk) -> Option<rustc_hash::FxHashSet<(usize, u64)>> {
    use crate::op_code::OpCode::*;
    let (mut raises, mut optimized) = (false, false);
    for instruction in chunk.functions.iter().flat_map(|function| &function.instructions) {
        let instruction::Instruction::BC { op_code, .. } = instruction else { continue };
        raises |= matches!(op_code, LOP_POW | LOP_POWK);
        optimized |= matches!(op_code, LOP_ADDK | LOP_SUBK | LOP_MULK | LOP_DIVK | LOP_MODK | LOP_POWK | LOP_IDIVK | LOP_SUBRK | LOP_DIVRK);
    }
    (raises && optimized).then(|| chunk.functions.iter().enumerate().flat_map(|(id, function)| {
        function.constants.iter().skip(256).filter_map(move |constant| match constant {
            deserializer::constant::Constant::Number(number) if ast::computed_powers::EXPONENTS.contains(number) => Some((id, number.to_bits())),
            _ => None,
        })
    }).collect())
}
