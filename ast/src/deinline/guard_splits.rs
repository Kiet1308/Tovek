//! Search the suffixes of an SSA-joined short-circuit guard, widest
//! first. Match one window at a time. Only a successful split needs a
//! caller condition. The matcher borrows the common body and normalizes
//! private copies, just as for every other statement in the input.

use super::{Arc, Binary, BinaryOperation, Block, If, Mutex, RValue, Statement};

fn parts<'a>(test: &'a RValue, out: &mut Vec<&'a RValue>) {
    match test {
        RValue::Binary(Binary {
            operation: BinaryOperation::And,
            left,
            right,
            ..
        }) => {
            parts(left, out);
            parts(right, out);
        }
        other => out.push(other),
    }
}

fn joined(parts: &[&RValue]) -> RValue {
    let (first, rest) = parts.split_first().expect("a nonempty condition");
    rest.iter().fold((*first).clone(), |left, &right| {
        Binary::new(left, right.clone(), BinaryOperation::And).into()
    })
}

fn guard(test: RValue, body: Arc<Mutex<Block>>) -> Statement {
    If {
        node_origin: Default::default(),
        condition: test,
        then_block: body,
        else_block: Default::default(),
    }
    .into()
}

pub(super) fn first<T>(
    statement: &Statement,
    mut probe: impl FnMut(&[Statement]) -> Option<T>,
) -> Option<(T, RValue)> {
    let Statement::If(node) = statement else {
        return None;
    };
    if !matches!(
        node.condition,
        RValue::Binary(Binary {
            operation: BinaryOperation::And,
            ..
        })
    ) || !node.else_block.lock().0.is_empty()
    {
        return None;
    }
    let mut terms = Vec::new();
    parts(&node.condition, &mut terms);
    // Try the flat suffix before its equivalent nested guards. Each
    // narrower nesting reuses the previous nesting's then arm.
    let mut nested = None;
    for k in 1..terms.len() {
        let (outer, inner) = terms.split_at(k);
        let flat = guard(joined(inner), node.then_block.clone());
        if let Some(hit) = probe(std::slice::from_ref(&flat)) {
            return Some((hit, joined(outer)));
        }
        if inner.len() > 1 {
            let tail = nested.get_or_insert_with(|| {
                inner[1..]
                    .iter()
                    .rev()
                    .fold(node.then_block.clone(), |body, &test| {
                        Arc::new(Mutex::new(Block(vec![guard(test.clone(), body)])))
                    })
            });
            let next = guard(inner[0].clone(), tail.clone());
            if let Some(hit) = probe(std::slice::from_ref(&next)) {
                return Some((hit, joined(outer)));
            }
            if inner.len() > 2 {
                let rest = tail.lock().0[0]
                    .as_if()
                    .expect("guard built above")
                    .then_block
                    .clone();
                *tail = rest;
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Global, Literal, Return};

    fn leaf() -> Block {
        Block(vec![Return::new(vec![Literal::Number(1.0).into()]).into()])
    }

    // Rebuild every alternative independently and accept each one in
    // turn. This also catches accidental flattening of a non-and child.
    #[test]
    fn flat_before_nested_and_widest_first_until_the_first_match() {
        let value = |name: &str| RValue::Global(Global::from(name));
        let or = Binary::new(value("d"), value("e"), BinaryOperation::Or).into();
        let terms = [
            value("a"),
            value("b"),
            value("c"),
            or,
            value("f"),
            value("g"),
        ];
        let and = |left, right| Binary::new(left, right, BinaryOperation::And).into();
        let flat = |items: &[RValue]| items.iter().cloned().reduce(and).unwrap();
        for len in 2..=terms.len() {
            let terms = &terms[..len];
            let test = terms
                .iter()
                .cloned()
                .rev()
                .reduce(|right, left| and(left, right))
                .unwrap();
            let node: Statement = If::new(test, leaf(), Block::default()).into();
            let before = node.to_string();
            let mut expected = Vec::new();
            for k in 1..len {
                let (outer, inner) = terms.split_at(k);
                let wrap = |test, body| Statement::If(If::new(test, body, Block::default()));
                expected.push((flat(outer), wrap(flat(inner), leaf())));
                if inner.len() > 1 {
                    let nested = inner
                        .iter()
                        .rev()
                        .fold(leaf(), |body, part| Block(vec![wrap(part.clone(), body)]));
                    expected.push((flat(outer), nested.0.into_iter().next().unwrap()));
                }
            }
            for stop in 0..=expected.len() {
                let mut count = 0;
                let hit = first(&node, |window| {
                    let at = count;
                    count += 1;
                    assert_eq!(window.len(), 1);
                    assert_eq!(window[0].to_string(), expected[at].1.to_string());
                    (at == stop).then_some(at)
                });
                match expected.get(stop) {
                    None => assert!(hit.is_none()),
                    Some((outer, _)) => {
                        let (at, actual) = hit.unwrap();
                        assert_eq!(at, stop);
                        assert!(super::super::rvalue_exact_eq(&actual, outer));
                    }
                }
                assert_eq!(count, (stop + 1).min(expected.len()));
                assert_eq!(node.to_string(), before);
                assert_eq!(Arc::strong_count(&node.as_if().unwrap().then_block), 1);
            }
        }
    }
    #[test]
    fn a_real_else_or_a_single_test_has_no_splits() {
        let a = RValue::Global(Global::from("a"));
        let pair: RValue = Binary::new(a.clone(), a.clone(), BinaryOperation::And).into();
        for (condition, other) in [(a, Block::default()), (pair, leaf())] {
            let node = Statement::If(If::new(condition, leaf(), other));
            assert!(first::<()>(&node, |_| panic!("unreachable probe")).is_none());
        }
    }
}
