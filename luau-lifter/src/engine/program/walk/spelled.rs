//! What no source spells is refused, instead of printing another program: a
//! method no identifier names, a NaN whose payload neither `0 / 0` nor
//! `-(0 / 0)` makes, a FASTCALL whose fallback call names another function than
//! its builtin, a loop prepared for `next` or `ipairs` over another generator.
//! All of them come from patched bytecode.

use super::*;
use crate::builtins;

pub(super) fn refused(message: String) -> Box<Refused> {
    Box::new(Refused { code: "unspellable", message })
}

/// Whether the parts of a constant that are numbers can be written.
pub(super) fn number(constant: &Constant) -> bool {
    let double = |value: f64| !value.is_nan() || value.to_bits() << 1 == 0x7ff8_0000_0000_0000 << 1;
    let single = |value: f32| !value.is_nan() || value.to_bits() << 1 == 0x7fc0_0000 << 1;
    match *constant {
        Constant::Number(value) => double(value),
        Constant::VectorD(ref parts) => parts[..3].iter().all(|&part| double(part)),
        Constant::Vector(ref parts) => parts[..3].iter().all(|&part| single(part)),
        _ => true,
    }
}

const LOADS: Ops = Ops::of(&[
    LOP_MOVE, LOP_LOADNIL, LOP_LOADB, LOP_LOADN, LOP_LOADK, LOP_LOADKX, LOP_GETIMPORT, LOP_GETGLOBAL, LOP_GETUPVAL, LOP_GETTABLEKS,
    LOP_GETUDATAKS, LOP_GETVARARGS,
]);

/// The number of `bit32.extract` with two constants among the builtins.
const EXTRACT_BOTH: u8 = 59;

/// The function a register holds for a generic loop to be prepared over: the
/// import word of a GETIMPORT, or the constant a GETGLOBAL names. A function
/// with over 1023 constants cannot encode the name in an import.
#[derive(Clone, Copy)]
enum Generator {
    Import(u32),
    Global(u32),
}

impl<'c> Walk<'c> {
    /// `object:name(...)` is the only syntax for NAMECALL; no other call keeps
    /// its dispatch (a userdata's `__namecall`), its one read of the object, or
    /// its frame.
    #[inline(always)]
    pub(super) fn method(&mut self, pc: usize, name: usize) -> Checked<()> {
        if let Some(at) = name.checked_sub(1) {
            let Some(known) = self.facts.globals.get_mut(at) else {
                // A private one, that will get a name.
                return Ok(());
            };
            if *known & METHOD == 0 && is_name(self.chunk.string_table[name - 1]) {
                *known |= METHOD;
            }
            if *known & METHOD != 0 {
                return Ok(());
            }
        }
        Err(refused(format!("a method name no identifier spells (NAMECALL) at prototype {}, pc {pc}", self.id)))
    }

    /// With the standard environment a FASTCALL runs the builtin of its id,
    /// otherwise the call after it: source names one function for both, the
    /// builtin's.
    pub(super) fn fast_call(&self, pc: usize, word: Word) -> Checked<()> {
        if !self.only_loads(pc, word) {
            return Err(self.error(pc, "fast path of a call"));
        }
        if self.reads_others(pc, word) {
            return Err(refused(format!(
                "a builtin call that is given other arguments than its fast path at prototype {}, pc {pc}",
                self.id
            )));
        }
        let paths = if word.code == LOP_FASTPCALL {
            [&["pcall"][..], &["xpcall"][..]].get(usize::from(word.a)).copied()
        } else {
            builtins::builtin_paths(word.a)
        };
        let Some(names) = self.fallback(pc, usize::from(word.c)) else { return Ok(()) };
        // A builtin named by compile options (the vector constructor) still
        // needs a name source spells.
        let right = match paths {
            None => names.iter().all(|name| is_name(name)),
            Some(paths) => paths.iter().any(|path| names_path(&names, path)),
        };
        if right {
            return Ok(());
        }
        Err(refused(format!("a builtin call names another function ({}) at prototype {}, pc {pc}", dotted(&names), self.id)))
    }

    /// Whether a call follows, and before it nothing but the loads of what it
    /// calls and passes: the fast path leaves that out. What it calls is one.
    fn only_loads(&self, pc: usize, word: Word) -> bool {
        let call = pc + 1 + usize::from(word.c);
        let Some(&Word { code: LOP_CALL | LOP_CALLFB, a: callee, .. }) = self.code.get(call) else { return false };
        let mut at = pc + 1 + usize::from(word.code.has_aux());
        let mut named = false;
        while at < call {
            match self.code.get(at) {
                Some(next) if LOADS.has(next.code) && (next.code, next.c != 0) != (LOP_LOADB, true) => {
                    named |= next.a == callee;
                    at += 1 + usize::from(next.code.has_aux());
                }
                _ => return false,
            }
        }
        at == call && named
    }

    /// Whether the fast path of a builtin takes registers or a constant that the
    /// call behind it does not pass. The VM runs the first, and source the second.
    fn reads_others(&self, pc: usize, word: Word) -> bool {
        let Word { b, aux, .. } = word;
        let (registers, constant) = match word.code {
            LOP_FASTCALL1 => ([b, 0, 0], None),
            LOP_FASTCALL2 => ([b, aux as u8, 0], None),
            LOP_FASTCALL2K => ([b, 0, 0], Some(aux as usize)),
            LOP_FASTCALL3 => ([b, aux as u8, (aux >> 8) as u8], None),
            _ => return false,
        };
        let count = match word.code {
            LOP_FASTCALL2 => 2,
            LOP_FASTCALL3 => 3,
            _ => 1,
        };
        let call = pc + 1 + usize::from(word.c);
        let Some(plain) = self.code.get(call) else { return false };
        let first = plain.a.wrapping_add(1);
        // What each argument was copied from; none if it is made there.
        let mut passed = [0, 1, 2].map(|at: u8| Some(first.wrapping_add(at)));
        let mut numbers = [None; 3];
        let number = |at: usize| match self.function.constants.get(at) {
            Some(&Constant::Number(number)) => Some(number),
            _ => None,
        };
        let mut at = pc + 1 + usize::from(word.code.has_aux());
        while at < call {
            let next = self.code[at];
            let index = usize::from(next.a.wrapping_sub(first));
            if let Some(passed) = passed.get_mut(index) {
                *passed = (next.code == LOP_MOVE).then_some(next.b);
                numbers[index] = match next.code {
                    LOP_LOADN => Some(f64::from(next.d())),
                    LOP_LOADK => number(next.d() as usize),
                    LOP_LOADKX => number(next.aux as usize),
                    _ => None,
                };
            }
            at += 1 + usize::from(next.code.has_aux());
        }
        let given = if plain.b == 0 { 3 } else { usize::from(plain.b) - 1 };
        let other = passed[..given.min(count)].iter().zip(registers).any(|(passed, register)| passed.is_some_and(|passed| passed != register));
        let loaded = match (word.a, numbers) {
            // `bit32.extract(x, 8, 4)` has both in one, as the compiler puts them
            // together where they are too large for that, too.
            (EXTRACT_BOTH, [_, Some(field), Some(width)]) => {
                Some(f64::from(field as i32 | (width as i32).wrapping_sub(1).wrapping_shl(5)))
            }
            (EXTRACT_BOTH, _) => None,
            (_, [_, loaded, _]) => loaded,
        };
        let folded = constant.and_then(number);
        other || matches!((folded, loaded), (Some(folded), Some(loaded)) if folded.to_bits() != loaded.to_bits())
    }

    /// The names the fallback call of a builtin reads: an import, and the fields
    /// it then reads off that. A function with over 1023 constants cannot name
    /// `math.lerp` in one import, so it imports `math` and reads `lerp`.
    fn fallback(&self, pc: usize, skip: usize) -> Option<Names<'c>> {
        let call = pc + 1 + skip;
        let &Word { code: LOP_CALL | LOP_CALLFB, a: base, .. } = self.code.get(call)? else { return None };
        let mut at = pc + 1;
        let mut names = None;
        while at < call {
            let word = self.code[at];
            match word.code {
                LOP_GETIMPORT if word.a == base => names = Some(self.names(word.aux)?),
                LOP_GETTABLEKS if word.a == base && word.b == base => {
                    if let Some(names) = &mut names {
                        names.push(self.text(word.aux)?);
                    }
                }
                _ => {}
            }
            at += 1 + usize::from(word.code.has_aux());
        }
        names
    }

    fn text(&self, constant: u32) -> Option<&'c [u8]> {
        match self.function.constants.get(constant as usize) {
            Some(Constant::String(name)) => self.chunk.string_table.get(name.checked_sub(1)?).copied(),
            _ => None,
        }
    }

    /// The names an import (GETIMPORT's AUX) reads, outermost first.
    fn names(&self, import: u32) -> Option<Names<'c>> {
        let mut names = Names::default();
        for at in 0..import >> 30 {
            names.push(self.text(import >> (20 - at * 10) & 1023)?);
        }
        Some(names)
    }

    /// With the standard environment a loop prepared for `next` or `ipairs`
    /// iterates the table itself, whatever the generator; otherwise it calls the
    /// generator. Source names one function for both.
    pub(super) fn generators(&mut self) -> Checked<()> {
        for header in std::mem::take(&mut self.prepared) {
            let paths: &[&str] = if self.code[header].code == LOP_FORGPREP_NEXT { &["next", "pairs"] } else { &["ipairs"] };
            let names = match self.generator(header) {
                Some(Generator::Import(import)) => self.names(import),
                Some(Generator::Global(constant)) => self.text(constant).map(|name| {
                    let mut names = Names::default();
                    names.push(name);
                    names
                }),
                None => None,
            };
            if let Some(names) = names.filter(|names| !paths.iter().any(|path| names_path(names, path))) {
                return Err(refused(format!(
                    "a loop prepared for {} iterates through another function ({}) at prototype {}, pc {header}",
                    paths[0],
                    dotted(&names),
                    self.id
                )));
            }
        }
        Ok(())
    }

    /// What the straight line that ends with a header last loaded to its first
    /// register. A loaded function survives the CALL in its own register, whose
    /// results are the loop's generator, state and index (`pairs(t)` calls
    /// `pairs`).
    fn generator(&self, header: usize) -> Option<Generator> {
        let reg = self.code[header].a;
        let mut pc = (0..=header).rev().find(|&pc| pc == 0 || self.targets.has(pc))?;
        let mut held = None;
        while pc < header {
            let word = self.code[pc];
            let Word { code, a, b, c, aux, .. } = word;
            let base = u32::from(a);
            let within = |count: u32| (base..base + count).contains(&u32::from(reg));
            match code {
                LOP_GETIMPORT if a == reg => held = Some(Generator::Import(aux)),
                LOP_GETGLOBAL if a == reg => held = Some(Generator::Global(aux)),
                LOP_CALL | LOP_CALLFB if reg == a => {}
                LOP_CALL | LOP_CALLFB if reg > a && (c == 0 || within(u32::from(c) - 1)) => held = None,
                LOP_GETVARARGS if reg >= a && b == 0 => held = None,
                _ => {
                    let (first, count) = clobbered(word);
                    if (u32::from(first)..u32::from(first) + u32::from(count)).contains(&u32::from(reg)) {
                        held = None;
                    }
                }
            }
            pc += 1 + usize::from(code.has_aux());
        }
        held
    }
}

/// The parts of a path like `math.max`. No library is deeper than the four.
#[derive(Default)]
struct Names<'c> {
    all: [&'c [u8]; 4],
    count: usize,
}

impl<'c> Names<'c> {
    fn push(&mut self, name: &'c [u8]) {
        if let Some(place) = self.all.get_mut(self.count) {
            *place = name;
            self.count += 1;
        }
    }
}

impl<'c> std::ops::Deref for Names<'c> {
    type Target = [&'c [u8]];

    fn deref(&self) -> &Self::Target {
        &self.all[..self.count]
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
