//! The program the old engine ends with as a [`Tree`] and its [`Names`], so
//! that the passes behind the tree can be written and measured before the new
//! core builds one itself. What the old printer decides while it prints is
//! said in the tree here. Goes with the old engine.

use super::{names::Names, tree::*};
use ast::{
    Assign, Block, Call, Closure, Index, LValue, Literal, MethodCall, RValue, RcLocal, Select, Statement, Table,
    TableShape,
    formatter::{Decisions, Methods},
    node_origins, source_lines,
};
use rustc_hash::FxHashMap;

pub(super) struct Bridged {
    pub tree: Tree,
    pub names: Names,
    /// Beside [`Tree::functions`]: the function's id in the old reports.
    pub ids: Vec<Option<String>>,
    /// Beside [`Tree::locals`]: the binding's id in the old reports.
    pub bindings: Vec<u64>,
}

struct Bridge {
    out: Bridged,
    decisions: Decisions,
    methods: Methods,
    /// How many strings the chunk has: [`Tree::texts`] stand behind them.
    strings: usize,
    texts: FxHashMap<Vec<u8>, Text>,
    locals: FxHashMap<u64, Local>,
}

type Done<T> = Result<T, String>;

pub(super) fn bridge(main: &Block, strings: &[&[u8]]) -> Done<Bridged> {
    let mut bridge = Bridge {
        out: Bridged { tree: Tree::default(), names: Names::default(), ids: vec![None], bindings: Vec::new() },
        decisions: Decisions::of(main),
        methods: Methods::of(main),
        strings: strings.len(),
        texts: strings.iter().enumerate().rev().map(|(at, text)| (text.to_vec(), Text(at as u32))).collect(),
        locals: FxHashMap::default(),
    };
    let tree = &mut bridge.out.tree;
    tree.functions.push(Function {
        proto: 0,
        parent: FnId(0),
        pc: 0,
        method: false,
        native: false,
        unnamed: false,
        parameters: List::EMPTY,
        captures: List::EMPTY,
        returns: 0,
        vararg: true,
        body: List::EMPTY,
        name: 0,
        lines: Lines::default(),
        ends: false,
        restored: 0,
    });
    let mut body = &main.0[..];
    if let [Statement::Comment(comment), rest @ ..] = body
        && comment.hot
        && comment.text == "!native"
    {
        tree.native = true;
        body = rest;
    }
    let body = bridge.block(body)?;
    bridge.out.tree.functions[0].body = body;
    Ok(bridge.out)
}

impl Bridge {
    fn text(&mut self, bytes: &[u8]) -> Done<Text> {
        if let Some(&text) = self.texts.get(bytes) {
            return Ok(text);
        }
        let own = std::str::from_utf8(bytes).map_err(|_| "a made up text is no UTF-8")?;
        let text = Text((self.strings + self.out.tree.texts.len()) as u32);
        self.out.tree.texts.push(own.into());
        self.texts.insert(bytes.to_vec(), text);
        Ok(text)
    }

    /// A text as the optional members of the tree hold it.
    fn known(&mut self, text: Option<&str>) -> Done<u32> {
        text.map_or(Ok(0), |text| self.text(text.as_bytes()).map(|text| text.0 + 1))
    }

    fn local(&mut self, local: &RcLocal) -> Done<Local> {
        if let Some(&known) = self.locals.get(&local.stable_id()) {
            return Ok(known);
        }
        let id = Local(self.out.tree.locals.len() as u32);
        let name = self.text(local.to_string().as_bytes())?;
        let (hint, recorded) = {
            let facts = local.0.0.lock();
            let recorded = facts.2.iter().find_map(|source| match source.origin {
                ast::BindingOrigin::DebugLocal { register, .. } => Some((source.name.clone(), register)),
                _ => None,
            });
            (facts.type_hint().map(str::to_owned), recorded)
        };
        let variable = Variable {
            debug: self.known(recorded.as_ref().map(|(name, _)| name.as_str()))?,
            hint: self.known(hint.as_deref())?,
            register: recorded.map_or(u8::MAX, |(_, register)| register),
            ..Variable::default()
        };
        self.out.tree.locals.push(variable);
        self.out.names.of.push(name);
        self.out.bindings.push(local.stable_id());
        self.locals.insert(local.stable_id(), id);
        Ok(id)
    }

    fn variable(&mut self, local: &RcLocal) -> Done<&mut Variable> {
        let id = self.local(local)?;
        Ok(&mut self.out.tree.locals[id.index()])
    }

    fn bindings<'a>(&mut self, locals: impl IntoIterator<Item = &'a RcLocal>) -> Done<List> {
        let locals = locals.into_iter().map(|local| self.local(local)).collect::<Done<Vec<_>>>()?;
        let list = List { start: self.out.tree.bindings.len() as u32, len: locals.len() as u32 };
        self.out.tree.bindings.extend(locals);
        Ok(list)
    }

    fn push(&mut self, expr: Expr, lines: Lines) -> Id {
        let tree = &mut self.out.tree;
        tree.exprs.push(expr);
        tree.expr_lines.push(lines);
        Id(tree.exprs.len() as u32 - 1)
    }

    fn list(&mut self, ids: Vec<Id>) -> List {
        let list = List { start: self.out.tree.args.len() as u32, len: ids.len() as u32 };
        self.out.tree.args.extend(ids);
        list
    }

    fn values<'a>(&mut self, values: impl IntoIterator<Item = &'a RValue>) -> Done<List> {
        let ids = values.into_iter().map(|value| self.value(value)).collect::<Done<_>>()?;
        Ok(self.list(ids))
    }

    /// The old tree marks a last call that fills several places like one that
    /// is cut to one result.
    fn fill(&mut self, values: List) {
        let tree = &mut self.out.tree;
        if let Some(last) = values.last()
            && let Expr::One(value) = tree.expr(tree.args[last])
        {
            tree.args[last] = value;
        }
    }

    // ---- statements

    fn block(&mut self, statements: &[Statement]) -> Done<List> {
        let mut own = Vec::with_capacity(statements.len());
        for statement in statements {
            own.push(self.statement(statement)?);
        }
        let tree = &mut self.out.tree;
        let list = List { start: tree.stmts.len() as u32, len: own.len() as u32 };
        for (statement, lines) in own {
            tree.stmts.push(statement);
            tree.stmt_lines.push(lines);
        }
        Ok(list)
    }

    fn statement(&mut self, statement: &Statement) -> Done<(Stmt, Lines)> {
        let own = node_origins::statement(statement).map_or(Lines::default(), |origin| lines(origin.1));
        let bridged = match statement {
            Statement::Assign(assign) => return self.assign(assign),
            Statement::Call(call) => Stmt::Call(self.call(call)?),
            Statement::MethodCall(call) => Stmt::Call(self.method(call)?),
            Statement::If(branch) if branch.is_scope() => Stmt::Do(self.block(&branch.then_block.lock())?),
            Statement::If(branch) => {
                let mut arms = Vec::new();
                let other = self.arms(branch, &mut arms)?;
                let start = self.out.tree.arms.len() as u32;
                self.out.tree.arms.extend(&arms);
                return Ok((Stmt::If { arms: List { start, len: arms.len() as u32 }, other }, Lines::default()));
            }
            Statement::While(node) => {
                let test = self.value(&node.condition)?;
                Stmt::While { test, body: self.block(&node.block.lock())? }
            }
            Statement::Repeat(node) => {
                let body = self.block(&node.block.lock())?;
                Stmt::Repeat { body, until: self.value(&node.condition)? }
            }
            Statement::NumericFor(node) => {
                self.variable(&node.counter)?.loops = true;
                let local = self.local(&node.counter)?;
                let (from, to) = (self.value(&node.initial)?, self.value(&node.limit)?);
                let step = match node.step {
                    RValue::Literal(Literal::Number(1.0)) => NONE,
                    ref step => self.value(step)?,
                };
                Stmt::Count { local, from, to, step, body: self.block(&node.block.lock())? }
            }
            Statement::GenericFor(node) => {
                for local in &node.res_locals {
                    self.variable(local)?.loops = true;
                }
                let names = self.bindings(&node.res_locals)?;
                let values = self.values(&node.right)?;
                self.fill(values);
                Stmt::Each { names, values, body: self.block(&node.block.lock())? }
            }
            Statement::Return(node) => Stmt::Return(self.values(&node.values)?),
            Statement::Break(_) => Stmt::Break,
            Statement::Continue(_) => Stmt::Continue,
            other => return Err(format!("no place in the tree for {other}")),
        };
        Ok((bridged, own))
    }

    /// The arms of an `if` and of every `elseif` of it, and what `else` holds.
    fn arms(&mut self, branch: &ast::If, arms: &mut Vec<Arm>) -> Done<List> {
        let line = if source_lines::rebuilt(&branch.condition) { 0 } else { lines(branch.node_origin.1).first };
        let test = self.value(&branch.condition)?;
        let body = self.block(&branch.then_block.lock())?;
        arms.push(Arm { test, body, line });
        match branch.else_block.lock().as_slice() {
            [Statement::If(next)] if !next.is_scope() => self.arms(next, arms),
            other => self.block(other),
        }
    }

    fn assign(&mut self, assign: &Assign) -> Done<(Stmt, Lines)> {
        let own = lines(assign.node_origin.1);
        if assign.prefix {
            let names = assign.left.iter().map(|name| match name {
                LValue::Local(local) => Ok(local),
                _ => Err("a declaration of no local".to_owned()),
            });
            let names = names.collect::<Done<Vec<_>>>()?;
            let values = match (&names[..], &assign.right[..]) {
                ([name], [RValue::Closure(closure)]) => {
                    let value = self.closure(closure, false, Some(name))?;
                    self.list(vec![value])
                }
                (_, [value]) if self.decisions.groups(assign) => {
                    let mut value = self.value(value)?;
                    // A call is one value for the declaration as it is.
                    if !matches!(self.out.tree.expr(value), Expr::Table { .. } | Expr::One(_)) {
                        value = self.push(Expr::One(value), Lines::default());
                    }
                    let value = self.push(Expr::One(value), Lines::default());
                    self.list(vec![value])
                }
                _ => self.values(&assign.right)?,
            };
            if names.len() > values.len as usize {
                self.fill(values);
            }
            return Ok((Stmt::Declare { names: self.bindings(names)?, values }, own));
        }
        for target in &assign.left {
            if let LValue::Local(local) = target {
                self.variable(local)?.assigned = true;
            }
        }
        if Decisions::compound(assign)
            && let RValue::Binary(binary) = &assign.right[0]
        {
            let target = self.target(&assign.left[0], false)?;
            let value = self.value(&binary.right)?;
            let mut own = own;
            own.include(lines(binary.node_origin.1));
            own.include(lines(source_lines::value(&binary.left)));
            return Ok((Stmt::Compound { op: operator(binary.operation).expect("no `and`"), target, value }, own));
        }
        let defined = match (&assign.left[..], &assign.right[..]) {
            ([target], [RValue::Closure(closure)]) => {
                (!closure.function.lock().unnamed && !is_callback(target)).then_some((target, closure))
            }
            _ => None,
        };
        let targets = assign.left.iter().map(|target| self.target(target, defined.is_none())).collect::<Done<_>>()?;
        let targets = self.list(targets);
        let values = match defined {
            Some((target, closure)) => {
                let method = self.methods.define(target, closure);
                let local = if let LValue::Local(local) = target { Some(local) } else { None };
                let value = self.closure(closure, method, local)?;
                self.list(vec![value])
            }
            None => self.values(&assign.right)?,
        };
        if targets.len > values.len {
            self.fill(values);
        }
        Ok((Stmt::Assign { targets, values }, own))
    }

    /// `data`: the store defines no function, so a name the table was not
    /// sized for keeps its brackets.
    fn target(&mut self, target: &LValue, data: bool) -> Done<Id> {
        Ok(match target {
            LValue::Local(local) => {
                let local = self.local(local)?;
                self.push(Expr::Local(local), Lines::default())
            }
            LValue::Global(global) => {
                let name = self.text(&global.0)?;
                self.push(Expr::Global(name), Lines::default())
            }
            LValue::Index(index) => {
                let bracket = data && matches!(&*index.left, RValue::Local(local) if local.0.0.lock().4.bracket_stores);
                self.index(index, bracket, Lines::default())?
            }
        })
    }

    // ---- values

    fn value(&mut self, value: &RValue) -> Done<Id> {
        let own = node_origins::value(value).map_or(Lines::default(), |origin| lines(origin.1));
        let expr = match value {
            RValue::Local(local) => Expr::Local(self.local(local)?),
            RValue::Global(global) => Expr::Global(self.text(&global.0)?),
            RValue::VarArg(_) => Expr::VarArg,
            RValue::Literal(literal) => self.literal(literal)?,
            RValue::Call(call) => return self.call(call),
            RValue::MethodCall(call) => return self.method(call),
            RValue::Select(one) => {
                let value = match one {
                    Select::Call(call) => self.call(call)?,
                    Select::MethodCall(call) => self.method(call)?,
                    Select::VarArg(_) => self.push(Expr::VarArg, Lines::default()),
                };
                return Ok(self.push(Expr::One(value), Lines::default()));
            }
            RValue::Index(index) => return self.index(index, false, own),
            RValue::Unary(unary) => Expr::Unary {
                op: match unary.operation {
                    ast::UnaryOperation::Not => Unary::Not,
                    ast::UnaryOperation::Negate => Unary::Minus,
                    ast::UnaryOperation::Length => Unary::Length,
                },
                value: self.value(&unary.value)?,
            },
            RValue::Binary(binary) => return self.binary(binary),
            RValue::Closure(closure) => return self.closure(closure, false, None),
            RValue::IfExpression(select) => {
                let (mut own, mut arms, mut select) = (own, Vec::new(), select);
                let other = loop {
                    arms.push(self.value(&select.condition)?);
                    arms.push(self.value(&select.then_value)?);
                    let RValue::IfExpression(next) = &*select.else_value else { break self.value(&select.else_value)? };
                    own.include(lines(next.node_origin.1));
                    select = next;
                };
                let arms = self.list(arms);
                return Ok(self.push(Expr::Select { arms, other }, own));
            }
            RValue::Table(table) => return self.table(table),
        };
        Ok(self.push(expr, own))
    }

    fn literal(&mut self, literal: &Literal) -> Done<Expr> {
        let wide =
            |part: f32| if part.is_finite() { part.to_string().parse().expect("a number") } else { f64::from(part) };
        let vector = match *literal {
            Literal::Nil => return Ok(Expr::Nil),
            Literal::Boolean(true) => return Ok(Expr::True),
            Literal::Boolean(false) => return Ok(Expr::False),
            Literal::Number(number) => return Ok(Expr::Number(number)),
            Literal::Integer(number) => return Ok(Expr::Integer(number)),
            Literal::String(ref text) => return Ok(Expr::String(self.text(text)?)),
            Literal::Vector(x, y, z) => [wide(x), wide(y), wide(z), 0.0],
            Literal::VectorD(x, y, z) => [x, y, z, 0.0],
        };
        self.out.tree.vectors.push(vector);
        Ok(Expr::Vector(self.out.tree.vectors.len() as u32 - 1))
    }

    fn index(&mut self, index: &Index, bracket: bool, own: Lines) -> Done<Id> {
        let base = self.value(&index.left)?;
        let expr = match &*index.right {
            RValue::Literal(Literal::String(name)) if !bracket => Expr::Field { base, name: self.text(name)? },
            key => Expr::Index { base, key: self.value(key)? },
        };
        Ok(self.push(expr, own))
    }

    /// `a and b and c` is one node here. The other operators stay pairs.
    fn binary(&mut self, binary: &ast::Binary) -> Done<Id> {
        let mut own = lines(binary.node_origin.1);
        if let Some(op) = operator(binary.operation) {
            let (left, right) = (self.value(&binary.left)?, self.value(&binary.right)?);
            return Ok(self.push(Expr::Binary { op, left, right }, own));
        }
        let mut operands = vec![&*binary.right];
        let mut first = &*binary.left;
        while let RValue::Binary(left) = first
            && left.operation == binary.operation
        {
            own.include(lines(left.node_origin.1));
            operands.push(&left.right);
            first = &left.left;
        }
        operands.push(first);
        let list = self.values(operands.into_iter().rev())?;
        Ok(self.push(if binary.operation == ast::BinaryOperation::And { Expr::And(list) } else { Expr::Or(list) }, own))
    }

    fn call(&mut self, call: &Call) -> Done<Id> {
        let callee = self.value(&call.value)?;
        let args = self.values(&call.arguments)?;
        let marks = CallMarks { restored: call.is_inferred(), grouped: call.group_callee, single: call.one_result };
        self.parts(Expr::Call { callee, args: args.start, count: count(args)?, marks }, &call.node_origin)
    }

    fn method(&mut self, call: &MethodCall) -> Done<Id> {
        let object = self.value(&call.value)?;
        let args = self.values(&call.arguments)?;
        let name = self.text(call.method.as_bytes())?;
        self.parts(Expr::Method { object, name, args: args.start, count: count(args)? }, &call.node_origin)
    }

    fn parts(&mut self, call: Expr, origin: &node_origins::Origin) -> Done<Id> {
        let id = self.push(call, lines(origin.1));
        let mut parts: Vec<_> = origin.parts().iter().map(|&(part, line)| (id, part, line)).collect();
        parts.sort_by_key(|&(_, part, _)| part);
        self.out.tree.parts.extend(parts);
        Ok(id)
    }

    fn table(&mut self, table: &Table) -> Done<Id> {
        let own = lines(table.1.1);
        let positional = table.0.iter().all(|(key, _)| key.is_none())
            || !matches!(table.2, TableShape::NewTable { .. })
                && table.0.iter().enumerate().all(|(at, (key, _))| {
                    matches!(key, Some(RValue::Literal(Literal::Number(number))) if *number == at as f64 + 1.0)
                });
        let (padding, padded) = table.hash_padding()?;
        let bracketed = if positional || padding > 0 { 0 } else { table.bracketed_record_keys() };
        let stored: FxHashMap<u32, u32> = table.1.parts().iter().copied().collect();
        let mut items = Vec::with_capacity(padding + table.0.len());
        for _ in 0..padding {
            let key = match padded {
                Some(key) => self.value(key)?,
                None => self.push(Expr::Number(1.0), Lines::default()),
            };
            items.push(Item { key: Key::Value(key), value: self.push(Expr::Nil, Lines::default()), line: 0 });
        }
        let mut listed = 0;
        for (at, (key, value)) in table.0.iter().enumerate() {
            let tag = match key {
                Some(key) => Table::key_tag(key),
                None => {
                    listed += 1;
                    Some(Table::item_tag(listed - 1))
                }
            };
            let line = tag.and_then(|tag| stored.get(&tag).copied()).unwrap_or(0);
            let new = match key {
                Some(RValue::Literal(Literal::String(name))) if at >= 32 || bracketed & 1 << at == 0 => {
                    Key::Name(self.text(name)?)
                }
                Some(key) if !positional => Key::Value(self.value(key)?),
                _ => Key::Next,
            };
            let mut id = self.value(value)?;
            // Without its key the last entry would keep every result.
            if at + 1 == table.0.len()
                && key.is_some()
                && new == Key::Next
                && matches!(value, RValue::Call(_) | RValue::MethodCall(_) | RValue::VarArg(_))
            {
                id = self.push(Expr::One(id), Lines::default());
            }
            items.push(Item { key: new, value: id, line });
        }
        // Where the keys have changed since their stores, the old printer took
        // every entry to have a line of its own.
        if own.known() && !stored.is_empty() && items.iter().all(|item| item.line == 0) {
            let mut end = own.first;
            for (item, (_, value)) in items[padding..].iter_mut().zip(&table.0) {
                let held = lines(source_lines::value(value));
                item.line = if held.first >= end { held.first } else { end + 1 };
                end = item.line.max(held.last);
            }
        }
        let list = List { start: self.out.tree.items.len() as u32, len: items.len() as u32 };
        self.out.tree.items.extend(items);
        Ok(self.push(Expr::Table { items: list }, own))
    }

    /// `method`: defined as `function a:b()`. `name`: the variable it is
    /// stored into, whose calls its definition counts.
    fn closure(&mut self, closure: &Closure, method: bool, name: Option<&RcLocal>) -> Done<Id> {
        let function = closure.function.lock();
        let id = FnId(self.out.tree.functions.len() as u32);
        self.out.tree.functions.push(self.out.tree.functions[0]);
        self.out.ids.push(function.bytecode_function_id.clone());
        let captures: Vec<_> = closure
            .upvalues
            .iter()
            .map(|upvalue| match upvalue {
                ast::Upvalue::Copy(local) | ast::Upvalue::Ref(local) => local,
            })
            .collect();
        for local in &captures {
            self.variable(local)?.captured = true;
        }
        for (at, parameter) in function.parameters.iter().enumerate() {
            let annotation = self.known(function.parameter_annotations.get(at).and_then(|text| text.as_deref()))?;
            let variable = self.variable(parameter)?;
            variable.parameter = true;
            variable.annotation = annotation;
        }
        let bridged = Function {
            proto: function.bytecode_proto_id.unwrap_or(0) as u32,
            parent: FnId(0),
            pc: 0,
            method,
            native: function.native,
            unnamed: function.unnamed,
            parameters: self.bindings(&function.parameters)?,
            captures: self.bindings(captures)?,
            returns: self.known(function.return_annotation.as_deref())?,
            vararg: function.is_variadic,
            name: self.known(function.name.as_deref())?,
            lines: lines(function.source_lines),
            ends: false,
            restored: name.map_or(0, |name| self.decisions.calls(name.stable_id()) as u32),
            body: {
                let outer = std::mem::replace(&mut self.methods, Methods::of(&function.body));
                let body = self.block(&function.body)?;
                self.methods = outer;
                body
            },
        };
        self.out.tree.functions[id.index()] = bridged;
        Ok(self.push(Expr::Function(id), lines(closure.node_origin.1)))
    }
}

fn count(args: List) -> Done<u16> {
    u16::try_from(args.len).map_err(|_| "a call of too many arguments".into())
}

fn lines(lines: source_lines::SourceLines) -> Lines {
    Lines { first: lines.first().unwrap_or(0), last: lines.last().unwrap_or(0) }
}

/// Fields the engine calls back through, which are assigned and not defined.
fn is_callback(target: &LValue) -> bool {
    matches!(target, LValue::Index(index) if matches!(&*index.right, RValue::Literal(Literal::String(key))
        if [&b"OnClientInvoke"[..], b"OnServerInvoke", b"OnIncomingMessage"].contains(&&key[..])))
}

/// None for `and` and `or`.
fn operator(operation: ast::BinaryOperation) -> Option<Binary> {
    use ast::BinaryOperation as Old;
    Some(match operation {
        Old::Add => Binary::Add,
        Old::Sub => Binary::Sub,
        Old::Mul => Binary::Mul,
        Old::Div => Binary::Div,
        Old::Mod => Binary::Mod,
        Old::Pow => Binary::Pow,
        Old::Concat => Binary::Concat,
        Old::Equal => Binary::Equal,
        Old::NotEqual => Binary::NotEqual,
        Old::LessThanOrEqual => Binary::LessEqual,
        Old::GreaterThanOrEqual => Binary::GreaterEqual,
        Old::LessThan => Binary::Less,
        Old::GreaterThan => Binary::Greater,
        Old::IDiv => Binary::IDiv,
        Old::And | Old::Or => return None,
    })
}
