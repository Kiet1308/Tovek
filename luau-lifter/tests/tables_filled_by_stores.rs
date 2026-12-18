//! Icon modules (seen in Blox Fruits' material-icons packages) fill each entry
//! by stores, `local v = {}; v.Image = ...; v.ImageRectOffset =
//! Vector2.new(0, 0); Icons.home = v`. `Vector2.new` did not count as data,
//! so the entries stayed statements while the outer table was moved past
//! them one entry per fixed-point round: 85 s on 1,321 icons, and each
//! entry's local hoisted above one long constructor.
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
    assert!(icons.contains(".home = {\n"), "{source}");
    assert!(icons.contains("\t\tImage = IMAGE_ID,\n"), "an unneeded bracket: {source}");
    assert!(icons.contains("ImageRectOffset = Vector2.new(24, 0),"), "{source}");
    assert!(!icons.contains(".Image ="), "{source}");
}

#[test]
fn a_table_is_not_moved_past_the_stores_that_fill_its_entries() {
    let source = decompile();
    let sprites = &source[source.find("local function sprites").expect("both functions")..];
    // The stores stay, each entry stored where it is filled.
    assert!(sprites.contains(".sprite_0 = sprite\n"), "{source}");
    assert!(!sprites.contains("return {"), "{source}");
}
