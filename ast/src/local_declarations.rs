use by_address::ByAddress;
use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use triomphe::Arc;

use crate::{Assign, Block, LValue, LocalRw, RcLocal, Statement, dense::{LocalIndex, LocalVec}};

/// `local v` with `v = {}` right below it is `local v = {}`, unless the value
/// speaks of `v` (a function that calls itself).
pub fn join_first_values(body: &mut Block) {
    crate::functions::each(body, |body, _| join_in(body));
}

fn join_in(block: &mut Block) {
    for statement in &mut block.0 {
        crate::functions::child_blocks(statement, &mut |child| join_in(child));
    }
    let mut index = 1;
    while index < block.0.len() {
        let declared = match &block.0[index - 1] {
            Statement::Assign(Assign { left, right, prefix: true, parallel: false, .. })
                if right.is_empty() || matches!(right[..], [crate::RValue::Literal(crate::Literal::Nil)]) => match &left[..] {
                [LValue::Local(local)] => Some(local.clone()),
                _ => None,
            },
            _ => None,
        };
        if let Some(local) = declared
            && let Statement::Assign(assign) = &mut block.0[index]
            && !assign.prefix && !assign.parallel && !assign.compound && assign.right.len() == 1
            && matches!(&assign.left[..], [LValue::Local(target)] if *target == local)
            && !assign.any_local_read(&mut |read| *read == local)
        {
            assign.prefix = true;
            block.0.remove(index - 1);
        } else {
            index += 1;
        }
    }
}

/// A block, or the two arms of an `if` together, with the statement of its
/// parent holding it.
struct Scope {
    block: Option<Arc<Mutex<Block>>>,
    parent: usize,
    statement: usize,
    depth: usize,
}

/// The innermost scope of every use of a local met so far, and its first
/// statement there using the local.
struct Usage {
    local: RcLocal,
    scope: usize,
    statement: usize,
}

/// Declares each local in the innermost block of all its uses, before the
/// first statement there using it.
pub struct LocalDeclarer {
    scopes: Vec<Scope>,
    /// The scopes being visited, outermost first.
    path: Vec<usize>,
    /// By first use.
    usages: Vec<Usage>,
    /// Each local's place in `usages`, the first being 1; `IGNORED` for one
    /// this pass does not declare here.
    places: LocalVec<usize>,
    index: LocalIndex,
}

const IGNORED: usize = usize::MAX;

impl Default for LocalDeclarer {
    /// Of locals with any ids.
    fn default() -> Self {
        Self::new(1 << 63)
    }
}

impl LocalDeclarer {
    /// Of a function's locals, minted from the id `minted` on.
    pub fn new(minted: u64) -> Self {
        Self {
            scopes: Vec::new(), path: Vec::new(), usages: Vec::new(), places: LocalVec::default(),
            index: LocalIndex::new(0..0, minted),
        }
    }

    fn place(&mut self, local: &RcLocal) -> &mut usize {
        self.places.get_mut(self.index.slot(local))
    }

    fn record_usage(&mut self, statement: usize, local: &RcLocal) {
        match *self.place(local) {
            IGNORED => {}
            0 => {
                let scope = *self.path.last().unwrap();
                self.usages.push(Usage { local: local.clone(), scope, statement });
                *self.place(local) = self.usages.len();
            }
            place => {
                // Scopes are visited in order, so the first statement using
                // the local stays the first at every scope it moves out to.
                let usage = &mut self.usages[place - 1];
                while self.path.get(self.scopes[usage.scope].depth) != Some(&usage.scope) {
                    let scope = &self.scopes[usage.scope];
                    (usage.scope, usage.statement) = (scope.parent, scope.statement);
                }
            }
        }
    }

    fn enter(&mut self, block: Option<Arc<Mutex<Block>>>, statement: usize) {
        let parent = self.path.last().copied().unwrap_or(0);
        self.path.push(self.scopes.len());
        self.scopes.push(Scope { block, parent, statement, depth: self.path.len() - 1 });
    }

    fn visit(&mut self, block: &Arc<Mutex<Block>>, statement: usize) {
        self.enter(Some(block.clone()), statement);
        for (index, statement) in block.lock().iter().enumerate() {
            statement.visit_local_reads(&mut |local| {
                self.record_usage(index, local);
                true
            });
            // Loop binders are declared by the source loop header. They are not
            // assignments in the parent scope and must not be predeclared there.
            if !matches!(statement, Statement::GenericFor(_) | Statement::NumericFor(_)) {
                statement.visit_local_writes(&mut |local| {
                    self.record_usage(index, local);
                    true
                });
            }
            match statement {
                Statement::If(r#if) => {
                    self.enter(None, index);
                    self.visit(&r#if.then_block, index);
                    self.visit(&r#if.else_block, index);
                    self.path.pop();
                }
                Statement::While(r#while) => self.visit(&r#while.block, index),
                Statement::Repeat(repeat) => self.visit(&repeat.block, index),
                Statement::NumericFor(numeric_for) => {
                    self.visit_loop(std::slice::from_ref(&numeric_for.counter), &numeric_for.block, index)
                }
                Statement::GenericFor(generic_for) => self.visit_loop(&generic_for.res_locals, &generic_for.block, index),
                _ => {}
            }
        }
        self.path.pop();
    }

    fn visit_loop(&mut self, binders: &[RcLocal], block: &Arc<Mutex<Block>>, statement: usize) {
        let outer = binders.iter().map(|local| std::mem::replace(self.place(local), IGNORED)).collect::<Vec<_>>();
        self.visit(block, statement);
        for (local, outer) in binders.iter().zip(outer).rev() {
            *self.place(local) = outer;
        }
    }

    pub fn declare_locals<'a>(
        mut self,
        root_block: Arc<Mutex<Block>>,
        locals_to_ignore: impl IntoIterator<Item = &'a RcLocal>,
    ) {
        locals_to_ignore.into_iter().for_each(|local| *self.place(local) = IGNORED);
        self.visit(&root_block, 0);
        let mut declarations = FxHashMap::<_, Vec<_>>::default();
        for Usage { local, mut scope, mut statement } in self.usages {
            while self.scopes[scope].block.is_none() {
                (scope, statement) = (self.scopes[scope].parent, self.scopes[scope].statement);
            }
            let block = self.scopes[scope].block.as_ref().unwrap();
            declarations.entry(ByAddress(block.clone())).or_default().push((statement, local));
        }
        for (ByAddress(block), mut declarations) in declarations {
            declarations.sort_by_key(|&(statement, _)| statement);
            apply_declarations(&mut block.lock(), declarations);
        }
    }
}

/// Prefix decisions still run in descending original-statement order. Delay
/// physical insertions until those decisions finish so each old statement is
/// shifted at most once, even when many separate declarations are needed.
fn apply_declarations(block: &mut Block, mut declarations: Vec<(usize, RcLocal)>) {
    let mut first = None;
    let mut rest = Vec::new();
    while let Some(&(index, _)) = declarations.last() {
        let start = declarations.partition_point(|&(other, _)| other < index);
        let locals = &declarations[start..];
        let mut declared: &[LValue] = &[];
        if let Statement::Assign(assign) = &mut block[index]
            && assign.left.iter().all(|left| left.as_local().is_some_and(|left| locals.iter().any(|(_, local)| local == left)))
        {
            // A declaration's initializer cannot read the local it declares.
            let reads_declared_local = assign.right.iter().any(|value| {
                value.any_local_read(&mut |read| assign.left.iter().any(|left| left.as_local() == Some(read)))
            });
            if !reads_declared_local {
                assign.prefix = true;
                declared = &assign.left;
            }
        }
        let left = declarations.drain(start..)
            .map(|(_, local)| LValue::Local(local))
            .filter(|local| !declared.contains(local))
            .collect::<Vec<_>>();
        if !left.is_empty() {
            let mut declaration = Assign::new(left, vec![]);
            declaration.prefix = true;
            let pending = (index, declaration.into());
            if first.is_none() { first = Some(pending); }
            else { rest.push(pending); }
        }
    }
    if let Some(first) = first {
        crate::telemetry::count("local_declaration_insertions", 1 + rest.len() as u64);
        let shifted = insert_declarations(block, first, rest);
        crate::telemetry::count("local_declaration_shifted_statements", shifted as u64);
    }
}

fn insert_declarations(
    block: &mut Block,
    first: (usize, Statement),
    rest: Vec<(usize, Statement)>,
) -> usize {
    if rest.is_empty() {
        let shifted = block.len() - first.0;
        block.insert(first.0, first.1);
        return shifted;
    }
    let mut read = block.len();
    let old_len = read;
    let mut write = read + 1 + rest.len();
    block.resize_with(write, || Statement::Empty(crate::Empty {}));
    // The unused suffix consists of empty slots. Swaps move those holes back
    // toward the next insertion while moving actual statements only forward.
    for (index, statement) in std::iter::once(first).chain(rest) {
        debug_assert!(index < read);
        while read > index {
            read -= 1;
            write -= 1;
            block.swap(read, write);
        }
        write -= 1;
        block[write] = statement;
    }
    debug_assert_eq!(read, write);
    old_len - read
}

#[cfg(test)]
mod tests {
    // Keep the original insertion implementation independent of the batched
    // mover, including prefixing, duplicate destinations and self reads.
    fn legacy_apply_declarations(
        block: &mut crate::Block,
        declarations: std::collections::BTreeMap<usize, crate::FxIndexSet<crate::RcLocal>>,
    ) {
        use crate::LocalRw;
        for (index, mut locals) in declarations.into_iter().rev() {
            if let crate::Statement::Assign(assign) = &mut block[index]
                && assign.left.iter().all(|l| l.as_local().is_some_and(|l| locals.contains(l)))
            {
                let left: Vec<_> = assign.left.iter().map(|l| l.as_local().unwrap()).collect();
                let self_read = assign.right.iter().flat_map(|v| v.values_read()).any(|r| left.contains(&r));
                if !self_read {
                    locals.retain(|l| !left.contains(&l));
                    assign.prefix = true;
                }
            }
            if !locals.is_empty() {
                let mut declaration = crate::Assign::new(locals.into_iter().map(Into::into).collect(), vec![]);
                declaration.prefix = true;
                block.insert(index, declaration.into());
            }
        }
    }

    #[test]
    fn a_bare_declaration_takes_the_value_below_it() {
        let number = |value: f64| crate::RValue::from(crate::Literal::Number(value));
        for (reads_itself, expected) in [(false, "local v = { 1 }\nprint(v)"), (true, "local v\nv = { v }\nprint(v)")] {
            let local = RcLocal::new(crate::Local::new(Some("v".into())));
            let mut declaration = Assign::new(vec![local.clone().into()], vec![]);
            declaration.prefix = true;
            let item = if reads_itself { local.clone().into() } else { number(1.0) };
            let mut body = Block(vec![
                declaration.into(),
                Assign::new(vec![local.clone().into()], vec![crate::Table::new(vec![(None, item)]).into()]).into(),
                crate::Call::new(crate::Global::from("print").into(), vec![local.into()]).into(),
            ]);
            super::join_first_values(&mut body);
            assert_eq!(body.to_string(), expected);
        }
    }

    #[test]
    fn batched_declarations_match_original_order_prefixes_and_origins() {
        use crate::{Index, Return};
        use crate::node_origins::{self, Input, Origin};
        for seed in 1..=256u64 {
            let mut state = seed;
            let mut random = || { state ^= state << 13; state ^= state >> 7; state ^= state << 17; state };
            let locals: Vec<_> = (0..6).map(|i| local(&format!("v{i}"))).collect();
            let mut statements = Vec::new();
            let mut declarations = std::collections::BTreeMap::new();
            for position in 0..32 {
                let a = &locals[random() as usize % locals.len()];
                let b = &locals[random() as usize % locals.len()];
                let mut statement: Statement = match random() % 8 {
                    0 => assign_local(a, number(position as f64)),
                    1 => assign_local(a, RValue::Local(a.clone())),
                    2 => Assign::new(vec![a.clone().into(), b.clone().into()], vec![number(1.0)]).into(),
                    3 => Assign::new(vec![a.clone().into(), a.clone().into()], vec![b.clone().into()]).into(),
                    4 => Assign::new(vec![Index::new(a.clone().into(), b.clone().into()).into()], vec![number(2.0)]).into(),
                    5 => Return::new(vec![a.clone().into()]).into(),
                    6 => Assign::new(vec![], vec![number(3.0)]).into(),
                    _ => Assign::new(vec![Global::from("global").into()], vec![a.clone().into()]).into(),
                };
                if let Some(origin) = node_origins::statement_mut(&mut statement) {
                    *origin = Origin::input(Input { function: "decl".into(), block: 0, statement: position, value: None });
                }
                statements.push(statement);
                if random() % 3 != 0 {
                    let set: crate::FxIndexSet<_> = locals.iter().filter(|_| random() % 2 == 0).cloned().collect();
                    if !set.is_empty() { declarations.insert(position, set); }
                }
            }
            let original = Block(statements);
            let mut expected = original.clone();
            let mut actual = original.clone();
            legacy_apply_declarations(&mut expected, declarations.clone());
            super::apply_declarations(&mut actual, declarations.into_iter()
                .flat_map(|(index, set)| set.into_iter().map(move |local| (index, local))).collect());
            assert_eq!(actual, expected, "seed {seed}");
            for (actual, expected) in actual.iter().zip(expected.iter()) {
                let tags = |statement: &Statement| node_origins::statement(statement).and_then(|o| o.0.as_ref()).map(|d|
                    (d.inputs.clone(), d.cloned, d.inlined, d.incomplete, d.synthesized));
                assert_eq!(tags(actual), tags(expected), "origin seed {seed}");
            }
        }
    }

    #[test]
    fn declaration_insertion_moves_each_old_statement_at_most_once() {
        for size in [64, 256, 1024] {
            let original: Vec<_> = (0..size).map(|i| crate::Return::new(vec![number(i as f64)]).into()).collect();
            let mut actual = Block(original.clone());
            let inserted = || Statement::Empty(crate::Empty {});
            let first = (size - 1, inserted());
            let rest = (0..size - 1).rev().map(|i| (i, inserted())).collect();
            let shifted = super::insert_declarations(&mut actual, first, rest);
            assert_eq!(shifted, size);
            assert_eq!(actual.len(), size * 2);
            for index in 0..size {
                assert!(matches!(actual[index * 2], Statement::Empty(_)));
                assert_eq!(actual[index * 2 + 1], original[index]);
            }
            assert_eq!((0..size).map(|index| size - index).sum::<usize>(), size * (size + 1) / 2);
        }
    }

    /// Random nested blocks of calls reading locals: a local's declaration
    /// opens the statement its uses' paths first differ at.
    #[test]
    fn declarations_sit_in_the_innermost_block_of_all_uses() {
        // Each use's way down: the statement index in every block passed,
        // and which child block of it comes next.
        type Path = Vec<(usize, usize)>;
        fn fill(random: &mut impl FnMut() -> usize, locals: &[RcLocal], depth: usize, path: &Path, uses: &mut Vec<Vec<Path>>) -> Block {
            Block((0..1 + random() % 4).map(|index| {
                let mut child = |arm| {
                    let mut path = path.clone();
                    path.push((index, arm));
                    fill(random, locals, depth + 1, &path, uses)
                };
                let kind = if depth == 4 { 3 } else { 0 };
                match if kind == 3 { 3 } else { depth + index } % 4 {
                    0 => crate::If::new(number(1.0), child(0), child(1)).into(),
                    1 => While::new(number(1.0), child(0)).into(),
                    _ => {
                        let at = random() % locals.len();
                        let mut path = path.clone();
                        path.push((index, 0));
                        uses[at].push(path);
                        print_local(&locals[at])
                    }
                }
            }).collect())
        }
        for seed in 1..128u64 {
            let mut state = seed;
            let mut random = || { state ^= state << 13; state ^= state >> 7; state ^= state << 17; state as usize >> 7 };
            let locals: Vec<_> = (0..5).map(|index| local(&format!("v{index}"))).collect();
            let mut uses = vec![Vec::new(); locals.len()];
            let body = fill(&mut random, &locals, 0, &Vec::new(), &mut uses);
            let root = Arc::new(Mutex::new(body));
            LocalDeclarer::default().declare_locals(root.clone(), &FxHashSet::default());
            for (local, uses) in locals.iter().zip(&uses) {
                let Some(first) = uses.first() else { continue };
                // The blocks all uses share; two arms of one `if` share its
                // statement only.
                let shared = (0..first.len() - 1).take_while(|&level| uses.iter().all(|path|
                    path.len() > level + 1 && path[level] == first[level])).count();
                let mut block = root.clone();
                for &(index, arm) in &first[..shared] {
                    let next = {
                        let statements = block.lock();
                        let original = statements.iter()
                            .filter(|statement| !matches!(statement, Statement::Assign(assign) if assign.prefix)).nth(index).unwrap();
                        match original {
                            Statement::If(node) => if arm == 0 { node.then_block.clone() } else { node.else_block.clone() },
                            Statement::While(node) => node.block.clone(),
                            _ => unreachable!(),
                        }
                    };
                    block = next;
                }
                let statements = block.lock();
                let mut before = 0;
                let declared = statements.iter().position(|statement| match statement {
                    Statement::Assign(assign) if assign.prefix => assign.left.contains(&LValue::Local(local.clone())),
                    _ => { before += 1; false }
                });
                assert!(declared.is_some() && before == first[shared].0, "seed {seed}");
            }
        }
    }

    use super::LocalDeclarer;
    use crate::{
        Assign, Block, Call, Global, LValue, Literal, Local, NumericFor, RValue, RcLocal,
        Statement, While,
    };
    use parking_lot::Mutex;
    use rustc_hash::FxHashSet;
    use triomphe::Arc;

    fn local(name: &str) -> RcLocal {
        RcLocal::new(Local::new(Some(name.to_string())))
    }

    fn global(name: &str) -> RValue {
        RValue::Global(Global::from(name))
    }

    fn number(value: f64) -> RValue {
        RValue::Literal(Literal::Number(value))
    }

    fn assign_local(local: &RcLocal, value: RValue) -> Statement {
        Assign::new(vec![LValue::Local(local.clone())], vec![value]).into()
    }

    fn print_local(local: &RcLocal) -> Statement {
        Call::new(global("print"), vec![RValue::Local(local.clone())]).into()
    }

    #[test]
    fn declares_before_child_block_write_when_parent_reads_later() {
        let sound = local("sound");
        let root = Arc::new(Mutex::new(Block(vec![While::new(
            Literal::Boolean(true).into(),
            Block(vec![
                While::new(
                    Literal::Boolean(true).into(),
                    Block(vec![assign_local(&sound, number(1.0))]),
                )
                .into(),
                print_local(&sound),
            ]),
        )
        .into()])));

        LocalDeclarer::default().declare_locals(root.clone(), &FxHashSet::default());

        let root = root.lock();
        let outer = root[0].as_while().unwrap();
        let outer_block = outer.block.lock();
        assert!(
            matches!(&outer_block[0], Statement::Assign(assign)
                if assign.prefix
                    && assign.left == [LValue::Local(sound.clone())]
                    && assign.right.is_empty()),
            "cross-block local must be declared before the child loop:\n{}",
            *root
        );

        let inner = outer_block[1].as_while().unwrap();
        let inner_block = inner.block.lock();
        assert!(
            matches!(&inner_block[0], Statement::Assign(assign)
                if !assign.prefix && assign.left == [LValue::Local(sound.clone())]),
            "inner assignment should write the hoisted local, not redeclare it:\n{}",
            *root
        );
    }

    #[test]
    fn does_not_declare_for_loop_locals_from_body_reads() {
        let i = local("i");
        let root = Arc::new(Mutex::new(Block(vec![NumericFor::new(
            number(1.0),
            number(3.0),
            number(1.0),
            i.clone(),
            Block(vec![print_local(&i)]),
        )
        .into()])));

        LocalDeclarer::default().declare_locals(root.clone(), &FxHashSet::default());

        let root = root.lock();
        let numeric_for = root[0].as_numeric_for().unwrap();
        let body = numeric_for.block.lock();
        assert_eq!(
            body.len(),
            1,
            "for-loop locals are scoped by the loop header and must not be redeclared:\n{}",
            *root
        );
    }

    #[test]
    fn splits_self_referential_local_initializer() {
        let object = local("object");
        let root = Arc::new(Mutex::new(Block(vec![assign_local(
            &object,
            RValue::Local(object.clone()),
        )])));

        LocalDeclarer::default().declare_locals(root.clone(), &FxHashSet::default());

        let root = root.lock();
        assert!(
            matches!(&root[0], Statement::Assign(assign)
                if assign.prefix
                    && assign.left == [LValue::Local(object.clone())]
                    && assign.right.is_empty()),
            "self-referential initializer must be predeclared:\n{}",
            *root
        );
        assert!(
            matches!(&root[1], Statement::Assign(assign)
                if !assign.prefix
                    && assign.left == [LValue::Local(object.clone())]
                    && assign.right == [RValue::Local(object.clone())]),
            "initializer assignment must stay non-local so RHS sees the declared local:\n{}",
            *root
        );
    }
}
