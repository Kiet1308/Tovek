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
        Constant::VectorD(x, y, z, _) => double(x) && double(y) && double(z),
        Constant::Vector(x, y, z, _) => single(x) && single(y) && single(z),
        _ => true,
    }
}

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
        if let Some(known) = name.checked_sub(1).map(|at| &mut self.facts.globals[at]) {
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
        let paths = if word.code == LOP_FASTPCALL {
            [&["pcall"][..], &["xpcall"][..]].get(usize::from(word.a)).copied()
        } else {
            builtins::builtin_paths(word.a)
        };
        let Some((import, fields)) = self.fallback(pc, usize::from(word.c)) else { return Ok(()) };
        let Some(mut names) = self.names(import) else { return Ok(()) };
        for field in fields {
            let Some(name) = self.text(field) else { return Ok(()) };
            names.push(name);
        }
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

    /// The import word the fallback call of a builtin loads, and the constants
    /// of the fields it then reads off it: a function with over 1023 constants
    /// cannot name `math.lerp` in one import, so it imports `math` and reads
    /// `lerp`.
    fn fallback(&self, pc: usize, skip: usize) -> Option<(u32, Vec<u32>)> {
        let call = pc + 1 + skip;
        let &Word { code: LOP_CALL | LOP_CALLFB, a: base, .. } = self.code.get(call)? else { return None };
        let mut at = pc + 1;
        let mut import = None;
        while at < call {
            let word = self.code[at];
            match word.code {
                LOP_GETIMPORT if word.a == base => import = Some((word.aux, Vec::new())),
                LOP_GETTABLEKS if word.a == base && word.b == base => {
                    if let Some((_, fields)) = &mut import {
                        fields.push(word.aux);
                    }
                }
                _ => {}
            }
            at += 1 + usize::from(word.code.has_aux());
        }
        import
    }

    fn text(&self, constant: u32) -> Option<&'c [u8]> {
        match self.function.constants.get(constant as usize) {
            Some(Constant::String(name)) => self.chunk.string_table.get(name.checked_sub(1)?).copied(),
            _ => None,
        }
    }

    /// The names an import (GETIMPORT's AUX) reads, outermost first.
    fn names(&self, import: u32) -> Option<Vec<&'c [u8]>> {
        (0..import >> 30).map(|at| self.text(import >> (20 - at * 10) & 1023)).collect()
    }

    /// With the standard environment a loop prepared for `next` or `ipairs`
    /// iterates the table itself, whatever the generator; otherwise it calls the
    /// generator. Source names one function for both.
    pub(super) fn generators(&mut self) -> Checked<()> {
        for header in std::mem::take(&mut self.prepared) {
            let paths: &[&str] = if self.code[header].code == LOP_FORGPREP_NEXT { &["next", "pairs"] } else { &["ipairs"] };
            let names = match self.generator(header) {
                Some(Generator::Import(import)) => self.names(import),
                Some(Generator::Global(constant)) => self.text(constant).map(|name| vec![name]),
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

/// Whether import `names` spell the dotted `path`.
fn names_path(names: &[&[u8]], path: &str) -> bool {
    path.split('.').map(str::as_bytes).eq(names.iter().copied())
}

/// Import `names` as the dotted path source writes.
fn dotted(names: &[&[u8]]) -> String {
    names.iter().map(|name| String::from_utf8_lossy(name)).collect::<Vec<_>>().join(".")
}
