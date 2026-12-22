//! Shapes from the game corpus that came out other than the source wrote them.
//! The accompanying source was compiled with `luau-compile --binary -O1 -g1`.

fn decompile() -> String {
    let bytecode = include_bytes!("fixtures/kept_source_shapes.luaubc");
    luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default())
        .expect("the fixture decompiles")
}

/// A named function stored into a local declared above prints as the
/// `function formatValue(...)` it was, not `formatValue = function(...)`.
#[test]
fn a_named_function_of_a_declared_local_is_a_function_statement() {
    let source = decompile();
    assert!(source.contains("\nfunction formatValue("), "{source}");
    assert!(!source.contains("formatValue = function"), "{source}");
}

/// The names of the states are nowhere else in the script: a table nothing
/// reads still tells the reader something. `luau-compile --binary -O1 -g1`.
#[test]
fn a_table_of_constants_that_nothing_reads_stays() {
    let bytecode = include_bytes!("fixtures/unread_table.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    assert!(source.starts_with("local _ = { On = \"On\", Off = \"Off\" }\n"), "{source}");
}

/// Entries the statements between the stores still use stay stores; the
/// table is not moved down to a constructor with every entry hoisted above.
#[test]
fn entries_made_by_method_calls_stay_stores() {
    let source = decompile();
    let documents = &source[source.find("local function documents").expect("documents")..];
    assert!(documents.contains("[1] = first"), "{source}");
    assert!(documents.contains("[2] = second"), "{source}");
}

/// A switch the source assigns in a branch is no constant: the code it guards
/// is in the bytecode and stays in the output.
#[test]
fn code_behind_a_switch_assigned_in_a_branch_stays() {
    let source = decompile();
    assert!(source.contains("[Pathfinder] [DBG]"), "{source}");
}
