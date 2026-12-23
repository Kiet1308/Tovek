//! Own scratch statements, never the source graph. When a branch is
//! shared we still need a private canonical copy. Detached specializations
//! and branches just built by guard folding can reuse their allocation.

use super::{
    Block, Statement, canon_recurse, canon_tail, finish_top, fold_select_temp, is_match_trivia,
    nest_value_return_guards,
};
use parking_lot::Mutex;
use triomphe::Arc;

/// Re-canonicalize a working copy that already owns its expressions.
/// A new `canon` of borrowed input always goes through `canon_top`.
pub(super) fn detached(mut items: Vec<Statement>, tail: bool) -> Vec<Statement> {
    items.retain(|item| !is_match_trivia(item));
    let normalized = canon_recurse(finish_top(items, tail), tail);
    if tail {
        normalized
    } else {
        nest_value_return_guards(normalized)
    }
}

fn arm(block: &mut Arc<Mutex<Block>>, tail: bool) {
    let finish = |mut items: Vec<Statement>| {
        if tail {
            fold_select_temp(&mut items);
        }
        items
    };
    if let Some(owned) = Arc::get_mut(block) {
        let items = &mut owned.get_mut().0;
        *items = finish(detached(std::mem::take(items), tail));
    } else {
        let items = canon_tail(&block.lock().0, tail);
        *block = Arc::new(Mutex::new(Block(finish(items))));
    }
}

/// Tail control propagates into the last if, never across a loop backedge.
pub(super) fn children(statement: &mut Statement, tail: bool) {
    match statement {
        Statement::If(branch) => {
            // An if rebuilt by the matcher has no source header of its own.
            branch.node_origin = Default::default();
            arm(&mut branch.then_block, tail);
            arm(&mut branch.else_block, tail);
        }
        Statement::While(loop_) => arm(&mut loop_.block, false),
        Statement::Repeat(loop_) => arm(&mut loop_.block, false),
        Statement::NumericFor(loop_) => arm(&mut loop_.block, false),
        Statement::GenericFor(loop_) => arm(&mut loop_.block, false),
        _ => (),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Call, Global, If, Literal, RValue, Return, While, node_origins};

    fn body() -> Vec<Statement> {
        let mut call = Call::new(
            Global::from("log").into(),
            vec![
                Literal::String(vec![0, 0xff, 9, 7]).into(),
                Literal::Number(-0.0).into(),
            ],
        );
        call.node_origin = node_origins::Origin::synthesized("source-call");
        call.node_origin.1 = crate::source_lines::SourceLines::at(81);
        vec![
            If::new(
                Global::from("test").into(),
                Block(vec![call.into()]),
                Block::default(),
            )
            .into(),
        ]
    }

    fn storage(stmts: &[Statement], cloned: bool) -> (usize, usize, usize) {
        let [Statement::If(branch)] = stmts else {
            panic!()
        };
        let block = branch.then_block.lock();
        let [Statement::Call(call)] = &block.0[..] else {
            panic!()
        };
        let RValue::Literal(Literal::String(bytes)) = &call.arguments[0] else {
            panic!()
        };
        assert_eq!(bytes, [0, 0xff, 9, 7].as_slice());
        assert!(
            matches!(&call.arguments[1], RValue::Literal(Literal::Number(n)) if n.to_bits()==(-0.0f64).to_bits())
        );
        let data = call.node_origin.0.as_ref().unwrap();
        assert_eq!(data.cloned, cloned);
        assert_eq!(data.synthesized, Some("source-call"));
        assert_eq!(call.node_origin.1.first(), Some(81));
        (
            Arc::as_ptr(&branch.then_block) as usize,
            block.0.as_ptr() as usize,
            bytes.as_ptr() as usize,
        )
    }

    #[test]
    fn a_second_normalization_reuses_private_branches_and_detaches_shared_ones() {
        for tail in [false, true] {
            let source = body();
            let original = storage(&source, false);
            let private = canon_tail(&source, tail);
            let allocated = storage(&private, true);
            assert_ne!(allocated.0, original.0);
            let output = detached(private, tail);
            assert_eq!(storage(&output, true), allocated);
            let with_alias = detached(output.clone(), tail);
            let fresh = storage(&with_alias, true);
            assert_ne!(fresh.0, allocated.0);
            assert_ne!(fresh.1, allocated.1);
            assert_ne!(fresh.2, allocated.2);
            with_alias[0].as_if().unwrap().then_block.lock().0.clear();
            assert_eq!(storage(&output, true), allocated);
            assert_eq!(storage(&source, false), original);
        }
    }

    #[test]
    fn a_guard_in_a_loop_cannot_consume_the_callers_continuation() {
        let guard = If::new(
            Global::from("leave").into(),
            Block(vec![Return::new(Vec::new()).into()]),
            Block::default(),
        );
        let mut statements = body();
        statements.insert(0, guard.into());
        let input = vec![While::new(Global::from("ready").into(), Block(statements)).into()];
        let output = detached(canon_tail(&input, true), true);
        let [Statement::While(w)] = &output[..] else {
            panic!()
        };
        let body = w.block.lock();
        assert_eq!(body.len(), 2);
        let first = body[0].as_if().unwrap();
        assert!(
            matches!(&first.then_block.lock().0[..],[Statement::Return(r)] if r.values.is_empty())
        );
    }
}
