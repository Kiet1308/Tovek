//! Preserve the order of reads that recompilation can otherwise reverse.
//! Luau may inline an immediately invoked closure at O2. An upvalue read
//! in that body then becomes a register operand, fetched *after* a call
//! on its right. A fallback import can move in the opposite direction
//! when compiled without FASTCALL. Snapshot only a leading operand, with
//! no branch, store, open result or observable operand in front of it.

use crate::{
    Assign, Block, Call, LValue, Literal, Local, RValue, RcLocal, Select, Statement, Upvalue,
    deinline_safety::CaptureSafety,
    effects::may_write_capture,
    local_producers::{Ledger, Pass, Role},
    lower_conditionals::{local_rewrite_frame, prepare_local_rewrite},
};
use rustc_hash::FxHashSet;

fn first_call(statement: &Statement) -> Option<&Call> {
    let value = match statement {
        Statement::Call(call) => return Some(call),
        Statement::Return(ret) => ret.values.first()?,
        Statement::Assign(a) if a.left.iter().all(|l| matches!(l, LValue::Local(_))) => {
            a.right.first()?
        }
        _ => return None,
    };
    match value {
        RValue::Call(call) | RValue::Select(Select::Call(call)) => Some(call),
        _ => None,
    }
}

// With debug names Luau can leave an immediately called closure in its
// own declaration. The next compilation may inline it just as it would
// a literal callee. Match by binding identity and skip inferred copies.
fn named_callee<'a>(previous: &'a Statement, call: &Call) -> Option<&'a crate::Closure> {
    let Statement::Assign(a) = previous else {
        return None;
    };
    let ([LValue::Local(name)], [RValue::Closure(closure)]) = (&a.left[..], &a.right[..]) else {
        return None;
    };
    (!a.parallel
        && !a.compound
        && !call.is_inferred()
        && call.value.as_local() == Some(name)
        && closure
            .upvalues
            .iter()
            .any(|up| matches!(up, Upvalue::Ref(_))))
    .then_some(closure)
}

fn possible(block: &Block) -> bool {
    block.0.iter().enumerate().any(|(index, statement)| {
        let Some(call) = first_call(statement) else {
            return false;
        };
        matches!(&*call.value,RValue::Closure(c) if !c.upvalues.is_empty())
            || index > 0 && named_callee(&block[index - 1], call).is_some()
            || call.callee_after_arguments
                && matches!(
                    call.arguments.first(),
                    Some(RValue::Local(_) | RValue::Call(_) | RValue::Select(Select::Call(_)))
                )
    })
}

struct Temps {
    reserved: FxHashSet<String>,
    next: usize,
    ledger: Ledger,
}

impl Temps {
    fn save(&mut self, prefix: &mut Vec<Statement>, value: &mut RValue, stem: &str) {
        let name = loop {
            self.next += 1;
            let name = format!("{stem}{}", self.next);
            if self.reserved.insert(name.clone()) {
                break name;
            }
        };
        let local = RcLocal::new(Local::new(Some(name)));
        local.0.lock().4.declared = true;
        self.ledger.record(&local, Role::EvaluationSnapshot);
        let saved = std::mem::replace(value, local.clone().into());
        let mut declaration = Assign::new(vec![local.into()], vec![saved]);
        declaration.prefix = true;
        prefix.push(declaration.into());
    }
}

fn local_or_literal(value: &RValue) -> bool {
    matches!(
        value,
        RValue::Local(_)
            | RValue::Literal(
                Literal::String(_) | Literal::Nil | Literal::Boolean(_) | Literal::Number(_)
            )
    )
}

fn immediate(closure: &crate::Closure, safety: &CaptureSafety, temps: &mut Temps) {
    let captured = |value: &RValue| {
        matches!(value,RValue::Local(local) if safety.closure_written(local)
        && closure.upvalues.iter().any(|uv|matches!(uv,Upvalue::Ref(cell) if cell==local)))
    };
    let mut function = closure.function.0.lock();
    if function.body.0.len() != 1
        || local_rewrite_frame(&function.body, &function.parameters, 1).headroom < 2
    {
        return;
    }
    let mut prefix = Vec::new();
    match &mut function.body.0[0] {
        Statement::Assign(store)
            if !store.parallel
                && !store.compound
                && store.left.len() == 1
                && store.right.len() == 1
                && may_write_capture(&store.right[0]) =>
        {
            let LValue::Index(index) = &mut store.left[0] else {
                return;
            };
            if !local_or_literal(&index.left) || !local_or_literal(&index.right) {
                return;
            }
            if captured(&index.left) {
                temps.save(&mut prefix, &mut index.left, "receiver");
            }
            if captured(&index.right) {
                temps.save(&mut prefix, &mut index.right, "key");
            }
        }
        Statement::Return(ret) if ret.values.len() == 1 => match &mut ret.values[0] {
            RValue::Table(table) if table.0.len() == 1 => {
                let (key, value) = &mut table.0[0];
                if let Some(key) = key
                    && captured(key)
                    && may_write_capture(value)
                {
                    temps.save(&mut prefix, key, "key");
                }
            }
            RValue::Binary(binary)
                if captured(&binary.left)
                    && may_write_capture(&binary.right)
                    && !matches!(
                        binary.operation,
                        crate::BinaryOperation::And | crate::BinaryOperation::Or
                    ) =>
            {
                temps.save(&mut prefix, &mut binary.left, "operand");
            }
            RValue::Index(index) if captured(&index.left) && may_write_capture(&index.right) => {
                temps.save(&mut prefix, &mut index.left, "receiver");
            }
            RValue::MethodCall(method) | RValue::Select(Select::MethodCall(method))
                if captured(&method.value) && method.arguments.iter().any(may_write_capture) =>
            {
                temps.save(&mut prefix, &mut method.value, "receiver");
            }
            RValue::Call(inner) | RValue::Select(Select::Call(inner))
                if inner.arguments.first().is_some_and(captured)
                    && inner.arguments[1..].iter().any(may_write_capture) =>
            {
                // An ordinary call evaluates a non-trivial callee first.
                if !inner.callee_after_arguments
                    && (!matches!(&*inner.value, RValue::Local(_)) || captured(&inner.value))
                {
                    temps.save(&mut prefix, &mut inner.value, "callee");
                    inner.group_callee = true;
                }
                temps.save(&mut prefix, &mut inner.arguments[0], "operand");
            }
            _ => {}
        },
        _ => {}
    }
    if !prefix.is_empty() {
        function.body.0.splice(0..0, prefix);
    }
}

fn late(call: &Call, safety: &CaptureSafety, users: &FxHashSet<u64>) -> bool {
    if !call.callee_after_arguments
        || call.arguments.is_empty()
        || !matches!(&*call.value, RValue::Index(_) | RValue::Global(_))
    {
        return false;
    }
    if !call.arguments[1..]
        .iter()
        .all(|v| local_or_literal(v) && !matches!(v,RValue::Local(l) if safety.closure_written(l)))
    {
        return false;
    }
    let keep = |argument: &Call| {
        call.first_argument_saved
            || matches!(&*argument.value, RValue::Local(local) if users.contains(&local.stable_id()))
    };
    match &call.arguments[0] {
        RValue::Local(local) => safety.closure_written(local),
        RValue::Call(inner) => call.arguments.len() > 1 && keep(inner),
        RValue::Select(Select::Call(inner)) => keep(inner),
        _ => false,
    }
}

/// Run after expression motion, before the final naming graph and width
/// pass. Each generated binding is accounted for independently of SSA.
pub fn protect_reads(body: &mut Block, stable_libraries: bool) -> Option<Pass> {
    if !crate::functions::any(body, possible) {
        return None;
    }
    let inventory = prepare_local_rewrite(body, possible).ok()??;
    let safety = CaptureSafety::writes_for_read_timing(body);
    if !safety.complete() {
        return None;
    }
    let users = safety.mutable_capture_users();
    let mut temps = Temps {
        reserved: inventory.reserved,
        next: 0,
        ledger: Default::default(),
    };
    crate::functions::each(body, |block, params| {
        let mut room = None;
        let mut index = 0;
        while index < block.0.len() {
            let Some(call) = first_call(&block.0[index]) else {
                index += 1;
                continue;
            };
            if let RValue::Closure(closure) = &*call.value {
                immediate(closure, &safety, &mut temps);
            } else if index > 0
                && let Some(closure) = named_callee(&block[index - 1], call)
            {
                immediate(closure, &safety, &mut temps);
            }
            if !stable_libraries && late(call, &safety, &users) {
                let remaining =
                    room.get_or_insert_with(|| local_rewrite_frame(block, params, 1).headroom);
                if *remaining == 0 {
                    break;
                }
                let call = match &mut block.0[index] {
                    Statement::Call(call) => call,
                    statement => {
                        let value = match statement {
                            Statement::Return(ret) => &mut ret.values[0],
                            Statement::Assign(assign) => &mut assign.right[0],
                            _ => unreachable!(),
                        };
                        let (RValue::Call(call) | RValue::Select(Select::Call(call))) = value
                        else {
                            unreachable!()
                        };
                        call
                    }
                };
                let mut prefix = Vec::with_capacity(1);
                temps.save(&mut prefix, &mut call.arguments[0], "argument");
                block.0.insert(index, prefix.pop().unwrap());
                *remaining -= 1;
                index += 1;
            }
            index += 1;
        }
    });
    let count = temps.ledger.records.len() + temps.ledger.omitted_records;
    (count != 0).then_some(Pass {
        pass: "evaluation_order",
        rewrite_model: "leading-evaluation-snapshots-v1",
        introduced_locals: count,
        ledger: temps.ledger,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Global, Return};

    fn inner() -> Call {
        Call::new(Global::from("read").into(), Vec::new())
    }

    fn fast(arguments: Vec<RValue>) -> Call {
        let mut outer = Call::new(Global::from("assert").into(), arguments);
        outer.callee_after_arguments = true;
        outer.first_argument_saved = true;
        outer
    }

    fn fixed() -> RValue {
        RValue::Select(Select::Call(inner()))
    }

    fn returning(call: Call) -> Statement {
        Return::new(vec![RValue::Call(call)]).into()
    }

    #[test]
    fn a_named_immediate_use_protects_the_read_before_a_call_only_with_matching_capture_evidence() {
        use crate::{Binary, BinaryOperation, Closure, Function};
        use by_address::ByAddress;
        use parking_lot::Mutex;
        use triomphe::Arc;
        fn bind(name: &RcLocal, value: RValue) -> Statement {
            let mut a = Assign::new(vec![name.clone().into()], vec![value]);
            a.prefix = true;
            a.into()
        }
        for case in [
            "read",
            "no_writer",
            "gap",
            "other",
            "copy",
            "rebuilt",
            "pure",
            "many",
        ] {
            let local = |name: &str| RcLocal::new(Local::new(Some(name.into())));
            let (cell, writer, reader) = (local("cell"), local("writer"), local("reader"));
            let closure = |body: Block, by_ref| Closure {
                node_origin: Default::default(),
                function: ByAddress(Arc::new(Mutex::new(Function {
                    body,
                    ..Default::default()
                }))),
                upvalues: vec![if by_ref {
                    Upvalue::Ref(cell.clone())
                } else {
                    Upvalue::Copy(cell.clone())
                }],
            };
            let mut body = Block(vec![bind(&cell, Literal::Number(10.0).into())]);
            if case != "no_writer" {
                let change = Assign::new(
                    vec![cell.clone().into()],
                    vec![Literal::Number(20.0).into()],
                );
                body.push(bind(
                    &writer,
                    closure(Block(vec![change.into()]), true).into(),
                ));
            }
            let after = if case == "pure" {
                Literal::Number(2.0).into()
            } else {
                Call::new(Global::from("invoke").into(), vec![writer.clone().into()]).into()
            };
            let expr = Binary::new(cell.clone().into(), after, BinaryOperation::Add);
            let mut reads = Block(vec![Return::new(vec![expr.into()]).into()]);
            if case == "many" {
                reads.insert(0, inner().into());
            }
            body.push(bind(&reader, closure(reads, case != "copy").into()));
            if case == "gap" {
                body.push(inner().into());
            }
            let id = if case == "other" {
                local("reader")
            } else {
                reader
            };
            let mut call = Call::new(id.into(), vec![]);
            if case == "rebuilt" {
                call = call.reconstructed(crate::call_origins::Kind::StatementDeinline);
            }
            body.push(returning(call));
            let before = body.to_string();
            let report = protect_reads(&mut body, false);
            if case == "read" {
                let pass = report.unwrap();
                assert_eq!(pass.introduced_locals, 1);
                assert_eq!(pass.ledger.records.len(), 1);
                assert!(body.to_string().contains("local operand1 = cell"));
                let first = body.to_string();
                assert!(protect_reads(&mut body, false).is_none());
                assert_eq!(first, body.to_string());
            } else {
                assert!(report.is_none(), "{case}: {body}");
                assert_eq!(before, body.to_string());
            }
        }
    }

    #[test]
    fn open_tails_and_intervening_effects_remain_in_place() {
        let mut early = fast(vec![fixed()]);
        early.callee_after_arguments = false;
        let mut no_saved_operand = fast(vec![fixed()]);
        no_saved_operand.first_argument_saved = false;
        let mut cases = vec![
            returning(fast(vec![RValue::Call(inner())])),
            returning(fast(vec![fixed(), inner().into()])),
            returning(early),
            returning(no_saved_operand),
            Return::new(vec![inner().into(), fast(vec![fixed()]).into()]).into(),
        ];
        for statement in cases.drain(..) {
            let mut body = Block(vec![statement]);
            let original = body.to_string();
            assert!(protect_reads(&mut body, false).is_none(), "{original}");
            assert_eq!(body.to_string(), original);
        }
    }

    #[test]
    fn snapshot_names_avoid_globals_and_do_not_repeat_on_a_second_pass() {
        let mut body = Block(vec![
            Call::new(Global::from("argument1").into(), vec![]).into(),
            returning(fast(vec![fixed()])),
        ]);
        assert!(protect_reads(&mut body, true).is_none());
        let pass = protect_reads(&mut body, false).unwrap();
        assert_eq!(pass.introduced_locals, 1);
        let source = body.to_string();
        assert!(source.contains("local argument2 = "), "{source}");
        assert!(source.contains("return assert(argument2)"), "{source}");
        assert!(protect_reads(&mut body, false).is_none());
        assert_eq!(source, body.to_string());
    }

    #[test]
    fn pressure_counts_every_inserted_local_once() {
        let mut body = Block(
            (0..191)
                .map(|_| {
                    let mut declaration =
                        Assign::new(vec![RcLocal::default().into()], vec![Literal::Nil.into()]);
                    declaration.prefix = true;
                    declaration.into()
                })
                .collect(),
        );
        body.0.push(fast(vec![fixed()]).into());
        body.0.push(returning(fast(vec![fixed()])));
        assert_eq!(
            protect_reads(&mut body, false).unwrap().introduced_locals,
            1
        );
        assert!(protect_reads(&mut body, false).is_none());
        assert_eq!(body.0.len(), 194);
    }
}
