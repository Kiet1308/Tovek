//! Programs that `scripts/grammar_fuzz.py` drew and the output did not match,
//! or was refused for, reduced to what each was about.

fn function(name: &str) -> String {
    let bytecode = include_bytes!("fixtures/drawn_programs.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).expect("decompiles");
    let start = source.find(&format!(".{name}(")).unwrap_or_else(|| panic!("{name}: {source}"));
    let end = source[start..].find("\nend\n").expect("the function ends");
    source[start..start + end].to_owned()
}

#[test]
fn what_a_closure_stores_in_has_no_known_kind() {
    let source = function("stored_by_a_closure");
    assert!(source.contains("\tlocal _ = v2 <= v2\n"), "{source}");
    assert!(source.contains("v3 and true, not not v3, v2 + 1"), "{source}");
}

#[test]
fn a_loop_can_ask_with_a_table() {
    let source = function("table_in_a_condition");
    assert!(source.contains("while callback({ x = 1, callback2() }) do\n"), "{source}");
}

#[test]
fn an_entry_behind_an_item_stays_in_the_table() {
    let source = function("entry_behind_an_item");
    assert!(source.contains("1000,") && source.contains("k = -1") && !source.contains(".k = "), "{source}");
}

/// `tostring` gives a text, so nobody can tell when the entry is stored.
#[test]
fn a_text_for_a_key_cannot_raise() {
    let source = function("text_for_a_key");
    assert!(source.contains("{ [text] = Object, nil, callback() }"), "{source}");
}
