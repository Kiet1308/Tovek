//! Calls, and what must be said about how many results they give. The
//! bytecode says of each how many are taken. Where the source would take all
//! of them, a call cut to one needs parentheses, unless nothing could tell:
//! the function gives one anyway, or the one it is passed to takes no more.

use super::*;
use crate::{builtins, deserializer::constant::Constant, engine::print};
use rustc_hash::FxHashMap;

/// The builtin that makes a vector.
const VECTOR: u8 = 54;

/// With the prototype, the function of a call the VM had put a copy beside,
/// until all functions are there.
const LATER: u32 = 1 << 31;

/// Find the functions of those calls and count them. What stays without one
/// calls a function of another script.
pub(super) fn finish(tree: &mut Tree) {
    let mut made: FxHashMap<u32, usize> = FxHashMap::default();
    for (at, function) in tree.functions.iter().enumerate() {
        made.entry(function.proto).or_insert(at);
    }
    for (_, called) in tree.restored.iter_mut().filter(|(_, called)| called.0 & LATER != 0) {
        *called = made.get(&(called.0 & !LATER)).map_or(NO_FUNCTION, |&at| FnId(at as u32));
        if let Some(helper) = tree.functions.get_mut(called.index()) {
            helper.restored += 1;
        }
    }
}

impl Builder<'_, '_> {
    pub(super) fn call(&mut self, id: OpId) -> Id {
        let ir = self.ir;
        let op = ir.op(id);
        let lines = self.lines(id);
        let first = self.prefix(id);
        let base = self.work.list.len();
        self.read_all(id, 1);
        self.cut_last(base, (op.code == LOP_CALL).then_some((id, first)), op.consumes.known());
        let list = self.take_list(base);
        let count = list.len as u16;
        // A method of a string gives one result and needs no parentheses. In a
        // backtick string the printer has to know that it always gives one.
        let shown = self.tree.list(list).last().copied().filter(|&last| {
            op.code == LOP_NAMECALL && matches!(self.tree.expr(last), Expr::Method { .. }) && self.is_single(last)
        });
        if let Some(last) = shown {
            let one = self.push(Expr::One(last), Lines::default());
            self.tree.args[list.range()][list.len as usize - 1] = one;
        }
        let guarded = self.guarded(id, first);
        let call = if op.code == LOP_NAMECALL {
            let name = self.name(id, value::key_of(ir.word(id)));
            self.push(Expr::Method { object: first, name, args: list.start, count, restored: guarded.is_some() }, lines)
        } else {
            // The word above says that the source has no parentheses.
            let constructs = id.0 != 0 && ir.word(OpId(id.0 - 1)).code == LOP_FINCONSTRUCT;
            let marks =
                CallMarks { restored: guarded.is_some(), grouped: self.grouped(id, first, list), constructs, single: false };
            self.push(Expr::Call { callee: first, args: list.start, count, marks }, lines)
        };
        self.tree.restored.extend(guarded.map(|function| (call, function)));
        // Any other call takes it as it was.
        if let Some(last) = shown
            && !print::is_backtick(self.tree, &self.program.chunk.string_table, call)
        {
            self.tree.args[list.range()][list.len as usize - 1] = last;
        }
        self.argument_lines(id);
        call
    }

    /// The function of a call the VM had put a copy beside. It may be made
    /// later: [`Workspace::finish`] looks for it.
    fn guarded(&mut self, id: OpId, callee: Id) -> Option<FnId> {
        let calls = &self.program.guarded;
        if calls.is_empty() {
            return None;
        }
        let at = (self.ir.proto as usize, self.ir.op(id).pc.index());
        let proto = calls[calls.binary_search_by_key(&at, |call| (call.caller, call.pc)).ok()?].callee;
        // Two functions with the same code do the same: a copy fits both.
        let code = |proto: usize| &self.program.chunk.functions[proto].instructions;
        let known = self.known(callee).map(ProtoId::index);
        if known.is_some_and(|known| proto.is_none_or(|proto| known != proto && code(known) != code(proto))) {
            self.fail(id, "a copy of another function than the one that is called");
        }
        Some(known.or(proto).map_or(NO_FUNCTION, |proto| FnId(LATER | proto as u32)))
    }

    /// A call put back over the copy of the function.
    pub(super) fn restored(&mut self, id: OpId, at: u32) -> Id {
        let ir = self.ir;
        let call = &ir.restored[at as usize];
        let (function, holder) = self.called(id, call);
        let mut callee = self.local(holder);
        if let Some(name) = call.member {
            callee = self.tree.around(Expr::Field { base: callee, name: Text(name) }, Lines::default(), callee);
        }
        let base = self.work.list.len();
        let mut read = usize::from(matches!(call.callee, Callee::Made(_)));
        // All results of a call are one expression where they stand.
        let mut several = false;
        for argument in &call.arguments {
            let expr = match *argument {
                Place::Made { .. } | Place::Entered { .. } => {
                    let id = self.read(id, read);
                    read += 1;
                    if self.work.list[base..].last() == Some(&id) && self.gives_many(id) {
                        several = true;
                    } else {
                        self.work.list.push(id);
                    }
                    continue;
                }
                Place::Nil | Place::Nothing | Place::Unsaid => Expr::Nil,
                Place::Rest => Expr::VarArg,
                Place::Boolean(value) => value::boolean(value),
                Place::Number(number) => self.number(number),
                Place::Integer(number) => Expr::Integer(number),
                Place::String(text) => Expr::String(Text(text)),
                Place::Constant(proto, constant) => {
                    let constants = &self.program.function(proto).constants;
                    self.constant(id, constants.get(constant as usize))
                }
            };
            let id = self.tree.leaf(expr);
            self.work.list.push(id);
        }
        // What is not passed is nil. The first one stays: it says that the
        // function takes something.
        while self.work.list.len() > base + 1
            && let [.., before, last] = self.work.list[base..]
            && self.tree.expr(last) == Expr::Nil
            && !self.gives_many(before)
            && matches!(call.arguments[self.work.list.len() - base - 1], Place::Nil | Place::Nothing)
        {
            self.work.list.pop();
        }
        self.cut_last(base, Some((id, callee)), several || call.arguments.last() == Some(&Place::Rest));
        let list = self.take_list(base);
        let marks = CallMarks { restored: true, single: call.exact && call.results.len() == 1, ..CallMarks::default() };
        let expr = Expr::Call { callee, args: list.start, count: list.len as u16, marks };
        let expr = self.push(expr, Lines::default());
        self.tree.restored.push((expr, function));
        expr
    }

    pub(super) fn gives_many(&self, id: Id) -> bool {
        matches!(self.tree.expr(id), Expr::Call { .. } | Expr::Method { .. } | Expr::VarArg)
    }

    /// Cuts the last of the waiting values from `base` on to one result, if
    /// the source would give more of them there; not if it is `open`. `within`:
    /// the call they are the arguments of, and its function.
    pub(super) fn cut_last(&mut self, base: usize, within: Option<(OpId, Id)>, open: bool) {
        let count = self.work.list.len() - base;
        let Some(&last) = self.work.list[base..].last() else { return };
        if !self.gives_many(last) {
            return;
        }
        let single = self.is_single(last);
        // `` `a{b}` `` instead of `("a%*"):format(b)`, which is one value too.
        let backtick = single && print::is_backtick(self.tree, &self.program.chunk.string_table, last);
        let bare = open
            || (single || within.is_some_and(|(_, callee)| self.takes_no_more(callee, count)))
                && !within.is_some_and(|(call, _)| self.copies_early(call, last));
        if !bare || backtick {
            let one = self.tree.around(Expr::One(last), Lines::default(), last);
            *self.work.list.last_mut().expect("it was there") = one;
        } else if single {
            self.mark_single(last);
        }
    }

    /// Tells the printer of a call that gives one result: it needs no parentheses.
    pub(super) fn mark_single(&mut self, id: Id) {
        if self.is_single(id)
            && let Expr::Call { marks, .. } = &mut self.tree.exprs[id.index()]
        {
            marks.single = true;
        }
    }

    /// Whether open results at the end would change when the arguments before
    /// them are read: the fast path of a builtin takes a variable late, and
    /// open results make Luau copy it first.
    fn copies_early(&self, call: OpId, last: Id) -> bool {
        let op = self.ir.op(call);
        op.builtin.is_some()
            && self.shares
            && self.tree.expr(last) != Expr::VarArg
            && self.plan.operands(op)[1..].iter().any(|&value| self.plan.var(value).is_some_and(|var| var.shared))
    }

    /// Whether a function does nothing with more than `count` arguments.
    fn takes_no_more(&self, callee: Id, count: usize) -> bool {
        let known = self.known(callee).is_some_and(|proto| {
            let function = self.program.function(proto);
            !function.is_vararg && count >= usize::from(function.num_parameters)
        });
        known || self.library(callee).is_some_and(|path| builtins::takes(path) == Some(count))
    }

    /// Whether a call gives one result whatever it is asked for.
    fn is_single(&self, call: Id) -> bool {
        match self.tree.expr(call) {
            Expr::Call { callee, marks, .. } => {
                marks.single
                    // An object, or what a library gives.
                    || matches!(self.called_by(callee), CLASS | GIVES_ONE)
                    || self.known(callee).is_some_and(|proto| self.program.proto(proto).returns_one)
                    || self.library(callee).is_some_and(builtins::gives_one)
            }
            // The methods of a string are the string library.
            Expr::Method { object, name, .. } => {
                self.program.standard()
                    && matches!(self.tree.expr(object), Expr::String(_))
                    && builtins::gives_one((b"string", self.bytes(name)))
            }
            _ => false,
        }
    }

    pub(super) fn bytes(&self, text: Text) -> &[u8] {
        self.tree.text(&self.program.chunk.string_table, text)
    }

    /// The path of a library function that nobody can replace; the library is
    /// empty for a global.
    pub(super) fn library(&self, callee: Id) -> Option<builtins::Path<'_>> {
        match self.tree.expr(callee) {
            Expr::Global(name) => self.program.fixed_global(name.index() + 1).then(|| (&b""[..], self.bytes(name))),
            Expr::Field { base, name } => {
                let Expr::Global(library) = self.tree.expr(base) else { return None };
                if !self.program.fixed_library(library.index() + 1) {
                    return None;
                }
                Some((self.bytes(library), self.bytes(name)))
            }
            _ => None,
        }
    }

    /// Whether the function of a call needs parentheses, so that compiled
    /// again it is no call of a builtin: such a one reads its arguments late,
    /// when a later one may have stored into the variable of an earlier one.
    fn grouped(&self, id: OpId, callee: Id, args: List) -> bool {
        let op = self.ir.op(id);
        if op.builtin == Some(VECTOR) {
            return false;
        }
        if op.builtin.is_some() {
            // A call of constants Luau works out by itself, whoever replaced
            // the function. It copies this one to places that give some.
            let constant = |&arg: &Id| match self.tree.expr(arg) {
                Expr::Nil | Expr::True | Expr::False | Expr::Number(_) | Expr::String(_) => true,
                Expr::Local(local) => self.ir.copied && self.tree.locals[local.index()].parameter,
                _ => false,
            };
            return self.program.replaceable
                && self.program.optimized
                && !args.is_empty()
                && self.tree.list(args).iter().all(constant);
        }
        if !self.program.standard() {
            // Where a host replaces the function, a fast call gives another
            // number of results.
            return self.program.optimized && self.imported(id).is_some_and(builtins::is_fast);
        }
        if !self.shares || op.reads.len() < 3 {
            return false;
        }
        let shared = |value: &ValueId| self.plan.var(*value).is_some_and(|var| var.shared);
        let Some(first) = self.plan.operands(op)[1..].iter().position(shared) else { return false };
        self.library(callee).is_some_and(builtins::is_fast)
            && self.tree.list(args)[first + 1..].iter().any(|&arg| !self.is_quiet(arg))
    }

    /// The path the function of a call was loaded by, whatever holds it since.
    fn imported(&self, call: OpId) -> Option<builtins::Path<'_>> {
        let (ir, program) = (self.ir, self.program);
        let maker = ir.maker(*self.plan.operands(ir.op(call)).first()?)?;
        if ir.op(maker).code != LOP_GETIMPORT {
            return None;
        }
        let path = ir.word(maker).aux;
        let name = |at: u32| match ir.constants.get((path >> (20 - 10 * at)) as usize & 1023) {
            Some(&Constant::String(name)) => program.string(name),
            _ => None,
        };
        match path >> 30 {
            1 => Some((b"", name(0)?)),
            2 => Some((name(0)?, name(1)?)),
            _ => None,
        }
    }

    /// Whether evaluating an expression runs no code of a script.
    pub(super) fn is_quiet(&self, id: Id) -> bool {
        match self.tree.expr(id) {
            Expr::Nil | Expr::True | Expr::False | Expr::VarArg | Expr::Number(_) | Expr::Integer(_)
            | Expr::String(_) | Expr::Vector(_) | Expr::Local(_) | Expr::Global(_) | Expr::Function(_) => true,
            _ => false,
        }
    }
}
