//! `library_of_mine` is made a table of; the others are scripts that may hold
//! some of it, compiled another way: `luau-compile --binary -O1 -g1`.

use super::{Table, table};
use crate::engine::{
    input::{Input, VerifiedChunk},
    run::{self, Settings},
};

const MINE: &[u8] = include_bytes!("../../../tests/fixtures/library_of_mine.luaubc");
const EDITED: &[u8] = include_bytes!("../../../tests/fixtures/library_edited.luaubc");
const ALONE: &[u8] = include_bytes!("../../../tests/fixtures/library_alone.luaubc");

fn made(libraries: &[(&str, &[u8])]) -> Vec<u8> {
    let source = |&(library, bytecode): &(&str, &[u8])| table::Source { library: library.into(), bytecode: bytecode.into() };
    table::make(&libraries.iter().map(source).collect::<Vec<_>>()).unwrap()
}

fn source(bytecode: &[u8], table: &[u8]) -> String {
    let Ok(Input::Program(VerifiedChunk { chunk, facts })) = Input::read(bytecode, 1, Default::default()) else {
        panic!("a program")
    };
    let settings = Settings {
        key: 1, script: None, calls: true, frames: Default::default(), replaceable: false, no_nan: false, unique: false,
        compact: false, longest: usize::MAX, library: Some(Table::read(table)), game: None,
    };
    run::source(&chunk, facts, Default::default(), &settings, &mut Default::default()).ok().unwrap().0
}

#[test]
fn functions_that_were_edited_are_the_others() {
    let text = source(EDITED, &made(&[("shelf 1.0 (me/shelf, MIT)", MINE)]));
    let heading = "-- 6 of 8 functions are the same as in shelf 1.0 (me/shelf, MIT) and take their names from there; others: find, count\n\nlocal ";
    assert!(text.starts_with(heading), "{text}");
    assert!(text.contains("local opened = 0") && text.contains("function Shelf:remove(unwanted)"), "{text}");
    // What was edited is called what it says of itself.
    assert!(!text.contains("matching") && !text.contains("candidate"), "{text}");
}

#[test]
fn siblings_with_one_body_are_told_apart() {
    let text = source(EDITED, &made(&[("shelf", MINE)]));
    assert!(text.contains("function Shelf:lend(borrowed)\n\tlocal slip = self:find(borrowed)\n\tlocal before = "), "{text}");
    assert!(text.contains("function Shelf:giveBack(returned)\n\tlocal record = self:find(returned)\n\tlocal wasLent = "), "{text}");
}

/// Functions of one script say enough of each other only together.
#[test]
fn one_function_alone_says_nothing() {
    let table = made(&[("shelf", MINE)]);
    let text = source(ALONE, &table);
    assert!(!text.contains("same as") && !text.contains("candidate"), "{text}");
    // It is the same function indeed.
    let table = Table::read(&table);
    let rows = |bytecode: &[u8]| table::rows(&[table::Source { library: String::new(), bytecode: bytecode.into() }]).unwrap();
    assert_eq!(rows(ALONE).iter().filter(|row| !table.same(row.key).is_empty()).count(), 1);
}

/// The names of a variable that two sources call different things.
#[test]
fn sources_that_disagree_give_no_name() {
    let mut other = MINE.to_vec();
    let at = other.windows(8).position(|word| word == b"borrowed").unwrap();
    other[at..at + 8].copy_from_slice(b"taken_by");
    let text = source(EDITED, &made(&[("one", MINE), ("two", &other)]));
    assert!(text.contains("same as in one") && text.contains("function Shelf:put(title, author)"), "{text}");
    assert!(!text.contains("borrowed") && !text.contains("taken_by") && text.contains("local slip = "), "{text}");
}

/// The name of a function is any string, and a line end would end the comment.
#[test]
fn a_name_that_is_none_is_not_listed() {
    let mut edited = EDITED.to_vec();
    let at = edited.windows(6).position(|word| word == b"\x05count").unwrap();
    edited[at..at + 6].copy_from_slice(b"\x05a\nb()");
    let text = source(&edited, &made(&[("shelf", MINE)]));
    assert!(text.lines().next().unwrap().ends_with("; others: find, the main chunk and 1 more"), "{text}");
}

#[test]
fn a_name_the_bytecode_records_stays() {
    let text = source(MINE, &made(&[("shelf", EDITED)]));
    assert!(text.contains("local matching = 0") && text.contains("function Shelf:lend(borrowed)"), "{text}");
}
