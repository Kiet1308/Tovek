//! The matching semantic fixtures run at O0/O1/O2 in semantic_roundtrip.py.
//! These bytes pin their positive/negative presentation cases at O2; compile
//! with Luau c2ec0d4e5ca50796ba174a7565298f59aa572268 and
//! `--binary -O2 -g1 --fflags=false` from docs/failure_fixtures/semantic_roundtrip.

const MERGED: &[u8] = include_bytes!("fixtures/deinline_merged_result_branches.luaubc");
const CONTROL: &[u8] = include_bytes!("fixtures/late_control_flow_shapes.luaubc");
const WHILE: &[u8] = include_bytes!("fixtures/while_inlined_condition.luaubc");
const EVENT: &[u8] = include_bytes!("fixtures/event_parameter_roles.luaubc");
const VECTOR: &[u8] = include_bytes!("fixtures/deinline_vector_arguments.luaubc");
const COPY_CAPTURE: &[u8] = include_bytes!("fixtures/deinline_copy_capture_rebound.luaubc");
const COPY_BEFORE_CAPTURE: &[u8] = include_bytes!("fixtures/deinline_copy_written_before_capture.luaubc");
const COPY_PER_SITE: &[u8] = include_bytes!("fixtures/deinline_copy_per_site.luaubc");
const LOOP_EXIT_HELPERS: &[u8] = include_bytes!("fixtures/deinline_loop_exit_helpers.luaubc");
const TABLE_SHAPE: &[u8] = include_bytes!("fixtures/table_shape_from_stores.luaubc");
const OVER_PADDING: &[u8] = include_bytes!("fixtures/table_shape_over_padding_limit.luaubc");
const SCOPED_OVER_LIMIT: &[u8] = include_bytes!("fixtures/scoped_declarations_over_limit.luaubc");
const FOLDED_ARGUMENTS: &[u8] = include_bytes!("fixtures/deinline_folded_constant_arguments.luaubc");
const STORED_AND_FOLDED: &[u8] = include_bytes!("fixtures/deinline_stored_and_folded_sites.luaubc");
const WRITTEN_OUT_BESIDE_COPY: &[u8] = include_bytes!("fixtures/deinline_written_out_beside_copy.luaubc");
const SELECT_IN_EXPRESSION: &[u8] = include_bytes!("fixtures/deinline_select_helper_in_expression.luaubc");
const CLOSURE_FACTORY: &[u8] = include_bytes!("fixtures/deinline_closure_factory_in_constructor.luaubc");
const FIELDS_SIZED_BY_STORES: &[u8] = include_bytes!("fixtures/table_fields_sized_by_stores.luaubc");
const SELECT_TRUTHY_ARGUMENTS: &[u8] = include_bytes!("fixtures/deinline_select_with_truthy_arguments.luaubc");
const RETURNS_WRITTEN_PARAMETER: &[u8] = include_bytes!("fixtures/deinline_returns_written_parameter.luaubc");
const SELECT_FOLDED_FOR_TRUTH: &[u8] = include_bytes!("fixtures/deinline_select_folded_for_truth.luaubc");
const ENTRY_STORE: &[u8] = include_bytes!("fixtures/deinline_entry_store_in_argument_constructor.luaubc");
const DEFAULT_ARGUMENT: &[u8] = include_bytes!("fixtures/deinline_default_argument_folded.luaubc");
const CALL_TAIL: &[u8] = include_bytes!("fixtures/terminal_call_tail_and_chain_head.luaubc");
const RETURNED_LOCALS: &[u8] = include_bytes!("fixtures/deinline_returned_locals_share_result.luaubc");
const CLOSURE_ON_ONE_LINE: &[u8] = include_bytes!("fixtures/deinline_copy_creating_closure_on_one_line.luaubc");
const ONE_LINE_HELPER: &[u8] = include_bytes!("fixtures/store_address_read_at_store.luaubc");
const NESTED_COPIES: &[u8] = include_bytes!("fixtures/deinline_nested_and_adjacent_copies.luaubc");
const RETURNED_LOCAL_LEAVES: &[u8] = include_bytes!("fixtures/deinline_returned_local_leaves.luaubc");
const TYPEOF_DEFAULT: &[u8] = include_bytes!("fixtures/deinline_typeof_default_left_out.luaubc");
const TRUTHY_ARMS: &[u8] = include_bytes!("fixtures/deinline_select_with_truthy_arms.luaubc");
const SEEDED_CONSTANTS: &[u8] = include_bytes!("fixtures/deinline_seeded_constant_arguments.luaubc");
const LOOP_CAPTURE: &[u8] = include_bytes!("fixtures/deinline_loop_variable_captured.luaubc");
const INTERLEAVED_DECLARATION: &[u8] = include_bytes!("fixtures/deinline_caller_declaration_inside_copy.luaubc");
const JOINED_GUARDS: &[u8] = include_bytes!("fixtures/deinline_guards_joined_across_nested_copies.luaubc");
const ARGUMENT_TEMP_INTO_HOST: &[u8] = include_bytes!("fixtures/deinline_argument_temp_into_host.luaubc");
const LITERAL_ARGUMENT: &[u8] = include_bytes!("fixtures/deinline_literal_argument.luaubc");
const LITERAL_ARGUMENT_UPVALUE: &[u8] = include_bytes!("fixtures/deinline_literal_argument_upvalue.luaubc");
const LITERAL_ARGUMENT_TWINS: &[u8] = include_bytes!("fixtures/deinline_literal_argument_twins.luaubc");
const TUPLE_THROUGH_BRANCHES: &[u8] = include_bytes!("fixtures/deinline_tuple_through_branches.luaubc");
const TUPLE_LITERAL_RESULT_LATER: &[u8] = include_bytes!("fixtures/deinline_tuple_literal_result_declared_later.luaubc");
const GUARD_CHAIN_TRUTH_SELECT: &[u8] = include_bytes!("fixtures/deinline_guard_chain_truth_select.luaubc");
const NEGATED_COMPARISON: &[u8] = include_bytes!("fixtures/expr_deinline_negated_comparison.luaubc");
const SPECIALIZED_RETURNED_VALUE: &[u8] = include_bytes!("fixtures/deinline_specialized_returned_value.luaubc");
const INTERPOLATED_CONSTANT_STRINGS: &[u8] = include_bytes!("fixtures/deinline_interpolated_constant_strings.luaubc");
const GUARDED_TAIL_AND_TABLES: &[u8] = include_bytes!("fixtures/deinline_guarded_tail_and_table_arguments.luaubc");
const TUPLE_FLIPPED_GUARD: &[u8] = include_bytes!("fixtures/deinline_tuple_flipped_guard.luaubc");
const FOLDED_TEXT_ARGUMENT: &[u8] = include_bytes!("fixtures/deinline_folded_text_argument.luaubc");
const CONSTANT_KEYED_LOCALS: &[u8] = include_bytes!("fixtures/deinline_constant_keyed_locals.luaubc");
const HOSTED_SPECIALIZED_VALUE: &[u8] = include_bytes!("fixtures/deinline_hosted_specialized_value.luaubc");
const VALUE_CHAIN: &[u8] = include_bytes!("fixtures/value_chain_and_or_clamp.luaubc");
const VALUE_CHAIN_KEEPS_TARGET: &[u8] = include_bytes!("fixtures/value_chain_keeps_target.luaubc");
const SAME_LINE_COPIES: &[u8] = include_bytes!("fixtures/deinline_census_same_line_copies.luaubc");
const PROBE_EMBEDDED_HOST: &[u8] = include_bytes!("fixtures/deinline_probe_embedded_host.luaubc");
const VOID_GUARD_POLARITY: &[u8] = include_bytes!("fixtures/deinline_void_guard_polarity.luaubc");
const ONE_VALUED_CALLS: &[u8] = include_bytes!("fixtures/one_valued_call_parentheses.luaubc");
const OWN_LOCAL_LOOP_EXIT: &[u8] = include_bytes!("fixtures/deinline_own_local_loop_exit.luaubc");
const VARARG_FORWARDING: &[u8] = include_bytes!("fixtures/deinline_vararg_forwarding.luaubc");
const POW_SPECIALIZATION: &[u8] = include_bytes!("fixtures/deinline_pow_specialization.luaubc");
const LOOKUP_NAMES_AND_SETTER_FLAGS: &[u8] = include_bytes!("fixtures/deinline_lookup_names_and_setter_flags.luaubc");
const INERT_DECLARATION_BETWEEN_TEMPS: &[u8] = include_bytes!("fixtures/deinline_inert_declaration_between_temps.luaubc");
const WRITTEN_LITERAL_KEEPS_FOLDED_COPY: &[u8] = include_bytes!("fixtures/deinline_written_literal_keeps_folded_copy.luaubc");
const EXPLICIT_ARRAY_KEYS_WITH_RECORD: &[u8] = include_bytes!("fixtures/table_explicit_array_keys_with_record.luaubc");
const GUARD_IS_THE_HELPERS_OWN: &[u8] = include_bytes!("fixtures/deinline_guard_is_the_helpers_own.luaubc");
const COOLDOWN_TIMESTAMP: &[u8] = include_bytes!("fixtures/naming_cooldown_timestamp_from_zero.luaubc");
const DECLARED_ARGUMENT: &[u8] = include_bytes!("fixtures/deinline_declared_argument_stays_declared.luaubc");

fn decompile(bytecode: &[u8]) -> String {
    luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default())
        .expect("fixture decompiles")
}

#[test]
fn a_table_its_later_stores_size_prints_empty() {
    let source = decompile(TABLE_SHAPE);
    // Luau sizes `local t = {}` from the stores after it: no `nil` items.
    assert!(source.contains("local function collect(p, p2, p3) -- 2 equivalent calls inferred from this helper\n\tlocal list = {}\n"), "{source}");
    assert!(source.contains("local function fill(x) -- 1 equivalent call inferred from this helper\n\tlocal result = {}\n"), "{source}");
    assert!(source.contains("local function shuffled(p) -- 1 equivalent call inferred from this helper\n\tlocal list = {}\n\tlist[2] = p\n"), "{source}");
}

#[test]
fn fields_the_stores_size_stay_stores_without_nil_padding() {
    let source = decompile(FIELDS_SIZED_BY_STORES);
    // Luau sizes `local v = {}` from all the field stores after it.
    assert!(source.starts_with("local v = {}\nv.DisplayName = \"Premium\"\n"), "{source}");
    assert!(!source.contains("] = nil,"), "{source}");
}

#[test]
fn copies_folded_for_constant_arguments_are_calls_again() {
    let source = decompile(FOLDED_ARGUMENTS);
    // Dropped arms, folded arithmetic and comparisons, stores folded into
    // the constructor, and spread arms: each copy is its call.
    for call in ["local result = collect(1, nil, 3) -- inferred equivalent call",
        "local result2 = collect(\"x\", \"y\", \"z\") -- inferred equivalent call\nfor k, v in pairs(result2) do\n",
        "local result3 = fill(3) -- inferred equivalent call",
        "local counted2 = counted(4) -- inferred equivalent call"]
    {
        assert!(source.contains(call), "{call}\n{source}");
    }
}

#[test]
fn stored_results_reference_captures_and_folded_flags_are_calls_again() {
    let source = decompile(STORED_AND_FOLDED);
    // The argument's closure writes the caller's local it captures by
    // reference; `update(false)` folded to `if v then ... end`; results go
    // into locals the caller has, or into one nothing reads after.
    for call in ["\ttrack({ -- inferred equivalent call\n",
        "\t\t\tupdate(false) -- inferred equivalent call\n",
        "\tlocal basis2 = basis(i, 3) -- inferred equivalent call\n\tprint(basis2, v2)\n",
        "\tv, v2 = basis(-i, i + 1) -- inferred equivalent call\n"]
    {
        assert!(source.contains(call), "{call}\n{source}");
    }
}

#[test]
fn only_the_copy_line_info_shows_becomes_a_call() {
    let source = decompile(WRITTEN_OUT_BESIDE_COPY);
    // The copy keeps `lerp`'s lines; the same arithmetic written out does not.
    assert!(source.contains("\t\twavelength = lerp(wavelength, options.EndWavelength, t) -- inferred equivalent call\n"), "{source}");
    assert!(source.contains("((options.Amplitude or 0) - startAmplitude) * t) * p\n"), "{source}");
}

#[test]
fn a_select_returning_a_call_is_a_call_where_one_value_is_taken() {
    let source = decompile(SELECT_IN_EXPRESSION);
    // `not c and 1 or part:GetScale()` is the copy of `if c then return
    // part:GetScale() end return 1` taking one value.
    assert!(source.contains("\tlocal ratio = speed / getScale() -- inferred equivalent call\n"), "{source}");
}

#[test]
fn returned_locals_sharing_the_result_are_a_call() {
    let source = decompile(RETURNED_LOCALS);
    // `local cached = ...; return cached` / `return found`, each computed in
    // the result's register by the copy.
    for call in ["function torsoOf(player)
	local humanoid = findHumanoid(player) -- inferred equivalent call
",
        "function healthOf(player)
	local humanoid = findHumanoid(player) -- inferred equivalent call
"]
    {
        assert!(source.contains(call), "{call}
{source}");
    }
}

#[test]
fn line_info_shows_copies_of_one_line_helpers() {
    // A copy making the helper's inner closure on its one line is the
    // helper's; a one-line helper copied right below its definition is too.
    let closure = decompile(CLOSURE_ON_ONE_LINE);
    assert!(closure.contains("local function setScale(entry, scale) -- 2 equivalent calls inferred from this helper
"), "{closure}");
    let swap = decompile(ONE_LINE_HELPER);
    assert_eq!(swap.matches("= swap() -- inferred equivalent call").count(), 3, "{swap}");
}

#[test]
fn a_call_tail_stays_one_return_after_the_if() {
    let source = decompile(CALL_TAIL);
    // The shared tail is not duplicated into a guard.
    assert_eq!(source.matches("return self.Hooks:After(self) or self.Response").count(), 1, "{source}");
    assert!(source.contains("	if self.Response == nil then
"), "{source}");
    assert!(source.contains("	return tonumber(text:match(\"(%d+)$\")) or math.huge
"), "{source}");
}

#[test]
fn a_default_folded_for_a_constant_or_a_left_out_argument_is_a_call() {
    let source = decompile(DEFAULT_ARGUMENT);
    // `(radius or 8) * 2` folded to `12` and to `16`.
    for call in ["\nnewCorner(frame, 6) -- inferred equivalent call\n", "\nnewCorner(frame) -- inferred equivalent call\n",
        "\nlocal corner = newCorner(frame, 3) -- inferred equivalent call\n"]
    {
        assert!(source.contains(call), "{call}\n{source}");
    }
}

#[test]
fn a_store_folded_into_the_argument_constructor_is_a_call() {
    let source = decompile(ENTRY_STORE);
    for call in ["\npushSet(\"Honey\", { -- inferred equivalent call\n", "\npushSet(\"Quest\", { -- inferred equivalent call\n"] {
        assert!(source.contains(call), "{call}\n{source}");
    }
    // The constructor no call took keeps its entries; the store after it stays.
    assert!(source.contains("local plain = { moving = false }\nplain.Name = \"plain\"\n"), "{source}");
}

#[test]
fn a_select_a_left_out_flag_folded_is_a_call() {
    let source = decompile(SELECT_FOLDED_FOR_TRUTH);
    // `failed and rgb(...) or rgb(...)` kept as its second arm: a setter's
    // flag, passed `false` as an inferred one is.
    assert!(source.contains("\tsetStatus(\"ok\", false) -- inferred equivalent call\n"), "{source}");
    assert!(source.contains("\t\tsetStatus(\"bad\", true) -- inferred equivalent call\n"), "{source}");
}

#[test]
fn a_helper_returning_a_parameter_it_writes_is_a_call() {
    let source = decompile(RETURNS_WRITTEN_PARAMETER);
    for call in ["Mode = safeLookup(v, data.Mode, \"none\") -- inferred equivalent call\n",
        "Speed = safeLookup(v, data.Speed, v.Slow) -- inferred equivalent call\n",
        "Owner = getUserId(data.Owner) -- inferred equivalent call\n"]
    {
        assert!(source.contains(call), "{call}\n{source}");
    }
}

#[test]
fn a_select_on_parameters_is_a_call_where_its_arguments_are_truthy() {
    let source = decompile(SELECT_TRUTHY_ARGUMENTS);
    // `v < 0 and 0 or v > 1 and 1 or v` is `clamp(v, 0, 1)`; after a
    // prefix the select folds into the store using it.
    for call in ["\tlocal clamped = clamp(value or 1, 0, 1) -- inferred equivalent call\n\treturn clamped * 2\n",
        "\tlocal clamped = clamp(value or 0, 0, 1) -- inferred equivalent call\n\treturn 1 - clamped\n",
        "Spin = clampUnit(p.Spin, 0, 2, 0.5) -- inferred equivalent call\n"]
    {
        assert!(source.contains(call), "{call}\n{source}");
    }
    // Line info shows no copy of `clamp` in `clampUnit`: its own bounds
    // checks stay as written.
    assert!(source.contains("local function clamp(value, low, high) -- 2 equivalent calls"), "{source}");
}

#[test]
fn a_function_literal_writing_captured_parameters_is_its_factory_call() {
    let source = decompile(CLOSURE_FACTORY);
    // Each copy declared a local per captured parameter; the calls end in
    // no `nil`.
    for call in ["Cutscene = makeCutscene(\"House\") } } }, -- inferred equivalent call\n",
        "Cutscene = makeCutscene(\"Tree\", 2, nil, \"Pos2\") } } }, -- inferred equivalent call\n"]
    {
        assert!(source.contains(call), "{call}\n{source}");
    }
    // The module table is called through, not inlined: no `({ ... }).Init()`.
    assert!(source.contains("\nlocal result = functions.Init()\n"), "{source}");
}

#[test]
fn an_allocation_past_nil_padding_is_the_call_that_makes_it() {
    let source = decompile(OVER_PADDING);
    assert!(source.starts_with("local function build(flag) -- 1 equivalent call inferred from this helper\n\tlocal list = {}\n"), "{source}");
    // The call Luau inlined with a constant `false` allocates and stores nothing.
    assert!(source.contains("print(#build(false)) -- inferred equivalent call"), "{source}");
}

#[test]
fn flattened_do_blocks_come_back_over_the_local_limit() {
    let source = decompile(SCOPED_OVER_LIMIT);
    assert_eq!(source.matches("\ndo\n").count(), 210, "{source}");
    // Check each declaration, capture and store in its own scope. The
    // numbering of generated locals can change when slots are reused.
    let mut header = source.lines();
    let first = header.next().unwrap();
    let base = first.strip_prefix("local ").unwrap().strip_suffix(" = tonumber(\"3\")").unwrap();
    let table = header.next().unwrap().strip_prefix("local ").unwrap().strip_suffix(" = {}").unwrap();
    for (i, scope) in source.split("\ndo\n").skip(1).enumerate() {
        let mut lines = scope.lines();
        let declaration = lines.next().unwrap().strip_prefix("\tlocal ").unwrap();
        let (name, expression) = declaration.split_once(" = ").unwrap();
        assert_ne!(name, base);
        assert_eq!(expression, format!("{base} + {i}"));
        assert_eq!(lines.next().unwrap(), format!("\tlocal function c{i}(x)"));
        assert_eq!(lines.next().unwrap(), format!("\t\treturn x + {name} * {}", i % 7));
        assert_eq!(lines.next(), Some("\tend"));
        assert_eq!(lines.next().unwrap(), format!("\t{table}[{i}] = c{i}"));
        assert_eq!(lines.next(), Some("end"));
    }
}

#[test]
fn helpers_returning_from_a_loop_after_a_guard_are_rebuilt() {
    let source = luau_lifter::try_decompile_bytecode_with_options(
        LOOP_EXIT_HELPERS, 1, None, Default::default(),
    ).expect("loop-exit helpers decompile");
    // Each copy stores and breaks (or clears a flag) where the helper returns.
    for line in ["print(repeated(1), repeated(2), repeated(3))", "print(tested(1), tested(2), tested(3))",
        "print(find(items, true), find(), find({}, 1))"]
    {
        assert!(source.contains(line), "{line}
{source}");
    }
    // The helper's loop returns where the source does, not `break` and a return after it.
    assert!(!source.contains("break"), "{source}");
}

#[test]
fn a_value_capture_written_only_before_any_closure_keeps_its_helper_calls() {
    let source = luau_lifter::try_decompile_bytecode_with_options(
        COPY_BEFORE_CAPTURE, 1, None, Default::default(),
    ).expect("copy written before capture decompiles");
    // The inlined `ensure` assigns `scale` twice, both before any closure
    // copies it: every copy holds the value `tweenTo` captured.
    assert_eq!(source.matches("tweenTo(").count(), 5, "{source}");
}

#[test]
fn a_site_copying_with_no_write_since_the_helper_rebuilds_its_call() {
    let source = luau_lifter::try_decompile_bytecode_with_options(
        COPY_PER_SITE, 1, None, Default::default(),
    ).expect("per-site copy proof decompiles");
    // `cframe` is written after both closures copy it, never between them.
    assert!(source.contains("Origin = originFor("), "{source}");
}

#[test]
fn a_value_capture_is_not_the_current_value_after_register_reuse() {
    let source = luau_lifter::try_decompile_bytecode_with_options(
        COPY_CAPTURE, 1, None, Default::default(),
    ).expect("copied capture regression decompiles");
    // The helper returns the creation-time snapshot: its one call is rebuilt
    // where the source makes it. The later inlined region returns the
    // phi-selected input and stays a select, not a second `captured()`.
    assert_eq!(source.matches("captured()").count(), 2, "{source}");
    assert!(source.contains("if flag then v else p"), "{source}");
}

#[test]
fn vector_constant_arguments_rebuild_reflect_without_folding_library_calls() {
    let source = luau_lifter::try_decompile_bytecode_with_options(
        VECTOR, 1, None, Default::default(),
    ).expect("vector argument regression decompiles");
    let reflected = source.split("local function reflected(").nth(1).unwrap()
        .split("\nend").next().unwrap();
    assert_eq!(reflected.matches("reflect(").count(), 2, "{source}");
    assert!(reflected.contains("-- inferred equivalent call"), "{source}");
    assert!(source.contains("scaled(p.create(1, 2, 3))"), "mutable lookup must stay a call: {source}");
}

#[test]
fn rebuilt_head_test_recovers_while_and_keeps_its_call_comment() {
    let source = luau_lifter::try_decompile_bytecode_with_options(
        WHILE, 1, None, Default::default(),
    ).expect("inlined while condition decompiles");
    assert!(source.contains("while alive(p) do -- inferred equivalent call"), "{source}");
    assert!(source.contains("while not done() do -- inferred equivalent call"), "{source}");
}

#[test]
fn character_event_parameter_is_not_named_after_parent_store() {
    let source = luau_lifter::try_decompile_bytecode_with_options(
        EVENT, 1, None, Default::default(),
    ).expect("event role regression decompiles");
    assert!(source.contains("Connect(function(character)"), "{source}");
    assert!(source.contains(".Parent = character"), "{source}");
}

#[test]
fn merged_default_rebuilds_only_when_the_result_cell_is_unobserved() {
    let source = luau_lifter::try_decompile_bytecode_with_options(
        MERGED, 1, None, Default::default(),
    ).expect("merged-result regression decompiles");
    let stamp = source.split("local function stamp(").nth(1).unwrap()
        .split("local function observed(").next().unwrap();
    assert_eq!(stamp.matches("adjusted(").count(), 1, "{source}");
    // Function bodies are indented; the first unindented end closes observed.
    let observed = source.split("local function observed(").nth(1).unwrap()
        .split("\nend").next().unwrap();
    assert!(!observed.contains("adjusted("), "a captured result must stay inline:\n{source}");
    assert!(observed.contains("observed:"), "{source}");
}

#[test]
fn late_loops_recover_repeat_and_keep_continue_sensitive_while() {
    let source = luau_lifter::try_decompile_bytecode_with_options(
        CONTROL, 1, None, Default::default(),
    ).expect("late control-flow regression decompiles");
    let bottom = source.split("local function bottom(").nth(1).unwrap()
        .split("bottom({},").next().unwrap();
    assert!(bottom.contains("repeat") && bottom.contains("until "), "{source}");
    let continued = source.split("while true do").nth(1).unwrap()
        .split("print(\"continue\"").next().unwrap();
    assert!(!continued.contains("until") && continued.contains("if done() then"), "{source}");
    let guard = source.split("local function guarded(").nth(1).unwrap()
        .split("local function bottom(").next().unwrap();
    assert!(!guard.contains("else"), "the small returning guard needs no else:\n{source}");
}

#[test]
fn nested_and_adjacent_copies_are_all_calls() {
    let source = decompile(NESTED_COPIES);
    // Copies side by side on the helper's line, their constant arguments
    // between them, and the last one an argument itself.
    assert!(source.contains("local result = vec(nextNumber(-2, 2), nextNumber(-2, 2), nextNumber(-2, 2)) -- inferred equivalent call\n"), "{source}");
    assert!(source.contains("local result2 = vec(nextNumber(-4, 4), nextNumber(-4, 4), nextNumber(-4, 4)) -- inferred equivalent call\n"), "{source}");
    // A copy opening with copies inside it, its own first line folded away.
    assert!(source.contains("return p + result.x + result2.z, wobble(p, 3) -- inferred equivalent call\n"), "{source}");
    assert!(source.contains("local function nextNumber(min, max) -- 7 equivalent calls inferred from this helper
"), "{source}");
}

#[test]
fn a_returned_local_stored_at_every_leaf_is_a_value_helper() {
    let source = decompile(RETURNED_LOCAL_LEAVES);
    // Each copy stores the helper's leaves into its result: declared, then
    // a local the caller has, down an `and` chain.
    assert!(source.contains("	return IsFinite(vector.x) and IsFinite(vector.y) and IsFinite(vector.z) -- inferred equivalent call
"), "{source}");
    assert!(source.contains("local function IsFinite(value): boolean -- 3 equivalent calls inferred from this helper
"), "{source}");
    assert!(source.contains("		if IsFiniteVector3(item) then -- inferred equivalent call
"), "{source}");
}

#[test]
fn copies_folding_a_type_tested_default_are_calls() {
    let source = decompile(TYPEOF_DEFAULT);
    // The default left out (`typeof(nil)` folded), and one passed, which
    // the copy shows where the helper returns it.
    assert!(source.contains("	Board = pickAsset(\"login\", \"board\"), -- inferred equivalent call
"), "{source}");
    assert!(source.contains("	Missing = pickAsset(\"shop\", \"icon\"), -- inferred equivalent call
"), "{source}");
    assert!(source.contains("	Named = pickAsset(\"shop\", \"icon\", \"fallback\"), -- inferred equivalent call
"), "{source}");
}

#[test]
fn a_select_with_truthy_arms_keeps_its_condition_and_is_a_call() {
    let source = decompile(TRUTHY_ARMS);
    assert!(source.contains("	local sum = p + (p2 + getRandom(max)) * 2 -- inferred equivalent call
	local difference = p - (p2 + getRandom(max)) -- inferred equivalent call

	return sum, difference, (p2 + getRandom(max)) / 2 -- inferred equivalent call
"), "{source}");
    assert!(!source.contains("not max and 0"), "{source}");
}

#[test]
fn copies_folded_for_constant_arguments_are_calls_with_them() {
    let source = decompile(SEEDED_CONSTANTS);
    assert!(source.contains("logEvent(key, \"STOP\", \"recovery_failed\") -- inferred equivalent call
"), "{source}");
    assert!(source.contains("logEvent(key, \"MOVE\", \"distance\") -- inferred equivalent call
"), "{source}");
}

#[test]
fn a_helper_capturing_its_loop_variable_is_called_in_that_iteration() {
    let source = decompile(LOOP_CAPTURE);
    assert!(source.contains("= getValue(\"a\") + getValue(\"b\") * getValue(\"c\") -- inferred equivalent call
"), "{source}");
}

#[test]
fn a_caller_declaration_inside_a_copy_leaves_it_whole() {
    let source = decompile(INTERLEAVED_DECLARATION);
    assert!(source.contains("	local v = hashInt(text, 3) % 10000 / 10000 - 0.5 -- inferred equivalent call
	local clamped = math.max(v, 0, hashInt(text, 7) % 10000 / 10000 - 0.5) -- inferred equivalent call
"), "{source}");
    assert!(source.contains("local v2 = hashInt(text, 41) % 10000 / 10000 * 0.22 + 1 -- inferred equivalent call\n"), "{source}");
}

#[test]
fn guards_joined_across_nested_copies_are_calls() {
    let source = decompile(JOINED_GUARDS);
    assert!(source.contains("	addContentId(v, \"rbxassetid://1\") -- inferred equivalent call
	addContentId(v, 2) -- inferred equivalent call
"), "{source}");
    assert!(source.contains("	addContentId(v, value) -- inferred equivalent call
"), "{source}");
}

#[test]
fn an_argument_temp_goes_into_a_call_inside_an_expression() {
    let source = decompile(ARGUMENT_TEMP_INTO_HOST);
    assert!(source.contains("	local clamped = math.max(v, 0, hashInt(p.Id, 7) % 10000 / 10000 - 0.5) -- inferred equivalent call
"), "{source}");
    assert!(!source.contains("local id"), "{source}");
}

#[test]
fn a_function_literal_argument_called_in_a_copy_is_passed_again() {
    let source = decompile(LITERAL_ARGUMENT);
    for call in ["\treturn activate(\"Garden\", function() -- inferred equivalent call\n\t\tprint(\"garden\", p)\n\t\treturn teleport(p) -- inferred equivalent call\n\tend)\n",
        "\tlocal plot = activate(\"Plot\", function() -- inferred equivalent call\n\t\tprint(\"plot\", p)\n"]
    {
        assert!(source.contains(call), "{call}\n{source}");
    }
}

#[test]
fn a_literal_argument_capturing_an_upvalue_is_passed_again() {
    let source = decompile(LITERAL_ARGUMENT_UPVALUE);
    for call in ["\t\treturn activate(\"Shop\", function() -- inferred equivalent call\n\t\t\treturn teleportToNpc(\"Emilia\")\n\t\tend)\n",
        "\t\treturn activate(\"Pot\", function() -- inferred equivalent call\n"]
    {
        assert!(source.contains(call), "{call}\n{source}");
    }
}

#[test]
fn twin_literal_arguments_of_copies_inlined_twice_are_calls() {
    let source = decompile(LITERAL_ARGUMENT_TWINS);
    // Inside the handlers, and in the chunk's copies of them, which are
    // calls of the handlers again.
    for call in ["\treturn activate(\"Shop\", function() -- inferred equivalent call\n",
        "\treturn activate(\"Pot\", function() -- inferred equivalent call\n",
        "print(functions.onShop(), functions.onPot(), functions.onShop()) -- inferred equivalent call"]
    {
        assert!(source.contains(call), "{call}\n{source}");
    }
}

#[test]
fn a_tuple_through_branches_with_a_result_declared_in_one_is_a_call() {
    let source = decompile(TUPLE_THROUGH_BRANCHES);
    // The third is in `readCount`, which is itself called again.
    assert_eq!(source.matches("\tlocal optionalPositiveInteger, v = parseOptionalPositiveInteger(value) -- inferred equivalent call\n").count(), 2, "{source}");
    assert!(source.contains("\tprint(readCount(v), readLength(v)) -- inferred equivalent call\n"), "{source}");
}

#[test]
fn a_tuple_literal_result_declared_further_down_goes_with_its_call() {
    let source = decompile(TUPLE_LITERAL_RESULT_LATER);
    assert!(source.contains("local size, offset, v = setupFlag(state) -- inferred equivalent call\nlocal size2, offset2, v2 = setupFlag(state2) -- inferred equivalent call\n"), "{source}");
    assert!(!source.contains("= 0.745\n"), "{source}");
}

#[test]
fn joined_guards_and_a_negation_given_as_its_truth_are_a_call() {
    let source = decompile(GUARD_CHAIN_TRUTH_SELECT);
    assert!(source.contains("\t\t\tif not stillCurrent() then -- inferred equivalent call\n\t\t\t\treturn\n"), "{source}");
    // Inside literals passed to `defer` and kept aside too: scanned once back.
    assert_eq!(source.matches("if not stillCurrent() then -- inferred equivalent call").count(), 3, "{source}");
}

#[test]
fn a_comparison_turned_over_is_a_negated_call() {
    let source = decompile(NEGATED_COMPARISON);
    assert!(source.contains("\t\tif not isWordChar(char) and char ~= \"-\" then -- inferred equivalent call\n"), "{source}");
    assert!(!source.contains("== nil"), "{source}");
}

#[test]
fn a_returned_copy_of_a_specialization_is_a_call() {
    let source = decompile(SPECIALIZED_RETURNED_VALUE);
    for call in ["\t\t\treturn compareNumbers(a.Rank, b.Rank, true) -- inferred equivalent call\n",
        "\t\t\treturn compareNumbers(a.Quality or 0, b.Quality or 0, true) -- inferred equivalent call\n"]
    {
        assert!(source.contains(call), "{call}\n{source}");
    }
    // Whether a `return` gives a variable is told by the jumps as they were
    // before the first of them was sent to another `return`.
    let guard = "\tif flag then\n\t\treturn if p > p2 then -1 else 1\n\tend\n\treturn if p < p2 then -1 else 1\nend\n";
    assert!(source.contains(guard), "{source}");
}

#[test]
fn constant_strings_folded_into_an_interpolated_string_are_arguments() {
    let source = decompile(INTERPOLATED_CONSTANT_STRINGS);
    for call in ["\tassertType(2, \"spr.target\", \"number\", value2) -- inferred equivalent call\n",
        "\tassertType(2, \"spr.stop\", \"string|nil\", value2) -- inferred equivalent call\n"]
    {
        assert!(source.contains(call), "{call}\n{source}");
    }
}

#[test]
fn a_guarded_tail_table_arguments_and_a_kept_result_are_calls() {
    let source = decompile(GUARDED_TAIL_AND_TABLES);
    // The first argument is a generic API object. No player is implied by
    // the word Invoke in an ordinary helper name.
    assert!(source.contains("local function invokeAction(p, p2, p3, text)"), "{source}");
    assert!(source.contains("p.invoke(p2, p3)"), "{source}");
    for call in ["\tsetStatusWithSummary(p, text, result) -- inferred equivalent call\n",
        "\t\tinvokeAction(functions, \"fetch\", {}, \"Fetched\") -- inferred equivalent call\n",
        "invokeAction(functions, \"set\", { minutes = minutes }, string.format(",
        "print(invokeAction(functions, \"fail\", {}, \"Failed\")) -- inferred equivalent call\n"]
    {
        assert!(source.contains(call), "{call}\n{source}");
    }
}

#[test]
fn a_tuple_copy_keeping_its_guard_turned_over_is_a_call() {
    let source = decompile(TUPLE_FLIPPED_GUARD);
    assert_eq!(source.matches("local v, err = parse(text) -- inferred equivalent call\n").count(), 2, "{source}");
}

#[test]
fn a_text_argument_folded_into_the_helper_s_text_is_a_call() {
    let source = decompile(FOLDED_TEXT_ARGUMENT);
    for call in ["local reward, v = parseReward(\"Gold\", text) -- inferred equivalent call\n",
        "local reward2, v2 = parseReward(\"Gem\", text2) -- inferred equivalent call\n"]
    {
        assert!(source.contains(call), "{call}\n{source}");
    }
}

#[test]
fn locals_a_constant_argument_made_constant_are_folded_in_the_copy() {
    let source = decompile(CONSTANT_KEYED_LOCALS);
    for call in ["refreshDesired(p, \"Enabled\", data.Enabled) -- inferred equivalent call\n",
        "refreshDesired(p, \"Rate\", data.Rate) or v -- inferred equivalent call\n",
        "refreshDesired(p, \"Brightness\", data.Brightness) or v -- inferred equivalent call\n",
        "setVisible(false) -- inferred equivalent call\n",
        "setVisible(true) -- inferred equivalent call\n"]
    {
        assert!(source.contains(call), "{call}\n{source}");
    }
}

#[test]
fn a_specialized_copy_of_the_returned_value_alone_is_a_call_in_place() {
    let source = decompile(HOSTED_SPECIALIZED_VALUE);
    for call in [", openGifts(1) } }) -- inferred equivalent call", "Tasks = { openGifts(2), {", ", openGifts(5) } }) -- inferred equivalent call"] {
        assert!(source.contains(call), "{call}\n{source}");
    }
}

#[test]
fn an_and_or_chain_testing_its_value_reads_as_that_value() {
    let source = decompile(VALUE_CHAIN);
    for line in ["\treturn low < high and low or value > high and value or high\n",
        "\t\tv = clamp(-v2, v2, v) -- inferred equivalent call\n",
        "\treturn clamp(0, 1, math.floor(sum * 100 + 0.5) / 100) -- inferred equivalent call\n",
        "\tlocal clamped = clamp(v + -1.4, v + 1.4, vector.y) -- inferred equivalent call\n",
        "\tlocal current = if flag then clamp(p, p2, v.DefaultZoom) or v.DefaultZoom else v.DefaultZoom -- inferred equivalent call\n"]
    {
        assert!(source.contains(line), "{line}\n{source}");
    }
}

#[test]
fn a_select_kept_in_its_default_reads_as_and_or() {
    let source = decompile(VALUE_CHAIN_KEEPS_TARGET);
    for line in ["\treturn success and result or p\n",
        "safeEnum(v, data.Mode, v.Loop) -- inferred equivalent call\n",
        "Mode = safeEnum(v, data.FlipbookMode), -- inferred equivalent call\n"]
    {
        assert!(source.contains(line), "{line}\n{source}");
    }
}

#[test]
fn copies_line_info_counts_on_one_line_are_calls() {
    let source = decompile(SAME_LINE_COPIES);
    for line in ["class.new(randomRange(-0.08, 0.08), randomRange(0, 0.08), randomRange(-0.08, 0.08)) -- inferred equivalent call\n",
        " = randomRange(0, 2 * math.pi) -- inferred equivalent call\n",
        "\treturn randomVector(a, b), randomRange(0.5, 1.5) -- inferred equivalent call\n"]
    {
        assert!(source.contains(line), "{line}\n{source}");
    }
}

#[test]
fn a_copy_opening_where_another_is_embedded_is_counted() {
    let source = decompile(PROBE_EMBEDDED_HOST);
    let lines = "\tlocal angle = NormalizeAngle(p2 - p) -- inferred equivalent call\n\treturn NormalizeAngle(p + angle / 2) -- inferred equivalent call\n";
    assert!(source.contains(lines), "{lines}\n{source}");
}

#[test]
fn a_void_copy_matches_its_helper_in_either_polarity() {
    let source = decompile(VOID_GUARD_POLARITY);
    for line in ["\tpositionClone(object, cframe) -- inferred equivalent call\n", "\tpositionClone(object, cframe .. \"!\") -- inferred equivalent call\n"] {
        assert!(source.contains(line), "{line}\n{source}");
    }
}

#[test]
fn a_call_giving_one_value_drops_its_adjusting_parentheses() {
    let source = decompile(ONE_VALUED_CALLS);
    for line in ["print(fib(10))\n", "print(select(\"#\", fib(5)), fib(3))\n", "local list = { fib(4), fib(6) }\n",
        ", math.max(fib(7), 3))"]
    {
        assert!(source.contains(line), "{line}\n{source}");
    }
}

#[test]
fn a_helper_returning_its_own_local_after_a_loop_exit_is_a_call() {
    let source = decompile(OWN_LOCAL_LOOP_EXIT);
    let line = "\tlocal total3 = total(b[2]) -- inferred equivalent call\n\tprint(result, result2, total2, total3)\n";
    assert!(source.contains(line), "{line}\n{source}");
}

#[test]
fn a_copy_spreading_the_varargs_forwards_them() {
    let source = decompile(VARARG_FORWARDING);
    for line in ["onParameterChanged(\"Stats\", i, ...) -- inferred equivalent call\n", "onParameterChanged(\"Passives\", i, ...) -- inferred equivalent call\n"] {
        assert!(source.contains(line), "{line}\n{source}");
    }
}

#[test]
fn copies_whose_power_folded_solve_it_back() {
    let source = decompile(POW_SPECIALIZATION);
    assert!(source.contains("-- 4 equivalent calls inferred from this helper\n\tlocal v = math.pow(10, exponent)\n"), "{source}");
    for line in [
        "p = round(p, 2) -- inferred equivalent call\n",
        "p = round(p / 100, 4) -- inferred equivalent call\n",
        "p = round(p, 4) -- inferred equivalent call\n",
        "return round(p, 3) -- inferred equivalent call\n",
    ] {
        assert!(source.contains(line), "{line}\n{source}");
    }
}

#[test]
fn rebuilt_lookups_take_the_constant_name_and_setters_keep_false() {
    let source = decompile(LOOKUP_NAMES_AND_SETTER_FLAGS);
    for line in [
        "local drop = findChild(instance, \"Drop\", \"Assets/Drop\") -- inferred equivalent call\n",
        "setHighlight(instance2, false) -- inferred equivalent call\n",
        "setHighlight(instance, true) -- inferred equivalent call\n",
    ] {
        assert!(source.contains(line), "{line}\n{source}");
    }
}

#[test]
fn an_inert_declaration_between_temps_and_copy_moves_with_the_call() {
    let source = decompile(INERT_DECLARATION_BETWEEN_TEMPS);
    for line in [
        "report({ { \"Assets\", \"Effects\", \"Coin\" }, { \"Assets\", \"Sounds\" } }, { { 1, 2, 3 }, { 60, 70 } }) -- inferred equivalent call\n",
        "return { active = countActive(), loops = state.loops, cycles = state.cycles } -- inferred equivalent call\n",
        "local function summary() -- 1 equivalent call inferred from this helper\n\treturn { active = countActive(), loops = state.loops } -- inferred equivalent call\n",
    ] {
        assert!(source.contains(line), "{line}\n{source}");
    }
}

#[test]
fn a_copy_whose_builtins_folded_is_a_call_beside_a_written_one() {
    let source = decompile(WRITTEN_LITERAL_KEEPS_FOLDED_COPY);
    // `math.pow(10, 2)` and `type(value)` are gone from the copy.
    assert!(source.contains("local function round(value, exponent): number -- 1 equivalent call inferred from this helper\n\tlocal v = math.pow(10, exponent)\n"), "{source}");
    assert!(source.contains("print(round(\"1.23456\", 2), round(value, 3)) -- inferred equivalent call"), "{source}");
}

#[test]
fn explicit_array_keys_beside_a_record_key_do_not_use_the_hash_part() {
    let source = decompile(EXPLICIT_ARRAY_KEYS_WITH_RECORD);
    assert!(source.contains("SellRewards = {\n\t[1] = { { Asset = \"Gold\", Amount = 25 } },\n"), "{source}");
    assert!(source.contains("Secret = {"), "{source}");
}

#[test]
fn a_copy_inside_the_helpers_own_guard_is_the_whole_guard() {
    let source = decompile(GUARD_IS_THE_HELPERS_OWN);
    assert_eq!(source.matches("assertSignalLike(object) -- inferred equivalent call").count(), 2, "{source}");
    assert!(!source.contains("assertSignalLike()"), "{source}");
}

#[test]
fn a_clock_timestamp_starting_at_zero_is_named_for_the_time_it_holds() {
    let source = decompile(COOLDOWN_TIMESTAMP);
    assert!(source.contains("local lastTime = 0"), "{source}");
    assert!(source.contains("os.clock() - lastTime < duration"), "{source}");
}

#[test]
fn a_guarded_argument_stands_in_its_call_and_a_function_keeps_its_blank_line() {
    let source = decompile(DECLARED_ARGUMENT);
    assert!(source.contains("		if isAlive(item and item.Humanoid) and math.abs(item.X - x) <= 12 then -- inferred equivalent call"), "{source}");
    assert!(source.contains("if isAlive(item.Humanoid) and item.X > 0 then -- inferred equivalent call"), "{source}");
    assert!(source.contains("end

local function near(items, x)"), "{source}");
}

/// Luau keeps the texts of a longer `..` chain apart (`name .. " is a " ..
/// "long text"` loads both), so they print apart. A copy concatenating the
/// constant a variable starts with (`out = ""; out ..= m .. "\n\t"`) is still
/// the call whose helper folds that text, and a table of constants declared
/// with it stays in its place.
#[test]
fn texts_of_a_concatenation_stay_apart() {
    const TEXTS: &[u8] = include_bytes!("fixtures/concat_texts.luaubc");
    let source = decompile(TEXTS);
    for line in ["\tprint(name .. \" is a \" .. \"long text\")\n", "show(\"original\", { 1, 2 }) -- inferred equivalent call\n",
        "show(\"sorted\", { 2, 1 }) -- inferred equivalent call"]
    {
        assert!(source.contains(line), "{line}\n{source}");
    }
}

/// `warn("bad"); return default` ending a branch, then `return default`:
/// two RETURNs on their own lines are two `return`s (one Luau folded from a
/// jump has the line of the code before it).
#[test]
fn a_return_written_in_a_branch_stays() {
    const RETURNS: &[u8] = include_bytes!("fixtures/written_value_return.luaubc");
    let source = decompile(RETURNS);
    assert!(source.contains("\t\twarn(\"bad\")\n\t\treturn p\n\tend\n\treturn p\n"), "{source}");
}

/// Only an unrolled loop's copies repeat one run of source lines: they roll
/// back up into the loop, counting where the numbers count. `x(); x()` on
/// one line repeats too, without the empty `for` and `end` lines around it.
#[test]
fn loops_luau_unrolled_roll_back_up() {
    const LOOPS: &[u8] = include_bytes!("fixtures/unrolled_loops.luaubc");
    let source = decompile(LOOPS);
    for line in ["\tfor i = 1, 7 do\n\t\tbuffer.writeu8(", ", i, 255)\n\tend\n", "\tfor _ = 1, 3 do\n\t\t", ":used(", ":done()\n\t", ":done()\n"] {
        assert!(source.contains(line), "{line}\n{source}");
    }
    assert_eq!(source.matches(":done()").count(), 2, "{source}");
}

/// `local v = -3; note(v); h0(x, 1, v)` where a copy of `h2` gave `v`: the
/// call goes into `note(...)` only where nothing after reads `v` (fuzzing
/// found `note(h2(-3))` and then a read of a local declared nowhere).
#[test]
fn a_result_read_after_its_statement_keeps_its_local() {
    const RESULT: &[u8] = include_bytes!("fixtures/embedded_result_read_after.luaubc");
    let source = decompile(RESULT);
    assert!(!source.contains("UNNAMED"), "{source}");
    // It gives what it was given, a constant: that is what is read later.
    assert!(source.contains("\tlocal result = h2(-3) -- inferred equivalent call\n\tnote(result)\n\tp2 = h0(p, 1, -3) -- inferred equivalent call\n"), "{source}");
}

/// `h2("", bump(), nil)`: the `nil` the copy shows for the last parameter
/// goes, but `bump()` last must not give the parameter its second value.
#[test]
fn a_nil_after_a_call_argument_keeps_it_to_one_value() {
    const LEFT_OUT: &[u8] = include_bytes!("fixtures/left_out_after_a_call.luaubc");
    let source = decompile(LEFT_OUT);
    assert!(source.contains("h2(nil, (bump())) -- inferred equivalent call"), "{source}");
}

/// `not a.x and not b.y` computed by NOT instructions stays so: Luau
/// compiles `not (a.x or b.y)` otherwise.
#[test]
fn computed_negations_stay_apart() {
    const NEGATIONS: &[u8] = include_bytes!("fixtures/computed_negations.luaubc");
    let source = decompile(NEGATIONS);
    assert!(source.contains("return not p.x and not p2.y and not p3.z"), "{source}");
}

/// `local n7 = ...; local f9 = function(x) return x + n7 end; emit(f9(n7))`
/// with every call of `f9` inlined: the rebuilt `f9(...)` keeps `n7` a
/// local, which `f9` captures (fuzzing found `f9(1 - obj.a or 2)` and the
/// closure reading a local declared nowhere).
#[test]
fn a_value_the_helper_captures_stays_a_local() {
    const CAPTURED: &[u8] = include_bytes!("fixtures/captured_argument.luaubc");
    let source = decompile(CAPTURED);
    assert!(!source.contains("UNNAMED"), "{source}");
    assert!(source.contains("\tlocal remaining = 1 - config.a or 2\n"), "{source}");
}
