//! Select control cleanup once per module revision. None of these passes
//! creates a new function or rewrites expressions in a different one.
//! Keep the pass order over bodies, including shared closures. Positions
//! point into this very function index and cannot escape the borrow.

use super::{BODY, Below, Block, Rc, Statement, below};

pub struct ControlWork<'a> {
    root: &'a mut Block,
    index: Rc<Below>,
    selected: Vec<usize>,
}

fn needs_cleanup(body: &Block) -> bool {
    for (i, statement) in body.0.iter().enumerate() {
        match statement {
            // Any nested block is reached through one of these statements.
            Statement::If(_)
            | Statement::While(_)
            | Statement::Repeat(_)
            | Statement::NumericFor(_)
            | Statement::GenericFor(_) => return true,
            // Cleanup also drops unreachable suffixes and trailing void
            // returns in a body with no branches.
            Statement::Return(ret) => return ret.values.is_empty() || i + 1 != body.len(),
            Statement::Break(_) | Statement::Continue(_) => return i + 1 != body.len(),
            _ => {}
        }
    }
    false
}

impl<'a> ControlWork<'a> {
    pub fn select(root: &'a mut Block) -> Self {
        let index = below(root);
        let mut selected = Vec::new();
        if needs_cleanup(root) {
            selected.push(BODY);
        }
        for (id, found) in index.functions.iter().enumerate() {
            if needs_cleanup(&found.function.lock().body) {
                selected.push(id);
            }
        }
        crate::telemetry::count("control_cleanup_candidates", selected.len() as u64);
        crate::telemetry::count("control_cleanup_bodies", (index.functions.len() + 1) as u64);
        Self {
            root,
            index,
            selected,
        }
    }

    pub fn body(&self) -> &Block {
        self.root
    }

    fn each(&mut self, pass: impl Fn(&mut Block)) {
        for &id in &self.selected {
            if id == BODY {
                pass(self.root);
            } else {
                pass(&mut self.index.functions[id].function.lock().body);
            }
        }
    }

    pub fn guards(&mut self) {
        self.each(|body| crate::recover_guard_continue::process_block(body, false));
    }

    pub fn returns(&mut self) {
        self.each(crate::cleanup_returns::after_loop);
        self.each(crate::cleanup_returns::clean_body);
        self.each(crate::flatten_guards::flatten_tail_guards);
    }

    pub fn finish(mut self) {
        self.each(crate::cleanup_control_flow::cleanup_body);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Break, Call, Closure, Continue, Function, Global, If, Literal, RValue, Return, While,
    };
    use by_address::ByAddress;
    use parking_lot::Mutex;
    use triomphe::Arc;

    fn closure(body: Vec<Statement>) -> RValue {
        Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(Function {
                body: Block(body),
                ..Function::default()
            }))),
            upvalues: Vec::new(),
        }
        .into()
    }

    fn piece(which: usize) -> Statement {
        let condition = || RValue::Global(Global::from("condition"));
        let run = || Call::new(Global::from("run").into(), Vec::new()).into();
        match which {
            0 => run(),
            1 => Return::new(vec![Literal::Number(-0.0).into()]).into(),
            2 => Return::new(Vec::new()).into(),
            3 => If::new(condition(), Block(vec![piece(2)]), Block::default()).into(),
            4 => If::new(condition(), Block(vec![piece(1)]), Block(vec![run()])).into(),
            5 => While::new(
                Literal::Boolean(true).into(),
                Block(vec![piece(3), run(), Break {}.into()]),
            )
            .into(),
            6 => While::new(
                condition(),
                Block(vec![
                    If::new(
                        condition(),
                        Block(vec![Continue {}.into()]),
                        Block::default(),
                    )
                    .into(),
                    run(),
                ]),
            )
            .into(),
            7 => crate::Empty {}.into(),
            _ => unreachable!(),
        }
    }

    #[test]
    fn a_plain_owner_can_create_a_shared_child_that_needs_cleanup() {
        let nested = closure(vec![piece(2), piece(0)]);
        let mut root = Block(vec![
            Return::new(vec![nested.clone(), nested.clone()]).into(),
        ]);
        let mut work = ControlWork::select(&mut root);
        assert_eq!(work.selected, [0]);
        work.guards();
        work.returns();
        work.finish();
        let RValue::Closure(child) = nested else {
            unreachable!()
        };
        assert!(child.function.lock().body.is_empty());
        assert_eq!(root.len(), 1);
    }

    #[test]
    fn selected_bodies_match_full_sweeps_including_returns_without_branches() {
        for bits in 0usize..512 {
            let make = || {
                let stmts = || {
                    (0..3)
                        .map(|i| piece((bits >> (3 * i)) & 7))
                        .collect::<Vec<_>>()
                };
                let inner = closure(stmts());
                let mut root = Block(vec![
                    Call::new(Global::from("accept").into(), vec![inner.clone(), inner]).into(),
                ]);
                root.0.extend(stmts());
                root
            };
            let mut full = make();
            let mut selected = make();
            {
                let _index = crate::functions::Chunk::of(&full);
                crate::recover_guard_continue::recover_guard_continue(&mut full);
                crate::cleanup_returns::return_after_loops(&mut full);
                crate::cleanup_returns::cleanup_redundant_returns(&mut full);
                crate::flatten_guards::flatten_terminal_tail_guards(&mut full);
                crate::cleanup_control_flow::cleanup_control_flow(&mut full);
            }
            let _index = crate::functions::Chunk::of(&selected);
            let mut work = ControlWork::select(&mut selected);
            work.guards();
            work.returns();
            work.finish();
            assert_eq!(selected.to_string(), full.to_string(), "{bits}");
        }
    }
}
