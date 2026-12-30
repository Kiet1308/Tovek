//! Late, low-risk cleanup shared by the final decompiler pipeline.
//!
//! The individual rewrites are deliberately narrow: straight-line boolean
//! propagation never crosses captured cells or loop back-edges; dead stores are
//! removed only when their evaluation is disposable; and module-table recovery
//! accepts only static fields.

use std::collections::VecDeque;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::{
    Assign, Block, Break, Index, LValue, Literal, LocalRw, RValue, RcLocal, Reduce, Select,
    Statement, Table, Traverse,
};

const MAX_ACTIVE_LOCALS: usize = 200;

pub fn cleanup_final(block: &mut Block, script_name: Option<&str>) {
    let source_empty = empty_ifs(block);
    crate::functions::each(block, |body, _| drop_self_copies(body));
    simplify_constants_in_tree(block);
    crate::functions::each(block, |body, _| rewrite_tail_loop_returns(body));
    crate::functions::marked(block, holds_dead_discard).each_inner_first(block, |body, upvalues|
        remove_dead_discards_with_worklist(body, &upvalue_locals(upvalues)));
    // A store the steps above dropped can empty an `if`, whose test then reads
    // a local no more: the store before it may be dead in turn.
    let mut emptied = false;
    crate::functions::each(block, |body, _| emptied |= remove_empty_ifs(body, &source_empty));
    if emptied {
        crate::functions::marked(block, holds_dead_discard).each_inner_first(block, |body, upvalues|
            remove_dead_discards_with_worklist(body, &upvalue_locals(upvalues)));
    }
    recover_named_module_return(block, script_name);
}

/// Opt-in readability pass (`--no-group-builtins`): folds exact numeric literal
/// identities (`15 + 0`, `#t + 0`), normalizes NaN-safe `not (a == b)` /
/// `not (a ~= b)`, flattens trivial `repeat ... [break] until true` wrappers,
/// and collapses adjacent single-use or self-reassigned immutable builtin
/// global aliases (`local rawget2 = rawget; ...` / `local v = tonumber; v = v(...)`).
pub fn cleanup_readability(block: &mut Block) {
    fn is_foldable_builtin_global(name: &[u8]) -> bool {
        matches!(
            name,
            b"tonumber"
                | b"tostring"
                | b"type"
                | b"typeof"
                | b"pcall"
                | b"xpcall"
                | b"pairs"
                | b"ipairs"
                | b"next"
                | b"select"
                | b"rawget"
                | b"rawset"
                | b"rawequal"
                | b"getmetatable"
                | b"setmetatable"
                | b"assert"
                | b"error"
                | b"unpack"
                | b"tick"
                | b"wait"
                | b"spawn"
                | b"delay"
                | b"require"
                | b"print"
                | b"warn"
                | b"table"
                | b"string"
                | b"math"
                | b"bit32"
                | b"os"
                | b"task"
                | b"coroutine"
                | b"Vector3"
                | b"CFrame"
                | b"Color3"
                | b"UDim"
                | b"UDim2"
                | b"Rect"
                | b"Region3"
                | b"Enum"
                | b"Instance"
                | b"game"
                | b"workspace"
        )
    }

    fn count_local_in_rvalue(value: &RValue, target: &RcLocal) -> usize {
        match value {
            RValue::Local(local) => usize::from(local == target),
            RValue::Unary(unary) => count_local_in_rvalue(&unary.value, target),
            RValue::Binary(binary) => {
                count_local_in_rvalue(&binary.left, target)
                    + count_local_in_rvalue(&binary.right, target)
            }
            RValue::Table(table) => table
                .0
                .iter()
                .map(|(k, v)| {
                    k.as_ref().map_or(0, |k| count_local_in_rvalue(k, target))
                        + count_local_in_rvalue(v, target)
                })
                .sum(),
            RValue::Index(index) => {
                count_local_in_rvalue(&index.left, target)
                    + count_local_in_rvalue(&index.right, target)
            }
            RValue::Call(call) | RValue::Select(Select::Call(call)) => {
                count_local_in_rvalue(&call.value, target)
                    + call
                        .arguments
                        .iter()
                        .map(|a| count_local_in_rvalue(a, target))
                        .sum::<usize>()
            }
            RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) => {
                count_local_in_rvalue(&call.value, target)
                    + call
                        .arguments
                        .iter()
                        .map(|a| count_local_in_rvalue(a, target))
                        .sum::<usize>()
            }
            RValue::IfExpression(expr) => {
                count_local_in_rvalue(&expr.condition, target)
                    + count_local_in_rvalue(&expr.then_value, target)
                    + count_local_in_rvalue(&expr.else_value, target)
            }
            _ => 0,
        }
    }

    fn replace_local_in_rvalue(value: &mut RValue, target: &RcLocal, repl: &RValue) -> usize {
        match value {
            RValue::Local(local) if local == target => {
                *value = repl.clone();
                1
            }
            RValue::Unary(unary) => replace_local_in_rvalue(&mut unary.value, target, repl),
            RValue::Binary(binary) => {
                replace_local_in_rvalue(&mut binary.left, target, repl)
                    + replace_local_in_rvalue(&mut binary.right, target, repl)
            }
            RValue::Table(table) => table
                .0
                .iter_mut()
                .map(|(k, v)| {
                    k.as_mut()
                        .map_or(0, |k| replace_local_in_rvalue(k, target, repl))
                        + replace_local_in_rvalue(v, target, repl)
                })
                .sum(),
            RValue::Index(index) => {
                replace_local_in_rvalue(&mut index.left, target, repl)
                    + replace_local_in_rvalue(&mut index.right, target, repl)
            }
            RValue::Call(call) | RValue::Select(Select::Call(call)) => {
                replace_local_in_rvalue(&mut call.value, target, repl)
                    + call
                        .arguments
                        .iter_mut()
                        .map(|a| replace_local_in_rvalue(a, target, repl))
                        .sum::<usize>()
            }
            RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) => {
                replace_local_in_rvalue(&mut call.value, target, repl)
                    + call
                        .arguments
                        .iter_mut()
                        .map(|a| replace_local_in_rvalue(a, target, repl))
                        .sum::<usize>()
            }
            RValue::IfExpression(expr) => {
                replace_local_in_rvalue(&mut expr.condition, target, repl)
                    + replace_local_in_rvalue(&mut expr.then_value, target, repl)
                    + replace_local_in_rvalue(&mut expr.else_value, target, repl)
            }
            _ => 0,
        }
    }

    fn count_direct_reads_in_stmt(stmt: &Statement, target: &RcLocal) -> usize {
        match stmt {
            Statement::Assign(assign) => {
                assign
                    .left
                    .iter()
                    .map(|l| match l {
                        LValue::Index(idx) => {
                            count_local_in_rvalue(&idx.left, target)
                                + count_local_in_rvalue(&idx.right, target)
                        }
                        _ => 0,
                    })
                    .sum::<usize>()
                    + assign
                        .right
                        .iter()
                        .map(|r| count_local_in_rvalue(r, target))
                        .sum::<usize>()
            }
            Statement::Call(call) => {
                count_local_in_rvalue(&call.value, target)
                    + call
                        .arguments
                        .iter()
                        .map(|a| count_local_in_rvalue(a, target))
                        .sum::<usize>()
            }
            Statement::MethodCall(call) => {
                count_local_in_rvalue(&call.value, target)
                    + call
                        .arguments
                        .iter()
                        .map(|a| count_local_in_rvalue(a, target))
                        .sum::<usize>()
            }
            Statement::Return(ret) => ret
                .values
                .iter()
                .map(|v| count_local_in_rvalue(v, target))
                .sum(),
            Statement::If(branch) => count_local_in_rvalue(&branch.condition, target),
            _ => 0,
        }
    }

    fn replace_direct_reads_in_stmt(stmt: &mut Statement, target: &RcLocal, repl: &RValue) -> usize {
        match stmt {
            Statement::Assign(assign) => {
                assign
                    .left
                    .iter_mut()
                    .map(|l| match l {
                        LValue::Index(idx) => {
                            replace_local_in_rvalue(&mut idx.left, target, repl)
                                + replace_local_in_rvalue(&mut idx.right, target, repl)
                        }
                        _ => 0,
                    })
                    .sum::<usize>()
                    + assign
                        .right
                        .iter_mut()
                        .map(|r| replace_local_in_rvalue(r, target, repl))
                        .sum::<usize>()
            }
            Statement::Call(call) => {
                replace_local_in_rvalue(&mut call.value, target, repl)
                    + call
                        .arguments
                        .iter_mut()
                        .map(|a| replace_local_in_rvalue(a, target, repl))
                        .sum::<usize>()
            }
            Statement::MethodCall(call) => {
                replace_local_in_rvalue(&mut call.value, target, repl)
                    + call
                        .arguments
                        .iter_mut()
                        .map(|a| replace_local_in_rvalue(a, target, repl))
                        .sum::<usize>()
            }
            Statement::Return(ret) => ret
                .values
                .iter_mut()
                .map(|v| replace_local_in_rvalue(v, target, repl))
                .sum(),
            Statement::If(branch) => replace_local_in_rvalue(&mut branch.condition, target, repl),
            _ => 0,
        }
    }

    fn simplify_rvalue(value: &mut RValue) {
        use crate::{BinaryOperation as BinOp, UnaryOperation as UnOp};
        match value {
            RValue::Unary(unary) => {
                simplify_rvalue(&mut unary.value);
                if unary.operation == UnOp::Not
                    && let RValue::Binary(inner) = &mut *unary.value
                    && matches!(inner.operation, BinOp::Equal | BinOp::NotEqual)
                {
                    let flipped = if inner.operation == BinOp::Equal {
                        BinOp::NotEqual
                    } else {
                        BinOp::Equal
                    };
                    let mut inner = std::mem::replace(
                        &mut *unary.value,
                        RValue::Literal(Literal::Boolean(false)),
                    );
                    if let RValue::Binary(b) = &mut inner {
                        b.operation = flipped;
                    }
                    *value = inner;
                }
            }
            RValue::Binary(binary) => {
                simplify_rvalue(&mut binary.left);
                simplify_rvalue(&mut binary.right);
                match (binary.operation, &*binary.left, &*binary.right) {
                    (
                        BinOp::Add | BinOp::Sub,
                        RValue::Literal(Literal::Number(a)),
                        RValue::Literal(Literal::Number(b)),
                    ) if a.is_finite()
                        && b.is_finite()
                        && a.fract() == 0.0
                        && b.fract() == 0.0
                        && a.abs() <= 9_007_199_254_740_992.0
                        && b.abs() <= 9_007_199_254_740_992.0 =>
                    {
                        let res = if binary.operation == BinOp::Add { a + b } else { a - b };
                        if res.is_finite() && res.fract() == 0.0 && res.abs() <= 9_007_199_254_740_992.0 {
                            *value = RValue::Literal(Literal::Number(res));
                        }
                    }
                    (
                        BinOp::Add | BinOp::Sub,
                        RValue::Unary(u),
                        RValue::Literal(Literal::Number(b)),
                    ) if u.operation == UnOp::Length && *b == 0.0 => {
                        let left = std::mem::replace(
                            &mut *binary.left,
                            RValue::Literal(Literal::Nil),
                        );
                        *value = left;
                    }
                    (
                        BinOp::Add,
                        RValue::Literal(Literal::Number(a)),
                        RValue::Unary(u),
                    ) if u.operation == UnOp::Length && *a == 0.0 => {
                        let right = std::mem::replace(
                            &mut *binary.right,
                            RValue::Literal(Literal::Nil),
                        );
                        *value = right;
                    }
                    _ => {}
                }
            }
            RValue::Table(table) => {
                for (k, v) in &mut table.0 {
                    if let Some(k) = k {
                        simplify_rvalue(k);
                    }
                    simplify_rvalue(v);
                }
            }
            RValue::Index(index) => {
                simplify_rvalue(&mut index.left);
                simplify_rvalue(&mut index.right);
            }
            RValue::Call(call) | RValue::Select(Select::Call(call)) => {
                simplify_rvalue(&mut call.value);
                for arg in &mut call.arguments {
                    simplify_rvalue(arg);
                }
            }
            RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) => {
                simplify_rvalue(&mut call.value);
                for arg in &mut call.arguments {
                    simplify_rvalue(arg);
                }
            }
            RValue::IfExpression(expr) => {
                simplify_rvalue(&mut expr.condition);
                simplify_rvalue(&mut expr.then_value);
                simplify_rvalue(&mut expr.else_value);
            }
            _ => {}
        }
    }

    fn has_direct_loop_jump(stmts: &[Statement]) -> bool {
        for stmt in stmts {
            match stmt {
                Statement::Break(_) | Statement::Continue(_) => return true,
                Statement::If(branch) => {
                    if has_direct_loop_jump(&branch.then_block.lock().0)
                        || has_direct_loop_jump(&branch.else_block.lock().0)
                    {
                        return true;
                    }
                }
                _ => {}
            }
        }
        false
    }

    fn rewrite_block(
        block: &mut Block,
        usage: &crate::inline_temps::Usages,
        captured: &FxHashSet<u64>,
        written_globals: &FxHashSet<Vec<u8>>,
    ) {
        let mut i = 0;
        while i < block.0.len() {
            crate::functions::child_blocks(&block.0[i], &mut |child| {
                rewrite_block(child, usage, captured, written_globals)
            });
            block.0[i].traverse_rvalues(&mut simplify_rvalue);
            let mut spliced: Option<Vec<Statement>> = None;
            if let Statement::Repeat(rep) = &block.0[i]
                && matches!(rep.condition, RValue::Literal(Literal::Boolean(true)))
            {
                let mut inner = rep.block.lock();
                let trailing_break = matches!(inner.0.last(), Some(Statement::Break(_)));
                let check_len = if trailing_break {
                    inner.0.len().saturating_sub(1)
                } else {
                    inner.0.len()
                };
                if !has_direct_loop_jump(&inner.0[..check_len])
                    && (i + 1 == block.0.len() || block_can_flatten_into_parent(&inner))
                {
                    if trailing_break {
                        inner.0.pop();
                    }
                    spliced = Some(std::mem::take(&mut inner.0));
                }
            }
            if let Some(stmts) = spliced {
                let n = stmts.len();
                block.0.splice(i..=i, stmts);
                i += n;
            } else {
                i += 1;
            }
        }

        // Collapse adjacent single-use or self-reassigned immutable builtin global aliases:
        //   1. `local rawget2 = rawget; <stmt reading rawget2 once>` -> `<stmt with rawget>`
        //   2. `local v = tonumber; v = v(...)` -> `local v = tonumber(...)`
        let mut i = 0;
        while i + 1 < block.0.len() {
            let fold_info = match &block.0[i] {
                Statement::Assign(assign)
                    if assign.prefix && !assign.compound && !assign.parallel =>
                {
                    match (assign.left.as_slice(), assign.right.as_slice()) {
                        ([LValue::Local(alias)], [RValue::Global(global)])
                            if !alias.has_source_binding()
                                && !alias.preserve_binding()
                                && !captured.contains(&alias.stable_id())
                                && is_foldable_builtin_global(&global.0)
                                && !written_globals.contains(&global.0) =>
                        {
                            Some((alias.clone(), global.clone()))
                        }
                        _ => None,
                    }
                }
                _ => None,
            };
            let mut folded = false;
            if let Some((alias, global)) = fold_info {
                let repl = RValue::Global(global);
                let u = usage.get(&alias);
                if u.is_some_and(|u| u.writes == 1 && u.reads == 1)
                    && count_direct_reads_in_stmt(&block.0[i + 1], &alias) == 1
                {
                    replace_direct_reads_in_stmt(&mut block.0[i + 1], &alias, &repl);
                    folded = true;
                } else if let Statement::Assign(next) = &mut block.0[i + 1]
                    && !next.prefix
                    && !next.compound
                    && !next.parallel
                    && next.left.as_slice() == [LValue::Local(alias.clone())]
                    && next.right.len() == 1
                    && count_local_in_rvalue(&next.right[0], &alias) >= 1
                {
                    replace_local_in_rvalue(&mut next.right[0], &alias, &repl);
                    next.prefix = true;
                    folded = true;
                }
            }
            if folded {
                block.0.remove(i);
                i = i.saturating_sub(1);
            } else {
                i += 1;
            }
        }
    }

    let mut written_globals: FxHashSet<Vec<u8>> = FxHashSet::default();
    let mut captured: FxHashSet<u64> = FxHashSet::default();
    crate::functions::each_ref(block, |body| {
        body.any_statement(&mut |stmt| {
            crate::functions::closures(stmt, &mut |closure| {
                for uv in &closure.upvalues {
                    let local = match uv {
                        crate::Upvalue::Ref(l) | crate::Upvalue::Copy(l) => l,
                    };
                    captured.insert(local.stable_id());
                }
            });
            if let Statement::Assign(assign) = stmt {
                for lv in &assign.left {
                    if let LValue::Global(g) = lv {
                        written_globals.insert(g.0.clone());
                    }
                }
            }
            false
        });
    });
    let usage = crate::inline_temps::collect_usage(block);
    crate::functions::each(block, |body, _| {
        rewrite_block(body, &usage, &captured, &written_globals)
    });
}

/// `f(x)` for `local _ = f(x)`, and `local a = f(x)` for `local a, _ = f(x)`:
/// a name that only says nothing reads a result. Runs once names are final.
/// `local _ = Vector3.new(x, y, z)` stays, as `Vector3.new(x, y, z)` alone
/// would look like it did something.
pub fn drop_unused_results(block: &mut Block) {
    /// `_`, which names nothing; `_mouse` still tells what a call gives.
    fn unread(value: &LValue) -> Option<&RcLocal> {
        value.as_local().filter(|local| local.0.lock().0.as_deref() == Some("_"))
    }
    fn result(statement: &Statement) -> Option<&Assign> {
        statement.as_assign().filter(|assign| assign.prefix && !assign.parallel
            && matches!(assign.right.as_slice(), [RValue::Call(_) | RValue::MethodCall(_) | RValue::Select(Select::Call(_) | Select::MethodCall(_))])
            && assign.left.last().is_some_and(|last| unread(last).is_some()))
    }
    /// A value some library makes, or what a method of such a value gives.
    fn library_value(value: &RValue) -> bool {
        match value {
            RValue::Call(call) | RValue::Select(Select::Call(call)) => matches!(&*call.value, RValue::Index(member)
                if matches!(&*member.left, RValue::Global(library)
                    if crate::deinline_safety::fixed_library(&library.0) && !matches!(&library.0[..], b"task" | b"coroutine" | b"debug" | b"table" | b"Instance"))),
            RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) => library_value(&call.value),
            // Interpolated text, which is no statement.
            RValue::Literal(Literal::String(_)) => true,
            _ => false,
        }
    }
    fn within(block: &mut Block, usage: &crate::inline_temps::Usages) {
        for statement in &mut block.0 {
            crate::functions::child_blocks(statement, &mut |child| within(child, usage));
            if result(statement).is_none() { continue; }
            let assign = statement.as_assign_mut().unwrap();
            let least = usize::from(library_value(&assign.right[0]));
            while assign.left.len() > least && assign.left.last().and_then(unread)
                .is_some_and(|local| usage.get(local).is_some_and(|usage| usage.reads == 0 && usage.writes == 1))
            {
                assign.left.pop();
            }
            if assign.left.is_empty() {
                let origin = std::mem::take(&mut assign.node_origin);
                *statement = match crate::untruncated(assign.right.pop().unwrap()) {
                    RValue::Call(call) => call.into(),
                    RValue::MethodCall(call) => call.into(),
                    _ => unreachable!("`result` found a call"),
                };
                crate::node_origins::statement_mut(statement).unwrap().merge(&origin);
            }
        }
    }
    if crate::functions::any(block, |body| body.any_statement(&mut |statement| result(statement).is_some())) {
        let usage = crate::inline_temps::collect_usage(block);
        crate::functions::each(block, |body, _| within(body, &usage));
    }
}

/// `x = x`, where two variables the bytecode copies between became one.
fn drop_self_copies(block: &mut Block) {
    for statement in &mut block.0 {
        crate::functions::child_blocks(statement, &mut |child| drop_self_copies(child));
    }
    block.0.retain(|statement| {
        !matches!(statement, Statement::Assign(assign) if !assign.prefix
            && matches!((&assign.left[..], &assign.right[..]), ([LValue::Local(to)], [RValue::Local(from)]) if to == from))
    });
}

/// The `if`s with nothing in either arm, by their `then` block, in `block`
/// and the functions below it: the source's own, which [`remove_empty_ifs`]
/// keeps (`elseif weather == "Foggy" then end`).
pub fn empty_ifs(block: &mut Block) -> FxHashSet<usize> {
    fn collect(block: &Block, found: &mut FxHashSet<usize>) {
        for statement in &block.0 {
            if let Statement::If(branch) = statement
                && branch.then_block.lock().0.is_empty() && branch.else_block.lock().0.is_empty()
            {
                found.insert(triomphe::Arc::as_ptr(&branch.then_block).addr());
            }
            crate::functions::child_blocks(statement, &mut |child| collect(child, found));
        }
    }
    let mut found = FxHashSet::default();
    crate::functions::each(block, |body, _| collect(body, &mut found));
    found
}

/// Drop `if c then end` whose arms are both empty, left where identical tails
/// moved out of the arms (`if v then return x end return x`) or dead stores
/// went, when testing `c` can do nothing: it reads locals and constants, or
/// compares one with a constant that is no table (no `__eq`). One `source`
/// had empty already stays. Nested blocks first, so an emptied `elseif` goes
/// too. Whether anything changed.
pub fn remove_empty_ifs(block: &mut Block, source: &FxHashSet<usize>) -> bool {
    fn inert(value: &RValue) -> bool {
        use crate::{BinaryOperation, Literal};
        match value {
            RValue::Binary(binary) if matches!(binary.operation, BinaryOperation::Equal | BinaryOperation::NotEqual) => {
                let primitive = |value: &RValue| matches!(value, RValue::Literal(
                    Literal::Nil | Literal::Boolean(_) | Literal::Number(_) | Literal::String(_)));
                (primitive(&binary.left) || primitive(&binary.right)) && inert(&binary.left) && inert(&binary.right)
            }
            RValue::Binary(binary) if matches!(binary.operation, BinaryOperation::And | BinaryOperation::Or) =>
                inert(&binary.left) && inert(&binary.right),
            RValue::Unary(unary) if unary.operation == crate::UnaryOperation::Not => inert(&unary.value),
            RValue::Local(_) | RValue::Literal(_) => true,
            _ => false,
        }
    }
    let mut changed = false;
    block.0.retain_mut(|statement| {
        let Statement::If(branch) = statement else { return true };
        changed |= remove_empty_ifs(&mut branch.then_block.lock(), source);
        changed |= remove_empty_ifs(&mut branch.else_block.lock(), source);
        let empty = branch.then_block.lock().0.is_empty() && branch.else_block.lock().0.is_empty();
        let removed = empty && inert(&branch.condition)
            && !source.contains(&triomphe::Arc::as_ptr(&branch.then_block).addr());
        changed |= removed;
        !removed
    });
    for statement in &mut block.0 {
        if !matches!(statement, Statement::If(_)) {
            crate::functions::child_blocks(statement, &mut |child| changed |= remove_empty_ifs(child, source));
        }
    }
    changed
}

// ---------------------------------------------------------------------------
// 5.2: straight-line boolean propagation and dead branches

type ConstantState = FxHashMap<RcLocal, Literal>;

fn simplify_constants_in_tree(block: &mut Block) {
    // Where a function is created in two places, each makes its own facts.
    let shared = !crate::functions::unshared(block);
    let tracked = crate::functions::marked(block, |body|
        constant_opportunities(body) == Some(true) && (shared || tracks_constants(body)));
    if !shared {
        crate::functions::each(block, |body, _| {
            if constant_opportunities(body) != Some(true) {
                crate::telemetry::count("cleanup_constant_functions_skipped", 1);
            } else if !tracks_constants(body) {
                crate::telemetry::count("cleanup_constant_functions_processed", 1);
                simplify_constant_block(body, &FxHashSet::default(), &mut ConstantState::default());
            }
        });
    }
    tracked.each_inner_first(block, |body, upvalues| {
        crate::telemetry::count("cleanup_constant_functions_processed", 1);
        let mut captured = upvalue_locals(upvalues);
        crate::functions::captured(body, &mut captured);
        simplify_constant_block(body, &captured, &mut ConstantState::default());
    });
}

/// Whether some statement may tell a local's value. Without one the state
/// stays empty, and which locals are captured is never asked.
fn tracks_constants(block: &Block) -> bool {
    use crate::BinaryOperation as Op;
    // What `reduce` may leave a local or a literal.
    fn atom(value: &RValue) -> bool {
        matches!(value, RValue::Local(_) | RValue::Literal(_) | RValue::Unary(_) | RValue::Binary(_) | RValue::IfExpression(_))
    }
    fn compares(value: &RValue) -> bool {
        matches!(value, RValue::Binary(binary) if matches!(binary.operation, Op::Equal | Op::NotEqual)
            && atom(&binary.left) && atom(&binary.right))
            || !value.visit_rvalues(&mut |child| !compares(child))
    }
    block.any_statement(&mut |statement| match statement {
        Statement::Assign(assign) => matches!(assign.left.as_slice(), [LValue::Local(_)])
            && matches!(assign.right.as_slice(), [RValue::Literal(Literal::Boolean(_))]),
        Statement::If(node) => compares(&node.condition),
        _ => false,
    })
}

/// A second read of the same binding, with no intervening statements, tests
/// exactly the same truthiness. The value itself need not be a boolean.
fn discard_repeated_tests(node: &mut crate::If) -> bool {
    let RValue::Local(first) = &node.condition else { return false };
    let mut changed = false;
    for (arm, taken) in [(&mut node.then_block, true), (&mut node.else_block, false)] {
        loop {
            let selected = {
                let block = arm.lock();
                let [Statement::If(next)] = block.0.as_slice() else { break };
                if !matches!(&next.condition, RValue::Local(local) if local == first) {
                    break;
                }
                if taken { next.then_block.clone() } else { next.else_block.clone() }
            };
            *arm = selected;
            changed = true;
        }
    }
    changed
}

fn simplify_constant_block(
    block: &mut Block,
    captured: &FxHashSet<RcLocal>,
    state: &mut ConstantState,
) -> bool {
    let mut changed = false;
    let mut index = 0;
    while index < block.0.len() {
        if matches!(&block.0[index], Statement::If(_)) {
            let constant = {
                let Statement::If(node) = &mut block.0[index] else {
                    unreachable!()
                };
                changed |= replace_constants(&mut node.condition, state);
                let old = std::mem::replace(
                    &mut node.condition,
                    RValue::Literal(Literal::Boolean(false)),
                );
                node.condition = old.reduce_condition();
                changed |= discard_repeated_tests(node);
                match node.condition {
                    RValue::Literal(Literal::Boolean(value)) => Some(value),
                    _ => None,
                }
            };

            if let Some(take_then) = constant {
                let mut selected_state = state.clone();
                let (can_flatten, selected_statements) = {
                    let Statement::If(node) = &mut block.0[index] else {
                        unreachable!()
                    };
                    let selected = if take_then {
                        &mut node.then_block
                    } else {
                        &mut node.else_block
                    };
                    let mut selected = selected.lock();
                    changed |=
                        simplify_constant_block(&mut selected, captured, &mut selected_state);
                    changed |= lift_decided_tail(&mut selected);
                    let can_flatten = block_can_flatten_into_parent(&selected);
                    let statements = can_flatten.then(|| std::mem::take(&mut selected.0));
                    (can_flatten, statements)
                };
                *state = selected_state;
                if can_flatten {
                    let statements = selected_statements.unwrap();
                    let inserted = statements.len();
                    block.0.splice(index..=index, statements);
                    changed = true;
                    index += inserted;
                    continue;
                }
                index += 1;
                continue;
            }

            let mut then_state = state.clone();
            let mut else_state = state.clone();
            if let Statement::If(node) = &block.0[index] {
                refine_guard(&node.condition, true, captured, &mut then_state, 0);
                refine_guard(&node.condition, false, captured, &mut else_state, 0);
            }
            {
                let Statement::If(node) = &mut block.0[index] else {
                    unreachable!()
                };
                changed |=
                    simplify_constant_block(&mut node.then_block.lock(), captured, &mut then_state);
                changed |=
                    simplify_constant_block(&mut node.else_block.lock(), captured, &mut else_state);
                // One arm at a time: equal arms may be one block.
                changed |= lift_decided_tail(&mut node.then_block.lock());
                changed |= lift_decided_tail(&mut node.else_block.lock());
            }
            *state = intersect_states(&then_state, &else_state);
            // A variable an arm assigns is one the source keeps for a later
            // test (`local verbose = false; if dev() then verbose = ... end`):
            // folding that test would drop code the bytecode has.
            if let Statement::If(node) = &block.0[index] {
                let mut written = FxHashSet::default();
                collect_block_writes(&node.then_block.lock(), &mut written);
                collect_block_writes(&node.else_block.lock(), &mut written);
                state.retain(|local, _| !written.contains(local));
            }
            index += 1;
            continue;
        }

        if is_loop_statement(&block.0[index]) {
            for local in statement_written_locals_deep(&block.0[index]) {
                state.remove(&local);
            }
            let mut loop_state = ConstantState::default();
            changed |= match &mut block.0[index] {
                Statement::While(node) => {
                    simplify_constant_block(&mut node.block.lock(), captured, &mut loop_state)
                }
                Statement::Repeat(node) => {
                    simplify_constant_block(&mut node.block.lock(), captured, &mut loop_state)
                }
                Statement::NumericFor(node) => {
                    simplify_constant_block(&mut node.block.lock(), captured, &mut loop_state)
                }
                Statement::GenericFor(node) => {
                    simplify_constant_block(&mut node.block.lock(), captured, &mut loop_state)
                }
                _ => false,
            };
            index += 1;
            continue;
        }

        update_state_after_statement(&block.0[index], captured, state);
        if matches!(
            block.0[index],
            Statement::Return(_) | Statement::Break(_) | Statement::Continue(_)
        ) {
            state.clear();
        }
        index += 1;
    }
    changed
}

fn replace_constants(value: &mut RValue, state: &ConstantState) -> bool {
    if state.is_empty() {
        return false;
    }
    #[cfg(test)]
    CONSTANT_VALUE_VISITS.with(|visits| visits.set(visits.get() + 1));
    decide_tests(value, state)
}

/// What a known value decides of a condition: the truth of the local, and its
/// equality with a literal. Elsewhere the local stays, for `f(v)` and `v < 5`
/// say more than `f(3)` and `3 < 5`. Another string or number is no answer
/// either: the branch the bytecode has for it stays with its test.
fn decide_tests(value: &mut RValue, state: &ConstantState) -> bool {
    use crate::BinaryOperation as Op;
    match value {
        RValue::Local(local) => {
            let Some(constant) = state.get(local) else { return false };
            *value = RValue::Literal(constant.clone());
            true
        }
        RValue::Unary(unary) if unary.operation == crate::UnaryOperation::Not => decide_tests(&mut unary.value, state),
        RValue::Binary(binary) if matches!(binary.operation, Op::And | Op::Or) =>
            decide_tests(&mut binary.left, state) | decide_tests(&mut binary.right, state),
        RValue::Binary(binary) if matches!(binary.operation, Op::Equal | Op::NotEqual) => {
            let (local, literal) = match (&*binary.left, &*binary.right) {
                (RValue::Local(local), RValue::Literal(literal))
                | (RValue::Literal(literal), RValue::Local(local)) => (local, literal),
                _ => return false,
            };
            let Some(constant) = state.get(local) else { return false };
            let plain = |literal: &Literal| matches!(literal, Literal::Nil | Literal::Boolean(_));
            let equal = constant == literal;
            if !equal && !plain(constant) && !plain(literal) { return false; }
            *value = Literal::Boolean(equal == (binary.operation == Op::Equal)).into();
            true
        }
        _ => false,
    }
}

fn update_state_after_statement(
    statement: &Statement,
    captured: &FxHashSet<RcLocal>,
    state: &mut ConstantState,
) {
    statement.visit_local_writes(&mut |local| {
        state.remove(local);
        true
    });
    let Statement::Assign(assign) = statement else {
        return;
    };
    if assign.parallel || assign.left.len() != 1 || assign.right.len() != 1 {
        return;
    }
    let LValue::Local(local) = &assign.left[0] else {
        return;
    };
    let RValue::Literal(Literal::Boolean(value)) = assign.right[0] else {
        return;
    };
    if !captured.contains(local) {
        state.insert(local.clone(), Literal::Boolean(value));
    }
}

fn refine_guard(condition: &RValue, taken: bool, captured: &FxHashSet<RcLocal>, state: &mut ConstantState, depth: usize) {
    if depth >= 32 || state.len() >= MAX_ACTIVE_LOCALS { return; }
    match condition {
        RValue::Unary(unary) if unary.operation == crate::UnaryOperation::Not =>
            refine_guard(&unary.value, !taken, captured, state, depth + 1),
        RValue::Binary(binary) => {
            use crate::BinaryOperation as Op;
            if (binary.operation == Op::And && taken) || (binary.operation == Op::Or && !taken) {
                refine_guard(&binary.left, taken, captured, state, depth + 1);
                refine_guard(&binary.right, taken, captured, state, depth + 1);
            } else if (binary.operation == Op::Equal && taken) || (binary.operation == Op::NotEqual && !taken) {
                let pair = match (&*binary.left, &*binary.right) {
                    (RValue::Local(local), RValue::Literal(literal))
                    | (RValue::Literal(literal), RValue::Local(local)) => Some((local, literal)),
                    _ => None,
                };
                if let Some((local, literal)) = pair {
                    // Equality with a primitive literal excludes __eq. Numeric
                    // zero is deliberately absent: +0 == -0 loses the sign bit.
                    let exact = match literal {
                        Literal::Nil | Literal::Boolean(_) => true,
                        Literal::String(bytes) => bytes.len() <= 1024,
                        Literal::Number(n) => n.is_finite() && *n != 0.0
                            && n.abs().to_bits() != std::f64::consts::PI.to_bits(),
                        _ => false,
                    };
                    // A value known already stays: a test for another one stays in the output.
                    if exact && !captured.contains(local) { state.entry(local.clone()).or_insert_with(|| literal.clone()); }
                }
            }
        }
        _ => {} // Truthiness, type hints and calls named type/typeof prove no exact value.
    }
}

fn intersect_states(left: &ConstantState, right: &ConstantState) -> ConstantState {
    left.iter()
        .filter(|(local, value)| right.get(*local) == Some(*value))
        .map(|(local, value)| (local.clone(), value.clone()))
        .collect()
}

/// `else if true then local v = f() ... end end`: a decided `if` that ends an
/// arm keeps a block only for what it declares, and the arm ends there too.
/// The arm takes the statements, and the `elseif true then` is an `else`.
fn lift_decided_tail(arm: &mut Block) -> bool {
    let Some(Statement::If(node)) = arm.0.last() else { return false };
    let RValue::Literal(Literal::Boolean(taken)) = node.condition else { return false };
    let selected = if taken { node.then_block.clone() } else { node.else_block.clone() };
    let mut selected = selected.lock();
    if selected.0.iter().any(|statement| matches!(statement, Statement::Label(_) | Statement::Goto(_))) { return false; }
    arm.0.pop();
    arm.0.append(&mut selected.0);
    true
}

fn block_can_flatten_into_parent(block: &Block) -> bool {
    !block.0.iter().any(|statement| {
        matches!(statement, Statement::Assign(assign) if assign.prefix)
            || matches!(statement, Statement::Label(_) | Statement::Goto(_))
    })
}

fn is_loop_statement(statement: &Statement) -> bool {
    matches!(
        statement,
        Statement::While(_)
            | Statement::Repeat(_)
            | Statement::NumericFor(_)
            | Statement::GenericFor(_)
    )
}

fn statement_written_locals_deep(statement: &Statement) -> FxHashSet<RcLocal> {
    let mut written = FxHashSet::default();
    statement.visit_local_writes(&mut |local| {
        written.insert(local.clone());
        true
    });
    match statement {
        Statement::While(node) => collect_block_writes(&node.block.lock(), &mut written),
        Statement::Repeat(node) => collect_block_writes(&node.block.lock(), &mut written),
        Statement::NumericFor(node) => {
            written.insert(node.counter.clone());
            collect_block_writes(&node.block.lock(), &mut written);
        }
        Statement::GenericFor(node) => {
            written.extend(node.res_locals.iter().cloned());
            collect_block_writes(&node.block.lock(), &mut written);
        }
        _ => {}
    }
    written
}

fn collect_block_writes(block: &Block, written: &mut FxHashSet<RcLocal>) {
    for statement in &block.0 {
        statement.visit_local_writes(&mut |local| {
            written.insert(local.clone());
            true
        });
        match statement {
            Statement::If(node) => {
                collect_block_writes(&node.then_block.lock(), written);
                collect_block_writes(&node.else_block.lock(), written);
            }
            Statement::While(node) => collect_block_writes(&node.block.lock(), written),
            Statement::Repeat(node) => collect_block_writes(&node.block.lock(), written),
            Statement::NumericFor(node) => {
                written.insert(node.counter.clone());
                collect_block_writes(&node.block.lock(), written);
            }
            Statement::GenericFor(node) => {
                written.extend(node.res_locals.iter().cloned());
                collect_block_writes(&node.block.lock(), written);
            }
            _ => {}
        }
    }
}

// None preserves the old goto/label bailout. Some(false) proves that an
// initially empty state stays empty and no If condition is independently
// reduced. This adds flags to the existing structured-block scan, without
// walking expressions or entering closure bodies.
fn constant_opportunities(block: &Block) -> Option<bool> {
    let mut opportunity = false;
    for statement in &block.0 {
        match statement {
            Statement::Goto(_) | Statement::Label(_) => return None,
            Statement::Assign(assign) => {
                opportunity |= !assign.parallel
                    && matches!(assign.left.as_slice(), [LValue::Local(_)])
                    && matches!(assign.right.as_slice(), [RValue::Literal(Literal::Boolean(_))]);
            }
            Statement::If(node) => {
                // Keep scanning both arms even when an opportunity is known:
                // a goto anywhere disables propagation for this function.
                constant_opportunities(&node.then_block.lock())?;
                constant_opportunities(&node.else_block.lock())?;
                opportunity = true;
            }
            Statement::While(node) => opportunity |= constant_opportunities(&node.block.lock())?,
            Statement::Repeat(node) => opportunity |= constant_opportunities(&node.block.lock())?,
            Statement::NumericFor(node) => opportunity |= constant_opportunities(&node.block.lock())?,
            Statement::GenericFor(node) => opportunity |= constant_opportunities(&node.block.lock())?,
            _ => {}
        }
    }
    Some(opportunity)
}

// ---------------------------------------------------------------------------
// 5.3 / 5.4: unused stores and redundant aliases

fn upvalue_locals(upvalues: &[crate::Upvalue]) -> FxHashSet<RcLocal> {
    upvalues.iter().map(|upvalue| match upvalue {
        crate::Upvalue::Copy(local) | crate::Upvalue::Ref(local) => local.clone(),
    }).collect()
}

/// Whether some store looks dead in this function alone: the first one removed
/// does, and an upvalue's store is refused later. A closure reads the locals
/// it captures.
fn holds_dead_discard(block: &Block) -> bool {
    fn store(statement: &Statement) -> Option<&RcLocal> {
        let Statement::Assign(assign) = statement else { return None };
        match (assign.left.as_slice(), assign.right.as_slice()) {
            ([LValue::Local(local)], []) => Some(local),
            // Not disposable, whatever is in it.
            (_, [RValue::Call(_) | RValue::MethodCall(_) | RValue::Index(_) | RValue::Global(_) | RValue::Closure(_)
                | RValue::Table(_) | RValue::Select(crate::Select::Call(_) | crate::Select::MethodCall(_))]) => None,
            ([LValue::Local(local)], [_]) => Some(local),
            _ => None,
        }
    }
    let mut unread = FxHashSet::default();
    block.any_statement(&mut |statement| {
        unread.extend(store(statement).map(RcLocal::stable_id));
        false
    });
    let read = unread.is_empty() || block.any_statement(&mut |statement| {
        statement.visit_local_reads(&mut |local| {
            unread.remove(&local.stable_id());
            true
        });
        unread.is_empty()
    });
    !read && block.any_statement(&mut |statement| store(statement).is_some_and(|local| unread.contains(&local.stable_id()))
        && dead_store_candidate(statement, 0, &FxHashSet::default()).is_some())
}

fn collect_current_function_usage(block: &Block) -> FxHashMap<RcLocal, crate::inline_temps::Usage> {
    let mut usage = FxHashMap::default();
    collect_current_function_usage_in_block(block, &mut usage);
    usage
}

fn collect_current_function_usage_in_block(
    block: &Block,
    usage: &mut FxHashMap<RcLocal, crate::inline_temps::Usage>,
) {
    for statement in &block.0 {
        statement.visit_local_reads(&mut |local| {
            usage.entry(local.clone()).or_default().reads += 1;
            true
        });
        statement.visit_local_writes(&mut |local| {
            usage.entry(local.clone()).or_default().writes += 1;
            true
        });
        crate::deinline::visit_stmt_rvalues(statement, &mut |value| {
            record_direct_closure_captures(value, usage);
            true
        });
        match statement {
            Statement::If(node) => {
                collect_current_function_usage_in_block(&node.then_block.lock(), usage);
                collect_current_function_usage_in_block(&node.else_block.lock(), usage);
            }
            Statement::While(node) => {
                collect_current_function_usage_in_block(&node.block.lock(), usage)
            }
            Statement::Repeat(node) => {
                collect_current_function_usage_in_block(&node.block.lock(), usage)
            }
            Statement::NumericFor(node) => {
                collect_current_function_usage_in_block(&node.block.lock(), usage)
            }
            Statement::GenericFor(node) => {
                collect_current_function_usage_in_block(&node.block.lock(), usage)
            }
            _ => {}
        }
    }
}

fn record_direct_closure_captures(
    value: &RValue,
    usage: &mut FxHashMap<RcLocal, crate::inline_temps::Usage>,
) {
    if let RValue::Closure(closure) = value {
        for upvalue in &closure.upvalues {
            let local = match upvalue {
                crate::Upvalue::Copy(local) | crate::Upvalue::Ref(local) => local,
            };
            usage.entry(local.clone()).or_default().captured = true;
        }
        // The child body is a different function. Its own cleanup invocation
        // accounts for its locals; parent bindings are already represented by
        // the closure's explicit upvalue list above.
        return;
    }
    value.visit_rvalues(&mut |child| {
        record_direct_closure_captures(child, usage);
        true
    });
}

#[derive(Debug)]
struct DeadStoreCandidate {
    statement_id: usize,
    destination: RcLocal,
    prefix: bool,
    reads: Vec<RcLocal>,
}

fn remove_dead_discards_with_worklist(block: &mut Block, function_upvalues: &FxHashSet<RcLocal>) {
    let mut candidates = Vec::new();
    let mut next_statement_id = 0;
    collect_dead_store_candidates(
        block,
        function_upvalues,
        &mut next_statement_id,
        &mut candidates,
    );
    if candidates.is_empty() {
        return;
    }

    let mut usage = collect_current_function_usage(block);
    let mut candidates_by_destination = FxHashMap::<RcLocal, Vec<usize>>::default();
    for (index, candidate) in candidates.iter().enumerate() {
        candidates_by_destination
            .entry(candidate.destination.clone())
            .or_default()
            .push(index);
    }

    let mut queue = (0..candidates.len()).collect::<VecDeque<_>>();
    let mut removed = vec![false; candidates.len()];
    let mut removed_statements = FxHashSet::default();
    while let Some(index) = queue.pop_front() {
        if removed[index] || !dead_store_is_unused(&candidates[index], &usage) {
            continue;
        }
        removed[index] = true;
        let candidate = &candidates[index];
        removed_statements.insert(candidate.statement_id);

        let destination_became_single =
            if let Some(destination_usage) = usage.get_mut(&candidate.destination) {
                destination_usage.writes = destination_usage.writes.saturating_sub(1);
                destination_usage.writes == 1
            } else {
                false
            };
        if destination_became_single {
            enqueue_destination_candidates(
                &candidate.destination,
                &candidates_by_destination,
                &mut queue,
            );
        }
        for read in &candidate.reads {
            let read_became_unused = if let Some(read_usage) = usage.get_mut(read) {
                read_usage.reads = read_usage.reads.saturating_sub(1);
                read_usage.reads == 0
            } else {
                false
            };
            if read_became_unused {
                enqueue_destination_candidates(read, &candidates_by_destination, &mut queue);
            }
        }
    }

    if !removed_statements.is_empty() {
        let mut next_statement_id = 0;
        remove_marked_statements(block, &removed_statements, &mut next_statement_id);
    }
}

fn collect_dead_store_candidates(
    block: &Block,
    function_upvalues: &FxHashSet<RcLocal>,
    next_statement_id: &mut usize,
    candidates: &mut Vec<DeadStoreCandidate>,
) {
    for statement in &block.0 {
        let statement_id = *next_statement_id;
        *next_statement_id += 1;
        if let Some(candidate) = dead_store_candidate(statement, statement_id, function_upvalues) {
            candidates.push(candidate);
        }
        match statement {
            Statement::If(node) => {
                collect_dead_store_candidates(
                    &node.then_block.lock(),
                    function_upvalues,
                    next_statement_id,
                    candidates,
                );
                collect_dead_store_candidates(
                    &node.else_block.lock(),
                    function_upvalues,
                    next_statement_id,
                    candidates,
                );
            }
            Statement::While(node) => collect_dead_store_candidates(
                &node.block.lock(),
                function_upvalues,
                next_statement_id,
                candidates,
            ),
            Statement::Repeat(node) => collect_dead_store_candidates(
                &node.block.lock(),
                function_upvalues,
                next_statement_id,
                candidates,
            ),
            Statement::NumericFor(node) => collect_dead_store_candidates(
                &node.block.lock(),
                function_upvalues,
                next_statement_id,
                candidates,
            ),
            Statement::GenericFor(node) => collect_dead_store_candidates(
                &node.block.lock(),
                function_upvalues,
                next_statement_id,
                candidates,
            ),
            _ => {}
        }
    }
}

fn dead_store_candidate(
    statement: &Statement,
    statement_id: usize,
    function_upvalues: &FxHashSet<RcLocal>,
) -> Option<DeadStoreCandidate> {
    let Statement::Assign(assign) = statement else {
        return None;
    };
    if assign.parallel || assign.left.len() != 1 || assign.right.len() > 1 {
        return None;
    }
    let LValue::Local(local) = &assign.left[0] else {
        return None;
    };
    if function_upvalues.contains(local) {
        return None;
    }
    if !assign.right.is_empty() && !assign.right.first().is_some_and(disposable_unused_value) {
        return None;
    }
    let mut reads = Vec::new();
    statement.visit_local_reads(&mut |local| {
        reads.push(local.clone());
        true
    });
    Some(DeadStoreCandidate {
        statement_id,
        destination: local.clone(),
        prefix: assign.prefix,
        reads,
    })
}

fn dead_store_is_unused(
    candidate: &DeadStoreCandidate,
    usage: &FxHashMap<RcLocal, crate::inline_temps::Usage>,
) -> bool {
    usage.get(&candidate.destination).is_none_or(|local_usage| {
        local_usage.reads == 0
            && !local_usage.captured
            // A prefix declaration owns the lexical binding for later writes.
            // Keep it until those writes have themselves disappeared; otherwise
            // `local v; v, x = call()` would silently turn `v` into a global.
            && (!candidate.prefix || local_usage.writes == 1)
    })
}

fn enqueue_destination_candidates(
    local: &RcLocal,
    candidates_by_destination: &FxHashMap<RcLocal, Vec<usize>>,
    queue: &mut VecDeque<usize>,
) {
    if let Some(indices) = candidates_by_destination.get(local) {
        queue.extend(indices.iter().copied());
    }
}

fn remove_marked_statements(
    block: &mut Block,
    removed: &FxHashSet<usize>,
    next_statement_id: &mut usize,
) {
    let statements = std::mem::take(&mut block.0);
    block.0.reserve(statements.len());
    for mut statement in statements {
        let statement_id = *next_statement_id;
        *next_statement_id += 1;
        if removed.contains(&statement_id) {
            continue;
        }
        match &mut statement {
            Statement::If(node) => {
                remove_marked_statements(&mut node.then_block.lock(), removed, next_statement_id);
                remove_marked_statements(&mut node.else_block.lock(), removed, next_statement_id);
            }
            Statement::While(node) => {
                remove_marked_statements(&mut node.block.lock(), removed, next_statement_id)
            }
            Statement::Repeat(node) => {
                remove_marked_statements(&mut node.block.lock(), removed, next_statement_id)
            }
            Statement::NumericFor(node) => {
                remove_marked_statements(&mut node.block.lock(), removed, next_statement_id)
            }
            Statement::GenericFor(node) => {
                remove_marked_statements(&mut node.block.lock(), removed, next_statement_id)
            }
            _ => {}
        }
        block.0.push(statement);
    }
}

fn disposable_unused_value(value: &RValue) -> bool {
    // Keep recovered helper definitions and named tables even when all of their
    // optimized call sites disappeared; they are valuable source structure and
    // are not the scalar/lookup junk this cleanup targets.
    // Use the bounded effect summary of the emitted expression. In particular,
    // comparisons with primitive literals cannot dispatch __eq, but math.pi,
    // non-finite constants and vector literals can emit environment lookups.
    // Reading a captured value is disposable here: this deletes an unused
    // evaluation in place, never moves it across a callback.
    let summary = crate::effects::summarize(value, &|_| true);
    !summary.exhausted && summary.effects.is_total_pure() && !contains_structural_definition(value)
}

fn contains_structural_definition(value: &RValue) -> bool {
    matches!(value, RValue::Closure(_) | RValue::Table(_))
        || !value.visit_rvalues(&mut |child| !contains_structural_definition(child))
}

// ---------------------------------------------------------------------------
// 5.9: a void return inside a function-tail loop is a break

fn rewrite_tail_loop_returns(block: &mut Block) {
    let mut runtime = (0..block.0.len()).rev()
        .filter(|&index| !matches!(block.0[index], Statement::Comment(_) | Statement::Empty(_)));
    let loop_index = match (runtime.next(), runtime.next()) {
        (Some(index), _) if is_loop_statement(&block.0[index]) => Some(index),
        (Some(return_index), Some(loop_index))
            if is_loop_statement(&block.0[loop_index])
                && matches!(&block.0[return_index], Statement::Return(ret) if ret.values.is_empty()) =>
        {
            Some(loop_index)
        }
        _ => None,
    };
    let Some(loop_index) = loop_index else {
        return;
    };
    let loop_body = match &mut block.0[loop_index] {
        Statement::While(node) => &mut node.block,
        Statement::Repeat(node) => &mut node.block,
        Statement::NumericFor(node) => &mut node.block,
        Statement::GenericFor(node) => &mut node.block,
        _ => unreachable!(),
    };
    replace_void_returns_with_break(&mut loop_body.lock());
}

fn replace_void_returns_with_break(block: &mut Block) {
    // A jump out of the loop alone in its arm would be the condition's own:
    // the RETURN there is a `return` of the source.
    if let [Statement::Return(only)] = block.0.as_slice() && only.site.address != 0 {
        return;
    }
    for statement in &mut block.0 {
        if matches!(statement, Statement::Return(ret) if ret.values.is_empty()) {
            *statement = Statement::Break(Break {});
            continue;
        }
        match statement {
            Statement::If(node) => {
                replace_void_returns_with_break(&mut node.then_block.lock());
                replace_void_returns_with_break(&mut node.else_block.lock());
            }
            // A break inside a nested loop would target the wrong loop.
            Statement::While(_)
            | Statement::Repeat(_)
            | Statement::NumericFor(_)
            | Statement::GenericFor(_) => {}
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// 5.7: preserve a named module table when it owns several functions

fn recover_named_module_return(block: &mut Block, script_name: Option<&str>) {
    if count_declared_locals(block) >= MAX_ACTIVE_LOCALS {
        return;
    }
    let table = match block.0.last() {
        Some(Statement::Return(return_)) => match return_.values.as_slice() {
            [RValue::Table(table)] => table,
            _ => return,
        },
        _ => return,
    };
    if table
        .0
        .iter()
        .filter(|(_, value)| matches!(value, RValue::Closure(_)))
        .count()
        < 2
        || !table.0.iter().all(|(key, _)| {
            matches!(key, Some(RValue::Literal(Literal::String(bytes))) if valid_identifier(bytes))
        })
    {
        return;
    }
    let table = table.clone();

    let mut reserved = FxHashSet::default();
    crate::rehoist_constants::collect_reserved_identifiers(block, &mut reserved);
    let base = script_name
        .and_then(crate::name_locals::script_module_hint)
        .unwrap_or_else(|| "Module".to_string());
    let module = crate::rehoist_constants::unique_local(&base, &mut reserved);
    let mut statements = Vec::with_capacity(table.0.len() + 2);
    let mut declaration = Assign::new(
        vec![LValue::Local(module.clone())],
        vec![RValue::Table(Table::default())],
    );
    declaration.prefix = true;
    statements.push(declaration.into());
    statements.extend(table.0.into_iter().map(|(key, value)| {
        Assign::new(
            vec![LValue::Index(Index::new(
                RValue::Local(module.clone()),
                key.unwrap(),
            ))],
            vec![value],
        )
        .into()
    }));
    statements.push(crate::Return::new(vec![RValue::Local(module)]).into());
    block.0.splice(block.0.len() - 1.., statements);
}

fn valid_identifier(bytes: &[u8]) -> bool {
    let Ok(name) = std::str::from_utf8(bytes) else {
        return false;
    };
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

fn count_declared_locals(block: &Block) -> usize {
    block
        .0
        .iter()
        .map(|statement| {
            let direct = match statement {
                Statement::Assign(assign) if assign.prefix => assign
                    .left
                    .iter()
                    .filter(|left| matches!(left, LValue::Local(_)))
                    .count(),
                Statement::NumericFor(_) => 1,
                Statement::GenericFor(node) => node.res_locals.len(),
                _ => 0,
            };
            direct
                + match statement {
                    Statement::If(node) => {
                        // Both arms can share a Block after an AST clone.
                        // Release the first lock before acquiring the second.
                        let then_count = count_declared_locals(&node.then_block.lock());
                        let else_count = count_declared_locals(&node.else_block.lock());
                        then_count + else_count
                    }
                    Statement::While(node) => count_declared_locals(&node.block.lock()),
                    Statement::Repeat(node) => count_declared_locals(&node.block.lock()),
                    Statement::NumericFor(node) => count_declared_locals(&node.block.lock()),
                    Statement::GenericFor(node) => count_declared_locals(&node.block.lock()),
                    _ => 0,
                }
        })
        .sum()
}

#[cfg(test)]
mod reference;
#[cfg(test)]
mod differential;
#[cfg(test)]
thread_local! {
    static CONSTANT_VALUE_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static REFERENCE_VALUE_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::cleanup_final;
    use crate::{
        Assign, Binary, BinaryOperation, Block, Call, Closure, Function, Global, If, Index, LValue,
        Literal, Local, RValue, RcLocal, Return, Table, Upvalue, While,
    };
    use by_address::ByAddress;
    use parking_lot::Mutex;
    use triomphe::Arc;

    fn local(name: &str) -> RcLocal {
        RcLocal::new(Local::new(Some(name.to_string())))
    }

    /// An `if` with nothing in either arm goes when its test can do nothing,
    /// and stays when the test may call a metamethod or a function.
    #[test]
    fn empty_ifs_go_only_where_the_test_is_inert() {
        let value = local("value");
        let empty = |condition: RValue| -> crate::Statement { If::new(condition, Block::default(), Block::default()).into() };
        let equal = |left: RValue, right: RValue| RValue::Binary(Binary::new(left, right, BinaryOperation::Equal));
        let inert = [
            RValue::Local(value.clone()),
            equal(Literal::Boolean(false).into(), Literal::Nil.into()),
            equal(value.clone().into(), Literal::String(b"Glitched".to_vec()).into()),
        ];
        for condition in inert {
            let mut block = Block(vec![empty(condition)]);
            assert!(super::remove_empty_ifs(&mut block, &Default::default()));
            assert!(block.0.is_empty(), "{block}");
            // One the source wrote empty stays.
            let mut block = Block(vec![empty(RValue::Local(value.clone()))]);
            let source = super::empty_ifs(&mut block);
            assert!(!super::remove_empty_ifs(&mut block, &source));
        }
        let other = local("other");
        let active = [
            RValue::Call(Call::new(global("check"), vec![])),
            equal(value.clone().into(), other.into()),
            RValue::Index(Index::new(value.into(), Literal::String(b"Enabled".to_vec()).into())),
        ];
        for condition in active {
            let mut block = Block(vec![empty(condition)]);
            assert!(!super::remove_empty_ifs(&mut block, &Default::default()));
            assert_eq!(block.0.len(), 1);
        }
    }

    fn global(name: &str) -> RValue {
        RValue::Global(Global::from(name))
    }

    fn string(value: &str) -> RValue {
        RValue::Literal(Literal::String(value.as_bytes().to_vec()))
    }

    fn boolean(value: bool) -> RValue {
        RValue::Literal(Literal::Boolean(value))
    }

    fn declare(local: &RcLocal, values: Vec<RValue>) -> crate::Statement {
        let mut assign = Assign::new(vec![LValue::Local(local.clone())], values);
        assign.prefix = true;
        assign.into()
    }

    fn call(name: &str) -> crate::Statement {
        Call::new(global(name), vec![]).into()
    }

    fn closure() -> RValue {
        RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(Function::default()))),
            upvalues: vec![],
        })
    }

    #[test]
    fn repeated_local_guard_selects_the_matching_arm_without_changing_its_value() {
        let flag = local("flag");
        let nested = || If::new(
            flag.clone().into(),
            Block(vec![Call::new(global("yes"), vec![flag.clone().into()]).into()]),
            Block(vec![Call::new(global("no"), vec![flag.clone().into()]).into()]),
        );
        let mut block = Block(vec![If::new(
            flag.clone().into(),
            Block(vec![nested().into()]),
            Block(vec![nested().into()]),
        ).into()]);
        cleanup_final(&mut block, None);
        let expected = Block(vec![nested().into()]).to_string();
        assert_eq!(block.to_string(), expected);
        cleanup_final(&mut block, None);
        assert_eq!(block.to_string(), expected);
    }

    #[test]
    fn repeated_guard_requires_the_same_binding_and_an_immediate_read() {
        let flag = local("flag");
        let effect = || RValue::Call(Call::new(global("observe"), vec![]));
        for (first, second, prefix) in [
            (flag.clone().into(), local("flag").into(), vec![]),
            (effect(), effect(), vec![]),
            (flag.clone().into(), flag.clone().into(), vec![call("mutate")]),
            (flag.clone().into(), flag.clone().into(), vec![
                Assign::new(vec![LValue::Local(flag.clone())], vec![global("other")]).into(),
            ]),
        ] {
            let mut inner = Block(prefix);
            inner.0.push(If::new(second, Block(vec![call("yes")]), Block(vec![call("no")])).into());
            let mut block = Block(vec![If::new(first, Block(vec![call("outer")]), inner).into()]);
            let before = block.to_string();
            cleanup_final(&mut block, None);
            assert_eq!(block.to_string(), before);
        }
    }

    #[test]
    fn removes_dead_false_branch_and_boolean_stores() {
        let flag = local("v4");
        let mut block = Block(vec![
            declare(&flag, vec![]),
            Assign::new(vec![LValue::Local(flag.clone())], vec![boolean(true)]).into(),
            If::new(
                crate::Unary::new(RValue::Local(flag), crate::UnaryOperation::Not).into(),
                Block(vec![call("dead")]),
                Block::default(),
            )
            .into(),
            call("live"),
        ]);

        cleanup_final(&mut block, None);

        assert_eq!(block.to_string(), "live()");
    }

    #[test]
    fn runtime_guard_values_keep_signed_zero_capture_and_unknown_types() {
        use super::{ConstantState, refine_guard, FxHashSet};
        let x = local("x");
        x.0.lock().1 = Some("number".into());
        for literal in [Literal::Boolean(false), Literal::Nil, Literal::Number(7.0), Literal::Number(0.0), Literal::Number(-0.0), Literal::Number(f64::INFINITY)] {
            let mut state = ConstantState::default();
            let condition = crate::Binary::new(x.clone().into(), literal.clone().into(), crate::BinaryOperation::Equal).into();
            refine_guard(&condition, true, &FxHashSet::default(), &mut state, 0);
            let exact = matches!(literal, Literal::Boolean(_) | Literal::Nil | Literal::Number(7.0));
            assert_eq!(state.contains_key(&x), exact);
            let mut opposite = ConstantState::default();
            refine_guard(&condition, false, &FxHashSet::default(), &mut opposite, 0);
            assert!(opposite.is_empty());
            let mut captured = ConstantState::default();
            refine_guard(&condition, true, &[x.clone()].into_iter().collect(), &mut captured, 0);
            assert!(captured.is_empty());
        }
        let mut state = ConstantState::default();
        refine_guard(&x.clone().into(), false, &FxHashSet::default(), &mut state, 0);
        assert!(state.is_empty(), "falsey does not distinguish false from nil");
    }

    #[test]
    fn captured_boolean_is_not_propagated_across_calls() {
        let flag = local("flag");
        let holder = local("holder");
        let captured = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(Function::default()))),
            upvalues: vec![Upvalue::Ref(flag.clone())],
        });
        let mut block = Block(vec![
            declare(&flag, vec![boolean(true)]),
            declare(&holder, vec![captured]),
            call("invoke"),
            If::new(
                RValue::Local(flag),
                Block(vec![call("kept")]),
                Block::default(),
            )
            .into(),
        ]);

        cleanup_final(&mut block, None);

        assert!(block.to_string().contains("if flag then"));
    }

    #[test]
    fn current_function_usage_keeps_binding_captured_only_by_child() {
        let flag = local("flag");
        let holder = local("holder");
        let captured = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(Function::default()))),
            upvalues: vec![Upvalue::Ref(flag.clone())],
        });
        let mut block = Block(vec![
            declare(&flag, vec![boolean(false)]),
            declare(&holder, vec![captured]),
        ]);

        cleanup_final(&mut block, None);

        let output = block.to_string();
        assert!(output.contains("local flag = false"), "{output}");
        assert!(output.contains("local function holder"), "{output}");
    }

    #[test]
    fn current_function_upvalue_writes_are_never_treated_as_dead_constants() {
        let flag = local("flag");
        let holder = local("holder");
        let function = Arc::new(Mutex::new(Function {
            body: Block(vec![
                Assign::new(vec![LValue::Local(flag.clone())], vec![boolean(false)]).into(),
                call("invoke"),
                If::new(
                    RValue::Local(flag.clone()),
                    Block(vec![call("kept")]),
                    Block::default(),
                )
                .into(),
            ]),
            ..Function::default()
        }));
        let mut block = Block(vec![declare(
            &holder,
            vec![RValue::Closure(Closure {
                node_origin: Default::default(),
                function: ByAddress(function.clone()),
                upvalues: vec![Upvalue::Ref(flag)],
            })],
        )]);

        cleanup_final(&mut block, None);

        let output = function.lock().body.to_string();
        assert!(output.contains("flag = false"), "{output}");
        assert!(output.contains("if flag then"), "{output}");
    }

    #[test]
    fn entry_constant_is_not_propagated_through_while_back_edge() {
        let flag = local("flag");
        let mut block = Block(vec![
            declare(&flag, vec![boolean(true)]),
            While::new(
                RValue::Local(flag.clone()),
                Block(vec![Assign::new(
                    vec![LValue::Local(flag)],
                    vec![boolean(false)],
                )
                .into()]),
            )
            .into(),
        ]);

        cleanup_final(&mut block, None);

        let output = block.to_string();
        assert!(output.contains("while flag do"), "{output}");
        assert!(!output.contains("while true do"), "{output}");
    }

    #[test]
    fn discarded_primitive_checks_use_emitted_effects_and_keep_observers() {
        let value = local("value");
        let equality = |right: RValue| -> RValue {
            Binary::new(value.clone().into(), right, BinaryOperation::Equal).into()
        };
        let cases = vec![
            (equality(Literal::Nil.into()), false),
            (equality(boolean(false)), false),
            (equality(string("ready")), false),
            (equality(Literal::Number(2.0).into()), false),
            (equality(local("other").into()), true),
            (Index::new(value.clone().into(), string("field")).into(), true),
            (Call::new(global("observe"), vec![]).into(), true),
            (Literal::Number(std::f64::consts::PI).into(), true),
            (Literal::Number(f64::INFINITY).into(), true),
            (Literal::Vector(1.0, 2.0, 3.0).into(), true),
            (Binary::new(value.clone().into(), Literal::Number(1.0).into(), BinaryOperation::Add).into(), true),
            (RValue::Table(Table::default()), true),
        ];
        for (rhs, kept) in cases {
            let mut block = Block(vec![declare(&local("_"), vec![rhs])]);
            let before = block.to_string();
            cleanup_final(&mut block, None);
            assert_eq!(!block.is_empty(), kept, "{before}");
            if kept { assert_eq!(block.to_string(), before); }
        }
        // Exhausted summaries never grant permission to discard.
        let wide = Table::new(vec![(None, boolean(true)); 8193]);
        assert!(!super::disposable_unused_value(&wide.into()));
    }

    #[test]
    fn drops_copies_of_a_local_to_itself_and_names_nothing_reads() {
        let (kept, other, read) = (local("kept"), local("other"), local("_"));
        let call = || RValue::Call(Call::new(global("observe"), vec![]));
        let mut block = Block(vec![
            declare(&kept, vec![call()]),
            Assign::new(vec![kept.clone().into()], vec![kept.clone().into()]).into(),
            Assign::new(vec![kept.clone().into()], vec![other.clone().into()]).into(),
        ]);
        super::drop_self_copies(&mut block);
        assert_eq!(block.to_string(), "local kept = observe()\nkept = other");
        let pair = |left: [&RcLocal; 2]| -> crate::Statement {
            let mut assign = Assign::new(left.map(|local| local.clone().into()).into(), vec![call()]);
            assign.prefix = true;
            assign.into()
        };
        let mut block = Block(vec![
            pair([&local("_"), &local("_")]),
            pair([&kept, &local("_")]),
            // A source may name a local it reads `_`.
            pair([&kept, &read]),
            crate::Return::new(vec![read.clone().into()]).into(),
        ]);
        super::drop_unused_results(&mut block);
        assert_eq!(block.to_string(), "observe()\nlocal kept = observe()\nlocal kept, _ = observe()\nreturn _");
    }

    #[test]
    fn keeps_discarded_calls_that_can_raise_or_be_overridden() {
        let format = RValue::Index(Index::new(global("string"), string("format")));
        let mut block = Block(vec![
            Call::new(
                format,
                vec![
                    string("[BugsReplicator] [%.2f] %s | Plant: %s | Reason: %s"),
                    RValue::Literal(Literal::Number(1.0)),
                    string("STOP"),
                    string("Plant"),
                    string("Reason"),
                ],
            )
            .into(),
            Call::new(global("require"), vec![global("Module")]).into(),
        ]);

        cleanup_final(&mut block, None);

        let output = block.to_string();
        assert!(output.contains("string.format"), "{output}");
        assert!(output.contains("require(Module)"), "{output}");
    }

    #[test]
    fn keeps_untrusted_format_and_potentially_raising_dead_values() {
        let format = RValue::Index(Index::new(global("string"), string("format")));
        let invalid_format: crate::Statement =
            Call::new(format, vec![string("%d"), RValue::Table(Table::default())]).into();
        let arithmetic = local("arithmetic");
        let lookup = local("lookup");
        let mut block = Block(vec![
            invalid_format,
            declare(
                &arithmetic,
                vec![Binary::new(
                    RValue::Literal(Literal::Number(1.0)),
                    string("x"),
                    BinaryOperation::Add,
                )
                .into()],
            ),
            declare(
                &lookup,
                vec![RValue::Index(Index::new(
                    RValue::Literal(Literal::Nil),
                    string("field"),
                ))],
            ),
        ]);

        cleanup_final(&mut block, None);

        let output = block.to_string();
        assert!(output.contains("string.format(\"%d\", {})"), "{output}");
        assert!(output.contains("local arithmetic = 1 + \"x\""), "{output}");
        assert!(output.contains("local lookup = (nil).field"), "{output}");
    }

    #[test]
    fn keeps_predeclaration_that_scopes_later_effectful_multi_write() {
        let unused = local("v2");
        let result = local("result");
        let mut block = Block(vec![
            declare(&unused, vec![]),
            Assign::new(
                vec![LValue::Local(unused.clone()), LValue::Local(result.clone())],
                vec![Call::new(global("render"), vec![]).into()],
            )
            .into(),
            Return::new(vec![RValue::Local(result)]).into(),
        ]);

        cleanup_final(&mut block, None);

        assert!(block.to_string().starts_with("local v2"));
        assert!(block.to_string().contains("v2, result = render()"));
    }

    #[test]
    fn worklist_removes_transitive_dead_store_chain() {
        let first = local("first");
        let second = local("second");
        let third = local("third");
        let mut block = Block(vec![
            declare(&first, vec![RValue::Literal(Literal::Number(1.0))]),
            declare(&second, vec![RValue::Local(first)]),
            declare(&third, vec![RValue::Local(second)]),
        ]);

        cleanup_final(&mut block, None);

        assert!(block.0.is_empty(), "{}", block);
    }

    #[test]
    fn preserves_calls_to_environment_provided_constructors() {
        let constructor = |class: &str, values: Vec<RValue>| {
            Call::new(
                RValue::Index(Index::new(global(class), string("new"))),
                values,
            )
            .into()
        };
        let mut block = Block(vec![Return::new(vec![
            constructor(
                "Vector3",
                vec![
                    RValue::Literal(Literal::Number(0.0)),
                    RValue::Literal(Literal::Number(0.0)),
                    RValue::Literal(Literal::Number(0.0)),
                ],
            ),
            constructor("CFrame", vec![]),
        ])
        .into()]);

        cleanup_final(&mut block, None);

        assert_eq!(block.to_string(), "return Vector3.new(0, 0, 0), CFrame.new()");
    }

    #[test]
    fn return_in_function_tail_loop_becomes_break() {
        let mut block = Block(vec![While::new(
            boolean(true),
            Block(vec![If::new(
                global("timedOut"),
                Block(vec![Return::new(vec![]).into()]),
                Block::default(),
            )
            .into()]),
        )
        .into()]);

        cleanup_final(&mut block, None);

        assert!(block.to_string().contains("if timedOut then\n\t\tbreak"));
    }

    #[test]
    fn multi_function_return_table_recovers_named_module() {
        let mut block = Block(vec![Return::new(vec![RValue::Table(Table::new(vec![
            (Some(string("Play")), closure()),
            (Some(string("Stop")), closure()),
        ]))])
        .into()]);

        cleanup_final(&mut block, Some("effects/exp-orb.luau"));

        assert_eq!(
            block.to_string(),
            "local ExpOrb = {}\n\nfunction ExpOrb.Play() end\n\nfunction ExpOrb.Stop() end\n\nreturn ExpOrb"
        );
    }

    #[test]
    fn second_run_is_idempotent() {
        let unused = local("_");
        let mut block = Block(vec![
            declare(
                &unused,
                vec![Binary::new(
                    RValue::Literal(Literal::Number(1.0)),
                    RValue::Literal(Literal::Number(2.0)),
                    BinaryOperation::Add,
                )
                .into()],
            ),
            call("live"),
        ]);

        cleanup_final(&mut block, None);
        let once = block.to_string();
        cleanup_final(&mut block, None);

        assert_eq!(block.to_string(), once);
    }

    #[test]
    fn readability_folds_identities_eq_negation_and_trivial_repeat_until_true() {
        let t = local("t");
        let a = local("a");
        let b = local("b");
        let add_zero = Binary::new(
            RValue::Literal(Literal::Number(15.0)),
            RValue::Literal(Literal::Number(0.0)),
            BinaryOperation::Add,
        );
        let len_zero = Binary::new(
            crate::Unary::new(RValue::Local(t.clone()), crate::UnaryOperation::Length).into(),
            RValue::Literal(Literal::Number(0.0)),
            BinaryOperation::Add,
        );
        let not_eq = crate::Unary::new(
            Binary::new(
                RValue::Local(a.clone()),
                RValue::Local(b.clone()),
                BinaryOperation::Equal,
            )
            .into(),
            crate::UnaryOperation::Not,
        );
        let rep = crate::Repeat {
            condition: RValue::Literal(Literal::Boolean(true)),
            block: triomphe::Arc::new(parking_lot::Mutex::new(Block(vec![
                crate::Return::new(vec![add_zero.into(), len_zero.into(), not_eq.into()]).into(),
            ]))),
        };
        let mut block = Block(vec![rep.into()]);
        super::cleanup_readability(&mut block);
        assert_eq!(block.to_string().trim(), "return 15, #t, a ~= b");
    }

    #[test]
    fn readability_collapses_adjacent_builtin_global_aliases() {
        let rg = local("rawget2");
        let ws = local("workspace2");
        let num = local("v87");
        let x = local("x");
        let mut block = Block(vec![
            declare(&rg, vec![global("rawget")]),
            declare(&ws, vec![global("workspace")]),
            declare(
                &x,
                vec![Call::new(RValue::Local(rg), vec![RValue::Local(ws), string("k")]).into()],
            ),
            declare(&num, vec![global("tonumber")]),
            Assign::new(
                vec![num.clone().into()],
                vec![Call::new(RValue::Local(num.clone()), vec![RValue::Local(x)]).into()],
            )
            .into(),
            Return::new(vec![RValue::Local(num)]).into(),
        ]);
        super::cleanup_readability(&mut block);
        assert_eq!(
            block.to_string().trim(),
            "local x = rawget(workspace, \"k\")\nlocal v87 = tonumber(x)\nreturn v87"
        );
    }
}
