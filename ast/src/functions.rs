//! Every function of a chunk, found in one walk. A pass whose candidates are
//! statements then reaches each body without walking every expression again
//! for the closures in it: over a corpus those walks, not the rewriting, were
//! most of what such a pass cost.

use by_address::ByAddress;
use parking_lot::Mutex;
use rustc_hash::{FxHashMap, FxHashSet};
use std::{cell::RefCell, rc::Rc};
use triomphe::Arc;

use crate::{Block, Closure, Function, LValue, RValue, RcLocal, Select, Statement, Traverse, Upvalue};

mod control;
pub use control::ControlWork;

type Handle = ByAddress<Arc<Mutex<Function>>>;

/// A function below a body, and the one it is created in: its index, or
/// [`BODY`].
struct Found {
    function: Handle,
    creator: usize,
}

const BODY: usize = usize::MAX;

struct Below {
    functions: Vec<Found>,
    /// The further places a function is created in: both indices.
    again: Vec<(usize, usize)>,
}

thread_local! {
    /// The chunk body [`Chunk`] found the functions of, by address, and them.
    static CHUNK: RefCell<Option<(usize, Rc<Below>)>> = const { RefCell::new(None) };
}

/// Keeps a chunk's functions found for the passes that run while it lives.
/// It owns them: drop it before a pass that counts owners, and make it anew
/// after one that adds a function. A function no longer in the tree is only
/// wasted work.
pub struct Chunk(());

impl Chunk {
    pub fn of(body: &Block) -> Self {
        CHUNK.set(Some((std::ptr::from_ref(body).addr(), Rc::new(find(body)))));
        Self(())
    }

    /// [`Self::of`], unless the chunk's functions are found already.
    pub(crate) fn unless_known(body: &Block) -> Option<Self> {
        (!known(body)).then(|| Self::of(body))
    }

    /// Itself, unless a function it found is no longer in the tree, whose
    /// locals it would own.
    pub fn owning_no_locals(self) -> Option<Self> {
        let owned = CHUNK.with_borrow(|chunk| chunk.as_ref().is_none_or(|(_, below)|
            below.functions.iter().all(|found| Arc::strong_count(&found.function.0) > 1)));
        owned.then_some(self)
    }
}

fn known(body: &Block) -> bool {
    let address = std::ptr::from_ref(body).addr();
    CHUNK.with_borrow(|chunk| chunk.as_ref().is_some_and(|(known, _)| *known == address))
}

/// The functions a [`Chunk`] owns, by identity.
pub(crate) fn owned() -> FxHashSet<usize> {
    CHUNK.with_borrow(|chunk| chunk.iter().flat_map(|(_, below)| &below.functions)
        .map(|found| Arc::as_ptr(&found.function.0).addr()).collect())
}

impl Drop for Chunk {
    fn drop(&mut self) {
        CHUNK.set(None);
    }
}

/// Find the functions of a known chunk anew: code creating some went or moved.
pub fn refresh(body: &Block) {
    if known(body) {
        CHUNK.set(Some((std::ptr::from_ref(body).addr(), Rc::new(find(body)))));
    }
}

/// Run `pass` on `body` as one that counts owners: no [`Chunk`] owns its
/// functions meanwhile.
pub fn unowned(body: &mut Block, pass: impl FnOnce(&mut Block)) {
    let known = CHUNK.take();
    let found = known.is_some();
    drop(known);
    pass(body);
    if found {
        CHUNK.set(Some((std::ptr::from_ref(body).addr(), Rc::new(find(body)))));
    }
}

/// Run `pass` on `body` and once on the body of each function below it, outer
/// before inner, with the function's parameters.
pub fn each(body: &mut Block, mut pass: impl FnMut(&mut Block, &[RcLocal])) {
    let below = below(body);
    pass(body, &[]);
    for found in &below.functions {
        let Function { body, parameters, .. } = &mut *found.function.lock();
        pass(body, parameters);
    }
}

/// As [`each`], inner before outer.
pub fn each_inner_first(body: &mut Block, mut pass: impl FnMut(&mut Block)) {
    for found in below(body).functions.iter().rev() {
        pass(&mut found.function.lock().body);
    }
    pass(body);
}

/// Show `body` and the body of each function below it, outer before inner.
pub fn each_ref(body: &Block, mut visit: impl FnMut(&Block)) {
    visit(body);
    below(body).functions.iter().for_each(|found| visit(&found.function.lock().body));
}

/// Tell the functions of [`crate::local::BindingRoles::keeps_snapshots`] so.
pub fn note_snapshots(body: &Block) {
    each_declared(body, |local, function| {
        if local.0.lock().4.keeps_snapshots { function.lock().keeps_snapshots = true; }
    });
}

/// Each `local f = function ... end` in the order the code has them, as
/// [`crate::deinline::each_closure_decl`] finds them.
pub(crate) fn each_declared(body: &Block, mut visit: impl FnMut(&RcLocal, &Arc<Mutex<Function>>)) {
    let below = below(body);
    if !below.again.is_empty() {
        crate::deinline::each_closure_decl(&body.0, &mut visit);
        return;
    }
    let order: FxHashMap<usize, usize> = below.functions.iter().enumerate()
        .map(|(index, found)| (Arc::as_ptr(&found.function.0).addr(), index)).collect();
    let mut declared: Vec<Option<RcLocal>> = vec![None; below.functions.len()];
    let mut note = |body: &Block| {
        body.any_statement(&mut |statement| {
            if let Statement::Assign(assign) = statement
                && assign.prefix
                && let ([LValue::Local(binder)], [RValue::Closure(closure)]) = (assign.left.as_slice(), assign.right.as_slice())
            {
                declared[order[&Arc::as_ptr(&closure.function.0).addr()]] = Some(binder.clone());
            }
            false
        });
    };
    each_creating(body, |body, _| note(body));
    for (found, binder) in below.functions.iter().zip(&declared) {
        if let Some(binder) = binder {
            visit(binder, &found.function.0);
        }
    }
}

/// [`each_ref`] of the bodies creating a function, with their parameters: no
/// other one declares a local a closure captures.
pub(crate) fn each_creating(body: &Block, mut visit: impl FnMut(&Block, &[RcLocal])) {
    any_creating(body, |body, parameters| { visit(body, parameters); false });
}

/// Whether `test` holds for a body [`each_creating`] shows.
pub(crate) fn any_creating(body: &Block, mut test: impl FnMut(&Block, &[RcLocal]) -> bool) -> bool {
    let below = below(body);
    let mut creating = vec![false; below.functions.len()];
    let creators = below.functions.iter().map(|found| found.creator).chain(below.again.iter().map(|&(_, creator)| creator));
    for creator in creators.filter(|&creator| creator != BODY) {
        creating[creator] = true;
    }
    !below.functions.is_empty() && test(body, &[])
        || below.functions.iter().zip(creating).any(|(found, creating)| creating && {
            let function = found.function.lock();
            test(&function.body, &function.parameters)
        })
}

/// Run `pass` on each function below `body` once, outer before inner.
pub fn each_function(body: &Block, mut pass: impl FnMut(&mut Function)) {
    below(body).functions.iter().for_each(|found| pass(&mut found.function.lock()));
}

/// Whether `test` holds for a function below `body`.
pub(crate) fn any_function(body: &Block, mut test: impl FnMut(&Handle, &Function) -> bool) -> bool {
    below(body).functions.iter().any(|found| test(&found.function, &found.function.lock()))
}

/// Whether `test` holds for `body` or the body of a function below it.
pub fn any(body: &Block, mut test: impl FnMut(&Block) -> bool) -> bool {
    test(body) || below(body).functions.iter().any(|found| test(&found.function.lock().body))
}

/// The functions a pass has work in (see [`marked`]), by identity.
pub struct Marked {
    body: Mark,
    around: FxHashMap<usize, Mark>,
}

/// Whether there is work in a function's `own` body, or one created there or
/// further `inner`.
#[derive(Clone, Copy, Default)]
pub struct Mark {
    pub own: bool,
    pub inner: bool,
}

impl Marked {
    pub fn is_empty(&self) -> bool {
        !self.body.own && !self.body.inner
    }

    pub fn body(&self) -> Mark {
        self.body
    }

    /// Whether a nested function can be marked. A missing mark is no
    /// evidence about a detached body, so the caller may still descend.
    pub(crate) fn may_have_work_below(&self, owner: Option<*const Mutex<Function>>) -> bool {
        match owner {
            None => self.body.inner,
            Some(owner) => self.around.get(&owner.addr()).is_none_or(|mark| mark.inner),
        }
    }

    /// Whether there is work in `function` or a function below it.
    pub fn holds(&self, function: &Handle) -> bool {
        self.get(&function.0).is_some()
    }

    /// The mark of `function`; `None` for one all of whose code has no work.
    pub fn get(&self, function: &Arc<Mutex<Function>>) -> Option<Mark> {
        self.around.get(&Arc::as_ptr(function).addr()).copied()
    }

    /// Run `pass` on the body of each function with work of its own, wherever
    /// one is created, inner before outer, with the closure's upvalues.
    pub fn each_inner_first(&self, body: &mut Block, mut pass: impl FnMut(&mut Block, &[Upvalue])) {
        self.each_and_snapshots(body, |body, upvalues, _| pass(body, upvalues));
    }

    /// As [`Self::each_inner_first`], and [`Function::keeps_snapshots`].
    pub fn each_and_snapshots(&self, body: &mut Block, mut pass: impl FnMut(&mut Block, &[Upvalue], bool)) {
        fn collect(marked: &Marked, body: &Block, found: &mut Vec<(Handle, Vec<Upvalue>)>) {
            body.any_statement(&mut |statement| {
                closures(statement, &mut |closure| {
                    let Some(mark) = marked.get(&closure.function.0) else { return };
                    if mark.inner {
                        collect(marked, &closure.function.lock().body, found);
                    }
                    if mark.own {
                        found.push((closure.function.clone(), closure.upvalues.clone()));
                    }
                });
                false
            });
        }
        let mut found = Vec::new();
        if self.body.inner {
            collect(self, body, &mut found);
        }
        for (function, upvalues) in &found {
            let mut function = function.lock();
            let snapshots = function.keeps_snapshots;
            pass(&mut function.body, upvalues, snapshots);
        }
        if self.body.own {
            pass(body, &[], false);
        }
    }
}

/// The functions whose body `test` holds for.
pub fn marked(body: &Block, mut test: impl FnMut(&Block) -> bool) -> Marked {
    marked_functions(body, |function| test(function.map_or(body, |(_, function)| &function.body)))
}

/// As [`marked`], by the function itself (`None`: `body`).
pub(crate) fn marked_functions(body: &Block, mut test: impl FnMut(Option<(&Handle, &Function)>) -> bool) -> Marked {
    let below = below(body);
    let mut marked = Marked { body: Mark { own: test(None), inner: false }, around: FxHashMap::default() };
    let identity = |index: usize| Arc::as_ptr(&below.functions[index].function.0).addr();
    let mut pending = Vec::new();
    for (index, found) in below.functions.iter().enumerate() {
        if test(Some((&found.function, &found.function.lock()))) {
            marked.around.entry(identity(index)).or_default().own = true;
            pending.push(index);
        }
    }
    while let Some(index) = pending.pop() {
        let again = below.again.iter().filter(|(function, _)| *function == index).map(|&(_, creator)| creator);
        for creator in std::iter::once(below.functions[index].creator).chain(again) {
            if creator == BODY {
                marked.body.inner = true;
            } else if !std::mem::replace(&mut marked.around.entry(identity(creator)).or_default().inner, true) {
                pending.push(creator);
            }
        }
    }
    marked
}

/// Whether every function below `body` is created in one place, so that a
/// count over the bodies is one over the code.
pub fn unshared(body: &Block) -> bool {
    below(body).again.is_empty()
}

fn below(body: &Block) -> Rc<Below> {
    let known = CHUNK.with_borrow(|chunk| match chunk {
        Some((address, functions)) if *address == std::ptr::from_ref(body).addr() => Some(functions.clone()),
        _ => None,
    });
    known.unwrap_or_else(|| Rc::new(find(body)))
}

fn find(body: &Block) -> Below {
    fn block(body: &Block, creator: usize, seen: &mut FxHashMap<usize, usize>, below: &mut Below) {
        for statement in &body.0 {
            child_blocks(statement, &mut |child| block(child, creator, seen, below));
            closures(statement, &mut |closure| {
                let index = *seen.entry(Arc::as_ptr(&closure.function.0).addr()).or_insert(below.functions.len());
                if index == below.functions.len() {
                    below.functions.push(Found { function: closure.function.clone(), creator });
                    block(&closure.function.lock().body, index, seen, below);
                } else {
                    below.again.push((index, creator));
                }
            });
        }
    }
    let mut below = Below { functions: Vec::new(), again: Vec::new() };
    block(body, BODY, &mut FxHashMap::default(), &mut below);
    below
}

/// The locals the closures in `body` capture, at any depth.
pub fn captured(body: &Block, captured: &mut FxHashSet<RcLocal>) {
    body.any_statement(&mut |statement| {
        closures(statement, &mut |closure| {
            captured.extend(closure.upvalues.iter().map(|upvalue| match upvalue {
                Upvalue::Copy(local) | Upvalue::Ref(local) => local.clone(),
            }));
            self::captured(&closure.function.lock().body, captured);
        });
        false
    });
}

/// The closures in a statement's own expressions.
pub(crate) fn closures(statement: &Statement, visit: &mut impl FnMut(&Closure)) {
    values(statement, &mut |value| if let RValue::Closure(closure) = value { visit(closure) });
}

/// Every expression in a statement, outer before inner; not the statements of
/// the blocks and functions in it.
pub fn values<'a>(statement: &'a Statement, visit: &mut impl FnMut(&'a RValue)) {
    match statement {
        Statement::Assign(assign) => {
            assign.right.iter().for_each(|right| value(right, visit));
            assign.left.iter().for_each(|left| if let LValue::Index(index) = left {
                value(&index.left, visit);
                value(&index.right, visit);
            });
        }
        Statement::Call(call) => {
            value(&call.value, visit);
            call.arguments.iter().for_each(|argument| value(argument, visit));
        }
        Statement::MethodCall(call) => {
            value(&call.value, visit);
            call.arguments.iter().for_each(|argument| value(argument, visit));
        }
        Statement::Return(ret) => ret.values.iter().for_each(|returned| value(returned, visit)),
        Statement::If(node) => value(&node.condition, visit),
        statement => {
            statement.visit_lvalues(&mut |left| left.visit_rvalues(&mut |child| { value(child, visit); true }));
            statement.visit_rvalues(&mut |child| { value(child, visit); true });
        }
    }
}

/// One expression and its descendants, without entering closure bodies.
pub(crate) fn value<'a>(node: &'a RValue, visit: &mut impl FnMut(&'a RValue)) {
    visit(node);
    match node {
        RValue::Local(_) | RValue::Global(_) | RValue::VarArg(_) | RValue::Literal(_) | RValue::Closure(_)
        | RValue::Select(Select::VarArg(_)) => {}
        RValue::Call(call) | RValue::Select(Select::Call(call)) => {
            value(&call.value, visit);
            call.arguments.iter().for_each(|argument| value(argument, visit));
        }
        RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) => {
            value(&call.value, visit);
            call.arguments.iter().for_each(|argument| value(argument, visit));
        }
        RValue::Index(index) => {
            value(&index.left, visit);
            value(&index.right, visit);
        }
        RValue::Table(table) => for (key, item) in &table.0 {
            key.iter().for_each(|key| value(key, visit));
            value(item, visit);
        },
        RValue::Unary(unary) => value(&unary.value, visit),
        RValue::Binary(binary) => {
            value(&binary.left, visit);
            value(&binary.right, visit);
        }
        RValue::IfExpression(select) => {
            value(&select.condition, visit);
            value(&select.then_value, visit);
            value(&select.else_value, visit);
        }
    }
}

/// The blocks directly inside a statement.
pub fn child_blocks(statement: &Statement, visit: &mut impl FnMut(&mut Block)) {
    match statement {
        Statement::If(node) => {
            visit(&mut node.then_block.lock());
            visit(&mut node.else_block.lock());
        }
        Statement::While(node) => visit(&mut node.block.lock()),
        Statement::Repeat(node) => visit(&mut node.block.lock()),
        Statement::NumericFor(node) => visit(&mut node.block.lock()),
        Statement::GenericFor(node) => visit(&mut node.block.lock()),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Assign, If, Index, Literal, Return, Table, While};

    fn closure(body: Vec<Statement>) -> RValue {
        let function = Function { body: Block(body), ..Default::default() };
        Closure { node_origin: Default::default(), function: ByAddress(Arc::new(Mutex::new(function))), upvalues: Vec::new() }.into()
    }

    fn returning(name: f64) -> Statement {
        Return::new(vec![Literal::Number(name).into()]).into()
    }

    #[test]
    fn only_ancestors_need_to_search_expressions_for_work() {
        let leaf = closure(vec![returning(3.0)]);
        let parent = closure(vec![Return::new(vec![leaf.clone()]).into()]);
        let other = closure(vec![returning(7.0)]);
        let body = Block(vec![Return::new(vec![parent.clone(), other.clone()]).into()]);
        let owner = |value: &RValue| match value {
            RValue::Closure(c) => Arc::as_ptr(&c.function.0),
            _ => unreachable!(),
        };
        let [leaf, parent, other] = [&leaf, &parent, &other].map(owner);
        let _known = Chunk::of(&body);
        for mask in 0..16 {
            let marked = marked_functions(&body, |function| {
                let flag = match function.map(|(handle, _)| Arc::as_ptr(&handle.0)) {
                    None => 1,
                    Some(id) if id == leaf => 2,
                    Some(id) if id == parent => 4,
                    Some(id) if id == other => 8,
                    _ => unreachable!(),
                };
                mask & flag != 0
            });
            assert_eq!(marked.may_have_work_below(None), mask & 14 != 0);
            if mask & 6 != 0 {
                assert_eq!(marked.may_have_work_below(Some(parent)), mask & 2 != 0);
            }
            if mask & 2 != 0 { assert!(!marked.may_have_work_below(Some(leaf))); }
            if mask & 8 != 0 { assert!(!marked.may_have_work_below(Some(other))); }
            let detached = closure(Vec::new());
            assert!(marked.may_have_work_below(Some(owner(&detached))));
        }
        assert!(unshared(&body));
    }

    #[test]
    fn each_body_is_visited_once_whether_the_chunk_is_known_or_not() {
        let shared = closure(vec![returning(7.0)]);
        let inner = closure(vec![returning(3.0)]);
        let keyed = Index::new(RcLocal::default().into(), closure(vec![returning(5.0)]));
        let mut body = Block(vec![
            If::new(closure(vec![returning(1.0), Return::new(vec![inner]).into()]), Block(vec![While::new(
                Literal::Boolean(true).into(), Block(vec![Return::new(vec![closure(vec![returning(2.0)])]).into()])).into()]),
                Block(vec![Return::new(vec![Table::new(vec![(Some(Literal::Nil.into()), closure(vec![returning(4.0)]))]).into()]).into()])).into(),
            Assign::new(vec![keyed.into()], vec![shared.clone()]).into(),
            Return::new(vec![shared]).into(),
        ]);
        let names = |body: &mut Block| {
            let mut seen = Vec::new();
            each(body, |body, _| if let Some(Statement::Return(ret)) = body.0.first()
                && let [RValue::Literal(Literal::Number(name))] = ret.values.as_slice() { seen.push(*name as u8) });
            seen
        };
        assert_eq!(names(&mut body), [2, 4, 1, 3, 7, 5]);
        let known = Chunk::of(&body);
        assert_eq!(names(&mut body), [2, 4, 1, 3, 7, 5]);
        // Another body is not the known chunk.
        assert_eq!(names(&mut Block(vec![returning(9.0)])), [9]);
        drop(known);
        // `shared` is created twice.
        assert!(!unshared(&body));
        // The chunk's body, and the function creating `return 3`.
        let mut creating = Vec::new();
        each_creating(&body, |body, _| creating.push(body.0.len()));
        assert_eq!(creating, [3, 2]);
        each_creating(&Block(vec![returning(9.0)]), |_, _| unreachable!());
        let mut visited = 0;
        marked(&body, |body| matches!(body.0.as_slice(), [Statement::Return(ret)]
            if matches!(ret.values.as_slice(), [RValue::Literal(Literal::Number(name))] if *name == 7.0)))
            .each_inner_first(&mut body, |_, _| visited += 1);
        assert_eq!(visited, 2);
        body.0.pop();
        let deep = marked(&body, |body| matches!(body.0.as_slice(), [Statement::Return(ret)]
            if matches!(ret.values.as_slice(), [RValue::Literal(Literal::Number(name))] if *name == 3.0)));
        // The function of `return 3` and the one creating it.
        assert!(!deep.is_empty() && !deep.body.own && deep.around.len() == 2);
        let mut visited = Vec::new();
        deep.each_inner_first(&mut body, |body, _| visited.push(body.0.len()));
        marked(&body, |body| body.0.len() == 2).each_inner_first(&mut body, |body, _| visited.push(body.0.len()));
        assert_eq!(visited, [1, 2, 2]);
        assert!(any(&body, |body| body.0.len() == 2) && !any(&body, |body| body.0.len() == 9));
        // Functions are listed until found anew.
        let _known = Chunk::of(&body);
        assert!(Chunk::unless_known(&body).is_none());
        body.0.remove(0);
        assert_eq!(names(&mut body), [2, 4, 1, 3, 7, 5]);
        refresh(&body);
        assert_eq!(names(&mut body), [7, 5]);
    }

    #[test]
    fn a_chunk_owns_its_functions_until_a_pass_counts_owners() {
        let value = closure(vec![returning(1.0)]);
        let RValue::Closure(created) = &value else { unreachable!() };
        let function = created.function.0.clone();
        let mut body = Block(vec![Return::new(vec![value]).into()]);
        let chunk = Chunk::of(&body);
        assert!(owned().contains(&Arc::as_ptr(&function).addr()) && Arc::strong_count(&function) == 3);
        unowned(&mut body, |_| assert!(Arc::strong_count(&function) == 2 && owned().is_empty()));
        assert_eq!(Arc::strong_count(&function), 3);
        drop(function);
        let chunk = chunk.owning_no_locals().expect("every function is in the tree");
        body.0.clear();
        assert!(chunk.owning_no_locals().is_none() && owned().is_empty());
    }
}
