//! Whether every name a finished tree prints means what the tree says: a
//! local is in scope where it stands and no other one hides it, and no local
//! takes the name of a global used where it is in scope.

use crate::{Block, LValue, RValue, RcLocal, Statement, Traverse};
use rustc_hash::FxHashMap;

/// What is wrong with the names of `block`, one line for each kind and name.
pub fn misread_names(block: &Block) -> Vec<String> {
    let mut scopes = Scopes::default();
    scopes.block(block);
    scopes.found.sort_unstable();
    scopes.found.dedup();
    scopes.found
}

#[derive(Default)]
struct Scopes {
    /// The locals in scope by name, the innermost last.
    bound: FxHashMap<String, Vec<RcLocal>>,
    /// The names declared so far, in order.
    declared: Vec<String>,
    found: Vec<String>,
}

fn name(local: &RcLocal) -> String {
    local.0.0.lock().0.clone().unwrap_or_default()
}

impl Scopes {
    fn declare(&mut self, local: &RcLocal) {
        let name = name(local);
        self.bound.entry(name.clone()).or_default().push(local.clone());
        self.declared.push(name);
    }

    fn scope(&mut self, within: impl FnOnce(&mut Self)) {
        let outer = self.declared.len();
        within(self);
        for name in self.declared.drain(outer..) {
            self.bound.get_mut(&name).unwrap().pop();
        }
    }

    fn local(&mut self, local: &RcLocal) {
        let name = name(local);
        match self.bound.get(&name).and_then(|bound| bound.last()) {
            Some(bound) if bound == local => {}
            Some(_) => self.found.push(format!("local {name} stands behind another")),
            None => self.found.push(format!("local {name} stands outside its scope")),
        }
    }

    fn global(&mut self, global: &crate::Global) {
        let name = String::from_utf8_lossy(&global.0);
        if self.bound.get(&*name).is_some_and(|bound| !bound.is_empty()) {
            self.found.push(format!("global {name} stands behind a local"));
        }
    }

    fn value(&mut self, value: &RValue) {
        match value {
            RValue::Local(local) => self.local(local),
            RValue::Global(global) => self.global(global),
            RValue::Closure(closure) => {
                let function = closure.function.lock();
                self.scope(|scopes| {
                    function.parameters.iter().for_each(|parameter| scopes.declare(parameter));
                    scopes.statements(&function.body);
                });
            }
            value => {
                value.visit_rvalues(&mut |child| { self.value(child); true });
            }
        }
    }

    fn block(&mut self, block: &Block) {
        self.scope(|scopes| scopes.statements(block));
    }

    fn statements(&mut self, block: &Block) {
        for statement in &block.0 {
            self.statement(statement);
        }
    }

    fn statement(&mut self, statement: &Statement) {
        if let Statement::Assign(assign) = statement && assign.prefix {
            let locals = assign.left.iter().filter_map(LValue::as_local);
            // `local function f` has its name within.
            let function = matches!((&assign.left[..], &assign.right[..]), ([LValue::Local(_)], [RValue::Closure(_)]));
            if function { locals.clone().for_each(|local| self.declare(local)); }
            assign.right.iter().for_each(|value| self.value(value));
            if !function { locals.for_each(|local| self.declare(local)); }
            return;
        }
        if !matches!(statement, Statement::Repeat(_)) {
            statement.visit_rvalues(&mut |value| { self.value(value); true });
        }
        match statement {
            Statement::Assign(assign) => for left in &assign.left {
                match left {
                    LValue::Local(local) => self.local(local),
                    LValue::Global(global) => self.global(global),
                    LValue::Index(index) => {
                        self.value(&index.left);
                        self.value(&index.right);
                    }
                }
            },
            Statement::SetList(list) => self.local(&list.object_local),
            Statement::If(node) => {
                self.block(&node.then_block.lock());
                self.block(&node.else_block.lock());
            }
            Statement::While(node) => self.block(&node.block.lock()),
            Statement::Repeat(node) => {
                // `until` still sees the locals of the body.
                self.scope(|scopes| {
                    scopes.statements(&node.block.lock());
                    scopes.value(&node.condition);
                });
            }
            Statement::NumericFor(node) => self.scope(|scopes| {
                scopes.declare(&node.counter);
                scopes.statements(&node.block.lock());
            }),
            Statement::GenericFor(node) => self.scope(|scopes| {
                node.res_locals.iter().for_each(|local| scopes.declare(local));
                scopes.statements(&node.block.lock());
            }),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::misread_names;
    use crate::{Assign, Block, Call, Closure, Function, Global, If, Literal, Local, RValue, RcLocal, Repeat, Statement};

    fn local(name: &str) -> RcLocal {
        RcLocal::new(Local::new(Some(name.to_string())))
    }

    fn declare(local: &RcLocal, value: RValue) -> Statement {
        let mut assign = Assign::new(vec![local.clone().into()], vec![value]);
        assign.prefix = true;
        assign.into()
    }

    fn reads(value: impl Into<RValue>) -> Statement {
        Call::new(Global::from("print").into(), vec![value.into()]).into()
    }

    fn function(body: Vec<Statement>) -> RValue {
        let function = Function { body: Block(body), ..Default::default() };
        Closure { node_origin: Default::default(), upvalues: vec![],
            function: by_address::ByAddress(triomphe::Arc::new(parking_lot::Mutex::new(function))) }.into()
    }

    #[test]
    fn a_name_means_the_local_or_global_the_tree_says() {
        let (a, b) = (local("x"), local("x"));
        let one = || RValue::Literal(Literal::Number(1.0));
        let branch = |body| If::new(Global::from("c").into(), Block(body), Block::default()).into();
        for (body, expected) in [
            (vec![declare(&a, one()), branch(vec![reads(a.clone())]), reads(function(vec![reads(a.clone())]))], None),
            // `local x = x` reads the outer one, `local function x` itself.
            (vec![declare(&a, one()), declare(&b, a.clone().into()), reads(b.clone())], None),
            (vec![declare(&a, function(vec![reads(a.clone())]))], None),
            (vec![Repeat::new(a.clone().into(), Block(vec![declare(&a, one())])).into()], None),
            (vec![branch(vec![declare(&a, one())]), reads(function(vec![reads(a.clone())]))], Some("local x stands outside its scope")),
            (vec![declare(&a, one()), declare(&b, one()), reads(a.clone())], Some("local x stands behind another")),
            (vec![reads(Global::from("x")), declare(&a, one()), reads(Global::from("x"))], Some("global x stands behind a local")),
        ] {
            assert_eq!(misread_names(&Block(body)), expected.into_iter().map(String::from).collect::<Vec<_>>());
        }
    }
}
