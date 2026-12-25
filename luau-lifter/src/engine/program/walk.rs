//! The one walk over the code of a chunk. It refuses what Luau never writes,
//! so that no later stage asks whether an index or a register is there, and what
//! no source says. And it notes what the later stages would have to look for in
//! every function again: where it jumps, what it makes and which globals it
//! names.

mod spelled;
#[cfg(test)]
mod tests;

use super::*;
use crate::{
    classes,
    deserializer::chunk::Chunk,
    engine::{budget::Expansion, input::{Guarded, validate_graph}},
};

/// Why a chunk is refused: the kind of it, and the text for a person.
#[derive(Debug)]
pub(in crate::engine) struct Refused {
    pub code: &'static str,
    pub message: String,
}

/// The chunk holds copies the VM made, which [`crate::engine::input`] takes out.
pub(in crate::engine) const GUARDED: &str = "guarded";
/// A loop does not end where Luau has its end.
pub(in crate::engine) const MISPLACED: &str = "loop_layout";

/// In a box, so that an answer fits the registers.
type Checked<T> = Result<T, Box<Refused>>;

/// What all functions say, before what they say of each other.
#[derive(Default)]
pub(in crate::engine) struct Facts {
    pub protos: Vec<Proto>,
    pub creations: Vec<Creation>,
    pub jumps: Vec<Jump>,
    pub lines: Vec<u32>,
    /// Only whether the function itself writes them.
    pub slots: Vec<Slot>,
    pub globals: Vec<u8>,
    /// A global has a name that is reached through `getfenv` only.
    pub hidden: bool,
    pub threads: bool,
    pub distinct_lines: u32,
    /// By line: the last function with code there, counted from 1.
    pub last_on_line: Vec<u32>,
    pub longest: usize,
    /// What the main function takes with all it makes.
    pub expansion: Expansion,
    /// The calls the VM had put copies beside, in the order of the code.
    pub guarded: Vec<Guarded>,
}

/// What is looked at in every operation: which of its fields are registers, as
/// masks, and how many words it has.
#[derive(Clone, Copy)]
struct Look {
    a: u16,
    b: u16,
    c: u16,
    words: u8,
}

const LOOK: [Look; 256] = {
    let mut all = [Look { a: 0, b: 0, c: 0, words: 1 }; 256];
    let mut at = 0;
    while at < ALL.len() {
        let (a, b, c) = match ALL[at] {
            LOP_LOADK | LOP_DUPCLOSURE | LOP_DUPTABLE | LOP_LOADKX | LOP_GETIMPORT | LOP_NEWCLOSURE | LOP_JUMPIFEQ
            | LOP_JUMPIFLE | LOP_JUMPIFLT | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT | LOP_JUMPXEQKN
            | LOP_JUMPXEQKS | LOP_JUMPIF | LOP_JUMPIFNOT | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_NEWTABLE | LOP_LOADB
            | LOP_GETUPVAL | LOP_SETUPVAL | LOP_GETGLOBAL | LOP_SETGLOBAL | LOP_CALL | LOP_CALLFB | LOP_SETLIST | LOP_LOADN
            | LOP_LOADNIL | LOP_FINCONSTRUCT => (true, false, false),
            LOP_GETTABLEKS | LOP_SETTABLEKS | LOP_GETUDATAKS | LOP_SETUDATAKS | LOP_ADDK | LOP_SUBK | LOP_MULK | LOP_DIVK
            | LOP_MODK | LOP_POWK | LOP_IDIVK | LOP_ANDK | LOP_ORK | LOP_MOVE | LOP_NOT | LOP_MINUS | LOP_LENGTH
            | LOP_GETTABLEN | LOP_SETTABLEN | LOP_NAMECALL | LOP_NAMECALLUDATA | LOP_CONSTRUCT | LOP_GETPRIVATEFIELD
            | LOP_SETPRIVATEFIELD => (true, true, false),
            LOP_SUBRK | LOP_DIVRK | LOP_NEWCLASSMEMBER => (true, false, true),
            LOP_CONCAT | LOP_GETTABLE | LOP_SETTABLE | LOP_ADD | LOP_SUB | LOP_MUL | LOP_DIV | LOP_MOD | LOP_POW | LOP_AND
            | LOP_OR | LOP_IDIV => (true, true, true),
            _ => (false, false, false),
        };
        const fn mask(is: bool) -> u16 {
            if is { u16::MAX } else { 0 }
        }
        all[at] = Look { a: mask(a), b: mask(b), c: mask(c), words: 1 + ALL[at].has_aux() as u8 };
        at += 1;
    }
    all
};

/// A bit for each word of a function.
#[derive(Default)]
struct Bits(Vec<u64>);

impl Bits {
    fn clear(&mut self, words: usize) {
        self.0.clear();
        self.0.resize(words / 64 + 1, 0);
    }

    fn set(&mut self, pc: usize) {
        self.0[pc / 64] |= 1 << (pc % 64);
    }

    fn has(&self, pc: usize) -> bool {
        self.0[pc / 64] >> (pc % 64) & 1 != 0
    }

    /// The first that both have.
    fn meet(&self, other: &Self) -> Option<usize> {
        let both = |(at, (&a, &b)): (usize, (&u64, &u64))| (a & b != 0).then(|| at * 64 + (a & b).trailing_zeros() as usize);
        self.0.iter().zip(&other.0).enumerate().find_map(both)
    }
}

/// So many lines a run of words can be on: an offset is a byte.
const NEAR: usize = 256;

struct Walk<'c> {
    chunk: &'c Chunk<'c>,
    facts: Facts,
    /// By function: what it takes with all it makes.
    sizes: Vec<Expansion>,
    /// Functions stand behind all they make, as Luau writes them.
    ordered: bool,
    /// By function, counted from 1: another one has code on a line of it.
    lends: Vec<bool>,
    // ---- the function at hand
    id: usize,
    function: &'c Function<'c>,
    code: &'c [Word],
    size: usize,
    proto: Proto,
    expansion: Expansion,
    /// Where something jumps.
    targets: Bits,
    /// Words nothing may jump to: they are read together with one before.
    inner: Bits,
    /// Where the longer jump before the word at hand goes.
    far: Option<u32>,
    /// It has a jump that O1 would have sent on.
    unthreaded: bool,
    /// The word that gives an open list, and its first register.
    open: Option<(usize, u8)>,
    /// Generic loops whose step has not come yet, by their place in the jumps.
    headers: Vec<usize>,
    /// Loops that are prepared for `next` or `ipairs`.
    prepared: Vec<usize>,
    names: Vec<usize>,
    /// Types are recorded for variables of a function up to here.
    typed: bool,
}

/// Look at every function of a chunk.
pub(in crate::engine) fn walk(chunk: &Chunk<'_>) -> Checked<Facts> {
    let functions = &chunk.functions;
    let graph = || validate_graph(functions, chunk.main).map_err(|message| Box::new(Refused { code: "prototype_graph", message }));
    let Some(main) = functions.get(chunk.main) else {
        graph()?;
        unreachable!("there is no main function");
    };
    if main.num_upvalues != 0 {
        return Err(refused("the main function has upvalues, which nothing gives it".into()));
    }
    let words = functions.iter().map(|function| function.instructions.len()).sum();
    let mut walk = Walk {
        chunk,
        facts: Facts {
            protos: Vec::with_capacity(functions.len()),
            creations: Vec::with_capacity(functions.len()),
            jumps: Vec::with_capacity(words / 8),
            lines: Vec::with_capacity(words),
            slots: Vec::with_capacity(functions.iter().map(|function| usize::from(function.num_upvalues)).sum()),
            globals: vec![0; chunk.string_table.len()],
            threads: true,
            last_on_line: Vec::with_capacity(1024),
            ..Facts::default()
        },
        sizes: Vec::with_capacity(functions.len()),
        ordered: true,
        lends: vec![false; functions.len() + 1],
        id: 0,
        function: main,
        code: &[],
        size: 0,
        proto: Proto::EMPTY,
        expansion: Expansion::default(),
        targets: Bits::default(),
        inner: Bits::default(),
        far: None,
        unthreaded: false,
        open: None,
        headers: Vec::new(),
        prepared: Vec::new(),
        names: Vec::new(),
        typed: false,
    };
    for (id, function) in functions.iter().enumerate() {
        walk.function(id, function)?;
    }
    for (proto, lends) in walk.facts.protos.iter_mut().zip(&walk.lends[1..]) {
        proto.lends_lines = *lends;
    }
    walk.facts.expansion = if walk.ordered { walk.sizes[chunk.main] } else { graph()? };
    Ok(walk.facts)
}

fn refused(message: String) -> Box<Refused> {
    Box::new(Refused { code: "instruction", message })
}

impl<'c> Walk<'c> {
    #[cold]
    fn error(&self, pc: usize, what: &str) -> Box<Refused> {
        refused(format!("prototype {}, pc {pc}: invalid {what}", self.id))
    }

    #[cold]
    fn misplaced(&self, pc: usize, what: &str) -> Box<Refused> {
        Box::new(Refused { code: MISPLACED, message: format!("prototype {}, pc {pc}: {what}", self.id) })
    }

    #[cold]
    fn of_function(&self, what: &str) -> Box<Refused> {
        refused(format!("prototype {}: {what}", self.id))
    }

    fn function(&mut self, id: usize, function: &'c Function<'c>) -> Checked<()> {
        let code = &function.instructions[..];
        (self.id, self.function, self.code) = (id, function, code);
        self.size = usize::from(function.max_stack_size);
        let Some(first) = code.first() else { return Err(self.of_function("empty instruction stream")) };
        if function.num_parameters > function.max_stack_size {
            return Err(self.of_function("parameters exceed register stack"));
        }
        if function.is_vararg != (first.code == LOP_PREPVARARGS && first.a == function.num_parameters) {
            return Err(self.of_function("a `...` that is not put aside"));
        }
        self.constants()?;
        let slots = self.facts.slots.len();
        self.facts.slots.resize(slots + usize::from(function.num_upvalues), Slot::default());
        let (lines, shares_lines) = self.lines();
        let jumps = self.facts.jumps.len();
        let types = function.type_info.as_ref();
        // What a function shares is recorded with that, and stands before the one
        // it is made in.
        self.typed |= types.is_some_and(|types| types.local_types.len() + types.upvalue_types.len() != 0);
        let mut reach = Lines::default();
        let mut ends = false;
        if let Some(last) = self.facts.lines[lines.range()].last() {
            reach = Lines::of(&self.facts.lines, lines.range());
            reach.include(Lines::at(function.line_defined as u32));
            ends = *last == reach.last && matches!(code[code.len() - 1], Word { code: LOP_RETURN, b: 1, .. });
        }
        self.proto = Proto {
            lines,
            shares_lines,
            reach,
            ends,
            typed: self.typed,
            slots: Span::between(slots, self.facts.slots.len()),
            ..Proto::EMPTY
        };
        self.expansion = Expansion { words: code.len(), instances: 1, depth: 1 };
        self.ordered &= function.functions.iter().all(|&child| child < id);
        self.targets.clear(code.len());
        self.inner.clear(code.len());
        (self.far, self.unthreaded, self.open) = (None, false, None);
        let size = u16::from(function.max_stack_size);
        let mut pc = 0;
        while pc < code.len() {
            pc = self.word(pc, size)?;
        }
        if pc != code.len() {
            return Err(self.of_function(&format!("missing AUX at {}", pc - 2)));
        }
        if let Some(at) = self.targets.meet(&self.inner) {
            return Err(self.jumped_into(at));
        }
        if let Some(&open) = self.headers.last() {
            return Err(self.misplaced(self.facts.jumps[open].pc as usize, "invalid FORGPREP/FORGLOOP pair"));
        }
        if !self.prepared.is_empty() {
            self.generators()?;
        }
        self.proto.returns_one &= self.proto.ops.has(LOP_RETURN);
        self.proto.jumps = Span::between(jumps, self.facts.jumps.len());
        // A function with a jump too far for 16 bits is left as it is.
        self.facts.threads &= !self.unthreaded || self.proto.ops.has(LOP_JUMPX);
        self.facts.longest = self.facts.longest.max(code.len());
        self.facts.protos.push(self.proto);
        self.sizes.push(self.expansion);
        Ok(())
    }

    /// The operation at a word, in a function of `size` registers. The word
    /// behind it.
    #[inline(always)]
    fn word(&mut self, pc: usize, size: u16) -> Checked<usize> {
        let word = self.code[pc];
        let look = LOOK[word.code as usize];
        self.proto.ops.insert(word.code);
        // Counted from one, so that none is 0.
        let of = |field: u8, mask: u16| (u16::from(field) + 1) & mask;
        if of(word.a, look.a).max(of(word.b, look.b)).max(of(word.c, look.c)) > size {
            return Err(self.error(pc, "register"));
        }
        self.operation(pc, pc + usize::from(look.words), word)
    }

    /// What nothing may jump to, as a person would call it.
    #[cold]
    fn jumped_into(&self, at: usize) -> Box<Refused> {
        let mut start = at;
        while self.inner.has(start) {
            start -= 1;
        }
        // Not the second word of the one it belongs to.
        start -= usize::from(start > 0 && self.code[start - 1].code.has_aux());
        self.error(start, match self.code[start].code {
            LOP_NAMECALL | LOP_NAMECALLUDATA | LOP_GETPRIVATEFIELD => "method call",
            LOP_NEWCLASS => "class",
            LOP_FINCONSTRUCT => "constructor call",
            LOP_NEWCLOSURE | LOP_DUPCLOSURE => "closure capture list",
            _ => "open result list",
        })
    }

    /// Every string is there, and every number has a spelling.
    fn constants(&self) -> Checked<()> {
        let strings = self.chunk.string_table.len() + self.chunk.private_count();
        // Nearly all of them are right, but texts and numbers come mixed: so each
        // is asked for all at once, whatever it is.
        let (mut last, mut odd) = (0, false);
        for constant in &self.function.constants {
            last = last.max(if let Constant::String(name) = *constant { name } else { 0 });
            odd |= if let Constant::Number(value) = *constant { value.is_nan() } else { false };
            odd |= matches!(constant, Constant::Vector(..) | Constant::VectorD(..) | Constant::String(0));
        }
        if last <= strings && !odd {
            return Ok(());
        }
        for constant in &self.function.constants {
            match *constant {
                Constant::String(name) if name == 0 || name > strings => return Err(self.of_function("invalid string index")),
                Constant::Number(_) | Constant::Vector(..) | Constant::VectorD(..) if !spelled::number(constant) => {
                    return Err(spelled::refused(format!(
                        "a NaN constant whose payload no source spelling makes, in prototype {}",
                        self.id
                    )));
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Decode the lines of the function, and see whether others have some. A
    /// word has the line of the one before it or another one, as it comes: so
    /// all are treated alike, and nothing here depends on it.
    fn lines(&mut self) -> (Span, bool) {
        let facts = &mut self.facts;
        let start = facts.lines.len();
        let Some(lines) = &self.function.lines else { return (Span::between(start, start), false) };
        let own = self.id as u32 + 1;
        let (mut base, mut offset, mut shares) = (0i32, 0u8, false);
        for (words, step) in lines.offsets.chunks(1 << lines.gap).zip(&*lines.steps) {
            base = base.wrapping_add(i32::from_le_bytes(*step));
            if !(0..=LAST_LINE).contains(&base) {
                offset = words.iter().fold(offset, |sum, &delta| sum.wrapping_add(delta));
                facts.lines.resize(facts.lines.len() + words.len(), 0);
                continue;
            }
            let first = base as usize;
            if facts.last_on_line.len() < first + NEAR {
                facts.last_on_line.resize(first + NEAR, 0);
            }
            let near: &mut [u32; NEAR] = facts.last_on_line[first..].first_chunk_mut().expect("room for every offset");
            let mut distinct = 0;
            facts.lines.extend(words.iter().map(|&delta| {
                offset = offset.wrapping_add(delta);
                let line = base as u32 + u32::from(offset);
                let last = std::mem::replace(&mut near[usize::from(offset)], own);
                distinct += u32::from((last == 0) & (line != 0));
                // One of the functions before this, which come in order: that is
                // seldom so, and one test tells it.
                if last.wrapping_sub(1) < own - 1 && line != 0 {
                    shares = true;
                    self.lends[last as usize] = true;
                }
                line
            }));
            facts.distinct_lines += distinct;
        }
        (Span::between(start, facts.lines.len()), shares)
    }

    fn register(&self, pc: usize, index: usize) -> Checked<()> {
        if index < self.size { Ok(()) } else { Err(self.error(pc, "register")) }
    }

    fn constant(&self, pc: usize, index: usize) -> Checked<&'c Constant> {
        self.function.constants.get(index).ok_or_else(|| self.error(pc, "constant index"))
    }

    /// The number of a string, from 1 on.
    fn string(&self, pc: usize, index: usize) -> Checked<usize> {
        match *self.constant(pc, index)? {
            Constant::String(name) => Ok(name),
            _ => Err(self.error(pc, "string constant")),
        }
    }

    fn literal(&self, pc: usize, index: usize) -> Checked<()> {
        match self.constant(pc, index)? {
            Constant::Nil | Constant::Boolean(_) | Constant::Number(_) | Constant::Integer(_) | Constant::String(_)
            | Constant::Vector(..) | Constant::VectorD(..) => Ok(()),
            _ => Err(self.error(pc, "literal constant")),
        }
    }

    /// Arithmetic takes the bits of its constant for a number.
    fn number(&self, pc: usize, index: usize) -> Checked<()> {
        match self.constant(pc, index)? {
            Constant::Number(_) => Ok(()),
            _ => Err(self.error(pc, "number constant")),
        }
    }

    /// Everything about an operation but its plain registers. The word behind
    /// it: `next`, or behind the words that belong to it.
    #[inline(always)]
    fn operation(&mut self, pc: usize, next: usize, word: Word) -> Checked<usize> {
        let (a, b, c) = (usize::from(word.a), usize::from(word.b), usize::from(word.c));
        let aux = word.aux as usize;
        match word.code {
            LOP_LOADK => self.literal(pc, word.d() as usize)?,
            LOP_LOADKX => self.literal(pc, aux)?,
            LOP_GETTABLEKS | LOP_SETTABLEKS => drop(self.string(pc, aux)?),
            LOP_GETUDATAKS | LOP_SETUDATAKS => drop(self.string(pc, aux & 0xffff)?),
            LOP_GETGLOBAL => {
                let name = self.string(pc, aux)?;
                self.proto.loads_library |= self.global(name, 0) & LIBRARY != 0;
            }
            LOP_SETGLOBAL => {
                let name = self.string(pc, aux)?;
                self.global(name, WRITTEN);
            }
            LOP_GETIMPORT => {
                let count = word.aux >> 30;
                // The VM looks at the constant or at the path. Below the names
                // Roblox has bits that mean nothing.
                let names = |path: usize| path as u32 >> (30 - 10 * count);
                let same = matches!(self.constant(pc, word.d() as usize)?, &Constant::Import(path) if names(path) == names(aux));
                if count == 0 || !same {
                    return Err(self.error(pc, "import path"));
                }
                let name = self.string(pc, aux >> 20 & 1023)?;
                for index in 1..count {
                    self.string(pc, aux >> (20 - index * 10) & 1023)?;
                }
                self.proto.loads_library |= self.global(name, 0) & LIBRARY != 0 && count == 1;
            }
            LOP_GETUPVAL => self.upvalue(pc, b)?,
            LOP_SETUPVAL => {
                self.upvalue(pc, b)?;
                self.facts.slots[self.proto.slots.start as usize + b].written = true;
            }
            LOP_CALL | LOP_CALLFB => {
                self.register(pc, a + b.max(c.saturating_sub(1)).max(1) - 1)?;
                if b == 0 {
                    // More than the function has to stand below it.
                    self.take(pc, a + 1)?;
                }
                if c == 0 {
                    self.open = Some((pc, word.a));
                    self.taken_next(next)?;
                }
            }
            LOP_NAMECALL | LOP_NAMECALLUDATA => {
                self.register(pc, a + 1)?;
                // A userdata has an atom in the high half of its key.
                let name = self.string(pc, if word.code == LOP_NAMECALLUDATA { aux & 0xffff } else { aux })?;
                self.method(pc, name)?;
                // The lifter reads it with the CALL that uses it. Compilers
                // always emit them intact.
                match self.code.get(next) {
                    Some(call) if matches!(call.code, LOP_CALL | LOP_CALLFB) && call.a == word.a => self.inner.set(next),
                    _ => return Err(self.error(pc, "method call")),
                }
            }
            LOP_RETURN => {
                if b > 1 {
                    self.register(pc, a + b - 2)?;
                } else if b == 0 {
                    // An open list may start above the last register.
                    if a > self.size {
                        return Err(self.error(pc, "register"));
                    }
                    self.take(pc, a)?;
                }
                self.proto.returns_one &= b == 2;
                self.jump(pc, NOWHERE);
            }
            LOP_GETVARARGS => {
                if b > 1 {
                    self.register(pc, a + b - 2)?;
                } else if b == 0 && a > self.size {
                    return Err(self.error(pc, "register"));
                }
                if !self.function.is_vararg {
                    return Err(self.error(pc, "open result list"));
                }
                if b == 0 {
                    self.open = Some((pc, word.a));
                }
            }
            LOP_SETLIST => {
                if aux == 0 {
                    return Err(self.error(pc, "SETLIST index (must be positive)"));
                }
                if c > 1 {
                    self.register(pc, b + c - 2)?;
                } else if c == 0 {
                    self.take(pc, b)?;
                }
            }
            LOP_NEWCLOSURE | LOP_DUPCLOSURE => return self.closure(pc, word),
            LOP_JUMP | LOP_JUMPBACK | LOP_JUMPIF | LOP_JUMPIFNOT => self.jumps(pc, word.d())?,
            LOP_JUMPX => {
                self.jumps(pc, word.d())?;
                if is_trampoline(self.code, pc) {
                    // It is the jump of the operation behind it, and the word
                    // before only passes it.
                    let jump = self.facts.jumps.pop().expect("itself");
                    self.facts.jumps.pop();
                    self.far = Some(jump.target);
                }
            }
            LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT => {
                self.register(pc, aux)?;
                return self.test(pc, next, word);
            }
            LOP_JUMPXEQKNIL | LOP_JUMPXEQKB => return self.test(pc, next, word),
            LOP_JUMPXEQKN | LOP_JUMPXEQKS => {
                match (word.code, self.constant(pc, aux & 0xff_ffff)?) {
                    (LOP_JUMPXEQKN, Constant::Number(_)) | (LOP_JUMPXEQKS, Constant::String(_)) => {}
                    _ => return Err(self.error(pc, "comparison constant")),
                }
                return self.test(pc, next, word);
            }
            LOP_LOADB => {
                if c != 0 {
                    self.jumps(pc, c as i32)?;
                }
            }
            LOP_ADDK | LOP_SUBK | LOP_MULK | LOP_DIVK | LOP_MODK | LOP_POWK | LOP_IDIVK => self.number(pc, c)?,
            LOP_SUBRK | LOP_DIVRK => self.number(pc, b)?,
            LOP_ANDK | LOP_ORK => self.literal(pc, c)?,
            LOP_CONCAT => {
                if b >= c {
                    return Err(self.error(pc, "CONCAT register range (requires at least two values)"));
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
            LOP_DUPTABLE => self.template(pc, word.d() as usize)?,
            LOP_CONSTRUCT => self.template(pc, aux)?,
            LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3 | LOP_FASTPCALL => {
                self.fast_call(pc, word)?;
            }
            LOP_FORNPREP | LOP_FORNLOOP => {
                self.register(pc, a + 2)?;
                self.jumps(pc, word.d())?;
            }
            LOP_FORGPREP | LOP_FORGPREP_INEXT | LOP_FORGPREP_NEXT => {
                self.register(pc, a + 2)?;
                self.jumps(pc, word.d())?;
                self.headers.push(self.facts.jumps.len() - 1);
                if word.code != LOP_FORGPREP {
                    self.prepared.push(pc);
                }
            }
            LOP_FORGLOOP => self.step(pc, word)?,
            LOP_CAPTURE => return Err(self.error(pc, "capture outside a closure")),
            LOP_NEWCLASS => return self.class(pc),
            // One for each method, right behind what makes the class.
            LOP_NEWCLASSMEMBER => return Err(self.error(pc, "class member outside of its class")),
            LOP_FINCONSTRUCT => match self.code.get(next) {
                Some(&Word { code: LOP_CALL, a: callee, b: 2, .. }) if usize::from(callee) + 1 == a && c == 0 => self.inner.set(next),
                _ => return Err(self.error(pc, "constructor call")),
            },
            LOP_GETPRIVATEFIELD | LOP_SETPRIVATEFIELD => {
                self.upvalue(pc, c)?;
                if aux >> if word.code == LOP_GETPRIVATEFIELD { 10 } else { 8 } != 0 {
                    return Err(self.error(pc, "private member"));
                }
                if aux & classes::NAMECALL != 0 {
                    self.register(pc, a + 1)?;
                    match self.code.get(next) {
                        Some(call) if matches!(call.code, LOP_CALL | LOP_CALLFB) && call.a == word.a => self.inner.set(next),
                        _ => return Err(self.error(pc, "method call")),
                    }
                }
            }
            LOP_PREPVARARGS if pc != 0 => return Err(self.error(pc, "PREPVARARGS")),
            LOP_BREAK => return Err(self.error(pc, "debugger BREAK (original instruction unavailable)")),
            LOP_CMPPROTO => return Err(Box::new(Refused { code: GUARDED, message: String::new() })),
            LOP_NATIVECALL => return Err(self.error(pc, "operation: unsupported runtime opcode NATIVECALL")),
            _ => {}
        }
        Ok(next)
    }

    fn upvalue(&self, pc: usize, slot: usize) -> Checked<()> {
        if slot < usize::from(self.function.num_upvalues) { Ok(()) } else { Err(self.error(pc, "upvalue")) }
    }

    /// Something jumps from `pc` by `offset`: not into the second word of an
    /// operation. Such a word is a NOP, so what is in front of it tells.
    fn jumps(&mut self, pc: usize, offset: i32) -> Checked<()> {
        let target = match (pc + 1).checked_add_signed(offset as isize) {
            Some(to) if to < self.code.len() && (to == 0 || !self.code[to - 1].code.has_aux()) => to,
            _ => return Err(self.error(pc, "jump target")),
        };
        self.targets.set(target);
        self.unthreaded |= self.code[pc].code == LOP_JUMP
            && match self.code[target] {
                word if word.code == LOP_JUMP => word.d() >= 0,
                word => word.code == LOP_RETURN,
            };
        let target = self.far.take().unwrap_or(target as u32);
        self.jump(pc, target);
        Ok(())
    }

    /// Note an operation that moves control. No list is open across it.
    fn jump(&mut self, pc: usize, target: u32) {
        self.open = None;
        self.facts.jumps.push(Jump { pc: pc as u32, target });
    }

    /// A comparison that jumps, or that is a value.
    fn test(&mut self, pc: usize, next: usize, word: Word) -> Checked<usize> {
        if comparison(word, self.code, next).is_some() && !self.targets.has(next) && !self.targets.has(next + 1) {
            self.register(pc, usize::from(self.code[next].a))?;
            self.proto.ops.insert(LOP_LOADB);
            // Both ways lead behind it.
            if next + 2 >= self.code.len() {
                return Err(self.error(next, "jump target"));
            }
            self.targets.set(next + 2);
            self.open = None;
            return Ok(next + 2);
        }
        self.jumps(pc, word.d())?;
        Ok(next)
    }

    /// A closure with its captures, which the lifter reads as one.
    fn closure(&mut self, pc: usize, word: Word) -> Checked<usize> {
        let function = self.function;
        let child = if word.code == LOP_NEWCLOSURE {
            Some(*function.functions.get(word.d() as usize).ok_or_else(|| self.error(pc, "child prototype"))?)
        } else {
            match self.constant(pc, word.d() as usize)? {
                &Constant::Closure(child) => Some(child),
                _ => None,
            }
        };
        let of = child.and_then(|child| Some((child, self.chunk.functions.get(child)?)));
        let (child, inside) = of.ok_or_else(|| self.error(pc, "closure prototype"))?;
        let end = pc + 1 + usize::from(inside.num_upvalues);
        let captures = self.code.get(pc + 1..end).filter(|words| words.iter().all(|word| word.code == LOP_CAPTURE));
        for (at, capture) in captures.ok_or_else(|| self.error(pc, "closure capture list"))?.iter().enumerate() {
            let from = usize::from(capture.b);
            let known = match capture.a {
                0 | 1 => from < self.size,
                2 => from < usize::from(function.num_upvalues),
                // What `classes::lower` left of one.
                _ => !self.chunk.classes.is_empty(),
            };
            if !known {
                return Err(self.error(pc + 1 + at, "capture operand"));
            }
            self.inner.set(pc + 1 + at);
        }
        if end != pc + 1 {
            self.proto.ops.insert(LOP_CAPTURE);
        }
        match self.sizes.get(child) {
            Some(&size) => self.expansion.include(size),
            None => self.ordered = false,
        }
        let home = ProtoId(self.id as u32);
        self.facts.creations.push(Creation { home, child: ProtoId(child as u32), pc: Pc(pc as u32), next: NONE });
        Ok(end)
    }

    /// A class with its methods, which the lifter reads as one.
    #[cold]
    fn class(&mut self, pc: usize) -> Checked<usize> {
        let end = classes::declaration(self.chunk, self.function, pc)
            .map_err(|what| refused(format!("prototype {}, pc {pc}: {what}", self.id)))?;
        let mut at = pc + 2;
        while at < end {
            at = if self.code[at].code == LOP_NEWCLASSMEMBER { at + 2 } else { self.word(at, self.size as u16)? };
        }
        (pc + 2..end).for_each(|at| self.inner.set(at));
        Ok(end)
    }

    /// The constant a DUPTABLE copies must be a table template whose keys are
    /// earlier scalar constants (the loader builds constants in order) and whose
    /// values are scalar constants, `nil` or no value. Luau bakes nothing else
    /// into one: a nested table or a closure would be shared by every copy, which
    /// no constructor spells.
    fn template(&mut self, pc: usize, index: usize) -> Checked<()> {
        let constants = &self.function.constants[..];
        let wrong = |what: &str| Err(refused(format!("prototype {}, pc {pc}: DUPTABLE {what}", self.id)));
        let scalar = |at: usize| matches!(constants.get(at), Some(Constant::Boolean(_)
            | Constant::Number(_) | Constant::Integer(_) | Constant::String(_)
            | Constant::Vector(..) | Constant::VectorD(..)));
        let (keys, pairs) = match constants.get(index) {
            Some(Constant::Table(keys)) => (&keys[..], &[][..]),
            Some(Constant::TableWithConstants(pairs)) => (&[][..], &pairs[..]),
            Some(_) => return wrong("constant is not a table template"),
            None => return wrong("constant index"),
        };
        let entries = || keys.iter().map(|&key| (key, None)).chain(pairs.iter().map(|&(key, value)| (key, Some(value))));
        // The last of two with one name gives the value, but the entry is one.
        self.names.clear();
        self.names.extend(entries().filter_map(|(key, _)| match constants.get(key) {
            Some(&Constant::String(name)) => Some(name),
            _ => None,
        }));
        self.names.sort_unstable();
        if self.names.windows(2).any(|pair| pair[0] == pair[1]) {
            return wrong("template has a name twice");
        }
        for (key, value) in entries() {
            if key >= index || !scalar(key) {
                return wrong("template key is not an earlier scalar constant");
            }
            if let Some(Ok(value)) = value.map(usize::try_from)
                && (value >= index || !matches!(constants[value], Constant::Nil) && !scalar(value))
            {
                return wrong("template value is not an earlier scalar constant");
            }
        }
        Ok(())
    }

    /// The step of a generic loop: of the last one that waits for one.
    fn step(&mut self, pc: usize, word: Word) -> Checked<()> {
        let count = word.aux as usize & 255;
        if count == 0 {
            return Err(self.error(pc, "generic-for result count"));
        }
        self.register(pc, usize::from(word.a) + 2 + count)?;
        self.jumps(pc, word.d())?;
        let Some(header) = self.headers.pop() else {
            return Err(self.misplaced(pc, "FORGLOOP without FORGPREP"));
        };
        let Jump { pc: header, target } = self.facts.jumps[header];
        if self.code[header as usize].a != word.a || target as usize != pc {
            return Err(self.misplaced(header as usize, "invalid FORGPREP/FORGLOOP pair"));
        }
        Ok(())
    }

    // ---- open lists

    /// An operation takes an open list, whose first register is `least` at the
    /// least. The list belongs to one basic block: it is one expression, and a
    /// branch cannot give it from another path.
    fn take(&mut self, pc: usize, least: usize) -> Checked<()> {
        match self.open.take() {
            Some((from, base)) if usize::from(base) >= least => {
                (from + 1..=pc).for_each(|at| self.inner.set(at));
                Ok(())
            }
            _ => Err(self.error(pc, "open result list")),
        }
    }

    /// The open results of a call go to the operation behind it. A pending call
    /// is emitted at its consumer; moving it across a lookup changes effects,
    /// while a scalar snapshot loses the number of values.
    // shortcut: register writes also stop recovery, until a bounded operand proof admits them.
    fn taken_next(&self, mut pc: usize) -> Checked<()> {
        while let Some(&Word { code, b, c, .. }) = self.code.get(pc) {
            match code {
                LOP_CALL | LOP_CALLFB | LOP_RETURN if b == 0 => return Ok(()),
                LOP_SETLIST if c == 0 => return Ok(()),
                // `object:name(f())` looks the method up behind its arguments
                // in the source too.
                LOP_NAMECALL | LOP_NAMECALLUDATA
                    if matches!(self.code.get(pc + 2), Some(Word { code: LOP_CALL | LOP_CALLFB, b: 0, .. })) =>
                {
                    return Ok(());
                }
                LOP_GETPRIVATEFIELD
                    if matches!(self.code.get(pc + 2), Some(Word { code: LOP_CALL | LOP_CALLFB, a, b: 0, .. }) if *a == self.code[pc].a) =>
                {
                    return Ok(());
                }
                // `table.insert(t, f())`: the fast path, then the load of what
                // is called, then the call.
                LOP_FASTCALL | LOP_FASTPCALL if self.only_loads_callee(pc, c) => return Ok(()),
                LOP_NOP | LOP_CLOSEUPVALS | LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3
                | LOP_FASTPCALL | LOP_COVERAGE => pc += 1 + usize::from(code.has_aux()),
                _ => {
                    let message = format!(
                        "prototype {}, pc {pc}: cannot preserve open call results across an operation without a tuple-order proof",
                        self.id
                    );
                    return Err(Box::new(Refused { code: "open_call_order", message }));
                }
            }
        }
        Ok(())
    }

    /// Whether the words between a fast path and the call it stands for, which
    /// takes an open list, only load what is called: GETIMPORT, MOVE or GETUPVAL
    /// (an alias), GETTABLEKS of a library alias (`local m = math`), or GETGLOBAL
    /// then GETTABLEKS past 1023 constants.
    fn only_loads_callee(&self, pc: usize, skip: u8) -> bool {
        let call = pc + 1 + usize::from(skip);
        let Some(&Word { code: LOP_CALL, a: callee, b: 0, .. }) = self.code.get(call) else { return false };
        let mut at = pc + 1;
        while at < call {
            let Word { code, a, b, .. } = self.code[at];
            let loads = match code {
                LOP_GETIMPORT | LOP_GETGLOBAL | LOP_MOVE | LOP_GETUPVAL => a == callee,
                // The table is an alias below the arguments or the callee's own register.
                LOP_GETTABLEKS => a == callee && b <= callee,
                _ => false,
            };
            if !loads {
                return false;
            }
            at += 1 + usize::from(code.has_aux());
        }
        at == call
    }

    // ---- globals

    /// Know the global called so, and whether something stores to it.
    fn global(&mut self, name: usize, written: u8) -> u8 {
        let Some(at) = name.checked_sub(1) else { return 0 };
        let known = &mut self.facts.globals[at];
        if *known & SEEN == 0 {
            let name = self.chunk.string_table[at];
            *known |= SEEN;
            if is_builtin(name) {
                *known |= BUILTIN;
            } else if is_library(name) {
                *known |= BUILTIN | LIBRARY;
            } else if !is_name(name) {
                self.facts.hidden = true;
            }
        }
        *known |= written;
        *known
    }
}
