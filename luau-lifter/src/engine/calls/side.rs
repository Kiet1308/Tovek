//! What the comparison asks about one function: operations and operands in one
//! form whatever words the compiler chose, values with the copies seen through,
//! and what a variable that closures share holds at some point.
//!
//! An [`Ir`] has no new value where a call may write such a variable, since
//! nothing in the function writes it. So a value read from one is only that
//! value as long as no script code ran since it was stored. [`Held::epoch`]
//! tells the contents after different calls apart.

use super::{
    constant::{Const, Pool},
    ends::Handed,
};
use crate::{
    deserializer::constant::Constant,
    engine::{program::Program, ssa::*},
    op_code::OpCode::*,
};
use std::cell::OnceCell;

const NONE: u32 = u32::MAX;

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
/// What meets in a register at a block where nothing reads it by itself.
fn unread(reg: Reg, block: BlockId) -> ValueId {
    ValueId(1 << 30 | u32::from(reg.0) << 20 | block.0)
}

/// The register and the block, if a value is one of [`unread`].
pub(super) fn as_unread(value: ValueId) -> Option<(Reg, BlockId)> {
    (value.0 >> 30 == 1).then_some((Reg((value.0 >> 20) as u8), BlockId(value.0 & 0xf_ffff)))
}

/// Which of some operations ran last, wherever control is.
pub(super) struct Last {
    /// Operations in order with what [`Self::at`] tells behind them.
    events: Vec<(u32, u32)>,
    entered: Vec<u32>,
}

impl Last {
    /// `around`: as [`Side::around`].
    fn of(ir: &Ir<'_>, around: &[u32], events: impl Iterator<Item = u32>) -> Self {
        let mut this = Self { events: events.map(|op| (op, op + 1)).collect(), entered: vec![0; ir.blocks.len()] };
        if this.events.is_empty() {
            return this;
        }
        // Something else comes back to the start of each loop with one in it.
        let mut again = vec![false; ir.blocks.len()];
        for &(op, _) in &this.events {
            let mut at = ir.op(OpId(op)).block.0;
            while at != NONE && !again[at as usize] {
                again[at as usize] = true;
                at = around[at as usize];
            }
        }
        // What each block tells at its end.
        let mut left = vec![0; ir.blocks.len()];
        let mut events = this.events.iter().peekable();
        for (at, block) in ir.blocks.iter().enumerate() {
            let here = JOIN | at as u32;
            let mut last = None;
            for &edge in if block.live { ir.entries(BlockId(at as u32)) } else { &[] } {
                let source = ir.edges[edge.index()].source.index();
                let from = if source < at {
                    left[source]
                } else if again[at] {
                    here
                } else {
                    continue;
                };
                last = Some(if last.is_none_or(|last| last == from) { from } else { here });
            }
            this.entered[at] = last.unwrap_or(0);
            left[at] = this.entered[at];
            while let Some(&(_, tells)) = events.next_if(|event| event.0 < block.ops.end) {
                left[at] = tells;
            }
        }
        this
    }

    /// Not which one, but whether the last one on some way tells something:
    /// `events` with 1 or 0.
    fn any(ir: &Ir<'_>, events: Vec<(u32, u32)>) -> Self {
        let mut this = Self { events, entered: vec![0; ir.blocks.len()] };
        let block = |op: u32| ir.op(OpId(op)).block;
        let ends = this.events.iter().zip(this.events.iter().skip(1).map(|next| block(next.0)).chain([BlockId::NONE]));
        let mut todo: Vec<BlockId> = ends.filter(|&(&(op, tells), next)| tells != 0 && block(op) != next).map(|(&(op, _), _)| block(op)).collect();
        while let Some(from) = todo.pop() {
            for to in ir.successors(from).iter().map(|edge| edge.target).filter(|&to| ir.block(to).live) {
                if std::mem::replace(&mut this.entered[to.index()], 1) == 0 && this.at(ir, At { block: to, upto: ir.block(to).ops.end }) != 0 {
                    todo.push(to);
                }
            }
        }
        this
    }

    fn count(&self, upto: u32) -> usize {
        self.events.partition_point(|event| event.0 < upto)
    }

    /// 0 if none did, the operation counted from one, or [`JOIN`] and a block.
    pub fn at(&self, ir: &Ir<'_>, at: At) -> u32 {
        match self.count(at.upto).checked_sub(1).map(|last| self.events[last]) {
            Some((op, tells)) if op >= ir.block(at.block).ops.start => tells,
            _ => self.entered[at.block.index()],
        }
    }
}

/// A register that closures share while it holds one of its variables. Each of
/// these looks at all blocks, and most are never asked for.
struct Cell {
    reg: Reg,
    /// Whether a closure stores in it: no call changes the others.
    stored: bool,
    /// Whether some closure has the variable in it.
    captured: OnceCell<Last>,
    closed: OnceCell<Last>,
    written: OnceCell<Last>,
}

/// What happens to the registers closures share, in order.
struct Shares {
    /// The operations that end their variables, and from which register on.
    closes: Vec<(u32, Reg)>,
    /// By register, the operations that store in it.
    stores: Vec<(Reg, u32)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Taken {
    Never,
    Copied,
    /// With its variable, which something stores in.
    Shared,
}

pub(super) struct Side<'a> {
    pub ir: Ir<'a>,
    program: &'a Program<'a>,
    /// The registers closures share.
    cells: Vec<Cell>,
    told: OnceCell<Shares>,
    noise: OnceCell<Last>,
    /// By block: the start of the loop around it, or of the next one out if it
    /// starts one itself.
    around: OnceCell<Vec<u32>>,
    /// By block: its place in an order where all blocks that every way to them
    /// passes it for stand right behind it, and the end of those.
    below: OnceCell<Vec<(u32, u32)>>,
    /// By value: see [`Self::captured`].
    captured: OnceCell<Vec<Taken>>,
    /// The first and the last block of each loop.
    loops: OnceCell<Vec<(BlockId, BlockId)>>,
    /// By recorded range: how many values it has.
    ranged: OnceCell<Vec<u32>>,
    /// By value and by input: the next input that is the same value, from one.
    uses: OnceCell<(Vec<u32>, Vec<u32>)>,
    /// By operation: whether it runs while the items of a list are made.
    listed: OnceCell<Vec<bool>>,
}

impl<'a> Side<'a> {
    pub fn new(program: &'a Program<'a>, ir: Ir<'a>) -> Self {
        let mut cells: Vec<Cell> = Vec::new();
        for site in &ir.closures {
            let slots = program.slots(site.child);
            for (capture, slot) in ir.captures[site.captures.range()].iter().zip(slots) {
                if let Capture::Shared(value) = *capture {
                    let reg = ir.value(value).reg;
                    match cells.iter_mut().find(|cell| cell.reg == reg) {
                        Some(cell) => cell.stored |= slot.written,
                        None => cells.push(Cell { reg, stored: slot.written, captured: OnceCell::new(), closed: OnceCell::new(), written: OnceCell::new() }),
                    }
                }
            }
        }
        Self { ir, program, cells, told: OnceCell::new(), noise: OnceCell::new(), around: OnceCell::new(), below: OnceCell::new(), captured: OnceCell::new(), loops: OnceCell::new(), ranged: OnceCell::new(), uses: OnceCell::new(), listed: OnceCell::new() }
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
        self.cells.iter().find(|cell| cell.reg == reg)
    }

    /// The operations that end the variables of a register.
    fn closes(&self, reg: Reg) -> impl Iterator<Item = u32> {
        let closes = &self.told.get_or_init(|| self.look_at_shared()).closes;
        closes.iter().filter(move |close| close.1 <= reg).map(|close| close.0)
    }

    fn capture(&self, cell: &Cell, at: At) -> bool {
        let ir = &self.ir;
        let captured = cell.captured.get_or_init(|| {
            let shared = |capture: &Capture| matches!(*capture, Capture::Shared(value) if ir.value(value).reg == cell.reg);
            let captures = ir.closures.iter().filter(|site| ir.captures[site.captures.range()].iter().any(shared));
            let mut captured: Vec<(u32, u32)> =
                captures.map(|site| (site.op.0, 1)).chain(self.closes(cell.reg).map(|op| (op, 0))).collect();
            captured.sort_unstable();
            Last::any(ir, captured)
        });
        captured.at(ir, at) != 0
    }

    fn closed(&self, cell: &Cell, at: At) -> u32 {
        cell.closed.get_or_init(|| Last::of(&self.ir, self.around(), self.closes(cell.reg))).at(&self.ir, at)
    }

    fn written(&self, cell: &Cell, at: At) -> u32 {
        let written = cell.written.get_or_init(|| {
            let stores = &self.told.get_or_init(|| self.look_at_shared()).stores;
            let first = stores.partition_point(|store| store.0 < cell.reg);
            let own = stores[first..].iter().take_while(|store| store.0 == cell.reg);
            Last::of(&self.ir, self.around(), own.map(|store| store.1))
        });
        written.at(&self.ir, at)
    }

    fn look_at_shared(&self) -> Shares {
        let ir = &self.ir;
        let mut shared = [false; 256];
        self.cells.iter().for_each(|cell| shared[usize::from(cell.reg.0)] = true);
        let close = |(op, at): (&Op, u32)| if let Effect::Close(from) = op.effect { Some((at, from)) } else { None };
        let store = |value: &Value| match value.definition {
            Definition::Result(op) if shared[usize::from(value.reg.0)] => Some((value.reg, op.0)),
            _ => None,
        };
        let mut stores: Vec<(Reg, u32)> = ir.values[..ir.joins as usize].iter().filter_map(store).collect();
        stores.sort_unstable();
        Shares { closes: ir.ops.iter().zip(0..).filter_map(close).collect(), stores }
    }

    /// The loops, inner ones first: each is the blocks from which control gets to
    /// the jump back without its start. One that is done counts as its start.
    fn around(&self) -> &[u32] {
        self.around.get_or_init(|| {
            let ir = &self.ir;
            let mut around = vec![NONE; ir.blocks.len()];
            // The outermost loop known so far that a block is in.
            let outer = |around: &[u32], mut of: u32| {
                while around[of as usize] != NONE {
                    of = around[of as usize];
                }
                of
            };
            let mut todo = Vec::new();
            for at in 0..ir.blocks.len() as u32 {
                for edge in ir.successors(BlockId(at)).iter().filter(|edge| edge.target.0 <= at) {
                    if !ir.block(edge.source).live {
                        continue;
                    }
                    let head = edge.target.0;
                    todo.push(outer(&around, at));
                    while let Some(of) = todo.pop() {
                        if of == head || around[of as usize] != NONE {
                            continue;
                        }
                        around[of as usize] = head;
                        for &edge in ir.entries(BlockId(of)) {
                            todo.push(outer(&around, ir.edges[edge.index()].source.0));
                        }
                    }
                }
            }
            around
        })
    }

    /// Whether closures share what a register holds at some point.
    pub fn shared(&self, reg: Reg, at: At) -> bool {
        self.cell(reg).is_some_and(|cell| self.capture(cell, at))
    }

    /// Which of the variables that share a register it holds: the last scope
    /// that ended in it.
    pub fn opening(&self, reg: Reg, at: At) -> u32 {
        self.cell(reg).map_or(0, |cell| self.closed(cell, at))
    }

    /// The last operation that ran other code of the script.
    pub fn noise(&self, at: At) -> u32 {
        let last = self.noise.get_or_init(|| {
            let ids = (0..self.ir.ops.len() as u32).filter(|&op| self.noisy(OpId(op)));
            Last::of(&self.ir, self.around(), ids)
        });
        last.at(&self.ir, at)
    }

    /// Whether an operation runs code that may store in a shared variable.
    pub fn noisy(&self, id: OpId) -> bool {
        let op = self.ir.op(id);
        match op.code {
            _ if op.form == Form::Dead || !self.ir.block(op.block).live => false,
            LOP_CALL => !self.quiet(id),
            LOP_NAMECALL | LOP_FORGPREP | LOP_FORGPREP_NEXT | LOP_FORGPREP_INEXT | LOP_FORGLOOP => true,
            // Only what is in a metatable, which globals and lists have none of.
            LOP_GETIMPORT | LOP_GETGLOBAL | LOP_SETGLOBAL | LOP_SETLIST | LOP_NEWCLASS => false,
            // Lines prove that it is a copy. There Luau itself reads a variable
            // of the caller behind such an operation that the function reads
            // before it.
            _ => !self.program.lines_tell() && matches!(op.effect, Effect::Lookup | Effect::Store | Effect::Dynamic),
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
        let word = self.ir.word(maker);
        if word.code != LOP_GETIMPORT {
            return false;
        }
        let name = |shift: u32| match self.ir.constants.get((word.aux >> shift & 1023) as usize) {
            Some(&Constant::String(name)) => self.program.string(name),
            _ => None,
        };
        match (word.aux >> 30, name(20), name(10)) {
            (1, Some(name), _) => {
                matches!(
                    name,
                    b"type" | b"typeof" | b"select" | b"rawequal" | b"rawget" | b"rawset" | b"rawlen" | b"unpack" | b"tonumber" | b"next"
                        | b"pairs" | b"ipairs"
                )
            }
            (2, Some(library), Some(name)) => match library {
                b"math" | b"bit32" | b"buffer" | b"vector" => true,
                // A function or a table may stand for what is put there.
                b"string" if name == b"gsub" => {
                    self.ir.operands(id).get(3).is_some_and(|&by| self.ir.value(by).kind == Kind::String)
                }
                b"string" => {
                    matches!(
                        name,
                        b"byte" | b"char" | b"len" | b"lower" | b"upper" | b"rep" | b"reverse" | b"sub" | b"find" | b"match" | b"split"
                    )
                }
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
        self.ir.taken(self.ir.op(id))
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
        let &Value { reg, definition, reader, .. } = self.ir.value(value);
        let cell = self.cell(reg).filter(|cell| cell.stored)?;
        // No variable is where a call has its function. The compiler puts it there
        // for `x = helper()` if the helper returns that call, and then does the
        // same for the call that is put back.
        let calls = |op: &Op| op.code == LOP_CALL && op.form == Form::Plain;
        if reader.known() && calls(self.ir.op(reader)) && self.ir.operands(reader)[0] == value {
            return None;
        }
        let made = match definition {
            Definition::Parameter => At { block: BlockId(0), upto: 0 },
            Definition::Result(op) => At { block: self.ir.op(op).block, upto: op.0 + 1 },
            Definition::Join { block, .. } => At { block, upto: self.ir.block(block).ops.start },
        };
        let now = if self.capture(cell, at) {
            self.noise(at)
        } else {
            // It keeps what it held when the closures lost it.
            match self.closed(cell, at) {
                last if last == self.closed(cell, made) => return None,
                last if last >= JOIN => self.noise(at),
                last if self.capture(cell, self.before(OpId(last - 1))) => self.noise(self.before(OpId(last - 1))),
                _ => return None,
            }
        };
        (now != self.noise(made)).then_some(now)
    }

    /// Whether an operation runs between the items of a list, where no
    /// statement can stand.
    pub fn in_list(&self, id: OpId) -> bool {
        self.listed.get_or_init(|| {
            let ir = &self.ir;
            let mut ends = vec![0; ir.ops.len()];
            for op in (0..ir.ops.len() as u32).map(OpId).filter(|&op| ir.op(op).code == LOP_SETLIST) {
                // Nothing leads to one without operands.
                if let Some(table) = ir.operands(op).first().and_then(|&table| ir.maker(table)) {
                    ends[table.index()] = op.0;
                }
            }
            let mut end = 0;
            ends.iter().zip(0..).map(|(&last, op)| {
                end = end.max(last);
                op < end
            }).collect()
        })[id.index()]
    }

    /// Whether an operation stores in a shared variable there: the compiler
    /// put a function in place of its call.
    pub fn stores_in_list(&self, id: OpId) -> bool {
        let written = self.ir.op(id).writes;
        written.len() == 1
            && self.shares()
            && self.shared(self.ir.values[written.start as usize].reg, self.before(id))
            && self.in_list(id)
    }

    /// Whether an operation makes a table with entries where a shared variable is
    /// by then. Luau makes that of `x = { .. }` elsewhere, and only what a function
    /// returns whose code it copied right there.
    pub fn fills_shared(&self, id: OpId) -> bool {
        let op = self.ir.op(id);
        makes_filled(&self.ir, id) && self.shares() && self.shared(self.ir.values[op.writes.start as usize].reg, self.before(id))
    }

    /// Whether a function returns a table that it makes for that.
    pub fn gives_table(&self) -> bool {
        self.ir.ops.iter().filter(|op| op.code == LOP_RETURN).any(|op| {
            self.ir.reads[op.reads.range()].first().and_then(|&value| self.ir.maker(value)).is_some_and(|maker| makes_filled(&self.ir, maker))
        })
    }

    /// What a register that closures share holds at some point: a value, or
    /// [`unread`] where some meet that nothing reads.
    pub fn content(&self, reg: Reg, at: At) -> Option<ValueId> {
        let last = self.written(self.cell(reg)?, at);
        if last == 0 {
            return (reg.0 < self.ir.parameters).then_some(ValueId(u32::from(reg.0)));
        }
        if last < JOIN {
            let mut made = self.ir.op(OpId(last - 1)).writes.range();
            return made.rfind(|&value| self.ir.values[value].reg == reg).map(|value| ValueId(value as u32));
        }
        let block = BlockId(last ^ JOIN);
        Some(self.ir.joins(block).find(|&join| self.ir.value(join).reg == reg).unwrap_or(unread(reg, block)))
    }

    /// Whether the register is written in the block before some point.
    pub fn stored_in_block(&self, reg: Reg, at: At) -> bool {
        self.cell(reg).is_some_and(|cell| {
            let last = self.written(cell, at);
            last != 0 && last < JOIN && last > self.ir.block(at.block).ops.start
        })
    }

    /// Whether every way to an operation passes another one.
    pub fn dominates(&self, first: OpId, then: OpId) -> bool {
        let (first_block, then_block) = (self.ir.op(first).block, self.ir.op(then).block);
        if first_block == then_block {
            return first < then;
        }
        let below = self.below.get_or_init(|| below(&self.ir));
        let (start, end) = below[first_block.index()];
        (start..end).contains(&below[then_block.index()].0)
    }

    /// Whether the scope of what an operation makes may reach to another one: a
    /// variable of a loop is not there behind it. One that never goes round is
    /// written as a loop too.
    pub fn reaches(&self, made: OpId, to: OpId) -> bool {
        let loops = self.loops.get_or_init(|| {
            let back = self.ir.edges.iter().filter(|edge| edge.target <= edge.source);
            back.map(|edge| (edge.target, edge.source)).collect()
        });
        let (made, to) = (self.ir.op(made).block, self.ir.op(to).block);
        let within = |of: BlockId, &(head, latch): &(BlockId, BlockId)| (head..=latch).contains(&of);
        loops.iter().all(|lasting| !within(made, lasting) || within(to, lasting))
    }

    /// Whether the variable of a value may hold another one: something stores in
    /// it, here or in a closure. Luau copies no function that is in one, and
    /// the name may mean another function by then.
    pub fn changes(&self, value: ValueId) -> bool {
        let &Value { reg, joined, range, .. } = self.ir.value(value);
        let count = || {
            let mut counts = vec![0u32; self.ir.ranges.len()];
            for value in self.ir.values.iter().filter(|value| value.range.known()) {
                counts[value.range.index()] += 1;
            }
            counts
        };
        joined != 0
            || self.captured(value) == Taken::Shared
            || self.ir.maker(value).is_some_and(|maker| self.shared(reg, self.before(maker)))
            || range.known() && self.ranged.get_or_init(count)[range.index()] > 1
    }

    /// How the closures of the function have a value.
    pub fn captured(&self, value: ValueId) -> Taken {
        self.captured.get_or_init(|| {
            let mut captured = vec![Taken::Never; self.ir.values.len()];
            for capture in &self.ir.captures {
                match *capture {
                    Capture::Value(value) => captured[value.index()] = Taken::Copied,
                    Capture::Shared(value) => captured[value.index()] = Taken::Shared,
                    Capture::Parent(_) | Capture::Hidden(_) => {}
                }
            }
            captured
        })[value.index()]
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

    /// A string by its number in a constant.
    pub fn text(&self, index: usize) -> Option<&'a [u8]> {
        self.program.string(index)
    }

    // ---- operations in one form

    /// The arguments of a call that was put back.
    pub fn handed(&self, id: OpId) -> Vec<Handed<'a>> {
        let Form::Restored(at) = self.ir.op(id).form else { return Vec::new() };
        let call = &self.ir.restored[at as usize];
        let mut values = self.ir.operands(id).iter().skip(usize::from(matches!(call.callee, Callee::Made(_))));
        call.arguments.iter().map(|argument| Handed::Constant(match *argument {
            Place::Made { .. } | Place::Entered { .. } => return Handed::Value(*values.next().expect("read by the call")),
            Place::Nothing | Place::Rest => return Handed::Nothing,
            Place::Unsaid => return Handed::Unsaid,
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
        let word = self.ir.word(id);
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

/// Whether an operation makes a table for some entries.
fn makes_filled(ir: &Ir<'_>, id: OpId) -> bool {
    let word = ir.word(id);
    word.code == LOP_DUPTABLE || word.code == LOP_NEWTABLE && (word.b != 0 || word.aux != 0)
}

/// See [`Side::below`].
fn below(ir: &Ir<'_>) -> Vec<(u32, u32)> {
    let count = ir.blocks.len();
    // By block: the last one all ways to it pass, its own number for the first.
    // Every edge but the jump back of a loop goes forwards.
    let mut above: Vec<u32> = (0..count as u32).collect();
    for at in 1..count {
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
    // How many stand below each, and then the places, outer blocks first.
    let mut size = vec![1; count];
    for at in (0..count).rev().filter(|&at| above[at] as usize != at) {
        size[above[at] as usize] += size[at];
    }
    let mut places = vec![(0, 0); count];
    // Where the next one below each goes.
    let mut free = vec![0; count];
    let mut next = 0;
    for at in 0..count {
        let from = if above[at] as usize == at { &mut next } else { &mut free[above[at] as usize] };
        let start = *from;
        *from += size[at];
        places[at] = (start, start + size[at]);
        free[at] = start + 1;
    }
    places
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
