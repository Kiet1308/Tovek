//! A list constructor of more than one SETLIST batch, of inlined copies: the
//! last copy of each batch makes its table in the list itself.
//!
//! The accompanying source was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g1 deinline_list_batches.luau`.

const BYTECODE: &[u8] = include_bytes!("fixtures/deinline_list_batches.luaubc");

#[test]
fn every_item_of_every_batch_is_a_call_in_one_list() {
    let source = luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("fixture decompiles");
    let list: Vec<&str> = source
        .lines()
        .skip_while(|line| *line != "return {")
        .skip(1)
        .take_while(|line| *line != "}")
        .map(|line| line.trim().split(" -- ").next().unwrap().trim_end_matches(','))
        .collect();
    let expected: Vec<String> = include_str!("fixtures/deinline_list_batches.luau")
        .lines()
        .filter(|line| line.ends_with("\"),") || line.ends_with("\")),"))
        .map(|line| line.trim().trim_end_matches(',').replace("other(", "Other("))
        .collect();
    assert_eq!(expected.len(), 36);
    assert_eq!(list, expected, "{source}");
}
