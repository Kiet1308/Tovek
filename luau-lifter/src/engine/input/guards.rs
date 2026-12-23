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
//! values, before anything but the call is taken out. Only of a function of
//! another script there is nothing to prove it with.

mod act;
mod proof;

use act::Value;
use crate::{
    deserializer::{chunk::Chunk, constant::Constant, function::Function},
    engine::program::is_trampoline,
    instruction::Word,
    op_code::OpCode::{self, *},
};
use proof::Proof;
use rustc_hash::{FxHashMap, FxHashSet};

/// A call the VM had put a copy beside.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Guarded {
    /// The function with the call, and the CALL or NAMECALL.
    pub caller: usize,
    pub pc: usize,
    /// None: one of another script, which the VM copies as well.
    pub callee: Option<usize>,
}

/// How many registers a function can have.
const REGISTERS: usize = 256;

/// How many words the search for loops that lost their end may look at, in all
/// functions: each is found and closed by itself, and a script has a handful.
const CUTS: usize = 1 << 26;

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

/// Take out all copies, or say which one is none of the function it is for.
pub(super) fn fold(chunk: &mut Chunk<'_>) -> Result<Vec<Guarded>, String> {
    let mut callers = Vec::new();
    for (id, function) in chunk.functions.iter().enumerate() {
        if function.instructions.iter().any(|word| word.code == LOP_CMPPROTO) {
            callers.push(Caller::read(chunk, id, function)?);
        }
    }
    let mut proof = Proof::new(chunk, &callers);
    let count = chunk.functions.len();
    let start = numbering(&mut proof, count);
    let mut known: FxHashMap<u32, Option<usize>> = FxHashMap::default();
    let mut found = Vec::new();
    let wrong = proof.each(|proof, copy| {
        let number = copy.guard.number;
        let own = start.and_then(|start| function(number, start, count));
        // Scripts have the same function where one was copied out of the other.
        let callee = *known
            .entry(number)
            .or_insert_with(|| own.into_iter().chain(0..count).find(|&callee| proof.holds(copy, callee)));
        found.push(Guarded { caller: copy.caller.id, pc: copy.guard.slow, callee });
        callee.or(own).is_none_or(|callee| proof.holds(copy, callee))
    });
    if let Some((caller, pc)) = wrong {
        return Err(format!(
            "prototype {caller}, pc {pc}: the VM copied a function there, and the copy does something else"
        ));
    }
    let mut left = CUTS;
    for Caller { id, mut plain, .. } in callers {
        while let Some(cut) = Cut::find(&plain, &mut left) {
            left = left.saturating_sub(plain.len());
            if left == 0 {
                return Err(format!("prototype {id}: too many loops that leave on their first turn"));
            }
            let words = cut.jumps.len();
            plain = cut.mend(&plain).ok_or_else(|| format!("prototype {id}: a loop too long to be closed"))?;
            found.iter_mut().filter(|call| call.caller == id && call.pc >= cut.at).for_each(|call| call.pc += words);
            // They are by word, and no word of the source is there.
            chunk.functions[id].lines = None;
        }
        chunk.functions[id].instructions = plain;
    }
    found.sort_unstable_by_key(|call| (call.caller, call.pc));
    Ok(found)
}

/// The FORNLOOP of the numeric loop with this FORNPREP. A jump to a jump was
/// sent on, so where one of the two goes tells little.
fn step(code: &[Word], head: usize, left: &mut usize) -> Option<usize> {
    let exit = target(code, head)?;
    let found = (head + 1..code.len()).take(*left).find(|&pc| {
        (code[pc].code, code[pc].a) == (LOP_FORNLOOP, code[head].a) && (target(code, pc) == Some(head + 1) || exit == pc + 1)
    });
    *left = left.saturating_sub(found.unwrap_or(code.len()) - head);
    found
}

/// The function with this number, if the ones of the chunk start there.
fn function(number: u32, start: usize, count: usize) -> Option<usize> {
    (number as usize).checked_sub(start).filter(|&callee| callee < count)
}

/// Where the numbers of the chunk start. They follow each other in the order of
/// its functions, and most copies have to agree on it: a function of another
/// script may do the same as one of these. None too if the chunk was loaded
/// function by function.
fn numbering(proof: &mut Proof<'_, '_>, count: usize) -> Option<usize> {
    let mut seen = FxHashSet::default();
    let mut starts: Vec<(usize, i32)> = Vec::new();
    proof.each(|proof, copy| {
        let number = copy.guard.number;
        if !seen.insert(number) {
            return true;
        }
        let (mut inside, mut fits) = (starts.is_empty(), false);
        for (start, votes) in &mut starts {
            if let Some(callee) = function(number, *start, count) {
                let holds = proof.holds(copy, callee);
                *votes += if holds { 1 } else { -1 };
                (inside, fits) = (true, fits | holds);
            }
        }
        if inside && !fits {
            let others = (0..count).filter_map(|callee| (number as usize).checked_sub(callee));
            let others: Vec<usize> = others.filter(|&start| starts.iter().all(|known| known.0 != start)).collect();
            starts.extend(others.into_iter().filter(|&start| proof.holds(copy, number as usize - start)).map(|start| (start, 1)));
        }
        starts.retain(|&(_, votes)| votes >= 0);
        true
    });
    starts.into_iter().max_by_key(|&(_, votes)| votes).map(|(start, _)| start)
}

/// A loop that always leaves on its first turn: the VM threw away the jumps
/// that nothing takes then, and what is left has the form of no loop.
struct Cut {
    /// Where words are missing, and which: jumps with where they went.
    at: usize,
    jumps: Vec<(OpCode, u8, usize)>,
    /// The word there goes on at the first of them.
    turns: bool,
}

impl Cut {
    /// The last one, so that a loop is whole before those around it.
    fn find(code: &[Word], left: &mut usize) -> Option<Self> {
        (0..code.len()).rev().find_map(|pc| match code[pc].code {
            LOP_FORNPREP if step(code, pc, left).is_none() => Self::step(code, pc, left),
            LOP_FORGLOOP => Self::body(code, pc),
            _ => None,
        })
    }

    /// Of a numeric loop the step is gone.
    fn step(code: &[Word], head: usize, left: &mut usize) -> Option<Self> {
        let exit = target(code, head)?;
        // Nothing in the body goes on behind it but out of the loop.
        let mut reach = head + 1;
        for pc in head + 1..code.len() {
            if jumps(code[pc]) {
                reach = reach.max(target(code, pc).filter(|&to| to != exit).unwrap_or(0));
            }
            if code[pc].code == LOP_FORNPREP {
                reach = reach.max(step(code, pc, left).unwrap_or(0));
            }
            // A loop in it that was mended before ends where this one does.
            let falls = code[pc].code == LOP_FORNLOOP && pc + 1 == exit;
            if reach <= pc && (falls || matches!(code[pc].code, LOP_JUMP | LOP_JUMPBACK | LOP_RETURN)) {
                let step = (LOP_FORNLOOP, code[head].a, head + 1);
                let leave = (LOP_JUMP, 0, exit);
                let jumps = match exit == pc + 1 {
                    true if falls => vec![leave, step],
                    true => vec![step],
                    false => vec![step, leave],
                };
                return Some(Self { at: pc + 1, jumps, turns: false });
            }
        }
        None
    }

    /// Of a generic one the body, if it was a `break` alone.
    fn body(code: &[Word], at: usize) -> Option<Self> {
        let head = code[at.checked_sub(1)?].code;
        let exit = target(code, at).filter(|&exit| exit > at)?;
        matches!(head, LOP_FORGPREP | LOP_FORGPREP_NEXT | LOP_FORGPREP_INEXT)
            .then(|| Self { at, jumps: vec![(LOP_JUMP, 0, exit)], turns: true })
    }

    /// The code with the jumps again.
    fn mend(&self, code: &[Word]) -> Option<Vec<Word>> {
        let moved = |pc: usize| pc + if pc >= self.at { self.jumps.len() } else { 0 };
        let go = |word: Word, from: usize, to: usize| {
            let [b, c] = i16::try_from(to as i64 - from as i64 - 1).ok()?.to_le_bytes();
            Some(Word { aux: word.aux, ..Word::bc(word.code, word.a, b, c) })
        };
        let mut all = Vec::with_capacity(moved(code.len()));
        for (pc, &word) in code.iter().enumerate() {
            if pc == self.at {
                for &(code, a, to) in &self.jumps {
                    all.push(go(Word::bc(code, a, 0, 0), all.len(), moved(to))?);
                }
            }
            let skips = matches!(
                word.code,
                LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3 | LOP_FASTPCALL
            );
            all.push(if skips || word.code == LOP_LOADB && word.c != 0 {
                let to = moved(pc + 1 + usize::from(word.c));
                Word { c: u8::try_from(to - moved(pc) - 1).ok()?, ..word }
            } else if word.code == LOP_JUMPX || pc > 0 && jumps(word) && is_trampoline(code, pc - 1) {
                return None;
            } else if jumps(word) {
                let to = if self.turns && pc == self.at { pc } else { moved(target(code, pc)?) };
                go(word, moved(pc), to)?
            } else {
                word
            });
        }
        Some(all)
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deserializer::{self, bytecode::Bytecode};

    fn read(bytes: &[u8]) -> Chunk<'_> {
        match deserializer::deserialize(bytes, 1) {
            Ok(Bytecode::Chunk(chunk)) => chunk,
            _ => panic!("the fixture is bytecode"),
        }
    }

    const REWRITTEN: [&[u8]; 2] = [
        include_bytes!("../../../tests/fixtures/guarded_calls.luaubc"),
        include_bytes!("../../../tests/fixtures/guarded_calls_folded.luaubc"),
    ];

    /// The words of the copies in a chunk, by function.
    fn copied(chunk: &Chunk<'_>) -> Vec<(usize, usize)> {
        let mut words = Vec::new();
        for (id, function) in chunk.functions.iter().enumerate() {
            let code = &function.instructions;
            for pc in (0..code.len()).filter(|&pc| code[pc].code == LOP_CMPPROTO) {
                words.extend((pc + 2..target(code, pc).unwrap()).map(|word| (id, word)));
            }
        }
        words
    }

    #[test]
    fn a_copy_that_does_something_else_is_no_call() {
        for bytes in REWRITTEN {
            let mut changed = 0;
            for (id, pc) in copied(&read(bytes)) {
                let mut chunk = read(bytes);
                let word = &mut chunk.functions[id].instructions[pc];
                word.code = match word.code {
                    LOP_ADD => LOP_SUB,
                    LOP_ADDK => LOP_SUBK,
                    LOP_MUL => LOP_ADD,
                    LOP_JUMPIF => LOP_JUMPIFNOT,
                    LOP_JUMPIFNOT => LOP_JUMPIF,
                    LOP_JUMPIFNOTLT => LOP_JUMPIFNOTLE,
                    LOP_JUMPIFNOTEQ => LOP_JUMPIFEQ,
                    LOP_NEWCLOSURE => LOP_DUPCLOSURE,
                    LOP_CALLFB => {
                        word.c ^= 1;
                        LOP_CALLFB
                    }
                    _ => continue,
                };
                changed += 1;
                assert!(fold(&mut chunk).is_err(), "function {id}, word {pc}");
            }
            assert!(changed > 10, "{changed}");
        }
    }

    /// The numbers say which function a copy is of. Without the others that say
    /// where they start, one that fits none may be of another script.
    #[test]
    fn a_copy_is_changed_only_if_it_is_of_a_function_here() {
        let change = |chunk: &mut Chunk<'_>, by: u32| {
            for word in chunk.functions.iter_mut().flat_map(|function| &mut function.instructions) {
                if word.code == LOP_CMPPROTO {
                    word.aux += by;
                }
            }
        };
        let callees = |chunk: &mut Chunk<'_>| fold(chunk).map(|calls| calls.iter().map(|call| call.callee).collect::<Vec<_>>());
        let own = callees(&mut read(REWRITTEN[0])).unwrap();
        assert!(own.iter().all(Option::is_some), "{own:?}");
        // The chunk was loaded after others.
        let mut later = read(REWRITTEN[0]);
        change(&mut later, 1000);
        assert_eq!(callees(&mut later).unwrap(), own);
        // Nothing here is what these are copies of.
        let mut elsewhere = read(include_bytes!("../../../tests/fixtures/guarded_calls_elsewhere.luaubc"));
        let calls = callees(&mut elsewhere).unwrap();
        assert_eq!(calls.iter().map(Option::is_some).collect::<Vec<_>>(), [true, false, false]);
    }

    /// The work a proof may take grows with the script.
    #[test]
    fn a_long_script_with_thousands_of_copies_is_read() {
        let mut chunk = read(REWRITTEN[0]);
        let (id, _) = *copied(&chunk).last().unwrap();
        let copies = fold(&mut read(REWRITTEN[0])).unwrap().iter().filter(|call| call.caller == id).count();
        let more = fold(&mut read(REWRITTEN[0])).unwrap().len();
        for _ in 0..1000 {
            chunk.functions.push(read(REWRITTEN[0]).functions.swap_remove(id));
        }
        assert_eq!(fold(&mut chunk).unwrap().len(), more + 1000 * copies);
    }

    /// A register the copy leaves with something else matters if the caller
    /// reads it later, and so does code outside that jumps into the copy.
    #[test]
    fn what_the_caller_sees_stays_the_same() {
        let bytes = REWRITTEN[0];
        let (id, first) = copied(&read(bytes))[0];
        let mut chunk = read(bytes);
        chunk.functions[id].instructions[0] = Word::bc(LOP_JUMP, 0, first as u8, 0);
        assert!(fold(&mut chunk).is_err());
        let copies = copied(&read(bytes));
        let moved = copies.iter().find(|&&(id, pc)| read(bytes).functions[id].instructions[pc].code == LOP_MOVE);
        let &(id, pc) = moved.unwrap();
        let mut chunk = read(bytes);
        chunk.functions[id].instructions[pc].a = 0;
        assert!(fold(&mut chunk).is_err());
    }

    /// Every one is closed by itself: a script with thousands of them is not
    /// the work of the VM, and would take minutes.
    #[test]
    fn loops_without_an_end_are_not_closed_by_the_thousand() {
        let fold = |count: usize| {
            let mut chunk = read(REWRITTEN[0]);
            let (id, _) = *copied(&chunk).last().unwrap();
            let code = &mut chunk.functions[id].instructions;
            for _ in 0..count {
                code.extend([Word::bc(LOP_FORNPREP, 0, 1, 0), Word::bc(LOP_RETURN, 0, 1, 0)]);
            }
            code.push(Word::bc(LOP_RETURN, 0, 1, 0));
            fold(&mut chunk).is_ok()
        };
        assert!(fold(1000));
        assert!(!fold(100_000));
    }
}
