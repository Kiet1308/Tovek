//! Which entries of a table share a line, and where a blank one stands, is as
//! in the source. Every store of an entry has a line, but the entries whose
//! constants stand in the template have none: they get lines of their own only
//! where those up to what follows are enough for that. A list item starts where
//! the one before it ends, also if that is a table with stores of its own.
//!
//! The accompanying source was compiled with
//! `luau-compile --binary --fflags=false -O2 -g1`.

#[test]
fn entries_stand_on_the_lines_of_the_source() {
    let bytecode = include_bytes!("fixtures/tables_on_lines.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default())
        .expect("the fixture decompiles");
    let written = include_str!("fixtures/tables_on_lines.luau").replace('\r', "");
    let (_, written) = written.split_once("= ...\n").expect("a head of its own");
    let written = [("local class", "local object"), ("class", "object"), ("items.", "v2."), ("drops", "v"), ("local data", "local list2"), (", data", ", list2")]
        .iter()
        .fold(written.to_owned(), |text, (name, printed)| text.replace(name, printed));
    assert_eq!(source.trim_end(), format!("local v, v2 = ...\n{}", written.trim_end()));
}
