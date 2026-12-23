//! Validate bytecode indices before any analysis follows them. Parser success
//! only proves serialization, not that register/constant/branch operands exist.
use crate::{
    classes,
    deserializer::{chunk::Chunk, constant::Constant, function::Function},
    instruction::{Instruction, Word},
    op_code::OpCode::{self, *},
};

/// The constant a DUPTABLE copies must be a table template whose keys are
/// earlier scalar constants (the loader builds constants in order) and whose
/// values are scalar constants, `nil` or no value. Luau bakes nothing else into
/// one: a nested table or a closure would be shared by every copy, which no
/// constructor spells, so such a chunk is refused here rather than by a panic
/// in the lifter.
fn template(constants: &[Constant], index: usize, names: &mut Vec<usize>) -> Result<(), &'static str> {
    let scalar = |at: usize| matches!(constants.get(at), Some(Constant::Boolean(_)
        | Constant::Number(_) | Constant::Integer(_) | Constant::String(_)
        | Constant::Vector(..) | Constant::VectorD(..)));
    let (keys, pairs) = match constants.get(index) {
        Some(Constant::Table(keys)) => (&keys[..], &[][..]),
        Some(Constant::TableWithConstants(pairs)) => (&[][..], &pairs[..]),
        Some(_) => return Err("constant is not a table template"),
        None => return Err("constant index"),
    };
    let entries = || keys.iter().map(|&key| (key, None)).chain(pairs.iter().map(|&(key, value)| (key, Some(value))));
    // The last of two with one name gives the value, but the entry is one.
    names.clear();
    names.extend(entries().filter_map(|(key, _)| match constants.get(key) {
        Some(&Constant::String(name)) => Some(name),
        _ => None,
    }));
    names.sort_unstable();
    if names.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err("template has a name twice");
    }
    for (key, value) in entries() {
        if key >= index || !scalar(key) {
            return Err("template key is not an earlier scalar constant");
        }
        if let Some(Ok(value)) = value.map(usize::try_from)
            && (value >= index || !matches!(constants[value], Constant::Nil) && !scalar(value))
        {
            return Err("template value is not an earlier scalar constant");
        }
    }
    Ok(())
}

/// Where the loop instruction at `pc` jumping by `offset` lands. A target
/// too far for the 16-bit offset is reached through a trampoline Luau emits
/// right before the instruction: `JUMP +1; JUMPX target; <instruction>`.
pub(crate) fn loop_jump_target(instructions: &[Instruction], pc: usize, offset: i16) -> usize {
    let target = ((pc + 1) as isize + offset as isize) as usize;
    let trampoline = target + 1 == pc
        && target.checked_sub(1).and_then(|skip| instructions.get(skip))
            .is_some_and(|skip| matches!(skip, Instruction::AD { op_code: LOP_JUMP, d: 1, .. }));
    match instructions.get(target) {
        Some(&Instruction::E { op_code: LOP_JUMPX, e }) if trampoline => ((target + 1) as isize + e as isize) as usize,
        _ => target,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{deserializer::function::Function, op_code::OpCode};

    fn bc(op_code: OpCode, a: u8, b: u8, c: u8) -> Instruction {
        Instruction::BC { op_code, a, b, c, aux: 0 }
    }

    fn ad(op_code: OpCode, a: u8, d: i16, aux: u32) -> Instruction {
        Instruction::AD { op_code, a, d, aux }
    }

    fn chunk(instructions: Vec<Instruction>, constants: Vec<Constant>) -> Chunk<'static> {
        let is_vararg = matches!(instructions[0], Instruction::BC { op_code: LOP_PREPVARARGS, .. });
        Chunk { version: 9, main: 0, string_table: vec![], userdata_type_names: vec![], classes: vec![], first_classes: false,
            functions: vec![Function { max_stack_size: 8, num_parameters: 0, num_upvalues: 0,
                is_vararg, flags: 0, instructions, constants, functions: vec![], line_defined: 0,
                function_name: 0, line_gap_log2: None, line_info_delta: None, abs_line_info_delta: None,
                has_debug_info: false, debug_locals: vec![], debug_upvalue_name_indices: vec![], type_info: None }] }
    }

    fn check(instructions: Vec<Instruction>, constants: Vec<Constant>) -> Result<(), String> {
        validate(&chunk(instructions, constants)).map(drop)
    }

    #[test]
    fn refuses_debugger_break_and_short_concat_before_lifting() {
        assert!(check(vec![bc(LOP_BREAK, 0, 0, 0)], vec![]).unwrap_err().contains("debugger BREAK"));
        for (b, c) in [(1, 1), (2, 1)] {
            assert!(check(vec![bc(LOP_CONCAT, 0, b, c)], vec![]).unwrap_err().contains("CONCAT register range"));
        }
        assert!(check(vec![bc(LOP_CONCAT, 0, 1, 2), bc(LOP_RETURN, 0, 2, 0)], vec![]).is_ok());
    }

    #[test]
    fn refuses_what_the_vm_takes_for_granted() {
        let ret = || bc(LOP_RETURN, 0, 1, 0);
        let refused = |chunk: &Chunk, what: &str| {
            let error = validate(chunk).err().expect("refused");
            assert!(error.contains(what), "{error}");
        };
        let mut forged = chunk(vec![ret()], vec![]);
        forged.functions[0].is_vararg = true;
        refused(&forged, "not put aside");
        forged = chunk(vec![bc(LOP_PREPVARARGS, 1, 0, 0), ret()], vec![]);
        refused(&forged, "not put aside");
        forged.functions[0].num_parameters = 1;
        assert!(validate(&forged).is_ok());
        forged = chunk(vec![ret()], vec![]);
        forged.functions[0].num_upvalues = 1;
        refused(&forged, "upvalues, which nothing gives");
        refused(&chunk(vec![bc(LOP_PREPVARARGS, 0, 0, 0), bc(LOP_GETVARARGS, 9, 0, 0), bc(LOP_RETURN, 9, 0, 0)], vec![]), "register");
        refused(&chunk(vec![Instruction::BC { op_code: LOP_NEWTABLE, a: 0, b: 0, c: 0, aux: 1 << 27 }, bc(LOP_NOP, 0, 0, 0), ret()], vec![]), "table size");
        refused(&chunk(vec![bc(LOP_ADDK, 0, 0, 0), ret()], vec![Constant::String(1)]), "number constant");
        let template = |pairs| vec![Constant::String(1), Constant::String(1), Constant::Number(1.0), Constant::TableWithConstants(pairs)];
        refused(&chunk(vec![ad(LOP_DUPTABLE, 0, 3, 0), ret()], template(vec![(0, -1), (1, 2)])), "a name twice");
        refused(&chunk(vec![ad(LOP_DUPTABLE, 0, 3, 0), ret()], template(vec![(0, 9)])), "not an earlier scalar");
    }

    #[test]
    fn refuses_nonliteral_constant_operands() {
        assert!(check(vec![ad(LOP_LOADK, 0, 0, 0)], vec![Constant::Table(vec![])])
            .unwrap_err().contains("literal constant"));
        assert!(check(vec![bc(LOP_ADDK, 0, 1, 0)], vec![Constant::Import(0)])
            .unwrap_err().contains("number constant"));
        assert!(check(vec![ad(LOP_LOADK, 0, 0, 0), bc(LOP_RETURN, 0, 2, 0)], vec![Constant::Number(1.0)]).is_ok());
    }

    /// The VM reads the constant of an import, or the path beside it.
    #[test]
    fn refuses_an_import_with_two_paths() {
        let import = |path| check(
            vec![ad(LOP_GETIMPORT, 0, 1, 1 << 30 | 9), bc(LOP_NOP, 0, 0, 0), bc(LOP_RETURN, 0, 2, 0)],
            vec![Constant::String(0), Constant::Import(path), Constant::String(0)],
        );
        // What stands behind the names is no part of it.
        assert!(import(1 << 30).is_ok());
        for other in [1 << 30 | 2 << 20, 2 << 30] {
            assert!(import(other).unwrap_err().contains("import path"));
        }
    }

    #[test]
    fn requires_one_matching_prep_per_generic_step() {
        let nop = || bc(LOP_NOP, 0, 0, 0);
        let ret = || bc(LOP_RETURN, 0, 1, 0);
        assert!(check(vec![ad(LOP_FORGPREP, 0, 0, 0), ret()], vec![])
            .unwrap_err().contains("FORGPREP/FORGLOOP pair"));
        assert!(check(vec![ad(LOP_FORGPREP, 0, 0, 0), ad(LOP_FORGLOOP, 1, 1, 1), nop(), ret()], vec![])
            .unwrap_err().contains("FORGPREP/FORGLOOP pair"));
        assert!(check(vec![ad(LOP_FORGPREP, 0, 1, 0), ad(LOP_FORGPREP, 0, 0, 0),
            ad(LOP_FORGLOOP, 0, 1, 1), nop(), ret()], vec![]).unwrap_err().contains("FORGPREP/FORGLOOP pair"));
        assert!(check(vec![ad(LOP_FORGLOOP, 0, 1, 1), nop(), ret()], vec![])
            .unwrap_err().contains("FORGLOOP without FORGPREP"));
        assert!(check(vec![ad(LOP_FORGPREP, 0, 0, 0), ad(LOP_FORGLOOP, 0, 1, 1), nop(), ret()], vec![]).is_ok());
        // Large loops use JUMP +1; JUMPX target; FORGPREP -2.
        assert!(check(vec![ad(LOP_JUMP, 0, 1, 0), Instruction::E { op_code: LOP_JUMPX, e: 1 },
            ad(LOP_FORGPREP, 0, -2, 0), ad(LOP_FORGLOOP, 0, 1, 1), nop(), ret()], vec![]).is_ok());
    }

    #[test]
    fn refuses_open_results_without_a_same_block_producer() {
        for instruction in [bc(LOP_RETURN, 0, 0, 0), bc(LOP_CALL, 0, 0, 1),
            Instruction::BC { op_code: LOP_SETLIST, a: 0, b: 1, c: 0, aux: 1 }] {
            assert!(check(vec![instruction, bc(LOP_NOP, 0, 0, 0)], vec![])
                .unwrap_err().contains("open result list"));
        }
        assert!(check(vec![bc(LOP_PREPVARARGS, 0, 0, 0), bc(LOP_GETVARARGS, 1, 0, 0), bc(LOP_CALL, 0, 0, 0), bc(LOP_RETURN, 0, 0, 0)], vec![]).is_ok());
        assert!(check(vec![bc(LOP_PREPVARARGS, 0, 0, 0), bc(LOP_GETVARARGS, 0, 0, 0), ad(LOP_JUMP, 0, 0, 0), bc(LOP_RETURN, 0, 0, 0)], vec![])
            .unwrap_err().contains("open result list"));
        assert!(check(vec![bc(LOP_GETVARARGS, 1, 0, 0), bc(LOP_RETURN, 0, 0, 0)], vec![])
            .unwrap_err().contains("open result list"));
    }

    #[test]
    fn open_calls_cannot_cross_operations_without_a_tuple_order_proof() {
        let check = |code, constants| {
            let chunk = chunk(code, constants);
            let seen = validate(&chunk).expect("structurally valid bytecode");
            admit_open_call_order(&chunk, &seen)
        };
        let names = || vec![Constant::String(0), Constant::Import(1 << 30)];
        let nop = || bc(LOP_NOP, 0, 0, 0);
        let ret = || bc(LOP_RETURN, 0, 0, 0);
        let import = || ad(LOP_GETIMPORT, 0, 1, 1 << 30);
        let import_into = |register| ad(LOP_GETIMPORT, register, 1, 1 << 30);
        for operation in [import(), bc(LOP_GETGLOBAL, 0, 0, 0),
            bc(LOP_GETTABLE, 0, 0, 1), bc(LOP_MOVE, 0, 1, 0)] {
            let aux = matches!(operation, Instruction::AD { op_code: LOP_GETIMPORT, .. }
                | Instruction::BC { op_code: LOP_GETGLOBAL, .. });
            let mut code = vec![bc(LOP_CALL, 2, 1, 0), operation];
            if aux { code.push(nop()); }
            code.extend([bc(LOP_CALL, 0, 0, 0), ret()]);
            assert!(check(code, names()).unwrap_err()
                .contains("cannot preserve open call results across an operation without a tuple-order proof"));
        }
        // Pure varargs do not run code before the intervening lookup.
        assert!(check(vec![bc(LOP_PREPVARARGS, 0, 0, 0), bc(LOP_GETVARARGS, 2, 0, 0), import(), nop(),
            bc(LOP_CALL, 0, 0, 0), ret()], names()).is_ok());
        // An adjacent native consumer retains every result, including zero or nil.
        for consumer in [bc(LOP_CALL, 0, 0, 0), ret(),
            Instruction::BC { op_code: LOP_SETLIST, a: 0, b: 1, c: 0, aux: 1 }] {
            let aux = matches!(consumer, Instruction::BC { op_code: LOP_SETLIST, .. });
            let returns = matches!(consumer, Instruction::BC { op_code: LOP_CALL, .. });
            let mut code = vec![bc(LOP_CALL, 2, 1, 0), consumer];
            if aux { code.push(nop()); }
            code.push(if returns { ret() } else { bc(LOP_RETURN, 0, 1, 0) });
            assert!(check(code, vec![]).is_ok());
        }
        assert!(check(vec![bc(LOP_CALL, 2, 1, 0), bc(LOP_CLOSEUPVALS, 0, 0, 0),
            bc(LOP_FASTCALL, 0, 0, 0), bc(LOP_CALL, 0, 0, 0), ret()], vec![]).is_ok());
        // `table.insert(t, f())`: the fallback loads only the consuming CALL's callee.
        let fallback = |target| vec![bc(LOP_CALL, 2, 1, 0), bc(LOP_FASTCALL, 52, 0, 2), import_into(target), nop(),
            bc(LOP_CALL, 0, 0, 0), ret()];
        assert!(check(fallback(0), names()).is_ok());
        assert!(check(fallback(1), names()).is_err());
        // `pcall(g, f())` is the same through FASTPCALL, and `m.max(f())` of a
        // `local m = math` loads the callee from the alias below the arguments.
        assert!(check(vec![bc(LOP_CALL, 3, 1, 0), bc(LOP_FASTPCALL, 0, 0, 2), import(), nop(),
            bc(LOP_CALL, 0, 0, 0), ret()], names()).is_ok());
        let member = |target| vec![bc(LOP_CALL, 3, 1, 0), bc(LOP_FASTCALL, 18, 0, 2),
            bc(LOP_GETTABLEKS, target, 0, 0), nop(), bc(LOP_CALL, 1, 0, 0), bc(LOP_RETURN, 1, 0, 0)];
        assert!(check(member(1), names()).is_ok());
        assert!(check(member(2), names()).is_err());
        // NAMECALL performs its lookup after the spreading argument in source too.
        assert!(check(vec![bc(LOP_CALL, 2, 1, 0), bc(LOP_NAMECALL, 0, 1, 0), nop(),
            bc(LOP_CALL, 0, 0, 0), ret()], names()).is_ok());
    }
}

/// What to look at in an operation: which of its fields are registers, as
/// masks, and whether there is more than that.
#[derive(Clone, Copy)]
struct Look {
    a: u16,
    b: u16,
    c: u16,
    words: u8,
    more: bool,
}

const LOOK: [Look; 256] = {
    let mut all = [Look { a: 0, b: 0, c: 0, words: 1, more: true }; 256];
    // With one register, with more to look at or not.
    let one = [
        LOP_LOADK, LOP_DUPCLOSURE, LOP_DUPTABLE, LOP_LOADKX, LOP_GETIMPORT, LOP_NEWCLOSURE, LOP_JUMPIFEQ, LOP_JUMPIFLE,
        LOP_JUMPIFLT, LOP_JUMPIFNOTEQ, LOP_JUMPIFNOTLE, LOP_JUMPIFNOTLT, LOP_JUMPXEQKN, LOP_JUMPXEQKS, LOP_JUMPIF,
        LOP_JUMPIFNOT, LOP_JUMPXEQKNIL, LOP_JUMPXEQKB, LOP_CMPPROTO, LOP_NEWTABLE, LOP_LOADB, LOP_GETUPVAL, LOP_SETUPVAL,
        LOP_GETGLOBAL, LOP_SETGLOBAL, LOP_CALL, LOP_CALLFB, LOP_NATIVECALL, LOP_SETLIST, LOP_LOADN, LOP_LOADNIL,
    ];
    let two = [
        LOP_GETTABLEKS, LOP_SETTABLEKS, LOP_GETUDATAKS, LOP_SETUDATAKS, LOP_ADDK, LOP_SUBK, LOP_MULK, LOP_DIVK, LOP_MODK,
        LOP_POWK, LOP_IDIVK, LOP_ANDK, LOP_ORK, LOP_MOVE, LOP_NOT, LOP_MINUS, LOP_LENGTH, LOP_GETTABLEN, LOP_SETTABLEN,
    ];
    let three = [
        LOP_CONCAT, LOP_GETTABLE, LOP_SETTABLE, LOP_ADD, LOP_SUB, LOP_MUL, LOP_DIV, LOP_MOD, LOP_POW, LOP_AND, LOP_OR,
        LOP_IDIV,
    ];
    let nothing_more = [
        LOP_LOADN, LOP_LOADNIL, LOP_MOVE, LOP_NOT, LOP_MINUS, LOP_LENGTH, LOP_GETTABLEN, LOP_SETTABLEN, LOP_GETTABLE,
        LOP_SETTABLE, LOP_ADD, LOP_SUB, LOP_MUL, LOP_DIV, LOP_MOD, LOP_POW, LOP_AND, LOP_OR, LOP_IDIV, LOP_NOP, LOP_COVERAGE,
        LOP_FASTCALL, LOP_FASTCALL1, LOP_FASTCALL2, LOP_FASTCALL2K, LOP_FASTCALL3, LOP_FASTPCALL,
    ];
    let mut at = 0;
    while at < one.len() {
        all[one[at] as usize].a = u16::MAX;
        at += 1;
    }
    at = 0;
    while at < two.len() {
        all[two[at] as usize].a = u16::MAX;
        all[two[at] as usize].b = u16::MAX;
        at += 1;
    }
    at = 0;
    while at < three.len() {
        all[three[at] as usize].a = u16::MAX;
        all[three[at] as usize].b = u16::MAX;
        all[three[at] as usize].c = u16::MAX;
        at += 1;
    }
    at = 0;
    while at < nothing_more.len() {
        all[nothing_more[at] as usize].more = false;
        at += 1;
    }
    at = 0;
    while at < 128 {
        all[at].words = 1 + (crate::op_code::AUX >> at & 1) as u8;
        at += 1;
    }
    all
};

/// What a function has, for the checks that few need.
#[derive(Clone, Copy, Default)]
pub(crate) struct Seen {
    /// The set of its operations.
    pub ops: u128,
    /// An operation takes or gives as many values as there are.
    opens: bool,
    /// A method has a name no source calls it by.
    pub odd_method: bool,
}

impl Seen {
    pub fn any(self, of: u128) -> bool {
        self.ops & of != 0
    }
}

/// A set of operations, for [`Seen::any`].
pub(crate) const fn set(codes: &[OpCode]) -> u128 {
    let (mut set, mut at) = (0, 0);
    while at < codes.len() {
        set |= 1 << codes[at] as u8;
        at += 1;
    }
    set
}

const GENERIC: u128 = set(&[LOP_FORGPREP, LOP_FORGPREP_INEXT, LOP_FORGPREP_NEXT, LOP_FORGLOOP]);

/// The words the operations start at.
pub(crate) fn starts(code: &[Instruction]) -> impl Iterator<Item = usize> {
    let mut next = 0;
    std::iter::from_fn(move || {
        let pc = next;
        next += usize::from(LOOK[Word::from(*code.get(pc)?).code as usize].words);
        Some(pc)
    })
}

/// Words that belong to the one at `pc`: nothing may jump there.
struct Whole {
    pc: usize,
    words: std::ops::Range<usize>,
}

/// One function, and storage that goes from one to the next.
struct Checker<'c> {
    chunk: &'c Chunk<'c>,
    id: usize,
    function: &'c Function,
    /// How many registers it has.
    size: usize,
    /// By word, a bit: something jumps there.
    targets: Vec<u64>,
    whole: Vec<Whole>,
    /// Behind the captures of the last closure.
    captured: usize,
    /// Behind the methods of the last class.
    declared: usize,
    names: Vec<usize>,
}

pub(crate) fn validate(chunk: &Chunk) -> Result<Vec<Seen>, String> {
    let Some(first) = chunk.functions.first() else { return Ok(Vec::new()) };
    if chunk.functions[chunk.main].num_upvalues != 0 {
        return Err("the main function has upvalues, which nothing gives it".into());
    }
    let (targets, whole, names) = (Vec::new(), Vec::new(), Vec::new());
    let mut checker = Checker { chunk, id: 0, function: first, size: 0, targets, whole, captured: 0, declared: 0, names };
    chunk.functions.iter().enumerate().map(|(id, function)| {
        (checker.id, checker.function, checker.size) = (id, function, usize::from(function.max_stack_size));
        checker.check()
    }).collect()
}

impl<'c> Checker<'c> {
    #[cold]
    fn error(&self, pc: usize, what: &str) -> String {
        format!("prototype {}, pc {pc}: invalid {what}", self.id)
    }

    fn check(&mut self) -> Result<Seen, String> {
        let (id, function) = (self.id, self.function);
        let code = &function.instructions[..];
        if code.is_empty() {
            return Err(format!("prototype {id}: empty instruction stream"));
        }
        if function.num_parameters > function.max_stack_size {
            return Err(format!("prototype {id}: parameters exceed register stack"));
        }
        let prepared = matches!(code[0], Instruction::BC { op_code: LOP_PREPVARARGS, a, .. } if a == function.num_parameters);
        if function.is_vararg != prepared {
            return Err(format!("prototype {id}: a `...` that is not put aside"));
        }
        self.targets.clear();
        self.targets.resize(code.len() / 64 + 1, 0);
        self.whole.clear();
        (self.captured, self.declared) = (0, 0);
        let size = u16::from(function.max_stack_size);
        let mut seen = Seen::default();
        let mut pc = 0;
        while pc < code.len() {
            let word = Word::from(code[pc]);
            let look = LOOK[word.code as usize];
            seen.ops |= 1 << word.code as u8;
            // Counted from one, so that none is 0.
            let highest = ((u16::from(word.a) + 1) & look.a).max((u16::from(word.b) + 1) & look.b).max((u16::from(word.c) + 1) & look.c);
            if highest > size {
                return Err(self.error(pc, "register"));
            }
            if look.more {
                seen.opens |= self.more(code, pc, word)?;
                seen.odd_method |= matches!(word.code, LOP_NAMECALL | LOP_NAMECALLUDATA) && !self.spells_method(word);
            }
            pc += usize::from(look.words);
        }
        if pc != code.len() {
            return Err(format!("prototype {id}: missing AUX at {}", pc - 2));
        }
        for whole in &self.whole {
            if whole.words.clone().any(|at| self.is_target(at)) {
                let method = matches!(code[whole.pc], Instruction::BC { .. });
                return Err(self.error(whole.pc, if method { "method call" } else { "closure capture list" }));
            }
        }
        if seen.any(GENERIC) {
            self.generic_loops(code)?;
        }
        if seen.opens {
            self.open_lists(code)?;
        }
        for value in &function.constants {
            match value {
                Constant::String(index) if *index > self.chunk.string_table.len() => {
                    return Err(format!("prototype {id}: invalid string index"));
                }
                Constant::Closure(index) if *index >= self.chunk.functions.len() => {
                    return Err(format!("prototype {id}: invalid closure index"));
                }
                _ => {}
            }
        }
        Ok(seen)
    }

    /// NAMECALLUDATA keeps a userdata atom in the high half of its key.
    fn spells_method(&self, word: Word) -> bool {
        let key = if word.code == LOP_NAMECALLUDATA { word.aux & 0xffff } else { word.aux };
        match self.function.constants[key as usize] {
            Constant::String(name) => {
                let name = name.checked_sub(1).and_then(|name| self.chunk.string_table.get(name));
                name.is_some_and(|name| crate::engine::is_name(name))
            }
            _ => false,
        }
    }

    fn is_target(&self, pc: usize) -> bool {
        self.targets[pc / 64] >> (pc % 64) & 1 != 0
    }

    /// Something jumps from `pc` by `offset`: not into the second word of an
    /// operation. Such a word is a NOP, so what is in front of it tells.
    fn target(&mut self, code: &[Instruction], pc: usize, offset: i32) -> Result<(), String> {
        match (pc + 1).checked_add_signed(offset as isize) {
            Some(to) if to < code.len() && (to == 0 || !Word::from(code[to - 1]).code.has_aux()) => {
                self.targets[to / 64] |= 1 << (to % 64);
                Ok(())
            }
            _ => Err(self.error(pc, "jump target")),
        }
    }

    fn register(&self, pc: usize, index: usize) -> Result<(), String> {
        if index < self.size { Ok(()) } else { Err(self.error(pc, "register")) }
    }

    fn constant(&self, pc: usize, index: usize) -> Result<&'c Constant, String> {
        self.function.constants.get(index).ok_or_else(|| self.error(pc, "constant index"))
    }

    fn string(&self, pc: usize, index: usize) -> Result<(), String> {
        match self.constant(pc, index)? {
            Constant::String(_) => Ok(()),
            _ => Err(self.error(pc, "string constant")),
        }
    }

    fn literal(&self, pc: usize, index: usize) -> Result<(), String> {
        match self.constant(pc, index)? {
            Constant::Nil | Constant::Boolean(_) | Constant::Number(_) | Constant::Integer(_) | Constant::String(_)
            | Constant::Vector(..) | Constant::VectorD(..) => Ok(()),
            _ => Err(self.error(pc, "literal constant")),
        }
    }

    /// Arithmetic takes the bits of its constant for a number.
    fn number(&self, pc: usize, index: usize) -> Result<(), String> {
        match self.constant(pc, index)? {
            Constant::Number(_) => Ok(()),
            _ => Err(self.error(pc, "number constant")),
        }
    }

    /// All but the plain registers. Tells whether it takes or gives a list
    /// without an end.
    fn more(&mut self, code: &[Instruction], pc: usize, word: Word) -> Result<bool, String> {
        let (a, b, c, d) = (usize::from(word.a), usize::from(word.b), usize::from(word.c), word.d);
        let aux = word.aux as usize;
        match word.code {
            LOP_JUMP | LOP_JUMPBACK | LOP_JUMPX | LOP_JUMPIF | LOP_JUMPIFNOT | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB => {
                self.target(code, pc, d)?;
            }
            // Which prototype a function has is nothing a source can ask.
            LOP_CMPPROTO => return Err(self.error(pc, "operation: unsupported runtime opcode CMPPROTO")),
            LOP_LOADK => self.literal(pc, d as usize)?,
            LOP_LOADKX => self.literal(pc, aux)?,
            LOP_GETTABLEKS | LOP_SETTABLEKS | LOP_GETGLOBAL | LOP_SETGLOBAL => self.string(pc, aux)?,
            LOP_GETUDATAKS | LOP_SETUDATAKS => self.string(pc, aux & 0xffff)?,
            LOP_CALL | LOP_CALLFB | LOP_NATIVECALL => {
                if b > 1 {
                    self.register(pc, a + b - 1)?;
                }
                if c > 1 {
                    self.register(pc, a + c - 2)?;
                }
                return Ok(b == 0 || c == 0);
            }
            LOP_NAMECALL | LOP_NAMECALLUDATA => {
                self.register(pc, a + 1)?;
                self.register(pc, b)?;
                self.string(pc, if word.code == LOP_NAMECALLUDATA { aux & 0xffff } else { aux })?;
                // The lifter reads it with the CALL that uses it, and a closure
                // with its captures, as one. Compilers always emit them intact.
                match code.get(pc + 2) {
                    Some(Instruction::BC { op_code: LOP_CALL | LOP_CALLFB, a, .. }) if *a == word.a => {}
                    _ => return Err(self.error(pc, "method call")),
                }
                self.whole.push(Whole { pc, words: pc + 2..pc + 3 });
            }
            LOP_GETIMPORT => {
                let count = word.aux >> 30;
                // The VM looks at the one or the other. Below the names Roblox has
                // bits that mean nothing.
                let names = |path: usize| path as u32 >> (30 - 10 * count);
                let same = matches!(self.constant(pc, d as usize)?, &Constant::Import(path) if names(path) == names(aux));
                if count == 0 || !same {
                    return Err(self.error(pc, "import path"));
                }
                for index in 0..count {
                    self.string(pc, (word.aux >> (20 - index * 10) & 1023) as usize)?;
                }
            }
            LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT => {
                self.register(pc, aux)?;
                self.target(code, pc, d)?;
            }
            LOP_JUMPXEQKN | LOP_JUMPXEQKS => {
                match (word.code, self.constant(pc, aux & 0xff_ffff)?) {
                    (LOP_JUMPXEQKN, Constant::Number(_)) | (LOP_JUMPXEQKS, Constant::String(_)) => {}
                    _ => return Err(self.error(pc, "comparison constant")),
                }
                self.target(code, pc, d)?;
            }
            LOP_NEWCLOSURE | LOP_DUPCLOSURE => {
                let child = if word.code == LOP_NEWCLOSURE {
                    Some(*self.function.functions.get(d as usize).ok_or_else(|| self.error(pc, "child prototype"))?)
                } else {
                    match self.constant(pc, d as usize)? {
                        &Constant::Closure(child) => Some(child),
                        _ => None,
                    }
                };
                let child = child.and_then(|child| self.chunk.functions.get(child));
                let child = child.ok_or_else(|| self.error(pc, "closure prototype"))?;
                let captures = pc + 1..pc + 1 + usize::from(child.num_upvalues);
                let intact = code.get(captures.clone()).is_some_and(|words| {
                    words.iter().all(|word| matches!(word, Instruction::BC { op_code: LOP_CAPTURE, .. }))
                });
                if !intact {
                    return Err(self.error(pc, "closure capture list"));
                }
                self.captured = captures.end;
                self.whole.push(Whole { pc, words: captures });
            }
            LOP_CAPTURE => {
                match a {
                    0 | 1 => self.register(pc, b)?,
                    2 if b < usize::from(self.function.num_upvalues) => {}
                    _ => return Err(self.error(pc, "capture operand")),
                }
                if pc >= self.captured {
                    return Err(self.error(pc, "capture outside a closure"));
                }
            }
            LOP_LOADB => {
                if c != 0 {
                    self.target(code, pc, c as i32)?;
                }
            }
            LOP_RETURN | LOP_GETVARARGS => {
                // An open list may start above the last register.
                if b == 0 && a > self.size {
                    return Err(self.error(pc, "register"));
                }
                if b > 1 {
                    self.register(pc, a + b - 2)?;
                }
                return Ok(b == 0 || word.code == LOP_GETVARARGS);
            }
            LOP_SETLIST => {
                if aux == 0 {
                    return Err(self.error(pc, "SETLIST index (must be positive)"));
                }
                if c > 1 {
                    self.register(pc, b + c - 2)?;
                }
                return Ok(c == 0);
            }
            LOP_GETUPVAL | LOP_SETUPVAL => {
                if b >= usize::from(self.function.num_upvalues) {
                    return Err(self.error(pc, "upvalue"));
                }
            }
            LOP_CLOSEUPVALS => {
                if a > self.size {
                    return Err(self.error(pc, "close register"));
                }
            }
            // The VM raises an error instead of making a larger one.
            LOP_NEWTABLE => {
                if b > 27 || aux > 1 << 26 {
                    return Err(self.error(pc, "table size"));
                }
            }
            LOP_DUPTABLE => {
                template(&self.function.constants, d as usize, &mut self.names)
                    .map_err(|what| format!("prototype {}, pc {pc}: DUPTABLE {what}", self.id))?;
            }
            LOP_ADDK | LOP_SUBK | LOP_MULK | LOP_DIVK | LOP_MODK | LOP_POWK | LOP_IDIVK => self.number(pc, c)?,
            LOP_SUBRK | LOP_DIVRK => {
                self.register(pc, a)?;
                self.number(pc, b)?;
                self.register(pc, c)?;
            }
            LOP_ANDK | LOP_ORK => self.literal(pc, c)?,
            LOP_CONCAT => {
                if b >= c {
                    return Err(self.error(pc, "CONCAT register range (requires at least two values)"));
                }
            }
            LOP_FORNPREP | LOP_FORNLOOP | LOP_FORGPREP | LOP_FORGPREP_INEXT | LOP_FORGPREP_NEXT => {
                self.register(pc, a + 2)?;
                self.target(code, pc, d)?;
            }
            LOP_FORGLOOP => {
                if aux & 255 == 0 {
                    return Err(self.error(pc, "generic-for result count"));
                }
                self.register(pc, a + 2 + (aux & 255))?;
                self.target(code, pc, d)?;
            }
            LOP_NEWCLASS => {
                let end = classes::declaration(self.chunk, self.function, pc).map_err(|what| format!("prototype {}, pc {pc}: {what}", self.id))?;
                self.declared = end;
                self.whole.push(Whole { pc, words: pc + 2..end });
            }
            // One for each method, right behind what makes the class.
            LOP_NEWCLASSMEMBER => {
                if pc >= self.declared {
                    return Err(self.error(pc, "class member outside of its class"));
                }
            }
            LOP_CONSTRUCT => {
                self.register(pc, a)?;
                self.register(pc, b)?;
                template(&self.function.constants, aux, &mut self.names)
                    .map_err(|what| format!("prototype {}, pc {pc}: CONSTRUCT {what}", self.id))?;
            }
            LOP_FINCONSTRUCT => {
                match code.get(pc + 1) {
                    Some(&Instruction::BC { op_code: LOP_CALL, a: callee, b: 2, .. }) if usize::from(callee) + 1 == a && c == 0 => {}
                    _ => return Err(self.error(pc, "constructor call")),
                }
                self.whole.push(Whole { pc, words: pc + 1..pc + 2 });
            }
            LOP_GETPRIVATEFIELD | LOP_SETPRIVATEFIELD => {
                self.register(pc, a)?;
                self.register(pc, b)?;
                if c >= usize::from(self.function.num_upvalues) || aux >> if word.code == LOP_GETPRIVATEFIELD { 10 } else { 8 } != 0 {
                    return Err(self.error(pc, "private member"));
                }
                if aux & classes::NAMECALL != 0 {
                    self.register(pc, a + 1)?;
                    match code.get(pc + 2) {
                        Some(Instruction::BC { op_code: LOP_CALL | LOP_CALLFB, a, .. }) if *a == word.a => {}
                        _ => return Err(self.error(pc, "method call")),
                    }
                    self.whole.push(Whole { pc, words: pc + 2..pc + 3 });
                }
            }
            LOP_PREPVARARGS if pc != 0 => return Err(self.error(pc, "PREPVARARGS")),
            LOP_BREAK => return Err(self.error(pc, "debugger BREAK (original instruction unavailable)")),
            _ => {}
        }
        Ok(false)
    }

    /// One header for each step of a generic loop, by the rule for longer jumps
    /// that the lifter has.
    fn generic_loops(&self, code: &[Instruction]) -> Result<(), String> {
        let mut paired = vec![false; code.len()];
        for pc in starts(code) {
            if let Instruction::AD { op_code: LOP_FORGPREP | LOP_FORGPREP_INEXT | LOP_FORGPREP_NEXT, a, d, .. } = code[pc] {
                let step = loop_jump_target(code, pc, d);
                let of = |base: u8| {
                    base == a && !paired[step] && (step == 0 || !Word::from(code[step - 1]).code.has_aux())
                };
                match code.get(step) {
                    Some(&Instruction::AD { op_code: LOP_FORGLOOP, a: base, .. }) if of(base) => paired[step] = true,
                    _ => return Err(self.error(pc, "FORGPREP/FORGLOOP pair")),
                }
            }
        }
        for pc in starts(code) {
            if matches!(code[pc], Instruction::AD { op_code: LOP_FORGLOOP, .. }) && !paired[pc] {
                return Err(format!("prototype {}, pc {pc}: FORGLOOP without FORGPREP", self.id));
            }
        }
        Ok(())
    }

    /// An open result list belongs to one basic block. Lifting consumes it as a
    /// single expression; a branch cannot supply it from another path.
    fn open_lists(&self, code: &[Instruction]) -> Result<(), String> {
        let mut top = None;
        for pc in starts(code) {
            if self.is_target(pc) {
                top = None;
            }
            let error = || self.error(pc, "open result list");
            match code[pc] {
                Instruction::BC { op_code: LOP_CALL | LOP_CALLFB, a, b, c, .. } => {
                    if b == 0 && !top.take().is_some_and(|base| base > a) {
                        return Err(error());
                    }
                    if c == 0 {
                        top = Some(a);
                    }
                }
                Instruction::BC { op_code: LOP_GETVARARGS, a, b, .. } => {
                    if !self.function.is_vararg {
                        return Err(error());
                    }
                    if b == 0 {
                        top = Some(a);
                    }
                }
                Instruction::BC { op_code: LOP_RETURN, a, b, .. } => {
                    if b == 0 && !top.take().is_some_and(|base| base >= a) {
                        return Err(error());
                    }
                    top = None;
                }
                Instruction::BC { op_code: LOP_SETLIST, b, c: 0, .. } => {
                    if !top.take().is_some_and(|base| base >= b) {
                        return Err(error());
                    }
                }
                Instruction::BC { op_code: LOP_LOADB, c, .. } if c != 0 => top = None,
                Instruction::AD { op_code: LOP_JUMP | LOP_JUMPBACK | LOP_JUMPIF | LOP_JUMPIFNOT
                    | LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE
                    | LOP_JUMPIFNOTLT | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS
                    | LOP_FORNPREP | LOP_FORNLOOP | LOP_FORGPREP | LOP_FORGPREP_INEXT | LOP_FORGPREP_NEXT
                    | LOP_FORGLOOP, .. } | Instruction::E { op_code: LOP_JUMPX, .. } => top = None,
                _ => {}
            }
        }
        Ok(())
    }
}

/// The open-argument CALL of a `FASTCALL` or `FASTPCALL` at `pc` whose
/// fallback only loads that CALL's callee: GETIMPORT, MOVE or GETUPVAL (an
/// alias), GETTABLEKS of a library alias (`local m = math`), or GETGLOBAL then
/// GETTABLEKS past 1023 constants. C is the offset to that CALL.
fn fastcall_fallback_consumer(code: &[Instruction], pc: usize) -> Option<usize> {
    let Instruction::BC { op_code: LOP_FASTCALL | LOP_FASTPCALL, c, .. } = code[pc] else { return None };
    let consumer = pc + 1 + usize::from(c);
    let Some(&Instruction::BC { op_code: LOP_CALL, a: callee, b: 0, .. }) = code.get(consumer) else { return None };
    let mut at = pc + 1;
    while at < consumer {
        let loads_callee = match code[at] {
            Instruction::AD { op_code: LOP_GETIMPORT, a, .. } | Instruction::BC { op_code: LOP_GETGLOBAL | LOP_MOVE | LOP_GETUPVAL, a, .. } => a == callee,
            // The table is an alias below the arguments or the callee's own register.
            Instruction::BC { op_code: LOP_GETTABLEKS, a, b, .. } => a == callee && b <= callee,
            _ => false,
        };
        if !loads_callee { return None; }
        let (Instruction::BC { op_code, .. } | Instruction::AD { op_code, .. } | Instruction::E { op_code, .. }) = code[at];
        at += 1 + usize::from(op_code.has_aux());
    }
    (at == consumer).then_some(consumer)
}

/// Reject valid instruction sequences whose deferred open tuple has no proved
/// source spelling. `seen` is what [`validate`] saw, which must run first.
pub(crate) fn admit_open_call_order(chunk: &Chunk, seen: &[Seen]) -> Result<(), String> {
    for (id, function) in chunk.functions.iter().enumerate().filter(|&(id, _)| seen[id].opens) {
        let code = &function.instructions;
        let mut open_call = false;
        let mut pc = 0;
        while pc < code.len() {
            // `table.insert(t, f())` compiles to FASTCALL, then the fallback's
            // callee load, then the consuming CALL: the source's own order.
            if open_call && let Some(consumer) = fastcall_fallback_consumer(code, pc) {
                pc = consumer;
            }
            if open_call {
                let native_consumer = matches!(code[pc],
                    Instruction::BC { op_code: LOP_CALL | LOP_CALLFB | LOP_RETURN, b: 0, .. }
                    | Instruction::BC { op_code: LOP_SETLIST, c: 0, .. });
                let method_consumer = matches!(code[pc],
                    Instruction::BC { op_code: LOP_NAMECALL | LOP_NAMECALLUDATA, .. })
                    && matches!(code.get(pc + 2), Some(Instruction::BC { op_code: LOP_CALL | LOP_CALLFB, b: 0, .. }));
                let inert = matches!(code[pc],
                    Instruction::BC { op_code: LOP_NOP | LOP_NATIVECALL | LOP_CLOSEUPVALS
                        | LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K
                        | LOP_FASTCALL3 | LOP_FASTPCALL, .. }
                    | Instruction::E { op_code: LOP_COVERAGE, .. });
                // A pending call is emitted at its consumer; moving it across a
                // lookup changes effects, while a scalar snapshot loses tuple arity.
                // shortcut: register writes also stop recovery, until a bounded operand proof admits them.
                if !native_consumer && !method_consumer && !inert {
                    return Err(format!("prototype {id}, pc {pc}: cannot preserve open call results across an operation without a tuple-order proof"));
                }
            }
            let op = match code[pc] {
                Instruction::BC { op_code, .. } | Instruction::AD { op_code, .. }
                | Instruction::E { op_code, .. } => op_code,
            };
            match code[pc] {
                Instruction::BC { op_code: LOP_CALL | LOP_CALLFB, b, c, .. } => {
                    if b == 0 { open_call = false; }
                    if c == 0 { open_call = true; }
                }
                Instruction::BC { op_code: LOP_GETVARARGS, b: 0, .. }
                | Instruction::BC { op_code: LOP_RETURN, .. }
                | Instruction::BC { op_code: LOP_SETLIST, c: 0, .. } => open_call = false,
                _ => {}
            }
            pc += 1 + usize::from(op.has_aux());
        }
    }
    Ok(())
}
