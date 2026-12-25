//! Makes the [`super::Table`] from libraries whose sources were compiled with all they
//! record (`-O2 -g2`), or holds the one of this program against them:
//! `scripts/library_table.py` runs both. A source is planned as if nothing had
//! been recorded, as a script that uses it will be; the names come after.

use super::{HEADS, SMALLEST, Walk, Workspace, bits, public};
use crate::{
    deserializer::{
        chunk::Chunk,
        function::{DebugLocal, Function},
    },
    engine::{
        input::{Input, VerifiedChunk},
        names::Names,
        program::facts as facts_of,
        report::{Origins, Seen},
        run::{self, Settings, Stop},
        tree::{Local, Tree},
    },
};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashMap},
};

/// A compiled source and the library it is from.
pub struct Source {
    pub library: String,
    pub bytecode: Vec<u8>,
}

/// One function of a source.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Row {
    pub key: u64,
    file: usize,
    /// For [`super::Table::heads`].
    heads: [u64; 2],
    /// As [`super::Table::names`] has them; empty for one that is not known.
    names: Vec<String>,
}

/// The table of these sources.
pub fn make(sources: &[Source]) -> Result<Vec<u8>, String> {
    let mut rows = rows(sources)?;
    rows.sort_unstable();
    rows.dedup();
    let mut words = Words::default();
    words.number("")?;
    let mut heads = vec![0; HEADS / 8];
    let (mut keys, mut files, mut starts, mut names) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut lists: HashMap<Vec<u16>, u32> = HashMap::new();
    for row in &rows {
        for bit in row.heads.into_iter().flat_map(bits) {
            heads[bit >> 3] |= 1 << (bit & 7);
        }
        keys.extend(row.key.to_le_bytes());
        files.extend(small(row.file)?.to_le_bytes());
        let list = row.names.iter().map(|name| words.number(name)).collect::<Result<_, _>>()?;
        let start = *lists.entry(list).or_insert_with_key(|list| {
            names.extend(list);
            (names.len() - list.len()) as u32
        });
        starts.extend(start.to_le_bytes());
    }
    let libraries = sources.iter().map(|source| words.number(&source.library)).collect::<Result<Vec<u16>, _>>()?;
    let counts = [rows.len(), names.len(), libraries.len(), words.ends.len()];
    rows.dedup_by_key(|row| (row.key, row.file));
    let mut sizes = vec![0u16; sources.len()];
    rows.iter().for_each(|row| sizes[row.file] += 1);
    let mut table: Vec<u8> = counts.iter().flat_map(|&count| (count as u32).to_le_bytes()).collect();
    for part in [heads, keys, files, starts] {
        table.extend(part);
    }
    table.extend(names.iter().chain(&libraries).chain(&sizes).flat_map(|number| number.to_le_bytes()));
    table.extend(words.ends.iter().flat_map(|end| end.to_le_bytes()));
    table.extend(words.text.as_bytes());
    Ok(table)
}

/// The functions of these sources that the table of this program does not have
/// under their library with the same names, and how many there are in all.
pub fn missing(sources: &[Source]) -> Result<(Vec<String>, usize), String> {
    let table = public().ok_or("this program has no table")?;
    let rows = rows(sources)?;
    let missing = rows.iter().filter(|row| {
        !table.same(row.key).any(|same| {
            table.word(table.library(table.file(same))) == sources[row.file].library
                && row.names.iter().enumerate().all(|(at, name)| table.word(table.name(same, at)) == name)
        })
    });
    let missing = missing.map(|row| format!("{}: {:016x} {}", sources[row.file].library, row.key, row.names.join(" ")));
    Ok((missing.collect(), rows.len()))
}

fn small(number: usize) -> Result<u16, String> {
    u16::try_from(number).map_err(|_| "more than 65,535 words or files".into())
}

/// Every word once.
#[derive(Default)]
struct Words {
    numbers: HashMap<String, u16>,
    ends: Vec<u32>,
    text: String,
}

impl Words {
    fn number(&mut self, word: &str) -> Result<u16, String> {
        if let Some(&number) = self.numbers.get(word) {
            return Ok(number);
        }
        let number = small(self.ends.len())?;
        self.text.push_str(word);
        self.ends.push(self.text.len() as u32);
        self.numbers.insert(word.into(), number);
        Ok(number)
    }
}

pub(super) fn rows(sources: &[Source]) -> Result<Vec<Row>, String> {
    let mut rows = Vec::new();
    let mut work = Workspace::default();
    for (file, Source { library, bytecode }) in sources.iter().enumerate() {
        let Unnamed { tree, chunk, owned, names, .. } =
            unnamed(bytecode).map_err(|why| format!("{library}, source {file}: {why}"))?;
        work.begin(&tree, &chunk.string_table);
        for (at, &own) in owned.iter().enumerate() {
            let mut walk = Walk::new(&tree, &chunk.string_table, at, own, &mut work);
            let first = walk.key();
            walk.until(SMALLEST);
            let heads = [first, walk.key()];
            let walked = walk.end();
            if walked.size >= SMALLEST {
                let names = work.order[walked.order].iter().map(|local| names.get(local).cloned().unwrap_or_default());
                rows.push(Row { key: walked.key, file, heads, names: names.collect() });
            }
        }
    }
    Ok(rows)
}

/// A program made without the recorded names, and these beside it.
pub(in crate::engine) struct Unnamed<'a> {
    pub tree: Tree,
    pub chunk: Chunk<'a>,
    /// As [`super::recognize`] takes it.
    pub owned: Vec<(Local, Local)>,
    pub names: BTreeMap<Local, String>,
    /// What they are called without them.
    pub guessed: Names,
}

pub(in crate::engine) fn unnamed(bytecode: &[u8]) -> Result<Unnamed<'_>, String> {
    let input = Input::read(bytecode, 1, Default::default()).map_err(|failure| failure.message)?;
    let Input::Program(VerifiedChunk { mut chunk, facts }) = input else { return Err("it does not compile".into()) };
    let settings = Settings {
        key: 1, script: None, calls: true, frames: Default::default(), replaceable: false, no_nan: false, unique: false,
        compact: false, longest: usize::MAX, library: None, game: None,
    };
    let mut work = run::Workspace::default();
    let refused = |stop| match stop {
        Stop::Refused(proto, fault) => format!("prototype {}, pc {}: {}", proto.0, fault.pc.0, fault.reason),
        _ => "no plan".into(),
    };
    // Whatever is put in order in the chunk moves the records too. So once with them...
    run::in_order(&mut chunk, facts, |chunk, facts, left| run::source(chunk, facts, left, &settings, &mut work)).map_err(refused)?;
    let take = |function: &mut Function<'_>| {
        function.has_debug_info = false;
        function.debug_upvalue_name_indices.clear();
        std::mem::take(&mut function.debug_locals)
    };
    let recorded: Vec<Vec<DebugLocal>> = chunk.functions.iter_mut().map(take).collect();
    // ...and then without.
    let facts = facts_of(&chunk).map_err(|refused| refused.message)?;
    let Seen { tree, names: guessed, origins, .. } = run::seen(&chunk, facts, Default::default(), &settings, false, &mut work).map_err(refused)?;
    let names = names(&tree, &chunk, &recorded, &origins);
    Ok(Unnamed { tree, chunk, owned: origins.functions, names, guessed })
}

/// What the source calls each variable, where that is known.
fn names(tree: &Tree, chunk: &Chunk, recorded: &[Vec<DebugLocal>], origins: &Origins) -> BTreeMap<Local, String> {
    let mut names = BTreeMap::new();
    let mut stores: BTreeMap<Local, Vec<usize>> = BTreeMap::new();
    for &(local, pc) in &origins.stores {
        stores.entry(local).or_default().push(pc.0 as usize);
    }
    for (at, (function, &(first, last))) in tree.functions.iter().zip(&origins.functions).enumerate() {
        let recorded = &recorded[function.proto as usize];
        let mut name = |local: Local, index: usize| {
            if let Some(name) = index.checked_sub(1).and_then(|at| std::str::from_utf8(chunk.string_table.get(at)?).ok()) {
                names.insert(local, name.to_owned());
            }
        };
        // With `...` they are there from the second instruction on: the first puts them in place.
        let start = usize::from(function.vararg);
        for (register, &local) in tree.bindings[function.parameters.range()].iter().enumerate() {
            let same = recorded.iter().filter(|own| usize::from(own.register) == register && own.start_pc == start);
            // The copy of a function it is given to records a name of its own there, for a shorter while.
            if let Some(own) = same.min_by_key(|own| Reverse(own.end_pc)) {
                name(local, own.name_index);
            }
        }
        let register = |local: Local| tree.locals[local.index()].register;
        let copies = origins.copies.iter().filter(|copy| copy.0.index() == at).map(|(_, copy)| copy.start.index()..copy.end.index());
        for (&local, pcs) in stores.range(first..last).filter(|(local, _)| !tree.locals[local.index()].parameter) {
            let same = recorded.iter().rev().filter(|own| own.register == register(local));
            let others = stores.range(first..last).filter(|&(&other, _)| other != local && register(other) == register(local));
            // The recorded variable a store goes to: the one in the register
            // there, else the next one, unless another store comes first.
            let mut stored = pcs.iter().filter_map(|&pc| {
                // Where a copied function is a call again, its own variables are recorded too.
                let copy = copies.clone().find(|copy| copy.contains(&pc)).unwrap_or(0..0);
                let same = same.clone().filter(|own| !copy.contains(&own.start_pc));
                if let Some(held) = same.clone().find(|own| own.start_pc <= pc && pc < own.end_pc) {
                    return Some(held.name_index);
                }
                // The longest, for the same reason as above.
                let next = same.filter(|own| own.start_pc > pc).min_by_key(|own| (own.start_pc, Reverse(own.end_pc)))?;
                let taken = others.clone().flat_map(|(_, pcs)| pcs).any(|&other| pc < other && other < next.start_pc);
                (!taken).then_some(next.name_index)
            });
            // One that is two of the source is neither of them.
            if let Some(index) = stored.next() && stored.all(|other| other == index) {
                name(local, index);
            }
        }
    }
    names
}
