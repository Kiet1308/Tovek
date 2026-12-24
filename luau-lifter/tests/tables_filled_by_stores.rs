//! Icon modules fill each entry by stores, `local v = {} v.Image = ... v.ImageRectOffset
//! = Vector2.new(0, 0) Icons.home = v`. Each entry is a table that is filled and then
//! stored, so all of it is one constructor, in that order and in linear time.
//!
//! The accompanying source was compiled with
//! `luau-compile --binary -O1 -g1`.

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
    assert!(source.contains("local dict = {}\n\tdict[1] = callback(1)\n"), "{source}");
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

/// `if b then list[2] = b end` is gone from the copy with nil for `b`, but the
/// table has room for three items, and `#list` finds the third. Luau guesses
/// that room only where no number is left out. Built with
/// `luau-compile --binary -O2 -g0`; the copies stay copies here.
#[test]
fn a_list_with_a_hole_keeps_its_room() {
    let bytecode = include_bytes!("fixtures/room_for_a_hole.luaubc");
    let options = luau_lifter::DecompileOptions { no_deinline: true, ..Default::default() };
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, options).unwrap();
    assert!(source.contains("\nlocal list = { nil, nil, nil }\nlist[1] = 1\nprint(3)\nlist[3] = 3\nprint(#list)\n"), "{source}");
    assert!(source.contains("\nlocal list2 = {}\nlist2[1] = 1\nlist2[2] = 2\n"), "{source}");
}

/// `luau-compile --binary -O1 -g0 table_size_of_the_text.luau`, and `-g1`. Luau
/// counts the stores in the order of the text: one that nothing leads to is not in
/// the output, and one through a copy of the table is not seen. The size is written
/// out then, or `#` finds another end beside the hole.
#[test]
fn a_table_keeps_the_size_that_the_text_does_not_give() {
    for bytecode in [
        &include_bytes!("fixtures/table_size_of_the_text_g0.luaubc")[..],
        include_bytes!("fixtures/table_size_of_the_text_g1.luaubc"),
    ] {
        let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).expect("fixture decompiles");
        assert_eq!(source.matches(" = { nil, nil, nil }\n").count(), 2, "{source}");
    }
}

/// Luau gives `{}` the places of a list for the items stored further down. With
/// a name in the constructor it would have none, and `#` finds another end
/// beside a hole. Built from docs/failure_fixtures/semantic_roundtrip with
/// `luau-compile --binary --fflags=true -O1 -g0`.
#[test]
fn a_table_with_places_for_later_items_starts_empty() {
    let bytecode = include_bytes!("fixtures/table_places_beside_names.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    for part in [
        // The items come behind a read, in a loop, and beside `[key]`.
        "\tlocal v = {}\n\tv.x = list[1](p)\n\tlocal x = v.x\n\tv[1] = x\n",
        "\tlocal result = {}\n\tresult.name = list[1](\"name\")\n\n\tfor i = 1, 4 do\n",
        "\tlocal dict = {}\n\tdict.a = list[1](1)\n",
        // A constructor of the items has no place for the name.
        "\tlocal v = {}\n\tv[1] = list[1](p)\n\tv[2] = list[1](p2)\n\tv[2] = list[1](p2)\n",
        // Written once behind both arms, the first item comes after the second.
        "\tlocal v = {\n\t\tnil,\n\t\tnil,\n\t\tname = nil,\n\t}\n\n\tif not p then\n\t\tv[2] = p2\n\tend\n\n\tv[1] = p\n",
        // Here the constructor has them all.
        "\treturn { x = list[1](1), [1] = list[1](p), [2] = list[1](2) }\n",
    ] {
        assert!(source.contains(part), "no\n{part}\nin\n{source}");
    }
}

/// `table_that_grew`: made with room for its names a table is mostly the one that
/// grew name by name. Where it is not, or somebody may look before all are there,
/// Luau is kept from guessing.
#[test]
fn a_table_is_kept_from_its_size_only_where_that_shows() {
    let bytecode = include_bytes!("fixtures/table_that_grew.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    assert!(source.starts_with("local class = {}\nclass.__index = class\n"), "{source}");
    assert!(source.contains("local functions = ({})\n\nfunction functions.Kind() end\n"), "{source}");
    assert!(source.contains("local v = ({})\n\nfunction v.Show()\n"), "{source}");
}

/// The last item of the list lies where the body has a variable of its own, and
/// a loop round that body is no reason to give the item a name.
#[test]
fn a_list_a_loop_goes_over_stays_in_its_head() {
    let bytecode = include_bytes!("fixtures/list_under_the_loop_over_it.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    assert!(source.starts_with("for a, x in { 4, 5, 6 } do\nend\n"), "{source}");
}

/// `{ [0] = 1, Name = 1, [1] = 1, make(2) }` has room for one more name, which the
/// store below it is not.
#[test]
fn nothing_follows_open_results_in_a_table() {
    let bytecode = include_bytes!("fixtures/store_behind_open_results.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    assert!(source.starts_with("local v = { [0] = 1, Name = 1, [1] = 1, make(2) }\nv.value = 1\n"), "{source}");
}
