//! `library`: of a source compiled with all it records, what the table calls its
//! variables, what the source does and what the names would be without. A table
//! of one version and the sources of another tell how many names are right.
//! `LIBRARY=FILE`: every mode takes that table and not the one of the program.

use super::Job;
use crate::engine::library::{Table, public, recognize, table::{Unnamed, unnamed}};
use std::{fmt::Write, sync::LazyLock};

pub(super) fn table() -> Option<Table<'static>> {
    static OTHER: LazyLock<Option<Vec<u8>>> =
        LazyLock::new(|| std::env::var_os("LIBRARY").map(|path| std::fs::read(path).expect("a table")));
    OTHER.as_deref().map(Table::read).or_else(public)
}

pub(super) fn run(mode: &str, job: &Job) -> Option<Result<String, String>> {
    (mode == "library").then(|| {
        let Unnamed { mut tree, chunk, owned, names, guessed } = unnamed(job.bytecode)?;
        let strings = &chunk.string_table;
        recognize(&mut tree, strings, &owned, table().ok_or("no table")?, &mut Default::default());
        let mut out = format!("{}\n", tree.heading);
        for (local, name) in &names {
            let given = tree.locals[local.index()].debug.checked_sub(1);
            let given = given.map_or(String::new(), |given| tree.texts.get(given as usize - strings.len()).to_owned());
            let guessed = String::from_utf8_lossy(tree.text(strings, guessed.of[local.index()]));
            writeln!(out, "{given}\t{name}\t{guessed}").unwrap();
        }
        Ok(out)
    })
}
