//! A call that is put back adds a frame to the call stack, and a script can
//! look at that: `debug.traceback()` lists all frames, `debug.info(3, "s")`
//! counts them. Which functions must not be called, so that nothing such a
//! script sees changes?
//!
//! Not one that looks at the stack itself. `debug.info(2, "f")` sees the caller
//! too, so not one that calls a function doing that either; and so on, one
//! function further out for each level. A function that looks and is handed
//! around as a value may be behind every call that nothing tells of. A method
//! is told by its name: one that no function of the script is stored by belongs
//! to the engine, or to another script. If the library itself is handed around,
//! no call is put back at all.

use super::{
    compare::{load, operands},
    side::Side,
};
use crate::{deserializer::constant::Constant, engine::ssa::*, op_code::OpCode::*};

/// By function: whether a frame of its own would be seen.
pub(super) type Seen = Vec<bool>;

/// How many frames above its own a function sees.
const ALL: u32 = u32::MAX;

/// What a call may run.
#[derive(Clone, Copy)]
enum Runs {
    Known(ProtoId),
    /// A method of this name.
    Named(usize),
    Anybody,
}

/// `callee`: the function a value of a function is, if it is only that.
/// `relaxed`: only what a function sees itself counts. None if some code may
/// look at the stack that cannot be told.
pub(super) fn seen<'x, 'a: 'x>(
    sides: impl Fn(ProtoId) -> Option<&'x Side<'a>>,
    count: u32,
    callee: impl Fn(ProtoId, &Side<'a>, ValueId, OpId) -> Option<ProtoId>,
    relaxed: bool,
) -> Option<Seen> {
    let ids = || (0..count).map(ProtoId);
    let ops = |side: &'x Side<'a>| {
        (0..side.ir.ops.len() as u32).map(OpId).filter(|&op| side.ir.block(side.ir.op(op).block).live)
    };
    let mut seen = vec![false; count as usize];
    // How far each looks, with the functions it calls, and those that anybody
    // may call.
    let mut reach = vec![0; count as usize];
    let mut looks = false;
    for id in ids() {
        // One that cannot be built is not known.
        let side = sides(id)?;
        for op in ops(side) {
            let member = match member(side, op) {
                Some(Some(member)) => member,
                Some(None) => continue,
                None if relaxed => continue,
                None => return None,
            };
            let told = for_uses(side, op, |user, index| {
                let calls = index == 0 && side.ir.op(user).code == LOP_CALL;
                match member {
                    b"traceback" => seen[id.index()] |= calls,
                    b"info" if !calls => return None,
                    b"info" => {
                        if let Some(levels) = look(side, user) {
                            seen[id.index()] = true;
                            reach[id.index()] = levels.max(reach[id.index()]);
                        }
                    }
                    _ => {}
                }
                Some(())
            });
            if told.is_none() && !relaxed {
                return None;
            }
        }
        looks |= reach[id.index()] != 0;
    }
    if !looks || relaxed {
        return Some(seen);
    }
    // What each function calls, none for what nothing tells, and how many
    // frames stand between them.
    let (mut calls, mut handed) = (Vec::new(), vec![false; count as usize]);
    // The names functions are stored by.
    let mut named = Vec::new();
    for id in ids() {
        let side = sides(id)?;
        for op in ops(side) {
            let code = side.ir.op(op).code;
            for (index, &value) in side.ir.operands(op).iter().enumerate() {
                let known = callee(id, side, value, op);
                match code {
                    LOP_CALL if index == 0 => {
                        if known.is_some() || side.noisy(op) {
                            calls.push((id, known.map_or(Runs::Anybody, Runs::Known), 0));
                        }
                    }
                    LOP_CALL if known.is_some() && protects(side, op) && index <= 2 => {
                        // What handles an error is told where that happened,
                        // like the line `error` names.
                        if index == 1 {
                            calls.push((id, known.map_or(Runs::Anybody, Runs::Known), 1));
                        }
                    }
                    LOP_MOVE | LOP_NEWCLOSURE | LOP_DUPCLOSURE => {}
                    _ => known.into_iter().for_each(|known| {
                        handed[known.index()] = true;
                        if let (LOP_SETTABLEKS, Some(&Constant::String(name))) = (code, side.ir.constant(op)) {
                            named.push((name, known));
                        }
                    }),
                }
            }
            if code == LOP_NAMECALL && let Some(&Constant::String(name)) = side.ir.constant(op) {
                calls.push((id, Runs::Named(name), 0));
            }
            // A value that several ways bring is not followed.
            let made = side.ir.op(op);
            // Nor are the methods of a class.
            if made.closure.known() && (code == LOP_NEWCLASS || side.ir.value(ValueId(made.writes.start)).joined != 0) {
                side.ir.sites(made).iter().for_each(|site| handed[site.child.index()] = true);
            }
        }
    }
    loop {
        let anybody = ids().filter(|id| handed[id.index()]).map(|id| reach[id.index()]).max().unwrap_or(0);
        let mut changed = false;
        for &(caller, runs, between) in &calls {
            let sees = match runs {
                Runs::Known(known) => reach[known.index()],
                Runs::Named(name) => {
                    let of = named.iter().filter(|stored| stored.0 == name);
                    of.map(|stored| reach[stored.1.index()]).max().unwrap_or(0)
                }
                Runs::Anybody => anybody,
            };
            let sees = match sees {
                ALL => ALL,
                some => some.saturating_sub(between),
            };
            if sees == 0 {
                continue;
            }
            seen[caller.index()] = true;
            let further = if sees == ALL { ALL } else { sees - 1 };
            changed |= further > reach[caller.index()];
            reach[caller.index()] = further.max(reach[caller.index()]);
        }
        if !changed {
            return Some(seen);
        }
    }
}

/// Whether an operation is a call of `pcall` or `xpcall`.
fn protects(side: &Side<'_>, call: OpId) -> bool {
    let of = side.read(side.ir.operands(call)[0], side.before(call)).value;
    matches!(side.ir.op(call).builtin, Some(PCALL | XPCALL)) || side.ir.maker(of).is_some_and(|of| {
        let word = Word::from(side.ir.word(of));
        let name = match side.ir.op(of).code {
            LOP_GETIMPORT if word.aux >> 30 == 1 => word.aux >> 20 & 1023,
            LOP_GETGLOBAL => word.aux,
            _ => return false,
        };
        matches!(side.ir.constants.get(name as usize), Some(&Constant::String(name))
            if matches!(side.text(name), Some(b"pcall" | b"xpcall")))
    })
}

/// Which member of the `debug` library an operation loads. The outer answer is
/// none if it takes the library for something else.
#[allow(clippy::option_option)]
fn member<'a>(side: &Side<'a>, op: OpId) -> Option<Option<&'a [u8]>> {
    let word = Word::from(side.ir.word(op));
    let name = |index: u32| match side.ir.constants.get(index as usize) {
        Some(&Constant::String(name)) => side.text(name),
        _ => None,
    };
    let alone = match side.ir.op(op).code {
        LOP_GETIMPORT if name(word.aux >> 20 & 1023) == Some(b"debug") => {
            if word.aux >> 30 == 2 {
                return Some(name(word.aux >> 10 & 1023));
            }
            true
        }
        LOP_GETGLOBAL => name(word.aux) == Some(b"debug"),
        // Read off the table that was loaded.
        LOP_GETTABLEKS => {
            let held = side.read(side.ir.operands(op)[0], side.before(op));
            let of = side.ir.maker(held.value).filter(|&of| {
                let word = Word::from(side.ir.word(of));
                match side.ir.op(of).code {
                    LOP_GETIMPORT => word.aux >> 30 == 1 && name(word.aux >> 20 & 1023) == Some(b"debug"),
                    LOP_GETGLOBAL => name(word.aux) == Some(b"debug"),
                    _ => false,
                }
            });
            return Some(of.and_then(|_| name(word.aux)));
        }
        _ => false,
    };
    if alone {
        for_uses(side, op, |user, index| (index == 0 && side.ir.op(user).code == LOP_GETTABLEKS).then_some(()))?;
    }
    Some(None)
}

/// Every operand that is the result of an operation, copies seen through. None
/// if one is refused, or if the value goes where it cannot be followed.
fn for_uses(side: &Side<'_>, maker: OpId, mut use_: impl FnMut(OpId, usize) -> Option<()>) -> Option<()> {
    let ir = &side.ir;
    let mut values = vec![ValueId(ir.op(maker).writes.start)];
    while let Some(value) = values.pop() {
        if ir.value(value).joined != 0 {
            return None;
        }
        if ir.value(value).reads == 0 {
            continue;
        }
        for user in (maker.0 + 1..=ir.value(value).reader.0).map(OpId) {
            for (index, _) in ir.operands(user).iter().enumerate().filter(|(_, read)| **read == value) {
                match ir.op(user).code {
                    LOP_MOVE => values.push(ValueId(ir.op(user).writes.start)),
                    LOP_NEWCLOSURE | LOP_DUPCLOSURE => return None,
                    _ => use_(user, index)?,
                }
            }
        }
    }
    Some(())
}

/// How many frames above its own a call of `debug.info` shows to a function.
/// None if it asks only where the function itself is: the same in a copy.
fn look(side: &Side<'_>, call: OpId) -> Option<u32> {
    let constant = |index: usize| {
        let value = *side.ir.operands(call).get(index)?;
        load(side, side.read(value, side.before(call)).value)
    };
    // The script and the line are those of the code, wherever it stands.
    let place = match constant(2) {
        Some(super::constant::Const::String(text)) => {
            side.text(text as usize + 1).is_some_and(|text| text.iter().all(|letter| b"sl".contains(letter)))
        }
        _ => false,
    };
    if operands(side, call) != 3 || side.ir.op(call).consumes.known() {
        return Some(ALL);
    }
    match constant(1).and_then(|level| level.as_number()) {
        Some(1.0) if place => None,
        Some(1.0) => Some(0),
        Some(2.0) if place => Some(0),
        Some(level) if level > 1.0 && level < 1000.0 => Some(level as u32 - 1),
        None if place && scans(side, call) => Some(0),
        _ => Some(ALL),
    }
}

/// `repeat n += 1 until debug.info(n, "s") ~= debug.info(1, "s")`: the first
/// frame of another script, which `error` blames. One frame more of this script
/// is passed as well, as long as nothing else sees the count.
fn scans(side: &Side<'_>, call: OpId) -> bool {
    let ir = &side.ir;
    let level = side.read(ir.operands(call)[1], side.before(call)).value;
    let counts = |value: ValueId| {
        ir.maker(value).is_some_and(|maker| {
            ir.op(maker).code == LOP_ADDK
                && super::compare::operand(side, maker, 1).err().and_then(|one| one.as_number()) == Some(1.0)
        })
    };
    // The count and what it was before are all there is.
    let mut same = vec![level];
    let mut at = 0;
    while let Some(&value) = same.get(at) {
        at += 1;
        let next: Vec<ValueId> = match ir.value(value).definition {
            Definition::Join { .. } => ir.inputs(value).to_vec(),
            Definition::Result(maker) if counts(value) => vec![side.read(ir.operands(maker)[0], side.before(maker)).value],
            _ if load(side, value).is_some_and(|start| start.as_number().is_some()) => Vec::new(),
            _ => return false,
        };
        for value in next {
            if !same.contains(&value) {
                same.push(value);
            }
        }
    }
    (0..ir.ops.len() as u32).map(OpId).all(|op| {
        ir.operands(op).iter().enumerate().all(|(index, &value)| {
            if !same.contains(&side.read(value, side.before(op)).value) {
                return true;
            }
            let blames = || {
                index == 2 && ir.maker(side.read(ir.operands(op)[0], side.before(op)).value).is_some_and(|maker| {
                    let word = Word::from(ir.word(maker));
                    let name = match ir.op(maker).code {
                        LOP_GETIMPORT if word.aux >> 30 == 1 => word.aux >> 20 & 1023,
                        LOP_GETGLOBAL => word.aux,
                        _ => return false,
                    };
                    matches!(ir.constants.get(name as usize), Some(&Constant::String(name)) if side.text(name) == Some(b"error"))
                })
            };
            match ir.op(op).code {
                LOP_MOVE => true,
                LOP_ADDK => same.contains(&ValueId(ir.op(op).writes.start)),
                LOP_CALL => op == call || blames(),
                _ => false,
            }
        })
    })
}
