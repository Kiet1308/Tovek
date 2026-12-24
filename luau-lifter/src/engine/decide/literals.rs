//! Which stores belong to a table literal. The compiler sizes a constructor by
//! its entries, so the size and the stores tell where it ends:
//!
//! * a template (DUPTABLE) waits for the keys it has no constant for;
//! * a list is there with all that stands before its last SETLIST;
//! * `n` keyed entries take a hash part of the next power of two, so a run of
//!   more than half its size filled it.
//!
//! No statement of the source can start while a template or a list waits. A run
//! of keyed stores has no such proof, and ends at the first statement.

use super::{Act, Literal, LiteralId, Operands, Plan, operands::FRESH, place::library};
use crate::{
    builtins,
    deserializer::constant::Constant,
    engine::{
        program::{Program, is_name},
        ssa::*,
    },
    instruction::Word,
    op_code::OpCode::*,
};

/// More of them never come from a constructor of names alone.
const TEMPLATE: usize = 32;

/// A table that something may be stored into.
#[derive(Clone, Copy)]
struct Table {
    op: OpId,
    shape: Shape,
    /// Something else had it, or a store that can be no entry.
    closed: bool,
    /// Stores into it, all of them before anything else has it.
    stores: u32,
    /// How many of them belong to it for certain, as far as the walk is.
    owned: u32,
    /// How many of them no statement stands before.
    direct: u32,
    /// The last block looked at, and how far control goes from those before.
    block: BlockId,
    far: BlockId,
}

#[derive(Clone, Copy)]
enum Shape {
    /// The places in the template that wait, and the last one filled.
    Template {
        waiting: u32,
        last: u8,
    },
    Sized {
        hash: u32,
        array: u32,
    },
}

/// A value that is made and not yet read for the last time.
#[derive(Clone, Copy)]
struct Pending {
    made: OpId,
    last: OpId,
}

#[derive(Default)]
pub(super) struct Tables {
    tables: Vec<Table>,
    stores: Vec<(LiteralId, OpId)>,
    pending: Vec<Pending>,
    /// The start of the stores of each table once they are sorted.
    starts: Vec<u32>,
    sorted: Vec<OpId>,
}

/// The key of a store.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::engine) enum StoreKey {
    /// The number of a constant string.
    Name(usize),
    Number(f64),
    Other,
}

/// What a SETTABLE, SETTABLEKS or SETTABLEN stores to. Without optimizations
/// a constant key has a register.
pub(in crate::engine) fn store_key(ir: &Ir<'_>, store: OpId) -> StoreKey {
    let constant = |constant: Option<&Constant>| match constant {
        Some(&Constant::String(name)) => StoreKey::Name(name),
        Some(&Constant::Number(number)) => StoreKey::Number(number),
        _ => StoreKey::Other,
    };
    match ir.word(store) {
        Word { code: LOP_SETTABLEN, c, .. } => StoreKey::Number(f64::from(c) + 1.0),
        _ if ir.op(store).code == LOP_SETTABLEKS => constant(ir.constant(store)),
        _ => match ir.maker(ir.operands(store)[1]) {
            Some(load) => match ir.word(load) {
                word if word.code == LOP_LOADN => StoreKey::Number(f64::from(word.d())),
                _ if ir.op(load).code == LOP_LOADK => constant(ir.constant(load)),
                _ => StoreKey::Other,
            },
            None => StoreKey::Other,
        },
    }
}

impl Table {
    fn new(ir: &Ir<'_>, op: OpId) -> Self {
        let shape = match (ir.word(op), ir.constant(op)) {
            (Word { code: LOP_NEWTABLE, b, aux, .. }, _) => {
                let hash = b.checked_sub(1).map_or(0, |log| 1u32.checked_shl(u32::from(log)).unwrap_or(u32::MAX));
                Shape::Sized { hash, array: aux }
            }
            (_, Some(Constant::Table(keys))) if keys.len() <= TEMPLATE => {
                Shape::Template { waiting: ((1u64 << keys.len()) - 1) as u32, last: 0 }
            }
            (_, Some(Constant::TableWithConstants(pairs))) if pairs.len() <= TEMPLATE => {
                let waits = pairs.iter().enumerate().filter(|(_, pair)| pair.1 < 0);
                Shape::Template { waiting: waits.map(|(at, _)| 1 << at).sum(), last: 0 }
            }
            _ => Shape::Template { waiting: 0, last: 0 },
        };
        let closed = matches!(shape, Shape::Template { waiting: 0, .. });
        let block = ir.op(op).block;
        Self { op, shape, closed, stores: 0, owned: 0, direct: 0, block, far: block }
    }

    /// Whether control always gets from the table to a block, and only from
    /// there. A loop around the table is the same for both.
    fn reaches(&mut self, ir: &Ir<'_>, block: BlockId) -> bool {
        let start = ir.op(self.op).block;
        while self.block < block {
            let at = ir.block(self.block);
            if at.live {
                let ends = ir.successors(self.block);
                if ends.is_empty() || ends.iter().any(|edge| edge.target <= start) {
                    return false;
                }
                self.far = ends.iter().fold(self.far, |far, edge| far.max(edge.target));
            }
            self.block.0 += 1;
            for edge in ir.entries(self.block) {
                let source = ir.edges[edge.index()].source;
                if source < start {
                    return false;
                }
                // The end of a loop between them.
                if source >= self.block {
                    self.far = self.far.max(BlockId(source.0 + 1));
                }
            }
        }
        self.far <= block
    }

    /// Note a store. False: it is no entry, and nothing after it is.
    fn store(&mut self, ir: &Ir<'_>, id: OpId, direct: bool) -> bool {
        if !self.reaches(ir, ir.op(id).block) {
            return false;
        }
        self.stores += 1;
        if ir.op(id).code == LOP_SETLIST {
            self.owned = self.stores;
        } else if let Shape::Template { waiting, last } = &mut self.shape
            && *waiting != 0
            && let StoreKey::Name(name) = store_key(ir, id)
        {
            // The template has every name of the literal. An exporting module
            // stores its classes in between.
            let Some(at) = place(ir, self.op, name, *last) else { return false };
            if *waiting >> at & 1 != 0 {
                *waiting &= !(1 << at);
                *last = at;
                if *waiting == 0 {
                    self.owned = self.stores;
                    self.closed = true;
                }
            }
        }
        if direct && self.direct + 1 == self.stores {
            self.direct = self.stores;
        }
        true
    }

    /// How many of the stores belong to the literal.
    /// `inside`: the finished table goes into another one, and nothing else has it.
    fn entries(&self, program: &Program<'_>, ir: &Ir<'_>, stores: &[OpId], direct: usize, inside: bool) -> usize {
        let Shape::Sized { hash, array } = self.shape else {
            // What a key waits for in vain is a literal without it.
            return self.owned as usize;
        };
        let owned = self.owned as usize;
        let (hash, array) = (hash as usize, f64::from(array));
        let key = |store: &OpId| store_key(ir, *store);
        if owned != 0 {
            // Nothing follows all results of a call.
            if ir.op(stores[owned - 1]).consumes.known() {
                return owned;
            }
            // Keyed entries can follow the last item.
            let before = stores[..owned].iter().filter(|store| ir.op(**store).code != LOP_SETLIST).count();
            // The hash part is explained: more may be statements, but not in
            // `x or { ... }`.
            let made = ir.value(ValueId(ir.op(self.op).writes.start));
            let room = if before > hash / 2 && made.joined == 0 { 0 } else { hash - before.min(hash) };
            return owned.max(direct.min(owned + room));
        }
        if hash == 0 {
            let counted = stores[..direct]
                .iter()
                .zip(1..)
                .take_while(|(store, at)| key(store) == StoreKey::Number(f64::from(*at)));
            return if array > 0.0 && counted.count() as f64 >= array { array as usize } else { 0 };
        }
        let mut sizes = Sizes::default();
        for store in &stores[..direct] {
            sizes = sizes.with(program, key(store), array);
        }
        let hashed = sizes.hashed();
        if hashed <= hash / 2 {
            return 0;
        }
        // Stores to names behind a `{}` size it as well, and the code is the
        // same if no entry is another key. Statements stand below the `{}`.
        let line = ir.line(self.op);
        let below = line == 0 || ir.line(stores[0]) != line;
        if hashed > hash && below && program.optimized && self.sized_by_names(program, ir, stores, (hash, array)) {
            return 0;
        }
        let mut sizes = Sizes::default();
        let mut data = true;
        // A value that may be nil, with another entry behind it.
        let (mut unsure, mut last) = (false, false);
        for store in &stores[..direct] {
            let more = sizes.with(program, key(store), array);
            if more.hashed() > hash {
                break;
            }
            sizes = more;
            let stored = *ir.operands(*store).last().expect("a store has a value");
            data &= ir.maker(stored).is_none_or(|maker| !ir.op(maker).closure.known());
            unsure |= last;
            last = !is_something(program, ir, stored);
        }
        // A constructor has places for the entries it has. For more of them
        // stores further down sized a `{}`, and a place of a list that was
        // there from the start counts in `#` behind a hole.
        if program.optimized && (sizes.hashed() <= hash / 2 || (sizes.places() as f64) < array) {
            return 0;
        }
        // Of the two the literal reads better, unless functions stand in it, or
        // it needs a name in brackets to be the same table.
        let bracketed = unsure && sizes.listed == 0;
        let named = !sizes.other && (!data || bracketed) && !inside && sizes.hashed() <= TEMPLATE;
        if named && below && program.optimized && names(program, ir, stores) <= hash { 0 } else { sizes.count }
    }

    /// Whether other code may run before the last entry is there. Luau made the
    /// table in the variable itself only because it copied a function there, and a
    /// constructor would be stored when it is full.
    fn is_filled_late(&self, ir: &Ir<'_>, entries: &[OpId]) -> bool {
        let acts = |id: u32| ir.op(OpId(id)).effect.acts() && entries.binary_search(&OpId(id)).is_err();
        entries.last().is_some_and(|last| (self.op.0 + 1..last.0).any(acts))
    }

    /// Whether the names stored to account for the size alone, and `[1] = a`,
    /// `[2] = b` for the array.
    fn sized_by_names(&self, program: &Program<'_>, ir: &Ir<'_>, stores: &[OpId], (hash, array): (usize, f64)) -> bool {
        let listed = stores.iter().fold(0.0, |listed, &store| {
            listed + f64::from(u8::from(store_key(ir, store) == StoreKey::Number(listed + 1.0)))
        });
        if listed != array {
            return false;
        }
        (hash / 2 + 1..=hash).contains(&names(program, ir, stores))
    }
}

/// How many names something is stored to.
fn names(program: &Program<'_>, ir: &Ir<'_>, stores: &[OpId]) -> usize {
    let mut names: Vec<usize> = stores.iter().filter_map(|&store| name(program, store_key(ir, store))).collect();
    names.sort_unstable();
    names.dedup();
    names.len()
}

/// Whether a value is never nil, as far as its kind tells or what makes it:
/// a library function, or `Enum.A.B`, which raises where there is none.
fn is_something(program: &Program<'_>, ir: &Ir<'_>, value: ValueId) -> bool {
    !matches!(ir.value(value).kind, Kind::Unknown | Kind::Nil)
        || ir.maker(value).is_some_and(|maker| match ir.word(maker) {
            _ if ir.op(maker).code == LOP_CALL && ir.op(maker).form == Form::Plain => ir
                .maker(ir.operands(maker)[0])
                .is_some_and(|callee| library(program, ir, callee).is_some_and(builtins::makes)),
            Word { code: LOP_GETIMPORT, aux: path, .. } if path >> 30 == 3 => {
                matches!(ir.constants.get((path >> 20 & 1023) as usize), Some(&Constant::String(root)) if program.string(root) == Some(b"Enum"))
            }
            _ => false,
        })
}

/// What Luau makes a table for that has so many entries and no items.
#[derive(Clone, Copy, Default)]
struct Sizes {
    count: usize,
    /// `[1] = a, [2] = b` go to the array part, but not beside another key in
    /// brackets.
    listed: usize,
    other: bool,
}

impl Sizes {
    fn with(self, program: &Program<'_>, key: StoreKey, array: f64) -> Self {
        let next = (self.listed + 1) as f64;
        let listed = key == StoreKey::Number(next) && next <= array;
        Self {
            count: self.count + 1,
            listed: self.listed + usize::from(listed),
            other: self.other || !listed && name(program, key).is_none(),
        }
    }

    fn hashed(self) -> usize {
        self.count - self.places()
    }

    fn places(self) -> usize {
        if self.other { 0 } else { self.listed }
    }
}

/// A key that can stand behind a dot.
fn name(program: &Program<'_>, key: StoreKey) -> Option<usize> {
    match key {
        StoreKey::Name(name) if program.string(name).is_some_and(is_name) => Some(name),
        _ => None,
    }
}

/// Where a template has a key, looked for from the last one found on.
fn place(ir: &Ir<'_>, table: OpId, name: usize, last: u8) -> Option<u8> {
    let named = |key: usize| matches!(ir.constants.get(key), Some(&Constant::String(string)) if string == name);
    let find = |count: usize, key: &dyn Fn(usize) -> usize| {
        let last = usize::from(last);
        (0..count).map(|at| (last + at) % count).find(|&at| named(key(at))).map(|at| at as u8)
    };
    match ir.constant(table)? {
        Constant::Table(keys) => find(keys.len(), &|at| keys[at]),
        Constant::TableWithConstants(pairs) => find(pairs.len(), &|at| pairs[at].0),
        _ => None,
    }
}

impl Tables {
    /// Find the literals and take their stores from the uses of the tables.
    /// `seen`: tables that closures have from the start.
    pub(super) fn find(&mut self, program: &Program<'_>, ir: &Ir<'_>, seen: &[OpId], operands: &mut Operands, plan: &mut Plan) {
        self.collect(ir, operands, plan);
        self.sort();
        // The table made first is the outer one. One whose stores are statements
        // is a variable itself, and ends what stood around it.
        let mut statement = OpId::NONE;
        for (at, table) in self.tables.iter_mut().enumerate().rev() {
            let stores = &self.sorted[self.starts[at] as usize..self.starts[at + 1] as usize];
            let direct = stores[..table.direct as usize].partition_point(|&store| store < statement);
            let value = ir.op(table.op).writes.start as usize;
            let reader = operands.of[value].reader;
            let inside = operands.of[value].uses == direct as u32 + 1
                && !operands.of[value].captured
                && matches!(ir.op(reader).code, LOP_SETTABLEKS | LOP_SETLIST)
                && ir.operands(reader)[0] != ValueId(value as u32);
            table.owned = table.entries(program, ir, stores, direct, inside) as u32;
            if seen.contains(&table.op) && table.is_filled_late(ir, &stores[..table.owned as usize]) {
                table.owned = 0;
            }
            if operands.of[value].uses > table.owned + 1 || operands.of[value].captured {
                statement = table.op;
            }
        }
        for (at, table) in self.tables.iter().enumerate() {
            let entries = &self.sorted[self.starts[at] as usize..][..table.owned as usize];
            let last = entries.last().copied().unwrap_or(table.op);
            let id = LiteralId(plan.literals.len() as u32);
            let start = plan.entries.len();
            plan.entries.extend_from_slice(entries);
            plan.literals.push(Literal { table: table.op, last, entries: Span::between(start, plan.entries.len()) });
            for &entry in entries {
                plan.acts[entry.index()] = Act::Entry(id);
            }
            plan.acts[table.op.index()] = Act::Literal(id);
            operands.fill(ir, table.op, entries.len() as u32);
        }
    }

    /// Every store into a table up to the first other use of it. Where no table
    /// waits for one there is nothing to look at.
    fn collect(&mut self, ir: &Ir<'_>, operands: &Operands, plan: &Plan) {
        self.tables.clear();
        self.stores.clear();
        self.pending.clear();
        let mut next = 0;
        while let Some(&table) = operands.tables.get(next) {
            let mut at = table.index();
            let mut open = 0u32;
            let mut statement = OpId(0);
            self.pending.clear();
            loop {
                self.look(ir, operands, plan, OpId(at as u32), &mut open, &mut statement);
                at += 1;
                if open == 0 || at == ir.ops.len() {
                    break;
                }
                // What is joined at the start of a block is made there.
                let block = ir.ops[at].block;
                if ir.block(block).ops.start as usize == at {
                    for join in ir.joins(block) {
                        let last = operands.of[join.index()].reader;
                        if last.known() {
                            self.pending.push(Pending { made: OpId(at as u32), last });
                        }
                    }
                }
            }
            next += operands.tables[next..].partition_point(|table| table.index() < at);
        }
    }

    /// One operation while `open` tables wait for stores. `statement`: the last one
    /// before it.
    fn look(
        &mut self,
        ir: &Ir<'_>,
        operands: &Operands,
        plan: &Plan,
        id: OpId,
        open: &mut u32,
        statement: &mut OpId,
    ) {
        let (op, act) = (ir.op(id), plan.acts[id.index()]);
        if act == Act::Nothing && op.effect != Effect::Control && !matches!(op.form, Form::For { .. } | Form::Step) {
            return;
        }
        let reads = ir.operands(id);
        let mut entry = false;
        for (index, &read) in reads.iter().enumerate() {
            if operands.of[read.index()].told & FRESH == 0 {
                continue;
            }
            let maker = ir.maker(read).expect("an operation makes a table");
            // Mostly the one made last.
            let found = match self.tables.last() {
                Some(table) if table.op == maker => Ok(self.tables.len() - 1),
                _ => self.tables.binary_search_by_key(&maker, |table| table.op),
            };
            let Some(found) = found.ok().filter(|&found| !self.tables[found].closed) else { continue };
            while self.pending.last().is_some_and(|value| value.last <= id) {
                self.pending.pop();
            }
            let table = &mut self.tables[found];
            let direct = *statement <= table.op && self.pending.last().is_none_or(|value| value.made <= table.op);
            let stores = matches!(op.code, LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN | LOP_SETLIST)
                && index == 0
                && operands.closes.binary_search(&id).is_err()
                && !reads[1..].contains(&read);
            if stores && table.store(ir, id, direct) {
                self.stores.push((LiteralId(found as u32), id));
                entry = true;
            } else {
                table.closed = true;
            }
            *open -= u32::from(table.closed);
        }
        if matches!(op.code, LOP_NEWTABLE | LOP_DUPTABLE) {
            let table = Table::new(ir, id);
            *open += u32::from(!table.closed);
            self.tables.push(table);
        } else if act == Act::Store || act == Act::Statement && !entry || op.form == Form::Step {
            *statement = id;
        }
        for value in op.writes.range() {
            let last = operands.of[value].reader;
            if last.known() {
                self.pending.push(Pending { made: id, last });
            }
        }
    }

    /// The stores by table.
    fn sort(&mut self) {
        self.starts.clear();
        self.starts.resize(self.tables.len() + 1, 0);
        for &(table, _) in &self.stores {
            self.starts[table.index() + 1] += 1;
        }
        for at in 1..self.starts.len() {
            self.starts[at] += self.starts[at - 1];
        }
        self.sorted.clear();
        self.sorted.resize(self.stores.len(), OpId::NONE);
        for &(table, store) in &self.stores {
            let at = &mut self.starts[table.index()];
            self.sorted[*at as usize] = store;
            *at += 1;
        }
        self.starts.rotate_right(1);
        self.starts[0] = 0;
    }
}
