//! Icon modules (seen in Blox Fruits' material-icons packages) fill each entry
//! by stores, `local v = {}; v.Image = ...; v.ImageRectOffset =
//! Vector2.new(0, 0); Icons.home = v`. `Vector2.new` did not count as data,
//! so the entries stayed statements while the outer table was moved past
//! them one entry per fixed-point round: 85 s on 1,321 icons, and each
//! entry's local hoisted above one long constructor. Each entry is a table that
//! is filled and then stored, so all of it is one constructor in that order.
//!
//! The accompanying source was compiled with `luau-compile --binary -O1 -g1`.

fn decompile() -> String {
    let bytecode = include_bytes!("fixtures/tables_filled_by_stores.luaubc");
    luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default())
        .expect("the fixture decompiles")
}

#[test]
fn entries_made_of_library_constructors_print_as_tables() {
    let source = decompile();
    let icons = &source[..source.find("local function sprites").expect("both functions")];
    assert!(icons.contains("\treturn {\n\t\thome = {\n\t\t\tImage = \"rbxassetid://1\",\n"), "an unneeded bracket: {source}");
    assert!(icons.contains("ImageRectOffset = Vector2.new(24, 0),"), "{source}");
    assert!(!icons.contains(".Image ="), "{source}");
}

#[test]
fn a_table_filled_by_calls_keeps_their_order() {
    let source = decompile();
    let sprites = &source[source.find("local function sprites").expect("both functions")..];
    assert!(sprites.contains("\treturn {\n\t\tsprite_0 = {\n") && !sprites.contains("local v"), "{source}");
    let mut at = 0;
    for entry in 0..=32 {
        for call in [format!(":Get(\"sprite{entry}\"),\n"), format!(".offset({entry}),\n")] {
            at += sprites[at..].find(&call).unwrap_or_else(|| panic!("{call} out of its place:\n{source}"));
        }
    }
}

/// `t[1] = nil` twice is one slot of the array part and one more of the hash
/// part, for which no literal is made. The script was refused for it.
#[test]
fn a_slot_stored_twice_is_no_entry_of_a_literal() {
    let bytecode = include_bytes!("fixtures/slot_stored_twice.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    assert!(source.contains("local v = {}\n\tv[1] = nil\n\tv[1] = nil\n\tv.kind = callback(3)\n"), "{source}");
    // Beside `[key]` Luau puts `[1]` in the hash part too.
    assert!(source.contains("local v = {}\n\tv[1] = callback(1)\n"), "{source}");
}

/// A function Luau copied into the middle of a constructor, whose call is not
/// put back: `record("multi", 3)` stands between the variable that is read for
/// the table and the items. No literal can say it, and the script was refused.
/// Built with `luau-compile --binary -O2 -g0`.
#[test]
fn items_behind_a_statement_are_stored_one_by_one() {
    let bytecode = include_bytes!("fixtures/items_behind_a_statement.luaubc");
    let options = luau_lifter::DecompileOptions { no_deinline: true, ..Default::default() };
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, options).unwrap();
    let [read, call, first, second] = ["[true] = ", "(\"multi\", 3)", "[1] = -3\n", "[2] = table.unpack("]
        .map(|part| source.find(part).unwrap_or_else(|| panic!("no {part}: {source}")));
    assert!(read < call && call < first && first < second, "{source}");
}
