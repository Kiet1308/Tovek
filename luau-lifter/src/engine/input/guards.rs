//! Calls that the VM replaced while the script ran. Where one place called the
//! same function again and again, Luau rewrites the caller: it asks whether the
//! register holds a closure of that function, and has a copy of the function
//! ready if so. The call as it was stands behind the copy for all others:
//!
//! ```text
//!       CMPPROTO f, number, slow
//!       the function, its results where the call leaves them
//!       JUMP behind
//! slow: CALLFB f
//! behind:
//! ```
//!
//! No source asks for the number of a function, and none needs to: the copy
//! does what the call does. So the call alone is what stood there. That is
//! proven here, by running the function and its copy side by side on the same
//! values, before anything but the call is taken out.

use crate::{
    deserializer::{chunk::Chunk, constant::Constant, function::Function},
    engine::{program::is_trampoline, ssa::operands::clobbered},
    instruction::Word,
    op_code::OpCode::{self, *},
};
use rustc_hash::FxHashMap;

/// A call the VM had put a copy beside.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Guarded {
    /// The function with the call, and the CALL or NAMECALL.
    pub caller: usize,
    pub pc: usize,
    pub callee: usize,
}

struct Guard {
    /// The CMPPROTO, and the first word that is there for it alone.
    pc: usize,
    start: usize,
    /// The call, with the NAMECALL before it.
    slow: usize,
    call: usize,
    /// What the VM calls the function: it counts all it ever loaded.
    number: u32,
    /// Of a method the object, where it was before the VM moved it.
    object: Option<u8>,
}

/// A function with copies.
struct Caller {
    id: usize,
    guards: Vec<Guard>,
    /// The code with the calls alone.
    plain: Vec<Word>,
    /// Registers that closures share.
    shared: [bool; REGISTERS],
    /// Where something jumps, and from where.
    lands: Vec<(usize, usize)>,
}

/// How much work all proofs of a chunk may take, about a word each.
const STEPS: usize = 1 << 23;

/// Take out all copies, or say which one is none.
pub(super) fn fold(chunk: &mut Chunk<'_>) -> Result<Vec<Guarded>, String> {
    let mut callers = Vec::new();
    for (id, function) in chunk.functions.iter().enumerate() {
        if function.instructions.iter().any(|word| word.code == LOP_CMPPROTO) {
            callers.push(Caller::read(chunk, id, function)?);
        }
    }
    let mut proof = Proof { chunk, callers: &callers, left: STEPS };
    let count = chunk.functions.len();
    // The numbers of a chunk follow each other, in the order of its functions.
    let mut starts: Option<Vec<usize>> = None;
    proof.each(|proof, copy| {
        let number = copy.guard.number as usize;
        match &mut starts {
            Some(starts) => starts.retain(|&start| number.checked_sub(start).is_some_and(|callee| proof.holds(copy, callee))),
            None => {
                let all = (0..count).filter_map(|callee| number.checked_sub(callee));
                starts = Some(all.filter(|&start| proof.holds(copy, number - start)).collect());
            }
        }
        starts.as_ref().is_some_and(|starts| !starts.is_empty())
    });
    let start = starts.and_then(|starts| starts.last().copied());
    // A chunk that was loaded function by function has them in another order.
    let mut known: FxHashMap<u32, usize> = FxHashMap::default();
    let mut found = Vec::new();
    let wrong = proof.each(|proof, copy| {
        let number = copy.guard.number;
        let callee = match (start, known.get(&number)) {
            (Some(start), _) => Some(number as usize - start),
            (None, Some(&callee)) => Some(callee).filter(|&callee| proof.holds(copy, callee)),
            (None, None) => (0..count).find(|&callee| proof.holds(copy, callee)),
        };
        if let Some(callee) = callee {
            known.insert(number, callee);
            found.push(Guarded { caller: copy.caller.id, pc: copy.guard.slow, callee });
        }
        callee.is_some()
    });
    if let Some((caller, pc)) = wrong {
        return Err(format!(
            "prototype {caller}, pc {pc}: the VM copied a function there that this script does not have, or the copy does something else"
        ));
    }
    for caller in callers {
        chunk.functions[caller.id].instructions = caller.plain;
    }
    found.sort_unstable_by_key(|call| (call.caller, call.pc));
    Ok(found)
}

/// Where the jump of an operation goes, over the longer jump before it.
fn target(code: &[Word], pc: usize) -> Option<usize> {
    let offset = match code[pc] {
        word if word.code == LOP_LOADB => i32::from(word.c),
        word if word.d() == -2 && pc > 0 && is_trampoline(code, pc - 1) => code[pc - 1].d() - 1,
        word => word.d(),
    };
    // Never into an operation.
    (pc + 1).checked_add_signed(offset as isize).filter(|&to| to < code.len() && (to == 0 || !code[to - 1].code.has_aux()))
}

impl Caller {
    fn read(chunk: &Chunk<'_>, id: usize, function: &Function<'_>) -> Result<Self, String> {
        let code = &function.instructions;
        let jumps = (0..code.len()).filter(|&from| jumps(code[from]));
        let mut lands: Vec<(usize, usize)> = jumps.filter_map(|from| Some((target(code, from)?, from))).collect();
        lands.sort_unstable();
        let mut guards = Vec::new();
        for pc in (0..code.len()).filter(|&pc| code[pc].code == LOP_CMPPROTO) {
            let guard = Guard::read(chunk, function, pc, &lands);
            guards.push(guard.ok_or_else(|| format!("prototype {id}, pc {pc}: a CMPPROTO without the call it stands for"))?);
        }
        let mut plain = code.clone();
        guards.iter().for_each(|guard| guard.clear(&mut plain));
        let mut shared = [false; REGISTERS];
        for capture in code.iter().filter(|word| word.code == LOP_CAPTURE && word.a == 1) {
            shared[usize::from(capture.b)] = true;
        }
        Ok(Self { id, guards, plain, shared, lands })
    }
}

impl Guard {
    fn read(chunk: &Chunk<'_>, function: &Function<'_>, pc: usize, lands: &[(usize, usize)]) -> Option<Self> {
        let code = &function.instructions;
        let word = code[pc];
        let slow = target(code, pc).filter(|&slow| slow > pc + 1)?;
        let method = matches!(code[slow].code, LOP_NAMECALL | LOP_NAMECALLUDATA);
        let call = slow + 2 * usize::from(method);
        let taken = *code.get(call)?;
        // The VM copies nothing into an open list.
        if !matches!(taken.code, LOP_CALL | LOP_CALLFB) || taken.b == 0 || taken.c == 0 || taken.a != code[slow].a {
            return None;
        }
        let start = pc - 2 * usize::from(pc > 1 && is_trampoline(code, pc - 1));
        let mut guard = Self { pc, start, slow, call, number: word.aux, object: None };
        if method {
            // The function of the object is looked up for the guard alone.
            let look = start.checked_sub(2)?;
            let key = |word: Word| Value::of(chunk, function.constants.get(word.aux as usize & 0xffff));
            if !matches!(code[look].code, LOP_GETTABLEKS | LOP_GETUDATAKS)
                || (code[look].a, code[look].b) != (word.a, code[slow].b)
                || key(code[look])? != key(code[slow])?
            {
                return None;
            }
            guard.start = look;
            // It was moved beside the function first, if it was not there.
            if let Some(&Word { code: LOP_MOVE, a, b, .. }) = look.checked_sub(1).map(|before| &code[before])
                && a == code[slow].b
            {
                guard.start = look - 1;
                guard.object = Some(b);
            }
        } else if word.a != taken.a {
            return None;
        }
        // Nothing goes past the guard into the copy, or past the lookup.
        let inside = &lands[lands.partition_point(|&(to, _)| to <= guard.start)..lands.partition_point(|&(to, _)| to < slow)];
        inside.iter().all(|&(_, from)| (pc + 1..slow).contains(&from)).then_some(guard)
    }

    /// Leave only the call.
    fn clear(&self, code: &mut [Word]) {
        code[self.start..self.slow].fill(Word::NOP);
        if let Some(object) = self.object {
            code[self.slow].b = object;
        }
    }

    /// The first word behind the call.
    fn behind(&self, code: &[Word]) -> usize {
        self.call + 1 + usize::from(code[self.call].code.has_aux())
    }
}

/// Whether an operation may go on somewhere else than behind itself. A fast
/// call only skips the plain one.
fn jumps(word: Word) -> bool {
    match word.code {
        LOP_LOADB => word.c != 0,
        LOP_JUMP | LOP_JUMPX | LOP_JUMPBACK | LOP_JUMPIF | LOP_JUMPIFNOT | LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT
        | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN
        | LOP_JUMPXEQKS | LOP_FORNPREP | LOP_FORNLOOP | LOP_FORGPREP | LOP_FORGPREP_NEXT | LOP_FORGPREP_INEXT
        | LOP_FORGLOOP | LOP_CMPPROTO => true,
        _ => false,
    }
}

/// What a register holds. Two registers with equal ones hold the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Value<'a> {
    Nil,
    Boolean(bool),
    /// By its bits.
    Number(u64),
    Text(&'a [u8]),
    Vector([u64; 4]),
    /// The closure that is being made.
    Itself,
    /// Not known, but where the number is the same it is the same value. Behind
    /// the last register of an open list: all the results of the last call.
    Some(u32),
}

impl<'a> Value<'a> {
    fn of(chunk: &Chunk<'a>, constant: Option<&Constant>) -> Option<Self> {
        Some(match *constant? {
            Constant::Nil => Self::Nil,
            Constant::Boolean(value) => Self::Boolean(value),
            Constant::Number(value) => Self::Number(value.to_bits()),
            Constant::String(name) => Self::Text(chunk.string_table.get(name.checked_sub(1)?)?),
            Constant::Vector(x, y, z, w) => Self::Vector([x, y, z, w].map(|part| f64::from(part).to_bits())),
            Constant::VectorD(x, y, z, w) => Self::Vector([x, y, z, w].map(f64::to_bits)),
            _ => return None,
        })
    }

    fn is_known(self) -> bool {
        !matches!(self, Self::Some(_) | Self::Itself)
    }

    fn number(self) -> Option<f64> {
        if let Self::Number(bits) = self { Some(f64::from_bits(bits)) } else { None }
    }

    /// Whether two constants are equal for the VM.
    fn equals(self, other: Self) -> bool {
        self.number().zip(other.number()).map_or(self == other, |(a, b)| a == b)
    }
}

/// An operand: a register, or what the operation names.
#[derive(Clone, Copy, Debug)]
enum Operand<'a> {
    Reg(u8),
    Fixed(Value<'a>),
}

/// An operation of either side in one form.
#[derive(Debug)]
struct Act<'a> {
    /// Of several operations that do one thing the plainest one.
    code: OpCode,
    /// Whatever else must be the same: counts, a function, the direction.
    detail: Vec<Value<'a>>,
    reads: Vec<Operand<'a>>,
    /// It takes an open list too.
    takes: bool,
    writes: Vec<u8>,
    /// It gives an open list from this register on.
    gives: Option<u8>,
    /// No register from here on keeps what it had.
    frees: usize,
    /// Registers a closure shares from here on.
    shares: Vec<u8>,
    /// Where it goes on; of a test first if it holds.
    ways: Vec<usize>,
}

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

const REGISTERS: usize = 256;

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
struct Copy<'c> {
    caller: &'c Caller,
    guard: &'c Guard,
    code: &'c [Word],
}

struct Proof<'c, 'a> {
    chunk: &'c Chunk<'a>,
    callers: &'c [Caller],
    left: usize,
}

impl<'c, 'a> Proof<'c, 'a> {
    /// Look at all copies, inner ones first, until one is not `right`: that one.
    fn each(&mut self, mut right: impl FnMut(&mut Self, &Copy<'_>) -> bool) -> Option<(usize, usize)> {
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
    fn holds(&mut self, copy: &Copy<'_>, callee: usize) -> bool {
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
                let state = State { open: [None, Some((*top, true))], ..State::default() };
                let act = self.shape(false, code, pc, &state)?;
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
        self.shape(ours, if ours { self.ours } else { self.theirs }, pc, state)
    }

    /// An operation of the function (`ours`) or of the caller; none if it does
    /// not belong into a copy.
    fn shape(&self, ours: bool, code: &[Word], pc: usize, state: &State<'a>) -> Option<Act<'a>> {
        let function = if ours { self.function } else { self.caller };
        let word = code[pc];
        let Word { a, b, c, aux, .. } = word;
        let reg = |reg: u8| Operand::Reg(reg);
        let constant = |at: usize| Value::of(self.chunk, function.constants.get(at)).map(Operand::Fixed);
        let count = |count: u32| Value::Number(f64::from(count).to_bits());
        let next = pc + 1 + usize::from(word.code.has_aux());
        let run = |from: u8, count: u8| -> Option<Vec<Operand<'a>>> {
            let end = from.checked_add(count)?;
            Some((from..end).map(Operand::Reg).collect())
        };
        let open = || state.open[usize::from(!ours)].map(|(top, _)| top);
        let mut act = Act {
            code: word.code,
            detail: Vec::new(),
            reads: Vec::new(),
            takes: false,
            writes: Vec::new(),
            gives: None,
            frees: REGISTERS,
            shares: Vec::new(),
            ways: vec![next],
        };
        let into = |act: &mut Act<'a>, code: OpCode, reads: Vec<Operand<'a>>| {
            act.code = code;
            act.reads = reads;
            act.writes = vec![a];
        };
        match word.code {
            LOP_GETGLOBAL => into(&mut act, LOP_GETGLOBAL, vec![constant(aux as usize)?]),
            LOP_SETGLOBAL => act.reads = vec![constant(aux as usize)?, reg(a)],
            LOP_GETIMPORT => {
                // The VM keeps what the path led to in the constant.
                if !matches!(function.constants.get(word.d() as usize)?, Constant::Import(path) if *path == aux as usize) {
                    return None;
                }
                let names = (0..aux >> 30).map(|at| constant((aux >> (20 - 10 * at)) as usize & 1023));
                into(&mut act, LOP_GETIMPORT, names.collect::<Option<_>>()?);
            }
            LOP_GETTABLE => into(&mut act, LOP_GETTABLE, vec![reg(b), reg(c)]),
            LOP_GETTABLEKS => into(&mut act, LOP_GETTABLE, vec![reg(b), constant(aux as usize)?]),
            LOP_GETUDATAKS => into(&mut act, LOP_GETTABLE, vec![reg(b), constant(aux as usize & 0xffff)?]),
            LOP_GETTABLEN => into(&mut act, LOP_GETTABLE, vec![reg(b), Operand::Fixed(count(u32::from(c) + 1))]),
            LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETUDATAKS | LOP_SETTABLEN => {
                act.code = LOP_SETTABLE;
                let key = match word.code {
                    LOP_SETTABLE => reg(c),
                    LOP_SETTABLEKS => constant(aux as usize)?,
                    LOP_SETUDATAKS => constant(aux as usize & 0xffff)?,
                    _ => Operand::Fixed(count(u32::from(c) + 1)),
                };
                act.reads = vec![reg(b), key, reg(a)];
            }
            LOP_ADD | LOP_SUB | LOP_MUL | LOP_DIV | LOP_MOD | LOP_POW | LOP_IDIV | LOP_AND | LOP_OR => {
                into(&mut act, word.code, vec![reg(b), reg(c)]);
            }
            LOP_ADDK | LOP_SUBK | LOP_MULK | LOP_DIVK | LOP_MODK | LOP_POWK | LOP_IDIVK | LOP_ANDK | LOP_ORK => {
                let plain = match word.code {
                    LOP_ADDK => LOP_ADD,
                    LOP_SUBK => LOP_SUB,
                    LOP_MULK => LOP_MUL,
                    LOP_DIVK => LOP_DIV,
                    LOP_MODK => LOP_MOD,
                    LOP_POWK => LOP_POW,
                    LOP_IDIVK => LOP_IDIV,
                    LOP_ANDK => LOP_AND,
                    _ => LOP_OR,
                };
                into(&mut act, plain, vec![reg(b), constant(usize::from(c))?]);
            }
            LOP_SUBRK | LOP_DIVRK => {
                let plain = if word.code == LOP_SUBRK { LOP_SUB } else { LOP_DIV };
                into(&mut act, plain, vec![constant(usize::from(b))?, reg(c)]);
            }
            LOP_NOT | LOP_MINUS | LOP_LENGTH => into(&mut act, word.code, vec![reg(b)]),
            LOP_CONCAT => into(&mut act, LOP_CONCAT, run(b, c.checked_sub(b)?.checked_add(1)?)?),
            LOP_NEWTABLE => {
                into(&mut act, LOP_NEWTABLE, Vec::new());
                act.detail = vec![count(b.into()), count(aux)];
            }
            LOP_DUPTABLE => {
                into(&mut act, LOP_DUPTABLE, Vec::new());
                let value = |at: usize| Value::of(self.chunk, function.constants.get(at));
                match function.constants.get(word.d() as usize)? {
                    Constant::Table(keys) => {
                        for &key in keys {
                            act.detail.extend([value(key)?, Value::Itself]);
                        }
                    }
                    Constant::TableWithConstants(fields) => {
                        for &(key, held) in fields {
                            act.detail.push(value(key)?);
                            act.detail.push(if held < 0 { Value::Itself } else { value(held as usize)? });
                        }
                    }
                    _ => return None,
                }
            }
            LOP_SETLIST => {
                act.detail = vec![count(aux)];
                act.reads = vec![reg(a)];
                act.takes = c == 0;
                act.reads.extend(run(b, if c == 0 { open()?.checked_sub(b)? } else { c - 1 })?);
            }
            LOP_NAMECALL | LOP_NAMECALLUDATA => {
                let key = if word.code == LOP_NAMECALL { aux } else { aux & 0xffff };
                into(&mut act, LOP_NAMECALL, vec![reg(b), constant(key as usize)?]);
                act.writes.push(a.checked_add(1)?);
            }
            LOP_CALL | LOP_CALLFB => {
                act.code = LOP_CALL;
                act.takes = b == 0;
                act.reads = vec![reg(a)];
                let first = a.checked_add(1)?;
                act.reads.extend(run(first, if b == 0 { open()?.checked_sub(first)? } else { b - 1 })?);
                act.gives = (c == 0).then_some(a);
                act.writes = (a..a.checked_add(c.saturating_sub(1))?).collect();
                act.frees = a.into();
            }
            LOP_NEWCLOSURE | LOP_DUPCLOSURE => {
                let child = match word.code {
                    LOP_NEWCLOSURE => *function.functions.get(word.d() as usize)?,
                    _ => match *function.constants.get(word.d() as usize)? {
                        Constant::Closure(child) => child,
                        _ => return None,
                    },
                };
                into(&mut act, word.code, Vec::new());
                act.detail = vec![count(child as u32)];
                let slots = usize::from(self.chunk.functions.get(child)?.num_upvalues);
                for capture in code.get(next..next + slots)? {
                    match *capture {
                        Word { code: LOP_CAPTURE, a: 0, b, .. } if b == a => act.reads.push(Operand::Fixed(Value::Itself)),
                        Word { code: LOP_CAPTURE, a: 0, b, .. } => act.reads.push(reg(b)),
                        Word { code: LOP_CAPTURE, a: 1, b, .. } => act.shares.push(b),
                        Word { code: LOP_CAPTURE, b, .. } => act.detail.push(count(b.into())),
                        _ => return None,
                    }
                }
                act.detail.push(count(act.shares.len() as u32));
                act.ways = vec![next + slots];
            }
            LOP_CLOSEUPVALS => act.frees = a.into(),
            LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3 | LOP_FASTPCALL => {
                act.detail = vec![count(a.into())];
                act.reads = match word.code {
                    LOP_FASTCALL1 => vec![reg(b)],
                    LOP_FASTCALL2 => vec![reg(b), reg(aux as u8)],
                    LOP_FASTCALL2K => vec![reg(b), constant(aux as usize)?],
                    LOP_FASTCALL3 => vec![reg(b), reg(aux as u8), reg((aux >> 8) as u8)],
                    LOP_FASTPCALL => vec![Operand::Fixed(count(b.into()))],
                    _ => Vec::new(),
                };
                // It is another way to do the next call.
                let call = pc + 1 + usize::from(c);
                let loads = |word: &Word| {
                    matches!(word.code, LOP_NOP | LOP_MOVE | LOP_LOADK | LOP_LOADKX | LOP_LOADN | LOP_LOADB | LOP_LOADNIL
                        | LOP_GETIMPORT | LOP_GETUPVAL | LOP_GETGLOBAL | LOP_GETTABLEKS | LOP_GETVARARGS)
                };
                if !matches!(code.get(call)?.code, LOP_CALL | LOP_CALLFB) || !code[next..call].iter().all(loads) {
                    return None;
                }
            }
            LOP_FORNPREP | LOP_FORNLOOP => {
                act.reads = run(a, 3)?;
                act.writes = (a..a + 3).collect();
                act.ways = vec![target(code, pc)?, next];
            }
            LOP_FORGPREP | LOP_FORGPREP_NEXT | LOP_FORGPREP_INEXT => {
                act.reads = run(a, 3)?;
                act.writes = (a..a + 3).collect();
                act.ways = vec![target(code, pc)?];
            }
            LOP_FORGLOOP => {
                act.detail = vec![count(aux)];
                act.reads = run(a, 3)?;
                act.frees = usize::from(a) + 3;
                act.writes = (a + 2..a.checked_add(3)?.checked_add(aux as u8)?).collect();
                act.ways = vec![target(code, pc)?, next];
            }
            LOP_JUMPIF | LOP_JUMPIFNOT => {
                act.code = LOP_JUMPIF;
                act.reads = vec![reg(a)];
                act.ways = vec![target(code, pc)?, next];
                if word.code == LOP_JUMPIFNOT {
                    act.ways.reverse();
                }
            }
            LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT => {
                act.code = match word.code {
                    LOP_JUMPIFEQ | LOP_JUMPIFNOTEQ => LOP_JUMPIFEQ,
                    LOP_JUMPIFLE | LOP_JUMPIFNOTLE => LOP_JUMPIFLE,
                    _ => LOP_JUMPIFLT,
                };
                act.reads = vec![reg(a), reg(aux as u8)];
                act.ways = vec![target(code, pc)?, next];
                if act.code != word.code {
                    act.ways.reverse();
                }
            }
            LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS => {
                act.code = LOP_JUMPIFEQ;
                let value = match word.code {
                    LOP_JUMPXEQKNIL => Operand::Fixed(Value::Nil),
                    LOP_JUMPXEQKB => Operand::Fixed(Value::Boolean(aux & 1 != 0)),
                    _ => constant(aux as usize & 0xff_ffff)?,
                };
                act.reads = vec![reg(a), value];
                act.ways = vec![target(code, pc)?, next];
                if aux >> 31 != 0 {
                    act.ways.reverse();
                }
            }
            _ => return None,
        }
        Some(act)
    }
}
