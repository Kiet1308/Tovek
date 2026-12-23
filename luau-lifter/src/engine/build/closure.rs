//! Functions made in functions. Whatever a closure takes from outside is a
//! variable of the tree already when it is made, so the function inside is
//! written later with its upvalues known. It is written once for every place
//! that makes it: they may give it different variables.

use super::*;
use crate::{
    classes::{NO_BASE, methods},
    deserializer::{
        constant::Constant,
        function::{LPF_NATIVE_FUNCTION, LPF_NATIVE_MODULE},
    },
    engine::program::{self, is_name},
};

/// Puts a function into the tree whose body is still to be written.
pub(super) fn declare(
    program: &Program,
    tree: &mut Tree,
    work: &mut Workspace,
    proto: ProtoId,
    parent: FnId,
    pc: Pc,
    captures: List,
) -> FnId {
    let id = FnId(tree.functions.len() as u32);
    let function = program.function(proto);
    let &program::Proto { reach: lines, ends, .. } = program.proto(proto);
    let left_out = if function.left_out.is_empty() {
        0
    } else {
        tree.texts.push(&function.left_out);
        (program.chunk.string_table.len() + tree.texts.len()) as u32
    };
    tree.functions.push(Function {
        proto: proto.0,
        parent,
        pc: pc.0,
        method: false,
        native: function.flags & LPF_NATIVE_FUNCTION != 0,
        unnamed: function.function_name == 0 && reads_names(program),
        parameters: List::EMPTY,
        captures,
        returns: 0,
        vararg: function.is_vararg,
        body: List::EMPTY,
        name: program.string(function.function_name).map_or(0, |_| function.function_name as u32),
        lines,
        ends,
        restored: 0,
        left_out,
    });
    work.holder.push(NO_LOCAL);
    id
}

/// Whether the script asks functions for their names.
fn reads_names(program: &Program) -> bool {
    let texts = program.texts;
    texts.debug && texts.info && texts.name_query && program.key != 203 && program.chunk.functions.iter().any(|f| f.function_name != 0)
}

pub(super) fn is_native(program: &Program) -> bool {
    program.function(program.main()).flags & LPF_NATIVE_MODULE != 0
}

impl Builder<'_, '_> {
    /// The variable behind an upvalue of this function.
    pub(super) fn upvalue(&mut self, slot: u8) -> Local {
        let captures = self.tree.functions[self.function.index()].captures;
        if u32::from(slot) >= captures.len {
            self.fail(self.op, "an upvalue nothing gives");
            return Local(0);
        }
        self.tree.bindings[captures.start as usize + usize::from(slot)]
    }

    /// A function made at an operation.
    pub(super) fn closure(&mut self, op: OpId, site: Site, lines: Lines) -> Id {
        let start = self.tree.bindings.len();
        for at in site.captures.range() {
            let local = match self.ir.captures[at] {
                Capture::Value(value) | Capture::Shared(value) => match self.plan.variable[value.index()] {
                    VarId::NONE => {
                        self.fail(op, "a captured value without a variable");
                        continue;
                    }
                    var => self.local_of(var),
                },
                Capture::Parent(slot) => self.upvalue(slot),
                // Nothing shows that the function has it.
                Capture::Hidden(slot) => {
                    let class = match slot {
                        Some(slot) => self.upvalue(slot),
                        None => {
                            let own = self.plan.variable[self.ir.op(op).writes.start as usize];
                            if own.known() { self.local_of(own) } else { NO_LOCAL }
                        }
                    };
                    self.tree.bindings.push(class);
                    continue;
                }
            };
            self.tree.locals[local.index()].captured = true;
            self.tree.bindings.push(local);
        }
        let captures = List { start: start as u32, len: (self.tree.bindings.len() - start) as u32 };
        if self.ir.op(op).code == LOP_DUPCLOSURE
            && let Some(same) = self.made_before(op, site.child, captures)
        {
            self.tree.bindings.truncate(start);
            self.work.again.push(same);
            return self.push(Expr::Function(same), lines);
        }
        let child = declare(self.program, self.tree, self.work, site.child, self.function, site.pc, captures);
        // Its `end` is the last line of the statement that makes it.
        self.more.include(Lines::at(self.tree.functions[child.index()].lines.last));
        // One that holds itself is named by the variable it does that with.
        let own = self.ir.op(op).writes.start;
        let itself = |capture: &Capture| matches!(*capture, Capture::Value(value) | Capture::Shared(value) if value.0 == own);
        self.tree.functions[child.index()].unnamed &= !self.ir.captures[site.captures.range()].iter().any(itself);
        self.push(Expr::Function(child), lines)
    }

    /// A class with its methods.
    pub(super) fn class(&mut self, id: OpId, lines: Lines) -> Id {
        let ir = self.ir;
        let op = ir.op(id);
        let Some(Constant::ClassShape(shape)) = ir.constant(id) else {
            self.fail(id, "a class without a shape");
            return self.push(Expr::Nil, lines);
        };
        let word = ir.word(id);
        let base = if word.b == NO_BASE { NONE } else { self.read(id, 0) };
        if base != NONE && !self.names_a_class(base) {
            self.fail(id, "a superclass no source can name");
        }
        let first = self.program.chunk.string_table.len() + self.program.chunk.classes[shape.class].private;
        let private = |number: usize| Text((first + number) as u32);
        let fields = usize::from(shape.private_fields);
        let mut members = Vec::with_capacity(shape.fields.len() + fields + ir.sites(op).len());
        for &name in &shape.fields {
            members.push(Member { name: self.name(id, name), private: false, method: NONE });
        }
        members.extend((0..fields).map(|number| Member { name: private(number), private: true, method: NONE }));
        for (site, method) in ir.sites(op).iter().zip(methods(ir.code, op.pc.index())) {
            let method = ir.code[method.member];
            let hidden = method.b != 0;
            let name = if hidden { private(fields + method.aux as usize) } else { self.name(id, method.aux as usize) };
            let function = self.closure(id, *site, lines);
            if let Expr::Function(function) = self.tree.expr(function) {
                self.tree.functions[function.index()].unnamed = false;
            }
            members.push(Member { name, private: hidden, method: function });
        }
        let start = self.tree.members.len();
        self.tree.members.extend_from_slice(&members);
        let members = List { start: start as u32, len: members.len() as u32 };
        let name = self.name(id, shape.name);
        self.tree.classes.push(Class { name, open: word.c != 0, base, members });
        self.classes += 1;
        self.push(Expr::Class(self.tree.classes.len() as u32 - 1), lines)
    }

    /// `extends A`, `extends A.B` or `extends A[key]`.
    fn names_a_class(&self, base: Id) -> bool {
        let name = |id: Id| match self.tree.expr(id) {
            Expr::Local(_) => true,
            Expr::Global(name) => is_name(self.bytes(name)),
            _ => false,
        };
        name(base) || matches!(self.tree.expr(base), Expr::Field { base, .. } | Expr::Index { base, .. } if name(base))
    }

    /// The function that an operation makes again where Luau wrote out a loop or
    /// copied a function twice: it is one object at all those places. One with a
    /// variable of its own there reads better written where it is.
    fn made_before(&self, op: OpId, child: ProtoId, captures: List) -> Option<FnId> {
        let (home, pc) = (self.ir.proto(), self.ir.op(op).pc);
        let mut places = self.program.creations(child).skip_while(|made| made.home < home);
        let first = places.next().filter(|first| (first.home, first.pc < pc) == (home, true))?;
        if self.ir.op(self.ir.by_pc[first.pc.index()]).code == LOP_NEWCLASS {
            // A method stays in its class.
            return None;
        }
        let at = self.tree.functions[1..].binary_search_by_key(&(self.function, first.pc.0), |made| (made.parent, made.pc)).ok()?;
        let taken = |list: List| &self.tree.bindings[list.range()];
        (self.plan.acts[op.index()] != Act::Store
            && self.work.holder[at + 1] == NO_LOCAL
            && taken(self.tree.functions[at + 1].captures) == taken(captures))
            .then_some(FnId(at as u32 + 1))
    }

    /// The function a closure made at `pc` of `home` is, and the variable that
    /// holds it, seen from here.
    fn made(&self, home: FnId, pc: Pc) -> Option<(FnId, Local)> {
        // A function is written when all before it are, and declares those it
        // makes in the order of its code.
        let at = self.tree.functions[1..].binary_search_by_key(&(home, pc.0), |made| (made.parent, made.pc)).ok()?;
        let holder = self.work.holder[at + 1];
        (holder != NO_LOCAL).then_some((FnId(at as u32 + 1), holder))
    }

    /// The same of a function that is a field of the table made at `pc`.
    fn member(&self, home: FnId, pc: Pc, helper: ProtoId) -> Option<(FnId, Local)> {
        let table = self.work.tables.iter().find(|table| (table.0, table.1) == (home, pc))?.2;
        let mut functions = self.tree.functions.iter();
        let function = functions.position(|made| made.parent == home && made.proto == helper.0)?;
        Some((FnId(function as u32), table))
    }

    /// The function a restored call names, and the variable that has it.
    pub(super) fn called(&mut self, op: OpId, call: &Restored) -> (FnId, Local) {
        let functions = &self.tree.functions;
        let callee = call.callee;
        let found = match callee {
            Callee::Made(pc) if call.member.is_some() => self.member(self.function, pc, call.helper),
            Callee::Made(pc) => self.made(self.function, pc),
            Callee::Outer { home, pc } => {
                let mut around = self.function;
                loop {
                    let before = functions[around.index()].pc;
                    around = functions[around.index()].parent;
                    let proto = functions[around.index()].proto;
                    if proto == home.0 {
                        break match call.member {
                            Some(_) => self.member(around, pc, call.helper),
                            None => self.made(around, pc),
                        };
                    }
                    // A copy of the code of `home` makes both functions too.
                    let copies = self.program.creations(call.helper);
                    let copies = copies.filter(|made| made.home.0 == proto && made.pc.0 < before);
                    if let Some(found) = copies.last().and_then(|made| self.made(around, made.pc)) {
                        break Some(found);
                    }
                    if around == FnId(0) {
                        break None;
                    }
                }
            }
        };
        let Some((function, holder)) = found else {
            self.fail(op, "a function without a name to call it by");
            return (FnId(0), Local(0));
        };
        if !matches!(callee, Callee::Made(_)) {
            self.tree.locals[holder.index()].captured = true;
        }
        (function, holder)
    }

    /// Notes the one function a variable ever holds.
    pub(super) fn holds(&mut self, local: Local, function: FnId) {
        let holds = &mut self.work.holds;
        holds.resize(holds.len().max(local.index() + 1), NO_FUNCTION);
        holds[local.index()] = function;
    }

    pub(super) fn held(&self, local: Local) -> FnId {
        self.work.holds.get(local.index()).copied().unwrap_or(NO_FUNCTION)
    }

    /// What every call through this expression runs.
    pub(super) fn called_by(&self, callee: Id) -> FnId {
        match self.tree.expr(callee) {
            Expr::Local(local) => self.held(local),
            _ => NO_FUNCTION,
        }
    }

    pub(super) fn known(&self, callee: Id) -> Option<ProtoId> {
        match self.called_by(callee) {
            NO_FUNCTION | hints::EMPTY_TABLE | CLASS | GIVES_ONE => None,
            function => Some(ProtoId(self.tree.functions[function.index()].proto)),
        }
    }
}
