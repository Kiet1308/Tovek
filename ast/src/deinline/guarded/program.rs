//! A bounded program for single-result guarded regions. Assignment versions
//! are private to each path. Reads of mutable external cells, escaping writes,
//! varargs and open arguments all require the general matcher.

use crate::{
    BinaryOperation, Block, LValue, Literal, RValue, RcLocal, Select, Statement, UnaryOperation,
    deinline_safety::CaptureSafety,
};
use rustc_hash::{FxHashMap, FxHashSet};

const LIMIT: usize = 192;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Value {
    Formal(usize),
    Local(RcLocal),
    Event(usize),
    Nil,
    Bool(bool),
    Number(u64),
    Bytes(Vec<u8>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Operation {
    Global(Vec<u8>),
    Method(String),
    Call {
        fast: Option<(u8, u8)>,
        late: bool,
        grouped: bool,
    },
    Index,
    Binary(BinaryOperation),
    Unary(UnaryOperation),
}

#[derive(Debug)]
enum Instruction {
    Push(Value),
    Read(RcLocal),
    Write(RcLocal),
    Evaluate(Operation, usize),
    Pop,
    Jump(usize),
    Test {
        when: bool,
        target: usize,
        keep: bool,
    },
    Return,
}

#[derive(Default)]
struct Program {
    code: Vec<Instruction>,
    private: FxHashSet<RcLocal>,
    result: Option<RcLocal>,
    site: bool,
}

impl Program {
    fn target(&mut self, index: usize) {
        let end = self.code.len();
        match &mut self.code[index] {
            Instruction::Jump(to) | Instruction::Test { target: to, .. } => *to = end,
            _ => unreachable!("only jump fixups"),
        }
    }

    fn arguments(&mut self, args: &[RValue], depth: usize) -> Option<()> {
        if args.len() > 12
            || matches!(
                args.last(),
                Some(RValue::Call(_) | RValue::MethodCall(_) | RValue::VarArg(_))
            )
        {
            return None;
        }
        for arg in args {
            self.expr(arg, depth + 1)?;
        }
        Some(())
    }

    fn expr(&mut self, value: &RValue, depth: usize) -> Option<()> {
        if self.code.len() >= LIMIT || depth > 24 {
            return None;
        }
        use Instruction::*;
        let op = match value {
            RValue::Local(local) => Read(local.clone()),
            RValue::Global(g) if g.0.len() <= 256 => Evaluate(Operation::Global(g.0.clone()), 0),
            RValue::Literal(literal) => Push(match literal {
                Literal::Nil => Value::Nil,
                Literal::Boolean(b) => Value::Bool(*b),
                Literal::Number(n) => Value::Number(n.to_bits()),
                Literal::String(bytes) if bytes.len() <= 256 => Value::Bytes(bytes.clone()),
                _ => return None,
            }),
            RValue::Index(index) => {
                self.expr(&index.left, depth + 1)?;
                self.expr(&index.right, depth + 1)?;
                Evaluate(Operation::Index, 2)
            }
            RValue::Unary(unary) => {
                self.expr(&unary.value, depth + 1)?;
                Evaluate(Operation::Unary(unary.operation), 1)
            }
            RValue::Binary(binary) => {
                self.expr(&binary.left, depth + 1)?;
                if matches!(binary.operation, BinaryOperation::And | BinaryOperation::Or) {
                    let at = self.code.len();
                    self.code.push(Test {
                        when: binary.operation == BinaryOperation::Or,
                        target: 0,
                        keep: true,
                    });
                    self.code.push(Pop);
                    self.expr(&binary.right, depth + 1)?;
                    self.target(at);
                    return Some(());
                }
                self.expr(&binary.right, depth + 1)?;
                Evaluate(Operation::Binary(binary.operation), 2)
            }
            RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call))
                if call.method.len() <= 256 =>
            {
                self.expr(&call.value, depth + 1)?;
                self.arguments(&call.arguments, depth)?;
                Evaluate(
                    Operation::Method(call.method.clone()),
                    1 + call.arguments.len(),
                )
            }
            RValue::Call(call) | RValue::Select(Select::Call(call)) if call.rebuilt.is_none() => {
                if !call.callee_after_arguments {
                    self.expr(&call.value, depth + 1)?;
                }
                self.arguments(&call.arguments, depth)?;
                if call.callee_after_arguments {
                    self.expr(&call.value, depth + 1)?;
                }
                Evaluate(
                    Operation::Call {
                        fast: call.builtin_fastcall,
                        late: call.callee_after_arguments,
                        grouped: call.group_callee,
                    },
                    call.arguments.len() + 1,
                )
            }
            _ => return None,
        };
        self.code.push(op);
        Some(())
    }

    fn condition(&mut self, expression: &RValue) -> Option<bool> {
        if let RValue::Unary(unary) = expression
            && unary.operation == UnaryOperation::Not
        {
            self.expr(&unary.value, 0)?;
            return Some(true);
        }
        if let RValue::Binary(binary) = expression
            && binary.operation == BinaryOperation::NotEqual
        {
            self.expr(&binary.left, 0)?;
            self.expr(&binary.right, 0)?;
            self.code.push(Instruction::Evaluate(
                Operation::Binary(BinaryOperation::Equal),
                2,
            ));
            return Some(true);
        }
        self.expr(expression, 0)?;
        Some(false)
    }

    fn statements(&mut self, items: &[Statement], depth: usize) -> Option<()> {
        use Instruction::*;
        if depth > 12 {
            return None;
        }
        for statement in items {
            if self.code.len() >= LIMIT {
                return None;
            }
            match statement {
                Statement::Empty(_) => {}
                Statement::Assign(assign) if !assign.compound => {
                    let [LValue::Local(local)] = assign.left.as_slice() else {
                        return None;
                    };
                    if assign.prefix {
                        if !self.private.insert(local.clone()) {
                            return None;
                        }
                    } else if !self.private.contains(local) {
                        if !self.site || self.result.get_or_insert_with(|| local.clone()) != local {
                            return None;
                        }
                    }
                    match assign.right.as_slice() {
                        [] if assign.prefix => self.code.push(Push(Value::Nil)),
                        [expr] => self.expr(expr, 0)?,
                        _ => return None,
                    }
                    self.code.push(Write(local.clone()));
                }
                Statement::If(branch) => {
                    let when = self.condition(&branch.condition)?;
                    let test = self.code.len();
                    self.code.push(Test {
                        when,
                        target: 0,
                        keep: false,
                    });
                    self.statements(&branch.then_block.lock().0, depth + 1)?;
                    let skip = self.code.len();
                    self.code.push(Jump(0));
                    self.target(test);
                    self.statements(&branch.else_block.lock().0, depth + 1)?;
                    self.target(skip);
                }
                Statement::Return(ret) if !self.site => {
                    let [value] = ret.values.as_slice() else {
                        return None;
                    };
                    self.expr(value, 0)?;
                    self.code.push(Return);
                }
                _ => return None,
            }
        }
        Some(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Event {
    Compute(Operation, Vec<Value>),
    Test(Value),
    Else,
    End,
    Result(Value),
}

#[derive(Clone, Default)]
struct State {
    stack: Vec<Value>,
    locals: FxHashMap<RcLocal, Value>,
    facts: Vec<(Value, bool)>,
}

impl State {
    fn truth(&self, value: &Value) -> Option<bool> {
        match value {
            Value::Nil => Some(false),
            Value::Bool(b) => Some(*b),
            Value::Number(_) | Value::Bytes(_) => Some(true),
            _ => self
                .facts
                .iter()
                .find_map(|(v, yes)| (v == value).then_some(*yes)),
        }
    }
}

struct Replay<'a> {
    program: &'a Program,
    safety: &'a CaptureSafety,
    events: Vec<Event>,
    fuel: usize,
}

impl Replay<'_> {
    fn walk(&mut self, mut pc: usize, mut state: State) -> Option<()> {
        use Instruction::*;
        while let Some(instruction) = self.program.code.get(pc) {
            self.fuel = self.fuel.checked_sub(1)?;
            pc += 1;
            match instruction {
                Push(value) => state.stack.push(value.clone()),
                Read(local) => {
                    let value = if let Some(value) = state.locals.get(local) {
                        value.clone()
                    } else {
                        if self.program.private.contains(local)
                            || self.program.result.as_ref() == Some(local)
                            || !self.safety.stable(&RValue::Local(local.clone()))
                        {
                            return None;
                        }
                        Value::Local(local.clone())
                    };
                    state.stack.push(value);
                }
                Write(local) => {
                    state.locals.insert(local.clone(), state.stack.pop()?);
                }
                Pop => {
                    state.stack.pop()?;
                }
                Jump(target) => pc = *target,
                Evaluate(op, count) => {
                    let args = state
                        .stack
                        .split_off(state.stack.len().checked_sub(*count)?);
                    let result = Value::Event(self.events.len());
                    self.events.push(Event::Compute(op.clone(), args));
                    state.stack.push(result);
                }
                Test { when, target, keep } => {
                    let value = if *keep {
                        state.stack.last()?.clone()
                    } else {
                        state.stack.pop()?
                    };
                    if let Some(truth) = state.truth(&value) {
                        if truth == *when {
                            pc = *target;
                        }
                        continue;
                    }
                    let (yes, no) = if *when { (*target, pc) } else { (pc, *target) };
                    self.events.push(Event::Test(value.clone()));
                    let mut positive = state.clone();
                    positive.facts.push((value.clone(), true));
                    self.walk(yes, positive)?;
                    self.events.push(Event::Else);
                    state.facts.push((value, false));
                    self.walk(no, state)?;
                    self.events.push(Event::End);
                    return Some(());
                }
                Return => {
                    self.events.push(Event::Result(state.stack.pop()?));
                    return Some(());
                }
            }
        }
        let destination = self.program.result.as_ref()?;
        self.events
            .push(Event::Result(state.locals.get(destination)?.clone()));
        Some(())
    }
}

pub(super) fn trace(
    items: &[Statement],
    parameters: Option<&[RcLocal]>,
    safety: &CaptureSafety,
) -> Option<(Vec<Event>, Option<RcLocal>)> {
    let mut program = Program {
        site: parameters.is_none(),
        ..Default::default()
    };
    program.statements(items, 0)?;
    if program.code.len() > LIMIT {
        return None;
    }
    let mut state = State::default();
    for (i, param) in parameters.unwrap_or_default().iter().enumerate() {
        if program.private.contains(param) {
            return None;
        }
        state.locals.insert(param.clone(), Value::Formal(i));
    }
    let mut replay = Replay {
        program: &program,
        safety,
        events: vec![],
        fuel: LIMIT * 2,
    };
    replay.walk(0, state)?;
    Some((replay.events, program.result))
}
