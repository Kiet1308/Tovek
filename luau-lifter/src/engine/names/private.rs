//! Names for the private members of classes. The bytecode has numbers for them,
//! and only a method may still carry its own name. So each is called after what
//! the class does with it: what `getBalance` returns is `_balance`, what is
//! stored into it calls itself something, and the rest is counted.
//!
//! Luau looks for such a name in the class around the code, then in the class
//! around that one. So no two classes that stand one in the other share any.

use rustc_hash::FxHashSet;

use super::{
    Agreed, Namer, own,
    pool::{By, GENERATED, Word},
    state::Fill,
    uses::Place,
    vocabulary as w, words,
};
use crate::engine::tree::{Binary, Expr, FnId, Id, Stmt, Text, Unary};

/// What a method says of the field it reads or stores.
const TOLD: u8 = 200;
const RECORDED: u8 = 255;
/// All that is known is what kind of value it is.
const KIND: u8 = 1;

/// The names of all private members, in the order of the classes, and those of
/// them that are only counted.
pub(super) fn spell(namer: &mut Namer<'_>) -> (Vec<String>, Vec<Text>) {
    let classes = &namer.chunk.classes;
    let count = namer.chunk.private_count();
    let mut said = Said {
        best: vec![(w::NOTHING, 0); count],
        filled: vec![[Agreed::Unseen; 2]; count],
        stored: vec![Agreed::Unseen; count],
        added: vec![Agreed::Unseen; count],
        first: namer.source.strings.len(),
    };
    said.gather(namer);
    // Classes that stand one in the other have the outermost in common.
    let outermost = |mut class: usize| {
        while let Some(around) = classes[class].around {
            class = around;
        }
        class
    };
    let mut taken = FxHashSet::default();
    let mut names = vec![String::new(); count];
    let mut only_counted = Vec::new();
    // The outer ones count first: Luau writes them behind those within.
    for (index, class) in classes.iter().enumerate().rev() {
        let family = outermost(index);
        let fields = usize::from(class.private_fields);
        let all = class.private..class.private + fields + usize::from(class.private_methods);
        for (number, at) in all.enumerate() {
            let (base, counted) = match said.best[at] {
                (_, 0) if number < fields => ("_field".to_owned(), true),
                (_, 0) => ("_method".to_owned(), true),
                (name, _) => (format!("_{}", namer.pool.str(name)), false),
            };
            if counted {
                only_counted.push(Text((said.first + at) as u32));
            }
            let mut name = if counted { format!("{base}1") } else { base.clone() };
            let mut next = 2;
            while !taken.insert((family, name.clone())) {
                name = format!("{base}{next}");
                next += 1;
            }
            names[at] = name;
        }
    }
    (names, only_counted)
}

struct Said {
    /// By private member: the best name so far, and how much it says.
    best: Vec<(Word, u8)>,
    /// What each is filled with, if it is a table, and under what keys.
    filled: Vec<[Agreed<Fill>; 2]>,
    /// The variables that are stored in it.
    stored: Vec<Agreed<Fill>>,
    /// What all that is added to it makes it.
    added: Vec<Agreed<Option<Word>>>,
    /// The first of their texts.
    first: usize,
}

impl Said {
    fn offer(&mut self, namer: &mut Namer<'_>, name: Text, own: Word, rank: u8) {
        let Some(best) = name.index().checked_sub(self.first).and_then(|at| self.best.get_mut(at)) else { return };
        if rank > best.1
            && let Some(spelled) = words::camel(namer.pool.str(own).trim_start_matches('_'))
            && let spelled = namer.pool.word(&spelled)
            && !namer.pool.is(spelled, GENERATED)
        {
            *best = (spelled, rank);
        }
    }

    fn gather(&mut self, namer: &mut Namer<'_>) {
        let (tree, census) = (namer.tree, namer.census);
        for (index, made) in census.functions.iter().enumerate() {
            let Place::Entry(class, name) = made.place else { continue };
            let Expr::Class(_) = tree.expr(class) else { continue };
            let id = FnId(index as u32);
            if let Some(recorded) = tree.functions[index].name.checked_sub(1) {
                let own = namer.text(Text(recorded));
                self.offer(namer, name, own, RECORDED);
            }
            // `return self._balance` of `getBalance`.
            for &(_, values) in census.returns(id) {
                if let &[value] = tree.list(values)
                    && let Expr::Field { base, name: field } = namer.bare(value)
                    && namer.local(base) == namer.receiver(id)
                    && let name = namer.text(name)
                    && let Some(own) = namer.pool.gives(By::Method, name)
                {
                    self.offer(namer, field, own.name, TOLD);
                }
            }
        }
        for statement in &tree.stmts {
            match *statement {
                Stmt::Assign { targets, values } => {
                    for (&target, &value) in tree.list(targets).iter().zip(tree.list(values)) {
                        if let Expr::Index { base, key } = tree.expr(target) {
                            self.fill(namer, base, Some(key), value);
                        }
                        let Expr::Field { name: field, .. } = tree.expr(target) else { continue };
                        // `self._owner = owner` of `setOwner`.
                        if let Some(local) = namer.local(value)
                            && let binding = namer.binding(local)
                            && binding.home.is_parameter()
                            && let Place::Entry(_, setter) = census.functions[binding.function as usize].place
                            && let setter = namer.text(setter)
                            && let Some(own) = namer.pool.of_setter(setter)
                        {
                            self.offer(namer, field, own, TOLD);
                        }
                        if namer.local(value).is_some() {
                            if let Some(stored) = field.index().checked_sub(self.first).and_then(|at| self.stored.get_mut(at)) {
                                namer.filled_with(stored, value);
                            }
                        } else if let Some(own) = own::name(namer, value) {
                            self.offer(namer, field, own.name, own.rank.max(KIND + 1));
                        }
                        let kind = match namer.bare(value) {
                            Expr::Table { .. } => w::data,
                            Expr::True | Expr::False => w::flag,
                            Expr::Number(_) => w::value,
                            Expr::String(_) => w::text,
                            Expr::Function(_) => w::callback,
                            _ => continue,
                        };
                        self.offer(namer, field, kind, KIND);
                    }
                }
                Stmt::Compound { op: Binary::Add | Binary::Sub, target, value } => {
                    let Expr::Field { name, .. } = tree.expr(target) else { continue };
                    if tree.expr(value) == Expr::Number(1.0) {
                        self.offer(namer, name, w::count, KIND + 1);
                    }
                    if let Some(added) = name.index().checked_sub(self.first).and_then(|at| self.added.get_mut(at)) {
                        // The time of all frames is the time gone by.
                        let frames = namer.local(value).is_some_and(|value| matches!(namer.name(value).0, w::dt | w::deltaTime));
                        added.note(frames.then_some(w::elapsed));
                    }
                }
                _ => {}
            }
        }
        for &(call, _) in &census.calls {
            if namer.callee(call) == Some((w::table, w::insert))
                && let &[table, .., value] = namer.arguments(call)
            {
                self.fill(namer, table, None, value);
            }
            if let Some((w::string, _)) = namer.callee(call)
                && let Some(&text) = namer.arguments(call).first()
                && let Expr::Field { name, .. } = namer.bare(text)
            {
                self.offer(namer, name, w::text, KIND + 1);
            }
            if let Expr::Call { callee, .. } = tree.expr(call)
                && let Expr::Field { name, .. } = tree.expr(callee)
            {
                self.offer(namer, name, w::callback, KIND + 1);
            }
        }
        for at in 0..self.best.len() {
            let ([values, keys], name) = (self.filled[at], Text((self.first + at) as u32));
            let many = match values {
                Agreed::On(Fill::Connection) => Some(w::connections),
                _ => values.word().and_then(|value| namer.pool.many_by(value, keys.word().filter(|&key| key != w::text))),
            };
            if let Some(many) = many {
                self.offer(namer, name, many, 47);
            }
            // The first of a list is no `next`, and neither is the last a `prev`.
            if let Some(stored) = self.stored[at].word().filter(|name| !matches!(*name, w::next | w::prev | w::previous)) {
                self.offer(namer, name, stored, 45);
            }
            if let Some(Some(sum)) = self.added[at].on() {
                self.offer(namer, name, sum, 40);
            }
        }
    }

    /// `self._data[key] = value`, or a list that gets one more.
    fn fill(&mut self, namer: &mut Namer<'_>, table: Id, key: Option<Id>, value: Id) {
        let Expr::Field { name, .. } = namer.bare(table) else { return };
        let Some([values, keys]) = name.index().checked_sub(self.first).and_then(|at| self.filled.get_mut(at)) else { return };
        if namer.bare(value) != Expr::Nil {
            namer.filled_with(values, value);
        }
        // `list[#list + 1] = value` has no keys.
        if let Some(key) = key
            && !matches!(namer.bare(key), Expr::Binary { left, .. } if matches!(namer.bare(left), Expr::Unary { op: Unary::Length, .. }))
        {
            namer.filled_with(keys, key);
        }
    }
}
