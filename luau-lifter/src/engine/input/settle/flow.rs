//! What is known in the registers wherever control gets, and where it gets: a
//! test whose outcome is known sends it one way only.

use super::*;
use crate::engine::program::Ops;
use std::collections::BTreeSet;

/// A set of registers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::engine::input) struct Regs([u64; 4]);

impl Regs {
    pub fn has(&self, reg: usize) -> bool {
        self.0[reg / 64] >> (reg % 64) & 1 != 0
    }

    pub fn add(&mut self, reg: usize) {
        self.0[reg / 64] |= 1 << (reg % 64);
    }

    fn remove(&mut self, reg: usize) {
        self.0[reg / 64] &= !(1 << (reg % 64));
    }

    /// Those from one up to another.
    pub fn run(from: usize, end: usize) -> Self {
        let mut regs = Self::default();
        (from..end.min(REGISTERS)).for_each(|reg| regs.add(reg));
        regs
    }

    pub fn with(self, other: Self) -> Self {
        Self(std::array::from_fn(|at| self.0[at] | other.0[at]))
    }

    pub fn without(self, other: Self) -> Self {
        Self(std::array::from_fn(|at| self.0[at] & !other.0[at]))
    }

    /// Those below `size`.
    pub fn below(self, size: usize) -> impl Iterator<Item = usize> {
        (0..size.div_ceil(64)).flat_map(move |word| {
            let mut bits = self.0[word];
            std::iter::from_fn(move || {
                let bit = (bits != 0).then(|| bits.trailing_zeros() as usize)?;
                bits &= bits - 1;
                Some(word * 64 + bit).filter(|&reg| reg < size)
            })
        })
    }

    pub fn is_empty(self) -> bool {
        self == Self::default()
    }
}

/// What an operation does with registers, and where it goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Use {
    pub reads: Regs,
    pub writes: Regs,
    /// Nothing asks for what they held.
    pub frees: Regs,
    /// Of a test first if it holds.
    pub ways: [u32; 2],
}

impl Use {
    pub fn next(&self) -> usize {
        self.ways[0] as usize
    }

    /// The registers that do not keep what they had.
    pub fn changes(&self) -> Regs {
        self.writes.with(self.frees)
    }

    /// What something reads from here on, if that is so `behind` it.
    pub fn before(&self, behind: Regs) -> Regs {
        behind.without(self.writes).without(self.frees).with(self.reads)
    }
}

/// A function, and what is known of it before it runs.
pub(super) struct Body<'c, 'a> {
    pub chunk: &'c Chunk<'a>,
    pub function: &'c Function<'a>,
    /// By upvalue: the constant that every closure of it takes.
    pub given: &'c [Option<Value<'a>>],
    /// Closures share them, and see what is in them.
    pub shared: Regs,
    /// And may store there, whenever something is called.
    loose: Regs,
}

/// What a test tells of two registers, or of one.
type Told<'a> = [(Option<u8>, Fact<'a>); 2];

impl<'c, 'a> Body<'c, 'a> {
    /// `stores`: whether a function may store in an upvalue, by itself or through
    /// one in it.
    pub fn new(
        chunk: &'c Chunk<'a>,
        function: &'c Function<'a>,
        given: &'c [Option<Value<'a>>],
        stores: &dyn Fn(usize, usize) -> bool,
    ) -> Self {
        let mut this = Self { chunk, function, given, shared: Regs::default(), loose: Regs::default() };
        // The closure whose captures are read, and the next slot of it.
        let mut child = (0, 0);
        for &word in &function.instructions {
            if let Some(made) = this.made(word) {
                child = (made, 0);
            }
            let Word { code: LOP_CAPTURE, a, b, .. } = word else { continue };
            if a == 1 {
                this.shared.add(b.into());
                if stores(child.0, child.1) {
                    this.loose.add(b.into());
                }
            }
            child.1 += 1;
        }
        this
    }

    fn size(&self) -> usize {
        self.function.max_stack_size.into()
    }

    /// How many blocks with something known in them are looked at: a row of tests
    /// has half as many as it has states, squared.
    pub fn most(&self, blocks: &Blocks<'_>) -> usize {
        (MOST / self.size().max(1)).min(32 * blocks.code.len().max(1 << 10))
    }

    fn constant(&self, at: usize) -> Fact<'a> {
        Value::of(self.chunk, self.function.constants.get(at)).map_or(Fact::ANY, Fact::of)
    }

    /// Do an operation. None for one that is not understood here.
    pub fn step(&self, code: &[Word], pc: usize, env: &mut [Fact<'a>]) -> Option<()> {
        let word = code[pc];
        let Word { a, b, c, aux, .. } = word;
        let (a, b, c) = (usize::from(a), usize::from(b), usize::from(c));
        let fact = match word.code {
            LOP_NOP | LOP_COVERAGE | LOP_PREPVARARGS | LOP_SETUPVAL | LOP_CLOSEUPVALS | LOP_CAPTURE | LOP_JUMP | LOP_JUMPX
            | LOP_JUMPBACK | LOP_RETURN => return Some(()),
            LOP_LOADNIL => Fact::of(Value::Nil),
            LOP_LOADB => Fact::of(Value::Boolean(b != 0)),
            LOP_LOADN => Fact::of(Value::Number(f64::from(word.d()).to_bits())),
            LOP_LOADK => self.constant(word.d() as usize),
            LOP_LOADKX => self.constant(aux as usize),
            LOP_MOVE => env[b],
            LOP_GETUPVAL => self.given.get(b).copied().flatten().map_or(Fact::ANY, Fact::of),
            LOP_NEWTABLE | LOP_DUPTABLE | LOP_NEWCLOSURE | LOP_DUPCLOSURE => Fact::THING,
            LOP_NOT => env[b].turned(),
            LOP_AND | LOP_OR => env[b].chosen(word.code == LOP_OR, env[c]),
            LOP_ANDK | LOP_ORK => env[b].chosen(word.code == LOP_ORK, self.constant(c)),
            LOP_SETGLOBAL | LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN | LOP_SETUDATAKS => return Some(()),
            LOP_GETGLOBAL | LOP_GETIMPORT | LOP_GETTABLE | LOP_GETTABLEKS | LOP_GETTABLEN | LOP_GETUDATAKS | LOP_CONCAT => Fact::ANY,
            LOP_CALL | LOP_CALLFB => {
                env[a..].fill(Fact::ANY);
                return Some(());
            }
            LOP_NAMECALL | LOP_NAMECALLUDATA => {
                env.get_mut(a..a + 2)?.fill(Fact::ANY);
                return Some(());
            }
            LOP_GETVARARGS => {
                let end = if b == 0 { env.len() } else { a + b - 1 };
                env[a..end].fill(Fact::ANY);
                return Some(());
            }
            _ => {
                let act = Act::read(self.chunk, self.function, code, pc, Some(u8::MAX))?;
                let known = |read: &Operand<'a>| match *read {
                    Operand::Reg(reg) => env[usize::from(reg)].known(),
                    Operand::Fixed(value) => Some(value),
                };
                let value = match (act.code, &act.reads[..]) {
                    (LOP_MINUS, [of]) => known(of).and_then(Value::number).map(|number| Value::Number((-number).to_bits())),
                    (LOP_LENGTH, [of]) => match known(of) {
                        Some(Value::Text(text)) => Some(Value::Number((text.len() as f64).to_bits())),
                        _ => None,
                    },
                    (code, [left, right]) => known(left).zip(known(right)).and_then(|(left, right)| left.worked_out(code, right)),
                    _ => None,
                };
                if act.frees < env.len() {
                    env[act.frees..].fill(Fact::ANY);
                }
                for reg in act.writes.iter().map(|&reg| usize::from(reg)) {
                    let value = value.filter(|_| !self.loose.has(reg));
                    *env.get_mut(reg)? = value.map_or(Fact::ANY, Fact::of);
                }
                return Some(());
            }
        };
        env[a] = if self.loose.has(a) { Fact::ANY } else { fact };
        Some(())
    }

    /// What every operation does with the registers; words that are `gone` do
    /// nothing.
    pub fn uses(&self, code: &[Word], gone: &[bool]) -> Option<Vec<Use>> {
        let none = Regs::default();
        let mut all = Vec::with_capacity(code.len());
        // The first register of the open list the next operation takes.
        let mut open = 0;
        for (pc, &word) in code.iter().enumerate() {
            let Word { a, b, .. } = word;
            let one = |reg: u8| {
                let mut regs = none;
                regs.add(reg.into());
                regs
            };
            let run = Regs::run;
            let next = pc as u32 + 1 + u32::from(word.code.has_aux());
            let plain = Use { reads: none, writes: none, frees: none, ways: [next, NONE] };
            if gone.get(pc) == Some(&true) {
                all.push(Use { ways: [pc as u32 + 1, NONE], ..plain });
                continue;
            }
            all.push(match word.code {
                LOP_NOP | LOP_COVERAGE | LOP_PREPVARARGS | LOP_CLOSEUPVALS | LOP_CAPTURE => plain,
                LOP_JUMP | LOP_JUMPX | LOP_JUMPBACK => Use { ways: [target(code, pc)? as u32, NONE], ..plain },
                LOP_LOADNIL | LOP_LOADN | LOP_LOADK | LOP_LOADKX | LOP_GETUPVAL => Use { writes: one(a), ..plain },
                LOP_LOADB => Use { writes: one(a), ways: [target(code, pc)? as u32, NONE], ..plain },
                LOP_MOVE => Use { reads: one(b), writes: one(a), ..plain },
                LOP_SETUPVAL => Use { reads: one(a), ..plain },
                LOP_GETVARARGS if b == 0 => {
                    open = a;
                    Use { frees: run(a.into(), REGISTERS), ..plain }
                }
                LOP_GETVARARGS => Use { writes: run(a.into(), usize::from(a) + usize::from(b) - 1), ..plain },
                LOP_RETURN => {
                    let end = if b == 0 { open.max(a).into() } else { usize::from(a) + usize::from(b) - 1 };
                    Use { reads: run(a.into(), end), ways: [NONE; 2], ..plain }
                }
                _ => {
                    let act = Act::read(self.chunk, self.function, code, pc, Some(open.max(a).max(b)))?;
                    open = act.gives.unwrap_or(open);
                    let mut reads = none;
                    act.reads.iter().for_each(|read| if let Operand::Reg(reg) = *read { reads.add(reg.into()) });
                    act.shares.iter().for_each(|&reg| reads.add(reg.into()));
                    let mut writes = none;
                    act.writes.iter().for_each(|&reg| writes.add(reg.into()));
                    let way = |at: usize| act.ways.get(at).map_or(NONE, |&way| way as u32);
                    Use { reads, writes, frees: run(act.frees, REGISTERS), ways: [way(0), way(1)] }
                }
            });
        }
        Some(all)
    }

    /// By word: the registers something still reads behind it.
    pub fn live(uses: &[Use]) -> Vec<Regs> {
        let mut before = vec![Regs::default(); uses.len() + 1];
        let mut after = vec![Regs::default(); uses.len()];
        let mut more = true;
        while more {
            more = false;
            for (pc, this) in uses.iter().enumerate().rev() {
                let ways = this.ways.iter().filter(|&&way| way != NONE);
                after[pc] = ways.fold(Regs::default(), |all, &way| all.with(before[way as usize]));
                let now = this.before(after[pc]);
                more |= std::mem::replace(&mut before[pc], now) != now;
            }
        }
        after
    }

    /// What is known behind the words of a block.
    fn run(&self, blocks: &Blocks<'_>, block: Block, env: &mut [Fact<'a>]) -> Option<()> {
        let mut pc = block.start as usize;
        while pc < block.end as usize {
            self.step(blocks.code, pc, env)?;
            pc += 1 + usize::from(blocks.code[pc].code.has_aux());
        }
        Some(())
    }

    /// The two values a test compares, with their registers; none for one of truth.
    pub fn tested(&self, word: Word, env: &[Fact<'a>]) -> Option<Told<'a>> {
        let reg = |reg: u8| (Some(reg), env[usize::from(reg)]);
        let fixed = |value: Value<'a>| (None, Fact::of(value));
        Some(match word.code {
            LOP_JUMPIF | LOP_JUMPIFNOT => return None,
            LOP_JUMPXEQKNIL => [reg(word.a), fixed(Value::Nil)],
            LOP_JUMPXEQKB => [reg(word.a), fixed(Value::Boolean(word.aux & 1 != 0))],
            LOP_JUMPXEQKN | LOP_JUMPXEQKS => [reg(word.a), (None, self.constant(word.aux as usize & 0xff_ffff))],
            _ => [reg(word.a), reg(word.aux as u8)],
        })
    }

    /// Both ways of a test with what is known on them: first if it holds.
    pub fn test(&self, word: Word, env: &[Fact<'a>]) -> [Option<Vec<Fact<'a>>>; 2] {
        self.tells(word, env).map(|told| {
            let mut env = env.to_vec();
            told?.into_iter().for_each(|(reg, fact)| if let Some(reg) = reg { env[usize::from(reg)] = fact });
            Some(env)
        })
    }

    /// What a test tells if it holds, and if not; none if it never does that.
    fn tells(&self, word: Word, env: &[Fact<'a>]) -> [Option<Told<'a>>; 2] {
        let compared_as = plain(word.code);
        let sides = self.tested(word, env);
        let outcome = match sides {
            None => env[usize::from(word.a)].holds(),
            Some([(_, left), (_, right)]) => compared(compared_as, left, right),
        };
        [true, false].map(|holds| {
            (outcome != Some(!holds)).then(|| {
                let told = match sides {
                    None => [(Some(word.a), env[usize::from(word.a)].tested(holds)), (None, Fact::ANY)],
                    Some([(first, left), (second, right)]) => {
                        let [left, right] = learned(compared_as, holds, left, right);
                        [(first, left), (second, right)]
                    }
                };
                told.map(|(reg, fact)| (reg.filter(|&reg| !self.loose.has(reg.into())), fact))
            })
        })
    }

    /// Whether a numeric loop has a turn, if that is known.
    pub fn enters(&self, head: Word, env: &[Fact<'a>]) -> Option<bool> {
        let at = |reg: usize| env[usize::from(head.a) + reg].known().and_then(Value::number);
        let (limit, step, first) = (at(0)?, at(1)?, at(2)?);
        // A step of 0 raises.
        (step != 0.0).then_some(if step > 0.0 { first <= limit } else { limit <= first })
    }

    /// Calls `go` with every way control may take from a block: its place in the
    /// exit, where it leads, and what is known there. `env`: what is known at the end
    /// of the block; of no use behind that. `open`: what a test asks is not looked at.
    fn leave(&self, exit: Exit, env: &mut [Fact<'a>], open: bool, mut go: impl FnMut(usize, u32, &mut [Fact<'a>])) {
        let turn = |env: &mut [Fact<'a>], head: Word, more: usize| {
            let first = usize::from(head.a);
            let end = first.saturating_add(3).saturating_add(more).min(env.len());
            env[first..end].fill(Fact::ANY);
        };
        match exit {
            Exit::Goto(to) => go(0, to, env),
            Exit::Test { taken, next, .. } if open => {
                go(0, taken, env);
                go(1, next, env);
            }
            Exit::Test { word, taken, next } => {
                let mut ways = self.tells(word, env);
                // Whether it jumps if it holds.
                if !jumps_if_true(word) {
                    ways.reverse();
                }
                for (side, (told, to)) in ways.into_iter().zip([taken, next]).enumerate() {
                    let Some(told) = told else { continue };
                    let before = told.map(|(reg, fact)| reg.map(|reg| (reg, std::mem::replace(&mut env[usize::from(reg)], fact))));
                    go(side, to, env);
                    before.into_iter().rev().flatten().for_each(|(reg, fact)| env[usize::from(reg)] = fact);
                }
            }
            Exit::Enter { word, body, step, .. } if body == NONE => {
                turn(env, word, 0);
                go(0, step, env);
            }
            Exit::Enter { word, body, out, .. } => {
                let enters = open || self.enters(word, env) != Some(false);
                turn(env, word, 0);
                if enters {
                    go(0, body, env);
                }
                go(1, out, env);
            }
            Exit::Step { word, body, out } => {
                // The function that is called has its registers there.
                turn(env, word, if word.code == LOP_FORGLOOP { REGISTERS } else { 0 });
                go(0, body, env);
                go(1, out, env);
            }
            Exit::Leave => {}
        }
    }
}

/// The comparison a test makes, whichever way it jumps.
pub(super) fn plain(code: OpCode) -> OpCode {
    match code {
        LOP_JUMPIF | LOP_JUMPIFNOT => LOP_JUMPIF,
        LOP_JUMPIFLE | LOP_JUMPIFNOTLE => LOP_JUMPIFLE,
        LOP_JUMPIFLT | LOP_JUMPIFNOTLT => LOP_JUMPIFLT,
        _ => LOP_JUMPIFEQ,
    }
}

pub(super) fn jumps_if_true(word: Word) -> bool {
    match word.code {
        LOP_JUMPIF | LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT => true,
        LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS => word.aux >> 31 == 0,
        _ => false,
    }
}

/// A block, once for each set of numbers that tell states apart.
pub(super) struct Node<'a> {
    pub block: u32,
    /// What is known where it begins, and of which registers: of few.
    env: Vec<Fact<'a>>,
    some: Regs,
    /// Of its exit, in the order of its fields.
    pub ways: [u32; 2],
    /// Control gets there.
    pub live: bool,
}

pub(super) struct Flow<'a> {
    pub nodes: Vec<Node<'a>>,
}

impl<'a> Flow<'a> {
    /// `open`: the blocks whose test stays, whatever it asks. `states`: registers
    /// that make a block another one with each number in them; `live`: by block,
    /// what something reads from there on.
    pub fn run(body: &Body<'_, 'a>, blocks: &Blocks<'_>, open: &[bool], states: &[u8], live: &[Regs]) -> Option<Self> {
        let size = body.size();
        let most = body.most(blocks);
        let mut nodes = vec![Node { block: 0, env: vec![Fact::ANY; size], some: Regs::default(), ways: [NONE; 2], live: false }];
        // By block, or by block and states.
        let mut first = vec![NONE; blocks.all.len()];
        first[0] = 0;
        let mut known: FxHashMap<(u32, Vec<Option<Value<'a>>>), u32> = FxHashMap::default();
        known.insert((0, vec![None; states.len()]), 0);
        let mut copies = vec![0; blocks.all.len()];
        // In the order of the code: what comes in is known before a block then.
        let mut waiting = BTreeSet::from([(0, 0)]);
        let (mut env, mut too_many) = (Vec::with_capacity(size), false);
        while let Some((_, at)) = waiting.pop_first() {
            let node = &mut nodes[at as usize];
            node.ways = [NONE; 2];
            env.clear();
            env.extend_from_slice(&node.env);
            let block = node.block as usize;
            body.run(blocks, blocks.all[block], &mut env)?;
            body.leave(blocks.all[block].exit, &mut env, open[block], |side, block, env| {
                let kept: Vec<Fact<'a>> = states.iter().map(|&state| env[usize::from(state)]).collect();
                for state in states.iter().map(|&state| usize::from(state)).filter(|&state| !live[block as usize].has(state)) {
                    env[state] = Fact::ANY;
                }
                let new = nodes.len() as u32;
                let to = match states {
                    [] => &mut first[block as usize],
                    _ => known.entry((block, states.iter().map(|&state| env[usize::from(state)].known()).collect())).or_insert(NONE),
                };
                if *to == NONE {
                    *to = new;
                }
                let to = *to;
                nodes[at as usize].ways[side] = to;
                if to == new {
                    copies[block as usize] += 1;
                    // A state has a block of its own, so these are none.
                    too_many |= nodes.len() == most || copies[block as usize] > blocks.all.len();
                    let mut some = Regs::default();
                    env.iter().enumerate().filter(|(_, fact)| **fact != Fact::ANY).for_each(|(reg, _)| some.add(reg));
                    nodes.push(Node { block, env: env.to_vec(), some, ways: [NONE; 2], live: false });
                    waiting.insert((block, new));
                } else {
                    let mut more = false;
                    let node = &mut nodes[to as usize];
                    for reg in node.some.below(size) {
                        let met = node.env[reg].meet(env[reg]);
                        more |= std::mem::replace(&mut node.env[reg], met) != met;
                        if met == Fact::ANY {
                            node.some.remove(reg);
                        }
                    }
                    if more {
                        waiting.insert((block, to));
                    }
                }
                states.iter().zip(kept).for_each(|(&state, fact)| env[usize::from(state)] = fact);
            });
            if too_many {
                return None;
            }
        }
        let mut open = vec![0_u32];
        while let Some(at) = open.pop() {
            let node = &mut nodes[at as usize];
            if !std::mem::replace(&mut node.live, true) {
                open.extend(node.ways.into_iter().filter(|&way| way != NONE));
            }
        }
        Some(Self { nodes })
    }

    pub fn live(&self) -> impl Iterator<Item = &Node<'a>> {
        self.nodes.iter().filter(|node| node.live)
    }

    /// Whether a test that is settled says something to a reader, and no code goes
    /// with it that would do anything: it asks again what is known, or it is about
    /// a value, as the 1 of `x and 1 or 2`. `live`: what is read behind each word.
    pub fn repeats(&self, body: &Body<'_, 'a>, blocks: &Blocks<'_>, node: &Node<'a>, uses: &[Use], live: &[Regs]) -> bool {
        let Block { end, exit, .. } = blocks.all[node.block as usize];
        let mut seen = vec![false; blocks.all.len()];
        self.live().for_each(|node| seen[node.block as usize] = true);
        let never = leads(exit).into_iter().zip(node.ways).find(|&(_, way)| way == NONE).map_or(NONE, |(to, _)| to);
        let again = !node.asks_constants(body, blocks);
        let chooses = never != NONE
            && seen[never as usize]
            && matches!(exit, Exit::Test { word: Word { code: LOP_JUMPIF | LOP_JUMPIFNOT, a, .. }, .. } if live[end as usize].has(a.into()))
            && node.value(body, blocks).is_some_and(|(reg, value)| {
                let Block { start, end, .. } = blocks.all[never as usize];
                // `true` may be a flag as well, which nothing gives another value there.
                let writes = || uses[start as usize..end as usize].iter().any(|this| this.writes.has(reg));
                matches!(value, Value::Number(_) | Value::Text(_)) || writes()
            });
        if !again && !chooses {
            return false;
        }
        let mut open = vec![never];
        while let Some(at) = open.pop() {
            if at == NONE || std::mem::replace(&mut seen[at as usize], true) {
                continue;
            }
            let Block { start, end, exit } = blocks.all[at as usize];
            if blocks.code[start as usize..end as usize].iter().any(|word| ACTS.has(word.code)) {
                return false;
            }
            open.extend(leads(exit));
        }
        true
    }
}

/// What a script can tell that it did not happen.
const ACTS: Ops = Ops::of(&[
    LOP_CALL, LOP_CALLFB, LOP_NAMECALL, LOP_NAMECALLUDATA, LOP_SETGLOBAL, LOP_SETUPVAL, LOP_SETTABLE, LOP_SETTABLEKS, LOP_SETTABLEN,
    LOP_SETUDATAKS,
]);

impl<'a> Node<'a> {
    /// What is known at the end of the block.
    pub fn end(&self, body: &Body<'_, 'a>, blocks: &Blocks<'_>) -> Option<Vec<Fact<'a>>> {
        let mut env = self.env.clone();
        body.run(blocks, blocks.all[self.block as usize], &mut env)?;
        Some(env)
    }

    /// Where the block leads that has `value` in a register when it begins, and
    /// what is in it then.
    pub fn follow(
        &self,
        body: &Body<'_, 'a>,
        blocks: &Blocks<'_>,
        reg: u8,
        value: Option<Value<'a>>,
    ) -> impl Iterator<Item = (u32, Option<Value<'a>>)> + use<'a> {
        let mut env = self.env.clone();
        env[usize::from(reg)] = value.map_or(Fact::ANY, Fact::of);
        let block = blocks.all[self.block as usize];
        let known = body.run(blocks, block, &mut env).is_some();
        let mut ways = [None; 2];
        body.leave(block.exit, &mut env, !known, |side, to, env| {
            ways[side] = Some((to, env[usize::from(reg)].known().filter(|_| known))).filter(|_| self.ways[side] != NONE);
        });
        ways.into_iter().flatten()
    }

    /// Whether its exit goes one way only that has two.
    pub fn is_answered(&self, blocks: &Blocks<'_>) -> bool {
        let two = match blocks.all[self.block as usize].exit {
            Exit::Test { .. } => true,
            Exit::Enter { body, .. } => body != NONE,
            _ => false,
        };
        two && self.ways.contains(&NONE)
    }

    /// And whether that makes a difference.
    pub fn is_settled(&self, blocks: &Blocks<'_>) -> bool {
        self.is_answered(blocks) && !matches!(blocks.all[self.block as usize].exit, Exit::Test { taken, next, .. } if taken == next)
    }

    /// The register its exit asks for, and the constant in it.
    fn value(&self, body: &Body<'_, 'a>, blocks: &Blocks<'_>) -> Option<(usize, Value<'a>)> {
        let Exit::Test { word, .. } = blocks.all[self.block as usize].exit else { return None };
        let reg = usize::from(word.a);
        Some((reg, self.end(body, blocks)?[reg].known()?))
    }

    /// Whether its exit asks for constants alone.
    fn asks_constants(&self, body: &Body<'_, 'a>, blocks: &Blocks<'_>) -> bool {
        let Exit::Test { word, .. } = blocks.all[self.block as usize].exit else { return true };
        self.end(body, blocks).is_some_and(|env| match body.tested(word, &env) {
            None => env[usize::from(word.a)].known().is_some(),
            Some(sides) => sides.iter().all(|(_, fact)| fact.known().is_some()),
        })
    }

    /// Each word of the block with what is known in front of it.
    pub fn words(&self, body: &Body<'_, 'a>, blocks: &Blocks<'_>, mut look: impl FnMut(usize, &[Fact<'a>])) -> Option<()> {
        let mut env = self.env.clone();
        let Block { start, end, .. } = blocks.all[self.block as usize];
        let mut pc = start as usize;
        while pc < end as usize {
            look(pc, &env);
            body.step(blocks.code, pc, &mut env)?;
            pc += 1 + usize::from(blocks.code[pc].code.has_aux());
        }
        Some(())
    }
}
