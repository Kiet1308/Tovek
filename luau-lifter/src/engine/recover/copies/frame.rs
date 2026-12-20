//! The call as the compiler makes it where it does not inline: it loads the
//! function first and works out every argument in its place. An inlined copy
//! has its arguments in registers of their own, so the code that fills those
//! moves over.

use super::{
    Found, MAX_REGISTERS, Round, Variable,
    compare::Argument,
    jump_target, length, opcode,
    rewrite::{Edit, Rank, Shift},
    operations,
    scopes::{Scopes, takes_open},
    words::{self, Const, Operand, Test, Word},
};
use crate::{
    deserializer::chunk::Chunk,
    instruction::Instruction,
    op_code::OpCode::{self, *},
    temporaries::{self, Access, Registers},
};
use rustc_hash::FxHashMap;
use std::{cmp::Reverse, ops::Range};

/// Arguments the copies only show to be nil or false. `setVisible(false)` goes
/// with `setVisible(true)`, but an option that is seldom given is left out.
#[derive(Default)]
pub(super) struct Flags {
    /// (function, parameter) -> how many calls leave it open, and give `true`.
    seen: FxHashMap<(usize, u8), (u32, u32)>,
    /// What each mark stands for, from one on.
    asked: Vec<(usize, u8)>,
}

impl Flags {
    /// Decide, now that every call is known. `LOADNIL` has no use for its AUX.
    pub fn settle(self, chunk: &mut Chunk<'_>) {
        if self.asked.is_empty() {
            return;
        }
        for instruction in chunk.functions.iter_mut().flat_map(|f| &mut f.instructions) {
            if let Instruction::BC { op_code: LOP_LOADNIL, a, aux, .. } = *instruction
                && aux != 0
            {
                let asked = self.asked[aux as usize - 1];
                let (open, given) = self.seen[&asked];
                let op_code = if asked.1 == 0 || open <= given { LOP_LOADB } else { LOP_LOADNIL };
                *instruction = word(op_code, a, 0, 0);
            }
        }
    }
}

/// An argument that the code right before the copy works out.
struct Place {
    index: usize,
    register: u8,
    code: Range<usize>,
}

/// A call that is back already.
pub(super) struct Placed {
    /// With what works out its arguments.
    code: Range<usize>,
    copy: usize,
    results: Vec<u8>,
    line: Option<u32>,
}

/// What became of a copy.
pub(super) struct Call {
    pub end: usize,
    pub line: Option<u32>,
}

const MAX_ARGUMENT_WORDS: usize = 512;

fn word(op_code: OpCode, a: u8, b: u8, c: u8) -> Instruction {
    Instruction::BC {
        op_code,
        a,
        b,
        c,
        aux: 0,
    }
}

fn source(argument: &Option<Argument>) -> Option<u8> {
    match argument {
        Some(Argument::Register(register)) => Some(*register),
        _ => None,
    }
}

impl Round<'_, '_> {
    pub(super) fn call(
        &mut self,
        caller: usize,
        found: &Found,
        own: Option<u32>,
        scopes: &Scopes,
    ) -> Option<Call> {
        let Found {
            helper,
            code: ref copy,
            ref results,
            ref written,
            ..
        } = *found;
        let site = self.sites[helper]?;
        let binder = Variable {
            home: site.parent,
            register: site.register,
            at: site.pc,
            shared: false,
        };
        // `function t:set(k, v) self[k] = v end` stores itself on the line of its
        // body, which does what the body does.
        let itself = |argument: &Option<Argument>| source(argument) == Some(site.register);
        if site.parent == caller && copy.start == site.pc + 1 + site.captures && found.arguments.iter().any(itself) {
            return None;
        }
        let spread = self.spread(caller, found, scopes);
        // An argument the function never reads left no trace.
        let count = match &spread {
            Some(place) => place.index + 1,
            None => found.arguments.iter().rposition(Option::is_some).map_or(0, |last| last + 1),
        };
        let arguments = &found.arguments[..count];
        let outputs = results.iter().map(|&(_, index)| index + 1).max().unwrap_or(0);
        let open = spread.as_ref().map(|place| place.code.start);
        let places = self.places(caller, found, spread, scopes);
        let entry = places.first().map_or(copy.start, |place| place.code.start);
        let moved = |index: usize| places.iter().all(|place| place.index != index);

        // Registers of the caller that are not for the call.
        let mut above = scopes.live[entry].either(&scopes.declared[entry]).either(&scopes.live[copy.end]);
        for &(register, _) in results {
            if !scopes.live[entry].contains(register) && !scopes.declared[entry].contains(register) {
                above.remove(register);
            }
        }
        for (index, argument) in arguments.iter().enumerate() {
            if let Some(register) = source(argument).filter(|_| moved(index)) {
                above.insert(register);
            }
        }
        if site.parent == caller {
            above.insert(site.register);
        }
        // A function whose calls were all inlined is read no more, and will be
        // by the calls put back.
        for made in &self.writes(caller).made {
            if made.at < entry && copy.end < made.until {
                above.insert(made.register);
            }
        }
        let floor = above
            .iter()
            .last()
            .map_or(0, |register| usize::from(register) + 1)
            .max(self.chunk.functions[caller].num_parameters.into());
        // The results land where the caller takes them, if that is a place of
        // their own. Otherwise the frame stands where the copy had its locals.
        let lands = results.first().and_then(|&(register, index)| {
            let base = usize::from(register).checked_sub(index)?;
            let all = results.iter().all(|&(register, index)| usize::from(register) == base + index);
            let given = results.iter().any(|&(register, _)| self.assigned(caller, register, entry..copy.end, scopes));
            (all && base >= floor && !given).then_some(base)
        });
        let lowest = match places.first() {
            Some(place) => Some(place.register),
            None => written
                .iter()
                .find(|&register| results.iter().all(|&(result, _)| result != register)),
        };
        let base = lands.unwrap_or_else(|| floor.max(lowest.map_or(0, usize::from)));
        let most = usize::from(self.chunk.functions[caller].max_stack_size);
        let most = places.iter().map(|place| {
            let raised = self.shifts[caller].iter().filter(|shift| place.code.contains(&shift.code.start));
            let raised = raised.map(|shift| usize::from(shift.by.max(0).unsigned_abs())).sum::<usize>();
            most + raised + (base + 1 + place.index).saturating_sub(place.register.into())
        });
        if most.max().unwrap_or(0).max(base + 1 + count.max(outputs)) > MAX_REGISTERS {
            return None;
        }
        let slot = |index: usize| (base + index) as u8;
        // An argument moved to its slot is no longer where code after its own
        // reads it before the call (`f(b, (a.p - b.p))`, the third made from
        // the second): leave the copy as it is rather than read what was there.
        let instructions = &self.chunk.functions[caller].instructions;
        for place in places.iter().filter(|place| slot(place.index + 1) != place.register) {
            let mut pc = place.code.end;
            while pc < copy.start {
                let mut reads = false;
                // A MOVE out of it reads it too: `f(a, g(a))`, where `g(a)`
                // takes its `a` from where the first argument stood.
                temporaries::accesses(instructions, pc, None, &mut |access, register| {
                    reads |= access != Access::Write && register == place.register;
                });
                if reads {
                    return None;
                }
                pc += length(instructions, pc);
            }
        }

        // The load of the function stands apart from what replaces the copy,
        // which takes at most as many words as it has arguments and results,
        // and three.
        let grown = 1 + (count + results.len() + 3).saturating_sub(copy.len());
        if *self.room(caller) < grown {
            return None;
        }

        let function = if binder.home == caller {
            if binder.at >= entry
                || self.moved.contains(&(caller, binder.at))
                || written.contains(binder.register)
                || !self.bound(binder, copy.start)
            {
                return None;
            }
            word(LOP_MOVE, slot(0), binder.register, 0)
        } else {
            let upvalue = self.capture(caller, binder)?;
            word(LOP_GETUPVAL, slot(0), upvalue, 0)
        };
        let mut code = Vec::with_capacity(count + 3);
        if entry == copy.start {
            code.push(function);
        }
        for (index, argument) in arguments.iter().enumerate().filter(|&(index, _)| moved(index)) {
            let to = slot(index + 1);
            let mut load = self.load(caller, to, *argument)?;
            if let Instruction::BC { op_code: LOP_LOADNIL, aux, .. } = &mut load
                && found.unsaid.contains(index as u8)
            {
                *aux = self.flag(helper, index as u8);
            } else if *argument == Some(Argument::Constant(Const::Boolean(true))) {
                self.flags.seen.entry((helper, index as u8)).or_default().1 += 1;
            }
            code.push(load);
        }
        // `return f(x)` gives what the function gives.
        let all = outputs > 1 && found.values == Some(outputs) && lands.is_some() && results.len() == outputs;
        let returns = all
            && matches!(self.chunk.functions[caller].instructions[copy.end],
                Instruction::BC { op_code: LOP_RETURN, a, b, .. }
                    if a == slot(0) && usize::from(b) == outputs + 1)
            && scopes.jumps.binary_search_by_key(&copy.end, |&(target, _)| target).map_or(true, |_| {
                scopes.jumps.iter().all(|&(target, jump)| target != copy.end || copy.contains(&jump))
            });
        let end = copy.end + usize::from(returns);
        let call = code.len();
        let passed = if open.is_some() { 0 } else { (count + 1) as u8 };
        code.push(word(LOP_CALL, slot(0), passed, if returns { 0 } else { (outputs + 1) as u8 }));
        if returns {
            code.push(word(LOP_RETURN, slot(0), 0, 0));
        }
        // A result goes where no other one still waits to be taken from.
        let mut waiting: Vec<(u8, u8)> =
            results.iter().map(|&(register, index)| (register, slot(index))).filter(|(to, from)| to != from).collect();
        while !waiting.is_empty() {
            let free = waiting.iter().position(|&(to, _)| waiting.iter().all(|&(_, from)| from != to))?;
            let (to, from) = waiting.remove(free);
            code.push(word(LOP_MOVE, to, from, 0));
        }

        // The code of an argument has the line of the call.
        let line = if entry == copy.start {
            self.line(caller, helper, copy, own, results)
        } else {
            match self.placed[caller].last() {
                Some(call) if call.code.end == copy.start => call.line,
                _ => self.lines[caller][copy.start - 1],
            }
        };
        let order = self.edits[caller].len();
        if ast::env_flag!("MEDAL_TRACE_RESTORE") {
            eprintln!("RESTORE p{caller} frame at {base} entry {entry} copy {}..{} arguments {:?} code {code:?}", copy.start, copy.end, found.arguments);
            for place in &places {
                eprintln!("RESTORE p{caller}   place {} register {} code {:?}", place.index, place.register, place.code);
            }
        }
        for place in places {
            let by = (base + 1 + place.index) as i16 - i16::from(place.register);
            if by != 0 {
                let moved: Vec<_> = self.writes(caller).made.iter().map(|made| made.at)
                    .filter(|at| place.code.contains(at)).map(|at| (caller, at)).collect();
                self.moved.extend(moved);
                self.shifts[caller].push(Shift {
                    code: place.code,
                    from: place.register,
                    by,
                    edits: order,
                });
            }
        }
        if let Some(pc) = open {
            self.edits[caller].push(Edit {
                start: pc,
                end: pc + 1,
                code: vec![word(LOP_GETVARARGS, slot(count), 0, 0)],
                line: self.lines[caller][pc],
                call: None,
                rank: Rank::Replace,
            });
        }
        if entry != copy.start {
            self.edits[caller].push(Edit {
                start: entry,
                end: entry,
                code: vec![function],
                line,
                call: None,
                rank: Rank::Load(Reverse(order)),
            });
        }
        self.edits[caller].push(Edit {
            start: copy.start,
            end,
            code,
            line,
            call: Some(call),
            rank: Rank::Replace,
        });
        self.placed[caller].push(Placed {
            code: entry..end,
            copy: copy.start,
            results: results.iter().map(|&(register, _)| register).collect(),
            line,
        });
        *self.room(caller) -= grown;
        Some(Call { end, line })
    }

    /// A mark for an argument that may as well be `false` as left out, if the
    /// function does nothing with it but test it.
    fn flag(&mut self, helper: usize, parameter: u8) -> u32 {
        let code = &self.chunk.functions[helper].instructions;
        // A function inside may do anything with it.
        let taken = |instruction: &Instruction| {
            matches!(*instruction, Instruction::BC { op_code: LOP_CAPTURE, a: 0 | 1, b, .. } if b == parameter)
        };
        let tests = !code.iter().any(taken) && operations(code).all(|pc| {
            let mut reads = false;
            // Handed on by a MOVE, it is more than tested.
            temporaries::accesses(code, pc, None, &mut |access, register| {
                reads |= access != Access::Write && register == parameter;
            });
            let only = Some(Operand::Register(parameter));
            !reads
                || match words::read(self.chunk, helper, pc) {
                    Some((Word::Test { test, left, .. }, _)) => test == Test::Truth && Some(left) == only,
                    Some((Word::Act(act), _)) => {
                        [LOP_AND, LOP_OR, LOP_NOT].iter().any(|&code| act.code == code as u8)
                            && act.reads[0] == only
                            && act.reads[1] != only
                    }
                    _ => false,
                }
        });
        if !tests {
            return 0;
        }
        self.flags.seen.entry((helper, parameter)).or_default().0 += 1;
        self.flags.asked.push((helper, parameter));
        self.flags.asked.len() as u32
    }

    /// Whether a way around some code keeps a value in a register that the code
    /// gives another: an assignment to a local. `a and f()` tests what it keeps.
    fn assigned(&self, caller: usize, register: u8, code: Range<usize>, scopes: &Scopes) -> bool {
        let words = &self.chunk.functions[caller].instructions;
        let first = scopes.jumps.partition_point(|&(target, _)| target < code.end);
        scopes.jumps[first..].iter().any(|&(target, jump)| {
            let mut tests = false;
            jump < code.start && scopes.live[target].contains(register) && {
                temporaries::accesses(words, jump, None, &mut |access, read| {
                    tests |= access == Access::Read && read == register;
                });
                !tests
            }
        })
    }

    fn load(&mut self, caller: usize, to: u8, argument: Option<Argument>) -> Option<Instruction> {
        let load = |op_code, d| Instruction::AD {
            op_code,
            a: to,
            d,
            aux: 0,
        };
        Some(match argument {
            Some(Argument::Register(from)) => word(LOP_MOVE, to, from, 0),
            None | Some(Argument::Constant(Const::Nil)) => word(LOP_LOADNIL, to, 0, 0),
            Some(Argument::Constant(Const::Boolean(value))) => word(LOP_LOADB, to, u8::from(value), 0),
            Some(Argument::Constant(Const::Number(bits)))
                if f64::from(f64::from_bits(bits) as i16).to_bits() == bits =>
            {
                load(LOP_LOADN, f64::from_bits(bits) as i16)
            }
            Some(Argument::Constant(value)) => {
                let index = self.constant(caller, value)?;
                load(LOP_LOADK, i16::try_from(index).ok()?)
            }
        })
    }

    /// `f(a, ...)`: one value for each parameter that is left.
    fn spread(&self, caller: usize, found: &Found, scopes: &Scopes) -> Option<Place> {
        let start = found.code.start;
        let step = &scopes.steps[..scopes.steps.partition_point(|step| step.pc < start)];
        let pc = step.last()?.pc;
        let Instruction::BC {
            op_code: LOP_GETVARARGS,
            a,
            b: 2..,
            ..
        } = self.chunk.functions[caller].instructions[pc]
        else {
            return None;
        };
        let values = step.last()?.writes;
        let count = values.iter().count();
        let index = found.arguments.len().checked_sub(count)?;
        let fits = found.arguments.iter().enumerate().all(|(place, argument)| match source(argument) {
            Some(register) if values.contains(register) => {
                place >= index && usize::from(register) == usize::from(a) + place - index
            }
            _ => place < index || argument.is_none(),
        });
        let leads = scopes.jumps.binary_search_by_key(&start, |&(target, _)| target).is_ok();
        let kept = values.both(&scopes.live[found.code.end]) != Registers::default();
        let alone = scopes.live[start].iter().all(|other| other < a || values.contains(other));
        (fits && alone && !leads && !kept && self.free(caller, pc)).then_some(Place {
            index,
            register: a,
            code: pc..start,
        })
    }

    /// Whether no edit has the code before a place yet.
    fn free(&self, caller: usize, pc: usize) -> bool {
        self.placed[caller].last().is_none_or(|placed| placed.code.end <= pc)
    }

    /// The arguments that stand in registers of their own, from the first on,
    /// each with the code that works it out. No other code is between them.
    fn places(&self, caller: usize, found: &Found, spread: Option<Place>, scopes: &Scopes) -> Vec<Place> {
        let after = scopes.live[found.code.end];
        let given = |register: u8| found.results.iter().any(|&(result, _)| result == register);
        let shared = scopes.shared[found.code.start];
        let count = spread.as_ref().map_or(found.arguments.len(), |place| place.index);
        let sources = || found.arguments[..count].iter().enumerate().filter_map(|(index, argument)| Some((source(argument)?, index)));
        let own = |register: u8| {
            register >= self.chunk.functions[caller].num_parameters
                && (!after.contains(register) || given(register))
                && !shared.contains(register)
                && sources().filter(|&(other, _)| other == register).count() == 1
        };
        // Locals of the caller stand below every argument.
        let local = sources().filter(|&(register, _)| !own(register)).map(|(register, _)| register).max();
        let mut candidates: Vec<(u8, usize)> = sources().filter(|&(register, _)| own(register) && Some(register) > local).collect();
        candidates.sort_unstable_by(|a, b| b.cmp(a));
        let mut places = Vec::new();
        let (mut end, mut last) = (found.code.start, count);
        if let Some(place) = spread {
            end = place.code.start;
            places.push(place);
        }
        for (register, index) in candidates {
            if index >= last {
                break;
            }
            let Some(start) = self.window(caller, end, register, scopes) else { break };
            places.push(Place {
                index,
                register,
                code: start..end,
            });
            (end, last) = (start, index);
        }
        places.reverse();
        places
    }

    /// Where the code starts that works out a register and nothing else.
    fn window(&self, caller: usize, end: usize, register: u8, scopes: &Scopes) -> Option<usize> {
        let code = &self.chunk.functions[caller].instructions;
        let higher = |registers: &Registers| registers.iter().any(|other| other >= register);
        // Nothing else it leaves behind moves along.
        if scopes.live[end].iter().any(|other| other > register) {
            return None;
        }
        let mut pc = end;
        // A call made before takes all its arguments along.
        let mut most = end;
        let before = self.placed[caller].iter().rev().skip_while(|call| call.code.start >= end);
        let mut placed = before.peekable();
        let mut steps = scopes.steps[..scopes.steps.partition_point(|step| step.pc < end)].iter().rev();
        // Whether what a call leaves open is read below and not yet made.
        let mut open = false;
        while higher(&scopes.live[pc]) || pc > most || pc == end || open {
            if end - pc > MAX_ARGUMENT_WORDS {
                return None;
            }
            if let Some(call) = placed.next_if(|placed| placed.code.end >= pc) {
                let within = call.results.iter().all(|&result| result >= register);
                if call.code.end > pc || call.results.is_empty() || !within {
                    return None;
                }
                pc = call.copy;
                most = most.min(call.code.start);
                steps = scopes.steps[..scopes.steps.partition_point(|step| step.pc < pc)].iter().rev();
                continue;
            }
            let step = steps.next()?;
            pc = step.pc;
            open = takes_open(code[pc]) || open && !leaves_open(code[pc]);
            let leaves = jump_target(code, pc).is_some_and(|target| target > end);
            if leaves
                || ends(code, pc, register)
                || step.writes.iter().any(|written| written < register)
            {
                return None;
            }
        }
        // The faster path of a builtin goes with the call it stands for.
        if let Some(step) = steps.next()
            && matches!(
                opcode(code[step.pc]),
                LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3 | LOP_FASTPCALL
            )
        {
            pc = step.pc;
        }
        // A function made on the way stays where calls put back will look for
        // it, unless it is the argument or a field of it.
        let local = self.writes(caller).made.iter().any(|made| {
            pc <= made.at && made.at < end && end < made.until
                && made.register != register && made.stored.is_none_or(|table| table < register)
        });
        if local {
            return None;
        }
        // The code runs from its start to its end, and no other way leads in.
        let from = scopes.jumps.partition_point(|&(target, _)| target <= pc);
        let mut into = scopes.jumps[from..].iter().take_while(|&&(target, _)| target <= end);
        let inside = into.all(|&(_, jump)| pc <= jump && jump < end);
        inside.then_some(pc)
    }

    /// The call itself left no line. It stands with the code that reads its
    /// result at once, or else with what comes before it.
    fn line(
        &self,
        caller: usize,
        helper: usize,
        copy: &std::ops::Range<usize>,
        own: Option<u32>,
        results: &[(u8, usize)],
    ) -> Option<u32> {
        let code = &self.chunk.functions[caller].instructions;
        let lines = &self.lines[caller];
        // A copy within the copy of another function stays part of that.
        let outer = |pc: usize| {
            self.copied(caller, pc)
                .filter(|&owner| owner != helper)
                .and(lines[pc])
        };
        let closed = self.placed[caller].last().is_some_and(|call| call.code.end == copy.start);
        let before = copy.start.checked_sub(1).filter(|_| !closed).and_then(outer);
        if before.is_some() {
            return before;
        }
        // So does one that the other function starts with. What follows may
        // have kept the last line of this copy.
        let stale = |&pc: &usize| self.copied(caller, pc) == Some(helper);
        let next = (copy.end..code.len().min(copy.end + 32)).find(|pc| !stale(pc));
        if let Some(owner) = next.and_then(|pc| self.copied(caller, pc))
            && self.candidates(caller, helper).contains(&owner)
        {
            return next.and_then(outer);
        }
        // Code of the caller may still stand on the last line of the copy.
        if self.copied(caller, copy.end).is_some() {
            return own;
        }
        let after = lines[copy.end];
        let (mut reads, mut copied) = (false, false);
        let mut pc = copy.end;
        while !reads && !copied && pc < copy.end + 16 && lines.get(pc) == Some(&after) {
            temporaries::accesses(code, pc, None, &mut |access, register| {
                if results.iter().any(|&(result, _)| result == register) {
                    reads |= access == Access::Read;
                    // An operand stands in its place already: this is a local.
                    copied |= access == Access::Copy;
                }
            });
            pc += length(code, pc);
        }
        // A copy before everything else stands below the head of its function.
        let first = self.chunk.functions[caller].line_defined as u32 + 1;
        let own = own.or_else(|| after.map(|after| after.min(first)));
        if reads { after.or(own) } else { own }
    }
}


/// Whether an operation leaves as many values as there are.
fn leaves_open(instruction: Instruction) -> bool {
    matches!(instruction, Instruction::BC { op_code: LOP_CALL | LOP_CALLFB, c: 0, .. }
        | Instruction::BC { op_code: LOP_GETVARARGS, b: 0, .. })
}

/// Whether an operation is a statement, which no argument has: it stores into
/// something else, or jumps back or out.
fn ends(code: &[Instruction], pc: usize, register: u8) -> bool {
    match code[pc] {
        Instruction::BC { op_code, b, c, .. } => match op_code {
            LOP_CALL | LOP_CALLFB => c == 1,
            LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN | LOP_SETUDATAKS => b < register,
            LOP_SETGLOBAL | LOP_SETUPVAL | LOP_RETURN | LOP_CLOSEUPVALS | LOP_PREPVARARGS => true,
            _ => false,
        },
        Instruction::AD { op_code, .. } => matches!(
            op_code,
            LOP_FORNPREP | LOP_FORNLOOP | LOP_FORGPREP | LOP_FORGPREP_INEXT | LOP_FORGPREP_NEXT | LOP_FORGLOOP | LOP_JUMPBACK
        ),
        Instruction::E { .. } => false,
    }
}
