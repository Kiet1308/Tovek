//! What the comparison asks about one function: operations and operands in one
//! form whatever words the compiler chose, values with the copies seen through,
//! and what a variable that closures share holds at some point.
//!
//! An [`Ir`] has no new value where a call may write such a variable, since
//! nothing in the function writes it. So a value read from one is only that
//! value as long as no script code ran since it was stored. [`Held::epoch`]
//! tells the contents after different calls apart.

use super::constant::{Const, Pool};
use crate::{
    deserializer::constant::Constant,
    engine::{program::Program, ssa::*},
    op_code::OpCode::*,
};
use std::cell::OnceCell;

/// A value, or what the variable it was stored in holds since some call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Held {
    pub value: ValueId,
    /// 0: the value itself. Else as [`Last::at`] has it, of the operations that
    /// run other code.
    pub epoch: u32,
}

/// Where in the code: before the operation `upto`, or the end of the block.
#[derive(Clone, Copy, Debug)]
pub(super) struct At {
    pub block: BlockId,
    pub upto: u32,
}

/// Two ways meet with different answers; the rest is the block.
pub(super) const JOIN: u32 = 1 << 31;
/// A value nothing reads by itself: what meets in a register at a block.
pub(super) const UNREAD: u32 = 1 << 30;

/// Which of some operations ran last, wherever control is.
pub(super) struct Last {
    /// Operations in order with what [`Self::at`] tells behind them.
    events: Vec<(u32, u32)>,
    entered: Vec<u32>,
}

impl Last {
    fn of(ir: &Ir<'_>, events: impl Iterator<Item = u32>) -> Self {
        Self::telling(ir, events.map(|op| (op, op + 1)).collect())
    }

    fn telling(ir: &Ir<'_>, events: Vec<(u32, u32)>) -> Self {
        let mut this = Self { events, entered: vec![0; ir.blocks.len()] };
        if this.events.is_empty() {
            return this;
        }
        let mut joined = Vec::new();
        for (at, block) in ir.blocks.iter().enumerate().filter(|(_, block)| block.live) {
            let here = JOIN | at as u32;
            let mut last = None;
            for &edge in ir.entries(BlockId(at as u32)) {
                let source = ir.edges[edge.index()].source;
                let end = ir.block(source).ops.end;
                let from = if source.index() < at {
                    this.at(ir, At { block: source, upto: end })
                } else if this.count(block.ops.start) == this.count(end) {
                    continue;
                } else {
                    // Something happens in the loop.
                    here
                };
                last = Some(if last.is_none_or(|last| last == from) { from } else { here });
            }
            this.entered[at] = last.unwrap_or(0);
            if this.entered[at] == here {
                joined.push(at);
            }
        }
        // Where all ways bring the same or what was there already, nothing meets.
        loop {
            let before = joined.len();
            joined.retain(|&at| {
                let here = JOIN | at as u32;
                let mut other = None;
                for &edge in ir.entries(BlockId(at as u32)) {
                    let source = ir.edges[edge.index()].source;
                    let mut from = this.at(ir, At { block: source, upto: ir.block(source).ops.end });
                    while from >= JOIN && this.entered[(from ^ JOIN) as usize] != from {
                        from = this.entered[(from ^ JOIN) as usize];
                    }
                    if from != here && other.replace(from).is_some_and(|other| other != from) {
                        return true;
                    }
                }
                this.entered[at] = other.unwrap_or(0);
                false
            });
            if joined.len() == before {
                break;
            }
        }
        for at in 0..this.entered.len() {
            while this.entered[at] >= JOIN && this.entered[(this.entered[at] ^ JOIN) as usize] != this.entered[at] {
                this.entered[at] = this.entered[(this.entered[at] ^ JOIN) as usize];
            }
        }
        this
    }

    fn count(&self, upto: u32) -> usize {
        self.events.partition_point(|event| event.0 < upto)
    }

    /// 0 if none did, the operation counted from one, or [`JOIN`].
    pub fn at(&self, ir: &Ir<'_>, at: At) -> u32 {
        match self.count(at.upto).checked_sub(1).map(|last| self.events[last]) {
            Some((op, tells)) if op >= ir.block(at.block).ops.start => tells,
            _ => self.entered[at.block.index()],
        }
    }
}

/// A register that closures share while it holds one of its variables.
struct Cell {
    /// Whether some closure has the variable in it.
    captured: Last,
    closed: Last,
    written: Last,
}

pub(super) struct Side<'a> {
    pub ir: Ir<'a>,
    program: &'a Program<'a>,
    cells: Vec<(Reg, OnceCell<Cell>)>,
    noise: OnceCell<Last>,
    /// By block: the last one all ways to it pass, its own number for the first.
    above: OnceCell<Vec<u32>>,
    /// By value and by input: the next input that is the same value, from one.
    uses: OnceCell<(Vec<u32>, Vec<u32>)>,
}

impl<'a> Side<'a> {
    pub fn new(program: &'a Program<'a>, ir: Ir<'a>) -> Self {
        let mut cells: Vec<(Reg, OnceCell<Cell>)> = Vec::new();
        for capture in &ir.captures {
            if let Capture::Shared(value) = *capture {
                let reg = ir.value(value).reg;
                if cells.iter().all(|cell| cell.0 != reg) {
                    cells.push((reg, OnceCell::new()));
                }
            }
        }
        Self { ir, program, cells, noise: OnceCell::new(), above: OnceCell::new(), uses: OnceCell::new() }
    }

    pub fn before(&self, op: OpId) -> At {
        At { block: self.ir.op(op).block, upto: op.0 }
    }

    pub fn behind(&self, block: BlockId) -> At {
        At { block, upto: self.ir.block(block).ops.end }
    }

    /// Whether closures share any variable of the function.
    pub fn shares(&self) -> bool {
        !self.cells.is_empty()
    }

    fn cell(&self, reg: Reg) -> Option<&Cell> {
        let (_, cell) = self.cells.iter().find(|cell| cell.0 == reg)?;
        Some(cell.get_or_init(|| {
            let ir = &self.ir;
            let ops = 0..ir.ops.len() as u32;
            let closes = |op: u32| matches!(ir.op(OpId(op)).effect, Effect::Close(from) if from <= reg);
            let captures = |op: u32| {
                let captures = self.captures(OpId(op));
                captures.iter().any(|capture| matches!(*capture, Capture::Shared(value) if ir.value(value).reg == reg))
            };
            let captured = ops.clone().filter_map(|op| match captures(op) {
                true => Some((op, 1)),
                false => closes(op).then_some((op, 0)),
            });
            let written = ir.values[..ir.joins as usize].iter().filter(|value| value.reg == reg);
            let written = written.filter_map(|value| match value.definition {
                Definition::Result(op) => Some(op.0),
                _ => None,
            });
            Cell {
                captured: Last::telling(ir, captured.collect()),
                closed: Last::of(ir, ops.filter(|&op| closes(op))),
                written: Last::of(ir, written),
            }
        }))
    }

    /// Whether closures share what a register holds at some point.
    pub fn shared(&self, reg: Reg, at: At) -> bool {
        self.cell(reg).is_some_and(|cell| cell.captured.at(&self.ir, at) != 0)
    }

    /// Which of the variables that share a register it holds: the last scope
    /// that ended in it.
    pub fn opening(&self, reg: Reg, at: At) -> u32 {
        self.cell(reg).map_or(0, |cell| cell.closed.at(&self.ir, at))
    }

    /// The last operation that ran other code of the script.
    pub fn noise(&self, at: At) -> u32 {
        let last = self.noise.get_or_init(|| {
            let ids = (0..self.ir.ops.len() as u32).filter(|&op| self.noisy(OpId(op)));
            Last::of(&self.ir, ids)
        });
        last.at(&self.ir, at)
    }

    /// Whether an operation runs code that may store in a shared variable.
    pub fn noisy(&self, id: OpId) -> bool {
        let op = self.ir.op(id);
        match op.code {
            _ if op.form == Form::Dead => false,
            LOP_CALL => !self.quiet(id),
            LOP_NAMECALL | LOP_FORGPREP | LOP_FORGPREP_NEXT | LOP_FORGPREP_INEXT | LOP_FORGLOOP => true,
            _ => false,
        }
    }

    /// A call of a library function that runs nothing of the script.
    fn quiet(&self, id: OpId) -> bool {
        let op = self.ir.op(id);
        if !self.program.standard() || matches!(op.form, Form::Restored(_)) {
            return false;
        }
        if let Some(builtin) = op.builtin {
            // assert, tostring
            return !matches!(builtin, 1 | 63 | PCALL | XPCALL);
        }
        let Some(maker) = self.ir.maker(self.ir.operands(id)[0]) else { return false };
        let word = Word::from(self.ir.word(maker));
        if word.code != LOP_GETIMPORT {
            return false;
        }
        let name = |shift: u32| match self.ir.constants.get((word.aux >> shift & 1023) as usize) {
            Some(&Constant::String(name)) => self.program.string(name),
            _ => None,
        };
        match (word.aux >> 30, name(20), name(10)) {
            (1, Some(name), _) => {
                matches!(name, b"type" | b"typeof" | b"select" | b"rawequal" | b"rawget" | b"rawset" | b"rawlen" | b"unpack")
            }
            (2, Some(library), Some(name)) => match library {
                b"math" | b"bit32" | b"buffer" | b"vector" => true,
                b"string" => matches!(name, b"byte" | b"char" | b"len" | b"lower" | b"upper" | b"rep" | b"reverse" | b"sub"),
                b"table" => {
                    matches!(name, b"create" | b"clone" | b"freeze" | b"insert" | b"remove" | b"unpack" | b"pack" | b"clear")
                }
                b"utf8" => matches!(name, b"char" | b"codepoint" | b"len"),
                _ => false,
            },
            _ => false,
        }
    }

    /// What an operation captures.
    pub fn captures(&self, id: OpId) -> &[Capture] {
        match self.ir.closures.get(self.ir.op(id).closure.index()) {
            Some(site) => &self.ir.captures[site.captures.range()],
            None => &[],
        }
    }

    /// What reading a value at some point gives, copies seen through.
    pub fn read(&self, mut value: ValueId, mut at: At) -> Held {
        loop {
            if self.shares()
                && let Some(epoch) = self.changed(value, at)
            {
                return Held { value, epoch };
            }
            match self.ir.maker(value) {
                Some(maker) if self.ir.op(maker).code == LOP_MOVE => {
                    (value, at) = (self.ir.operands(maker)[0], self.before(maker));
                }
                _ => return Held { value, epoch: 0 },
            }
        }
    }

    /// The last operation that may have stored something else where a shared
    /// variable got this value.
    fn changed(&self, value: ValueId, at: At) -> Option<u32> {
        let &Value { reg, definition, .. } = self.ir.value(value);
        if !self.shared(reg, at) {
            return None;
        }
        let since = match definition {
            Definition::Parameter => 0,
            Definition::Result(op) => self.noise(At { block: self.ir.op(op).block, upto: op.0 + 1 }),
            Definition::Join { block, .. } => self.noise(At { block, upto: self.ir.block(block).ops.start }),
        };
        let now = self.noise(at);
        (now != since).then_some(now)
    }

    /// What a register that closures share holds at some point: a value, or
    /// [`UNREAD`] and the block where some meet that nothing reads.
    pub fn content(&self, reg: Reg, at: At) -> Option<ValueId> {
        let last = self.cell(reg)?.written.at(&self.ir, at);
        if last == 0 {
            return (reg.0 < self.ir.parameters).then_some(ValueId(u32::from(reg.0)));
        }
        if last < JOIN {
            let mut made = self.ir.op(OpId(last - 1)).writes.range();
            return made.rfind(|&value| self.ir.values[value].reg == reg).map(|value| ValueId(value as u32));
        }
        let block = BlockId(last ^ JOIN);
        Some(self.ir.joins(block).find(|&join| self.ir.value(join).reg == reg).unwrap_or(ValueId(UNREAD | block.0)))
    }

    /// Whether the register is written in the block before some point.
    pub fn stored_in_block(&self, reg: Reg, at: At) -> bool {
        self.cell(reg).is_some_and(|cell| {
            let last = cell.written.at(&self.ir, at);
            last != 0 && last < JOIN && last > self.ir.block(at.block).ops.start
        })
    }

    /// Whether every way to an operation passes another one.
    pub fn dominates(&self, first: OpId, then: OpId) -> bool {
        let (first_block, mut block) = (self.ir.op(first).block, self.ir.op(then).block);
        if first_block == block {
            return first < then;
        }
        // Every edge but the jump back of a loop goes forwards.
        let above = self.above.get_or_init(|| {
            let ir = &self.ir;
            let mut above: Vec<u32> = (0..ir.blocks.len() as u32).collect();
            for at in 1..ir.blocks.len() {
                let mut last = None;
                for &edge in ir.entries(BlockId(at as u32)) {
                    let mut from = ir.edges[edge.index()].source.0;
                    if from as usize >= at {
                        continue;
                    }
                    if let Some(mut other) = last {
                        while from != other {
                            if from > other {
                                from = above[from as usize];
                            } else {
                                other = above[other as usize];
                            }
                        }
                    }
                    last = Some(from);
                }
                above[at] = last.unwrap_or(at as u32);
            }
            above
        });
        while block > first_block && above[block.index()] != block.0 {
            block = BlockId(above[block.index()]);
        }
        block == first_block
    }

    /// The joins a value is an input of.
    pub fn joins_of(&self, value: ValueId) -> impl Iterator<Item = BlockId> + '_ {
        let ir = &self.ir;
        let (first, next) = self.uses.get_or_init(|| {
            let (mut first, mut next) = (vec![0; ir.values.len()], vec![0; ir.inputs.len()]);
            for (at, input) in ir.inputs.iter().enumerate() {
                next[at] = std::mem::replace(&mut first[input.index()], at as u32 + 1);
            }
            (first, next)
        });
        let some = |at: u32| (at != 0).then_some(at);
        std::iter::successors(some(first[value.index()]), move |&at| some(next[at as usize - 1])).map(|at| {
            let start = |join: &Value| match join.definition {
                Definition::Join { block, inputs } => (inputs, block),
                _ => unreachable!("joins stand behind the rest"),
            };
            let joins = &ir.values[ir.joins as usize..];
            start(&joins[joins.partition_point(|join| start(join).0 < at) - 1]).1
        })
    }

    // ---- operations in one form

    /// The arguments of a call that was put back.
    pub fn handed(&self, id: OpId) -> Vec<Result<ValueId, Const<'a>>> {
        let Form::Restored(at) = self.ir.op(id).form else { return Vec::new() };
        let call = &self.ir.restored[at as usize];
        let mut values = self.ir.operands(id).iter().skip(usize::from(matches!(call.callee, Callee::Made(_))));
        call.arguments.iter().map(|argument| Err(match *argument {
            Place::Made { .. } | Place::Entered { .. } => return Ok(*values.next().expect("read by the call")),
            Place::Nil => Const::Nil,
            Place::Boolean(value) => Const::Boolean(value),
            Place::Number(value) => Const::number(value),
            Place::Integer(value) => Const::Integer(value),
            Place::String(text) => Const::String(text),
            Place::Constant(id, at) => Pool::constant(&self.program.function(id).constants[at as usize]),
        })).collect()
    }

    pub fn constant(&self, id: OpId) -> Option<&'a Constant> {
        self.ir.constant(id)
    }

    /// Whether an operation only moves values, control or the bounds of a scope.
    pub fn alone(&self, id: OpId) -> bool {
        let op = self.ir.op(id);
        op.form == Form::Dead
            || matches!(op.code, LOP_MOVE | LOP_LOADK | LOP_LOADB | LOP_LOADN | LOP_LOADNIL | LOP_JUMP | LOP_JUMPBACK
                | LOP_CLOSEUPVALS | LOP_NOP)
    }

    /// The operation behind one that has one way on, with the edge it takes.
    pub fn follow(&self, id: OpId) -> Option<(OpId, EdgeId)> {
        let block = self.ir.block(self.ir.op(id).block);
        if id.0 + 1 < block.ops.end {
            return Some((OpId(id.0 + 1), EdgeId::NONE));
        }
        let edge = EdgeId(block.out.start);
        (!block.out.is_empty()).then(|| (self.enter(edge), edge))
    }

    /// The operation an edge leads to.
    pub fn enter(&self, edge: EdgeId) -> OpId {
        OpId(self.ir.block(self.ir.edges[edge.index()].target).ops.start)
    }

    pub fn question(&self, id: OpId) -> Option<Question> {
        let op = self.ir.op(id);
        let word = Word::from(self.ir.word(id));
        let (asks, holds) = match op.code {
            LOP_JUMPIF => (Ask::Truth, true),
            LOP_JUMPIFNOT => (Ask::Truth, false),
            LOP_JUMPIFEQ => (Ask::Equal, true),
            LOP_JUMPIFNOTEQ => (Ask::Equal, false),
            LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS => (Ask::Equal, word.aux >> 31 == 0),
            LOP_JUMPIFLT => (Ask::Less, true),
            LOP_JUMPIFNOTLT => (Ask::Less, false),
            LOP_JUMPIFLE => (Ask::LessEqual, true),
            LOP_JUMPIFNOTLE => (Ask::LessEqual, false),
            _ => return None,
        };
        let value = match op.form {
            Form::Boolean(Comparison { negate, .. }) => Some(negate),
            _ => None,
        };
        Some(Question { asks, jumps_if: holds, value })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Ask {
    Truth,
    Equal,
    Less,
    LessEqual,
}

/// A test, or a comparison for its value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Question {
    pub asks: Ask,
    pub jumps_if: bool,
    /// Whether the value is the opposite of what is asked; none for a jump.
    pub value: Option<bool>,
}
