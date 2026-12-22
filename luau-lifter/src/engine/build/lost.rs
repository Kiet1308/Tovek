//! Functions of the chunk that no code makes: Luau drops a branch that is
//! never taken, but it has compiled the functions in it by then. They stand
//! behind the main code. What they capture is a variable of code that is gone.
//!
//! Nor does any code make a function without a name that is called where it is
//! written and that Luau copied there. That code is printed already.

use super::*;
use crate::{deserializer::constant::Constant, engine::program::{self, is_name}, instruction::Instruction};

/// The locals of one block.
const BLOCK: usize = 100;
/// So many at a time leave room below the 200 that Luau takes.
const ROOM: usize = 190;

#[derive(Default)]
pub(super) struct Lost {
    /// By prototype: it is in the tree, or a copy of it is.
    made: Vec<bool>,
    /// How many functions of the tree are noted there.
    seen: usize,
    /// All prototypes from here on are noted there.
    next: usize,
    /// By line: one above the last function with code on it.
    owners: Vec<u32>,
    found: Vec<FnId>,
}

impl Lost {
    pub fn clear(&mut self, protos: usize) {
        self.made.clear();
        self.made.resize(protos, false);
        self.owners.clear();
        self.found.clear();
        (self.seen, self.next) = (0, protos);
    }

    /// The next function nothing makes. Luau writes a function behind those
    /// inside it, so they are looked for from the end.
    fn next(&mut self, program: &Program, tree: &Tree) -> Option<ProtoId> {
        for function in &tree.functions[self.seen..] {
            self.made[function.proto as usize] = true;
        }
        self.seen = tree.functions.len();
        loop {
            self.next = self.made[..self.next].iter().rposition(|made| !made)?;
            let id = ProtoId(self.next as u32);
            // One that is made in the code of a copy is printed with it.
            if program.creation(id).is_none() && (program.function(id).function_name != 0 || !self.is_copied(program, id)) {
                return Some(id);
            }
        }
    }

    /// Whether a function around it has its code: at least half of its lines,
    /// or all it names in one piece.
    fn is_copied(&mut self, program: &Program, id: ProtoId) -> bool {
        let last = program.function(id).instructions.len() - 1;
        if !program.lines_tell() {
            let names = names(program, id);
            let mut after = (id.0 + 1..program.protos.len() as u32).map(ProtoId);
            return names.is_empty() || after.any(|other| self::names(program, other).windows(names.len()).any(|part| part == names));
        }
        if self.owners.is_empty() {
            for other in (0..program.protos.len() as u32).map(ProtoId) {
                for &line in program.lines(other) {
                    let line = line as usize;
                    if line >= self.owners.len() {
                        self.owners.resize(line + 1, 0);
                    }
                    self.owners[line] = other.0 + 1;
                }
            }
        }
        let mut lines = program.lines(id)[..last.max(1)].to_vec();
        lines.sort_unstable();
        lines.dedup();
        let shared = lines.iter().filter(|&&line| self.owners[line as usize] > id.0 + 1).count();
        shared * 2 >= lines.len()
    }
}

/// The strings a function names, in the order of its code.
fn names(program: &Program, id: ProtoId) -> Vec<usize> {
    let function = program.function(id);
    let string = |at: usize| match function.constants.get(at) {
        Some(&Constant::String(name)) => Some(name),
        _ => None,
    };
    let named = |word: &Instruction| match *word {
        Instruction::BC { op_code: LOP_GETTABLEKS | LOP_SETTABLEKS | LOP_NAMECALL | LOP_GETGLOBAL | LOP_SETGLOBAL, aux, .. } => string(aux as usize),
        Instruction::AD { op_code: LOP_GETIMPORT, aux, .. } => string((aux >> 20 & 1023) as usize),
        Instruction::AD { op_code: LOP_LOADK, d, .. } => string(d as usize),
        _ => None,
    };
    let mut names = Vec::new();
    let mut words = function.instructions.iter();
    while let Some(word) = words.next() {
        names.extend(named(word));
        if program::opcode(*word).has_aux() {
            words.next();
        }
    }
    names
}

impl Workspace {
    /// Puts the next function into the tree that nothing makes, to be written
    /// with all it makes itself. False if there is none.
    pub fn lost(&mut self, program: &Program, tree: &mut Tree) -> bool {
        let Some(proto) = self.lost.next(program, tree) else { return false };
        let captures = tree.bindings.len();
        let names = &program.function(proto).debug_upvalue_name_indices;
        for (at, slot) in program.slots(proto).iter().enumerate() {
            let debug = names.get(at).copied().filter(|&name| program.string(name).is_some_and(is_name)).unwrap_or(0);
            tree.bindings.push(Local(tree.locals.len() as u32));
            tree.locals.push(Variable {
                debug: debug as u32,
                captured: true,
                assigned: slot.written,
                register: u8::MAX,
                ..Variable::default()
            });
            self.holds.push(NO_FUNCTION);
        }
        let captures = List { start: captures as u32, len: (tree.bindings.len() - captures) as u32 };
        let function = closure::declare(program, tree, self, proto, FnId(0), Pc(0), captures);
        self.lost.found.push(function);
        true
    }

    /// Writes the blocks with the functions that [`Self::lost`] found, above the
    /// last `return` of the script.
    pub(super) fn finish_lost(&mut self, tree: &mut Tree, strings: usize) {
        if self.lost.found.is_empty() {
            return;
        }
        let mut unnamed = 0;
        let mut blocks = vec![(Vec::new(), 0)];
        // The last function was found first.
        for id in std::mem::take(&mut self.lost.found).into_iter().rev() {
            let Function { captures, name, .. } = tree.functions[id.index()];
            let count = captures.len as usize + 1;
            if blocks[blocks.len() - 1].1 + count > BLOCK {
                blocks.push((Vec::new(), 0));
            }
            let (block, locals) = blocks.last_mut().expect("one is there");
            *locals += count;
            if !captures.is_empty() {
                block.push(Stmt::Declare { names: captures, values: List::EMPTY });
            }
            let mut debug = 0;
            if name == 0 {
                unnamed += 1;
                tree.texts.push(if unnamed == 1 { "unused".into() } else { format!("unused{unnamed}").into() });
                debug = (strings + tree.texts.len()) as u32;
            }
            tree.bindings.push(Local(tree.locals.len() as u32));
            tree.locals.push(Variable { debug, register: u8::MAX, ..Variable::default() });
            self.holds.push(id);
            tree.exprs.push(Expr::Function(id));
            if !tree.expr_lines.is_empty() {
                tree.expr_lines.push(Lines::default());
            }
            tree.args.push(Id(tree.exprs.len() as u32 - 1));
            let last = |all: usize| List { start: all as u32 - 1, len: 1 };
            block.push(Stmt::Declare { names: last(tree.bindings.len()), values: last(tree.args.len()) });
        }
        let main = tree.functions[0].body.range();
        let mut stmts = tree.stmts[main.clone()].to_vec();
        let mut lines = tree.stmt_lines[main].to_vec();
        let locals: u32 = stmts.iter().map(|stmt| if let Stmt::Declare { names, .. } = stmt { names.len } else { 0 }).sum();
        let most = blocks.iter().map(|block| block.1).max().expect("one is there");
        let returns = usize::from(matches!(stmts.last(), Some(Stmt::Return(_))));
        let at = if locals as usize + most <= ROOM { stmts.len() - returns } else { 0 };
        let count = blocks.len();
        for (index, (block, _)) in blocks.iter().enumerate() {
            let body = append(tree, block, &vec![Lines::default(); block.len()]);
            stmts.insert(at + index, Stmt::Do(body));
            lines.insert(at + index, Lines::default());
        }
        let body = append(tree, &stmts, &lines);
        tree.lost = body.start as usize + at..body.start as usize + at + count;
        tree.functions[0].body = body;
    }
}

fn append(tree: &mut Tree, stmts: &[Stmt], lines: &[Lines]) -> List {
    let start = tree.stmts.len() as u32;
    tree.stmts.extend_from_slice(stmts);
    tree.stmt_lines.extend_from_slice(lines);
    List { start, len: stmts.len() as u32 }
}
