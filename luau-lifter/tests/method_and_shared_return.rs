//! Two shapes read as their sources wrote them.
//!
//! A method reading a field that the constructor's table literal gives
//! (`local self = {value = v}; setmetatable(self, C)`) is written with a colon.
//! A `return` of locals declared before an `if`, which the compiler copies into
//! every arm, stands once after it, even where the arms declare locals.
//!
//! The accompanying sources were compiled with `luau-compile --binary -O2 -g1`.

fn decompile(bytecode: &[u8]) -> String {
    luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).expect("fixture decompiles")
}

#[test]
fn a_method_of_an_object_made_from_a_table_literal_takes_self() {
    let source = decompile(include_bytes!("fixtures/method_of_table_made_object.luaubc"));
    assert!(source.contains(":Get()"), "{source}");
    assert!(source.contains("return self.value"), "{source}");
}

#[test]
fn the_return_every_arm_copies_stands_after_the_if() {
    let source = decompile(include_bytes!("fixtures/return_after_branches.luaubc"));
    let returns = source.lines().filter(|line| line.trim_start().starts_with("return v")).count();
    assert_eq!(returns, 1, "{source}");
    assert!(source.contains("\tlocal v, v2\n"), "{source}");
    assert!(source.contains("\tend\n\treturn v, v2\nend"), "{source}");
}
