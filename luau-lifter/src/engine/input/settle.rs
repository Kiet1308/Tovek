//! Code that answers a question it asks: a test of a constant, or of what an
//! earlier test has told, and a loop that has no turn. What can never run goes,
//! and the test with it. And state machines: a loop that only asks a number which
//! of its arms comes next, and arms that only say which number that is. They are
//! put behind each other as they run.
//!
//! No operation that does anything is changed, moved over another one or written
//! twice: only tests go whose outcome is known, and the constants that nothing
//! asks for any more. [`proof`] runs both side by side to see that it is so.
//!
//! Asked for only where [`crate::engine::ssa`] saw such a test.

mod cut;
mod facts;
mod flow;
mod proof;
mod said;

use super::{
    Before, exchange,
    act::{Act, Operand, REGISTERS, Value, target},
    layout::{Behind, Block, Blocks, Exit, NONE},
};
use crate::{
    deserializer::{
        chunk::Chunk,
        constant::Constant,
        function::{DebugLocal, Function},
    },
    instruction::Word,
    op_code::OpCode::{self, *},
};
use cut::{Cut, leads};
use facts::{Fact, compared, learned};
pub(super) use flow::Regs;
use flow::{Body, Flow, Node, Use, plain};
use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::OnceCell;

/// So many registers at so many places are looked at in one function.
const MOST: usize = 1 << 20;
/// What one round takes out may settle something else.
const ROUNDS: usize = 32;

/// By function and upvalue: the constant that every closure of it takes. None
/// for a function nothing makes.
type Given<'a> = Vec<Option<Vec<Option<Value<'a>>>>>;

/// Words of a function that stay as they are.
#[derive(Clone, Copy, Debug)]
pub(in crate::engine) struct Kept {
    pub id: usize,
    pub start: u32,
    pub end: u32,
}

/// Settle what the functions of a chunk ask. Those that changed, as they were.
/// `kept`: a function that Luau copied and its copies, which are calls. `known`:
/// what [`settles`] has told of one.
pub(in crate::engine) fn settle<'a>(chunk: &mut Chunk<'a>, kept: &[Kept], known: Option<Settled>) -> Vec<Before<'a>> {
    let count = chunk.functions.len();
    let mut given: Given<'a> = vec![None; count];
    let written = written(chunk);
    let stores = |child: usize, slot: usize| written.as_ref().is_none_or(|written| written[child][slot]);
    let mut done: Vec<Before<'a>> = Vec::new();
    // By function: something in it goes because of what it is given.
    let mut leans = vec![false; count];
    // What is made stands before what makes it.
    for id in (0..count).rev() {
        let function = &chunk.functions[id];
        let own = given[id].clone().unwrap_or_default();
        let body = Body::new(chunk, function, &own, &stores);
        let settled = match &known {
            Some(Settled(of, made)) if *of == id && own.iter().all(Option::is_none) => Some(made.clone()),
            _ => body.settled(&of(kept, id)),
        };
        leans[id] = settled.is_some() && own.iter().any(Option::is_some);
        let code = settled.as_ref().map_or(&function.instructions, |(code, _)| code);
        if written.as_ref().and_then(|written| body.hands_out(code, written, &mut given)).is_none() {
            children(function).for_each(|child| given[child] = Some(Vec::new()));
        }
        done.extend(settled.map(|(code, from)| Before { left_out: body.left_out(&from), ..changed(id, function, code, &from) }));
    }
    exchange(chunk, &mut done);
    // What was taken for a constant has to be that wherever such a closure is made.
    let holds = (0..count).all(|id| {
        let function = &chunk.functions[id];
        let own = given[id].clone().unwrap_or_default();
        let code = &function.instructions;
        !children(function).any(|child| leans[child]) || Body::new(chunk, function, &own, &stores).agrees(code, code, &[], Some(&given))
    });
    if !holds {
        exchange(chunk, &mut done);
        done.clear();
    }
    done
}

/// A function that answers something it asks by itself, and its code without that.
pub(in crate::engine) struct Settled(usize, Made);

/// `stores`: whether a function may store in an upvalue, by itself or through one
/// in it.
pub(in crate::engine) fn settles(chunk: &Chunk<'_>, id: usize, kept: &[Kept], stores: &dyn Fn(usize, usize) -> bool) -> Option<Settled> {
    let made = Body::new(chunk, &chunk.functions[id], &[], stores).settled(&of(kept, id))?;
    Some(Settled(id, made))
}

fn of(kept: &[Kept], id: usize) -> Vec<Kept> {
    kept.iter().filter(|kept| kept.id == id).copied().collect()
}

/// The functions a function can make.
pub(in crate::engine) fn children<'c>(function: &'c Function<'_>) -> impl Iterator<Item = usize> + use<'c> {
    let shared = function.constants.iter().filter_map(|constant| match *constant {
        Constant::Closure(child) => Some(child),
        _ => None,
    });
    function.functions.iter().copied().chain(shared)
}

/// By function and upvalue: whether it or a function in it may store there.
/// None if functions do not stand behind those they make.
fn written(chunk: &Chunk<'_>) -> Option<Vec<Vec<bool>>> {
    let mut written: Vec<Vec<bool>> = Vec::with_capacity(chunk.functions.len());
    for function in &chunk.functions {
        let mut own = vec![false; function.num_upvalues.into()];
        // The slots of the closure whose captures are read.
        let mut inner: &[bool] = &[];
        for word in &function.instructions {
            match word.code {
                LOP_SETUPVAL => *own.get_mut(usize::from(word.b))? = true,
                LOP_NEWCLOSURE => inner = written.get(*function.functions.get(word.d() as usize)?)?,
                LOP_DUPCLOSURE => match function.constants.get(word.d() as usize)? {
                    Constant::Closure(child) => inner = written.get(*child)?,
                    _ => return None,
                },
                LOP_CAPTURE => {
                    let (&first, rest) = inner.split_first()?;
                    inner = rest;
                    if word.a == 2 {
                        *own.get_mut(usize::from(word.b))? |= first;
                    }
                }
                _ => {}
            }
        }
        written.push(own);
    }
    Some(written)
}

/// The function with other code, `from` the words of the old one.
fn changed<'a>(id: usize, function: &Function<'a>, code: Vec<Word>, from: &[u32]) -> Before<'a> {
    let mut new = Before { id, instructions: code, moved: true, ..Before::default() };
    if !from.is_sorted() {
        return new;
    }
    new.moved = function.moved;
    new.lines = function.lines.as_ref().map(|lines| lines.of(from));
    let place = |pc: usize| from.partition_point(|&from| (from as usize) < pc);
    let still = |start: usize, end: usize| start == end || place(start) != place(end);
    new.debug_locals = function.debug_locals.iter().filter(|local| still(local.start_pc, local.end_pc)).cloned().collect();
    for local in &mut new.debug_locals {
        (local.start_pc, local.end_pc) = (place(local.start_pc), place(local.end_pc));
    }
    let types = function.type_info.iter().flat_map(|types| &types.local_types);
    new.local_types = types.filter(|local| still(local.start_pc, local.end_pc)).cloned().collect();
    for local in &mut new.local_types {
        (local.start_pc, local.end_pc) = (place(local.start_pc), place(local.end_pc));
    }
    new
}

/// Code, and of each word the one it was.
type Made = (Vec<Word>, Vec<u32>);

impl<'a> Body<'_, 'a> {
    fn settled(&self, kept: &[Kept]) -> Option<Made> {
        let mut done: Option<Made> = None;
        for _ in 0..ROUNDS {
            let code = done.as_ref().map_or(&self.function.instructions, |(code, _)| code);
            let origin = done.as_ref().map(|(_, from)| &from[..]);
            let Some(((new, mut from), states)) = self.once(code, origin, kept) else { break };
            if !self.agrees(code, &new, &states, None) {
                break;
            }
            if let Some((_, before)) = &done {
                from.iter_mut().for_each(|from| *from = before[*from as usize]);
            }
            done = Some((new, from));
        }
        done
    }

    /// `origin`: which words of the function these were. With the registers that
    /// told the states, if there was a machine.
    fn once(&self, code: &[Word], origin: Option<&[u32]>, kept: &[Kept]) -> Option<(Made, Vec<u8>)> {
        let blocks = Blocks::split(code)?;
        if !blocks.all.iter().any(|block| matches!(block.exit, Exit::Test { .. } | Exit::Enter { .. })) {
            return None;
        }
        // Few functions get further than that.
        let used = OnceCell::new();
        let used = || used.get_or_init(|| self.uses(code, &[]).map(|uses| (Body::live(&uses), uses))).as_ref();
        let was = |pc: u32| origin.map_or(pc, |origin| origin.get(pc as usize).copied().unwrap_or(pc));
        let stays = |block: &Block| kept.iter().any(|kept| (kept.start..kept.end).contains(&was(block.end)));
        let mut open: Vec<bool> = blocks.all.iter().map(stays).collect();
        let flow = loop {
            let flow = Flow::run(self, &blocks, &open, &[], &[])?;
            if !flow.live().any(|node| node.is_settled(&blocks)) {
                break flow;
            }
            let (live, uses) = used()?;
            let told = |node: &&Node<'a>| node.is_settled(&blocks) && flow.repeats(self, &blocks, node, uses, live);
            let told: Vec<u32> = flow.live().filter(told).map(|node| node.block).collect();
            if told.is_empty() {
                break flow;
            }
            told.into_iter().for_each(|block| open[block as usize] = true);
        };
        if flow.live().any(|node| node.is_settled(&blocks)) {
            let fixed = self.fixed(&blocks, &flow)?;
            let declared = self.declared()?;
            let declares = |pc: usize, word: Word| declared.contains(&(was(pc as u32) as usize, word.a));
            let made = Cut::of(&blocks, &flow)?.done(self, &used()?.0, &|pc, word| self.is_pure(&fixed, pc, word) && !declares(pc, word));
            return Some((made?, Vec::new()));
        }
        let states = self.states(&blocks, &flow)?;
        if states.is_empty() {
            return None;
        }
        let (live, uses) = used()?;
        let begins: Vec<Regs> = blocks.all.iter().map(|block| uses[block.start as usize].before(live[block.start as usize])).collect();
        states.into_iter().find_map(|(states, tests)| Some((self.unfold(&blocks, &open, live, &begins, &states, &tests)?, states)))
    }

    /// By word: an operation on constants that gives another one.
    fn fixed(&self, blocks: &Blocks<'_>, flow: &Flow<'a>) -> Option<Vec<bool>> {
        let mut fixed = vec![true; blocks.code.len()];
        for node in flow.live() {
            let mut env = Vec::new();
            node.words(self, blocks, |pc, known| {
                env.clear();
                env.extend_from_slice(known);
                let word = blocks.code[pc];
                fixed[pc] &= works_out(word.code)
                    && self.step(blocks.code, pc, &mut env).is_some()
                    && env[usize::from(word.a)].known().is_some();
            })?;
        }
        Some(fixed)
    }

    /// Whether an operation only leaves a value in a register.
    fn is_pure(&self, fixed: &[bool], pc: usize, word: Word) -> bool {
        !self.shared.has(word.a.into())
            && match word.code {
                LOP_LOADB => word.c == 0,
                LOP_LOADNIL | LOP_LOADN | LOP_LOADK | LOP_LOADKX | LOP_MOVE | LOP_NOT | LOP_AND | LOP_OR | LOP_ANDK | LOP_ORK
                | LOP_GETUPVAL | LOP_NEWTABLE | LOP_DUPTABLE | LOP_NEWCLOSURE | LOP_DUPCLOSURE => true,
                code => works_out(code) && fixed[pc],
            }
    }

    /// The words that give a variable with a name the only value it has, and its
    /// register: that says something, though nothing asks for it any more.
    fn declared(&self) -> Option<Vec<(usize, u8)>> {
        let named: Vec<&DebugLocal> = self.function.debug_locals.iter().filter(|local| local.name_index != 0).collect();
        if named.is_empty() {
            return Some(Vec::new());
        }
        let uses = self.uses(&self.function.instructions, &[])?;
        let writes = |pc: usize, reg: u8| uses[pc].writes.has(reg.into());
        Some(named.into_iter().filter_map(|local| {
            let first = (0..local.start_pc.min(uses.len())).rev().find(|&pc| writes(pc, local.register))?;
            let next = local.start_pc..local.end_pc.min(uses.len());
            (uses[first].next() == local.start_pc && !next.into_iter().any(|pc| writes(pc, local.register))).then_some((first, local.register))
        }).collect())
    }

    /// The constants its closures take, as far as they are the same everywhere.
    fn hands_out(&self, code: &[Word], written: &[Vec<bool>], given: &mut Given<'a>) -> Option<()> {
        if !code.iter().any(|word| word.code == LOP_CAPTURE) {
            return Some(());
        }
        let blocks = Blocks::split(code)?;
        let flow = Flow::run(self, &blocks, &vec![false; blocks.all.len()], &[], &[])?;
        for node in flow.live() {
            node.words(self, &blocks, |pc, env| {
                let Some(child) = self.made(code[pc]) else { return };
                let captures = code[pc + 1..].iter().zip(&written[child]).map(|(word, &written)| match *word {
                    _ if written => None,
                    Word { a: 0, b, .. } if b != code[pc].a && !self.shared.has(b.into()) => env[usize::from(b)].known(),
                    Word { a: 2, b, .. } => self.given.get(usize::from(b)).copied().flatten(),
                    _ => None,
                });
                match &mut given[child] {
                    Some(known) if known.is_empty() => {}
                    Some(known) => known.iter_mut().zip(captures).for_each(|(known, new)| *known = known.filter(|_| *known == new)),
                    none => *none = Some(captures.collect()),
                }
            })?;
        }
        Some(())
    }

    /// The function an operation makes.
    fn made(&self, word: Word) -> Option<usize> {
        match word.code {
            LOP_NEWCLOSURE => self.function.functions.get(word.d() as usize).copied(),
            LOP_DUPCLOSURE => match self.function.constants.get(word.d() as usize) {
                Some(&Constant::Closure(child)) => Some(child),
                _ => None,
            },
            _ => None,
        }
    }

    /// Registers that may tell the states of a machine: tests ask two of them or
    /// more for numbers. With what is copied there, and the blocks of the tests.
    fn states(&self, blocks: &Blocks<'_>, flow: &Flow<'a>) -> Option<Vec<(Vec<u8>, Vec<u32>)>> {
        // The register, its tests, the number of the first and whether another asks
        // for a different one.
        let mut found: Vec<(u8, Vec<u32>, Value<'a>, bool)> = Vec::new();
        for node in flow.live() {
            let Exit::Test { word, .. } = blocks.all[node.block as usize].exit else { continue };
            // These never ask for a number.
            if matches!(word.code, LOP_JUMPIF | LOP_JUMPIFNOT | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKS) {
                continue;
            }
            let number = |fact: Fact<'a>| fact.known().filter(|value| value.number().is_some());
            let (reg, value) = match self.tested(word, &node.end(self, blocks)?) {
                Some([(Some(reg), left), (_, right)]) if left.known().is_none() && number(right).is_some() => (reg, number(right)?),
                Some([(_, left), (Some(reg), right)]) if right.known().is_none() && number(left).is_some() => (reg, number(left)?),
                _ => continue,
            };
            if self.shared.has(reg.into()) || node.is_settled(blocks) {
                continue;
            }
            let at = found.iter().position(|(known, ..)| *known == reg).unwrap_or_else(|| {
                found.push((reg, Vec::new(), value, false));
                found.len() - 1
            });
            found[at].1.push(node.block);
            found[at].3 |= value != found[at].2;
        }
        found.retain(|found| found.3);
        found.sort_by_key(|(_, tests, ..)| std::cmp::Reverse(tests.len()));
        found.retain(|(reg, tests, ..)| self.is_constant(blocks, flow, *reg, tests));
        Some(found.into_iter().map(|(reg, tests, ..)| {
            let mut states = vec![reg];
            let mut at = 0;
            while at < states.len() && states.len() < 8 {
                let to = states[at];
                for word in blocks.code.iter().filter(|word| word.code == LOP_MOVE && word.a == to) {
                    if !states.contains(&word.b) && !self.shared.has(word.b.into()) {
                        states.push(word.b);
                    }
                }
                at += 1;
            }
            (states, tests)
        }).collect())
    }

    /// Whether a register holds a constant at each of some tests, whatever way
    /// leads there: one of a few.
    fn is_constant(&self, blocks: &Blocks<'_>, flow: &Flow<'a>, reg: u8, tests: &[u32]) -> bool {
        let mut nodes = vec![None; blocks.all.len()];
        flow.live().for_each(|node| nodes[node.block as usize] = Some(node));
        let asks = marked(blocks, tests);
        // Tests tell the states apart, so there are hardly more of them: other
        // numbers are counted.
        let mut left = vec![tests.len() + 8; blocks.all.len()];
        // What is in it at a block; none if nobody knows, and nothing else then.
        let mut held: FxHashSet<(u32, Option<Value<'a>>)> = FxHashSet::default();
        let mut waiting = vec![(0, None)];
        while let Some((at, value)) = waiting.pop() {
            if held.contains(&(at, None)) || !held.insert((at, value)) {
                continue;
            }
            left[at as usize] -= 1;
            if value.is_none() && asks[at as usize] || left[at as usize] == 0 || held.len() > self.most(blocks) {
                return false;
            }
            waiting.extend(nodes[at as usize].into_iter().flat_map(|node| node.follow(self, blocks, reg, value)));
        }
        true
    }

    /// The code with a copy of the tests for each number in `states`. None if some
    /// of the tests still ask, or anything but tests would stand there twice.
    fn unfold(
        &self,
        blocks: &Blocks<'_>,
        open: &[bool],
        live: &[Regs],
        begins: &[Regs],
        states: &[u8],
        tests: &[u32],
    ) -> Option<Made> {
        let flow = Flow::run(self, blocks, open, states, begins)?;
        let fixed = self.fixed(blocks, &flow)?;
        let mut seen = vec![0_u32; blocks.all.len()];
        let asks = marked(blocks, tests);
        for node in flow.live() {
            seen[node.block as usize] += 1;
            if asks[node.block as usize] && !node.is_settled(blocks) {
                return None;
            }
        }
        let code = blocks.code;
        for node in flow.live().filter(|node| seen[node.block as usize] > 1) {
            let Block { start, end, exit } = blocks.all[node.block as usize];
            let mut pc = start as usize;
            while pc < end as usize {
                if !self.is_pure(&fixed, pc, code[pc]) {
                    return None;
                }
                pc += 1 + usize::from(code[pc].code.has_aux());
            }
            if !matches!(exit, Exit::Goto(_) | Exit::Leave) && !node.is_settled(blocks) {
                return None;
            }
        }
        let mut place = vec![NONE; flow.nodes.len()];
        let places = flow.nodes.iter().zip(&mut place).filter(|(node, _)| node.live);
        places.zip(0..).for_each(|((_, place), new)| *place = new);
        let steps = blocks.steps()?;
        let mut all: Vec<Block> = Vec::new();
        let to = |way: u32| if way == NONE { NONE } else { place[way as usize] };
        for node in flow.live() {
            let block = blocks.all[node.block as usize];
            let [first, second] = node.ways.map(to);
            let exit = match block.exit {
                _ if node.is_answered(blocks) => Exit::Goto(if first == NONE { second } else { first }),
                Exit::Goto(_) => Exit::Goto(first),
                Exit::Test { word, .. } => Exit::Test { word, taken: first, next: second },
                Exit::Enter { word, body, .. } if body == NONE => Exit::Enter { word, body: NONE, step: first, out: NONE },
                Exit::Enter { word, step, .. } => Exit::Enter { word, body: first, step, out: second },
                Exit::Step { word, .. } => Exit::Step { word, body: first, out: second },
                Exit::Leave => Exit::Leave,
            };
            all.push(Block { exit, ..block });
        }
        // A `for` has its end, whether or not a turn gets there.
        let stepped: FxHashSet<(u8, u32)> = all.iter().filter_map(|block| match block.exit {
            Exit::Step { word, body, .. } => Some((word.a, body)),
            _ => None,
        }).collect();
        let was: Vec<u32> = flow.live().map(|node| node.block).collect();
        for (at, was) in was.into_iter().enumerate() {
            let Exit::Enter { word, body, out, .. } = all[at].exit else { continue };
            if body == NONE || stepped.contains(&(word.a, body)) {
                continue;
            }
            let Exit::Enter { body: old, .. } = blocks.all[was as usize].exit else { return None };
            let Block { end, exit: Exit::Step { word, .. }, .. } = blocks.all[*steps.get(&(word.a, old))? as usize] else { return None };
            all.push(Block { start: end, end, exit: Exit::Step { word, body, out } });
        }
        let (code, from) = Blocks { code, all }.laid(Behind::Most)?;
        let gone = vec![false; code.len()];
        Cut { code, from, gone }.done(self, live, &|pc, word| self.is_pure(&fixed, pc, word))
    }
}

/// By block: whether it is one of some.
fn marked(blocks: &Blocks<'_>, some: &[u32]) -> Vec<bool> {
    let mut marked = vec![false; blocks.all.len()];
    some.iter().for_each(|&at| marked[at as usize] = true);
    marked
}

/// Operations that only depend on their operands, if those are constants.
fn works_out(code: OpCode) -> bool {
    matches!(
        code,
        LOP_ADD | LOP_SUB | LOP_MUL | LOP_DIV | LOP_MOD | LOP_POW | LOP_IDIV | LOP_ADDK | LOP_SUBK | LOP_MULK | LOP_DIVK | LOP_MODK
            | LOP_POWK | LOP_IDIVK | LOP_SUBRK | LOP_DIVRK | LOP_MINUS | LOP_LENGTH
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::input::{Input, VerifiedChunk};

    fn chunk(bytes: &'static [u8]) -> Chunk<'static> {
        let Ok(Input::Program(VerifiedChunk { chunk, .. })) = Input::read(bytes, 1, Default::default()) else { panic!("no program") };
        chunk
    }

    const TESTS: &[u8] = include_bytes!("../../../tests/fixtures/settled_tests_O1.luaubc");
    const STATES: &[u8] = include_bytes!("../../../tests/fixtures/states_in_a_row_O0.luaubc");

    /// The proof stands between a mistake here and wrong output, so it has to see
    /// every change of what the code does.
    #[test]
    fn code_that_does_something_else_does_not_agree() {
        let mut wrong = 0;
        for bytes in [TESTS, STATES] {
            let chunk = chunk(bytes);
            for function in &chunk.functions {
                let body = Body::new(&chunk, function, &[], &|_, _| true);
                let old = &function.instructions;
                let Some(((new, _), states)) = body.once(old, None, &[]) else { continue };
                assert!(body.agrees(old, &new, &states, None));
                for pc in 0..new.len() {
                    let word = new[pc];
                    let others = match word.code {
                        // One that stays may have an answer too, so nothing is no other answer.
                        LOP_JUMPIF => vec![Word { code: LOP_JUMPIFNOT, ..word }],
                        LOP_JUMPIFNOT => vec![Word { code: LOP_JUMPIF, ..word }],
                        _ => vec![Word { a: word.a ^ 1, ..word }, Word { code: LOP_NOP, aux: 0, ..word }],
                    };
                    // What only loads may be for nothing.
                    if matches!(word.code, LOP_NOP | LOP_JUMP | LOP_JUMPBACK | LOP_LOADNIL | LOP_LOADB | LOP_LOADN | LOP_LOADK | LOP_MOVE) {
                        continue;
                    }
                    for other in others {
                        let mut new = new.clone();
                        new[pc] = other;
                        // It may do the same in a register nothing reads.
                        let same = word.code == LOP_CALL && other.a != word.a;
                        assert!(same || !body.agrees(old, &new, &states, None), "{word:?} for {other:?} at {pc}");
                        wrong += 1;
                    }
                }
            }
        }
        assert!(wrong > 60, "{wrong}");
    }

    /// A loop without an end is none that ends at once.
    #[test]
    fn a_loop_that_does_nothing_is_not_left_out() {
        let chunk = chunk(TESTS);
        let body = Body::new(&chunk, &chunk.functions[0], &[], &|_, _| true);
        let done = Word::bc(LOP_RETURN, 0, 1, 0);
        for turn in [vec![Word::ad(LOP_JUMPBACK, 0, -1)], vec![Word::ad(LOP_JUMPIFNOT, 0, 1), Word::ad(LOP_JUMPBACK, 0, -2)]] {
            let old = [&turn[..], &[done]].concat();
            assert!(!body.agrees(&old, &[done], &[], None));
            assert!(turn.len() == 1 || body.agrees(&old, &old, &[], None));
        }
    }

    /// The VM does not read the records of variables: they may say anything.
    #[test]
    fn a_record_of_words_that_are_not_there_is_no_record() {
        let mut chunk = chunk(TESTS);
        for function in &mut chunk.functions {
            let end = function.instructions.len();
            function.debug_locals = vec![DebugLocal { name_index: 1, start_pc: end + 5, end_pc: end + 9, register: 0 }; 2];
        }
        assert!(!settle(&mut chunk, &[], None).is_empty());
    }

    /// Words around a call that is put back are not looked at.
    #[test]
    fn what_is_kept_is_not_settled() {
        let mut chunk = chunk(STATES);
        let all = |id| Kept { id, start: 0, end: u32::MAX };
        let kept: Vec<Kept> = (0..chunk.functions.len()).map(all).collect();
        assert!(settle(&mut chunk, &kept, None).is_empty());
        let mut before = settle(&mut chunk, &[], None);
        assert_eq!(before.len(), 6);
        let settled = chunk.functions[0].instructions.clone();
        exchange(&mut chunk, &mut before);
        assert!(chunk.functions[0].instructions.len() > settled.len());
    }
}
