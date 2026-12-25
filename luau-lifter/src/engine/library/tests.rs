//! `library_of_mine`, `library_small`, `library_short`, `library_copied`,
//! `library_unnamed` and `library_folder` are made a table of; the others are
//! scripts that may hold some of them, compiled another way: `luau-compile
//! --binary -O1 -g1`.

use super::{Table, table};
use crate::engine::{
    input::{Input, VerifiedChunk},
    run::{self, Settings},
};

const MINE: &[u8] = include_bytes!("../../../tests/fixtures/library_of_mine.luaubc");
const EDITED: &[u8] = include_bytes!("../../../tests/fixtures/library_edited.luaubc");
const ALONE: &[u8] = include_bytes!("../../../tests/fixtures/library_alone.luaubc");
const SMALL: &[u8] = include_bytes!("../../../tests/fixtures/library_small.luaubc");
const SMALL_USED: &[u8] = include_bytes!("../../../tests/fixtures/library_small_used.luaubc");

fn made(libraries: &[(&str, &[u8])]) -> Vec<u8> {
    let source = |&(library, bytecode): &(&str, &[u8])| table::Source { library: library.into(), bytecode: bytecode.into() };
    table::make(&libraries.iter().map(source).collect::<Vec<_>>()).unwrap()
}

fn rows(bytecode: &[u8]) -> Vec<table::Row> {
    table::rows(&[table::Source { library: String::new(), bytecode: bytecode.into() }]).unwrap()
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
    assert_eq!(rows(ALONE).iter().filter(|row| !table.same(row.key).is_empty()).count(), 1);
}

/// Three helpers of a few lines are in many scripts. They tell only where they
/// are much of the script and much of the file.
#[test]
fn short_helpers_among_others_say_nothing() {
    let short: &[u8] = include_bytes!("../../../tests/fixtures/library_short.luaubc");
    let beside: &[u8] = include_bytes!("../../../tests/fixtures/library_short_beside.luaubc");
    let told = |script, library| source(script, &made(&[("maps", library)])).contains("same as in maps ");
    assert!(told(short, short) && !told(beside, short) && !told(short, beside));
}

/// But a module of one function is all of a file, wherever the game keeps it.
#[test]
fn a_script_that_is_one_whole_file_is_told() {
    let beside: &[u8] = include_bytes!("../../../tests/fixtures/library_small_beside.luaubc");
    let table = made(&[("shelf", MINE), ("crates 1.0 (me/crates, MIT)", SMALL)]);
    let text = source(SMALL_USED, &table);
    let heading = "-- 1 of 2 functions is the same as in crates 1.0 (me/crates, MIT) and takes its names from there; others: the main chunk\n";
    assert!(text.starts_with(heading) && text.contains("function spread(crates, gap, ...)\n\tlocal places = { ... }\n"), "{text}");
    let text = source(beside, &table);
    assert!(!text.contains("same as") && !text.contains("places"), "{text}");
    // The file loads another module, and this script does not.
    let bare: &[u8] = include_bytes!("../../../tests/fixtures/library_small_bare.luaubc");
    let text = source(bare, &table);
    assert!(!text.contains("same as") && !text.contains("places"), "{text}");
}

/// Also where one with a name is known by that, but too small to tell.
#[test]
fn a_function_without_a_name_is_told_too() {
    let unnamed: &[u8] = include_bytes!("../../../tests/fixtures/library_unnamed.luaubc");
    let used: &[u8] = include_bytes!("../../../tests/fixtures/library_unnamed_used.luaubc");
    let text = source(used, &made(&[("shelf", MINE), ("crates", unnamed)]));
    let told = "-- 2 of 2 functions are the same as in crates and take their names from there\n";
    assert!(text.starts_with(told) && text.contains("function Crates.small(crates, limit)\n\tlocal chosen = {}\n"), "{text}");
}

/// Two scripts whose chunks do the same are two scripts.
#[test]
fn a_chunk_alone_says_nothing() {
    let folder: &[u8] = include_bytes!("../../../tests/fixtures/library_folder.luaubc");
    let used: &[u8] = include_bytes!("../../../tests/fixtures/library_folder_used.luaubc");
    assert_eq!(rows(folder)[0].key, rows(used)[0].key);
    let text = source(used, &made(&[("themes", folder)]));
    assert!(!text.contains("same as") && !text.contains("theme"), "{text}");
}

/// `-O2` puts a copy of a small function where it is called, and records the
/// variables of the copy in the registers of those around it.
#[test]
fn names_of_a_copied_function_stay_with_it() {
    let copied: &[u8] = include_bytes!("../../../tests/fixtures/library_copied.luaubc");
    let used: &[u8] = include_bytes!("../../../tests/fixtures/library_copied_used.luaubc");
    let text = source(used, &made(&[("ramp", copied)]));
    let slide = "function Ramp.slide(offset, crate)\n\tlocal along = unit(offset)\n\tlocal gap = crate.Position - offset\n";
    assert!(text.contains(slide) && text.contains("(corners, crate)\n\tlocal floor = lowest(corners)\n"), "{text}");
    // Two that have one register, one after the other, are one variable here: it is neither.
    assert!(!text.contains("places") && !text.contains("lorry"), "{text}");
}

/// `-O2` compiles `2 * at` as `at * 2`, `-O1` does not.
#[test]
fn a_number_may_stand_on_either_side() {
    let two_first = |bytecode| source(bytecode, &made(&[])).contains(" + 2 * ");
    assert!(two_first(SMALL_USED) && !two_first(SMALL));
    let keys = |bytecode| rows(bytecode).into_iter().map(|row| row.key).collect::<Vec<_>>();
    assert!(keys(SMALL).iter().any(|key| keys(SMALL_USED).contains(key)));
}

/// What comes over a network may be cut off, or be the table of another version.
#[test]
fn a_table_that_is_not_whole_is_none() {
    let table = made(&[("shelf", MINE)]);
    let same = |bytes: &[u8]| Table::checked(bytes).is_some() && source(EDITED, bytes).contains("same as in shelf");
    assert!(same(&table));
    assert!((0..table.len()).all(|end| Table::checked(&table[..end]).is_none()));
    // All its functions are of a file it does not have.
    let functions = super::number::<4>(&table, 0) as usize;
    let mut other = table.clone();
    other[16 + super::HEADS / 8 + 8 * functions..][..2 * functions].fill(0x7f);
    assert!(Table::checked(&other).is_none());
    // Whatever stands in it, nothing is read that is not there.
    let numbers = (0..16).chain(16 + super::HEADS / 8..table.len());
    for at in numbers {
        for byte in [0, 1, 0x7f, 0xff] {
            let mut other = table.clone();
            other[at] = byte;
            if Table::checked(&other).is_some() {
                source(EDITED, &other);
            }
        }
    }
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
