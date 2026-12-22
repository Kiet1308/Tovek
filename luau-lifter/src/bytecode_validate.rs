//! Validate bytecode indices before any analysis follows them. Parser success
//! only proves serialization, not that register/constant/branch operands exist.
use crate::{
    deserializer::{chunk::Chunk, constant::Constant},
    instruction::Instruction,
    op_code::OpCode::*,
};

/// The constant a DUPTABLE copies must be a table template whose keys are
/// earlier scalar constants (the loader builds constants in order) and whose
/// values are scalar constants, `nil` or no value. Luau bakes nothing else into
/// one: a nested table or a closure would be shared by every copy, which no
/// constructor spells, so such a chunk is refused here rather than by a panic
/// in the lifter.
fn template(id: usize, pc: usize, constants: &[Constant], index: usize) -> Result<(), String> {
    let scalar = |at: usize| matches!(constants.get(at), Some(Constant::Boolean(_)
        | Constant::Number(_) | Constant::Integer(_) | Constant::String(_)
        | Constant::Vector(..) | Constant::VectorD(..)));
    let error = |what: &str| format!("prototype {id}, pc {pc}: DUPTABLE {what}");
    let keys: Vec<(usize, Option<i32>)> = match constants.get(index) {
        Some(Constant::Table(keys)) => keys.iter().map(|&key| (key, None)).collect(),
        Some(Constant::TableWithConstants(pairs)) => pairs.iter().map(|&(key, value)| (key, Some(value))).collect(),
        Some(_) => return Err(error("constant is not a table template")),
        None => return Err(error("constant index")),
    };
    // The last of two with one name gives the value, but the entry is one.
    let mut names: Vec<usize> = keys.iter().filter_map(|&(key, _)| match constants.get(key) {
        Some(&Constant::String(name)) => Some(name),
        _ => None,
    }).collect();
    names.sort_unstable();
    if names.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(error("template has a name twice"));
    }
    for (key, value) in keys {
        if key >= index || !scalar(key) {
            return Err(error("template key is not an earlier scalar constant"));
        }
        if let Some(Ok(value)) = value.map(usize::try_from)
            && (value >= index || !matches!(constants[value], Constant::Nil) && !scalar(value))
        {
            return Err(error("template value is not an earlier scalar constant"));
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
        Chunk { version: 9, main: 0, string_table: vec![], userdata_type_names: vec![],
            functions: vec![Function { max_stack_size: 8, num_parameters: 0, num_upvalues: 0,
                is_vararg, flags: 0, instructions, constants, functions: vec![], line_defined: 0,
                function_name: 0, line_gap_log2: None, line_info_delta: None, abs_line_info_delta: None,
                has_debug_info: false, debug_locals: vec![], debug_upvalue_name_indices: vec![], type_info: None }] }
    }

    fn check(instructions: Vec<Instruction>, constants: Vec<Constant>) -> Result<(), String> {
        validate(&chunk(instructions, constants))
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
            let error = validate(chunk).unwrap_err();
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
            validate(&chunk).expect("structurally valid bytecode");
            admit_open_call_order(&chunk)
        };
        let nop = || bc(LOP_NOP, 0, 0, 0);
        let ret = || bc(LOP_RETURN, 0, 0, 0);
        let import = || ad(LOP_GETIMPORT, 0, 0, 1 << 30);
        let import_into = |register| ad(LOP_GETIMPORT, register, 0, 1 << 30);
        for operation in [import(), bc(LOP_GETGLOBAL, 0, 0, 0),
            bc(LOP_GETTABLE, 0, 0, 1), bc(LOP_MOVE, 0, 1, 0)] {
            let aux = matches!(operation, Instruction::AD { op_code: LOP_GETIMPORT, .. }
                | Instruction::BC { op_code: LOP_GETGLOBAL, .. });
            let mut code = vec![bc(LOP_CALL, 2, 1, 0), operation];
            if aux { code.push(nop()); }
            code.extend([bc(LOP_CALL, 0, 0, 0), ret()]);
            assert!(check(code, vec![Constant::String(0)]).unwrap_err()
                .contains("cannot preserve open call results across an operation without a tuple-order proof"));
        }
        // Pure varargs do not run code before the intervening lookup.
        assert!(check(vec![bc(LOP_PREPVARARGS, 0, 0, 0), bc(LOP_GETVARARGS, 2, 0, 0), import(), nop(),
            bc(LOP_CALL, 0, 0, 0), ret()], vec![Constant::String(0)]).is_ok());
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
        assert!(check(fallback(0), vec![Constant::String(0)]).is_ok());
        assert!(check(fallback(1), vec![Constant::String(0)]).is_err());
        // `pcall(g, f())` is the same through FASTPCALL, and `m.max(f())` of a
        // `local m = math` loads the callee from the alias below the arguments.
        assert!(check(vec![bc(LOP_CALL, 3, 1, 0), bc(LOP_FASTPCALL, 0, 0, 2), import(), nop(),
            bc(LOP_CALL, 0, 0, 0), ret()], vec![Constant::String(0)]).is_ok());
        let member = |target| vec![bc(LOP_CALL, 3, 1, 0), bc(LOP_FASTCALL, 18, 0, 2),
            bc(LOP_GETTABLEKS, target, 0, 0), nop(), bc(LOP_CALL, 1, 0, 0), bc(LOP_RETURN, 1, 0, 0)];
        assert!(check(member(1), vec![Constant::String(0)]).is_ok());
        assert!(check(member(2), vec![Constant::String(0)]).is_err());
        // NAMECALL performs its lookup after the spreading argument in source too.
        assert!(check(vec![bc(LOP_CALL, 2, 1, 0), bc(LOP_NAMECALL, 0, 1, 0), nop(),
            bc(LOP_CALL, 0, 0, 0), ret()], vec![Constant::String(0)]).is_ok());
    }
}

pub(crate) fn validate(chunk: &Chunk) -> Result<(), String> {
    if chunk.functions[chunk.main].num_upvalues != 0 {
        return Err("the main function has upvalues, which nothing gives it".into());
    }
    for (id, function) in chunk.functions.iter().enumerate() {
        let code = &function.instructions;
        if code.is_empty() {
            return Err(format!("prototype {id}: empty instruction stream"));
        }
        let mut starts = vec![true; code.len()];
        let (mut generic_loops, mut units) = (false, false);
        let mut pc = 0;
        while pc < code.len() {
            let op = match code[pc] {
                Instruction::BC { op_code, .. }
                | Instruction::AD { op_code, .. }
                | Instruction::E { op_code, .. } => op_code,
            };
            generic_loops |= matches!(op, LOP_FORGPREP | LOP_FORGPREP_INEXT | LOP_FORGPREP_NEXT | LOP_FORGLOOP);
            units |= matches!(op, LOP_NEWCLOSURE | LOP_DUPCLOSURE | LOP_CAPTURE | LOP_NAMECALL | LOP_NAMECALLUDATA);
            if op.has_aux() {
                let slot = starts
                    .get_mut(pc + 1)
                    .ok_or_else(|| format!("prototype {id}: missing AUX at {pc}"))?;
                *slot = false;
                pc += 2;
            } else {
                pc += 1;
            }
        }
        if function.num_parameters > function.max_stack_size {
            return Err(format!("prototype {id}: parameters exceed register stack"));
        }
        let prepared = matches!(code[0], Instruction::BC { op_code: LOP_PREPVARARGS, a, .. } if a == function.num_parameters);
        if function.is_vararg != prepared {
            return Err(format!("prototype {id}: a `...` that is not put aside"));
        }
        // Branch destinations, for instruction groups that must not be entered midway.
        let mut targets = vec![false; code.len()];
        for (pc, instruction) in code.iter().enumerate().filter(|(pc, _)| starts[*pc]) {
            let error = |what: &str| format!("prototype {id}, pc {pc}: invalid {what}");
            let reg = |index: usize| {
                if index < usize::from(function.max_stack_size) {
                    Ok(())
                } else {
                    Err(error("register"))
                }
            };
            let constant = |index: usize| {
                function
                    .constants
                    .get(index)
                    .ok_or_else(|| error("constant index"))
            };
            let string = |index: usize| match constant(index)? {
                Constant::String(_) => Ok(()),
                _ => Err(error("string constant")),
            };
            let literal = |index: usize| match constant(index)? {
                Constant::Nil | Constant::Boolean(_) | Constant::Number(_)
                | Constant::Integer(_) | Constant::String(_) | Constant::Vector(..)
                | Constant::VectorD(..) => Ok(()),
                _ => Err(error("literal constant")),
            };
            // Arithmetic takes the bits of its constant for a number.
            let number = |index: usize| match constant(index)? {
                Constant::Number(_) => Ok(()),
                _ => Err(error("number constant")),
            };
            let mut target = |offset: isize| match (pc + 1).checked_add_signed(offset) {
                Some(to) if starts.get(to) == Some(&true) => {
                    targets[to] = true;
                    Ok(())
                }
                _ => Err(error("jump target")),
            };
            match *instruction {
                Instruction::E {
                    op_code: LOP_JUMPX,
                    e,
                } => target(e as isize)?,
                Instruction::E { .. } => {}
                Instruction::AD { op_code, a, d, aux } => {
                    let a = usize::from(a);
                    match op_code {
                        LOP_JUMP | LOP_JUMPBACK => target(d as isize)?,
                        LOP_LOADN => reg(a)?,
                        LOP_LOADK => {
                            reg(a)?;
                            literal(d as usize)?;
                        }
                        LOP_DUPCLOSURE => {
                            reg(a)?;
                            constant(d as usize)?;
                        }
                        LOP_DUPTABLE => {
                            reg(a)?;
                            template(id, pc, &function.constants, d as usize)?;
                        }
                        LOP_LOADKX => {
                            reg(a)?;
                            literal(aux as usize)?;
                        }
                        LOP_GETIMPORT => {
                            reg(a)?;
                            constant(d as usize)?;
                            let count = aux >> 30;
                            if count == 0 {
                                return Err(error("import path"));
                            }
                            for index in 0..count {
                                string(((aux >> (20 - index * 10)) & 1023) as usize)?;
                            }
                        }
                        LOP_NEWCLOSURE => {
                            reg(a)?;
                            function
                                .functions
                                .get(d as usize)
                                .ok_or_else(|| error("child prototype"))?;
                        }
                        LOP_FORNPREP | LOP_FORNLOOP | LOP_FORGPREP | LOP_FORGPREP_INEXT
                        | LOP_FORGPREP_NEXT => {
                            reg(a + 2)?;
                            target(d as isize)?;
                        }
                        LOP_FORGLOOP => {
                            let count = (aux & 255) as usize;
                            if count == 0 {
                                return Err(error("generic-for result count"));
                            }
                            reg(a + 2 + count)?;
                            target(d as isize)?;
                        }
                        LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT | LOP_JUMPIFNOTEQ
                        | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT => {
                            reg(a)?;
                            reg(aux as usize)?;
                            target(d as isize)?;
                        }
                        LOP_JUMPXEQKN | LOP_JUMPXEQKS => {
                            reg(a)?;
                            match (op_code, constant((aux & 0xffffff) as usize)?) {
                                (LOP_JUMPXEQKN, Constant::Number(_))
                                | (LOP_JUMPXEQKS, Constant::String(_)) => {}
                                _ => return Err(error("comparison constant")),
                            }
                            target(d as isize)?;
                        }
                        LOP_JUMPIF | LOP_JUMPIFNOT | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB
                        | LOP_CMPPROTO => {
                            reg(a)?;
                            target(d as isize)?;
                        }
                        _ => {}
                    }
                }
                Instruction::BC {
                    op_code,
                    a,
                    b,
                    c,
                    aux,
                } => {
                    let (a, b, c) = (usize::from(a), usize::from(b), usize::from(c));
                    match op_code {
                        LOP_BREAK => return Err(error("debugger BREAK (original instruction unavailable)")),
                        LOP_PREPVARARGS if pc != 0 => return Err(error("PREPVARARGS")),
                        LOP_NOP | LOP_PREPVARARGS | LOP_FASTCALL | LOP_FASTCALL1
                        | LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3 | LOP_FASTPCALL => {}
                        LOP_NEWCLASSMEMBER => {
                            reg(a)?;
                            reg(c)?;
                            string(aux as usize)?;
                        }
                        LOP_LOADNIL => reg(a)?,
                        LOP_NEWTABLE => {
                            reg(a)?;
                            // The VM raises an error instead of making a larger one.
                            if b > 27 || aux > 1 << 26 {
                                return Err(error("table size"));
                            }
                        }
                        LOP_LOADKX => {
                            reg(a)?;
                            literal(aux as usize)?;
                        }
                        LOP_LOADB => {
                            reg(a)?;
                            if c != 0 {
                                target(c as isize)?;
                            }
                        }
                        LOP_CLOSEUPVALS => {
                            if a > usize::from(function.max_stack_size) {
                                return Err(error("close register"));
                            }
                        }
                        LOP_GETUPVAL | LOP_SETUPVAL => {
                            reg(a)?;
                            if b >= usize::from(function.num_upvalues) {
                                return Err(error("upvalue"));
                            }
                        }
                        LOP_CAPTURE => match a {
                            0 | 1 => reg(b)?,
                            2 if b < usize::from(function.num_upvalues) => {}
                            _ => return Err(error("capture operand")),
                        },
                        LOP_GETGLOBAL | LOP_SETGLOBAL => {
                            reg(a)?;
                            string(aux as usize)?;
                        }
                        LOP_GETTABLEKS | LOP_SETTABLEKS | LOP_GETUDATAKS | LOP_SETUDATAKS => {
                            reg(a)?;
                            reg(b)?;
                            string(
                                (aux & if matches!(op_code, LOP_GETUDATAKS | LOP_SETUDATAKS) {
                                    0xffff
                                } else {
                                    u32::MAX
                                }) as usize,
                            )?;
                        }
                        LOP_NAMECALL | LOP_NAMECALLUDATA => {
                            reg(a + 1)?;
                            reg(b)?;
                            string(
                                (aux & if op_code == LOP_NAMECALLUDATA {
                                    0xffff
                                } else {
                                    u32::MAX
                                }) as usize,
                            )?;
                        }
                        LOP_MOVE | LOP_NOT | LOP_MINUS | LOP_LENGTH | LOP_GETTABLEN
                        | LOP_SETTABLEN => {
                            reg(a)?;
                            reg(b)?;
                        }
                        LOP_CALL | LOP_CALLFB | LOP_NATIVECALL => {
                            reg(a)?;
                            if b > 1 {
                                reg(a + b - 1)?;
                            }
                            if c > 1 {
                                reg(a + c - 2)?;
                            }
                        }
                        LOP_RETURN | LOP_GETVARARGS => {
                            // An open list may start above the last register.
                            if b == 0 && a > usize::from(function.max_stack_size) {
                                return Err(error("register"));
                            }
                            if b > 1 {
                                reg(a + b - 2)?;
                            }
                        }
                        LOP_SETLIST => {
                            reg(a)?;
                            if aux == 0 {
                                return Err(error("SETLIST index (must be positive)"));
                            }
                            if c > 1 {
                                reg(b + c - 2)?;
                            }
                        }
                        LOP_ADDK | LOP_SUBK | LOP_MULK | LOP_DIVK | LOP_MODK | LOP_POWK | LOP_IDIVK => {
                            reg(a)?;
                            reg(b)?;
                            number(c)?;
                        }
                        LOP_ANDK | LOP_ORK => {
                            reg(a)?;
                            reg(b)?;
                            literal(c)?;
                        }
                        LOP_SUBRK | LOP_DIVRK => {
                            reg(a)?;
                            number(b)?;
                            reg(c)?;
                        }
                        LOP_GETTABLE | LOP_SETTABLE | LOP_ADD | LOP_SUB | LOP_MUL | LOP_DIV
                        | LOP_MOD | LOP_POW | LOP_AND | LOP_OR | LOP_IDIV | LOP_CONCAT => {
                            reg(a)?;
                            reg(b)?;
                            reg(c)?;
                            if op_code == LOP_CONCAT && b >= c {
                                return Err(error("CONCAT register range (requires at least two values)"));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        // Use the same long-jump trampoline rule as lifting before it builds
        // the generic-for provenance map, which requires one prep per step.
        let mut paired = vec![false; if generic_loops { code.len() } else { 0 }];
        for pc in (0..paired.len()).filter(|pc| starts[*pc]) {
            if let Instruction::AD { op_code: LOP_FORGPREP | LOP_FORGPREP_INEXT | LOP_FORGPREP_NEXT, a, d, .. } = code[pc] {
                let step = loop_jump_target(code, pc, d);
                match code.get(step) {
                    Some(Instruction::AD { op_code: LOP_FORGLOOP, a: base, .. })
                        if *base == a && starts[step] && !paired[step] => paired[step] = true,
                    _ => return Err(format!("prototype {id}, pc {pc}: invalid FORGPREP/FORGLOOP pair")),
                }
            }
        }
        for pc in (0..paired.len()).filter(|pc| starts[*pc]) {
            if matches!(code[pc], Instruction::AD { op_code: LOP_FORGLOOP, .. }) && !paired[pc] {
                return Err(format!("prototype {id}, pc {pc}: FORGLOOP without FORGPREP"));
            }
        }
        // An open result list belongs to one basic block. Lifting consumes it
        // as a single expression; a branch cannot supply it from another path.
        let mut top = None;
        for pc in (0..code.len()).filter(|pc| starts[*pc]) {
            if targets[pc] { top = None; }
            let error = || format!("prototype {id}, pc {pc}: invalid open result list");
            match code[pc] {
                Instruction::BC { op_code: LOP_CALL | LOP_CALLFB, a, b, c, .. } => {
                    if b == 0 && !top.take().is_some_and(|base| base > a) { return Err(error()); }
                    if c == 0 { top = Some(a); }
                }
                Instruction::BC { op_code: LOP_GETVARARGS, a, b, .. } => {
                    if !function.is_vararg { return Err(error()); }
                    if b == 0 { top = Some(a); }
                }
                Instruction::BC { op_code: LOP_RETURN, a, b, .. } => {
                    if b == 0 && !top.take().is_some_and(|base| base >= a) { return Err(error()); }
                    top = None;
                }
                Instruction::BC { op_code: LOP_SETLIST, b, c: 0, .. } => {
                    if !top.take().is_some_and(|base| base >= b) { return Err(error()); }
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
        // The lifter reads a closure with its CAPTURE list, and NAMECALL with the
        // CALL that uses it, as single units. Compilers always emit them intact.
        let mut captured = vec![false; if units { code.len() } else { 0 }];
        for pc in (0..captured.len()).filter(|pc| starts[*pc]) {
            let error = |what: &str| format!("prototype {id}, pc {pc}: invalid {what}");
            match code[pc] {
                Instruction::AD {
                    op_code: op_code @ (LOP_NEWCLOSURE | LOP_DUPCLOSURE),
                    d,
                    ..
                } => {
                    let child = if op_code == LOP_NEWCLOSURE {
                        function.functions.get(d as usize).copied()
                    } else {
                        match function.constants.get(d as usize) {
                            Some(&Constant::Closure(child)) => Some(child),
                            _ => None,
                        }
                    };
                    let child = child
                        .and_then(|child| chunk.functions.get(child))
                        .ok_or_else(|| error("closure prototype"))?;
                    for at in pc + 1..=pc + usize::from(child.num_upvalues) {
                        match code.get(at) {
                            Some(Instruction::BC { op_code: LOP_CAPTURE, .. }) if !targets[at] => {
                                captured[at] = true;
                            }
                            _ => return Err(error("closure capture list")),
                        }
                    }
                }
                Instruction::BC {
                    op_code: LOP_NAMECALL | LOP_NAMECALLUDATA,
                    a,
                    ..
                } => match code.get(pc + 2) {
                    Some(&Instruction::BC {
                        op_code: LOP_CALL | LOP_CALLFB,
                        a: call_base,
                        ..
                    }) if call_base == a && !targets[pc + 2] => {}
                    _ => return Err(error("method call")),
                },
                Instruction::BC { op_code: LOP_CAPTURE, .. } if !captured[pc] => {
                    return Err(error("capture outside a closure"));
                }
                _ => {}
            }
        }
        for value in &function.constants {
            match value {
                Constant::String(index) if *index > chunk.string_table.len() => {
                    return Err(format!("prototype {id}: invalid string index"));
                }
                Constant::Closure(index) if *index >= chunk.functions.len() => {
                    return Err(format!("prototype {id}: invalid closure index"));
                }
                _ => {}
            }
        }
    }
    Ok(())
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
/// source spelling. Structural validation must run first.
pub(crate) fn admit_open_call_order(chunk: &Chunk) -> Result<(), String> {
    for (id, function) in chunk.functions.iter().enumerate() {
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
