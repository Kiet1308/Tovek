//! Luau `-O2` puts the code of a local function in place of a call of it. Line
//! info tells which code that is. Where it does what the function does,
//! operation by operation, the call goes back before anything is lifted: every
//! later step reads the bytecode the compiler would have made without inlining.
//!
//! [`compare`] is the proof. It trusts no shape: what it cannot follow stays as
//! it is for the structural de-inliner.

mod compare;
mod frame;
mod rewrite;
mod scopes;
#[cfg(test)]
mod tests;
mod words;

use crate::{
    deserializer::{chunk::Chunk, constant::Constant, function::{Function, LBC_TYPE_FUNCTION}},
    instruction::Instruction,
    op_code::OpCode::{self, *},
    reconstruction_candidates::inlined_prototypes,
    temporaries::{self, Access, Registers},
};
use compare::{Argument, Copy, Held, Match, Outcome, Shape};
use frame::{Flags, Placed};
use rewrite::{Edit, Rank, Shift};
use rustc_hash::{FxHashMap, FxHashSet};
use scopes::{Scopes, takes_open};
use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::Rc,
};
use words::{Const, Word};

/// Copies inside copies go first, one depth each round.
const ROUNDS: usize = 8;
const MAX_REGISTERS: usize = 250;
const MAX_UPVALUES: usize = 200;
const MAX_HELPER_WORDS: usize = 4096;

/// What became of the functions that calls were put back in.
#[derive(Default)]
pub(in crate::engine) struct Restored {
    /// The calls of each function, by instruction.
    pub calls: Vec<Vec<u32>>,
    /// Where each instruction stood in the input, for functions that changed,
    /// and last how many there were.
    origins: Vec<Option<Vec<u32>>>,
    /// Whose each line is, if nothing changed since that was found out.
    pub prototypes: Option<Prototypes>,
}

pub(in crate::engine) type Prototypes = (Vec<bool>, Vec<bool>, Vec<u32>);

impl Restored {
    pub fn any(&self) -> bool {
        self.calls.iter().any(|calls| !calls.is_empty())
    }

    /// Where instruction `pc` of a function, or its end, stood in the input.
    pub fn origin(&self, prototype: usize, pc: usize) -> usize {
        match self.origins.get(prototype) {
            Some(Some(origins)) => origins.get(pc).map_or(pc, |&origin| origin as usize),
            _ => pc,
        }
    }

    /// Make a trace name the instructions of the input: a call stands for the
    /// copy it replaced.
    pub fn locate(&self, trace: &mut cfg::provenance::FunctionTrace) {
        let Some(Some(origins)) = self.origins.get(trace.prototype) else {
            return;
        };
        for statement in trace.lifted.values_mut() {
            for pc in &mut statement.pcs {
                *pc = origins.get(*pc).map_or(*pc, |&origin| origin as usize);
            }
            statement.pcs.dedup();
        }
        trace.instruction_count = origins.last().map_or(0, |&count| count as usize);
    }
}

/// Where a prototype's one closure is created.
#[derive(Clone, Copy)]
struct Site {
    parent: usize,
    pc: usize,
    register: u8,
    captures: usize,
}

/// Code of a caller that does what a function does.
struct Found {
    helper: usize,
    code: std::ops::Range<usize>,
    arguments: Vec<Option<Argument>>,
    unsaid: Registers,
    /// Which returned value each register takes.
    results: Vec<(u8, usize)>,
    /// How many values the function returns, if that is always the same.
    values: Option<usize>,
    /// What it writes, but for variables of the caller.
    written: Registers,
}

/// A local of some function, as of the instruction that captures it.
#[derive(Clone, Copy)]
struct Variable {
    home: usize,
    register: u8,
    at: usize,
    shared: bool,
}

/// `watched`: whether code that reads the call stack may see the frames of these
/// calls. A function that reads it itself is never called. `kept`: functions
/// whose copies stay as they are.
/// What the caller may take for granted.
#[derive(Clone, Copy, Default)]
pub(in crate::engine) struct Assumed {
    /// Code outside the chunk may see the frames of restored calls.
    pub watched: bool,
    /// `math.abs` is the library's when the code runs: Luau folded `probe(-3)`
    /// to `3` by what it does, and the call would ask for it again.
    pub standard: bool,
}

pub(in crate::engine) fn restore(
    chunk: &mut Chunk<'_>,
    lines: &mut [Vec<Option<u32>>],
    Assumed { watched, standard }: Assumed,
    kept: &[usize],
) -> Restored {
    let count = chunk.functions.len();
    let mut restored = Restored {
        calls: vec![Vec::new(); count],
        origins: vec![None; count],
        prototypes: None,
    };
    let reads = reads_stack(chunk.string_table.iter().copied());
    if !(2..=4096).contains(&count) {
        return restored;
    }
    let mut flags = Flags::default();
    // What another round can make a difference to: functions that are not as they
    // were in the last one or only now have one definition, and lines that were
    // of another function.
    let mut changed = vec![true; count];
    let mut defined = vec![true; count];
    let mut before = Vec::new();
    let (mut shapes, mut writes) = (FxHashMap::default(), FxHashMap::default());
    for _ in 0..ROUNDS {
        let prototypes = inlined_prototypes(&chunk.functions, lines);
        let (_, _, owners) = &prototypes;
        let mut round = Round::new(chunk, lines, (owners, &before), &changed, reads && !watched, standard);
        for (function, defined) in defined.iter_mut().enumerate() {
            let now = round.sites[function].is_some();
            let earlier = std::mem::replace(defined, now);
            round.fresh[function] |= now && !earlier;
        }
        std::mem::swap(&mut round.flags, &mut flags);
        round.shapes = shapes;
        round.writes = RefCell::new(writes);
        for caller in (0..count).filter(|caller| !kept.contains(caller)) {
            round.caller(caller);
        }
        let Round {
            edits,
            shifts,
            constants,
            upvalues,
            relabelled,
            texts,
            flags: asked,
            shapes: known,
            writes: places,
            ..
        } = round;
        (flags, shapes, writes) = (asked, known, places.into_inner());
        if edits.iter().all(Vec::is_empty) {
            restored.prototypes = Some(prototypes);
            break;
        }
        before = prototypes.2;
        for (changed, edits) in changed.iter_mut().zip(&edits) {
            *changed = !edits.is_empty();
        }
        shapes.retain(|&function, _| !changed[function]);
        writes.retain(|&function, _| !changed[function]);
        chunk.string_table.extend(texts.into_inner());
        for (lines, relabelled) in lines.iter_mut().zip(relabelled) {
            for (code, line) in relabelled {
                lines[code].fill(line);
            }
        }
        let changes = edits.into_iter().zip(shifts).zip(constants).zip(upvalues);
        for (function, (((edits, shifts), constants), upvalues)) in changes.enumerate() {
            let f = &mut chunk.functions[function];
            f.constants.extend(constants);
            for _ in 0..upvalues {
                f.num_upvalues += 1;
                if !f.debug_upvalue_name_indices.is_empty() {
                    f.debug_upvalue_name_indices.push(0);
                }
                if let Some(types) = &mut f.type_info
                    && !types.upvalue_types.is_empty()
                {
                    types.upvalue_types.push(LBC_TYPE_FUNCTION);
                }
            }
            if !edits.is_empty() {
                rewrite::apply(
                    f,
                    &mut lines[function],
                    edits,
                    &shifts,
                    &mut restored.calls[function],
                    &mut restored.origins[function],
                );
                if ast::env_flag!("MEDAL_TRACE_RESTORE") {
                    for (pc, instruction) in chunk.functions[function].instructions.iter().enumerate() {
                        eprintln!("RESTORE p{function} {pc:4} {instruction:?}");
                    }
                }
            }
        }
    }
    flags.settle(chunk);
    restored
}

struct Round<'a, 'code> {
    chunk: &'a Chunk<'code>,
    /// Strings that only an argument has.
    texts: RefCell<Vec<&'code [u8]>>,
    flags: Flags,
    /// The function each function is written in.
    parents: Vec<Option<usize>>,
    /// Whether some code reads the call stack and may not see another frame.
    unseen: bool,
    /// [`Assumed::standard`].
    standard: bool,
    lines: &'a [Vec<Option<u32>>],
    owners: &'a [u32],
    before: &'a [u32],
    fresh: Vec<bool>,
    sites: Vec<Option<Site>>,
    /// (function, another whose code starts with a copy of it), sorted.
    starting: Vec<(usize, usize)>,
    shapes: FxHashMap<usize, Rc<Shape>>,
    eligible: Vec<OnceCell<bool>>,
    /// The first operation of each function, if a caller must have it too.
    first: Vec<OnceCell<Option<(u8, u128)>>>,
    /// Where each function writes its registers.
    writes: RefCell<FxHashMap<usize, Writes>>,
    edits: Vec<Vec<Edit>>,
    shifts: Vec<Vec<Shift>>,
    placed: Vec<Vec<Placed>>,
    constants: Vec<Vec<Constant>>,
    upvalues: Vec<usize>,
    /// How many words each function may still grow by ([`Self::room`]).
    room: Vec<Option<usize>>,
    /// Code of a caller with the line of the copy before it.
    relabelled: Vec<Vec<(std::ops::Range<usize>, Option<u32>)>>,
    /// (function, home, register) -> the slot a new capture gets.
    added: FxHashMap<(usize, usize, u8, usize), u8>,
    /// (function, instruction) of functions made in what moved to become an
    /// argument: they are no longer in their registers.
    moved: FxHashSet<(usize, usize)>,
}

/// Whether code that names these may look at the call stack.
fn reads_stack<'a>(texts: impl Iterator<Item = &'a [u8]>) -> bool {
    let (mut debug, mut info) = (false, false);
    for text in texts {
        debug |= text == b"debug";
        info |= text == b"info";
        if text == b"traceback" {
            return true;
        }
    }
    debug && info
}

fn opcode(instruction: Instruction) -> OpCode {
    match instruction {
        Instruction::BC { op_code, .. }
        | Instruction::AD { op_code, .. }
        | Instruction::E { op_code, .. } => op_code,
    }
}

/// The function an operation makes a closure of.
fn created(f: &Function, pc: usize) -> Option<usize> {
    match f.instructions[pc] {
        Instruction::AD {
            op_code: LOP_NEWCLOSURE,
            d,
            ..
        } => f.functions.get(d as usize).copied(),
        Instruction::AD {
            op_code: LOP_DUPCLOSURE,
            d,
            ..
        } => match f.constants.get(d as usize) {
            Some(&Constant::Closure(child)) => Some(child),
            _ => None,
        },
        _ => None,
    }
}

/// How many words an operation takes.
fn length(code: &[Instruction], pc: usize) -> usize {
    let op = opcode(code[pc]);
    let mut end = pc + 1 + usize::from(op.has_aux());
    if matches!(op, LOP_NEWCLOSURE | LOP_DUPCLOSURE) {
        while code
            .get(end)
            .is_some_and(|&word| opcode(word) == LOP_CAPTURE)
        {
            end += 1;
        }
    }
    end - pc
}

fn jump_target(code: &[Instruction], pc: usize) -> Option<usize> {
    let offset = match code[pc] {
        Instruction::BC {
            op_code: LOP_LOADB,
            c,
            ..
        } if c != 0 => i64::from(c),
        Instruction::AD {
            op_code:
                LOP_JUMP | LOP_JUMPBACK | LOP_JUMPIF | LOP_JUMPIFNOT | LOP_JUMPIFEQ | LOP_JUMPIFLE
                | LOP_JUMPIFLT | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT
                | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS | LOP_FORNPREP
                | LOP_FORNLOOP | LOP_FORGPREP | LOP_FORGPREP_INEXT | LOP_FORGPREP_NEXT
                | LOP_FORGLOOP,
            d,
            ..
        } => i64::from(d),
        Instruction::E {
            op_code: LOP_JUMPX,
            e,
        } => i64::from(e),
        _ => return None,
    };
    usize::try_from(pc as i64 + 1 + offset).ok()
}

/// The operations of a function, by their first words.
fn operations(code: &[Instruction]) -> impl Iterator<Item = usize> + '_ {
    let mut pc = 0;
    std::iter::from_fn(move || {
        let here = (pc < code.len()).then_some(pc)?;
        pc += length(code, here);
        Some(here)
    })
}

/// What ends the life of the locals of a function, each in order.
struct Writes {
    /// (register, instruction) of each write.
    of: Vec<(u8, usize)>,
    /// (instruction, first register) of each end of a scope, and of each call:
    /// what stands above the function it calls is gone afterwards.
    closes: Vec<(usize, u8)>,
    /// (where it leads, the jump).
    jumps: Vec<(usize, usize)>,
    /// The functions made, in order.
    made: Vec<Made>,
}

/// A function made in a register.
struct Made {
    register: u8,
    at: usize,
    /// Where the register is written or cut off.
    until: usize,
    /// The table it goes into before anything else reads it: a field of that
    /// table, if not a local function that is also stored.
    stored: Option<u8>,
    read: bool,
}

impl Writes {
    fn of(code: &[Instruction]) -> Self {
        let (mut of, mut closes, mut jumps) = (Vec::new(), Vec::new(), Vec::new());
        let (mut made, mut open) = (Vec::<Made>::new(), Vec::<usize>::new());
        for pc in operations(code) {
            if let Instruction::BC { op_code: LOP_CLOSEUPVALS | LOP_CALL | LOP_CALLFB, a, .. } = code[pc] {
                closes.push((pc, a));
                open.retain(|&function| {
                    let stays = made[function].register < a;
                    if !stays {
                        made[function].until = pc;
                    }
                    stays
                });
            }
            jumps.extend(jump_target(code, pc).map(|target| (target, pc)));
            temporaries::accesses(code, pc, None, &mut |access, register| {
                let function = open.iter().position(|&function| made[function].register == register);
                if access == Access::Write {
                    of.push((register, pc));
                    if let Some(at) = function {
                        made[open.swap_remove(at)].until = pc;
                    }
                } else if let Some(function) = function.map(|at| &mut made[open[at]])
                    && !std::mem::replace(&mut function.read, true)
                {
                    function.stored = match code[pc] {
                        Instruction::BC { op_code: LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN | LOP_SETUDATAKS, a, b, .. }
                            if a == register && b != register => Some(b),
                        Instruction::BC { op_code: LOP_SETLIST, a, .. } if a != register => Some(a),
                        _ => None,
                    };
                }
            });
            if let Instruction::AD { op_code: LOP_NEWCLOSURE | LOP_DUPCLOSURE, a, .. } = code[pc] {
                open.push(made.len());
                made.push(Made { register: a, at: pc, until: usize::MAX, stored: None, read: false });
            }
        }
        of.sort_unstable();
        jumps.sort_unstable();
        Self { of, closes, jumps, made }
    }
}

impl Shape {
    fn of(chunk: &Chunk<'_>, function: usize) -> Self {
        let code = &chunk.functions[function].instructions;
        let mut targets = vec![false; code.len() + 1];
        let mut loops = FxHashMap::default();
        for pc in operations(code) {
            let Some(target) = jump_target(code, pc).filter(|&target| target < targets.len()) else {
                continue;
            };
            targets[target] = true;
            if target <= pc {
                let written: &mut Registers = loops.entry(target).or_default();
                for inside in operations(&code[..=pc]).filter(|&inside| inside >= target) {
                    temporaries::accesses(code, inside, None, &mut |access, register| {
                        if access == Access::Write {
                            written.insert(register);
                        }
                    });
                }
            }
        }
        Self {
            targets,
            loops,
            words: vec![OnceCell::new(); code.len()],
        }
    }
}

/// The first thing a function does, if no argument makes a difference to it.
fn first(chunk: &Chunk<'_>, function: usize) -> Option<(u8, u128)> {
    let mut pc = 0;
    loop {
        match words::read(chunk, function, pc)? {
            (Word::Nothing | Word::Constant { .. } | Word::Move { .. } | Word::ReadUpvalue { .. }, next) => pc = next,
            (Word::Act(act), _) if !act.folds() => return Some((act.code, act.detail)),
            _ => return None,
        }
    }
}

impl<'a, 'code> Round<'a, 'code> {
    fn new(
        chunk: &'a Chunk<'code>,
        lines: &'a [Vec<Option<u32>>],
        (owners, before): (&'a [u32], &'a [u32]),
        changed: &[bool],
        unseen: bool,
        standard: bool,
    ) -> Self {
        let count = chunk.functions.len();
        let mut sites: Vec<Option<Site>> = vec![None; count];
        let mut seen = vec![false; count];
        let mut parents: Vec<Option<usize>> = vec![None; count];
        for (parent, f) in chunk.functions.iter().enumerate() {
            for pc in operations(&f.instructions) {
                let (Some(child), Instruction::AD { a: register, .. }) =
                    (created(f, pc), f.instructions[pc])
                else {
                    continue;
                };
                if child >= count {
                    continue;
                }
                let captures = length(&f.instructions, pc) - 1;
                // Copies of a function create what it creates. It starts above
                // that, and below any function around it.
                let starts = |function: usize| chunk.functions[function].line_defined;
                if starts(parent) <= starts(child)
                    && parents[child].is_none_or(|other| starts(other) < starts(parent))
                {
                    parents[child] = Some(parent);
                }
                // One created in several places has no one scope.
                sites[child] = (!std::mem::replace(&mut seen[child], true)).then_some(Site {
                    parent,
                    pc,
                    register,
                    captures,
                });
            }
        }
        let mut round = Self {
            chunk,
            texts: RefCell::default(),
            flags: Flags::default(),
            parents,
            unseen,
            standard,
            lines,
            owners,
            before,
            fresh: changed.to_vec(),
            writes: RefCell::default(),
            sites,
            starting: Vec::new(),
            shapes: FxHashMap::default(),
            eligible: vec![OnceCell::new(); count],
            first: vec![OnceCell::new(); count],
            edits: (0..count).map(|_| Vec::new()).collect(),
            shifts: (0..count).map(|_| Vec::new()).collect(),
            placed: (0..count).map(|_| Vec::new()).collect(),
            constants: (0..count).map(|_| Vec::new()).collect(),
            upvalues: vec![0; count],
            room: vec![None; count],
            relabelled: vec![Vec::new(); count],
            added: FxHashMap::default(),
            moved: FxHashSet::default(),
        };
        for function in 0..count {
            // What the compiler can work out from the arguments leaves no trace.
            let first = operations(&chunk.functions[function].instructions).find(|&pc| {
                match words::read(chunk, function, pc) {
                    Some((Word::Nothing | Word::Constant { .. } | Word::Move { .. }, _)) => false,
                    Some((Word::Act(act), _)) => !act.folds() || round.copied(function, pc).is_some(),
                    _ => true,
                }
            });
            if let Some(copied) = first.and_then(|pc| round.copied(function, pc)) {
                round.starting.push((copied, function));
            }
        }
        round.starting.sort_unstable();
        round
    }

    /// The functions a copy that starts in the code of `helper` may be of: one
    /// that starts with a copy itself shows no line of its own there.
    fn candidates(&self, caller: usize, helper: usize) -> Vec<usize> {
        let mut found = vec![helper];
        let mut at = 0;
        while at < found.len() && found.len() < 16 {
            let inner = found[at];
            let first = self.starting.partition_point(|&(copied, _)| copied < inner);
            let outer = self.starting[first..].iter().take_while(|&&(copied, _)| copied == inner);
            for &(_, function) in outer {
                if function != caller && !found.contains(&function) && self.eligible(function) {
                    found.push(function);
                }
            }
            at += 1;
        }
        found
    }

    /// The function whose copy an operation belongs to.
    fn copied(&self, caller: usize, pc: usize) -> Option<usize> {
        let line = (*self.lines[caller].get(pc)?)?;
        let owner = *self.owners.get(line as usize)? as usize;
        if owner == caller || owner >= self.sites.len() {
            return None;
        }
        // The definition of a function stands on its first line, and so may all
        // of the function around it, which copies of that tell: they make it too.
        if self.created(caller, pc) == Some(owner)
            || self.sites[owner].is_none() && self.parents[owner].is_some()
        {
            return self.parents[owner].filter(|&parent| parent != caller);
        }
        Some(owner)
    }

    /// The function an operation makes a closure of.
    fn created(&self, function: usize, pc: usize) -> Option<usize> {
        created(&self.chunk.functions[function], pc)
    }

    fn caller(&mut self, caller: usize) {
        let code = &self.chunk.functions[caller].instructions;
        if self.lines[caller].len() != code.len() {
            return;
        }
        let mut live = None;
        let mut pc = 0;
        // Code after a copy keeps the last line of the copy until the compiler
        // sets another: where a copy ends is for the comparison to tell.
        let mut stop = 0;
        let mut after: Option<(usize, Option<u32>)> = None;
        // The last line the caller itself had.
        let mut own = None;
        while pc < code.len() {
            let Some(helper) = self.copied(caller, pc) else {
                after = None;
                own = self.lines[caller][pc].or(own);
                pc += length(code, pc);
                continue;
            };
            if stop <= pc {
                stop = pc;
                while stop < code.len() && self.copied(caller, stop).is_some() {
                    stop += length(code, stop);
                }
                stop = stop.min(code.len());
            }
            let mut begins = true;
            if self.eligible(helper) {
                // The function that accounts for the most code, and of several the
                // outermost, which comes last, is the one called.
                let mut found = Vec::new();
                let mut candidates = self.candidates(caller, helper);
                let line = self.lines[caller][pc].map_or(0, |line| line as usize);
                let again = self.fresh[caller] || self.before.get(line) != self.owners.get(line);
                candidates.retain(|&candidate| {
                    (again || self.fresh[candidate]) && self.apart(caller, candidate, pc)
                });
                candidates.retain(|&candidate| {
                    let same = self.begins(caller, candidate, pc);
                    begins &= same || candidate != helper;
                    same
                });
                if !candidates.is_empty() && live.is_none() {
                    live = Some(Scopes::of(self.chunk, caller, |pc| self.copied(caller, pc).is_some()));
                }
                // NAMECALL and the call after it are one operation of the caller:
                // the call alone does what `f(a, b)` does, and is no copy of that.
                let method_call = pc >= 2 && matches!(opcode(code[pc - 2]), LOP_NAMECALL | LOP_NAMECALLUDATA);
                for candidate in candidates.into_iter().rev() {
                    let Some(Some(scopes)) = &live else { return };
                    match self.copy(caller, candidate, pc, stop, scopes) {
                        Ok(_) if method_call => {}
                        Ok(copy) => found.push(copy),
                        Err(started) if candidate == helper => begins = started,
                        Err(_) => {}
                    }
                }
                found.sort_by_key(|copy| std::cmp::Reverse(copy.code.end));
                let call = live.iter().flatten().find_map(|scopes| {
                    found.iter().find_map(|copy| self.call(caller, copy, own, scopes))
                });
                if let Some(call) = call {
                    pc = call.end;
                    after = Some((helper, call.line));
                    continue;
                }
            }
            // What follows a copy on its last line is the caller's again, until
            // another copy starts.
            if let Some((last, line)) = after
                && last == helper
            {
                let here = pc;
                pc += length(code, pc);
                if !begins {
                    self.relabelled[caller].push((here..pc.min(code.len()), line));
                }
                continue;
            }
            // Another copy of the function may follow one that is not seen
            // through, where the first thing it does stands again.
            let first = self.first(helper);
            let starts = |pc: usize| match words::read(self.chunk, caller, pc) {
                Some((Word::Act(act), _)) => first == Some((act.code, act.detail)),
                _ => false,
            };
            pc += length(code, pc);
            while pc < stop && self.copied(caller, pc) == Some(helper) && !starts(pc) {
                pc += length(code, pc);
            }
        }
    }

    /// Whether a line tells code of a function from code of its caller. Where
    /// both stand on one, in a script without line breaks, none does.
    fn apart(&self, caller: usize, helper: usize, start: usize) -> bool {
        let Some(site) = self.sites[helper] else {
            return false;
        };
        let line = Some(self.chunk.functions[helper].line_defined as u32);
        let differs = |lines: &[Option<u32>]| lines.iter().any(|&other| other != line);
        if differs(&self.lines[helper]) {
            return true;
        }
        if site.parent != caller {
            return Some(self.chunk.functions[caller].line_defined as u32) != line;
        }
        self.lines[caller].get(site.pc..start).is_some_and(differs)
    }

    /// Whether a function does not look at the call stack itself.
    fn unread(&self, function: usize) -> bool {
        let constants = &self.chunk.functions[function].constants;
        !reads_stack(constants.iter().filter_map(|constant| match constant {
            Constant::String(index) => self.chunk.string_table.get(index.checked_sub(1)?).copied(),
            _ => None,
        }))
    }

    fn eligible(&self, helper: usize) -> bool {
        *self.eligible[helper].get_or_init(|| {
            let f = &self.chunk.functions[helper];
            !f.is_vararg
                && f.instructions.len() <= MAX_HELPER_WORDS
                && self.sites[helper].is_some()
                && self.unread(helper)
                && (!self.unseen || self.quiet(helper, 8))
        })
    }

    fn first(&self, function: usize) -> Option<(u8, u128)> {
        *self.first[function].get_or_init(|| first(self.chunk, function))
    }

    /// Whether the code may start as the function does, as far as that is the
    /// same for all arguments.
    fn begins(&self, caller: usize, helper: usize, mut pc: usize) -> bool {
        // A loop may have been unrolled.
        let first = self.first(helper).filter(|&(code, _)| code != LOP_FORNPREP as u8);
        let Some(first) = first else { return true };
        for _ in 0..64 {
            match words::read(self.chunk, caller, pc) {
                Some((
                    Word::Nothing | Word::Jump | Word::Constant { .. } | Word::Move { .. } | Word::ReadUpvalue { .. },
                    next,
                )) => pc = next,
                Some((Word::Act(act), _)) => return (act.code, act.detail) == first,
                _ => return false,
            }
        }
        true
    }

    /// Whether a function only calls what the script does not define, or other
    /// such functions: nothing that reads the stack runs below it.
    fn quiet(&self, function: usize, depth: usize) -> bool {
        let f = &self.chunk.functions[function];
        let code = &f.instructions;
        // What each register was last given: a function of the script, if that.
        let mut given: [Option<Option<usize>>; 256] = [None; 256];
        operations(code).all(|pc| {
            let callee = match code[pc] {
                Instruction::AD { op_code: LOP_GETIMPORT, .. } => Some(None),
                Instruction::BC { op_code: LOP_MOVE, b, .. } => given[usize::from(b)],
                Instruction::BC { op_code: LOP_GETUPVAL, b, .. } => self
                    .variable(function, b)
                    .and_then(|variable| {
                        let made = |child: &usize| {
                            self.sites[*child].is_some_and(|site| {
                                (site.parent, site.pc) == (variable.home, variable.at)
                                    || site.parent == variable.home
                                        && site.register == variable.register
                                        && self.kept(variable, site.pc + 1)
                            })
                        };
                        (0..self.sites.len()).find(made)
                    })
                    .map(Some),
                _ => created(f, pc).map(Some),
            };
            let quiet = match code[pc] {
                Instruction::BC { op_code: LOP_NAMECALL | LOP_NAMECALLUDATA, a, .. } => {
                    given[usize::from(a)] = Some(None);
                    return true;
                }
                Instruction::BC { op_code: LOP_CALL | LOP_CALLFB, a, .. } => match given[usize::from(a)] {
                    Some(None) => true,
                    Some(Some(child)) => depth > 0 && child != function && self.unread(child) && self.quiet(child, depth - 1),
                    None => false,
                },
                _ => true,
            };
            temporaries::accesses(code, pc, None, &mut |access, register| {
                if access == Access::Write {
                    given[usize::from(register)] = callee;
                }
            });
            quiet
        })
    }

    /// The call that does what the code does, or whether that looks like the
    /// function at all.
    fn copy(
        &mut self,
        caller: usize,
        helper: usize,
        start: usize,
        stop: usize,
        scopes: &Scopes,
    ) -> Result<Found, bool> {
        let chunk = self.chunk;
        let live = &scopes.live;
        let variables: Vec<Held> = (0..chunk.functions[helper].num_upvalues)
            .map(|slot| self.held(caller, helper, slot, start))
            .collect();
        let shape = self.shape(helper);
        let copy = Copy {
            chunk,
            standard: self.standard,
            texts: &self.texts,
            helper,
            caller,
            start,
            stop,
            variables: &variables,
            captured: scopes.shared[start],
            shape: &shape,
            place: Default::default(),
            matched: Default::default(),
        };
        // Why the last attempt that did all the function does was of no use.
        let reason = Cell::new("differs");
        let closes = |outcome: &Outcome| {
            let Some(end) = self.end(caller, start, stop, outcome, scopes) else {
                reason.set("no common end");
                return None;
            };
            let found = results(outcome, live[end], &variables).map(|mut results| {
                if results.is_empty() {
                    results.extend(self.passed(caller, end, outcome));
                }
                (end, results)
            });
            if found.is_none() {
                reason.set("other values stay live");
            }
            found
        };
        let compared = copy.compare(|outcome| closes(outcome).map(|(end, _)| end));
        let place = copy.place.get();
        let trace = |reason: &str| {
            if ast::env_flag!("MEDAL_TRACE_RESTORE") {
                eprintln!("RESTORE p{caller} {start}..{stop} as p{helper}: {reason} at {place:?}");
            }
        };
        let Some(Match {
            arguments,
            unsaid,
            outcome,
        }) = compared
        else {
            trace(reason.get());
            // Whether any operation was the same.
            return Err(copy.matched.get());
        };
        let (end, results) = closes(&outcome).ok_or(true)?;
        // Variables of the caller the function stores into are no temporaries.
        let mut written = outcome.written;
        for held in &variables {
            if let Held::Register(register) = *held {
                written.remove(register);
            }
        }
        trace("call");
        Ok(Found {
            helper,
            code: start..end,
            arguments,
            unsaid,
            results,
            values: outcome.exits.first().map(|exit| exit.values.len()).filter(|&count| {
                outcome.exits.iter().all(|exit| exit.values.len() == count)
            }),
            written,
        })
    }

    /// An argument the function gives back, so nothing was left to move: the
    /// value of the call, where an expression goes on with it at once.
    fn passed(&self, caller: usize, end: usize, outcome: &Outcome) -> Option<(u8, usize)> {
        let code = &self.chunk.functions[caller].instructions;
        let returned = outcome.exits.first()?.values.first()?;
        let held = outcome.exits.iter().fold(*returned, |held, exit| {
            exit.values.first().map_or(Registers::default(), |other| held.both(other))
        });
        let held = held.without(&outcome.written);
        let mut pc = end;
        while pc < code.len() && pc < end + 256 {
            let (mut read, mut open) = (None, false);
            // An open run reads everything from its first register on.
            let last = takes_open(code[pc]).then_some(MAX_REGISTERS as u8);
            temporaries::accesses(code, pc, last, &mut |access, register| {
                if held.contains(register) {
                    match access {
                        Access::Write => open = true,
                        Access::Read | Access::Copy => read = Some(register),
                    }
                }
            });
            // Only what stands in an expression is an operand in its place.
            let runs = match code[pc] {
                Instruction::BC { op_code: LOP_CALL, a, b, .. } => (a + 1, b),
                Instruction::BC { op_code: LOP_SETLIST, b, c, .. } => (b, c),
                _ => (u8::MAX, 0),
            };
            if let Some(register) = read {
                let (first, count) = runs;
                let inside = register >= first && (count == 0 || register - first < count - 1);
                return inside.then_some((register, 0));
            }
            if open || jump_target(code, pc).is_some_and(|target| target <= pc) {
                return None;
            }
            pc += length(code, pc);
        }
        None
    }

    fn shape(&mut self, function: usize) -> Rc<Shape> {
        let shape = self.shapes.entry(function);
        Rc::clone(shape.or_insert_with(|| Rc::new(Shape::of(self.chunk, function))))
    }

    /// Where the caller goes on. Every way out leads there, and no other code
    /// jumps into the copy.
    fn end(
        &self,
        caller: usize,
        start: usize,
        stop: usize,
        outcome: &Outcome,
        scopes: &Scopes,
    ) -> Option<usize> {
        let code = &self.chunk.functions[caller].instructions;
        let last = start + outcome.visited.iter().rposition(|&visited| visited)?;
        // A jump at the very end is where the caller goes on.
        let jumps = opcode(code[last]) == LOP_JUMP;
        let end = if jumps { last } else { last + length(code, last) };
        if end > stop || end == start || end >= code.len() || outcome.exits.is_empty() {
            return None;
        }
        // Follow jumps, and take equal returns for one.
        let settle = |mut pc: usize| {
            for _ in 0..8 {
                match code.get(pc)? {
                    Instruction::BC {
                        op_code: LOP_NOP, ..
                    } => pc += 1,
                    Instruction::AD {
                        op_code: LOP_JUMP, ..
                    } => pc = jump_target(code, pc)?,
                    _ => break,
                }
            }
            Some(pc)
        };
        let after = settle(end)?;
        let same = |exit: usize| {
            settle(exit).is_some_and(|exit| {
                exit == after
                    || matches!((code[exit], code[after]),
                        (Instruction::BC { op_code: LOP_RETURN, a, b, .. },
                         Instruction::BC { op_code: LOP_RETURN, a: first, b: count, .. })
                            if a == first && b == count)
            })
        };
        let first = scopes.jumps.partition_point(|&(target, _)| target <= start);
        let mut into = scopes.jumps[first..].iter().take_while(|&&(target, _)| target < end);
        (outcome.exits.iter().all(|exit| same(exit.at))
            && into.all(|(_, jump)| (start..end).contains(jump)))
        .then_some(end)
    }

    /// The local that a capture of a function names.
    fn variable(&self, mut function: usize, mut slot: u8) -> Option<Variable> {
        for _ in 0..64 {
            let site = self.sites[function]?;
            let code = &self.chunk.functions[site.parent].instructions;
            let Instruction::BC {
                op_code: LOP_CAPTURE,
                a,
                b,
                ..
            } = *code.get(site.pc + 1 + usize::from(slot))?
            else {
                return None;
            };
            if a < 2 {
                return Some(Variable {
                    home: site.parent,
                    register: b,
                    at: site.pc,
                    shared: a == 1,
                });
            }
            (function, slot) = (site.parent, b);
        }
        None
    }

    fn writes(&self, function: usize) -> std::cell::RefMut<'_, Writes> {
        std::cell::RefMut::map(self.writes.borrow_mut(), |cache| {
            cache.entry(function).or_insert_with(|| Writes::of(&self.chunk.functions[function].instructions))
        })
    }

    /// Whether a register keeps its variable between two instructions.
    fn kept(&self, variable: Variable, to: usize) -> bool {
        let (from, to) = (variable.at.min(to), variable.at.max(to));
        let writes = self.writes(variable.home);
        let closed = writes.closes.partition_point(|&(pc, _)| pc < from);
        let mut closes = writes.closes[closed..].iter().take_while(|&&(pc, _)| pc < to);
        if closes.any(|&(_, register)| register <= variable.register) {
            return false;
        }
        variable.shared || {
            let next = writes.of.partition_point(|&write| write <= (variable.register, from));
            writes.of.get(next).is_none_or(|&(register, pc)| register != variable.register || pc >= to)
        }
    }

    /// Whether a register still has the function made in it at a later
    /// instruction, and no way there goes around its making.
    fn bound(&self, binder: Variable, to: usize) -> bool {
        self.kept(binder, to) && {
            let cache = self.writes.borrow();
            let jumps = &cache[&binder.home].jumps;
            let first = jumps.partition_point(|&(target, _)| target <= binder.at);
            jumps[first..].iter().take_while(|&&(target, _)| target <= to).all(|&(_, jump)| jump > binder.at)
        }
    }

    fn held(&self, caller: usize, helper: usize, slot: u8, start: usize) -> Held {
        let Some(variable) = self.variable(helper, slot) else {
            return Held::Unknown;
        };
        if variable.home == caller {
            return if variable.at < start && self.kept(variable, start) {
                Held::Register(variable.register)
            } else {
                Held::Unknown
            };
        }
        self.slot(caller, variable).map_or(Held::Unknown, Held::Slot)
    }

    fn slot(&self, function: usize, variable: Variable) -> Option<u8> {
        (0..self.chunk.functions[function].num_upvalues).find(|&slot| {
            self.variable(function, slot).is_some_and(|other| {
                other.home == variable.home
                    && other.register == variable.register
                    && self.kept(variable, other.at)
            })
        })
    }

    /// How many words a function may still grow by: its longest jump has to
    /// keep within sixteen bits.
    fn room(&mut self, function: usize) -> &mut usize {
        self.room[function].get_or_insert_with(|| {
            let code = &self.chunk.functions[function].instructions;
            let longest = operations(code)
                .filter(|&pc| matches!(code[pc], Instruction::AD { .. }))
                .filter_map(|pc| Some(jump_target(code, pc)?.abs_diff(pc)))
                .max();
            (i16::MAX as usize).saturating_sub(longest.unwrap_or(0) + 1)
        })
    }

    /// A capture of a local for `function`, which the functions around it pass
    /// on where they are not its home.
    fn capture(&mut self, function: usize, variable: Variable) -> Option<u8> {
        if let Some(slot) = self.slot(function, variable) {
            return Some(slot);
        }
        // The register of a function handed to a call is that of a variable later.
        let key = (function, variable.home, variable.register, variable.at);
        if let Some(&slot) = self.added.get(&key) {
            return Some(slot);
        }
        let site = self.sites[function]?;
        let (kind, from) = if site.parent == variable.home {
            // A temporary gives its register to the next function made.
            if site.pc <= variable.at
                || self.moved.contains(&(variable.home, variable.at))
                || site.register == variable.register
                || !self.bound(variable, site.pc)
            {
                return None;
            }
            (0, variable.register)
        } else {
            (2, self.capture(site.parent, variable)?)
        };
        let slot = usize::from(self.chunk.functions[function].num_upvalues)
            + self.upvalues[function];
        if slot >= MAX_UPVALUES || *self.room(site.parent) == 0 {
            return None;
        }
        self.upvalues[function] += 1;
        *self.room(site.parent) -= 1;
        let at = site.pc + 1 + site.captures;
        self.edits[site.parent].push(Edit {
            start: at,
            end: at,
            code: vec![Instruction::BC {
                op_code: LOP_CAPTURE,
                a: kind,
                b: from,
                c: 0,
                aux: 0,
            }],
            line: self.lines[site.parent].get(site.pc).copied().flatten(),
            call: None,
            rank: Rank::Capture,
        });
        self.added.insert(key, slot as u8);
        Some(slot as u8)
    }

    fn constant(&mut self, function: usize, value: Const) -> Option<usize> {
        let held = &self.chunk.functions[function].constants;
        let same = |constant: &Constant| match (value, constant) {
            (Const::Number(bits), Constant::Number(number)) => number.to_bits() == bits,
            (Const::Text(index), Constant::String(text)) => *text == index,
            _ => false,
        };
        if let Some(index) = held.iter().position(same) {
            return Some(index);
        }
        let added = &mut self.constants[function];
        let index = added.iter().position(same).or_else(|| {
            added.push(match value {
                Const::Number(bits) => Constant::Number(f64::from_bits(bits)),
                Const::Text(index) => Constant::String(index),
                _ => return None,
            });
            Some(added.len() - 1)
        })?;
        Some(held.len() + index)
    }
}

/// Which returned value each register takes that the caller still reads.
fn results(
    outcome: &Outcome,
    live: Registers,
    variables: &[Held],
) -> Option<Vec<(u8, usize)>> {
    let most = outcome.exits.iter().map(|exit| exit.values.len()).max()?;
    let mut results: Vec<(u8, usize)> = Vec::new();
    for register in live.both(&outcome.written).iter() {
        // The function stores into a variable of the caller itself.
        if variables.contains(&Held::Register(register)) {
            continue;
        }
        let index = (0..most).find(|&index| {
            results.iter().all(|&(_, taken)| taken != index)
                && outcome.exits.iter().all(|exit| {
                    exit.values
                        .get(index)
                        .is_some_and(|held| held.contains(register))
                })
        })?;
        results.push((register, index));
    }
    Some(results)
}
