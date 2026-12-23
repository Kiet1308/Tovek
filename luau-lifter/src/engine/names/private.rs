//! Names for the private members of classes. The bytecode has numbers for them,
//! and only a method may still carry its own name. So each is called after what
//! the class does with it: what `getBalance` returns is `_balance`, what is
//! stored into it calls itself something, and the rest is counted.
//!
//! Luau looks for such a name in the class around the code, then in the class
//! around that one. So no two classes that stand one in the other share any.

use rustc_hash::FxHashSet;

use super::{
    Namer, own,
    pool::{GENERATED, Word},
    uses::Place,
    vocabulary as w, words,
};
use crate::engine::tree::{Binary, Expr, FnId, Stmt, Text};

/// What a method says of the field it reads or stores.
const TOLD: u8 = 200;
const RECORDED: u8 = 255;
/// All that is known is what kind of value it is.
const KIND: u8 = 1;

/// The names of all private members, in the order of the classes.
pub(super) fn spell(namer: &mut Namer<'_>) -> Vec<String> {
    let classes = &namer.chunk.classes;
    let count = namer.chunk.private_count();
    let mut said = Said { best: vec![(w::NOTHING, 0); count], first: namer.source.strings.len() };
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
            let mut name = if counted { format!("{base}1") } else { base.clone() };
            let mut next = 2;
            while !taken.insert((family, name.clone())) {
                name = format!("{base}{next}");
                next += 1;
            }
            names[at] = name;
        }
    }
    names
}

struct Said {
    /// By private member: the best name so far, and how much it says.
    best: Vec<(Word, u8)>,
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
                    && let Some(own) = namer.pool.draft(|pool, own| pool.of_callee(pool.str(name), own))
                {
                    self.offer(namer, field, own, TOLD);
                }
            }
        }
        for statement in &tree.stmts {
            match *statement {
                Stmt::Assign { targets, values } => {
                    for (&target, &value) in tree.list(targets).iter().zip(tree.list(values)) {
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
                        if let Some(own) = own::name(namer, value) {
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
                    if let Expr::Field { name, .. } = tree.expr(target)
                        && tree.expr(value) == Expr::Number(1.0)
                    {
                        self.offer(namer, name, w::count, KIND + 1);
                    }
                }
                _ => {}
            }
        }
        for &(call, _) in &census.calls {
            if let Expr::Call { callee, .. } = tree.expr(call)
                && let Expr::Field { name, .. } = tree.expr(callee)
            {
                self.offer(namer, name, w::callback, KIND + 1);
            }
        }
    }
}
