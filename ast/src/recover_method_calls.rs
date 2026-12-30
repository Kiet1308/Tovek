//! Restore method syntax before naming sees the receiver and the arguments.
//! A host may distinguish __namecall from a property read on userdata, so
//! only callers targeting ordinary method dispatch opt in to this pass.

use crate::{
    BinaryOperation, Block, Call, LValue, Literal, LocalRw, MethodCall, RValue, Select, Statement,
    Traverse, UnaryOperation, Upvalue, formatter::Formatter, functions,
};
use rustc_hash::{FxHashMap, FxHashSet};

// A lookup can call __index, which can rebind a captured local. The receiver
// and the arguments of NAMECALL must be stable across that lookup.
fn mutable_captures(root: &Block) -> FxHashSet<u64> {
    let mut captures = FxHashSet::default();
    let mut writes = FxHashSet::default();
    functions::each_ref(root, |body| {
        body.any_statement(&mut |statement| {
            functions::closures(statement, &mut |closure| {
                for upvalue in &closure.upvalues {
                    if let Upvalue::Ref(local) = upvalue {
                        captures.insert(local.stable_id());
                    }
                }
            });
            if !matches!(statement, Statement::Assign(assign) if assign.prefix) {
                statement.visit_local_writes(&mut |local| {
                    writes.insert(local.stable_id());
                    true
                });
            }
            false
        });
    });
    captures.retain(|id| writes.contains(id));
    captures
}

fn safe_arg(arg: &RValue, mutable: &FxHashSet<u64>, relaxed: bool) -> bool {
    match arg {
        // Luau's variadic argument pack belongs to this invocation.
        // A lookup cannot mutate its slots or change its arity.
        RValue::Literal(_) | RValue::VarArg(_) | RValue::Select(Select::VarArg(_)) => true,
        RValue::Local(local) => !mutable.contains(&local.stable_id()),
        // Constructing a literal does not run its body. A reference
        // still denotes the same cell after lookup. By-value captures
        // must be stable across a potential __index callback.
        RValue::Closure(c) => c.upvalues.iter().all(|uv| match uv {
            Upvalue::Copy(local) => !mutable.contains(&local.stable_id()),
            Upvalue::Ref(_) => true,
        }),
        RValue::Table(table) => table.0.iter().all(|(key, value)| {
            key.as_ref().is_none_or(|k| safe_arg(k, mutable, relaxed))
                && safe_arg(value, mutable, relaxed)
        }),
        RValue::Unary(unary) if unary.operation == UnaryOperation::Not => {
            safe_arg(&unary.value, mutable, relaxed)
        }
        RValue::Binary(binary)
            if matches!(binary.operation, BinaryOperation::And | BinaryOperation::Or) =>
        {
            safe_arg(&binary.left, mutable, relaxed) && safe_arg(&binary.right, mutable, relaxed)
        }
        // In relaxed readability mode (`!callee_after_arguments`), the property lookup
        // already precedes argument evaluation in bytecode; any argument expression is
        // order-identical once the receiver itself is not a mutable capture.
        _ if relaxed => true,
        _ => false,
    }
}

#[cfg(test)]
fn method(call: &mut Call, mutable: &FxHashSet<u64>) -> Option<MethodCall> {
    method_ex(call, mutable, false)
}

fn method_ex(call: &mut Call, mutable: &FxHashSet<u64>, relaxed: bool) -> Option<MethodCall> {
    if call.callee_after_arguments
        || call.builtin_fastcall.is_some()
        || call.group_callee
        || call.rebuilt.is_some()
        || call.reconstruction_event != 0
        || call.one_result
    {
        return None;
    }
    let RValue::Index(field) = &*call.value else {
        return None;
    };
    let (RValue::Local(receiver), RValue::Literal(Literal::String(key))) =
        (&*field.left, &*field.right)
    else {
        return None;
    };
    if !Formatter::<String>::is_valid_name(key)
        || mutable.contains(&receiver.stable_id())
        || !matches!(call.arguments.first(), Some(RValue::Local(first)) if first == receiver)
        || !call.arguments[1..]
            .iter()
            .all(|arg| safe_arg(arg, mutable, relaxed))
    {
        return None;
    }
    let name = std::str::from_utf8(key).ok()?.to_owned();
    let mut args = std::mem::take(&mut call.arguments);
    args.remove(0);
    Some(MethodCall {
        node_origin: call.node_origin.clone(),
        value: field.left.clone(),
        method: name,
        arguments: args,
    })
}

fn rewrite(block: &mut Block, mutable: &FxHashSet<u64>, relaxed: bool) {
    for statement in &mut block.0 {
        statement.traverse_rvalues(&mut |value| match value {
            RValue::Call(call) => {
                if let Some(method) = method_ex(call, mutable, relaxed) {
                    *value = RValue::MethodCall(method);
                }
            }
            RValue::Select(Select::Call(call)) => {
                if let Some(method) = method_ex(call, mutable, relaxed) {
                    *value = RValue::Select(Select::MethodCall(method));
                }
            }
            _ => {}
        });
        if let Statement::Call(call) = statement
            && let Some(method) = method_ex(call, mutable, relaxed)
        {
            *statement = Statement::MethodCall(method);
        }
        functions::child_blocks(statement, &mut |child| rewrite(child, mutable, relaxed));
    }
}

fn first_call(statement: &mut Statement) -> Option<&mut Call> {
    match statement {
        Statement::Call(call) => Some(call),
        Statement::Return(ret) => match ret.values.first_mut()? {
            RValue::Call(call) | RValue::Select(Select::Call(call)) => Some(call),
            _ => None,
        },
        Statement::Assign(target)
            if !target.compound
                && !target.parallel
                && target.left.iter().all(|left| matches!(left, LValue::Local(_))) =>
        {
            match target.right.first_mut()? {
                RValue::Call(call) | RValue::Select(Select::Call(call)) => Some(call),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Fold `local m = obj.Method; m(obj, ...)` into `obj.Method(obj, ...)` so the
/// subsequent rewrite converts it to `obj:Method(...)` in identical order.
fn inline_method_alias(
    previous: &Statement,
    next: &mut Statement,
    uses: &FxHashMap<u64, usize>,
    mutable: &FxHashSet<u64>,
) -> Option<()> {
    let Statement::Assign(assign) = previous else {
        return None;
    };
    let ([LValue::Local(alias)], [source @ RValue::Index(index)]) =
        (assign.left.as_slice(), assign.right.as_slice())
    else {
        return None;
    };
    if !assign.prefix
        || assign.compound
        || assign.parallel
        || alias.has_source_binding()
        || alias.preserve_binding()
        || mutable.contains(&alias.stable_id())
        || uses.get(&alias.stable_id()) != Some(&2)
    {
        return None;
    }
    let (RValue::Local(receiver), RValue::Literal(Literal::String(key))) =
        (&*index.left, &*index.right)
    else {
        return None;
    };
    if receiver == alias
        || mutable.contains(&receiver.stable_id())
        || !Formatter::<String>::is_valid_name(key)
    {
        return None;
    }
    let call = first_call(next)?;
    if call.callee_after_arguments
        || call.builtin_fastcall.is_some()
        || call.group_callee
        || call.rebuilt.is_some()
        || call.reconstruction_event != 0
        || call.one_result
        || !matches!(&*call.value, RValue::Local(callee) if callee == alias)
        || !matches!(call.arguments.first(), Some(RValue::Local(first)) if first == receiver)
    {
        return None;
    }
    *call.value = source.clone();
    Some(())
}

fn fold_method_aliases(
    block: &mut Block,
    uses: &FxHashMap<u64, usize>,
    mutable: &FxHashSet<u64>,
) {
    for statement in &block.0 {
        functions::child_blocks(statement, &mut |child| {
            fold_method_aliases(child, uses, mutable)
        });
    }
    let mut kept = 0;
    for i in 0..block.0.len() {
        let (left, right) = block.0.split_at_mut(i);
        if kept > 0
            && inline_method_alias(&left[kept - 1], &mut right[0], uses, mutable).is_some()
        {
            kept -= 1;
        }
        if kept != i {
            block.0.swap(kept, i);
        }
        kept += 1;
    }
    block.0.truncate(kept);
}

// A saved receiver read can disappear only if the next statement evaluates
// that receiver first and there is no other use anywhere in the function.
fn first_receiver(value: &mut RValue) -> Option<&mut RValue> {
    match value {
        RValue::Index(index) => first_receiver(&mut index.left),
        RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) => {
            Some(&mut call.value)
        }
        _ => None,
    }
}

fn inline_receiver(
    previous: &Statement,
    next: &mut Statement,
    uses: &FxHashMap<u64, usize>,
    mutable: &FxHashSet<u64>,
    fields: bool,
) -> Option<()> {
    let Statement::Assign(assign) = previous else {
        return None;
    };
    let ([LValue::Local(local)], [source]) = (assign.left.as_slice(), assign.right.as_slice())
    else {
        return None;
    };
    if !assign.prefix
        || assign.compound
        || assign.parallel
        || local.has_source_binding()
        || local.preserve_binding()
        || uses.get(&local.stable_id()) != Some(&2)
    {
        return None;
    }
    // A field expression may itself invoke a callback. Keep it only
    // as the first evaluation of the very next statement. In
    // particular this does not fold two independent property reads.
    match source {
        RValue::Global(_) => {}
        RValue::Index(index)
            if fields
                && index.left.as_local().is_some_and(|l| l != local)
                && matches!(&*index.right, RValue::Literal(Literal::String(_))) => {}
        _ => return None,
    }
    let receiver = match next {
        Statement::MethodCall(call) => &mut *call.value,
        Statement::Return(ret) => first_receiver(ret.values.first_mut()?)?,
        Statement::Assign(target) if !target.compound && target.left.iter().all(|left| match left {
            LValue::Local(_) | LValue::Global(_) => true,
            LValue::Index(index) => matches!(&*index.left, RValue::Local(base) if !mutable.contains(&base.stable_id()))
                && matches!(&*index.right, RValue::Literal(_)),
        }) => first_receiver(target.right.first_mut()?)?,
        _ => return None,
    };
    if !matches!(receiver, RValue::Local(owner) if owner == local) {
        return None;
    }
    *receiver = source.clone();
    Some(())
}

fn fold_receivers(
    block: &mut Block,
    uses: &FxHashMap<u64, usize>,
    mutable: &FxHashSet<u64>,
    fields: bool,
) {
    for statement in &block.0 {
        functions::child_blocks(statement, &mut |child| {
            fold_receivers(child, uses, mutable, fields)
        });
    }
    let mut kept = 0;
    for i in 0..block.0.len() {
        let (left, right) = block.0.split_at_mut(i);
        if kept > 0
            && inline_receiver(&left[kept - 1], &mut right[0], uses, mutable, fields).is_some()
        {
            kept -= 1;
        }
        if kept != i {
            block.0.swap(kept, i);
        }
        kept += 1;
    }
    block.0.truncate(kept);
}

pub fn recover_method_calls(root: &mut Block) {
    recover(root, false, false);
}

/// Keep property reads available to naming before folding their
/// single-use aliases into the receiver of the next statement.
pub fn finish_method_calls(root: &mut Block) {
    recover(root, true, false);
}

/// Relaxed readability mode (`--recover-method-calls --no-group-builtins`):
/// also converts calls with arbitrary post-lookup arguments and single-use
/// adjacent `local m = obj.Method; m(obj, ...)` aliases.
pub fn finish_method_calls_relaxed(root: &mut Block) {
    recover(root, true, true);
}

fn recover(root: &mut Block, fields: bool, relaxed: bool) {
    let mutable = mutable_captures(root);
    functions::each(root, |block, _| {
        let count_uses = |block: &Block| {
            let mut uses = FxHashMap::default();
            block.any_statement(&mut |statement| {
                let mut count = |local: &crate::RcLocal| {
                    *uses.entry(local.stable_id()).or_insert(0) += 1;
                    true
                };
                statement.visit_local_reads(&mut count);
                statement.visit_local_writes(&mut count);
                false
            });
            uses
        };
        if relaxed {
            let uses = count_uses(block);
            fold_method_aliases(block, &uses, &mutable);
        }
        rewrite(block, &mutable, relaxed);
        let uses = count_uses(block);
        fold_receivers(block, &uses, &mutable, fields);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Assign, Closure, Function, Global, Index, Local, RcLocal, Return};
    use by_address::ByAddress;
    use parking_lot::Mutex;
    use triomphe::Arc;

    fn local(name: &str) -> RcLocal {
        RcLocal::new(Local::new(Some(name.to_owned())))
    }

    fn text(value: &str) -> RValue {
        Literal::String(value.as_bytes().to_vec()).into()
    }

    fn call(owner: RValue, key: &str, args: Vec<RValue>) -> Call {
        Call::new(Index::new(owner, text(key)).into(), args)
    }

    fn declaration(owner: &RcLocal) -> Statement {
        let mut assign = Assign::new(
            vec![owner.clone().into()],
            vec![Global::from("game").into()],
        );
        assign.prefix = true;
        assign.into()
    }

    #[test]
    fn single_lookup_and_scalar_result_survive_nested_access() {
        let owner = local("root");
        let lookup = call(
            owner.clone().into(),
            "GetService",
            vec![owner.clone().into(), text("Players")],
        );
        let field = Index::new(Select::Call(lookup).into(), text("LocalPlayer"));
        let mut block = Block(vec![
            declaration(&owner),
            Return::new(vec![field.into()]).into(),
        ]);
        recover_method_calls(&mut block);
        assert_eq!(
            block.to_string().trim(),
            r#"return game:GetService("Players").LocalPlayer"#
        );
        let once = block.clone();
        recover_method_calls(&mut block);
        assert_eq!(block, once);
    }

    #[test]
    fn event_callback_uses_one_property_lookup_and_preserves_snapshot_order() {
        let signal = local("signal");
        let clock = local("clock");
        let value = local("current");
        let mut statement = declaration(&signal);
        statement.as_assign_mut().unwrap().right[0] =
            Index::new(clock.into(), text("Event")).into();
        let callback = Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(Function::default()))),
            upvalues: vec![Upvalue::Copy(value.clone())],
        };
        let connect = call(
            signal.clone().into(),
            "Connect",
            vec![signal.into(), callback.into()],
        );
        let mut snapshot = connect.clone();
        assert!(method(&mut snapshot, &[value.stable_id()].into_iter().collect()).is_none());
        let mut root = Block(vec![statement, connect.into()]);
        recover_method_calls(&mut root);
        assert_eq!(root.0.len(), 2);
        finish_method_calls(&mut root);
        let source = root.to_string();
        assert_eq!(source.matches("clock.Event").count(), 1);
        assert!(
            source.starts_with("clock.Event:Connect(function("),
            "{source}"
        );
    }

    #[test]
    fn distinct_result_widths_and_a_reused_receiver() {
        let object = local("obj");
        let read = || call(object.clone().into(), "read", vec![object.clone().into()]);
        let mut block = Block(vec![
            declaration(&object),
            read().into(),
            Return::new(vec![Select::Call(read()).into(), read().into()]).into(),
        ]);
        recover_method_calls(&mut block);
        assert!(matches!(
            block.0.as_slice(),
            [
                Statement::Assign(_),
                Statement::MethodCall(_),
                Statement::Return(_)
            ]
        ));
        let result = block.0[2].as_return().unwrap();
        assert!(matches!(
            &result.values[..],
            [RValue::Select(Select::MethodCall(_)), RValue::MethodCall(_)]
        ));
    }

    #[test]
    fn forwarding_varargs_preserves_open_and_scalar_arguments() {
        let receiver: RValue = local("stream").into();
        for pack in [
            RValue::VarArg(crate::VarArg),
            RValue::Select(Select::VarArg(crate::VarArg)),
        ] {
            let mut candidate = call(
                receiver.clone(),
                "read",
                vec![receiver.clone(), pack.clone()],
            );
            let converted = method(&mut candidate, &FxHashSet::default()).unwrap();
            assert_eq!(converted.arguments, vec![pack]);
        }
    }

    #[test]
    fn rejects_changed_identity_order_and_invalid_identifiers() {
        let a: RValue = local("obj").into();
        let b: RValue = local("obj").into();
        let global: RValue = Global::from("root").into();
        let indexed: RValue = Index::new(a.clone(), text("current")).into();
        let mut grouped = call(a.clone(), "run", vec![a.clone()]);
        grouped.group_callee = true;
        let mut reordered = call(a.clone(), "run", vec![a.clone()]);
        reordered.callee_after_arguments = true;
        for mut candidate in [
            call(a.clone(), "run", vec![b]),
            call(a.clone(), "run", vec![]),
            call(a.clone(), "end", vec![a.clone()]),
            call(a.clone(), "a-b", vec![a.clone()]),
            call(
                a.clone(),
                "run",
                vec![a.clone(), Call::new(global.clone(), vec![]).into()],
            ),
            call(a.clone(), "run", vec![a.clone(), indexed.clone()]),
            call(global.clone(), "read", vec![global]),
            call(indexed.clone(), "read", vec![indexed]),
            grouped,
            reordered,
        ] {
            let initial = candidate.clone();
            assert!(method(&mut candidate, &FxHashSet::default()).is_none());
            assert_eq!(candidate, initial);
        }
    }

    #[test]
    fn a_lookup_may_assign_a_captured_receiver_or_argument() {
        for receiver in [true, false] {
            let owner = local("owner");
            let value = local("value");
            let cell = if receiver { &owner } else { &value };
            let store = Assign::new(vec![cell.clone().into()], vec![text("changed")]);
            let setter = Closure {
                node_origin: Default::default(),
                function: ByAddress(Arc::new(Mutex::new(Function {
                    body: Block(vec![store.into()]),
                    ..Default::default()
                }))),
                upvalues: vec![Upvalue::Ref(cell.clone())],
            };
            let publish = Assign::new(vec![Global::from("assign").into()], vec![setter.into()]);
            let read = call(
                owner.clone().into(),
                "read",
                vec![owner.into(), value.into()],
            );
            let mut block = Block(vec![publish.into(), read.into()]);
            recover_method_calls(&mut block);
            assert!(matches!(&block.0[1], Statement::Call(_)));
        }
    }

    #[test]
    fn table_args_and_relaxed_aliases_recover_method_calls() {
        let owner = local("panel");
        let tbl = RValue::Table(crate::Table::new(vec![
            (Some(text("Title")), text("Boss")),
            (Some(text("Content")), text("Off")),
        ]));
        let add_para = call(
            owner.clone().into(),
            "AddParagraph",
            vec![owner.clone().into(), tbl],
        );
        let mut block = Block(vec![add_para.into()]);
        recover_method_calls(&mut block);
        assert!(block.to_string().contains(r#"panel:AddParagraph({"#), "{block}");

        let alias = local("invoke");
        let remote = local("comm");
        let mut decl = Assign::new(
            vec![alias.clone().into()],
            vec![Index::new(remote.clone().into(), text("InvokeServer")).into()],
        );
        decl.prefix = true;
        let call_alias = Call::new(
            alias.into(),
            vec![remote.into(), Call::new(Global::from("GetArg").into(), vec![]).into()],
        );
        let mut relaxed_block = Block(vec![decl.into(), call_alias.into()]);
        finish_method_calls_relaxed(&mut relaxed_block);
        assert_eq!(relaxed_block.to_string().trim(), "comm:InvokeServer(GetArg())");
    }
}
