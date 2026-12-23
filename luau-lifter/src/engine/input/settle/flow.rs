//! What is known in the registers wherever control gets, and where it gets: a
//! test whose outcome is known sends it one way only.

use super::*;

/// A set of registers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Regs([u64; 4]);

impl Regs {
    pub fn has(&self, reg: usize) -> bool {
        self.0[reg / 64] >> (reg % 64) & 1 != 0
    }

    pub fn add(&mut self, reg: usize) {
        self.0[reg / 64] |= 1 << (reg % 64);
    }

    pub fn with(self, other: Self) -> Self {
        Self(std::array::from_fn(|at| self.0[at] | other.0[at]))
    }

    pub fn without(self, other: Self) -> Self {
        Self(std::array::from_fn(|at| self.0[at] & !other.0[at]))
    }

    pub fn is_empty(self) -> bool {
        self == Self::default()
    }

    pub fn iter(self) -> impl Iterator<Item = usize> {
        (0..REGISTERS).filter(move |&reg| self.has(reg))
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
    /// Closures share them: any call may store there.
    pub shared: Regs,
}

/// Where control goes on from a block, and with what in the registers; none for
/// a way it never takes.
type Ways<'a> = [Option<(u32, Vec<Fact<'a>>)>; 2];

impl<'c, 'a> Body<'c, 'a> {
    pub fn new(chunk: &'c Chunk<'a>, function: &'c Function<'a>, given: &'c [Option<Value<'a>>]) -> Self {
        let mut shared = Regs::default();
        for word in &function.instructions {
            if let Word { code: LOP_CAPTURE, a: 1, b, .. } = *word {
                shared.add(b.into());
            }
        }
        Self { chunk, function, given, shared }
    }

    fn size(&self) -> usize {
        self.function.max_stack_size.into()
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
                for &reg in &act.writes {
                    *env.get_mut(usize::from(reg))? = value.map_or(Fact::ANY, Fact::of);
                }
                return Some(());
            }
        };
        env[a] = if self.shared.has(a) { Fact::ANY } else { fact };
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
            let run = |from: usize, end: usize| {
                let mut regs = none;
                (from..end.min(REGISTERS)).for_each(|reg| regs.add(reg));
                regs
            };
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
    pub fn tested(&self, word: Word, env: &[Fact<'a>]) -> Option<[(Option<u8>, Fact<'a>); 2]> {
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
        let compared_as = plain(word.code);
        let sides = self.tested(word, env);
        let outcome = match sides {
            None => env[usize::from(word.a)].holds(),
            Some([(_, left), (_, right)]) => compared(compared_as, left, right),
        };
        [true, false].map(|holds| {
            (outcome != Some(!holds)).then(|| {
                let mut env = env.to_vec();
                let told = match sides {
                    None => [(Some(word.a), env[usize::from(word.a)].tested(holds)), (None, Fact::ANY)],
                    Some([(first, left), (second, right)]) => {
                        let [left, right] = learned(compared_as, holds, left, right);
                        [(first, left), (second, right)]
                    }
                };
                for (reg, fact) in told {
                    if let Some(reg) = reg.filter(|&reg| !self.shared.has(reg.into())) {
                        env[usize::from(reg)] = fact;
                    }
                }
                env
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

    fn leave(&self, exit: Exit, env: Vec<Fact<'a>>) -> Ways<'a> {
        let turn = |head: Word, more: usize| {
            let mut env = env.clone();
            let first = usize::from(head.a);
            let end = first.saturating_add(3).saturating_add(more).min(env.len());
            env[first..end].fill(Fact::ANY);
            env
        };
        match exit {
            Exit::Goto(to) => [Some((to, env)), None],
            Exit::Test { word, taken, next } => {
                let mut ways = self.test(word, &env);
                // Whether it jumps if it holds.
                if !jumps_if_true(word) {
                    ways.reverse();
                }
                let [jumps, goes] = ways;
                [jumps.map(|env| (taken, env)), goes.map(|env| (next, env))]
            }
            Exit::Enter { word, body, step, .. } if body == NONE => [Some((step, turn(word, 0))), None],
            Exit::Enter { word, body, out, .. } => {
                let enters = self.enters(word, &env) != Some(false);
                [enters.then(|| (body, turn(word, 0))), Some((out, turn(word, 0)))]
            }
            Exit::Step { word, body, out } => {
                // The function that is called has its registers there.
                let more = if word.code == LOP_FORGLOOP { REGISTERS } else { 0 };
                let env = turn(word, more);
                [Some((body, env.clone())), Some((out, env))]
            }
            Exit::Leave => [None, None],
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
    /// What is known where it begins.
    env: Vec<Fact<'a>>,
    /// Of its exit, in the order of its fields.
    pub ways: [u32; 2],
    /// Control gets there.
    pub live: bool,
}

pub(super) struct Flow<'a> {
    pub nodes: Vec<Node<'a>>,
}

impl<'a> Flow<'a> {
    /// `states`: registers that make a block another one with each number in
    /// them; `live`: by block, what something reads from there on.
    pub fn run(body: &Body<'_, 'a>, blocks: &Blocks<'_>, states: &[u8], live: &[Regs]) -> Option<Self> {
        let size = body.size();
        let most = (MOST / size.max(1)).min(4 * blocks.all.len() + 64);
        let mut nodes = vec![Node { block: 0, env: vec![Fact::ANY; size], ways: [NONE; 2], live: false }];
        let mut known: FxHashMap<(u32, Vec<Option<Value<'a>>>), u32> = FxHashMap::default();
        known.insert((0, vec![None; states.len()]), 0);
        let mut waiting = vec![0_u32];
        while let Some(at) = waiting.pop() {
            let ways = nodes[at as usize].leave(body, blocks)?;
            nodes[at as usize].ways = [NONE; 2];
            for (side, way) in ways.into_iter().enumerate() {
                let Some((block, mut env)) = way else { continue };
                let key: Vec<_> = states.iter().map(|&state| {
                    let state = usize::from(state);
                    if !live[block as usize].has(state) {
                        env[state] = Fact::ANY;
                    }
                    env[state].known()
                }).collect();
                let new = nodes.len() as u32;
                let to = *known.entry((block, key)).or_insert(new);
                nodes[at as usize].ways[side] = to;
                if to == new {
                    if nodes.len() == most {
                        return None;
                    }
                    nodes.push(Node { block, env, ways: [NONE; 2], live: false });
                    waiting.push(new);
                    continue;
                }
                let there = &mut nodes[to as usize].env;
                let mut more = false;
                for (old, new) in there.iter_mut().zip(env) {
                    let met = old.meet(new);
                    more |= std::mem::replace(old, met) != met;
                }
                if more {
                    waiting.push(to);
                }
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
}

impl<'a> Node<'a> {
    /// What is known at the end of the block.
    pub fn end(&self, body: &Body<'_, 'a>, blocks: &Blocks<'_>) -> Option<Vec<Fact<'a>>> {
        let mut env = self.env.clone();
        body.run(blocks, blocks.all[self.block as usize], &mut env)?;
        Some(env)
    }

    fn leave(&self, body: &Body<'_, 'a>, blocks: &Blocks<'_>) -> Option<Ways<'a>> {
        Some(body.leave(blocks.all[self.block as usize].exit, self.end(body, blocks)?))
    }

    /// Whether its exit goes one way only that could go two.
    pub fn is_settled(&self, blocks: &Blocks<'_>) -> bool {
        let two = match blocks.all[self.block as usize].exit {
            Exit::Test { taken, next, .. } => taken != next,
            Exit::Enter { body, .. } => body != NONE,
            _ => false,
        };
        two && self.ways.contains(&NONE)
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
