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
use rustc_hash::FxHashMap;

/// A call the VM had put a copy beside.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) struct Guarded {
    /// The function with the call, and the CALL or NAMECALL.
    pub caller: usize,
    pub pc: usize,
    pub callee: usize,
}

/// How many registers a function can have.
const REGISTERS: usize = 256;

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

/// Take out all copies, or say which one is none.
pub(super) fn fold(chunk: &mut Chunk<'_>) -> Result<Vec<Guarded>, String> {
    let mut callers = Vec::new();
    for (id, function) in chunk.functions.iter().enumerate() {
        if function.instructions.iter().any(|word| word.code == LOP_CMPPROTO) {
            callers.push(Caller::read(chunk, id, function)?);
        }
    }
    let mut proof = Proof::new(chunk, &callers);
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
}
