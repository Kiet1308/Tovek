//! Names for the private members of classes. The bytecode has numbers for them,
//! and only a method may still carry its own name. So each is called after what
//! the class does with it: what `getBalance` returns is `_balance`, what is
//! stored into it calls itself something, and the rest is counted.
//!
//! Luau looks for such a name in the class around the code, then in the class
//! around that one. So no two classes that stand one in the other share any.

use rustc_hash::FxHashSet;

use super::{Input, Namer, own, uses::Place, words};
use crate::engine::tree::{Binary, Expr, FnId, Stmt, Text, Tree};

/// What a method says of the field it reads or stores.
const TOLD: u8 = 200;
const RECORDED: u8 = 255;
/// All that is known is what kind of value it is.
const KIND: u8 = 1;

/// Fills in the texts of the private members, which stand first in the tree.
pub(super) fn spell(tree: &mut Tree, input: &Input<'_>) {
    let classes = &input.chunk.classes;
    let count = classes.iter().map(|class| usize::from(class.private_fields) + usize::from(class.private_methods)).sum();
    if count == 0 {
        return;
    }
    let mut said = Said { best: vec![(String::new(), 0); count], first: input.chunk.string_table.len() };
    said.gather(&super::guessed(tree, input));
    // Classes that stand one in the other have the outermost in common.
    let outermost = |mut class: usize| {
        while let Some(around) = classes[class].around {
            class = around;
        }
        class
    };
    let mut taken = FxHashSet::default();
    // The outer ones count first: Luau writes them behind those within.
    for (index, class) in classes.iter().enumerate().rev() {
        let family = outermost(index);
        let fields = usize::from(class.private_fields);
        let all = class.private..class.private + fields + usize::from(class.private_methods);
        for (number, at) in all.enumerate() {
            let (name, rank) = std::mem::take(&mut said.best[at]);
            let (base, counted) = match rank {
                0 if number < fields => ("_field".to_owned(), true),
                0 => ("_method".to_owned(), true),
                _ => (format!("_{name}"), false),
            };
            let mut name = if counted { format!("{base}1") } else { base.clone() };
            let mut next = 2;
            while !taken.insert((family, name.clone())) {
                name = format!("{base}{next}");
                next += 1;
            }
            tree.texts[at] = name.into();
        }
    }
}

struct Said {
    /// By private member: the best name so far, and how much it says.
    best: Vec<(String, u8)>,
    /// The first of their texts.
    first: usize,
}

impl Said {
    fn offer(&mut self, name: Text, own: &str, rank: u8) {
        let Some(best) = name.index().checked_sub(self.first).and_then(|at| self.best.get_mut(at)) else { return };
        if rank > best.1
            && let Some(spelled) = words::camel(own.trim_start_matches('_'))
            && !words::generated(&spelled)
        {
            *best = (spelled, rank);
        }
    }

    fn gather(&mut self, namer: &Namer<'_>) {
        let tree = namer.tree;
        for (index, made) in namer.census.functions.iter().enumerate() {
            let Place::Entry(class, name) = made.place else { continue };
            let Expr::Class(_) = tree.expr(class) else { continue };
            let id = FnId(index as u32);
            if let Some(recorded) = tree.functions[index].name.checked_sub(1) {
                self.offer(name, namer.text(Text(recorded)), RECORDED);
            }
            // `return self._balance` of `getBalance`.
            for &(_, values) in namer.census.returns(id) {
                if let &[value] = tree.list(values)
                    && let Expr::Field { base, name: field } = namer.bare(value)
                    && namer.local(base) == namer.receiver(id)
                    && let Some(own) = words::of_callee(namer.text(name))
                {
                    self.offer(field, &own, TOLD);
                }
            }
        }
        for &(target, value) in &namer.census.stores {
            let Expr::Field { name: field, .. } = tree.expr(target) else { continue };
            // `self._owner = owner` of `setOwner`.
            if let Some(local) = namer.local(value)
                && let binding = namer.census.bindings[local.index()]
                && binding.home.is_parameter()
                && let Place::Entry(_, setter) = namer.census.functions[binding.function as usize].place
                && let Some(own) = words::of_setter(namer.text(setter))
            {
                self.offer(field, &own, TOLD);
            }
            if let Some(own) = own::name(namer, value) {
                self.offer(field, &own.name, own.rank.max(KIND + 1));
            }
            let kind = match namer.bare(value) {
                Expr::Table { .. } => "data",
                Expr::True | Expr::False => "flag",
                Expr::Number(_) => "value",
                Expr::String(_) => "text",
                Expr::Function(_) => "callback",
                _ => continue,
            };
            self.offer(field, kind, KIND);
        }
        for &(call, _) in &namer.census.calls {
            if let Expr::Call { callee, .. } = tree.expr(call)
                && let Expr::Field { name, .. } = tree.expr(callee)
            {
                self.offer(name, "callback", KIND + 1);
            }
        }
        for statement in &tree.stmts {
            if let &Stmt::Compound { op: Binary::Add | Binary::Sub, target, value } = statement
                && let Expr::Field { name, .. } = tree.expr(target)
                && tree.expr(value) == Expr::Number(1.0)
            {
                self.offer(name, "count", KIND + 1);
            }
        }
    }
}
