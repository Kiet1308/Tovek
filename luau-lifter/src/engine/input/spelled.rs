//! Refuses what no source spells, instead of printing another program: a
//! method no identifier names, a NaN whose payload neither `0 / 0` nor
//! `-(0 / 0)` makes, a FASTCALL whose fallback call names another function than
//! its builtin, a loop prepared for `next` or `ipairs` over another generator.
//! All of them come from patched bytecode.

use crate::{
    builtins,
    bytecode_validate::{Seen, set, starts},
    deserializer::{chunk::Chunk, constant::Constant},
    engine::program::is_name,
    instruction::{Instruction, Word},
    op_code::OpCode::*,
};

/// `seen`: what [`validate`](crate::bytecode_validate::validate) saw.
pub(super) fn validate(chunk: &Chunk, seen: &[Seen]) -> Result<(), String> {
    const PREPARES: u128 = set(&[LOP_FORGPREP_NEXT, LOP_FORGPREP_INEXT]);
    const CHECKED: u128 = set(&[
        LOP_FASTCALL, LOP_FASTCALL1, LOP_FASTCALL2, LOP_FASTCALL2K, LOP_FASTCALL3,
        LOP_FASTPCALL,
    ]);
    let spelled_nan = |value: f64| !value.is_nan() || value.to_bits() << 1 == 0x7ff8_0000_0000_0000 << 1;
    let spelled_component = |value: f32| !value.is_nan() || value.to_bits() << 1 == 0x7fc0_0000 << 1;
    for (prototype, (function, seen)) in chunk.functions.iter().zip(seen).enumerate() {
        let string = |constant: u32| match function.constants.get(constant as usize) {
            Some(Constant::String(index)) => index.checked_sub(1).and_then(|index| chunk.string_table.get(index)).copied(),
            _ => None,
        };
        // The function each register was last loaded with in straight-line
        // code: the generator a generic loop is prepared over.
        let prepares = seen.any(PREPARES);
        let mut generators = vec![Generator::Unknown; if prepares { 256 } else { 0 }];
        let targets = if prepares { jump_targets(&function.instructions) } else { Vec::new() };
        let some = prepares || seen.odd_method || seen.any(CHECKED);
        let code = if some { &function.instructions[..] } else { &[] };
        for pc in starts(code) {
            let instruction = &code[pc];
            if prepares && targets[pc] {
                generators.fill(Generator::Unknown);
            }
            match *instruction {
                // With the standard environment a loop prepared for `next` or
                // `ipairs` iterates the table itself, whatever the generator;
                // otherwise it calls the generator. Source names one function
                // for both.
                Instruction::AD { op_code: op_code @ (LOP_FORGPREP_NEXT | LOP_FORGPREP_INEXT), a, .. } => {
                    let paths: &[&str] =
                        if op_code == LOP_FORGPREP_NEXT { &["next", "pairs"] } else { &["ipairs"] };
                    let names = match generators[usize::from(a)] {
                        Generator::Import(aux) => import_names(aux, &string),
                        // Past constant 1023 an import cannot encode its name,
                        // so the compiler loads the builtin as a global.
                        Generator::Global(constant) => string(constant).map(|name| ([name, &[][..], &[][..]], 1)),
                        Generator::Unknown => None,
                    };
                    if let Some((names, count)) = names
                        && !paths.iter().any(|path| names_path(&names[..count], path))
                    {
                        return Err(format!(
                            "a loop prepared for {} iterates through another function ({}) at prototype {prototype}, pc {pc}",
                            paths[0],
                            dotted(&names[..count])
                        ));
                    }
                }
                // `object:name(...)` is the only syntax for NAMECALL; no other
                // call keeps its dispatch (a userdata's `__namecall`), its one
                // read of the object, or its frame. NAMECALLUDATA keeps a
                // userdata atom in the high half of its key.
                Instruction::BC { op_code: op_code @ (LOP_NAMECALL | LOP_NAMECALLUDATA), aux, .. } => {
                    let key = if op_code == LOP_NAMECALLUDATA { aux & 0xFFFF } else { aux };
                    if !string(key).is_some_and(|name| is_name(name)) {
                        return Err(format!(
                            "a method name no identifier spells (NAMECALL) at prototype {prototype}, pc {pc}"
                        ));
                    }
                }
                // With the standard environment a FASTCALL runs the builtin of
                // its id, otherwise the call after it: source names one function
                // for both, the builtin's.
                Instruction::BC {
                    op_code:
                        op_code @ (LOP_FASTCALL
                        | LOP_FASTCALL1
                        | LOP_FASTCALL2
                        | LOP_FASTCALL2K
                        | LOP_FASTCALL3
                        | LOP_FASTPCALL),
                    a,
                    c,
                    ..
                } => {
                    if reads_others(&function.instructions, &function.constants, pc) {
                        return Err(format!(
                            "a builtin call that is given other arguments than its fast path at prototype {prototype}, pc {pc}"
                        ));
                    }
                    let paths = if op_code == LOP_FASTPCALL {
                        [&["pcall"][..], &["xpcall"][..]].get(usize::from(a)).copied()
                    } else {
                        builtins::builtin_paths(a)
                    };
                    // A builtin named by compile options (the vector constructor)
                    // still needs a name source spells.
                    if let Some((import, fields)) = fallback_import(&function.instructions, pc, usize::from(c))
                        && let Some((names, count)) = import_names(import, &string)
                        && let Some(names) = names[..count].iter().copied().map(Some)
                            .chain(fields.iter().map(|&field| string(field)))
                            .collect::<Option<Vec<_>>>()
                        && let names = names.as_slice()
                        && !paths.map_or_else(
                            || names.iter().all(|name| is_name(name)),
                            |paths| paths.iter().any(|path| names_path(names, path)),
                        )
                    {
                        return Err(format!(
                            "a builtin call names another function ({}) at prototype {prototype}, pc {pc}",
                            dotted(names)
                        ));
                    }
                }
                _ => {}
            }
            if prepares { track_generators(&mut generators, instruction); }
        }
        let spelled = function.constants.iter().all(|constant| match *constant {
            Constant::Number(value) => spelled_nan(value),
            Constant::VectorD(x, y, z, _) => [x, y, z].into_iter().all(spelled_nan),
            Constant::Vector(x, y, z, _) => [x, y, z].into_iter().all(spelled_component),
            _ => true,
        });
        if !spelled {
            return Err(format!("a NaN constant whose payload no source spelling makes, in prototype {prototype}"));
        }
    }
    Ok(())
}

/// The import word the fallback call of a builtin loads, and the constants of
/// the fields it then reads off it: a function with over 1023 constants cannot
/// name `math.lerp` in one import, so it imports `math` and reads `lerp`.
fn fallback_import(instructions: &[Instruction], pc: usize, skip: usize) -> Option<(u32, Vec<u32>)> {
    let call = pc + 1 + skip;
    let Some(&Instruction::BC { op_code: LOP_CALL | LOP_CALLFB, a: base, .. }) = instructions.get(call)
    else {
        return None;
    };
    let mut at = pc + 1;
    let mut import = None;
    while at < call {
        let instruction = instructions.get(at)?;
        if let &Instruction::AD { op_code: LOP_GETIMPORT, a, aux, .. } = instruction
            && a == base
        {
            import = Some((aux, Vec::new()));
        } else if let &Instruction::BC { op_code: LOP_GETTABLEKS, a, b, aux, .. } = instruction
            && a == base
            && b == base
            && let Some((_, fields)) = &mut import
        {
            fields.push(aux);
        }
        let (Instruction::BC { op_code, .. } | Instruction::AD { op_code, .. } | Instruction::E { op_code, .. }) =
            *instruction;
        at += if op_code.has_aux() { 2 } else { 1 };
    }
    import
}

/// The names an import id (GETIMPORT's AUX) reads, outermost first: the
/// first `count` of the array.
fn import_names<'a>(aux: u32, string: &impl Fn(u32) -> Option<&'a [u8]>) -> Option<([&'a [u8]; 3], usize)> {
    let ids = [(aux >> 20) & 1023, (aux >> 10) & 1023, aux & 1023];
    let count = ((aux >> 30) as usize).min(3);
    let mut names = [&[][..]; 3];
    for (name, &id) in names.iter_mut().zip(&ids[..count]) {
        *name = string(id)?;
    }
    Some((names, count))
}

/// The function a register holds for a generic loop to be prepared over.
#[derive(Clone, Copy)]
enum Generator {
    Unknown,
    /// GETIMPORT: the import word.
    Import(u32),
    /// GETGLOBAL: the constant naming the global.
    Global(u32),
}

/// The pcs a jump, a loop or a fast call's skip can land on: where facts
/// gathered in straight-line code stop holding.
fn jump_targets(instructions: &[Instruction]) -> Vec<bool> {
    let mut targets = vec![false; instructions.len()];
    let mut mark = |pc: usize, offset: i64| {
        if let Ok(target) = usize::try_from(pc as i64 + 1 + offset)
            && let Some(slot) = targets.get_mut(target)
        {
            *slot = true;
        }
    };
    for (pc, instruction) in instructions.iter().enumerate() {
        match *instruction {
            Instruction::AD {
                op_code:
                    LOP_JUMP | LOP_JUMPBACK | LOP_JUMPIF | LOP_JUMPIFNOT | LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT
                    | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT | LOP_FORNPREP | LOP_FORNLOOP | LOP_FORGLOOP
                    | LOP_FORGPREP_INEXT | LOP_FORGPREP_NEXT | LOP_FORGPREP | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB
                    | LOP_JUMPXEQKN | LOP_JUMPXEQKS | LOP_CMPPROTO,
                d,
                ..
            } => mark(pc, d.into()),
            Instruction::E { op_code: LOP_JUMPX, e } => mark(pc, e.into()),
            Instruction::BC {
                op_code:
                    LOP_LOADB | LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3 | LOP_FASTPCALL,
                c,
                ..
            } if c != 0 => mark(pc, c.into()),
            _ => {}
        }
    }
    targets
}

/// Updates `generators` for the registers `instruction` writes. A loaded
/// import or global survives the CALL in its own register, whose results are
/// the loop's generator triple (`pairs(t)` calls `pairs`); every other write
/// forgets what the register held. Writes this cannot bound forget all.
fn track_generators(generators: &mut [Generator], instruction: &Instruction) {
    let mut forget = |from: usize, to: usize| {
        for generator in generators.iter_mut().take(to).skip(from) {
            *generator = Generator::Unknown;
        }
    };
    match *instruction {
        Instruction::AD { op_code: LOP_GETIMPORT, a, aux, .. } => generators[usize::from(a)] = Generator::Import(aux),
        Instruction::BC { op_code: LOP_GETGLOBAL, a, aux, .. } => generators[usize::from(a)] = Generator::Global(aux),
        // Results land in A..A+C-2, all registers from A for a multiple return.
        Instruction::BC { op_code: LOP_CALL, a, c, .. } => {
            let a = usize::from(a);
            forget(a + 1, if c == 0 { 256 } else { a + usize::from(c) - 1 });
        }
        Instruction::BC { op_code: LOP_GETVARARGS, a, b, .. } => {
            let a = usize::from(a);
            forget(a, if b == 0 { 256 } else { a + usize::from(b) - 1 });
        }
        Instruction::BC { op_code: LOP_NAMECALL | LOP_NAMECALLUDATA | LOP_GETPRIVATEFIELD, a, .. } => forget(usize::from(a), usize::from(a) + 2),
        Instruction::AD { op_code: LOP_FORNPREP | LOP_FORNLOOP | LOP_FORGPREP | LOP_FORGPREP_INEXT | LOP_FORGPREP_NEXT, a, .. } => {
            forget(usize::from(a), usize::from(a) + 3)
        }
        Instruction::AD { op_code: LOP_FORGLOOP, a, .. } => forget(usize::from(a) + 2, 256),
        // Writes nothing: stores, jumps, returns, captures, fast-call guards
        // (their results land through the CALL that follows) and markers.
        Instruction::BC {
            op_code:
                LOP_NOP | LOP_BREAK | LOP_SETGLOBAL | LOP_SETUPVAL | LOP_CLOSEUPVALS | LOP_SETTABLE | LOP_SETTABLEKS
                | LOP_SETTABLEN | LOP_SETUDATAKS | LOP_RETURN | LOP_SETLIST | LOP_CAPTURE | LOP_PREPVARARGS | LOP_FASTCALL
                | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3 | LOP_FASTPCALL,
            ..
        }
        | Instruction::AD {
            op_code:
                LOP_JUMP | LOP_JUMPBACK | LOP_JUMPIF | LOP_JUMPIFNOT | LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT
                | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN
                | LOP_JUMPXEQKS,
            ..
        }
        | Instruction::E { .. } => {}
        // Calls and members whose writes are not bounded here.
        Instruction::BC { op_code: LOP_CALLFB | LOP_NATIVECALL | LOP_NEWCLASSMEMBER, .. }
        | Instruction::AD { op_code: LOP_CMPPROTO, .. } => forget(0, 256),
        // Every other instruction writes its A register only.
        Instruction::BC { a, .. } | Instruction::AD { a, .. } => forget(usize::from(a), usize::from(a) + 1),
    }
}

/// The number of `bit32.extract` with two constants among the builtins.
const EXTRACT_BOTH: u8 = 59;

/// Whether the fast path of a builtin takes registers or a constant that the
/// call behind it does not pass. The VM runs the first, and source the second.
fn reads_others(code: &[Instruction], constants: &[Constant], pc: usize) -> bool {
    let word = Word::from(code[pc]);
    let (registers, constant) = match word.code {
        LOP_FASTCALL1 => (&[word.b][..], None),
        LOP_FASTCALL2 => (&[word.b, word.aux as u8][..], None),
        LOP_FASTCALL2K => (&[word.b][..], Some(word.aux as usize)),
        LOP_FASTCALL3 => (&[word.b, word.aux as u8, (word.aux >> 8) as u8][..], None),
        _ => return false,
    };
    let call = pc + 1 + usize::from(word.c);
    let Some(plain) = code.get(call).map(|&call| Word::from(call)) else { return false };
    let first = plain.a.wrapping_add(1);
    // What each argument was copied from; none if it is made there.
    let mut passed = [0, 1, 2].map(|at: u8| Some(first.wrapping_add(at)));
    let mut numbers = [None; 3];
    let mut at = pc + 1 + usize::from(word.code.has_aux());
    while at < call {
        let next = Word::from(code[at]);
        let index = usize::from(next.a.wrapping_sub(first));
        if let Some(passed) = passed.get_mut(index) {
            *passed = (next.code == LOP_MOVE).then_some(next.b);
            numbers[index] = match next.code {
                LOP_LOADN => Some(f64::from(next.d)),
                LOP_LOADK => constants.get(next.d as usize).and_then(as_number),
                LOP_LOADKX => constants.get(next.aux as usize).and_then(as_number),
                _ => None,
            };
        }
        at += 1 + usize::from(next.code.has_aux());
    }
    let given = if plain.b == 0 { 3 } else { usize::from(plain.b) - 1 };
    let other = passed[..given.min(3)].iter().zip(registers).any(|(passed, register)| passed.is_some_and(|passed| passed != *register));
    let folded = constant.and_then(|constant| constants.get(constant)).and_then(as_number);
    let number = match (word.a, numbers) {
        // `bit32.extract(x, 8, 4)` has both in one.
        (EXTRACT_BOTH, [_, Some(field), Some(width)]) => Some(field + (width - 1.0) * 32.0),
        (EXTRACT_BOTH, _) => None,
        (_, [_, number, _]) => number,
    };
    other || matches!((folded, number), (Some(folded), Some(number)) if folded.to_bits() != number.to_bits())
}

fn as_number(constant: &Constant) -> Option<f64> {
    match *constant {
        Constant::Number(number) => Some(number),
        _ => None,
    }
}

/// Whether import `names` spell the dotted `path`.
fn names_path(names: &[&[u8]], path: &str) -> bool {
    path.split('.').map(str::as_bytes).eq(names.iter().copied())
}

/// Import `names` as the dotted path source writes.
fn dotted(names: &[&[u8]]) -> String {
    names.iter().map(|name| String::from_utf8_lossy(name)).collect::<Vec<_>>().join(".")
}
