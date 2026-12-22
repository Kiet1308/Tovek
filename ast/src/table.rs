use crate::{
    Literal, LocalRw, RValue, RcLocal, Reduce, SideEffects, Traverse, formatter::Formatter, LValue, Statement,
};

use std::{fmt, iter};

// shortcut: bound extra allocation syntax to 4096 entries; extend with large-allocation controls.
pub(crate) const MAX_ALLOCATION_PADDING: usize = 4096;

#[derive(Clone, PartialEq, Default)]
pub struct Table(pub Vec<(Option<RValue>, RValue)>, pub crate::node_origins::Origin, pub TableShape);

impl Table {
    /// An identifier-only constructor can reproduce this exact template
    /// order. Compare key bytes as different pool slots can have equal text.
    pub fn has_named_template_slots(&self) -> bool {
        matches!(self.2, TableShape::Template { keys, .. } if (1..=32).contains(&keys) && keys as usize == self.0.len())
            && self.0.iter().enumerate().all(|(at, (key, _))| {
                matches!(key, Some(RValue::Literal(Literal::String(name))) if Formatter::<String>::is_valid_name(name))
                    && self.0[..at].iter().all(|(prior, _)| prior != key)
            })
    }

    /// Plan identifier keys before rendering. Up to 32 identifier fields
    /// compile to DUPTABLE unless one is written with brackets. NEWTABLE
    /// stores can reuse a nil node on collision, changing iteration order,
    /// so where a value may be nil one key keeps its brackets. Where none
    /// can, both forms fill a table of one size in one order and `pairs`
    /// walks them alike: the keys print plain, however the source spelled
    /// them. Each set bit requests bracket spelling at that position.
    pub(crate) fn bracketed_record_keys(&self) -> u32 {
        if !matches!(self.2, TableShape::NewTable { .. }) || self.0.is_empty()
            || self.0.len() > 32 || !self.0.iter().all(|(key, _)| {
                matches!(key, Some(RValue::Literal(Literal::String(name))) if Formatter::<String>::is_valid_name(name))
            }) {
            return 0;
        }
        if self.0.iter().enumerate().any(|(i, (key, _))| self.0[..i].iter().any(|(old, _)| old == key)) {
            return 1;
        }
        self.0[..self.0.len()-1].iter().position(|(_, value)| !crate::return_types::is_non_nil_by_name(value))
            .map_or(0, |index| 1 << index)
    }

    /// Whether the value at `position` is still to come from a store: the
    /// constructor computes it ([`TableShape::Template`]).
    pub(crate) fn waits(&self, position: usize) -> bool {
        matches!(self.2, TableShape::Template { waiting, .. } if position < 32 && waiting >> position & 1 == 1)
            && is_template_placeholder(&self.0[position].1)
    }

    /// Gives the entry at `position` the value a store computed.
    pub(crate) fn fill(&mut self, position: usize, value: RValue) {
        if let TableShape::Template { waiting, .. } = &mut self.2 && position < 32 { *waiting &= !(1 << position); }
        self.0[position].1 = value;
    }

    pub fn new(fields: Vec<(Option<RValue>, RValue)>) -> Self { Self(fields, Default::default(), Default::default()) }

    /// What names the entry under `key` among the parts of the node's origin;
    /// [`Self::item_tag`] names a list item.
    pub fn key_tag(key: &RValue) -> Option<u32> {
        fn hash(key: &RValue, seed: u32) -> Option<u32> {
            let of = |bytes: &[u8]| Some(bytes.iter().fold(seed, |hash, byte| (hash ^ u32::from(*byte)).wrapping_mul(16777619)));
            match key {
                RValue::Literal(Literal::String(bytes)) => of(bytes),
                RValue::Literal(Literal::Number(number)) => of(&number.to_bits().to_ne_bytes()),
                RValue::Local(local) => of(&local.stable_id().to_ne_bytes()),
                RValue::Global(global) => of(&global.0),
                RValue::Index(index) => hash(&index.left, hash(&index.right, seed)?),
                _ => None,
            }
        }
        Some(hash(key, 2166136261)? >> 1)
    }

    pub fn item_tag(index: usize) -> u32 {
        1 << 31 | index as u32
    }

    /// The store of the entry `tag` names was on `line`.
    pub fn note_line(&mut self, tag: Option<u32>, line: Option<u32>) {
        if let (Some(tag), Some(line), Some(first)) = (tag, line, self.1.1.first())
            && (line > first || line == first && !self.1.parts().is_empty())
        {
            self.1.add_part(tag, line);
        }
    }

    /// The items a SETLIST is about to add after `items` others.
    pub fn note_list_lines(&mut self, items: usize, list: &crate::SetList) {
        for &(index, line) in list.node_origin.parts() {
            self.note_line(Some(Self::item_tag(items + index as usize)), Some(line));
        }
    }

    /// An explicit key that addresses the originally allocated array part.
    pub fn array_index(&self, key: &RValue) -> Option<usize> {
        if let TableShape::NewTable { array, .. } = self.2
            && let RValue::Literal(Literal::Number(index)) = key
            && *index >= 1.0 && *index <= f64::from(array) && index.fract() == 0.0
        { Some(*index as usize) } else { None }
    }

    /// The keyed fields Luau sizes the hash part for: an explicit key in the
    /// allocated array part counts there, unless list items share the
    /// constructor (`{ [1] = a, [2] = b, Secret = c }` is hash 1, array 2).
    pub(crate) fn hash_keys(&self) -> usize {
        let has_list = self.0.iter().any(|(key, _)| key.is_none());
        self.0.iter().filter(|(key, _)| key.as_ref().is_some_and(|key| has_list || self.array_index(key).is_none())).count()
    }

    /// Extra keyed syntax needed to preserve the original hash allocation.
    /// None as the key means array slot 1, which already exists and is nil.
    pub(crate) fn hash_padding(&self) -> Result<(usize, Option<&RValue>), &'static str> {
        let TableShape::NewTable { hash, array } = self.2 else { return Ok((0, None)); };
        // shortcut: preserve legacy empty-table output across compiler allocation
        // prediction; upgrade when empty hash hints have an exact source encoding.
        if hash == 0 || self.0.is_empty() { return Ok((0, None)); }
        let listed = self.hash_keys();
        if listed > hash as usize {
            return Err("constructor fields exceed the original NEWTABLE hash allocation");
        }
        let padding = (hash as usize / 2 + 1).saturating_sub(listed);
        if padding == 0 { return Ok((0, None)); }
        if padding <= MAX_ALLOCATION_PADDING {
            if array > 0 { return Ok((padding, None)); }
            if let Some((Some(key), _)) = self.0.first()
                && (matches!(key, RValue::Literal(Literal::String(_) | Literal::Boolean(_)))
                    || matches!(key, RValue::Literal(Literal::Number(number)) if !number.is_nan()))
            {
                return Ok((padding, Some(key)));
            }
        }
        // shortcut: no field can carry the padding; print the legacy constructor
        // (as for empty hash hints) instead of refusing the script; `pairs` order
        // can then differ from the input. Upgrade with an exact padding spelling.
        Ok((0, None))
    }
}

/// How the bytecode built a table, which decides the order `next` and
/// `pairs` visit its keys in: the size of its hash part, and whether a store
/// of `nil` leaves a key in it. A DUPTABLE copies a template whose keys all
/// exist before any store; in a NEWTABLE of hash size `hash`, a node whose
/// value was stored `nil` can be reused by a later colliding insertion.
/// A table grown past its hash part rehashes, which moves its keys. Layout
/// is observable, so unlike source locations it participates in AST equality.
#[derive(Clone, Copy, Debug, Default)]
pub enum TableShape {
    #[default]
    Unknown,
    NewTable { hash: u32, array: u32 },
    /// `waiting`: a bit for each of the first 32 entries whose value the
    /// template leaves to a store. A copy of a helper may list a constant
    /// there, so it takes no part in equality.
    Template { keys: u32, waiting: u32 },
}

impl PartialEq for TableShape {
    fn eq(&self, other: &Self) -> bool {
        match (*self, *other) {
            (Self::Unknown, Self::Unknown) => true,
            (Self::NewTable { hash: a, array: x }, Self::NewTable { hash: b, array: y }) => a == b && x == y,
            (Self::Template { keys: a, .. }, Self::Template { keys: b, .. }) => a == b,
            _ => false,
        }
    }
}

impl Eq for TableShape {}

impl TableShape {
    /// The nodes Luau gives a hash part sized for `keys` keys.
    pub fn nodes(keys: u32) -> u32 {
        if keys == 0 { 0 } else { keys.next_power_of_two() }
    }
}

/// Whether a store adding a key may fold into `table`'s constructor without
/// changing the order `pairs` visits its keys in. A NEWTABLE must keep its
/// initial hash capacity, including zero; folding stores past it erases growth
/// and rehash steps. A DUPTABLE's hash part has
/// nodes for its template keys rounded up to a power of two; a store adding a
/// key past that rehashes the table, and a constructor printing the key would
/// be a larger template, laid out otherwise: `{a = 1, b = 2}; t.c = 3` is not
/// `{a = 1, b = 2, c = 3}` under `pairs` (fr-t1110 F2).
pub fn table_takes_another_key(table: &Table, key: &RValue) -> bool {
    let capacity = match table.2 {
        TableShape::Unknown => return true,
        TableShape::NewTable { hash, .. } => {
            if let Some(index) = table.array_index(key) {
                let slots = table.0.iter().filter(|(key, _)| key.as_ref().is_none_or(|key| table.array_index(key).is_some())).count();
                let has_list = table.0.iter().any(|(key, _)| key.is_none());
                if index == slots + 1 && !has_list { return true; }
                // A nonsequential array key stays explicit and consumes hash syntax.
                return (!has_list || index == slots + 1)
                    && table.0.iter().filter(|(key, _)| key.is_some()).count() < hash as usize;
            }
            hash
        }
        TableShape::Template { keys, .. } => {
            // A larger template pre-seeds the added key before any nil store.
            if table.0.iter().any(|(_, value)| !crate::return_types::is_proven_non_nil(value)) {
                return false;
            }
            TableShape::nodes(keys)
        }
    };
    // Mixed constructors cannot lower explicit array keys to list items:
    // doing so shifts the later list stores. Luau counts those keys as hash fields.
    u32::try_from(table.hash_keys() + 1).is_ok_and(|after| after <= capacity)
}

/// [`table_takes_another_key`] where a SETLIST of the same constructor follows:
/// the store was an entry of it, also one whose slot a list item holds or will
/// (`{ 1, [1] = 10, f() }`). Luau counts it as a hash field.
pub(crate) fn table_takes_entry_between_items(table: &Table, key: &RValue) -> bool {
    match table.2 {
        TableShape::NewTable { hash, .. } if table.0.iter().any(|(key, _)| key.is_none()) => table.hash_keys() < hash as usize,
        _ => table_takes_another_key(table, key),
    }
}

/// [`table_takes_another_key`] of a table `listed` counts the fields of, which
/// only takes a walk of them where a template's values matter.
pub fn table_takes_another_listed_key(table: &Table, listed: &ListedKeys, key: &RValue) -> bool {
    let TableShape::NewTable { hash, .. } = table.2 else { return table_takes_another_key(table, key); };
    debug_assert_eq!((listed.keyed, listed.array, listed.items), ListedKeys::counts(table));
    let has_list = listed.items != 0;
    if let Some(index) = table.array_index(key) {
        let next = index == listed.items + listed.array + 1;
        return (next && !has_list) || ((!has_list || next) && listed.keyed < hash as usize);
    }
    let hash_keys = if has_list { listed.keyed } else { listed.keyed - listed.array };
    hash_keys < hash as usize
}

/// Whether the stores that follow `object = table` were stores in the source
/// (`local M = {}; function M.f() ... end`): Luau makes a constructor of only
/// identifier keys, up to 32, a DUPTABLE, so identifiers stored after an empty
/// NEWTABLE are no constructor's. `["a b"]`, a computed key or a list may be,
/// and so may more than 32 keys, which a record of functions rarely is.
pub fn stores_record(table: &Table, object: &RcLocal, following: &[Statement]) -> bool {
    let TableShape::NewTable { hash, array: 0 } = table.2 else { return false };
    if !table.0.is_empty() {
        return false;
    }
    let (mut keys, mut functions) = (0, 0);
    // shortcut: a key past 256 statements is not seen, scan on if one matters.
    for statement in following.iter().take(256) {
        if let Statement::SetList(list) = statement && list.object_local == *object {
            return false;
        }
        if let Statement::Assign(assign) = statement
            && let ([LValue::Index(index)], [value]) = (assign.left.as_slice(), assign.right.as_slice())
            && matches!(&*index.left, RValue::Local(local) if local == object)
        {
            match &*index.right {
                RValue::Literal(Literal::String(key)) if Formatter::<String>::is_valid_name(key) => {}
                _ => return false,
            }
            keys += 1;
            functions += usize::from(matches!(value, RValue::Closure(_)));
        } else if !statement.visit_local_reads(&mut |read| read != object) {
            break;
        }
    }
    keys != 0 && (hash <= 32 && keys <= 32 || 2 * functions > keys)
}

/// Replacing an earlier NEWTABLE value must not change whether its node can
/// be reused by a later insertion. Templates already have every listed key.
pub fn table_replaces_entry(table: &Table, position: usize, value: &RValue) -> bool {
    !matches!(table.2, TableShape::NewTable { .. })
        || position + 1 == table.0.len()
        || (crate::return_types::is_proven_non_nil(&table.0[position].1)
            && crate::return_types::is_proven_non_nil(value))
}

/// A nil NEWTABLE store can still create a key/node; dropping it before later
/// insertions changes collision chains even though it contributes no live value.
pub fn table_moves_entry_to_end(table: &Table, position: usize) -> bool {
    match table.2 {
        TableShape::Unknown => true,
        TableShape::NewTable { .. } => position + 1 == table.0.len(),
        TableShape::Template { .. } => false,
    }
}

/// After field unification, the site's values also prove the helper's values.
/// A NEWTABLE can match a template only if allocation and collision placement
/// agree; matching keys and values alone is insufficient.
pub fn compatible_table_layouts(pattern: &Table, site: &Table) -> bool {
    match (pattern.2, site.2) {
        (TableShape::Unknown, TableShape::Unknown) => true,
        (TableShape::NewTable { hash: a, array: x }, TableShape::NewTable { hash: b, array: y }) => a == b && x == y,
        (TableShape::Template { keys: a, .. }, TableShape::Template { keys: b, .. }) => {
            TableShape::nodes(a) == TableShape::nodes(b)
        }
        (TableShape::NewTable { hash, array: 0 }, TableShape::Template { keys, .. })
        | (TableShape::Template { keys, .. }, TableShape::NewTable { hash, array: 0 }) => {
            hash == TableShape::nodes(keys)
                && site.0.iter().all(|(key, _)| matches!(key, Some(RValue::Literal(Literal::String(_)))))
                && site.0.iter().take(site.0.len().saturating_sub(1))
                    .all(|(_, value)| crate::return_types::is_proven_non_nil(value))
        }
        _ => false,
    }
}

impl fmt::Debug for Table {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.debug_tuple("Table").field(&self.0).finish() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listed_counts_answer_as_a_walk_of_the_table_does() {
        let keys: [RValue; 6] = [
            Literal::Number(1.0).into(), Literal::Number(2.0).into(), Literal::Number(9.0).into(),
            Literal::String(b"a".to_vec()).into(), Literal::Nil.into(), RcLocal::default().into(),
        ];
        for shape in [TableShape::Unknown, TableShape::Template { keys: 2, waiting: 0 }, TableShape::NewTable { hash: 0, array: 2 },
            TableShape::NewTable { hash: 1, array: 0 }, TableShape::NewTable { hash: 3, array: 3 }]
        {
            for items in 0..3 {
                let mut table = Table(vec![(None, Literal::Nil.into()); items], Default::default(), shape);
                let mut listed = ListedKeys::new(&table);
                for key in &keys {
                    for next in &keys {
                        assert_eq!(table_takes_another_listed_key(&table, &listed, next), table_takes_another_key(&table, next));
                    }
                    listed.add(&table, key);
                    table.0.push((Some(key.clone()), Literal::Boolean(true).into()));
                }
            }
        }
    }

    #[test]
    fn identifiers_stored_after_an_empty_table_are_stores() {
        let object = RcLocal::default();
        let store = |key: RValue, value: RValue| -> Statement {
            crate::Assign::new(vec![crate::Index::new(object.clone().into(), key).into()], vec![value]).into()
        };
        let string = |key: &str| -> RValue { Literal::String(key.as_bytes().to_vec()).into() };
        let number = || -> RValue { Literal::Number(1.0).into() };
        let function = || -> RValue {
            crate::Closure { node_origin: Default::default(), function: Default::default(), upvalues: Vec::new() }.into()
        };
        let empty = |hash| Table(Vec::new(), Default::default(), TableShape::NewTable { hash, array: 0 });
        let stores = |hash, statements: &[Statement]| stores_record(&empty(hash), &object, statements);
        let temporary: Statement = crate::Assign::new(vec![RcLocal::default().into()], vec![number()]).into();
        assert!(stores(1, &[store(string("a"), number())]));
        assert!(!stores(1, &[]));
        assert!(!stores(2, &[store(string("a"), number()), temporary, store(string("111"), number())]));
        assert!(!stores(1, &[store(number(), number())]));
        assert!(!stores(64, &[store(string("a"), number())]));
        assert!(stores(64, &[store(string("a"), function())]));
        assert!(!stores_record(&Table::default(), &object, &[store(string("a"), number())]));
    }

    fn table(shape: TableShape, values: Vec<RValue>) -> Table {
        Table(values.into_iter().enumerate().map(|(index, value)| {
            (Some(Literal::String(vec![b'a' + index as u8]).into()), value)
        }).collect(), Default::default(), shape)
    }

    fn number() -> RValue { Literal::Number(1.0).into() }

    #[test]
    fn array_slots_are_separate_from_hash_capacity() {
        let mut t = table(TableShape::NewTable { hash: 2, array: 3 }, vec![number()]);
        assert!(table_takes_another_key(&t, &number()));
        assert!(table_takes_another_key(&t, &Literal::Number(2.0).into()));
        let full = table(TableShape::NewTable { hash: 1, array: 3 }, vec![number()]);
        assert!(!table_takes_another_key(&full, &Literal::Number(2.0).into()));
        assert!(table_takes_another_key(&t, &RcLocal::default().into()));
        t.0.push((Some(number()), Literal::Nil.into()));
        assert!(table_takes_another_key(&t, &Literal::Number(2.0).into()));
        assert!(table_takes_another_key(&t, &Literal::String(b"b".to_vec()).into()));
        let mut other = t.clone();
        other.2 = TableShape::NewTable { hash: 2, array: 4 };
        assert!(!compatible_table_layouts(&t, &other));
    }

    #[test]
    fn explicit_array_keys_without_list_items_leave_the_hash_part_to_the_others() {
        // `SellRewards = { [1] = ..., [5] = ..., Secret = ... }`: NEWTABLE hash 1, array 5.
        let mut fields: Vec<(Option<RValue>, RValue)> = (1..=5).map(|index| (Some(Literal::Number(f64::from(index)).into()), number())).collect();
        fields.push((Some(Literal::String(b"Secret".to_vec()).into()), number()));
        let t = Table(fields, Default::default(), TableShape::NewTable { hash: 1, array: 5 });
        assert_eq!(t.hash_keys(), 1);
        assert_eq!(t.hash_padding(), Ok((0, None)));
        assert!(t.to_string().contains("[5] = 1"));
    }

    #[test]
    fn mixed_list_fields_keep_explicit_array_keys_in_the_hash_census() {
        let mut t = Table(vec![
            (Some(number()), number()),
            (Some(Literal::Boolean(true).into()), number()),
            (None, number()),
        ], Default::default(), TableShape::NewTable { hash: 2, array: 1 });
        assert!(!table_takes_another_key(&t, &Literal::String(b"extra".to_vec()).into()));
        t.0.pop();
        assert!(table_takes_another_key(&t, &Literal::String(b"extra".to_vec()).into()));

        let mut t = Table(vec![(None, number()), (Some(Literal::Boolean(true).into()), number())],
            Default::default(), TableShape::NewTable { hash: 1, array: 3 });
        assert!(!table_takes_another_key(&t, &Literal::Number(2.0).into()));
        assert!(!table_takes_another_key(&t, &number()));
        t.2 = TableShape::NewTable { hash: 2, array: 3 };
        assert!(table_takes_another_key(&t, &Literal::Number(2.0).into()));
        assert!(!table_takes_another_key(&t, &Literal::Number(3.0).into()));
    }

    #[test]
    fn empty_hash_hint_keeps_the_selected_compatibility_policy() {
        let t = table(TableShape::NewTable { hash: 8, array: 0 }, vec![]);
        assert_eq!(t.hash_padding().unwrap().0, 0);
        assert_eq!(t.to_string(), "{}");
    }

    #[test]
    fn append_preserves_capacity_and_template_nil_nodes() {
        assert!(!table_takes_another_key(&table(TableShape::NewTable { hash: 0, array: 0 }, vec![]), &Literal::String(b"next".to_vec()).into()));
        assert!(table_takes_another_key(&table(TableShape::NewTable { hash: 2, array: 0 }, vec![number()]), &Literal::String(b"next".to_vec()).into()));
        assert!(!table_takes_another_key(&table(TableShape::NewTable { hash: 2, array: 0 }, vec![number(), number()]), &Literal::String(b"next".to_vec()).into()));
        assert!(table_takes_another_key(&table(TableShape::Template { keys: 3, waiting: 0 }, vec![number(), number(), number()]), &Literal::String(b"next".to_vec()).into()));
        assert!(!table_takes_another_key(&table(TableShape::Template { keys: 3, waiting: 0 }, vec![number(), number(), RcLocal::default().into()]), &Literal::String(b"next".to_vec()).into()));
    }

    #[test]
    fn replacement_and_movement_do_not_change_nil_collision_history() {
        let mut t = table(TableShape::NewTable { hash: 2, array: 0 }, vec![Literal::Nil.into(), number()]);
        assert!(!table_replaces_entry(&t, 0, &number()));
        assert!(!table_moves_entry_to_end(&t, 0));
        assert!(table_replaces_entry(&t, 1, &Literal::Nil.into()));
        t.0[0].1 = number();
        assert!(table_replaces_entry(&t, 0, &number()));
        assert!(!table_replaces_entry(&t, 0, &Literal::Nil.into()));
        t.2 = TableShape::Template { keys: 2, waiting: 0 };
        assert!(table_replaces_entry(&t, 0, &Literal::Nil.into()));
        assert!(!table_moves_entry_to_end(&t, 1));
    }

    #[test]
    fn equality_and_helper_matching_keep_allocation_semantics() {
        let a = table(TableShape::NewTable { hash: 2, array: 0 }, vec![number(), Literal::Nil.into()]);
        let mut b = a.clone();
        b.2 = TableShape::Template { keys: 2, waiting: 0 };
        assert_ne!(a, b);
        assert!(compatible_table_layouts(&a, &b));
        b.0[0].1 = RcLocal::default().into();
        assert!(!compatible_table_layouts(&a, &b));
        b.2 = TableShape::NewTable { hash: 4, array: 0 };
        assert!(!compatible_table_layouts(&a, &b));
    }
}

/// A DUPTABLE template field. The VM loader creates every template key with the
/// value `0` before any store runs (older lifts modelled it as `nil`), so the
/// entry evaluates nothing and a store that follows may take its slot.
pub fn is_template_placeholder(value: &RValue) -> bool {
    matches!(value, RValue::Literal(Literal::Nil | Literal::Number(0.0)))
}

/// Whether a store to `key` may fold into the constructor entry `listed =
/// value` for its slot, keeping the listed key. Keys naming one slot by
/// value can still differ under `pairs` (`[0]`, `[-0]`): a slot holding a
/// value keeps the key it was created with, but a `nil` slot may be taken
/// over by a later insertion or dropped by a rehash, and the store then
/// creates the key it spells. Which one happens depends on the hash layout.
pub fn keeps_listed_key(listed: Option<&RValue>, value: &RValue, key: &RValue) -> bool {
    matches!((listed, key), (Some(RValue::Literal(listed)), RValue::Literal(key)) if listed == key)
        || !matches!(value, RValue::Literal(Literal::Nil))
}

/// A constructor entry whose value evaluates nothing: a template placeholder or
/// a constant the template carries. A later store may take its slot, and a
/// value may be moved ahead of it, without reordering any evaluation.
pub fn is_inert_entry_value(value: &RValue) -> bool {
    matches!(value, RValue::Literal(_))
}

/// Literal keys a constructor already lists. A later store to one of them
/// mutates a finished table; folding it would print the key twice, which is
/// never how a table is written. Hashes keep the check O(1) on long field runs,
/// and a hit is confirmed against the entries.
#[derive(Default)]
pub struct ListedKeys {
    hashes: rustc_hash::FxHashSet<u64>,
    /// The fields with a key, those of them in the allocated array part
    /// ([`Table::array_index`]), and the list items.
    keyed: usize,
    array: usize,
    items: usize,
}

impl ListedKeys {
    pub fn new(table: &Table) -> Self {
        let (keyed, array, items) = Self::counts(table);
        let hashes = table.0.iter().filter_map(|(key, _)| key.as_ref().and_then(literal_key_hash)).collect();
        Self { hashes, keyed, array, items }
    }

    fn counts(table: &Table) -> (usize, usize, usize) {
        let keyed = table.0.iter().filter(|(key, _)| key.is_some()).count();
        let array = table.0.iter().filter(|(key, _)| key.as_ref().is_some_and(|key| table.array_index(key).is_some())).count();
        (keyed, array, table.0.len() - keyed)
    }

    /// Whether no field has the literal key `key` (one that is not a string
    /// or number may be listed).
    pub fn excludes(&self, key: &RValue) -> bool {
        literal_key_hash(key).is_some_and(|hash| !self.hashes.contains(&hash))
    }

    pub fn lists(&self, table: &Table, key: &RValue) -> bool {
        literal_key_hash(key).is_some_and(|hash| {
            self.hashes.contains(&hash)
                && table.0.iter().any(|(listed, _)| listed.as_ref().is_some_and(|listed| crate::same_table_key(listed, key)))
        })
    }

    /// A field with key `key` was appended to `table`.
    pub fn add(&mut self, table: &Table, key: &RValue) {
        self.keyed += 1;
        self.array += usize::from(table.array_index(key).is_some());
        if let Some(hash) = literal_key_hash(key) {
            self.hashes.insert(hash);
        }
    }
}

fn literal_key_hash(key: &RValue) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let mut hasher = rustc_hash::FxHasher::default();
    match key {
        RValue::Literal(Literal::String(bytes)) => (0u8, bytes).hash(&mut hasher),
        // `t[0]` and `t[-0]` are the same slot.
        RValue::Literal(Literal::Number(number)) => {
            (1u8, if *number == 0.0 { 0 } else { number.to_bits() }).hash(&mut hasher)
        }
        _ => return None,
    }
    Some(hasher.finish())
}

impl Reduce for Table {
    fn reduce(self) -> RValue {
        self.into()
    }

    fn reduce_condition(self) -> RValue {
        let table: RValue = self.into();
        if crate::is_total_pure(&table) {
            Literal::Boolean(true).into()
        } else {
            // TODO: remove all members w/o side effects
            table
        }
    }
}

/*impl Infer for Table {
    fn infer<'a: 'b, 'b>(&'a mut self, system: &mut TypeSystem<'b>) -> Type {
        let elements: BTreeSet<_> = self
            .0
            .iter_mut()
            .map(|(f, v)| (f.clone(), v.infer(system)))
            .collect();
        let elements: BTreeSet<_> = elements
            .iter()
            .filter(|(f, t)| {
                f.is_some() || !elements.iter().any(|(_, x)| t != x && t.is_subtype_of(x))
            })
            .cloned()
            .collect();
        let (elements, fields): (BTreeSet<_>, BTreeMap<_, _>) =
            elements.into_iter().partition_map(|(f, t)| match f {
                None => Either::Left(t),
                Some(f) => Either::Right((f, t)),
            });

        Type::Table {
            indexer: Box::new((
                Type::Any,
                if elements.len() > 1 {
                    Type::Union(elements)
                } else {
                    elements.into_iter().next().unwrap_or(Type::Any)
                },
            )),
            fields,
        }
    }
}*/

impl LocalRw for Table {
    fn visit_local_reads<'a, F: FnMut(&'a RcLocal) -> bool + ?Sized>(&'a self, visit: &mut F) -> bool {
        self.0.iter().all(|(key, value)| {
            key.as_ref().is_none_or(|key| key.visit_local_reads(visit))
                && value.visit_local_reads(visit)
        })
    }

    fn values_read(&self) -> Vec<&RcLocal> {
        crate::local::collect_reads(self)
    }

    fn visit_local_reads_mut<'a, F: FnMut(&'a mut RcLocal) -> bool + ?Sized>(&'a mut self, visit: &mut F) -> bool {
        self.0.iter_mut().all(|(key, value)| {
            key.as_mut().is_none_or(|key| key.visit_local_reads_mut(visit))
                && value.visit_local_reads_mut(visit)
        })
    }

    fn values_read_mut(&mut self) -> Vec<&mut RcLocal> {
        crate::local::collect_reads_mut(self)
    }
}

impl Traverse for Table {
    fn visit_rvalues<'a, F: FnMut(&'a crate::RValue) -> bool + ?Sized>(&'a self, visit: &mut F) -> bool {
        self.0.iter().all(|(key, value)| {
            key.as_ref().is_none_or(|key| visit(key)) && visit(value)
        })
    }

    fn visit_rvalues_mut<'a, F: FnMut(&'a mut crate::RValue) -> bool + ?Sized>(&'a mut self, visit: &mut F) -> bool {
        self.0.iter_mut().all(|(key, value)| {
            key.as_mut().is_none_or(|key| visit(key)) && visit(value)
        })
    }

    fn rvalues_mut(&mut self) -> Vec<&mut RValue> {
        self.0
            .iter_mut()
            .flat_map(|(k, v)| k.iter_mut().chain(iter::once(v)))
            .collect()
    }

    fn rvalues(&self) -> Vec<&RValue> {
        self.0
            .iter()
            .flat_map(|(k, v)| k.iter().chain(iter::once(v)))
            .collect()
    }
}

impl SideEffects for Table {
    fn has_side_effects(&self) -> bool {
        self.0
            .iter()
            .flat_map(|(k, v)| k.iter().chain(iter::once(v)))
            .any(|r| r.has_side_effects())
    }
}

/*impl fmt::Display for Table {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(
            f,
            "{{{}}}",
            self.0
                .iter()
                .map(|(key, value)| match key {
                    Some(key) => format!("{} = {}", key, value),
                    None => value.to_string(),
                })
                .join(", ")
        )
    }
}*/

impl fmt::Display for Table {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        Formatter {
            indentation_level: 0,
            indentation_mode: Default::default(),
            output: f,
            colon_method_calls: Default::default(),
            position_query: None,
            closure_observer: None,
            emission_map: None,
            layout_budget: None,
            compact_annotations: false,
            output_plan: Default::default(),
            next_line: None,
        }
        .format_table(self)
    }
}
