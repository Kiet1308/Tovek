//! All integration tests as one program: one link instead of ninety.

#[path = "argument_read_after_its_copy.rs"]
mod argument_read_after_its_copy;
#[path = "arithmetic_result_fold.rs"]
mod arithmetic_result_fold;
#[path = "branch_constructor_initialized.rs"]
mod branch_constructor_initialized;
#[path = "builtin_past_constant_limit.rs"]
mod builtin_past_constant_limit;
#[path = "builtin_profiles.rs"]
mod builtin_profiles;
#[path = "c13_dead_increment.rs"]
mod c13_dead_increment;
#[path = "call_snapshots.rs"]
mod call_snapshots;
#[path = "calls_and_returns.rs"]
mod calls_and_returns;
#[path = "cell_swap_beside_copy.rs"]
mod cell_swap_beside_copy;
#[path = "checked_regions.rs"]
mod checked_regions;
#[path = "choice_keeping_its_variable.rs"]
mod choice_keeping_its_variable;
#[path = "classes.rs"]
mod classes;
#[path = "closure_captured_local.rs"]
mod closure_captured_local;
#[path = "closure_over_the_value_before.rs"]
mod closure_over_the_value_before;
#[path = "collapsed_conditional_stays_ssa.rs"]
mod collapsed_conditional_stays_ssa;
#[path = "combined_features.rs"]
mod combined_features;
#[path = "constructors_waiting_for_fields.rs"]
mod constructors_waiting_for_fields;
#[path = "continue_past_final_break.rs"]
mod continue_past_final_break;
#[path = "copies_of_variables.rs"]
mod copies_of_variables;
#[path = "deinline_budget.rs"]
mod deinline_budget;
#[path = "deinline_declared_prefix.rs"]
mod deinline_declared_prefix;
#[path = "deinline_declared_select.rs"]
mod deinline_declared_select;
#[path = "deinline_fall_off.rs"]
mod deinline_fall_off;
#[path = "deinline_first_read.rs"]
mod deinline_first_read;
#[path = "deinline_first_read_statement.rs"]
mod deinline_first_read_statement;
#[path = "deinline_folded_arguments.rs"]
mod deinline_folded_arguments;
#[path = "deinline_guard_select.rs"]
mod deinline_guard_select;
#[path = "deinline_kept_copies.rs"]
mod deinline_kept_copies;
#[path = "deinline_list_batches.rs"]
mod deinline_list_batches;
#[path = "deinline_local_tuple.rs"]
mod deinline_local_tuple;
#[path = "deinline_outer_anchor.rs"]
mod deinline_outer_anchor;
#[path = "deinline_specialized_shorter.rs"]
mod deinline_specialized_shorter;
#[path = "drawn_programs.rs"]
mod drawn_programs;
#[path = "duptable_template_refusal.rs"]
mod duptable_template_refusal;
#[path = "eager_operands.rs"]
mod eager_operands;
#[path = "false_for_nothing.rs"]
mod false_for_nothing;
#[path = "fastcall_arguments.rs"]
mod fastcall_arguments;
#[path = "final_ast_presentation.rs"]
mod final_ast_presentation;
#[path = "fresh_closure_o1_gate.rs"]
mod fresh_closure_o1_gate;
#[path = "functions_nothing_creates.rs"]
mod functions_nothing_creates;
#[path = "game_script_failures.rs"]
mod game_script_failures;
#[path = "generic_for_local.rs"]
mod generic_for_local;
#[path = "grouped_call_after_table.rs"]
mod grouped_call_after_table;
#[path = "helper_evidence.rs"]
mod helper_evidence;
#[path = "helper_shape_recovery.rs"]
mod helper_shape_recovery;
#[path = "inverse_calls.rs"]
mod inverse_calls;
#[path = "iteration_cell.rs"]
mod iteration_cell;
#[path = "kept_source_shapes.rs"]
mod kept_source_shapes;
#[path = "late_readability.rs"]
mod late_readability;
#[path = "library_constants.rs"]
mod library_constants;
#[path = "locals_over_limit_debug_names.rs"]
mod locals_over_limit_debug_names;
#[path = "long_elseif_chain.rs"]
mod long_elseif_chain;
#[path = "loop_return_skips_loop_tail.rs"]
mod loop_return_skips_loop_tail;
#[path = "loop_shared_return.rs"]
mod loop_shared_return;
#[path = "loop_variable_write.rs"]
mod loop_variable_write;
#[path = "loops_leaving_through_another.rs"]
mod loops_leaving_through_another;
#[path = "method_and_shared_return.rs"]
mod method_and_shared_return;
#[path = "module_methods.rs"]
mod module_methods;
#[path = "moved_argument_read_again.rs"]
mod moved_argument_read_again;
#[path = "names_from_how_values_are_used.rs"]
mod names_from_how_values_are_used;
#[path = "names_from_later_stores.rs"]
mod names_from_later_stores;
#[path = "names_in_scope.rs"]
mod names_in_scope;
#[path = "names_of_state_variables.rs"]
mod names_of_state_variables;
#[path = "naming_shapes.rs"]
mod naming_shapes;
#[path = "newest_luau.rs"]
mod newest_luau;
#[path = "number_builtin_arguments.rs"]
mod number_builtin_arguments;
#[path = "numeric_loop_return.rs"]
mod numeric_loop_return;
#[path = "observer_capture.rs"]
mod observer_capture;
#[path = "options.rs"]
mod options;
#[path = "reads_easily.rs"]
mod reads_easily;
#[path = "reads_well.rs"]
mod reads_well;
#[path = "record_layout.rs"]
mod record_layout;
#[path = "register_of_a_dead_local.rs"]
mod register_of_a_dead_local;
#[path = "register_phi_webs.rs"]
mod register_phi_webs;
#[path = "reports.rs"]
mod reports;
#[path = "restored_calls.rs"]
mod restored_calls;
#[path = "return_guard.rs"]
mod return_guard;
#[path = "review_bytecode.rs"]
mod review_bytecode;
#[path = "scopes_around_handlers.rs"]
mod scopes_around_handlers;
#[path = "same_thread.rs"]
mod same_thread;
#[path = "setlist_index_gap.rs"]
mod setlist_index_gap;
#[path = "shared_return_tail.rs"]
mod shared_return_tail;
#[path = "single_file_usage_errors.rs"]
mod single_file_usage_errors;
#[path = "source_layout.rs"]
mod source_layout;
#[path = "source_locals.rs"]
mod source_locals;
#[path = "tables_filled_by_stores.rs"]
mod tables_filled_by_stores;
#[path = "tables_on_lines.rs"]
mod tables_on_lines;
#[path = "template_repeated_key.rs"]
mod template_repeated_key;
#[path = "traceback_helper_kept.rs"]
mod traceback_helper_kept;
#[path = "ui_tree_branch_scope.rs"]
mod ui_tree_branch_scope;
#[path = "unreachable_after_return.rs"]
mod unreachable_after_return;
#[path = "unused_function.rs"]
mod unused_function;
#[path = "upvalue_analysis.rs"]
mod upvalue_analysis;
#[path = "values_across_blocks.rs"]
mod values_across_blocks;
#[path = "values_and_entries.rs"]
mod values_and_entries;
#[path = "varargs_handed_on.rs"]
mod varargs_handed_on;
#[path = "vector_spelling.rs"]
mod vector_spelling;
#[path = "whole_file_function.rs"]
mod whole_file_function;
#[path = "wrapped_by_another_function.rs"]
mod wrapped_by_another_function;

/// A file that is not named above would never run.
#[test]
fn every_file_is_here() {
    let files = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/tests")).unwrap();
    for name in files.map(|file| file.unwrap().file_name().into_string().unwrap()).filter(|name| name.ends_with(".rs") && name != "all.rs") {
        assert!(include_str!("all.rs").contains(&format!("\"{name}\"")), "{name} is not in tests/all.rs");
    }
}
