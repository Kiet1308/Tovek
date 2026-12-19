//! `x = if c then x else e` stores on one side of the test only. Luau
//! compiles no instruction for the side that keeps `x`, and the new core
//! printed one anyway: `if c then x = x else x = e end`, 142 times in the
//! game corpus. The side that keeps the variable is now no statement, and a
//! variable tested for itself reads `x = x or e` or `x = x and e`.
//!
//! The accompanying source was compiled with `luau-compile --binary -O1 -g1`.

fn decompile() -> String {
    let bytecode = include_bytes!("fixtures/choice_keeping_its_variable.luaubc");
    luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default())
        .expect("the fixture decompiles")
}

#[test]
fn the_side_that_keeps_the_variable_is_no_statement() {
    let source = decompile();
    assert!(source.contains("\tif type(callback) ~= \"function\" then callback = Util.func.truthy end\n"), "{source}");
    assert!(source.contains("\tif unit ~= unit then unit = Vector3.new(1, 0, 0) end\n"), "{source}");
    for name in ["callback", "options", "size", "unit"] {
        assert!(!source.contains(&format!("\t{name} = {name}\n")), "{name}\n{source}");
    }
}

#[test]
fn a_variable_tested_for_itself_is_an_or_or_an_and() {
    let source = decompile();
    assert!(source.contains("\toptions = options or {}\n"), "{source}");
    assert!(source.contains("\tsize = size and size * 2\n"), "{source}");
}
