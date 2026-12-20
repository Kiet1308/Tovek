//! Run a function and a piece of its caller side by side. Every operation of
//! one must be the next operation of the other, on the same values: for each
//! register of the function, which registers of the caller hold what it holds.
//! What only moves values or loads constants runs on either side alone.

use super::words::{self, Act, Const, Operand, Test, Word};
use crate::{
    deserializer::chunk::Chunk, instruction::Instruction, op_code::OpCode::*,
    temporaries::Registers,
};
use rustc_hash::FxHashMap;
use std::cell::{Cell, OnceCell, RefCell};

/// Where the caller has a variable the function captures.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Held {
    Register(u8),
    Slot(u8),
    Unknown,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Argument {
    /// What the register holds where the code starts.
    Register(u8),
    Constant(Const),
}

/// Why two pieces do not match.
#[derive(Debug)]
enum Fault {
    /// They may, once this parameter is given that argument.
    Given(usize, Argument),
    /// The caller has the same operation next, though its operands are known.
    Known(usize),
    /// The compiler may have known an argument: the caller does not show how a
    /// test of it went, or what became of it.
    Open(Question),
    Differs,
}

#[derive(Debug)]
struct Question {
    /// The operation of the function, if that is a test.
    at: usize,
    /// A register in which two ways lead here with different values.
    slot: Option<usize>,
    test: Option<Test>,
    parameter: Option<usize>,
    /// Every parameter it depends on.
    parameters: Registers,
    /// What the argument is if the caller has the operation as well.
    given: Vec<Argument>,
    /// What it is compared with, or stands in for it.
    against: Option<Const>,
    /// `argument or constant`.
    stands: bool,
}

/// What one attempt takes the arguments to be.
#[derive(Clone, Debug)]
struct Guess {
    arguments: Vec<Option<Argument>>,
    /// Parameters given some constant that counts as true.
    truthy: Registers,
    /// Parameters given some constant, and what they are compared with.
    constant: Registers,
    against: Vec<(u8, Const)>,
    /// What stands in for a parameter that is not given.
    default: Vec<(u8, Const)>,
    /// How tests on constants not known yet went.
    tests: Vec<(usize, bool)>,
    /// Places where a register of the function is of no use any more.
    unused: Vec<(usize, usize)>,
    /// Operations on known values, and whether the compiler did them itself.
    done: Vec<(usize, bool)>,
    /// Parameters that may as well be `false` as left out.
    unsaid: Registers,
    /// Whether anything about the arguments is assumed, not seen.
    open: bool,
    /// How unlikely the assumptions are.
    cost: u32,
}

impl Guess {
    /// Every answer to the question, the likeliest one first.
    fn answers(mut self, question: Question) -> Vec<Guess> {
        self.open = true;
        let Question { at, slot, test, parameter, parameters, given, against, stands } = question;
        let given = given.into_iter().map(Some);
        let more = match (test, against) {
            (Some(Test::Equal), Some(constant)) => Some(Argument::Constant(constant)),
            _ => None,
        };
        let cost = self.cost;
        let mut answers = Vec::new();
        let mut answer = |more: u32, change: &dyn Fn(&mut Guess)| {
            let mut guess = self.clone();
            guess.cost = cost + more;
            change(&mut guess);
            answers.push(guess);
        };
        if let Some(parameter) = parameter {
            for argument in given {
                answer(0, &|guess| guess.arguments[parameter] = argument);
            }
            if test == Some(Test::Truth) {
                let place = parameter as u8;
                let give = |constant| move |guess: &mut Guess| guess.arguments[parameter] = Some(Argument::Constant(constant));
                // What the caller shows of it may tell whether it was given.
                answer(u32::from(stands), &|guess| {
                    give(Const::Nil)(guess);
                    if !stands {
                        guess.unsaid.insert(place);
                    }
                });
                answer(u32::from(!stands), &|guess| {
                    guess.truthy.insert(place);
                    if stands {
                        guess.default.extend(against.map(|constant| (place, constant)));
                    }
                });
                answer(2, &give(Const::Boolean(false)));
                return answers;
            }
            if let Some(slot) = slot {
                answer(1, &|guess| guess.unused.push((at, slot)));
                return answers;
            }
            if let Some(more) = more {
                answer(1, &|guess| guess.arguments[parameter] = Some(more));
            }
        }
        self.constant = self.constant.either(&parameters);
        if test.is_none() {
            self.cost += 2;
            answers.push(self);
            return answers;
        }
        for parameter in parameters.iter() {
            self.against.extend(against.map(|constant| (parameter, constant)));
        }
        for truth in [test != Some(Test::Equal), test == Some(Test::Equal)] {
            let mut guess = self.clone();
            guess.cost += 1;
            guess.tests.push((at, truth));
            answers.push(guess);
        }
        answers
    }

    fn assumed(&self, parameter: u8) -> bool {
        self.truthy.contains(parameter) || self.constant.contains(parameter)
    }

    /// The arguments, or what to try for one that shows nowhere.
    fn settle(mut self) -> Result<Vec<Option<Argument>>, Vec<Guess>> {
        for index in 0..self.arguments.len() {
            let parameter = index as u8;
            if self.arguments[index].is_some() || !self.assumed(parameter) {
                continue;
            }
            if !self.constant.contains(parameter) {
                self.arguments[index] = Some(Argument::Constant(Const::Boolean(true)));
                continue;
            }
            let mut tries = Vec::new();
            for &(_, against) in self.against.iter().filter(|(place, _)| *place == parameter) {
                match against {
                    Const::Number(bits) => {
                        let near = f64::from_bits(bits);
                        tries.extend([1.0, 0.0, near + 1.0, near - 1.0].map(|value| Const::Number(value.to_bits())));
                    }
                    _ => tries.push(Const::Nil),
                }
            }
            return Err(tries
                .into_iter()
                .map(|constant| {
                    let mut guess = self.clone();
                    guess.arguments[index] = Some(Argument::Constant(constant));
                    guess
                })
                .collect());
        }
        Ok(self.arguments)
    }
}

/// How often a loop runs at most that the compiler writes out.
const MAX_TRIPS: u32 = 32;
/// How many guesses one comparison may try.
const GUESSES: usize = 96;
/// How many operations all of them may look at.
const WORK: usize = 20_000;

/// How a function's code runs.
pub(super) struct Shape {
    /// Where its jumps lead.
    pub targets: Vec<bool>,
    /// What each loop writes, by where it starts.
    pub loops: FxHashMap<usize, Registers>,
    /// What its instructions do, as far as one was looked at.
    pub words: Vec<OnceCell<Option<(Word, usize)>>>,
}

pub(super) struct Copy<'a, 'code> {
    pub chunk: &'a Chunk<'code>,
    /// Whether what Luau folded of a builtin is what a call of it gives.
    pub standard: bool,
    /// Strings that only an argument has, after those of the chunk.
    pub texts: &'a RefCell<Vec<&'code [u8]>>,
    pub helper: usize,
    pub caller: usize,
    /// The caller's code that may belong to the copy.
    pub start: usize,
    pub stop: usize,
    /// By slot of the function.
    pub variables: &'a [Held],
    /// Registers of the caller that closures share.
    pub captured: Registers,
    pub shape: &'a Shape,
    /// The operations being compared, for a trace.
    pub place: Cell<(usize, usize)>,
    /// Whether any operation was the same on both sides.
    pub matched: Cell<bool>,
}

/// How the two sides are alike.
pub(super) struct Match {
    pub arguments: Vec<Option<Argument>>,
    /// Those that may as well be `false` as left out.
    pub unsaid: Registers,
    pub outcome: Outcome,
}

/// One way out of the copy.
pub(super) struct Exit {
    /// Where the caller goes on.
    pub at: usize,
    /// The registers that hold each returned value.
    pub values: Vec<Registers>,
}

pub(super) struct Outcome {
    pub exits: Vec<Exit>,
    /// The words of the caller that ran, from `start` on.
    pub visited: Vec<bool>,
    pub written: Registers,
    /// Whether any operation was the same on both sides.
    pub same: bool,
    /// The words of the function that ran.
    reached: Vec<bool>,
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Value {
    held: Registers,
    constant: Option<Const>,
    /// A parameter whose argument is not known yet.
    parameter: Option<u8>,
    /// What the compiler worked out from such arguments.
    folded: Option<u16>,
}

/// An operation on constants, some of them arguments not known yet.
struct Folded {
    act: Act,
    operands: Vec<Value>,
}

#[derive(Clone)]
struct State {
    /// The registers of the function, then the variables it captures.
    values: Vec<Value>,
    constants: Vec<(u8, Const)>,
    /// Registers of the caller not written yet, and those that hold a copy of
    /// what one held at first.
    entry: Registers,
    copies: Vec<(u8, u8)>,
    open: Option<(u8, u8)>,
    /// Results of a call the function returns as they come.
    tail: Option<(u8, u8)>,
    /// Fields the caller's table was created with, by its register, that the
    /// function has yet to store.
    filled: Vec<(u8, Const, Const)>,
    /// Locals of the function that a closure it made shares, each with the
    /// register of the caller that stands for it.
    shared: Vec<(u8, u8)>,
    /// Those of the caller that the function is done with, and the caller has
    /// yet to let go of.
    closing: Vec<u8>,
}

/// No register of the caller.
const GONE: u8 = u8::MAX;

impl State {
    /// What an operand of the function is.
    fn value(&self, operand: Operand) -> Value {
        match operand {
            Operand::Register(register) => self.values[usize::from(register)],
            Operand::Constant(constant) => self.fixed(constant),
        }
    }

    /// Whether a value is a table that lacks some of its fields so far.
    fn unfinished(&self, value: Value) -> bool {
        self.filled.iter().any(|&(table, ..)| value.held.contains(table))
    }

    fn constant(&self, register: u8) -> Option<Const> {
        self.constants.iter().find(|(held, _)| *held == register).map(|&(_, value)| value)
    }

    fn origin(&self, register: u8) -> Option<u8> {
        if self.entry.contains(register) {
            return Some(register);
        }
        self.copies.iter().find(|(held, _)| *held == register).map(|&(_, from)| from)
    }

    fn write(&mut self, register: u8) {
        for value in &mut self.values {
            value.held.remove(register);
        }
        self.constants.retain(|(held, _)| *held != register);
        self.copies.retain(|(held, _)| *held != register);
        self.entry.remove(register);
        for (table, ..) in &mut self.filled {
            if *table == register {
                *table = GONE;
            }
        }
    }

    /// Everything from a register up is gone.
    fn clear(&mut self, from: u8) {
        for value in &mut self.values {
            value.held = value.held.below(from);
        }
        self.constants.retain(|(held, _)| *held < from);
        self.copies.retain(|(held, _)| *held < from);
        self.entry = self.entry.below(from);
        for (table, ..) in &mut self.filled {
            if *table >= from {
                *table = GONE;
            }
        }
    }

    fn load(&mut self, register: u8, constant: Const) {
        self.write(register);
        self.constants.push((register, constant));
        for value in &mut self.values {
            if value.constant == Some(constant) {
                value.held.insert(register);
            }
        }
    }

    fn copy(&mut self, to: u8, from: u8) {
        if to == from {
            return;
        }
        let holders: Vec<bool> = self.values.iter().map(|value| value.held.contains(from)).collect();
        let (constant, origin) = (self.constant(from), self.origin(from));
        self.write(to);
        for (value, holds) in self.values.iter_mut().zip(holders) {
            if holds {
                value.held.insert(to);
            }
        }
        self.constants.extend(constant.map(|constant| (to, constant)));
        self.copies.extend(origin.map(|origin| (to, origin)));
    }

    /// The function has a constant of its own.
    fn fixed(&self, constant: Const) -> Value {
        let mut held = Registers::default();
        for &(register, value) in &self.constants {
            if value == constant {
                held.insert(register);
            }
        }
        Value { held, constant: Some(constant), ..Value::default() }
    }

    /// Keep what both ways here agree on.
    fn meet(&mut self, other: &State) -> bool {
        let mut changed = false;
        for (value, other) in self.values.iter_mut().zip(&other.values) {
            let met = Value {
                held: value.held.both(&other.held),
                constant: value.constant.filter(|_| value.constant == other.constant),
                parameter: value.parameter.filter(|_| value.parameter == other.parameter),
                folded: value.folded.filter(|_| value.folded == other.folded),
            };
            changed |= met != *value;
            *value = met;
        }
        let before = (self.constants.len(), self.copies.len(), self.entry, self.open, self.tail);
        self.constants.retain(|constant| other.constants.contains(constant));
        self.copies.retain(|&(to, from)| other.origin(to) == Some(from));
        // What one way has untouched the other may have copied back.
        self.entry = self.entry.both(&other.entry);
        self.open = self.open.filter(|_| self.open == other.open);
        self.tail = self.tail.filter(|_| self.tail == other.tail);
        for &pair in &other.shared {
            if !self.shared.contains(&pair) {
                self.shared.push(pair);
                changed = true;
            }
        }
        for &register in &other.closing {
            if !self.closing.contains(&register) {
                self.closing.push(register);
                changed = true;
            }
        }
        for &field in &other.filled {
            if !self.filled.contains(&field) {
                self.filled.push(field);
                changed = true;
            }
        }
        changed | (before != (self.constants.len(), self.copies.len(), self.entry, self.open, self.tail))
    }
}

type Place = (usize, usize);

struct Run<'a> {
    guess: &'a Guess,
    nodes: FxHashMap<Place, State>,
    pending: Vec<Place>,
    exits: FxHashMap<Place, State>,
    visited: Vec<bool>,
    written: Registers,
    same: bool,
    reached: Vec<bool>,
    work: &'a mut usize,
    folded: Vec<(usize, Folded)>,
    /// What the caller has for a folded operation.
    equations: Vec<(u16, Const)>,
}

impl<'code> Copy<'_, 'code> {
    /// The arguments that make the two sides alike, and how the copy ends.
    /// `fits` says where the caller goes on, if it can.
    pub fn compare(&self, fits: impl Fn(&Outcome) -> Option<usize>) -> Option<Match> {
        let parameters = usize::from(self.chunk.functions[self.helper].num_parameters);
        let mut guesses = vec![Guess {
            arguments: vec![None; parameters],
            truthy: Registers::default(),
            constant: Registers::default(),
            against: Vec::new(),
            default: Vec::new(),
            tests: Vec::new(),
            unused: Vec::new(),
            done: Vec::new(),
            unsaid: Registers::default(),
            open: false,
            cost: 0,
        }];
        let mut work = WORK;
        let mut found: Option<(usize, Match)> = None;
        for _ in 0..GUESSES {
            // The likeliest one, and of several the one that got furthest.
            let likeliest = guesses.iter().enumerate().min_by_key(|(index, guess)| (guess.cost, usize::MAX - index));
            let Some((index, _)) = likeliest else { break };
            let mut guess = guesses.remove(index);
            let result = self.run(&guess, &mut work);
            if ast::env_flag!("MEDAL_TRACE_GUESSES") {
                let fault = result.as_ref().err();
                eprintln!("GUESS p{} as p{} {guess:?}: {fault:?} at {:?}", self.caller, self.helper, self.place.get());
            }
            match result {
                // Assumptions alone show nothing.
                Ok(outcome) if guess.open && !outcome.same => {}
                Ok(outcome) => {
                    let Some(end) = fits(&outcome) else { continue };
                    // Other arguments may account for what comes next too.
                    // and where only copies are alike, so may others anyway.
                    let last = outcome.same && (!guess.open || !self.goes_on(&outcome, end));
                    let unsaid = guess.unsaid;
                    match guess.settle() {
                        Ok(arguments) if found.as_ref().is_none_or(|&(other, ..)| other < end) => {
                            found = Some((
                                end,
                                Match {
                                    arguments,
                                    unsaid,
                                    outcome,
                                },
                            ));
                        }
                        Ok(_) => {}
                        Err(tries) => {
                            guesses.extend(tries.into_iter().rev());
                            continue;
                        }
                    }
                    if last {
                        break;
                    }
                }
                Err(Fault::Given(parameter, argument)) => {
                    let default = guess.default.iter().any(|&(place, constant)| {
                        usize::from(place) == parameter && argument == Argument::Constant(constant)
                    });
                    if guess.arguments[parameter].is_none() {
                        guess.arguments[parameter] = Some(argument);
                        guesses.push(guess.clone());
                        if default {
                            guess.arguments[parameter] = Some(Argument::Constant(Const::Nil));
                            guesses.push(guess);
                        }
                    }
                }
                Err(Fault::Open(question)) => {
                    guesses.extend(guess.answers(question).into_iter().rev());
                }
                Err(Fault::Known(at)) => {
                    let mut kept = guess.clone();
                    guess.done.push((at, true));
                    kept.done.push((at, false));
                    kept.cost += 1;
                    guesses.extend([kept, guess]);
                }
                Err(Fault::Differs) => {}
            }
        }
        found.map(|(_, found)| found)
    }

    /// Whether the caller goes on with something the function does as well,
    /// where it did not get to.
    fn goes_on(&self, outcome: &Outcome, end: usize) -> bool {
        let Some(Word::Act(next)) = self.ahead(end) else { return false };
        outcome.reached.iter().enumerate().any(|(pc, &reached)| {
            !reached
                && matches!(self.helper(pc),
                    Ok((Word::Act(act), _)) if act.code == next.code && act.detail == next.detail && act.reads[1] == next.reads[1])
        })
    }

    fn run(&self, guess: &Guess, work: &mut usize) -> Result<Outcome, Fault> {
        let arguments = &guess.arguments;
        let f = &self.chunk.functions[self.helper];
        let slots = usize::from(f.max_stack_size).max(arguments.len());
        let mut values = vec![Value::default(); slots + self.variables.len()];
        for (index, argument) in arguments.iter().enumerate() {
            match *argument {
                None => values[index].parameter = Some(index as u8),
                Some(Argument::Register(register)) => values[index].held.insert(register),
                Some(Argument::Constant(constant)) => values[index].constant = Some(constant),
            }
        }
        for (slot, held) in self.variables.iter().enumerate() {
            if let Held::Register(register) = *held {
                values[slots + slot].held.insert(register);
            }
        }
        let mut run = Run {
            guess,
            nodes: FxHashMap::default(),
            pending: Vec::new(),
            exits: FxHashMap::default(),
            visited: vec![false; self.stop - self.start],
            written: Registers::default(),
            same: false,
            reached: vec![false; f.instructions.len()],
            work,
            folded: Vec::new(),
            equations: Vec::new(),
        };
        let state = State {
            values,
            constants: Vec::new(),
            entry: Registers::all(),
            copies: Vec::new(),
            open: None,
            tail: None,
            filled: Vec::new(),
            shared: Vec::new(),
            closing: Vec::new(),
        };
        self.arrive(&mut run, 0, self.start, state)?;
        // What leads to a place runs before it, but for jumps back.
        while let Some(index) = (0..run.pending.len()).min_by_key(|&index| run.pending[index]) {
            let place = run.pending.swap_remove(index);
            let state = run.nodes[&place].clone();
            self.walk(&mut run, place, state, slots)?;
        }
        let mut exits = Vec::new();
        for ((helper, caller), state) in std::mem::take(&mut run.exits) {
            exits.push(self.land(&mut run, helper, caller, state)?);
        }
        for &(index, constant) in &run.equations {
            if let Some((parameter, value)) = self.solve(&run.folded, index, constant) {
                return Err(Fault::Given(parameter, Argument::Constant(value)));
            }
        }
        // What an argument not known yet is worked out to must show somewhere.
        if !run.folded.is_empty() {
            return Err(Fault::Differs);
        }
        Ok(Outcome { exits, visited: run.visited, written: run.written, same: run.same, reached: run.reached })
    }

    fn helper(&self, pc: usize) -> Result<(Word, usize), Fault> {
        let word = self.shape.words.get(pc).ok_or(Fault::Differs)?;
        word.get_or_init(|| words::read(self.chunk, self.helper, pc)).ok_or(Fault::Differs)
    }

    fn caller(&self, pc: usize) -> Result<(Word, usize), Fault> {
        if !(self.start..self.stop).contains(&pc) {
            return Err(Fault::Differs);
        }
        words::read(self.chunk, self.caller, pc).ok_or(Fault::Differs)
    }

    fn arrive(&self, run: &mut Run<'_>, helper: usize, caller: usize, state: State) -> Result<(), Fault> {
        let place = (helper, caller);
        if let Some(held) = run.nodes.get(&place) {
            for (one, other) in [(held, &state), (&state, held)] {
                if let Some(fault) = self.apart(run, helper, one, other) {
                    return Err(fault);
                }
            }
        }
        let changed = match run.nodes.entry(place) {
            std::collections::hash_map::Entry::Occupied(mut held) => held.get_mut().meet(&state),
            std::collections::hash_map::Entry::Vacant(empty) => {
                empty.insert(state);
                true
            }
        };
        if changed && !run.pending.contains(&place) {
            run.pending.push(place);
        }
        Ok(())
    }

    /// An argument not known yet that the caller has put where, on the other
    /// way here, another value is.
    fn apart(&self, run: &Run<'_>, at: usize, one: &State, other: &State) -> Option<Fault> {
        one.values.iter().zip(&other.values).enumerate().find_map(|(slot, (value, met))| {
            let parameter = value.parameter?;
            if value.constant.is_some() || met.parameter == value.parameter || run.guess.unused.contains(&(at, slot)) {
                return None;
            }
            let argument = |register| self.argument(one, Operand::Register(register));
            let mut given: Vec<Argument> = met.held.iter().filter_map(argument).collect();
            if met.parameter.is_some() {
                // Neither is known: something the caller has put in one place.
                let placed = one.copies.iter().filter(|&&(to, from)| other.origin(to).is_some_and(|other| other != from));
                given.extend(placed.map(|&(_, from)| Argument::Register(from)));
            }
            (!given.is_empty()).then(|| {
                Fault::Open(Question {
                    at,
                    slot: Some(slot),
                    test: None,
                    parameter: Some(usize::from(parameter)),
                    parameters: Registers::default(),
                    given,
                    against: None,
                    stands: false,
                })
            })
        })
    }

    /// Run what the caller does alone up to its next operation, or until one
    /// place is written.
    fn settle(&self, run: &mut Run<'_>, pc: &mut usize, state: &mut State, until: Option<u8>) -> Result<(), Fault> {
        while (self.start..self.stop).contains(pc) {
            *run.work = run.work.checked_sub(1).ok_or(Fault::Differs)?;
            let (word, next) = self.caller(*pc)?;
            let written = match word {
                Word::Nothing if self.parts(*pc) => break,
                Word::Nothing | Word::Jump => {
                    if let Some(from) = self.closes(self.caller, *pc) {
                        state.closing.retain(|&register| register < from);
                    }
                    None
                }
                Word::Constant { to, value } => {
                    state.load(to, value);
                    Some(to)
                }
                Word::Move { to, from } => {
                    state.copy(to, from);
                    Some(to)
                }
                _ => break,
            };
            run.visited[*pc - self.start] = true;
            *pc = next;
            if let Some(to) = written {
                run.written.insert(to);
                if until == written {
                    break;
                }
            }
        }
        Ok(())
    }

    /// The first register whose variable an instruction parts from closures.
    fn closes(&self, function: usize, pc: usize) -> Option<u8> {
        match self.chunk.functions[function].instructions[pc] {
            Instruction::BC { op_code: LOP_CLOSEUPVALS, a, .. } => Some(a),
            _ => None,
        }
    }

    /// Whether the caller ends variables of its own here, shared before the
    /// copy starts: a copy ends only those it made.
    fn parts(&self, pc: usize) -> bool {
        self.closes(self.caller, pc).is_some_and(|from| self.captured.iter().any(|register| register >= from))
    }

    /// The next operation of the caller, as [`Copy::seen`] finds it, without
    /// getting there.
    fn ahead(&self, mut pc: usize) -> Option<Word> {
        for _ in 0..64 {
            match self.caller(pc).ok()? {
                (Word::Nothing | Word::Jump | Word::Constant { .. } | Word::Move { .. }, next) => pc = next,
                (word, _) => return Some(word),
            }
        }
        None
    }

    /// The next operation of the caller.
    fn seen(&self, run: &mut Run<'_>, pc: &mut usize, state: &mut State) -> Result<(Word, usize), Fault> {
        self.settle(run, pc, state, None)?;
        self.caller(*pc)
    }

    fn matches(&self, run: &mut Run<'_>, state: &State, value: Value, operand: Operand) -> Result<(), Fault> {
        let held = match operand {
            Operand::Register(register) => {
                if value.held.contains(register) {
                    return Ok(());
                }
                state.constant(register)
            }
            Operand::Constant(constant) => Some(constant),
        };
        if held.is_some() && held == value.constant {
            return Ok(());
        }
        if let (Some(index), Some(constant)) = (value.folded, held) {
            if let Some((parameter, value)) = self.solve(&run.folded, index, constant) {
                return Err(Fault::Given(parameter, Argument::Constant(value)));
            }
            if !run.equations.contains(&(index, constant)) {
                run.equations.push((index, constant));
            }
            return Ok(());
        }
        let Some(parameter) = value.parameter else { return Err(Fault::Differs) };
        let argument = self.argument(state, operand).ok_or(Fault::Differs)?;
        if run.guess.assumed(parameter) && matches!(argument, Argument::Register(_)) {
            return Err(Fault::Differs);
        }
        Err(Fault::Given(usize::from(parameter), argument))
    }

    /// What an operand of the caller was before the copy.
    fn argument(&self, state: &State, operand: Operand) -> Option<Argument> {
        Some(match operand {
            Operand::Register(register) => match state.origin(register) {
                Some(origin) => Argument::Register(origin),
                None => Argument::Constant(state.constant(register)?),
            },
            Operand::Constant(constant) => Argument::Constant(constant),
        })
    }

    /// Whether a value counts as true, where that is known of it.
    fn truth(&self, run: &Run<'_>, value: Value) -> Option<bool> {
        match (value.constant, value.parameter) {
            (Some(constant), _) => Some(constant.truth()),
            (None, Some(parameter)) if run.guess.truthy.contains(parameter) => Some(true),
            _ => value.folded.map(|_| true),
        }
    }

    /// How a test goes that the compiler can have done itself.
    fn decided(&self, run: &Run<'_>, at: usize, test: Test, a: Value, b: Value) -> Option<bool> {
        match (a.constant, b.constant) {
            _ if test == Test::Truth => return self.truth(run, a),
            (Some(a), Some(b)) => return words::compare(test, a, b),
            // Nothing that counts as true is nil or false.
            (None, Some(other)) if test == Test::Equal && !other.truth() => {
                if self.truth(run, a) == Some(true) {
                    return Some(false);
                }
            }
            (Some(other), None) if test == Test::Equal && !other.truth() => {
                if self.truth(run, b) == Some(true) {
                    return Some(false);
                }
            }
            _ => {}
        }
        let constant =
            |value: Value| value.constant.is_some() || value.parameter.is_some() || value.folded.is_some();
        let (_, truth) = run.guess.tests.iter().find(|(place, _)| *place == at)?;
        (constant(a) && constant(b)).then_some(*truth)
    }

    /// The parameters values depend on that may all be constants.
    fn parameters(&self, run: &Run<'_>, values: &[Value]) -> Option<Registers> {
        let mut parameters = Registers::default();
        for value in values.iter().filter(|value| value.constant.is_none()) {
            match (value.parameter, value.folded) {
                (Some(parameter), _) => parameters.insert(parameter),
                (None, Some(index)) => {
                    let mut found = Vec::new();
                    below(&run.folded, index, &mut found);
                    found.into_iter().for_each(|parameter| parameters.insert(parameter));
                }
                (None, None) => return None,
            }
        }
        Some(parameters)
    }

    /// An operation the compiler may have done itself.
    fn question(
        &self,
        run: &Run<'_>,
        at: usize,
        test: Option<Test>,
        values: &[Value],
        given: Vec<Argument>,
        default: Option<Const>,
    ) -> Option<Fault> {
        let parameters = self.parameters(run, values)?;
        let open = values.iter().find(|value| value.constant.is_none())?;
        Some(Fault::Open(Question {
            at,
            slot: None,
            test,
            parameter: open.parameter.map(usize::from),
            parameters,
            given,
            against: default.or_else(|| values.iter().find_map(|value| value.constant)),
            stands: default.is_some(),
        }))
    }

    fn walk(&self, run: &mut Run<'_>, (mut at, mut pc): Place, mut state: State, slots: usize) -> Result<(), Fault> {
        let mut first = true;
        loop {
            *run.work = run.work.checked_sub(1).ok_or(Fault::Differs)?;
            if !first && self.shape.targets[at] {
                if let Some(written) = self.shape.loops.get(&at) {
                    // A constant here may be another the next time round.
                    self.settle(run, &mut pc, &mut state, None)?;
                    for register in written.iter() {
                        if let Some(value) = state.values[..slots].get_mut(usize::from(register))
                            && value.held != Registers::default()
                        {
                            value.constant = None;
                        }
                    }
                }
                return self.arrive(run, at, pc, state);
            }
            first = false;
            self.place.set((at, pc));
            run.reached[at] = true;
            let (word, next) = self.helper(at)?;
            match word {
                Word::Nothing | Word::Jump => {
                    if let Some(from) = self.closes(self.helper, at) {
                        let State { shared, closing, .. } = &mut state;
                        closing.extend(shared.iter().filter(|(mine, _)| *mine >= from).map(|&(_, theirs)| theirs));
                        shared.retain(|(mine, _)| *mine < from);
                    }
                }
                Word::Constant { to, value } => state.values[usize::from(to)] = state.fixed(value),
                Word::Move { to, from } => state.values[usize::from(to)] = state.values[usize::from(from)],
                Word::ReadUpvalue { to, slot } => match self.variables[usize::from(slot)] {
                    Held::Register(_) => state.values[usize::from(to)] = state.values[slots + usize::from(slot)],
                    Held::Slot(held) => {
                        let (Word::ReadUpvalue { to: place, slot }, after) = self.seen(run, &mut pc, &mut state)? else { return Err(Fault::Differs) };
                        if slot != held {
                            return Err(Fault::Differs);
                        }
                        self.step(run, pc);
                        self.store(run, &mut state, to, place);
                        pc = after;
                    }
                    Held::Unknown => return Err(Fault::Differs),
                },
                Word::WriteUpvalue { from, .. } if state.unfinished(state.values[usize::from(from)]) => {
                    return Err(Fault::Differs);
                }
                Word::WriteUpvalue { slot, from } => match self.variables[usize::from(slot)] {
                    Held::Register(register) => {
                        if !state.values[usize::from(from)].held.contains(register) {
                            self.settle(run, &mut pc, &mut state, Some(register))?;
                        }
                        let stored = state.values[usize::from(from)];
                        self.matches(run, &state, stored, Operand::Register(register))?;
                        state.values[slots + usize::from(slot)] = stored;
                    }
                    Held::Slot(held) => {
                        let (Word::WriteUpvalue { slot, from: source }, after) = self.seen(run, &mut pc, &mut state)? else { return Err(Fault::Differs) };
                        if slot != held {
                            return Err(Fault::Differs);
                        }
                        self.matches(run, &state, state.values[usize::from(from)], Operand::Register(source))?;
                        self.step(run, pc);
                        pc = after;
                    }
                    Held::Unknown => return Err(Fault::Differs),
                },
                Word::Test { test, when, left, right, target } => {
                    let (a, b) = (state.value(left), state.value(right));
                    if let Some(truth) = self.decided(run, at, test, a, b) {
                        at = if truth == when { target } else { next };
                        continue;
                    }
                    let seen = self.seen(run, &mut pc, &mut state).ok();
                    let (a, b) = (state.value(left), state.value(right));
                    let tests = if test == Test::Truth { &[a][..] } else { &[a, b][..] };
                    let parameter = |value: &Value| value.constant.is_none() && value.parameter.is_some();
                    if tests.iter().any(parameter) || !matches!(seen, Some((Word::Test { .. }, _))) {
                        let mut given = Vec::new();
                        if let Some((Word::Test { test: other, when: same, left, right, .. }, _)) = seen
                            && other == test
                            && same == when
                        {
                            let places = if parameter(&a) { [left, right] } else { [right, left] };
                            let count = if test == Test::Equal { 2 } else { 1 };
                            given.extend(places[..count].iter().filter_map(|&place| self.argument(&state, place)));
                        }
                        if let Some(fault) = self.question(run, at, Some(test), tests, given, None) {
                            return Err(fault);
                        }
                    }
                    let Some((Word::Test { test: other, when: same, left, right, target: exit }, after)) = seen else {
                        return Err(Fault::Differs);
                    };
                    if other != test || same != when {
                        return Err(Fault::Differs);
                    }
                    // A constant stands on the right, whichever side it was on.
                    let turned = test == Test::Equal
                        && matches!(right, Operand::Constant(_))
                        && a.constant.is_some()
                        && b.constant.is_none();
                    let (a, b) = if turned { (b, a) } else { (a, b) };
                    self.matches(run, &state, a, left)?;
                    if test != Test::Truth {
                        self.matches(run, &state, b, right)?;
                    }
                    self.step(run, pc);
                    self.arrive(run, target, exit, state.clone())?;
                    return self.arrive(run, next, after, state);
                }
                Word::Return { .. } => {
                    if !state.filled.is_empty() {
                        return Err(Fault::Differs);
                    }
                    run.exits.insert((at, pc), state);
                    return Ok(());
                }
                Word::Act(act) => {
                    if let Some(index) = self.filled(&state, &act) {
                        let (.., constant) = state.filled[index];
                        let stored = state.value(act.reads[2].ok_or(Fault::Differs)?);
                        self.matches(run, &state, stored, Operand::Constant(constant))?;
                        state.filled.remove(index);
                        at = next;
                        continue;
                    }
                    let same = matches!(self.ahead(pc),
                        Some(Word::Act(other)) if other.code == act.code && other.detail == act.detail);
                    let mut value = self.alone(run, &state, &act);
                    if value.is_some() && same {
                        match run.guess.done.iter().find(|(place, _)| *place == at) {
                            Some(&(_, done)) => value = value.filter(|_| done),
                            None => return Err(Fault::Known(at)),
                        }
                    }
                    if value.is_none() {
                        if !same && let Some(question) = trips(&state, at, &act) {
                            return Err(Fault::Open(question));
                        }
                        if !same && let Some(jumps) = counts(&mut state, &act) {
                            at = if jumps { act.target.ok_or(Fault::Differs)? } else { next };
                            if self.shape.targets[at] {
                                return self.arrive(run, at, pc, state);
                            }
                            continue;
                        }
                        if act.folds() && (self.standard || ![LOP_FASTCALL1, LOP_FASTCALL2].iter().any(|&code| act.code == code as u8)) {
                            value = self.folded(run, at, &mut pc, &mut state, &act, same)?;
                        }
                        if value.is_none() {
                            self.settle(run, &mut pc, &mut state, None)?;
                        }
                    }
                    if let (Some(value), Some(call)) = (value, act.call) {
                        let Instruction::BC { a, c: 0 | 2, .. } = self.chunk.functions[self.helper].instructions[call] else {
                            return Err(Fault::Differs);
                        };
                        let (_, next) = self.helper(call)?;
                        if !matches!(self.helper(next)?.0, Word::Return { count: Some(_), .. }) {
                            state.tail = Some((a, 1));
                        }
                        state.values[usize::from(a)] = value;
                        at = next;
                        continue;
                    }
                    if let Some(value) = value {
                        state.values[usize::from(act.writes.0)] = value;
                    } else {
                        let (Word::Act(other), after) = self.caller(pc)? else { return Err(Fault::Differs) };
                        self.act(run, &mut state, next, &act, &other)?;
                        self.step(run, pc);
                        if let (Some(target), Some(exit)) = (act.target, other.target) {
                            self.arrive(run, target, exit, state.clone())?;
                            if !act.falls {
                                return Ok(());
                            }
                            return self.arrive(run, next, after, state);
                        }
                        pc = after;
                    }
                }
            }
            at = next;
        }
    }

    fn step(&self, run: &mut Run<'_>, pc: usize) {
        self.matched.set(true);
        run.same = true;
        run.visited[pc - self.start] = true;
    }

    fn store(&self, run: &mut Run<'_>, state: &mut State, to: u8, place: u8) {
        state.write(place);
        run.written.insert(place);
        let mut held = Registers::default();
        held.insert(place);
        state.values[usize::from(to)] = Value { held, ..Value::default() };
    }

    /// What the compiler has made of an operation on an argument it knew.
    fn folded(
        &self,
        run: &mut Run<'_>,
        at: usize,
        pc: &mut usize,
        state: &mut State,
        act: &Act,
        same: bool,
    ) -> Result<Option<Value>, Fault> {
        let truth = [LOP_AND, LOP_OR, LOP_NOT].iter().any(|&code| act.code == code as u8);
        let more = (0..act.run.1).map(|offset| Operand::Register(act.run.0 + offset));
        let read = act.reads.iter().flatten().copied().chain(more);
        let read: Vec<Value> = read.map(|read| state.value(read)).collect();
        let read = if truth { &read[..1] } else { &read[..] };
        let Some(parameters) = self.parameters(run, read) else { return Ok(None) };
        if !truth && (!same || parameters.iter().all(|parameter| run.guess.assumed(parameter))) {
            return Ok(self.unknown(run, at, act, read));
        }
        let mut given = Vec::new();
        if same && let (Word::Act(other), _) = self.seen(run, pc, state)? {
            let open = read.iter().position(|value| value.constant.is_none());
            let place = open.and_then(|open| *other.reads.get(open)?);
            given.extend(place.and_then(|place| self.argument(state, place)));
        }
        let default = match act.reads[1] {
            Some(right) if act.code == LOP_OR as u8 => state.value(right).constant,
            _ => None,
        };
        let test = truth.then_some(Test::Truth);
        Err(self.question(run, at, test, read, given, default).unwrap_or(Fault::Differs))
    }

    /// The field a store fills in that the caller's table has from the start.
    fn filled(&self, state: &State, act: &Act) -> Option<usize> {
        if state.filled.is_empty() || act.code != LOP_SETTABLE as u8 {
            return None;
        }
        let (table, key) = (state.value(act.reads[0]?), state.value(act.reads[1]?).constant?);
        state.filled.iter().position(|&(place, field, _)| table.held.contains(place) && field == key)
    }

    /// What the compiler works out by itself for the arguments it was given.
    fn alone(&self, run: &Run<'_>, state: &State, act: &Act) -> Option<Value> {
        if act.code == LOP_CONCAT as u8 {
            let parts = (0..act.run.1).map(|offset| state.value(Operand::Register(act.run.0 + offset)).constant);
            return self.concat(&parts.collect::<Option<Vec<_>>>()?).map(|constant| state.fixed(constant));
        }
        let left = state.value(act.reads[0]?);
        if act.code == LOP_AND as u8 || act.code == LOP_OR as u8 {
            let right = state.value(act.reads[1]?);
            let truth = self.truth(run, left)?;
            return Some(if truth == (act.code == LOP_AND as u8) { right } else { left });
        }
        if act.code == LOP_NOT as u8 {
            return Some(state.fixed(Const::Boolean(!self.truth(run, left)?)));
        }
        let known = left.constant?;
        let right = match act.reads[1] {
            Some(operand) => Some(state.value(operand).constant?),
            None => None,
        };
        act.fold(known, right).map(|constant| state.fixed(constant))
    }

    /// What an operation gives on constants, some of them not known yet.
    fn unknown(&self, run: &mut Run<'_>, at: usize, act: &Act, read: &[Value]) -> Option<Value> {
        if read.iter().all(|value| value.constant.is_some()) {
            return None;
        }
        let index = run.folded.iter().position(|(known, _)| *known == at).unwrap_or_else(|| {
            run.folded.push((at, Folded { act: *act, operands: read.to_vec() }));
            run.folded.len() - 1
        });
        Some(Value { folded: Some(u16::try_from(index).ok()?), ..Value::default() })
    }

    /// A string by its place in the table, from one on.
    fn text(&self, index: usize) -> Option<&'code [u8]> {
        let strings = &self.chunk.string_table;
        let index = index.checked_sub(1)?;
        match index.checked_sub(strings.len()) {
            None => strings.get(index).copied(),
            Some(index) => self.texts.borrow().get(index).copied(),
        }
    }

    fn named(&self, text: &'code [u8]) -> Const {
        let strings = &self.chunk.string_table;
        let mut texts = self.texts.borrow_mut();
        let index = strings.iter().chain(texts.iter()).position(|&held| held == text);
        if index.is_none() {
            texts.push(text);
        }
        Const::Text(index.map_or(strings.len() + texts.len(), |index| index + 1))
    }

    /// Strings the compiler joined, if the caller may have the result.
    fn concat(&self, parts: &[Const]) -> Option<Const> {
        let mut whole = Vec::new();
        for part in parts {
            let Const::Text(index) = *part else { return None };
            whole.extend_from_slice(self.text(index)?);
        }
        let found = self.chunk.string_table.iter().position(|&held| held == whole)?;
        Some(Const::Text(found + 1))
    }

    /// One operation of each side, on the same operands.
    fn act(&self, run: &mut Run<'_>, state: &mut State, next: usize, act: &Act, other: &Act) -> Result<(), Fault> {
        let same = act.code == other.code
            && act.detail == other.detail
            && act.takes_open == other.takes_open
            && act.run.1 == other.run.1
            && act.captures.1 == other.captures.1
            && act.target.is_some() == other.target.is_some();
        if !same {
            return Err(Fault::Differs);
        }
        let fields = match (act.object, other.object) {
            (None, None) => Some(Vec::new()),
            (Some(a), Some(b)) => words::same_object(self.chunk, (self.helper, a), (self.caller, b)),
            _ => None,
        };
        let fields = fields.ok_or(Fault::Differs)?;
        if !state.filled.is_empty() && self.shows(state, act) {
            return Err(Fault::Differs);
        }
        for pair in act.reads.iter().zip(&other.reads) {
            match pair {
                (None, None) => {}
                (Some(a), Some(b)) => {
                    self.matches(run, state, state.value(*a), *b)?;
                }
                _ => return Err(Fault::Differs),
            }
        }
        let mut count = act.run.1;
        if act.takes_open {
            let (Some((mine, theirs)), true) = (state.open, act.run.1 == 0) else { return Err(Fault::Differs) };
            count = mine.checked_sub(act.run.0).ok_or(Fault::Differs)?;
            if theirs.checked_sub(other.run.0) != Some(count) {
                return Err(Fault::Differs);
            }
            state.open = None;
        }
        for offset in 0..count {
            let (a, b) = (act.run.0 + offset, other.run.0 + offset);
            self.matches(run, state, state.values[usize::from(a)], Operand::Register(b))?;
        }
        self.captures(run, state, act, other)?;
        let slots = state.values.len() - self.variables.len();
        // Other code runs: what it shares can change. The compiler takes it that
        // no other operation does that, where it reads a variable only later.
        let calls = [LOP_CALL, LOP_FORGPREP, LOP_FORGPREP_NEXT, LOP_FORGPREP_INEXT, LOP_FORGLOOP];
        let calls = calls.iter().any(|&code| act.code == code as u8);
        let mut kept = Vec::new();
        for register in self.captured.iter().filter(|_| calls) {
            for (index, value) in state.values[..slots].iter_mut().enumerate() {
                if value.held.contains(register) {
                    value.held.remove(register);
                    kept.push(index);
                }
            }
            state.entry.remove(register);
            state.copies.retain(|(_, from)| *from != register);
        }
        if !state.closing.is_empty() {
            return Err(Fault::Differs);
        }
        for (mine, theirs) in state.shared.clone() {
            let mine = usize::from(mine);
            if !state.values[mine].held.contains(theirs) {
                return Err(Fault::Differs);
            }
            if calls {
                for (index, value) in state.values[..slots].iter_mut().enumerate() {
                    if index != mine && value.held.contains(theirs) {
                        value.held.remove(theirs);
                        kept.push(index);
                    }
                }
                state.write(theirs);
                let mut held = Registers::default();
                held.insert(theirs);
                state.values[mine] = Value { held, ..Value::default() };
            }
        }
        for (slot, held) in self.variables.iter().enumerate() {
            if let Held::Register(register) = *held
                && calls
                && self.captured.contains(register)
                && !state.values[slots + slot].held.contains(register)
            {
                return Err(Fault::Differs);
            }
        }
        if let (Some(mine), Some(theirs)) = (act.frame, other.frame) {
            for value in &mut state.values[usize::from(mine).min(slots)..slots] {
                *value = Value::default();
            }
            state.clear(theirs);
            run.written = Registers::all().without(&Registers::all().below(theirs)).either(&run.written);
        }
        // The caller read a shared variable before this and still has what it
        // read. The function alone does not show that: inlined again, its code
        // would read the variable afterwards.
        if kept.into_iter().any(|index| state.values[index].held != Registers::default()) {
            return Err(Fault::Differs);
        }
        // `return f(x)` gives as many results as the caller takes.
        let returned = act.opens
            && !other.opens
            && matches!(self.helper(next)?.0, Word::Return { count: None, .. });
        if act.opens != other.opens && !returned || !returned && act.writes.1 != other.writes.1 {
            return Err(Fault::Differs);
        }
        for offset in 0..other.writes.1 {
            let place = other.writes.0.checked_add(offset).ok_or(Fault::Differs)?;
            state.write(place);
            run.written.insert(place);
        }
        for offset in 0..other.writes.1 {
            let mut held = Registers::default();
            held.insert(other.writes.0 + offset);
            let to = usize::from(act.writes.0) + usize::from(offset);
            if to < slots {
                state.values[to] = Value { held, ..Value::default() };
            } else if !returned {
                return Err(Fault::Differs);
            }
        }
        for (key, constant) in fields {
            state.filled.push((other.writes.0, key, constant));
        }
        if returned {
            state.tail = Some((act.writes.0, other.writes.1));
        } else if act.opens {
            state.open = Some((act.writes.0, other.writes.0));
        }
        Ok(())
    }

    /// Whether an operation could tell that a table lacks some of its fields.
    fn shows(&self, state: &State, act: &Act) -> bool {
        // A store may go into the table itself.
        let first = usize::from(act.code == LOP_SETTABLE as u8);
        let run = act.run.0..act.run.0.saturating_add(act.run.1);
        let captured = (0..act.captures.1).filter_map(|offset| {
            match self.chunk.functions[self.helper].instructions[act.captures.0 + offset] {
                Instruction::BC { a: 0 | 1, b, .. } => Some(b),
                _ => None,
            }
        });
        act.takes_open
            || act.reads[first..].iter().flatten().any(|&operand| state.unfinished(state.value(operand)))
            || run.chain(captured).any(|register| state.unfinished(state.value(Operand::Register(register))))
    }

    fn captures(&self, run: &mut Run<'_>, state: &mut State, act: &Act, other: &Act) -> Result<(), Fault> {
        for offset in 0..act.captures.1 {
            let word = |function: usize, first: usize| match self.chunk.functions[function].instructions[first + offset] {
                Instruction::BC { a, b, .. } => (a, b),
                _ => (u8::MAX, 0),
            };
            let (kind, from) = word(self.helper, act.captures.0);
            let (other_kind, place) = word(self.caller, other.captures.0);
            match (kind, other_kind) {
                (0, 0) => self.matches(run, state, state.values[usize::from(from)], Operand::Register(place))?,
                (1, 1) => {
                    self.matches(run, state, state.values[usize::from(from)], Operand::Register(place))?;
                    if !state.shared.contains(&(from, place)) {
                        state.shared.push((from, place));
                    }
                }
                (2, 2) if self.variables[usize::from(from)] == Held::Slot(place) => {}
                (2, 0 | 1) if self.variables[usize::from(from)] == Held::Register(place) => {}
                _ => return Err(Fault::Differs),
            }
        }
        Ok(())
    }

    /// Move the returned values where the caller takes them.
    fn land(&self, run: &mut Run<'_>, at: usize, mut pc: usize, mut state: State) -> Result<Exit, Fault> {
        let Word::Return { first, count } = self.helper(at)?.0 else { return Err(Fault::Differs) };
        let count = match (count, state.tail) {
            (Some(count), _) => count,
            (None, Some((base, results))) => base.checked_sub(first).ok_or(Fault::Differs)? + results,
            (None, None) => return Err(Fault::Differs),
        };
        // The returned values stand for themselves from here on.
        let own = state.values.len() - self.variables.len();
        let returned = usize::from(first)..usize::from(first) + usize::from(count);
        let mut values = state.values[..own].get(returned).ok_or(Fault::Differs)?.to_vec();
        let slots = state.values.len();
        state.values.append(&mut values);
        let mut landed = vec![false; state.values.len() - slots];
        while (self.start..self.stop).contains(&pc) {
            let (word, next) = self.caller(pc)?;
            // Which returned value this puts in its place.
            let place = match word {
                Word::Nothing if self.parts(pc) => break,
                Word::Nothing => None,
                Word::Jump => {
                    run.visited[pc - self.start] = true;
                    pc = next;
                    break;
                }
                Word::Move { to, from } => Some((to, Operand::Register(from))),
                Word::Constant { to, value } => Some((to, Operand::Constant(value))),
                _ => break,
            };
            if let Some((to, operand)) = place {
                let given = (0..landed.len()).find(|&index| {
                    let value = state.values[slots + index];
                    !landed[index]
                        && match operand {
                            Operand::Register(from) => {
                                value.held.contains(from)
                                    || value.parameter.is_some() && state.origin(from).is_some()
                            }
                            Operand::Constant(constant) => {
                                value.constant == Some(constant)
                                    || value.parameter.is_some()
                                    || value.folded.is_some()
                            }
                        }
                });
                let Some(index) = given else { break };
                self.matches(run, &state, state.values[slots + index], operand)?;
                landed[index] = true;
                match operand {
                    Operand::Register(from) => state.copy(to, from),
                    Operand::Constant(constant) => state.load(to, constant),
                }
                state.values[slots + index].held.insert(to);
                run.written.insert(to);
            }
            run.visited[pc - self.start] = true;
            pc = next;
        }
        for (slot, held) in self.variables.iter().enumerate() {
            if let Held::Register(register) = *held
                && !state.values[own + slot].held.contains(register)
            {
                return Err(Fault::Differs);
            }
        }
        for &(mine, theirs) in &state.shared {
            if !state.values[usize::from(mine)].held.contains(theirs) {
                return Err(Fault::Differs);
            }
        }
        let values = state.values[slots..].iter().map(|value| value.held).collect();
        Ok(Exit { at: pc, values })
    }
}

/// How often a loop that the compiler wrote out may run where only an argument
/// says it, the most first: code for fewer rounds would leave some behind.
fn trips(state: &State, at: usize, act: &Act) -> Option<Question> {
    let bound = |offset: u8| state.values[usize::from(act.run.0.saturating_add(offset))];
    if act.code != LOP_FORNPREP as u8 || bound(1).constant.is_none() || bound(2).constant.is_none() {
        return None;
    }
    let limit = bound(0);
    let parameter = limit.parameter.filter(|_| limit.constant.is_none())?;
    let given = (1..=MAX_TRIPS).rev().map(|trips| Argument::Constant(Const::Number(f64::from(trips).to_bits())));
    Some(Question {
        at,
        slot: Some(usize::MAX),
        test: None,
        parameter: Some(usize::from(parameter)),
        parameters: Registers::default(),
        given: given.collect(),
        against: None,
        stands: false,
    })
}

/// One step of a loop whose bounds are known, and whether it jumps: the
/// compiler writes short loops out.
fn counts(state: &mut State, act: &Act) -> Option<bool> {
    let prepares = act.code == LOP_FORNPREP as u8;
    if !prepares && act.code != LOP_FORNLOOP as u8 {
        return None;
    }
    let number = |offset: u8| match state.values[usize::from(act.run.0 + offset)].constant? {
        Const::Number(bits) => Some(f64::from_bits(bits)),
        _ => None,
    };
    let (limit, step, mut index) = (number(0)?, number(1)?, number(2)?);
    if !prepares {
        index += step;
    }
    let goes = if step > 0.0 { index <= limit } else { limit <= index };
    state.values[usize::from(act.run.0 + 2)] = state.fixed(Const::Number(index.to_bits()));
    Some(goes != prepares)
}

/// The parameters below an operation.
fn below(folded: &[(usize, Folded)], index: u16, found: &mut Vec<u8>) {
    for operand in &folded[usize::from(index)].1.operands {
        found.extend(operand.parameter.filter(|_| operand.constant.is_none()));
        if let (Some(index), None) = (operand.folded, operand.constant) {
            below(folded, index, found);
        }
    }
}

impl<'code> Copy<'_, 'code> {
    /// The argument that makes an operation give what the caller has.
    fn solve(&self, folded: &[(usize, Folded)], index: u16, wanted: Const) -> Option<(usize, Const)> {
        let mut found = Vec::new();
        below(folded, index, &mut found);
        let &[parameter] = &found[..] else { return None };
        let parameter = usize::from(parameter);
        match wanted {
            Const::Number(bits) => {
                let gives = |number: f64| {
                    let number = Const::Number((number + 0.0).to_bits());
                    (result(folded, index, Some(number)) == Some(wanted)).then_some((parameter, number))
                };
                // The shortest number that gives exactly this result is the one written.
                invert(folded, index, f64::from_bits(bits))
                    .and_then(|near| (0..17).find_map(|digits| gives(format!("{near:.digits$e}").parse().ok()?)))
                    .or_else(|| (0..=64).find_map(|number| gives(f64::from(number))))
            }
            Const::Text(whole) => {
                let (_, here) = folded.get(usize::from(index))?;
                if here.act.code != LOP_CONCAT as u8 {
                    return None;
                }
                let open = here.operands.iter().position(|part| part.constant.is_none())?;
                here.operands[open].parameter?;
                let mut rest = self.text(whole)?;
                for part in &here.operands[..open] {
                    let Some(Const::Text(part)) = part.constant else { return None };
                    rest = rest.strip_prefix(self.text(part)?)?;
                }
                for part in here.operands[open + 1..].iter().rev() {
                    let Some(Const::Text(part)) = part.constant else { return None };
                    rest = rest.strip_suffix(self.text(part)?)?;
                }
                Some((parameter, self.named(rest)))
            }
            _ => None,
        }
    }
}

fn value(folded: &[(usize, Folded)], of: Value, given: Option<Const>) -> Option<Const> {
    if of.constant.is_some() {
        return of.constant;
    }
    if of.parameter.is_some() {
        return given;
    }
    result(folded, of.folded?, given)
}

/// What an operation gives once the one parameter below it is given.
fn result(folded: &[(usize, Folded)], index: u16, given: Option<Const>) -> Option<Const> {
    let (_, here) = folded.get(usize::from(index))?;
    let left = value(folded, *here.operands.first()?, given)?;
    let right = match here.operands.get(1) {
        Some(&operand) => Some(value(folded, operand, given)?),
        None => None,
    };
    here.act.fold(left, right)
}

/// Roughly the number that has to go in for this to come out.
fn invert(folded: &[(usize, Folded)], index: u16, wanted: f64) -> Option<f64> {
    let (_, here) = folded.get(usize::from(index))?;
    let known = |place: usize| match value(folded, *here.operands.get(place)?, None)? {
        Const::Number(bits) => Some(f64::from_bits(bits)),
        _ => None,
    };
    let is = |code: crate::op_code::OpCode| here.act.code == code as u8;
    let (below, wanted) = match (known(0), known(1)) {
        _ if is(LOP_MINUS) => (0, -wanted),
        (None, Some(right)) if is(LOP_ADD) => (0, wanted - right),
        (None, Some(right)) if is(LOP_SUB) => (0, wanted + right),
        (None, Some(right)) if is(LOP_MUL) => (0, wanted / right),
        (None, Some(right)) if is(LOP_DIV) => (0, wanted * right),
        (Some(left), None) if is(LOP_ADD) => (1, wanted - left),
        (Some(left), None) if is(LOP_SUB) => (1, left - wanted),
        (Some(left), None) if is(LOP_MUL) => (1, wanted / left),
        (Some(left), None) if is(LOP_DIV) => (1, left / wanted),
        _ => return None,
    };
    let below = here.operands[below];
    if below.parameter.is_some() {
        Some(wanted)
    } else {
        invert(folded, below.folded?, wanted)
    }
}
