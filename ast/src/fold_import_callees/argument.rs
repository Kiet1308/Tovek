//! `local f = api; local p = lookup(); f(p.key)` can recover the call
//! without moving either lookup. Only follow the left spine of the first
//! argument. An index key, another argument, or a conditional operand can
//! have an earlier effect and is not a candidate.
use super::{LValue, RValue, RcLocal, Select, Statement};
use crate::{Call, deinline_safety::CaptureSafety};

fn direct(statement: &mut Statement) -> Option<&mut Call> {
    let values = match statement {
        Statement::Call(call) => return Some(call),
        Statement::Assign(assign)
            if !assign.compound
                && !assign.parallel
                && assign
                    .left
                    .iter()
                    .all(|left| matches!(left, LValue::Local(_))) =>
        {
            &mut assign.right
        }
        Statement::Return(ret) => &mut ret.values,
        _ => return None,
    };
    match &mut values[..] {
        [RValue::Call(call) | RValue::Select(Select::Call(call))] => Some(call),
        _ => None,
    }
}

pub(super) fn restore(
    stmts: &mut [Statement],
    alias: &RcLocal,
    path: &RValue,
    facts: &CaptureSafety,
    ordered: bool,
) -> bool {
    let Some((Statement::Assign(init), rest)) = stmts.split_first_mut() else {
        return false;
    };
    let ([LValue::Local(temp)], [value]) = (&init.left[..], &init.right[..]) else {
        return false;
    };
    if !init.prefix
        || init.compound
        || init.parallel
        || temp == alias
        || temp.preserve_binding()
        || alias.preserve_binding()
        || !facts.uncaptured(temp)
        || !facts.uncaptured(alias)
        || !matches!(
            value,
            RValue::Call(_)
                | RValue::MethodCall(_)
                | RValue::Select(Select::Call(_) | Select::MethodCall(_))
        )
        || !crate::deinline::reads_once(rest, temp)
        || crate::deinline::block_writes_local(rest, temp)
    {
        return false;
    }
    let Some(call) = rest.first_mut().and_then(direct) else {
        return false;
    };
    if call.value.as_local() != Some(alias)
        || call.rebuilt.is_some()
        || call.builtin_fastcall.is_some()
    {
        return false;
    }
    let Some(RValue::Index(first)) = call.arguments.first_mut() else {
        return false;
    };
    let mut base = &mut *first.left;
    while let RValue::Index(index) = base {
        base = &mut *index.left;
    }
    if base.as_local() != Some(temp) {
        return false;
    }
    let mut moved = crate::single_value(init.right.pop().unwrap());
    crate::node_origins::inlined(&mut moved);
    *base = moved;
    *call.value = path.clone();
    // An ungrouped builtin could compile to FASTCALL, delaying its
    // fallback lookup until after the effectful argument.
    call.group_callee |= ordered && crate::preserve_builtin_calls::fast_builtin_path(path);
    true
}

/// The callee was fetched first and the next statement evaluates the
/// call directly. Grouping prevents the compiler from moving that read.
pub(super) fn grouped(statement: &mut Statement, alias: &RcLocal, path: &RValue) -> bool {
    if alias.preserve_binding() || !crate::preserve_builtin_calls::fast_builtin_path(path) {
        return false;
    }
    let Some(call) = direct(statement) else {
        return false;
    };
    if call.value.as_local() != Some(alias)
        || call.builtin_fastcall.is_some()
        || call.rebuilt.is_some()
    {
        return false;
    }
    *call.value = path.clone();
    call.group_callee = true;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Assign, Block, Global, Index, Literal, Local, Return};

    fn local(name: &str) -> RcLocal {
        RcLocal::new(Local::new(Some(name.into())))
    }
    fn binding(id: &RcLocal, value: RValue) -> Statement {
        let mut assign = Assign::new(vec![id.clone().into()], vec![value]);
        assign.prefix = true;
        assign.into()
    }
    fn key(s: &str) -> RValue {
        Literal::String(s.as_bytes().to_vec()).into()
    }

    #[test]
    fn ordered_lookups_only_inline_the_base_of_the_first_argument() {
        for case in [
            "direct",
            "builtin",
            "separate",
            "second",
            "key",
            "reused",
            "write",
            "recorded",
            "lhs",
            "reused_callee",
        ] {
            let saved = local("saved");
            let item = local("item");
            let callee = if case == "builtin" {
                Index::new(Global::from("math").into(), key("abs")).into()
            } else {
                Global::from("require").into()
            };
            let mut body = Block(vec![
                binding(&saved, callee),
                binding(
                    &item,
                    Call::new(Global::from("lookup").into(), vec![]).into(),
                ),
            ]);
            if case == "recorded" {
                item.0.lock().4.declared = true;
            }
            if case == "separate" {
                body.push(Call::new(Global::from("before").into(), vec![]).into());
            }
            let field = if case == "key" {
                Index::new(Global::from("map").into(), item.clone().into()).into()
            } else {
                Index::new(item.clone().into(), key("field")).into()
            };
            let mut args = vec![field];
            match case {
                "second" => args.insert(0, Call::new(Global::from("first").into(), vec![]).into()),
                "reused" => args.push(item.clone().into()),
                "reused_callee" => args.push(saved.clone().into()),
                _ => {}
            }
            let value = Call::new(saved.clone().into(), args);
            if case == "lhs" {
                let index = Index::new(Global::from("out").into(), key("x"));
                body.push(Assign::new(vec![index.into()], vec![value.into()]).into());
            } else if case == "write" {
                body.push(value.into());
                body.push(Assign::new(vec![item.into()], vec![Literal::Nil.into()]).into());
            } else {
                body.push(Return::new(vec![value.into()]).into());
            }
            let before = body.to_string();
            crate::fold_import_callees::fold_ordered_import_callees(&mut body);
            let expected = match case {
                "direct" => "return require(lookup().field)",
                "builtin" => "return (math.abs)(lookup().field)",
                _ => &before,
            };
            assert_eq!(body.to_string(), expected, "{case}");
        }
    }
}
