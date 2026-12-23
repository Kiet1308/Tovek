//! `repeat ... until true`, how the structurer builds a long `elseif` chain
//! whose tests held an inlined call, back as that chain once the call is an
//! expression of its test again.

use crate::{Block, Literal, RValue, Statement};
use parking_lot::Mutex;
use triomphe::Arc;

pub fn unwrap_one_pass_loops(block: &mut Block) {
    let once = |statement: &Statement| matches!(statement, Statement::Repeat(node)
        if matches!(node.condition, RValue::Literal(Literal::Boolean(true))));
    crate::functions::each(block, |body, _| if body.any_statement(&mut |statement| once(statement)) { unwrap(body) });
}

fn unwrap(block: &mut Block) {
    let mut index = 0;
    while index < block.0.len() {
        crate::functions::child_blocks(&block.0[index], &mut unwrap);
        let body = match &block.0[index] {
            Statement::Repeat(node) if matches!(node.condition, RValue::Literal(Literal::Boolean(true))) => {
                let body = node.block.lock().0.clone();
                fold(body)
            }
            _ => None,
        };
        // A name of its own could hide one the code after it reads.
        if let Some(body) = body.filter(|body| !body.iter().any(|statement| matches!(statement, Statement::Assign(assign) if assign.prefix))) {
            let length = body.len();
            block.0.splice(index..=index, body);
            index += length;
        } else {
            index += 1;
        }
    }
}

fn trivia(statement: &Statement) -> bool {
    matches!(statement, Statement::Comment(_) | Statement::Empty(_))
}

/// Whether the statement may end the loop body it is in.
fn exits(statement: &Statement) -> bool {
    match statement {
        Statement::Break(_) | Statement::Continue(_) => true,
        Statement::If(node) => node.then_block.lock().0.iter().any(exits) || node.else_block.lock().0.iter().any(exits),
        _ => false,
    }
}

fn never_falls_through(statements: &[Statement]) -> bool {
    match statements.iter().rfind(|statement| !trivia(statement)) {
        Some(Statement::Break(_) | Statement::Return(_)) => true,
        Some(Statement::If(node)) => never_falls_through(&node.then_block.lock().0) && never_falls_through(&node.else_block.lock().0),
        _ => false,
    }
}

/// The loop body without its `break`s, the code after each in the other arm.
fn fold(mut statements: Vec<Statement>) -> Option<Vec<Statement>> {
    let Some(exit) = statements.iter().position(exits) else { return Some(statements) };
    let rest = statements.split_off(exit + 1);
    match statements.pop()? {
        Statement::Break(_) => Some(statements),
        Statement::If(mut node) => {
            let [mut then, mut otherwise] = [&node.then_block, &node.else_block].map(|block| block.lock().0.clone());
            if never_falls_through(&then) {
                otherwise.extend(rest);
            } else if never_falls_through(&otherwise) {
                then.extend(rest);
            } else if !rest.iter().all(trivia) {
                return None;
            }
            node.then_block = Arc::new(Mutex::new(Block(fold(then)?)));
            node.else_block = Arc::new(Mutex::new(Block(fold(otherwise)?)));
            statements.push(node.into());
            Some(statements)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Break, Call, Global, If, Repeat};

    fn call(name: &str) -> Statement {
        Call::new(Global::from(name).into(), vec![]).into()
    }

    fn guard(test: &str, body: Vec<Statement>) -> Statement {
        If::new(Global::from(test).into(), Block(body), Block::default()).into()
    }

    fn once(body: Vec<Statement>) -> Block {
        Block(vec![Repeat::new(Literal::Boolean(true).into(), Block(body)).into(), call("after")])
    }

    #[test]
    fn breaks_become_else_arms() {
        let leave = || Statement::Break(Break {});
        let mut block = once(vec![guard("a", vec![call("x"), leave()]), guard("b", vec![call("y"), leave()]), call("z"), leave()]);
        unwrap_one_pass_loops(&mut block);
        assert_eq!(block.to_string(), "if a then\n\tx()\nelseif b then\n\ty()\nelse\n\tz()\nend\n\nafter()");
    }

    #[test]
    fn code_two_paths_share_keeps_the_loop() {
        let mut block = once(vec![guard("a", vec![guard("b", vec![Statement::Break(Break {})])]), call("z")]);
        let before = block.to_string();
        unwrap_one_pass_loops(&mut block);
        assert_eq!(block.to_string(), before);
    }
}
