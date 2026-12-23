//! Whether a copy does what the function does: both run side by side, operation
//! by operation, on what is known of the values in their registers.

use super::{
    act::{Act, Operand, Value},
    *,
};
use crate::engine::ssa::operands::clobbered;

/// What both sides know at one place.
#[derive(Clone, Default, PartialEq, Eq)]
struct State<'a> {
    /// The registers of the function, behind them its extra arguments.
    ours: Vec<Value<'a>>,
    /// The registers of the caller, and what they would hold without the copy.
    theirs: Vec<Value<'a>>,
    kept: Vec<Value<'a>>,
    /// The open list of each side: its first register, and all of the last call
    /// or the extra arguments.
    open: [Option<(u8, bool)>; 2],
    /// Registers of both sides that closures share.
    shared: Vec<(u8, u8)>,
    /// The next number for a value.
    next: u32,
}

impl<'a> State<'a> {
    fn fresh(&mut self) -> Value<'a> {
        self.next += 1;
        Value::Some(self.next - 1)
    }

    /// Give the values numbers in the order of the registers, so that states
    /// that know the same are the same. `other`: keep only what both know.
    fn meet(&self, other: &Self) -> Option<Self> {
        if self.open != other.open {
            return None;
        }
        // On some way a closure shares it.
        let mut shared = [&self.shared[..], &other.shared].concat();
        shared.sort_unstable();
        shared.dedup();
        if shared.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return None;
        }
        let mut numbers: FxHashMap<(Value<'a>, Value<'a>), u32> = FxHashMap::default();
        let mut both = |(&a, &b): (&Value<'a>, &Value<'a>)| {
            if a == b && a.is_known() {
                return a;
            }
            let next = numbers.len() as u32;
            Value::Some(*numbers.entry((a, b)).or_insert(next))
        };
        let ours = self.ours.iter().zip(&other.ours).map(&mut both).collect();
        let theirs = self.theirs.iter().zip(&other.theirs).map(&mut both).collect();
        let kept = self.kept.iter().zip(&other.kept).map(&mut both).collect();
        let next = numbers.len() as u32;
        Some(Self { ours, theirs, kept, open: self.open, shared, next })
    }
}

/// A copy, and the code around it: the copies inside it are calls again.
pub(super) struct Copy<'c> {
    pub caller: &'c Caller,
    pub guard: &'c Guard,
    code: &'c [Word],
}

pub(super) struct Proof<'c, 'a> {
    chunk: &'c Chunk<'a>,
    callers: &'c [Caller],
    left: usize,
}

/// How much work all proofs of a chunk may take for a word of it, about a word
/// each: a copy costs what the function and the rest of its caller do.
const STEPS: usize = 1 << 9;

impl<'c, 'a> Proof<'c, 'a> {
    pub fn new(chunk: &'c Chunk<'a>, callers: &'c [Caller]) -> Self {
        let words: usize = chunk.functions.iter().map(|function| function.instructions.len()).sum();
        Self { chunk, callers, left: words.max(1 << 14) * STEPS }
    }

    /// Look at all copies, inner ones first, until one is not `right`: that one.
    pub fn each(&mut self, mut right: impl FnMut(&mut Self, &Copy<'_>) -> bool) -> Option<(usize, usize)> {
        for caller in self.callers {
            let mut code = self.chunk.functions[caller.id].instructions.clone();
            for guard in caller.guards.iter().rev() {
                if !right(self, &Copy { caller, guard, code: &code }) {
                    return Some((caller.id, guard.pc));
                }
                guard.clear(&mut code);
            }
        }
        None
    }

    /// Whether a copy does what the call of a function does.
    pub fn holds(&mut self, copy: &Copy<'_>, callee: usize) -> bool {
        let Some(function) = self.chunk.functions.get(callee) else { return false };
        // The VM copies no function with upvalues, nor a function into itself.
        if function.num_upvalues != 0 || callee == copy.caller.id {
            return false;
        }
        let plain = self.callers.binary_search_by_key(&callee, |caller| caller.id);
        let sides = Sides {
            chunk: self.chunk,
            function,
            caller: &self.chunk.functions[copy.caller.id],
            ours: plain.map_or(&function.instructions, |at| &self.callers[at].plain),
            theirs: copy.code,
            shared: &copy.caller.shared,
            base: copy.code[copy.guard.call].a,
            lands: &copy.caller.lands,
            guard: copy.guard,
        };
        sides.agree(&mut self.left).is_some()
    }
}

/// Where both sides go on, and what is known there.
type Ways<'a> = Vec<((usize, usize), State<'a>)>;

/// So many registers from one on.
fn span(from: u8, count: usize) -> std::ops::Range<usize> {
    usize::from(from)..(usize::from(from) + count).min(REGISTERS)
}

struct Sides<'c, 'a> {
    chunk: &'c Chunk<'a>,
    function: &'c Function<'a>,
    caller: &'c Function<'a>,
    ours: &'c [Word],
    theirs: &'c [Word],
    /// Registers of the caller that closures share: any call may store there.
    shared: &'c [bool; REGISTERS],
    /// The register of the function that is called.
    base: u8,
    lands: &'c [(usize, usize)],
    guard: &'c Guard,
}

impl<'a> Sides<'_, 'a> {
    /// Run both sides from every place with the least that is known there.
    fn agree(&self, left: &mut usize) -> Option<()> {
        let mut seen: FxHashMap<(usize, usize), State<'a>> = FxHashMap::default();
        let mut waiting = vec![((0, self.guard.pc + 2), self.start()?)];
        while let Some((at, state)) = waiting.pop() {
            for (to, state) in self.run(at, state, left)? {
                let met = seen.get(&to).unwrap_or(&state).meet(&state)?;
                if seen.get(&to) != Some(&met) {
                    seen.insert(to, met.clone());
                    waiting.push((to, met));
                }
            }
        }
        Some(())
    }

    /// The arguments are in their registers.
    fn start(&self) -> Option<State<'a>> {
        let call = self.theirs[self.guard.call];
        let given = usize::from(call.b) - 1;
        let first = usize::from(call.a) + 1;
        let parameters = usize::from(self.function.num_parameters);
        let mut theirs: Vec<Value<'a>> = (0..REGISTERS as u32).map(Value::Some).collect();
        for reg in first..first + given {
            if let Some(value) = self.loaded(reg) {
                *theirs.get_mut(reg)? = value;
            }
        }
        let mut ours: Vec<Value<'a>> = (REGISTERS as u32..2 * REGISTERS as u32).map(Value::Some).collect();
        for (at, slot) in ours[..parameters].iter_mut().enumerate() {
            *slot = if at < given { *theirs.get(first + at)? } else { Value::Nil };
        }
        if self.function.is_vararg && given > parameters {
            ours.extend_from_slice(theirs.get(first + parameters..first + given)?);
        }
        let kept = theirs[..usize::from(self.base)].to_vec();
        Some(State { ours, theirs, kept, open: [None; 2], shared: Vec::new(), next: 2 * REGISTERS as u32 })
    }

    /// The constant an argument is, if it is loaded above the guard: the VM
    /// works with it in the copy.
    fn loaded(&self, reg: usize) -> Option<Value<'a>> {
        let above = |pc: usize| {
            let (first, count) = clobbered(self.theirs[pc]);
            let call = matches!(self.theirs[pc].code, LOP_CALL | LOP_CALLFB) && usize::from(first) <= reg;
            call || (usize::from(first)..usize::from(first) + usize::from(count)).contains(&reg)
        };
        let load = (0..self.guard.start).rev().find(|&pc| above(pc))?;
        let word = self.theirs[load];
        let constant = |at: usize| Value::of(self.chunk, self.caller.constants.get(at));
        let value = match word.code {
            LOP_LOADNIL => Value::Nil,
            LOP_LOADB if word.c == 0 => Value::Boolean(word.b != 0),
            LOP_LOADN => Value::Number(f64::from(word.d()).to_bits()),
            LOP_LOADK => constant(word.d() as usize)?,
            LOP_LOADKX => constant(word.aux as usize)?,
            _ => return None,
        };
        // Every way to the guard goes through the load.
        let lands = &self.lands[self.lands.partition_point(|&(to, _)| to <= load)..];
        let mut lands = lands.iter().take_while(|&&(to, _)| to <= self.guard.start);
        lands.all(|&(_, from)| (load..self.guard.start).contains(&from)).then_some(value)
    }

    /// Do operation by operation on both sides, up to one that goes on at
    /// several places: to those.
    fn run(&self, (mut our, mut their): (usize, usize), mut state: State<'a>, left: &mut usize) -> Option<Ways<'a>> {
        loop {
            our = self.quiet(true, our, &mut state, left)?;
            their = self.quiet(false, their, &mut state, left)?;
            *left = left.checked_sub(32)?;
            let word = *self.ours.get(our)?;
            if word.code == LOP_RETURN {
                return self.leaves(word, their, &state, left).then(Vec::new);
            }
            let act = self.act(true, our, &state)?;
            let there = if self.in_copy(their) { self.act(false, their, &state) } else { None };
            match there.filter(|there| self.same(&act, there, &state)) {
                Some(there) if act.ways.len() == 1 => {
                    self.both(&act, &there, &mut state)?;
                    (our, their) = (act.ways[0], there.ways[0]);
                }
                Some(there) => {
                    self.both(&act, &there, &mut state)?;
                    return Some(act.ways.iter().zip(&there.ways).map(|(&our, &their)| ((our, their), state.clone())).collect());
                }
                // The VM did it when it made the copy.
                None => our = self.folded(&act, &mut state)?,
            }
        }
    }

    fn in_copy(&self, pc: usize) -> bool {
        (self.guard.pc + 2..self.guard.slow).contains(&pc)
    }

    /// Run what only moves values, loads constants or goes on somewhere else.
    fn quiet(&self, ours: bool, mut pc: usize, state: &mut State<'a>, left: &mut usize) -> Option<usize> {
        while ours || self.in_copy(pc) {
            *left = left.checked_sub(1)?;
            match self.quiet_word(ours, pc, state)? {
                Some(next) => pc = next,
                None => break,
            }
        }
        Some(pc)
    }

    /// The word behind such an operation, none if it is another one.
    fn quiet_word(&self, ours: bool, pc: usize, state: &mut State<'a>) -> Option<Option<usize>> {
        let (code, function) = if ours { (self.ours, self.function) } else { (self.theirs, self.caller) };
        let word = *code.get(pc)?;
        let value = match word.code {
            LOP_NOP | LOP_COVERAGE => return Some(Some(pc + 1)),
            LOP_PREPVARARGS if ours => return Some(Some(pc + 1)),
            LOP_JUMP | LOP_JUMPX | LOP_JUMPBACK => return Some(Some(target(code, pc)?)),
            LOP_GETVARARGS if ours => {
                if word.b == 0 {
                    state.open[0] = Some((word.a, false));
                }
                for at in 0..usize::from(word.b.saturating_sub(1)) {
                    let given = state.ours.get(REGISTERS + at).copied();
                    *state.ours[..REGISTERS].get_mut(usize::from(word.a) + at)? = given.unwrap_or(Value::Nil);
                }
                return Some(Some(pc + 1));
            }
            LOP_MOVE if ours => state.ours[usize::from(word.b)],
            LOP_MOVE => state.theirs[usize::from(word.b)],
            LOP_LOADNIL => Value::Nil,
            LOP_LOADB => Value::Boolean(word.b != 0),
            LOP_LOADN => Value::Number(f64::from(word.d()).to_bits()),
            LOP_LOADK => Value::of(self.chunk, function.constants.get(word.d() as usize))?,
            LOP_LOADKX => Value::of(self.chunk, function.constants.get(word.aux as usize))?,
            _ => return Some(None),
        };
        if ours {
            state.ours[usize::from(word.a)] = value;
        } else {
            state.theirs[usize::from(word.a)] = value;
        }
        Some(Some(if word.code == LOP_LOADB { target(code, pc)? } else { pc + 1 + usize::from(word.code.has_aux()) }))
    }

    /// Whether two operations are one, on the same values.
    fn same(&self, act: &Act<'a>, there: &Act<'a>, state: &State<'a>) -> bool {
        let of = |act: &Act<'a>, registers: &[Value<'a>]| -> Vec<Value<'a>> {
            act.reads.iter().map(|&read| match read {
                Operand::Reg(reg) => registers[usize::from(reg)],
                Operand::Fixed(value) => value,
            }).collect()
        };
        let mut reads = [of(act, &state.ours), of(there, &state.theirs)];
        // The extra arguments of the function are arguments like others.
        let mut rest = [false; 2];
        for (side, act) in [act, there].into_iter().enumerate() {
            if act.takes {
                let Some((_, call)) = state.open[side] else { return false };
                rest[side] = call;
                if !call {
                    reads[side].extend_from_slice(&state.ours[REGISTERS..]);
                }
            }
        }
        let [ours, mut theirs] = reads;
        // `2 + x` was turned round to have the constant in the operation.
        if ours != theirs && matches!(act.code, LOP_ADD | LOP_MUL) && ours.first().is_some_and(|first| first.is_known()) {
            theirs.reverse();
        }
        act.code == there.code
            && act.detail == there.detail
            && ours == theirs
            && rest[0] == rest[1]
            && (act.writes.len(), act.gives.is_some(), act.shares.len(), act.ways.len())
                == (there.writes.len(), there.gives.is_some(), there.shares.len(), there.ways.len())
            // What closures share is up to date on both sides.
            && state.shared.iter().all(|&(our, their)| state.ours[usize::from(our)] == state.theirs[usize::from(their)])
    }

    /// Do an operation on both sides.
    fn both(&self, act: &Act<'a>, there: &Act<'a>, state: &mut State<'a>) -> Option<()> {
        if act.code == LOP_CLOSEUPVALS {
            // The same variables end, and none of the caller.
            let ends: Vec<(bool, bool)> =
                state.shared.iter().map(|&(our, their)| (usize::from(our) >= act.frees, usize::from(their) >= there.frees)).collect();
            if ends.iter().any(|&(our, their)| our != their) || there.frees <= usize::from(self.base) {
                return None;
            }
            state.shared.retain(|&(our, _)| usize::from(our) < act.frees);
            return Some(());
        }
        // Any code may run, and store into variables that closures share.
        for at in 0..state.shared.len() {
            let (our, their) = state.shared[at];
            let value = state.fresh();
            state.ours[usize::from(our)] = value;
            state.theirs[usize::from(their)] = value;
        }
        for reg in (0..usize::from(self.base)).filter(|&reg| self.shared[reg]) {
            if state.theirs[reg] != state.kept[reg] {
                return None;
            }
            state.kept[reg] = state.fresh();
            state.theirs[reg] = state.kept[reg];
        }
        let object = (act.code == LOP_NAMECALL).then(|| match act.reads[0] {
            Operand::Reg(reg) => state.ours[usize::from(reg)],
            Operand::Fixed(value) => value,
        });
        for at in act.frees..REGISTERS {
            state.ours[at] = state.fresh();
        }
        for at in there.frees..REGISTERS {
            state.theirs[at] = state.fresh();
        }
        for (at, (&our, &their)) in act.writes.iter().zip(&there.writes).enumerate() {
            let value = object.filter(|_| at == 1).unwrap_or_else(|| state.fresh());
            state.ours[usize::from(our)] = value;
            state.theirs[usize::from(their)] = value;
        }
        if act.takes || act.gives.is_some() {
            state.open = [act.gives.map(|reg| (reg, true)), there.gives.map(|reg| (reg, true))];
        }
        for (&our, &their) in act.shares.iter().zip(&there.shares) {
            if state.ours[usize::from(our)] != state.theirs[usize::from(their)] {
                return None;
            }
            match state.shared.iter().find(|pair| pair.0 == our || pair.1 == their) {
                Some(&pair) if pair != (our, their) => return None,
                Some(_) => {}
                None => state.shared.push((our, their)),
            }
        }
        Some(())
    }

    /// An operation the VM worked out when it made the copy, as it does it:
    /// where the function goes on.
    fn folded(&self, act: &Act<'a>, state: &mut State<'a>) -> Option<usize> {
        let of = |read: Option<&Operand<'a>>| match *read? {
            Operand::Reg(reg) => Some(state.ours[usize::from(reg)]),
            Operand::Fixed(value) => Some(value),
        };
        let (first, second) = (of(act.reads.first()), of(act.reads.get(1)));
        // An empty list into a table.
        if act.code == LOP_SETLIST && act.takes && act.reads.len() == 1 && state.open[0]?.1 == false {
            state.open[0] = None;
            return (state.ours.len() == REGISTERS).then(|| act.ways[0]);
        }
        // Nothing is shared, so nothing ends.
        if act.code == LOP_CLOSEUPVALS {
            return state.shared.iter().all(|&(our, _)| usize::from(our) < act.frees).then(|| act.ways[0]);
        }
        let first = first?;
        if act.code == LOP_JUMPIF {
            let holds = first.is_known().then(|| !matches!(first, Value::Nil | Value::Boolean(false)))?;
            return Some(act.ways[usize::from(!holds)]);
        }
        let second = second?;
        if first.is_known() && second.is_known() {
            let compare = |numbers: fn(f64, f64) -> bool, texts: fn(&[u8], &[u8]) -> bool| match (first, second) {
                (Value::Number(a), Value::Number(b)) => Some(numbers(f64::from_bits(a), f64::from_bits(b))),
                (Value::Text(a), Value::Text(b)) => Some(texts(a, b)),
                _ => None,
            };
            let holds = match act.code {
                LOP_JUMPIFEQ => Some(first.equals(second)),
                LOP_JUMPIFLT => compare(|a, b| a < b, |a, b| a < b),
                LOP_JUMPIFLE => compare(|a, b| a <= b, |a, b| a <= b),
                _ => None,
            };
            if let Some(holds) = holds {
                return Some(act.ways[usize::from(!holds)]);
            }
        }
        let value = match (first.number(), second.number()) {
            (Some(a), Some(b)) => Value::Number(match act.code {
                LOP_ADD => a + b,
                LOP_SUB => a - b,
                LOP_MUL => a * b,
                LOP_DIV => a / b,
                LOP_MOD => a - (a / b).floor() * b,
                LOP_POW => a.powf(b),
                LOP_IDIV => (a / b).floor(),
                _ => return None,
            }.to_bits()),
            // The VM takes the other operand for a number.
            (None, Some(0.0)) if matches!(act.code, LOP_ADD | LOP_SUB) => first,
            (Some(0.0), None) if act.code == LOP_ADD => second,
            (None, Some(0.0)) | (Some(0.0), None) if act.code == LOP_MUL => Value::Number(0),
            (None, Some(0.0)) if act.code == LOP_POW => Value::Number(1f64.to_bits()),
            (None, Some(1.0)) if matches!(act.code, LOP_MUL | LOP_POW | LOP_DIV) => first,
            (Some(1.0), None) if act.code == LOP_MUL => second,
            _ => return None,
        };
        let &[reg] = &act.writes[..] else { return None };
        state.ours[usize::from(reg)] = value;
        Some(act.ways[0])
    }

    /// Whether the caller goes on as behind the call, once the function has
    /// returned: every register it still reads holds what the call would leave.
    /// What only moves values there may have been written once more for the copy.
    fn leaves(&self, word: Word, their: usize, state: &State<'a>, left: &mut usize) -> bool {
        if word.b == 0 || !state.shared.is_empty() {
            return false;
        }
        let (base, given) = (usize::from(self.base), usize::from(word.b) - 1);
        let taken = usize::from(self.theirs[self.guard.call].c) - 1;
        // As if the call had run.
        let mut called = state.clone();
        for reg in 0..REGISTERS {
            called.theirs[reg] = match reg.checked_sub(base) {
                None => state.kept[reg],
                Some(at) if at < taken.min(given) => state.ours[usize::from(word.a) + at],
                Some(at) if at < taken => Value::Nil,
                _ => called.fresh(),
            };
        }
        let mut pc = self.guard.behind(self.theirs);
        loop {
            // A jump to a RETURN may be that RETURN.
            let same = |&there: &Word| there.code == LOP_RETURN && there == self.theirs[their];
            if pc == their || self.theirs.get(pc).is_some_and(same) {
                let wrong: Vec<bool> = called.theirs.iter().zip(&state.theirs).map(|(a, b)| a != b).collect();
                return !(0..base).any(|reg| wrong[reg] && self.shared[reg]) && !self.reads_later(pc, wrong, left);
            }
            match self.quiet_word(false, pc, &mut called) {
                Some(Some(next)) if *left > 0 => (pc, *left) = (next, *left - 1),
                _ => return false,
            }
        }
    }

    /// Whether the caller reads one of these registers behind the call before
    /// it writes it, from an operation on.
    fn reads_later(&self, pc: usize, wrong: Vec<bool>, left: &mut usize) -> bool {
        let mut seen: FxHashMap<usize, Vec<bool>> = FxHashMap::default();
        let mut waiting = vec![(pc, wrong)];
        while let Some((mut pc, mut wrong)) = waiting.pop() {
            // Where the open list ends that the next operation takes.
            let mut top = 0;
            loop {
                let Some(rest) = left.checked_sub(4) else { return true };
                *left = rest;
                let Some(ways) = self.read(pc, &mut wrong, &mut top) else { return true };
                if let &[next] = &ways[..]
                    && next > pc
                {
                    pc = next;
                    continue;
                }
                for to in ways {
                    match seen.get_mut(&to) {
                        Some(before) if wrong.iter().zip(&*before).all(|(&wrong, &before)| before || !wrong) => continue,
                        Some(before) => before.iter_mut().zip(&wrong).for_each(|(before, &wrong)| *before |= wrong),
                        None => drop(seen.insert(to, wrong.clone())),
                    }
                    waiting.push((to, seen[&to].clone()));
                }
                break;
            }
        }
        false
    }

    /// Where the caller goes on from an operation that reads no `wrong`
    /// register; what it writes is right again.
    fn read(&self, pc: usize, wrong: &mut [bool], top: &mut u8) -> Option<Vec<usize>> {
        let code = self.theirs;
        let word = *code.get(pc)?;
        let behind = pc + 1 + usize::from(word.code.has_aux());
        let count = |count: u8| usize::from(count.saturating_sub(1));
        let (read, write) = match word.code {
            LOP_NOP | LOP_COVERAGE | LOP_PREPVARARGS | LOP_CLOSEUPVALS => (0..0, 0..0),
            LOP_JUMP | LOP_JUMPX | LOP_JUMPBACK => return Some(vec![target(code, pc)?]),
            LOP_LOADNIL | LOP_LOADB | LOP_LOADN | LOP_LOADK | LOP_LOADKX | LOP_GETUPVAL => (0..0, span(word.a, 1)),
            LOP_MOVE => (span(word.b, 1), span(word.a, 1)),
            LOP_SETUPVAL | LOP_CMPPROTO => (span(word.a, 1), 0..0),
            LOP_GETVARARGS => {
                *top = word.a;
                (0..0, span(word.a, count(word.b)))
            }
            LOP_RETURN if word.b == 0 => (usize::from(word.a)..usize::from(word.a.max(*top)), 0..0),
            LOP_RETURN => (span(word.a, count(word.b)), 0..0),
            _ => {
                let act = Act::read(self.chunk, self.caller, code, pc, Some(*top))?;
                *top = act.gives.unwrap_or(*top);
                let of = |read: &Operand<'_>| matches!(*read, Operand::Reg(reg) if wrong[usize::from(reg)]);
                if act.reads.iter().any(of) || act.shares.iter().any(|&reg| wrong[usize::from(reg)]) {
                    return None;
                }
                act.writes.iter().for_each(|&reg| wrong[usize::from(reg)] = false);
                return Some(act.ways);
            }
        };
        if wrong[read].contains(&true) {
            return None;
        }
        wrong[write].fill(false);
        Some(match word.code {
            LOP_RETURN => Vec::new(),
            // One around this one.
            LOP_CMPPROTO => vec![target(code, pc)?, behind],
            LOP_LOADB => vec![target(code, pc)?],
            _ => vec![behind],
        })
    }

    fn act(&self, ours: bool, pc: usize, state: &State<'a>) -> Option<Act<'a>> {
        let (code, function) = if ours { (self.ours, self.function) } else { (self.theirs, self.caller) };
        Act::read(self.chunk, function, code, pc, state.open[usize::from(!ours)].map(|(top, _)| top))
    }
}
