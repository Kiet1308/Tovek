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

use super::{
    act::{Act, Operand, REGISTERS, Value, target},
    layout::{Block, Blocks, Exit, NONE},
};
use crate::{
    deserializer::{
        chunk::Chunk,
        constant::Constant,
        function::{DebugLocal, Function, Lines, TypedLocal},
    },
    instruction::Word,
    op_code::OpCode::{self, *},
};
use cut::Cut;
use facts::{Fact, compared, learned};
use flow::{Body, Flow, Regs, Use, plain};
use rustc_hash::FxHashMap;

/// So many registers at so many places are looked at in one function.
const MOST: usize = 1 << 20;
/// What one round takes out may settle something else.
const ROUNDS: usize = 32;

/// What a function was before.
#[derive(Default)]
pub(in crate::engine) struct Before<'a> {
    id: usize,
    instructions: Vec<Word>,
    lines: Option<Lines<'a>>,
    debug_locals: Vec<DebugLocal>,
    local_types: Vec<TypedLocal>,
    moved: bool,
}

/// Change places: what the functions were with what they are.
pub(in crate::engine) fn exchange<'a>(chunk: &mut Chunk<'a>, before: &mut [Before<'a>]) {
    for before in before {
        let function = &mut chunk.functions[before.id];
        std::mem::swap(&mut before.instructions, &mut function.instructions);
        std::mem::swap(&mut before.lines, &mut function.lines);
        std::mem::swap(&mut before.debug_locals, &mut function.debug_locals);
        std::mem::swap(&mut before.moved, &mut function.moved);
        if let Some(types) = &mut function.type_info {
            std::mem::swap(&mut before.local_types, &mut types.local_types);
        }
    }
}

/// By function and upvalue: the constant that every closure of it takes. None
/// for a function nothing makes.
type Given<'a> = Vec<Option<Vec<Option<Value<'a>>>>>;

/// Settle what the functions of a chunk ask. Those that changed, as they were.
pub(in crate::engine) fn settle<'a>(chunk: &mut Chunk<'a>) -> Vec<Before<'a>> {
    let count = chunk.functions.len();
    let mut given: Given<'a> = vec![None; count];
    let written = written(chunk);
    let mut done: Vec<Before<'a>> = Vec::new();
    // By function: something in it goes because of what it is given.
    let mut leans = vec![false; count];
    // What is made stands before what makes it.
    for id in (0..count).rev() {
        let function = &chunk.functions[id];
        let own = given[id].clone().unwrap_or_default();
        let body = Body::new(chunk, function, &own);
        let settled = body.settled();
        leans[id] = settled.is_some() && own.iter().any(Option::is_some);
        let code = settled.as_ref().map_or(&function.instructions, |(code, _)| code);
        let handed = written.as_ref().and_then(|written| body.hands_out(code, written, &mut given));
        if handed.is_none() {
            children(function).for_each(|child| given[child] = Some(Vec::new()));
        }
        done.extend(settled.map(|(code, from)| changed(id, function, code, &from)));
    }
    exchange(chunk, &mut done);
    // What was taken for a constant has to be that wherever such a closure is made.
    let holds = (0..count).all(|id| {
        let function = &chunk.functions[id];
        let own = given[id].clone().unwrap_or_default();
        let code = &function.instructions;
        !children(function).any(|child| leans[child]) || Body::new(chunk, function, &own).agrees(code, code, Some(&given))
    });
    if !holds {
        exchange(chunk, &mut done);
        done.clear();
    }
    done
}

/// The functions a function can make.
fn children<'c>(function: &'c Function<'_>) -> impl Iterator<Item = usize> + use<'c> {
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
    fn settled(&self) -> Option<Made> {
        let mut done: Option<Made> = None;
        for _ in 0..ROUNDS {
            let code = done.as_ref().map_or(&self.function.instructions, |(code, _)| code);
            let Some((new, mut from)) = self.once(code, done.as_ref().map(|(_, from)| &from[..])) else { break };
            if !self.agrees(code, &new, None) {
                break;
            }
            if let Some((_, before)) = &done {
                from.iter_mut().for_each(|from| *from = before[*from as usize]);
            }
            done = Some((new, from));
        }
        done
    }

    /// `origin`: which words of the function these were.
    fn once(&self, code: &[Word], origin: Option<&[u32]>) -> Option<Made> {
        let blocks = Blocks::split(code)?;
        let uses = self.uses(code, &[])?;
        let live = Body::live(&uses);
        let flow = Flow::run(self, &blocks, &[], &[])?;
        if flow.live().any(|node| node.is_settled(&blocks)) {
            let fixed = self.fixed(&blocks, &flow)?;
            let declared = self.declared()?;
            let declares = |pc: usize, word: Word| declared.contains(&(origin.map_or(pc, |origin| origin[pc] as usize), word.a));
            return Cut::of(&blocks, &flow)?.done(self, &live, &|pc, word| self.is_pure(&fixed, pc, word) && !declares(pc, word));
        }
        let begins: Vec<Regs> = blocks.all.iter().map(|block| uses[block.start as usize].before(live[block.start as usize])).collect();
        self.states(&blocks, &flow, &uses)?.into_iter().find_map(|(states, tests)| self.unfold(&blocks, &live, &begins, &states, &tests))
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
            let first = (0..local.start_pc).rev().find(|&pc| writes(pc, local.register))?;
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
        let flow = Flow::run(self, &blocks, &[], &[])?;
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
    fn states(&self, blocks: &Blocks<'_>, flow: &Flow<'a>, uses: &[Use]) -> Option<Vec<(Vec<u8>, Vec<u32>)>> {
        let mut found: Vec<(u8, Vec<u32>, Vec<Value<'a>>)> = Vec::new();
        for node in flow.live() {
            let Exit::Test { word, .. } = blocks.all[node.block as usize].exit else { continue };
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
                found.push((reg, Vec::new(), Vec::new()));
                found.len() - 1
            });
            found[at].1.push(node.block);
            if !found[at].2.contains(&value) {
                found[at].2.push(value);
            }
        }
        found.retain(|(_, tests, values)| tests.len() > 1 && values.len() > 1);
        found.sort_by_key(|(_, tests, _)| std::cmp::Reverse(tests.len()));
        Some(found.into_iter().map(|(reg, tests, _)| {
            let mut states = vec![reg];
            let mut at = 0;
            while at < states.len() && states.len() < 8 {
                let to = usize::from(states[at]);
                for (word, this) in blocks.code.iter().zip(uses).filter(|(word, this)| word.code == LOP_MOVE && this.writes.has(to)) {
                    let _ = this;
                    if !states.contains(&word.b) && !self.shared.has(word.b.into()) {
                        states.push(word.b);
                    }
                }
                at += 1;
            }
            (states, tests)
        }).collect())
    }

    /// The code with a copy of the tests for each number in `states`. None if some
    /// of the tests still ask, or anything but tests would stand there twice.
    fn unfold(&self, blocks: &Blocks<'_>, live: &[Regs], begins: &[Regs], states: &[u8], tests: &[u32]) -> Option<Made> {
        let flow = Flow::run(self, blocks, states, begins)?;
        let fixed = self.fixed(blocks, &flow)?;
        let mut seen = vec![0_u32; blocks.all.len()];
        for node in flow.live() {
            seen[node.block as usize] += 1;
            if tests.contains(&node.block) && !node.is_settled(blocks) {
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
                _ if node.is_settled(blocks) => Exit::Goto(if first == NONE { second } else { first }),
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
        let stepped: Vec<(u8, u32)> = all.iter().filter_map(|block| match block.exit {
            Exit::Step { word, body, .. } => Some((word.a, body)),
            _ => None,
        }).collect();
        for at in 0..all.len() {
            let Exit::Enter { word, body, out, .. } = all[at].exit else { continue };
            if body == NONE || stepped.contains(&(word.a, body)) {
                continue;
            }
            let node = flow.live().nth(at)?;
            let Exit::Enter { body: old, .. } = blocks.all[node.block as usize].exit else { return None };
            let Block { end, exit: Exit::Step { word, .. }, .. } = blocks.all[*steps.get(&(word.a, old))? as usize] else { return None };
            all.push(Block { start: end, end, exit: Exit::Step { word, body, out } });
        }
        let (code, from) = Blocks { code, all }.laid()?;
        let gone = vec![false; code.len()];
        Cut { code, from, gone }.done(self, live, &|pc, word| self.is_pure(&fixed, pc, word))
    }
}

/// Operations that only depend on their operands, if those are constants.
fn works_out(code: OpCode) -> bool {
    matches!(
        code,
        LOP_ADD | LOP_SUB | LOP_MUL | LOP_DIV | LOP_MOD | LOP_POW | LOP_IDIV | LOP_ADDK | LOP_SUBK | LOP_MULK | LOP_DIVK | LOP_MODK
            | LOP_POWK | LOP_IDIVK | LOP_SUBRK | LOP_DIVRK | LOP_MINUS | LOP_LENGTH
    )
}
