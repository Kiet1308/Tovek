//! What a chunk says about its functions that no function tells alone: where
//! each is made, what its upvalues are, on which lines it stands, which
//! variables the compiler recorded and which globals are the libraries. One
//! walk over the code gathers it.

use super::{
    ssa::{self, Capture, Comparison, Pc, ProtoId, RangeId, Reg, Span},
    tree::Lines,
};
use crate::{
    deserializer::{
        chunk::Chunk,
        constant::Constant,
        function::{Function, LPF_NATIVE_FUNCTION, LPF_NATIVE_MODULE},
    },
    instruction::{Instruction, Word},
    op_code::{
        AUX,
        OpCode::{self, *},
    },
};
use std::sync::OnceLock;

/// A set of operations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::engine) struct Ops(pub u128);

impl Ops {
    pub const fn of(codes: &[OpCode]) -> Self {
        let (mut bits, mut at) = (0, 0);
        while at < codes.len() {
            bits |= 1 << codes[at] as u8;
            at += 1;
        }
        Self(bits)
    }

    pub fn has(self, code: OpCode) -> bool {
        self.0 >> code as u8 & 1 != 0
    }

    pub fn any(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    fn insert(&mut self, code: OpCode) {
        self.0 |= 1 << code as u8;
    }
}

/// One function of the chunk. [`Program::function`] has the rest.
#[derive(Clone, Copy, Debug)]
pub(in crate::engine) struct Proto {
    pub ops: Ops,
    /// Every `return` gives one value.
    pub returns_one: bool,
    /// It loads a library table as a whole, so a member may be read off it.
    pub loads_library: bool,
    /// Some of its code stands on a line where a function before it has code:
    /// only then it can hold a copy of one Luau inlined.
    pub shares_lines: bool,
    /// The lines from its header to its last one, if its code has any.
    pub reach: Lines,
    /// The last of them is known to be that of its `end`: one that falls off
    /// its end returns there.
    pub ends: bool,
    /// Types are recorded for its variables.
    pub typed: bool,
    /// The first place that makes it, in the function it was written in.
    creation: u32,
    /// Runs of the side arrays of [`Program`].
    lines: Span,
    ranges: Span,
    slots: Span,
    jumps: Span,
}

/// An operation that moves control: every one that jumps, and every RETURN.
/// One stands behind the last word of each block that does not run into the
/// next. A comparison with the two booleans it loads is none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Jump {
    /// Its first word; the longer jump it may have been given stands before it.
    pub pc: u32,
    /// The word it jumps to, over the longer jump; [`NOWHERE`] of a RETURN.
    pub target: u32,
}

/// The target of what does not jump.
pub(in crate::engine) const NOWHERE: u32 = u32::MAX;

/// A place that makes a closure of `child`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Creation {
    pub home: ProtoId,
    pub child: ProtoId,
    /// The NEWCLOSURE or DUPCLOSURE.
    pub pc: Pc,
    /// The next place that makes the same function.
    next: u32,
}

/// A variable the compiler recorded: it lives in `reg` from the first word
/// behind its initializer to the last word of its scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Range {
    pub reg: Reg,
    pub start: Pc,
    pub end: Pc,
    /// For [`Program::string`]; 0 if none was recorded or it cannot be written.
    pub name: u32,
    /// Two variables that are never written may share a register (`local b = a`).
    /// The code cannot tell them apart: all values are the owner's, which is
    /// the range itself for all others.
    pub owner: RangeId,
    /// Native code records no names, and the range starts above the initializer.
    pub native: bool,
}

/// An upvalue of a function.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::engine) struct Slot {
    /// Nothing writes the variable once a closure has it.
    pub readonly: bool,
    /// The function, or one inside it, writes it.
    pub written: bool,
    /// The variable it is, seen from the place that makes the function where it
    /// was written; none for the main function.
    pub root: Option<Root>,
}

/// A variable by the word that captures it first, going outwards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Root {
    pub home: ProtoId,
    /// The CAPTURE.
    pub pc: Pc,
    pub reg: Reg,
    /// REF: the variable itself. Else a copy of a value that never changes.
    pub shared: bool,
}

/// What the strings of the chunk name, whatever for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::engine) struct Texts {
    /// `getfenv` or `setfenv`: any global may be anything.
    pub environment: bool,
    pub debug: bool,
    pub info: bool,
    pub traceback: bool,
    /// Something `debug.info` could be asked for names with.
    pub name_query: bool,
}

/// What a CAPTURE word gives to a closure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) enum Captured {
    Value(Reg),
    Shared(Reg),
    Parent(u8),
}

pub(in crate::engine) struct Program<'a> {
    pub chunk: &'a Chunk<'a>,
    /// What the opcodes are multiplied with: 203 in bytecode of Roblox.
    pub key: u8,
    pub protos: Vec<Proto>,
    /// By the function that makes the closure, then by word.
    pub creations: Vec<Creation>,
    pub texts: Texts,
    /// The compiler recorded all variables: a value outside every range is a
    /// temporary, also in a function that has none.
    pub exact: bool,
    /// How many lines hold code.
    pub distinct_lines: u32,
    /// The words of the longest function.
    pub longest: usize,
    /// The compiler sent jumps to jumps straight to their end (O1 and O2).
    pub threads: bool,
    /// Some operation is there that only O1 and O2 write.
    pub optimized: bool,
    /// A library path the chunk does not write keeps what it has at load.
    libraries: bool,
    lines: Vec<u32>,
    ranges: Vec<Range>,
    slots: Vec<Slot>,
    jumps: Vec<Jump>,
    /// By string: what a global of this name is.
    globals: Vec<u8>,
    /// By slot: see [`Self::holds`].
    held: OnceLock<Vec<Option<ProtoId>>>,
}

/// Without optimizations a constant has a register, and a global no path.
const OPTIMIZED: Ops = Ops::of(&[
    LOP_GETIMPORT, LOP_GETTABLEN, LOP_SETTABLEN, LOP_ADDK, LOP_SUBK, LOP_MULK, LOP_DIVK, LOP_MODK, LOP_POWK, LOP_IDIVK,
    LOP_SUBRK, LOP_DIVRK, LOP_ANDK, LOP_ORK, LOP_JUMPXEQKNIL, LOP_JUMPXEQKB, LOP_JUMPXEQKN, LOP_JUMPXEQKS, LOP_FASTCALL,
    LOP_FASTCALL1, LOP_FASTCALL2, LOP_FASTCALL2K, LOP_FASTCALL3, LOP_FORGPREP_NEXT, LOP_FORGPREP_INEXT, LOP_DUPCLOSURE,
]);

/// Bits of [`Program::globals`].
const SEEN: u8 = 1;
const BUILTIN: u8 = 2;
const LIBRARY: u8 = 4;
const WRITTEN: u8 = 8;

/// No script is so long. Forged tables would make the arrays by line large.
const LAST_LINE: u32 = 4 * 1024 * 1024;

const NONE: u32 = u32::MAX;

pub(in crate::engine) fn opcode(instruction: Instruction) -> OpCode {
    match instruction {
        Instruction::BC { op_code, .. } | Instruction::AD { op_code, .. } | Instruction::E { op_code, .. } => op_code,
    }
}

impl<'a> Program<'a> {
    /// `replaceable`: any library function may be another one.
    pub fn new(chunk: &'a Chunk<'a>, key: u8, replaceable: bool) -> Self {
        let functions = &chunk.functions;
        let mut this = Self {
            chunk,
            key,
            protos: Vec::with_capacity(functions.len()),
            creations: Vec::with_capacity(functions.len()),
            texts: texts(&chunk.string_table),
            exact: false,
            distinct_lines: 0,
            longest: functions.iter().map(|f| f.instructions.len()).max().unwrap_or(0),
            threads: true,
            optimized: false,
            libraries: !replaceable,
            lines: Vec::with_capacity(functions.iter().map(|f| f.instructions.len()).sum()),
            ranges: Vec::new(),
            jumps: Vec::with_capacity(functions.len() * 4),
            slots: Vec::with_capacity(functions.iter().map(|f| usize::from(f.num_upvalues)).sum()),
            globals: vec![0; chunk.string_table.len()],
            held: OnceLock::new(),
        };
        // By line: the first function with code there, counted from 1.
        let mut owners = Vec::with_capacity(1024);
        let mut targets = Vec::new();
        for (id, function) in functions.iter().enumerate() {
            let slots = this.slots.len();
            this.slots.resize(slots + usize::from(function.num_upvalues), Slot::default());
            let (lines, shares_lines, mut reach) = this.decode_lines(id, function, &mut owners);
            reach.include(Lines::at(if lines.is_empty() { 0 } else { function.line_defined as u32 }));
            let falls = matches!(function.instructions.last(), Some(Instruction::BC { op_code: LOP_RETURN, b: 1, .. }));
            let mut proto = Proto {
                ops: Ops::default(),
                returns_one: true,
                loads_library: false,
                shares_lines,
                reach,
                ends: falls && this.lines[lines.range()].last() == Some(&reach.last),
                typed: function.type_info.as_ref().is_some_and(|types| !types.local_types.is_empty()),
                creation: NONE,
                lines,
                ranges: Span::default(),
                slots: Span::between(slots, this.slots.len()),
                jumps: Span::default(),
            };
            let jumps = this.jumps.len();
            this.walk(ProtoId(id as u32), function, &mut proto, &mut targets);
            proto.jumps = Span::between(jumps, this.jumps.len());
            this.protos.push(proto);
        }
        this.optimized = this.protos.iter().any(|proto| proto.ops.any(OPTIMIZED));
        this.libraries &= !this.texts.environment;
        this.connect();
        this.record();
        this
    }

    pub fn proto(&self, id: ProtoId) -> &Proto {
        &self.protos[id.index()]
    }

    pub fn function(&self, id: ProtoId) -> &'a Function {
        &self.chunk.functions[id.index()]
    }

    pub fn main(&self) -> ProtoId {
        ProtoId(self.chunk.main as u32)
    }

    /// The line of each word, 0 if unknown; empty if the function has none.
    pub fn lines(&self, id: ProtoId) -> &[u32] {
        &self.lines[self.proto(id).lines.range()]
    }

    /// Whether lines tell functions apart. In a script on one line they do not.
    pub fn lines_tell(&self) -> bool {
        self.distinct_lines > 1 && self.distinct_lines as usize * 2 >= self.protos.len()
    }

    pub fn ranges(&self, id: ProtoId) -> &[Range] {
        &self.ranges[self.proto(id).ranges.range()]
    }

    pub fn slots(&self, id: ProtoId) -> &[Slot] {
        &self.slots[self.proto(id).slots.range()]
    }

    /// In the order of the words.
    pub fn jumps(&self, id: ProtoId) -> &[Jump] {
        &self.jumps[self.proto(id).jumps.range()]
    }

    /// A string by its number in a constant or a name, which count from 1.
    pub fn string(&self, index: usize) -> Option<&'a [u8]> {
        self.chunk.string_table.get(index.checked_sub(1)?).copied()
    }

    /// What the source calls a function.
    #[cfg(test)]
    pub fn name(&self, id: ProtoId) -> Option<&'a [u8]> {
        self.string(self.function(id).function_name)
    }

    /// Where a function is made in the code it was written in. Copies of the
    /// code around it make it elsewhere too.
    pub fn creation(&self, id: ProtoId) -> Option<&Creation> {
        self.creations.get(self.proto(id).creation as usize)
    }

    /// All places that make a function, in order.
    pub fn creations(&self, id: ProtoId) -> impl Iterator<Item = &Creation> {
        std::iter::successors(self.creation(id), |last| self.creations.get(last.next as usize))
    }

    /// Whether the code it was written in makes it at one place. A loop Luau
    /// wrote out makes it at several, and none of them has the name.
    pub fn made_once(&self, id: ProtoId) -> bool {
        let mut places = self.creations(id);
        places.next().is_some_and(|first| places.next().is_none_or(|second| second.home != first.home))
    }

    /// What a closure is given, by upvalue.
    pub fn captured(&self, creation: &Creation) -> impl Iterator<Item = Captured> {
        let count = usize::from(self.function(creation.child).num_upvalues);
        let first = creation.pc.index() + 1;
        self.function(creation.home).instructions[first..first + count].iter().map(|word| match *word {
            Instruction::BC { a: 0, b, .. } => Captured::Value(Reg(b)),
            Instruction::BC { a: 1, b, .. } => Captured::Shared(Reg(b)),
            Instruction::BC { b, .. } => Captured::Parent(b),
            _ => unreachable!("the input was checked"),
        })
    }

    /// The one function an upvalue is wherever its function is made. Few ask, so
    /// all are found when the first one does.
    pub fn holds(&self, id: ProtoId, slot: u8) -> Option<ProtoId> {
        self.held.get_or_init(|| self.find_held())[self.proto(id).slots.start as usize + usize::from(slot)]
    }

    fn find_held(&self) -> Vec<Option<ProtoId>> {
        let mut held = vec![None; self.slots.len()];
        let mut made = vec![false; self.protos.len()];
        let mut work = ssa::Workspace::default();
        // Outer functions first: their upvalues are known then.
        for home in (0..self.protos.len() as u32).rev().map(ProtoId) {
            if !self.proto(home).ops.has(LOP_CAPTURE) {
                continue;
            }
            // What cannot be built is not printed either.
            let Ok(ir) = ssa::build(self, home, &[], &mut work) else { continue };
            for site in &ir.closures {
                let first = !std::mem::replace(&mut made[site.child.index()], true);
                let slots = self.proto(site.child).slots.range();
                for (slot, capture) in slots.zip(&ir.captures[site.captures.range()]) {
                    let function = match *capture {
                        Capture::Value(value) => ir.function(value),
                        Capture::Shared(_) => None,
                        Capture::Parent(outer) => held[self.proto(home).slots.start as usize + usize::from(outer)],
                    };
                    held[slot] = function.filter(|_| first || held[slot] == function);
                }
            }
            work.recycle(ir);
        }
        held
    }

    /// Whether an import (the word behind GETIMPORT) or a global is a standard
    /// one nobody can change: reading it gives the same value at any time.
    pub fn fixed_import(&self, function: &Function, path: u32) -> bool {
        let name = |at: u32| global(function, path >> at & 1023);
        match path >> 30 {
            1 => name(20).is_some_and(|root| self.fixed_global(root)),
            2 => name(20).is_some_and(|root| self.fixed_library(root)),
            _ => false,
        }
    }

    /// By the number of its name, which counts from 1.
    pub fn fixed_global(&self, name: usize) -> bool {
        self.libraries && self.globals.get(name.wrapping_sub(1)).is_some_and(|known| known & (BUILTIN | WRITTEN) == BUILTIN)
    }

    /// Whether every member of the global is fixed.
    pub fn fixed_library(&self, name: usize) -> bool {
        self.libraries && self.globals.get(name.wrapping_sub(1)).is_some_and(|known| known & (LIBRARY | WRITTEN) == LIBRARY)
    }

    /// Whether a global is the library of that name, also where nothing names
    /// it yet.
    pub fn is_library(&self, name: &[u8]) -> bool {
        self.libraries
            && self.chunk.string_table.iter().zip(&self.globals).all(|(&global, bits)| bits & WRITTEN == 0 || global != name)
    }

    /// Library functions keep the signatures they have at load.
    pub fn standard(&self) -> bool {
        self.libraries
    }

    /// Decode the lines of a function, and see which ones others have. From
    /// where to where they go as well.
    fn decode_lines(&mut self, id: usize, function: &Function, owners: &mut Vec<u32>) -> (Span, bool, Lines) {
        let start = self.lines.len();
        let mut shares = false;
        let mut all = Lines::default();
        let (Some(gap), Some(deltas), Some(absolute)) =
            (function.line_gap_log2, &function.line_info_delta, &function.abs_line_info_delta)
        else {
            return (Span::between(start, start), false, all);
        };
        let (mut base, mut offset, mut line) = (0i32, 0u8, 0);
        let mut enter = |line: u32| {
            if line == 0 {
                return;
            }
            all.include(Lines::at(line));
            let at = line as usize;
            if at >= owners.len() {
                owners.resize(at + 1, 0);
            }
            if owners[at] == 0 {
                owners[at] = id as u32 + 1;
                self.distinct_lines += 1;
            } else {
                shares |= owners[at] != id as u32 + 1;
            }
        };
        for (words, &step) in deltas.chunks(1 << gap).zip(absolute) {
            base = base.wrapping_add(step as i32);
            for (at, &delta) in words.iter().enumerate() {
                if delta != 0 || at == 0 {
                    offset = offset.wrapping_add(delta);
                    line = base.wrapping_add(i32::from(offset)).max(0) as u32;
                    if line > LAST_LINE {
                        line = 0;
                    }
                    enter(line);
                }
                self.lines.push(line);
            }
        }
        (Span::between(start, self.lines.len()), shares, all)
    }

    /// The one walk over the code of a function. `targets`: storage for a bit
    /// by word, that something above jumps there.
    fn walk(&mut self, id: ProtoId, function: &Function, proto: &mut Proto, targets: &mut Vec<u64>) {
        let code = &function.instructions;
        let slots = proto.slots.start as usize;
        targets.clear();
        targets.resize(code.len() / 64 + 1, 0);
        let mut unthreaded = false;
        // Where the longer jump before this word goes.
        let mut far = None;
        let mut next = 0;
        while next < code.len() {
            let pc = next;
            let word = Word::from(code[pc]);
            let Word { code: op, b, c, d, aux, .. } = word;
            proto.ops.insert(op);
            let (watched, words) = LOOKED_AT[op as usize];
            next += usize::from(words);
            if !watched {
                continue;
            }
            let jumped = |offset: i32| (pc as u32 + 1).wrapping_add_signed(offset);
            let target = match op {
                LOP_GETGLOBAL | LOP_SETGLOBAL => {
                    if let Some(name) = global(function, aux) {
                        let known = self.classify(name, if op == LOP_SETGLOBAL { WRITTEN } else { 0 });
                        proto.loads_library |= op == LOP_GETGLOBAL && known & LIBRARY != 0;
                    }
                    continue;
                }
                LOP_GETIMPORT => {
                    if let Some(name) = global(function, aux >> 20 & 1023) {
                        proto.loads_library |= self.classify(name, 0) & LIBRARY != 0 && aux >> 30 == 1;
                    }
                    continue;
                }
                LOP_SETUPVAL => {
                    self.slots[slots + usize::from(b)].written = true;
                    continue;
                }
                LOP_NEWCLOSURE | LOP_DUPCLOSURE => {
                    let child = if op == LOP_NEWCLOSURE {
                        function.functions.get(d as usize).copied()
                    } else {
                        match function.constants.get(d as usize) {
                            Some(&Constant::Closure(child)) => Some(child),
                            _ => None,
                        }
                    };
                    let child = ProtoId(child.expect("the input was checked") as u32);
                    self.creations.push(Creation { home: id, child, pc: Pc(pc as u32), next: NONE });
                    continue;
                }
                LOP_RETURN => {
                    proto.returns_one &= b == 2;
                    NOWHERE
                }
                LOP_LOADB if c == 0 => continue,
                LOP_LOADB => jumped(i32::from(c)),
                LOP_JUMP => {
                    unthreaded |= match code.get(jumped(d) as usize) {
                        Some(&Instruction::AD { op_code: LOP_JUMP, d, .. }) => d >= 0,
                        Some(Instruction::BC { op_code: LOP_RETURN, .. }) => true,
                        _ => false,
                    };
                    jumped(d)
                }
                // JUMP +1; JUMPX far; OP -2: a jump too far for 16 bits.
                LOP_JUMPX if is_trampoline(code, pc) => {
                    self.jumps.pop();
                    far = Some(jumped(d));
                    continue;
                }
                _ if comparison(word, code, next).is_some()
                    && !(next..next + 2).any(|at| targets[at / 64] >> (at % 64) & 1 != 0) =>
                {
                    proto.ops.insert(LOP_LOADB);
                    next += 2;
                    continue;
                }
                _ => jumped(d),
            };
            let target = if target == NOWHERE { target } else { far.take().unwrap_or(target) };
            if let Some(targets) = targets.get_mut(target as usize / 64) {
                *targets |= 1 << (target % 64);
            }
            self.jumps.push(Jump { pc: pc as u32, target });
        }
        proto.returns_one &= proto.ops.has(LOP_RETURN);
        // A function with a jump too far for 16 bits is left as it is.
        self.threads &= !unthreaded || proto.ops.has(LOP_JUMPX);
    }

    /// Know the global called so, and whether something stores to it.
    fn classify(&mut self, name: usize, written: u8) -> u8 {
        let known = &mut self.globals[name - 1];
        if *known & SEEN == 0 {
            let name = self.chunk.string_table[name - 1];
            *known = SEEN;
            if is_builtin(name) {
                *known |= BUILTIN;
            } else if is_library(name) {
                *known |= BUILTIN | LIBRARY;
            } else if !is_name(name) {
                // Reached through `getfenv` only.
                self.libraries = false;
            }
        }
        *known |= written;
        *known
    }

    /// Where each function is made, and what that says about its upvalues.
    fn connect(&mut self) {
        let mut ordered = true;
        for at in (0..self.creations.len()).rev() {
            let creation = &mut self.creations[at];
            let first = &mut self.protos[creation.child.index()].creation;
            creation.next = std::mem::replace(first, at as u32);
            ordered &= creation.child < creation.home;
        }
        if self.slots.is_empty() {
            return;
        }
        if !ordered {
            // Luau writes a function behind those inside it.
            self.slots.fill(Slot { readonly: false, written: true, root: None });
            return;
        }
        let slot = |of: ProtoId, at: usize| self.protos[of.index()].slots.start as usize + at;
        let mut slots = std::mem::take(&mut self.slots);
        // Inner functions come first: what they write is known.
        for creation in &self.creations {
            for (at, captured) in self.captured(creation).enumerate() {
                if let Captured::Parent(outer) = captured
                    && slots[slot(creation.child, at)].written
                {
                    slots[slot(creation.home, usize::from(outer))].written = true;
                }
            }
        }
        // And outer ones come last: their own upvalues are known, going back.
        let mut made = vec![false; self.protos.len()];
        for creation in self.creations.iter().rev() {
            let first = !std::mem::replace(&mut made[creation.child.index()], true);
            for (at, captured) in self.captured(creation).enumerate() {
                let root = |reg, shared| {
                    Some(Root { home: creation.home, pc: Pc(creation.pc.0 + 1 + at as u32), reg, shared })
                };
                let (constant, root) = match captured {
                    Captured::Value(reg) => (true, root(reg, false)),
                    Captured::Shared(reg) => (false, root(reg, true)),
                    Captured::Parent(outer) => {
                        let outer = slots[slot(creation.home, usize::from(outer))];
                        (outer.readonly, outer.root)
                    }
                };
                let slot = &mut slots[slot(creation.child, at)];
                slot.readonly = constant && (first || slot.readonly) && !slot.written;
                slot.root = root;
            }
        }
        self.slots = slots;
    }

    /// The variables the compiler recorded: by name for a debugger, or by
    /// register for the native code generator.
    fn record(&mut self) {
        let functions = &self.chunk.functions;
        let native = functions.iter().any(|f| f.flags & (LPF_NATIVE_MODULE | LPF_NATIVE_FUNCTION) != 0);
        self.exact = native || functions.iter().any(|f| f.has_debug_info);
        if !self.exact {
            return;
        }
        let mut found = Vec::new();
        for (id, function) in functions.iter().enumerate() {
            found.clear();
            let words = function.instructions.len();
            let mut add = |reg: u8, start: usize, end: usize, name: u32, native: bool| {
                if start < end && end <= words && reg < function.max_stack_size {
                    let (start, end) = (Pc(start as u32), Pc(end as u32));
                    found.push((found.len(), Range { reg: Reg(reg), start, end, name, owner: RangeId::NONE, native }));
                }
            };
            for local in &function.debug_locals {
                let named = self.string(local.name_index).is_some_and(is_name);
                add(local.register, local.start_pc, local.end_pc, if named { local.name_index as u32 } else { 0 }, false);
            }
            if let Some(types) = &function.type_info
                && native
                && function.debug_locals.is_empty()
            {
                for local in &types.local_types {
                    // The type of a temporary is told for one operation.
                    let first = function.instructions.get(local.start_pc);
                    let first = first.map_or(1, |&word| 1 + usize::from(opcode(word).has_aux()));
                    if local.end_pc > local.start_pc + first {
                        add(local.register, local.start_pc, local.end_pc, 0, true);
                    }
                }
            }
            // Those that start first own the register, the longer ones before
            // the shorter. A scope lists its variables in order, but the scope
            // around it comes later: of a loop's variable and one made from it
            // at the head of the body, the last one listed is the loop's.
            const HEADERS: Ops = Ops::of(&[LOP_FORNPREP, LOP_FORGPREP, LOP_FORGPREP_NEXT, LOP_FORGPREP_INEXT]);
            let looped = |range: &Range| {
                range.start.0 != 0
                    && matches!(function.instructions[range.start.index() - 1],
                        Instruction::AD { op_code, a, .. } if HEADERS.has(op_code) && range.reg.0 >= a)
            };
            found.sort_by_key(|(at, range)| {
                (range.start, std::cmp::Reverse(range.end), if looped(range) { usize::MAX - at } else { *at })
            });
            let start = self.ranges.len();
            let mut owners = [RangeId::NONE; 256];
            for (at, &(_, range)) in found.iter().enumerate() {
                let owner = &mut owners[usize::from(range.reg.0)];
                if !owner.known() || self.ranges[start + owner.index()].end <= range.start {
                    *owner = RangeId(at as u32);
                }
                self.ranges.push(Range { owner: *owner, ..range });
            }
            self.protos[id].ranges = Span::between(start, self.ranges.len());
        }
    }
}

/// Whether [`Program::walk`] has anything to learn from an operation, and how
/// many words it takes.
const LOOKED_AT: [(bool, u8); 256] = {
    let some = Ops(JUMPS.0 | Ops::of(&[
        LOP_GETGLOBAL, LOP_SETGLOBAL, LOP_GETIMPORT, LOP_SETUPVAL, LOP_RETURN, LOP_LOADB, LOP_JUMPX, LOP_NEWCLOSURE,
        LOP_DUPCLOSURE,
    ]).0);
    let mut all = [(false, 1); 256];
    let mut at = 0;
    while at < 128 {
        all[at] = (some.0 >> at & 1 != 0, 1 + (AUX >> at & 1) as u8);
        at += 1;
    }
    all
};

/// What the compiler can put a longer jump in front of.
const JUMPS: Ops = Ops::of(&[
    LOP_JUMP, LOP_JUMPBACK, LOP_JUMPIF, LOP_JUMPIFNOT, LOP_JUMPIFEQ, LOP_JUMPIFLE, LOP_JUMPIFLT, LOP_JUMPIFNOTEQ,
    LOP_JUMPIFNOTLE, LOP_JUMPIFNOTLT, LOP_JUMPXEQKNIL, LOP_JUMPXEQKB, LOP_JUMPXEQKN, LOP_JUMPXEQKS, LOP_FORNPREP,
    LOP_FORNLOOP, LOP_FORGPREP, LOP_FORGPREP_NEXT, LOP_FORGPREP_INEXT, LOP_FORGLOOP,
]);

/// Whether a word is a JUMPX that is the longer jump of the operation behind it.
pub(in crate::engine) fn is_trampoline(code: &[Instruction], pc: usize) -> bool {
    pc > 0
        && matches!(code[pc], Instruction::E { op_code: LOP_JUMPX, .. })
        && matches!(code[pc - 1], Instruction::AD { op_code: LOP_JUMP, d: 1, .. })
        && matches!(code.get(pc + 1), Some(&Instruction::AD { op_code, d: -2, .. }) if JUMPS.has(op_code))
}

/// `JUMPIFcmp +2; LOADB r x +1; LOADB r y`: the comparison as a value. `next`:
/// the word behind it.
pub(in crate::engine) fn comparison(word: Word, code: &[Instruction], next: usize) -> Option<Comparison> {
    if word.d != 2 {
        return None;
    }
    let jumps_on_true = match word.code {
        LOP_JUMPIFEQ | LOP_JUMPIFLT | LOP_JUMPIFLE => true,
        LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLT | LOP_JUMPIFNOTLE => false,
        LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS => word.aux >> 31 == 0,
        _ => return None,
    };
    let [
        Instruction::BC { op_code: LOP_LOADB, a: result, b, c: 1, .. },
        Instruction::BC { op_code: LOP_LOADB, a: other, b: jumped, c: 0, .. },
        ..,
    ] = *code.get(next..)?
    else {
        return None;
    };
    (result == other && matches!((b, jumped), (0, 1) | (1, 0))).then_some(Comparison { result: Reg(result), negate: (b == 1) == jumps_on_true })
}

/// The number of the string a constant is.
fn global(function: &Function, constant: u32) -> Option<usize> {
    match function.constants.get(constant as usize) {
        Some(&Constant::String(name)) if name != 0 => Some(name),
        _ => None,
    }
}

fn texts(strings: &[&[u8]]) -> Texts {
    let mut texts = Texts::default();
    for &text in strings {
        match text {
            b"getfenv" | b"setfenv" => texts.environment = true,
            b"debug" => texts.debug = true,
            b"info" => texts.info = true,
            b"traceback" => texts.traceback = true,
            _ => {
                texts.name_query |=
                    text.len() <= 5 && text.contains(&b'n') && text.iter().all(|letter| b"slnaf".contains(letter));
            }
        }
    }
    texts
}

/// Whether source can call something so.
pub(crate) fn is_name(name: &[u8]) -> bool {
    let [first, ..] = name else { return false };
    !first.is_ascii_digit()
        && name.iter().all(|&byte| IN_NAMES[usize::from(byte)])
        && !(name.len() <= 8 && first.is_ascii_lowercase() && is_keyword(name))
}

/// By byte: whether names have it.
const IN_NAMES: [bool; 256] = {
    let mut all = [false; 256];
    let mut byte = 0;
    while byte < 256 {
        all[byte] = (byte as u8).is_ascii_alphanumeric() || byte as u8 == b'_';
        byte += 1;
    }
    all
};

fn is_keyword(name: &[u8]) -> bool {
    matches!(
        name,
        b"and"
            | b"break"
            | b"do"
            | b"else"
            | b"elseif"
            | b"end"
            | b"false"
            | b"for"
            | b"function"
            | b"if"
            | b"in"
            | b"local"
            | b"nil"
            | b"not"
            | b"or"
            | b"repeat"
            | b"return"
            | b"then"
            | b"true"
            | b"until"
            | b"while"
    )
}

/// The globals every environment has from the start, without the libraries.
#[rustfmt::skip]
fn is_builtin(name: &[u8]) -> bool {
    matches!(name, b"assert" | b"error" | b"getmetatable" | b"setmetatable" | b"ipairs" | b"pairs" | b"next" | b"pcall"
        | b"xpcall" | b"print" | b"rawequal" | b"rawget" | b"rawset" | b"rawlen" | b"select" | b"tonumber" | b"tostring"
        | b"type" | b"typeof" | b"unpack" | b"require" | b"newproxy" | b"gcinfo" | b"game" | b"workspace" | b"Workspace"
        | b"script" | b"plugin" | b"shared" | b"_G" | b"tick" | b"time" | b"wait" | b"spawn" | b"delay" | b"warn"
        | b"elapsedTime" | b"settings" | b"UserSettings")
}

/// Those whose members nobody writes.
#[rustfmt::skip]
fn is_library(name: &[u8]) -> bool {
    matches!(name, b"math" | b"string" | b"table" | b"bit32" | b"utf8" | b"os" | b"coroutine" | b"buffer" | b"vector"
        | b"integer" | b"debug" | b"task" | b"Instance" | b"Vector3" | b"Vector2" | b"Vector3int16" | b"Vector2int16"
        | b"CFrame" | b"Color3" | b"ColorSequence" | b"ColorSequenceKeypoint" | b"NumberSequence"
        | b"NumberSequenceKeypoint" | b"NumberRange" | b"UDim" | b"UDim2" | b"Rect" | b"Ray" | b"Region3"
        | b"Region3int16" | b"BrickColor" | b"TweenInfo" | b"Random" | b"DateTime" | b"PhysicalProperties" | b"Font"
        | b"Faces" | b"Axes" | b"PathWaypoint" | b"RaycastParams" | b"OverlapParams" | b"SharedTable" | b"Content")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::input::Input;

    fn with(bytes: &[u8], look: impl FnOnce(&Program<'_>, &dyn Fn(&str) -> ProtoId)) {
        let Ok(Input::Program(program)) = Input::read(bytes, 1, Default::default()) else { panic!("no program") };
        let chunk = program.into_chunk();
        let program = Program::new(&chunk, 1, false);
        look(&program, &|name| {
            let named = |id: &u32| program.name(ProtoId(*id)) == Some(name.as_bytes());
            ProtoId((0..program.protos.len() as u32).find(named).expect("a function of this name"))
        });
    }

    const SHAPES: &[u8] = include_bytes!("../../tests/fixtures/ssa_shapes.luaubc");

    #[test]
    fn upvalues_are_followed_to_the_variables_they_are() {
        with(SHAPES, |program, id| {
            let (step, library, reset) = (id("step"), id("library"), id("reset"));
            let main = program.main();
            // `count` is written, by both functions that have it.
            for writer in [step, reset] {
                let slot = program.slots(writer)[0];
                assert!(slot.written && !slot.readonly && slot.root.unwrap().shared);
                assert_eq!(program.holds(writer, 0), None);
            }
            assert_eq!(program.slots(step)[0].root.unwrap().reg, program.slots(reset)[0].root.unwrap().reg);
            // `lib`, then `step`.
            let slots = program.slots(library);
            assert!(slots.iter().all(|slot| slot.readonly && !slot.written && slot.root.unwrap().home == main));
            assert_eq!((program.holds(library, 0), program.holds(library, 1)), (None, Some(step)));
            assert_eq!(program.creation(library).map(|made| made.home), Some(main));
            assert!(program.made_once(library) && program.creation(main).is_none());
            // Through a function that only hands it on.
            assert!(program.slots(id("resetter"))[0].written);
            assert!(program.proto(id("operands")).returns_one && !program.proto(id("written")).returns_one);
        });
    }

    /// Luau never writes a copied value. If a chunk does, nothing is known.
    #[test]
    fn a_copy_that_is_written_is_not_constant() {
        let Ok(Input::Program(read)) = Input::read(SHAPES, 1, Default::default()) else { panic!("no program") };
        let mut chunk = read.into_chunk();
        let named = |function: &Function| chunk.string_table[function.function_name - 1] == b"spin";
        let spin = chunk.functions.iter().position(|function| function.function_name != 0 && named(function)).unwrap();
        assert!(Program::new(&chunk, 1, false).slots(ProtoId(spin as u32))[0].readonly);
        for word in &mut chunk.functions[spin].instructions {
            if let Instruction::BC { op_code: code @ LOP_GETUPVAL, .. } = word {
                *code = LOP_SETUPVAL;
            }
        }
        assert!(!Program::new(&chunk, 1, false).slots(ProtoId(spin as u32))[0].readonly);
    }

    #[test]
    fn a_library_is_fixed_until_the_chunk_writes_it() {
        with(SHAPES, |program, _| {
            let main = program.function(program.main());
            let imports: Vec<_> = main.instructions.iter().filter_map(|word| match *word {
                Instruction::AD { op_code: LOP_GETIMPORT, aux, .. } => Some(program.fixed_import(main, aux)),
                _ => None,
            }).collect();
            // `math` and `shared`.
            assert_eq!(imports, [true, true]);
        });
        let Ok(Input::Program(read)) = Input::read(SHAPES, 1, Default::default()) else { panic!("no program") };
        let mut chunk = read.into_chunk();
        assert!(!Program::new(&chunk, 1, true).standard());
        let math = chunk.string_table.iter().position(|text| *text == b"math").unwrap() + 1;
        assert!(Program::new(&chunk, 1, false).fixed_library(math));
        // One store makes this one anybody's, and no other.
        let main = &mut chunk.functions[chunk.main];
        main.constants.push(Constant::String(math));
        let store = Instruction::BC { op_code: LOP_SETGLOBAL, a: 0, b: 0, c: 0, aux: main.constants.len() as u32 - 1 };
        main.instructions.extend([store, Instruction::BC { op_code: LOP_NOP, a: 0, b: 0, c: 0, aux: 0 }]);
        let program = Program::new(&chunk, 1, false);
        assert!(!program.fixed_library(math) && program.standard());
        chunk.string_table.push(b"getfenv");
        assert!(!Program::new(&chunk, 1, false).standard());
    }

    #[test]
    fn lines_tell_which_functions_may_hold_a_copy() {
        with(SHAPES, |program, id| {
            assert_eq!(program.lines(id("step"))[0], 5);
            assert!(program.lines_tell() && !program.proto(id("numbers")).shares_lines);
        });
        // No script is so long: arrays by line would take gigabytes.
        let Ok(Input::Program(read)) = Input::read(SHAPES, 1, Default::default()) else { panic!("no program") };
        let mut chunk = read.into_chunk();
        chunk.functions[0].abs_line_info_delta.as_mut().unwrap()[0] = 1 << 30;
        assert!(Program::new(&chunk, 1, false).lines(ProtoId(0)).iter().all(|&line| line == 0));
        // The third function on the lines of the first.
        let Ok(Input::Program(read)) = Input::read(SHAPES, 1, Default::default()) else { panic!("no program") };
        let mut chunk = read.into_chunk();
        let step = chunk.functions[0].abs_line_info_delta.clone();
        chunk.functions[2].abs_line_info_delta = step;
        assert!(Program::new(&chunk, 1, false).protos[2].shares_lines);
    }
}
