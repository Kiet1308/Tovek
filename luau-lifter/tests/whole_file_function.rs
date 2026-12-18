//! A function written over the whole file shares its span with the main chunk.
//! The main chunk is never inlined, so its code is no copy of the function:
//! the `repeat ... until` stays one. A callback whose call stands on its `end`
//! line still looks copied; its loop is written as `while true`, and the way
//! out of it must return as the function's last `return` did.
//!
//! The accompanying sources were compiled with `luau-compile --binary -O1 -g1`.

fn decompile(bytecode: &[u8]) -> String {
    luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).expect("fixture decompiles")
}

#[test]
fn a_literal_over_the_whole_file_keeps_its_repeat() {
    let source = decompile(include_bytes!("fixtures/whole_file_literal.luaubc"));
    assert!(source.contains("until not D"), "{source}");
    assert!(!source.contains("while true"), "{source}");
}

#[test]
fn a_callback_loop_always_has_its_way_out() {
    let source = decompile(include_bytes!("fixtures/whole_file_function.luaubc"));
    assert!(source.contains("if D then return end"), "{source}");
    assert!(source.contains("until not D") || source.contains("if not D then\n\t\t\t\treturn\n"), "{source}");
}
