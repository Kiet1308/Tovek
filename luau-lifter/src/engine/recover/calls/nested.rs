//! A closure-bearing helper may be specialized by an omitted argument.
//! The VM proof fixes the nested prototype and capture modes. A second
//! replay on the current AST compares each capture's actual value, the
//! recursive slot, evaluation order and the returned allocation.

use crate::{
    deserializer::chunk::Chunk,
    engine::{analysis, facts::Facts, ir::*},
};
use ast::{
    BinaryOperation as Binary, Block, LValue, Literal, RValue, RcLocal, Select, Statement, Upvalue,
};
use rustc_hash::{FxHashMap, FxHashSet};

#[derive(Debug, PartialEq, Eq)]
struct Nested {
    child: ProtoId,
    recursive: Vec<bool>,
}

fn nested(chunk: &Chunk<'_>, proto: ProtoId) -> Option<Nested> {
    let f = chunk.functions.get(proto.index())?;
    if f.instructions.len() > 128 || f.is_vararg {
        return None;
    }
    let ir = analysis::build(proto, f).ok()?;
    let [site] = ir.closures.as_slice() else {
        return None;
    };
    if site.shared_constant || site.captures.len() > 16 {
        return None;
    }
    let id = ir.op(site.op).closure?;
    if ir.closures[id.index()].op != site.op {
        return None;
    }
    let recursive = ir.captures[site.captures.indices()]
        .iter()
        .map(|capture| {
            let Capture::Value(value) = capture else {
                return None;
            };
            Some(ir.value(*value).definition == Definition::Result(site.op))
        })
        .collect::<Option<_>>()?;
    Some(Nested {
        child: site.child,
        recursive,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Value {
    Input,
    Nil,
    Bool(bool),
    Number(u64),
    Bytes(Vec<u8>),
    Result(usize),
    SelfReference,
}

impl Value {
    fn known_truth(&self) -> Option<bool> {
        match self {
            Self::Nil => Some(false),
            Self::Bool(b) => Some(*b),
            Self::Number(_) | Self::Bytes(_) => Some(true),
            _ => None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Event {
    Global(Vec<u8>),
    Index(Value, Value),
    Length(Value),
    Invoke {
        callee: Value,
        args: Vec<Value>,
        discard: bool,
    },
    Closure(ProtoId, Vec<Value>),
    Return(Value),
}

struct Replay<'a> {
    nested: &'a Nested,
    locals: FxHashMap<RcLocal, Value>,
    events: Vec<Event>,
    fuel: usize,
}

impl Replay<'_> {
    fn push(&mut self, event: Event) -> Value {
        let result = Value::Result(self.events.len());
        self.events.push(event);
        result
    }

    fn call(&mut self, call: &ast::Call, discard: bool) -> Option<Value> {
        // Only the standard-library profile admits this reduction.
        if matches!(&*call.value, RValue::Global(global) if global.0 == b"type")
            && call.builtin_fastcall == Some((40, 2))
            && !call.group_callee
            && !discard
            && let [RValue::Local(local)] = call.arguments.as_slice()
            && self.locals.get(local) == Some(&Value::Nil)
        {
            return Some(Value::Bytes(b"nil".to_vec()));
        }
        if call.builtin_fastcall.is_some()
            || call.callee_after_arguments
            || call.group_callee
            || call.rebuilt.is_some()
            || call.arguments.len() > 12
            || matches!(
                call.arguments.last(),
                Some(RValue::Call(_) | RValue::MethodCall(_) | RValue::VarArg(_))
            )
        {
            return None;
        }
        let callee = self.expr(&call.value)?;
        let args = call
            .arguments
            .iter()
            .map(|arg| self.expr(arg))
            .collect::<Option<_>>()?;
        Some(self.push(Event::Invoke {
            callee,
            args,
            discard,
        }))
    }

    fn expr(&mut self, expr: &RValue) -> Option<Value> {
        self.fuel = self.fuel.checked_sub(1)?;
        Some(match expr {
            RValue::Local(local) => self.locals.get(local)?.clone(),
            RValue::Literal(Literal::Number(n)) if n.is_finite() => Value::Number(n.to_bits()),
            RValue::Literal(Literal::String(s)) if s.len() <= 256 => Value::Bytes(s.clone()),
            RValue::Literal(Literal::Boolean(b)) => Value::Bool(*b),
            RValue::Literal(Literal::Nil) => Value::Nil,
            RValue::Global(global) if global.0.len() <= 256 => {
                self.push(Event::Global(global.0.clone()))
            }
            RValue::Index(index) => {
                let left = self.expr(&index.left)?;
                let right = self.expr(&index.right)?;
                self.push(Event::Index(left, right))
            }
            RValue::Unary(unary) if unary.operation == ast::UnaryOperation::Length => {
                let value = self.expr(&unary.value)?;
                self.push(Event::Length(value))
            }
            RValue::Select(Select::Call(call)) | RValue::Call(call) => self.call(call, false)?,
            RValue::Binary(binary) => {
                let left = self.expr(&binary.left)?;
                match binary.operation {
                    Binary::And | Binary::Or => {
                        if left.known_truth()? == (binary.operation == Binary::Or) {
                            left
                        } else {
                            self.expr(&binary.right)?
                        }
                    }
                    Binary::Equal | Binary::NotEqual => {
                        let Value::Bytes(lhs) = left else { return None };
                        let Value::Bytes(rhs) = self.expr(&binary.right)? else {
                            return None;
                        };
                        Value::Bool((lhs == rhs) == (binary.operation == Binary::Equal))
                    }
                    _ => return None,
                }
            }
            RValue::IfExpression(select) => {
                let condition = self.expr(&select.condition)?.known_truth()?;
                self.expr(if condition {
                    &select.then_value
                } else {
                    &select.else_value
                })?
            }
            _ => return None,
        })
    }

    fn constructor(&mut self, binder: &RcLocal, closure: &ast::Closure) -> Option<Value> {
        if closure.function.lock().bytecode_proto_id? != self.nested.child.index()
            || closure.upvalues.len() != self.nested.recursive.len()
        {
            return None;
        }
        let mut captures = Vec::new();
        for (capture, &recursive) in closure.upvalues.iter().zip(&self.nested.recursive) {
            let Upvalue::Copy(local) = capture else {
                return None;
            };
            if (local == binder) != recursive {
                return None;
            }
            captures.push(if recursive {
                Value::SelfReference
            } else {
                self.locals.get(local)?.clone()
            });
        }
        Some(self.push(Event::Closure(self.nested.child, captures)))
    }

    fn run(items: &[Statement], inputs: &[RcLocal], nested: &Nested) -> Option<Vec<Event>> {
        if !(1..=2).contains(&inputs.len()) || items.len() > 24 {
            return None;
        }
        let mut state = Replay {
            nested,
            locals: FxHashMap::default(),
            events: vec![],
            fuel: 128,
        };
        state.locals.insert(inputs[0].clone(), Value::Input);
        if let Some(missing) = inputs.get(1) {
            state.locals.insert(missing.clone(), Value::Nil);
        }
        // LocalDeclarer may split a recursive function into an empty local
        // followed immediately by its closure assignment. Nothing may read
        // or observe that local between declaration and initialization.
        let mut declared = None;
        for (i, item) in items.iter().enumerate() {
            let pending = declared.take();
            match item {
                Statement::Assign(assign)
                    if assign.prefix && assign.right.is_empty() && pending.is_none() =>
                {
                    let [LValue::Local(local)] = &assign.left[..] else {
                        return None;
                    };
                    declared = Some(local);
                }
                Statement::Assign(assign) if !assign.compound => {
                    let ([LValue::Local(local)], [expr]) = (&assign.left[..], &assign.right[..])
                    else {
                        return None;
                    };
                    match pending {
                        None if assign.prefix => {}
                        Some(expected)
                            if expected == local
                                && !assign.prefix
                                && matches!(expr, RValue::Closure(_)) => {}
                        _ => return None,
                    }
                    let value = match expr {
                        RValue::Closure(closure) => state.constructor(local, closure)?,
                        _ => state.expr(expr)?,
                    };
                    if state.locals.insert(local.clone(), value).is_some() {
                        return None;
                    }
                }
                Statement::Call(call) if pending.is_none() => {
                    state.call(call, true)?;
                }
                Statement::Return(ret) if pending.is_none() && i + 1 == items.len() => {
                    let [RValue::Local(local)] = ret.values.as_slice() else {
                        return None;
                    };
                    state.push(Event::Return(state.locals.get(local)?.clone()));
                }
                _ => return None,
            }
        }
        if !matches!(state.events.last(), Some(Event::Return(_)))
            || state
                .events
                .iter()
                .filter(|e| matches!(e, Event::Closure(..)))
                .count()
                != 1
        {
            return None;
        }
        Some(state.events)
    }
}

fn declaration(item: &Statement) -> Option<(&RcLocal, &ast::Closure)> {
    let Statement::Assign(a) = item else {
        return None;
    };
    let ([LValue::Local(local)], [RValue::Closure(closure)]) = (&a.left[..], &a.right[..]) else {
        return None;
    };
    a.prefix.then_some((local, closure))
}

pub(super) fn restore(body: &Block, facts: &Facts<'_>) -> usize {
    let Some(copies) = &facts.copies else {
        return 0;
    };
    let chunk = &facts.chunk;
    let mut pairs = Vec::new();
    let mut owners = FxHashSet::default();
    let mut rivals = FxHashSet::default();
    for (&(site, helper), &count) in &copies.copies {
        let (site, helper) = (ProtoId(site), ProtoId(helper));
        let Some(h) = chunk.functions.get(helper.index()) else {
            continue;
        };
        if count != 1
            || h.num_upvalues != 0
            || !(1..=2).contains(&h.num_parameters)
            || h.functions.is_empty()
            || h.function_name == 0
            || site == helper
        {
            continue;
        }
        if !owners.insert(site) {
            rivals.insert(site);
        }
        pairs.push((site, helper));
    }
    if pairs.is_empty() || pairs.len() > 32 || !ast::functions::unshared(body) {
        return 0;
    }
    pairs.sort_unstable();
    let writes = ast::expr_deinline::chunk_write_counts(body);
    let mut restored = 0;
    for (site, helper) in pairs {
        if rivals.contains(&site) || facts.inlined[site.index()] {
            continue;
        }
        let Some(child) = nested(chunk, helper) else {
            continue;
        };
        if nested(chunk, site).as_ref() != Some(&child) {
            continue;
        }
        let mut found = None;
        for item in &body.0 {
            let Some((binder, closure)) = declaration(item) else {
                continue;
            };
            if writes.get(binder) != Some(&1) {
                continue;
            }
            let mut f = closure.function.lock();
            if f.bytecode_proto_id == Some(helper.index()) && closure.upvalues.is_empty() {
                found = Replay::run(&f.body.0, &f.parameters, &child).map(|trace| (binder, trace));
            } else if f.bytecode_proto_id == Some(site.index())
                && let Some((local, pattern)) = &found
            {
                let Some((Statement::Assign(prefix), suffix)) = f.body.split_first() else {
                    continue;
                };
                let ([LValue::Local(input)], [RValue::Call(_) | RValue::Select(Select::Call(_))]) =
                    (&prefix.left[..], &prefix.right[..])
                else {
                    continue;
                };
                if !prefix.prefix
                    || prefix.compound
                    || writes.get(input) != Some(&1)
                    || Replay::run(suffix, std::slice::from_ref(input), &child).as_ref()
                        != Some(pattern)
                {
                    continue;
                }
                // Retain the prefix exactly, including the single-result
                // adjustment of any callback or previously recovered call.
                let mut call = ast::Call::inferred_helper(
                    (*local).clone(),
                    helper.index(),
                    vec![input.clone().into()],
                );
                call.one_result = true;
                f.body.0.truncate(1);
                f.body.0.push(ast::Return::new(vec![call.into()]).into());
                restored += 1;
                break;
            }
        }
    }
    restored
}
