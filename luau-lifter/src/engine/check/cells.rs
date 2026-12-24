//! Variables that closures share. In the bytecode a closure shares a register:
//! from the first CAPTURE REF on whatever is written there goes into the cell,
//! until CLOSEUPVALS gives the register back. In the program it shares a
//! variable, from one run of its declaration to the next. Both are the same if
//!
//! * every closure that shares the register shares this variable;
//! * while the cell is open, all that is written into the register is stored in
//!   the variable, before anything can look at it;
//! * the variable is declared only while no cell of the register is open, and is
//!   not used any more once its cell is closed;
//! * no turn of a loop begins with a cell open that it makes itself;
//! * no function runs over the register while the cell is open, and none is
//!   open at a `return`.
//!
//! A closure that takes a copy of a value has the variable itself in the
//! program. So nothing may be stored in that variable from then on.

use super::*;

/// The open cell of a register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Cell {
    reg: Reg,
    var: VarId,
    /// 1 above the operation that wrote a value the variable does not have
    /// yet.
    owed: u32,
}

/// Two variables have it, each on one way.
const BOTH: VarId = VarId(u32::MAX - 1);

impl Checker<'_, '_> {
    /// The variables that closures take or share.
    pub(super) fn captures(&mut self) -> Proof {
        for site in &self.ir.closures {
            if site.captures.len() > UPVALUES {
                return self.fault(site.op, "a function that takes more variables than it can have");
            }
            if !self.printed(site.op) {
                continue;
            }
            for &capture in &self.ir.captures[site.captures.range()] {
                let (Capture::Value(value) | Capture::Shared(value)) = capture else { continue };
                let var = self.plan.variable[self.work.copies[value.index()].from.index()];
                let Some(known) = self.work.vars.get_mut(var.index()) else {
                    return self.fault(site.op, "a function that takes what is no variable");
                };
                if let Capture::Value(_) = capture {
                    known.copied = site.op.0;
                    continue;
                }
                let reg = self.ir.value(value).reg;
                if known.shared != NONE && known.cell != reg {
                    return self.fault(site.op, "one variable for the cells of two registers");
                }
                // Calls are written another way where one is an argument.
                if !self.plan.vars[var.index()].shared {
                    return self.fault(site.op, "a variable closures share without a mark");
                }
                (known.shared, known.cell, known.plain) = (site.op.0, reg, false);
                self.shares = true;
            }
        }
        // A call put back in a function inside names this one, whenever it runs.
        // A variable is shared because something stores in it.
        for (_, made) in self.ir.named() {
            let var = self.plan.variable[self.ir.op(made).writes.start as usize];
            if self.work.vars.get(var.index()).is_none_or(|known| known.values != 1 || known.shared != NONE) {
                return self.fault(made, "a function that is called by a name it does not keep");
            }
        }
        Ok(())
    }

    /// Whether the program makes a closure. One that nothing reads is left out,
    /// and nobody can tell what it took.
    fn printed(&self, closure: OpId) -> bool {
        self.plan.acts[closure.index()] != Act::Nothing && self.ir.block(self.ir.op(closure).block).live
    }

    /// The bytecode has run this operation. The program may run it later.
    pub(super) fn passes(&mut self, id: OpId) -> Proof {
        if !self.shares {
            return Ok(());
        }
        let op = self.ir.op(id);
        for at in op.writes.range() {
            let value = ValueId(at as u32);
            let Some(cell) = self.cell(self.ir.value(value).reg) else { continue };
            let var = self.work.cells[cell].var;
            let from = self.work.copies[at].from;
            let stored = self.plan.variable[from.index()] == var;
            let there = stored && {
                let known = self.work.vars[var.index()];
                known.declared && self.work.now[known.slot as usize].holds == from.0
            };
            if there {
                self.work.cells[cell].owed = 0;
            } else if stored {
                self.work.cells[cell].owed = id.0 + 1;
            } else if !self.partial(op, value, var) {
                return self.fault(id, "another value in the register of a variable closures share");
            }
        }
        // The function itself stays in the register of the first result.
        if matches!((op.code, op.form), (LOP_CALL | LOP_NAMECALL, Form::Plain))
            && self.work.cells.last().is_some_and(|cell| cell.reg.0 > self.ir.word(id).a)
        {
            return self.fault(id, "a variable closures share where a function runs");
        }
        if let Effect::Close(from) = op.effect {
            self.settled_cells(id)?;
            self.close_cells(from, id);
        }
        if op.closure.known() && self.printed(id) {
            for &capture in self.ir.taken(op) {
                if let Capture::Shared(value) = capture {
                    let from = self.work.copies[value.index()].from;
                    let var = self.plan.variable[from.index()];
                    let reg = self.ir.value(value).reg;
                    // The variable is the register from here on, so it has to
                    // hold the same already.
                    if self.cell(reg).is_none() {
                        self.look(var, from, id)?;
                    }
                    self.open_cell(reg, var, id)?;
                }
            }
        }
        Ok(())
    }

    /// Inside an expression a closure is made on some ways only: the cells that are
    /// open where a block begins, or behind the expression without one.
    pub(super) fn inner_cells(&mut self, block: Option<u32>) {
        // By block, from the first of them on: whether control gets from there to
        // the one asked for.
        let Some(first) = self.work.inner.iter().map(|inner| inner.1).min() else { return };
        let mut leads = vec![false; block.map_or(0, |at| (at + 1).saturating_sub(first) as usize)];
        if let Some(there) = leads.last_mut() {
            *there = true;
        }
        for at in (0..leads.len()).rev() {
            if leads[at] {
                for &edge in self.ir.entries(BlockId(first + at as u32)) {
                    let source = self.ir.edges[edge.index()].source.0;
                    if (first..first + at as u32).contains(&source) {
                        leads[(source - first) as usize] = true;
                    }
                }
            }
        }
        let work = &mut *self.work;
        work.cells.retain(|cell| !work.inner.iter().any(|inner| inner.0.reg == cell.reg));
        for &(cell, at) in &work.inner {
            let place = work.cells.partition_point(|other| other.reg < cell.reg);
            if (block.is_none() || leads.get((at - first) as usize) == Some(&true))
                && work.cells.get(place).is_none_or(|other| other.reg != cell.reg)
            {
                work.cells.insert(place, cell);
            }
        }
        self.state = NONE;
    }

    pub(super) fn close_cells(&mut self, from: Reg, at: OpId) {
        while let Some(&Cell { reg, var, .. }) = self.work.cells.last()
            && reg >= from
        {
            self.work.cells.pop();
            self.state = NONE;
            if var != BOTH {
                self.close(var, at);
            }
        }
    }

    /// `x = a and b` computes `a` in the register of `x`, as it will again.
    fn partial(&self, op: &Op, value: ValueId, var: VarId) -> bool {
        let is = |id: &ChoiceId| {
            let output = self.plan.choices[id.index()].output;
            self.plan.variable[output.index()] == var && self.ir.inputs(output).contains(&value)
        };
        self.choice_at(op.block.0).is_some_and(|id| is(&id)) || self.choosing.known() && is(&self.choosing)
    }

    fn cell(&self, reg: Reg) -> Option<usize> {
        self.work.cells.iter().position(|cell| cell.reg == reg)
    }

    fn open_cell(&mut self, reg: Reg, var: VarId, at: OpId) -> Proof {
        match self.cell(reg) {
            Some(cell) if self.work.cells[cell].var == var => Ok(()),
            Some(_) => self.fault(at, "two variables for one cell"),
            None => {
                // The register had a cell for it before, and this is another.
                let known = self.work.vars[var.index()];
                if known.declared && self.work.now[known.slot as usize].done != 0 {
                    return self.fault(at, "one variable for two cells of a register");
                }
                let place = self.work.cells.partition_point(|cell| cell.reg < reg);
                self.work.cells.insert(place, Cell { reg, var, owed: 0 });
                self.work.inner.push((Cell { reg, var, owed: 0 }, self.ir.op(at).block.0));
                self.state = NONE;
                Ok(())
            }
        }
    }

    /// Nobody can look at a cell before the variable has what it holds.
    pub(super) fn shows_cells(&self, time: u32, op: OpId) -> Proof {
        if self.work.cells.iter().any(|cell| cell.owed != 0 && values::when(OpId(cell.owed - 1)) < time) {
            return self.fault(op, "a shared variable that gets its value too late");
        }
        Ok(())
    }

    pub(super) fn settled_cells(&self, op: OpId) -> Proof {
        self.shows_cells(u32::MAX, op)
    }

    /// The registers of a function are gone when it returns. A cell that is still
    /// open has another function's after that.
    pub(super) fn closed_cells(&self, end: OpId) -> Proof {
        if self.work.cells.is_empty() { Ok(()) } else { self.fault(end, "a variable closures share that is not closed") }
    }

    /// A variable is declared: its cell is a new one.
    pub(super) fn renewed(&self, var: VarId, at: OpId) -> Proof {
        if self.cell(self.work.vars[var.index()].cell).is_some() {
            return self.fault(at, "a variable that is made anew while closures share its register");
        }
        Ok(())
    }

    /// The operation that writes a stored value into the cell.
    pub(super) fn kept_in_cell(&mut self, var: VarId, value: ValueId, from: OpId) -> Proof<OpId> {
        let reg = self.work.vars[var.index()].cell;
        let Some(cell) = self.cell(reg) else { return Ok(from) };
        self.work.cells[cell].owed = 0;
        if self.ir.value(value).reg == reg {
            return Ok(self.ir.maker(value).unwrap_or(from));
        }
        // A copy behind it brings it there.
        for at in from.0 + 1..self.ir.ops.len() as u32 {
            let op = self.ir.op(OpId(at));
            if op.code == LOP_MOVE
                && op.writes.range().any(|made| self.work.copies[made].from == value && self.ir.values[made].reg == reg)
            {
                return Ok(OpId(at));
            }
            if values::acts(op) {
                break;
            }
        }
        self.fault(from, "a shared variable with a value its register never has")
    }

    /// What a closure takes. It reads copies now; what it shares it only knows.
    pub(super) fn captured(&mut self, id: OpId) -> Proof {
        let op = self.ir.op(id);
        // Calls put back inside name functions that have to be there by now, but
        // for the one that is made.
        let asked = self.ir.asked;
        for &Site { child, .. } in self.ir.sites(op) {
            let first = asked.partition_point(|asked| asked.0 < child);
            for &(_, pc) in asked[first..].iter().take_while(|asked| asked.0 == child) {
                let made = self.ir.by_pc[pc.index()];
                let value = ValueId(self.ir.op(made).writes.start);
                if made != id {
                    self.look(self.plan.variable[value.index()], value, id)?;
                }
            }
        }
        let mut index = op.reads.start as usize + self.ir.evaluated(op);
        for &capture in self.ir.taken(op) {
            let (Capture::Value(raw) | Capture::Shared(raw)) = capture else { continue };
            let wanted = self.plan.reads[index];
            index += 1;
            let copied = matches!(capture, Capture::Value(_));
            let var = self.plan.variable[wanted.index()];
            let known = self.work.vars[var.index()];
            if copied && known.shared != NONE {
                return self.fault(id, "a function that takes a copy of what others change");
            }
            if raw.0 == op.writes.start {
                // It has itself once the statement has stored it.
                if self.plan.acts[id.index()] != Act::Store || self.at != id || self.plan.variable[raw.index()] != var {
                    return self.fault(id, "a function that has itself where it is not stored");
                }
                if copied {
                    self.own = var;
                }
                continue;
            }
            if copied {
                self.look(var, wanted, id)?;
                self.close(var, id);
            } else if !known.declared {
                return self.fault(id, "a function that shares a variable that is not there");
            }
        }
        Ok(())
    }

    /// A loop begins, from block `head` to `latch`. From its second turn on the
    /// closures are there that a turn made on a way that goes round.
    pub(super) fn ahead(&mut self, head: u32, latch: u32, slots: u32) -> Proof {
        let from = self.ir.blocks[head as usize].ops.start;
        let to = self.ir.blocks[latch as usize].ops.end;
        let first = self.ir.closures.partition_point(|site| site.op.0 < from);
        let mut known = false;
        for site in self.ir.closures[first..].iter().take_while(|site| site.op.0 < to) {
            if !self.printed(site.op) {
                continue;
            }
            for &capture in &self.ir.captures[site.captures.range()] {
                let (Capture::Value(value) | Capture::Shared(value)) = capture else { continue };
                let var = self.plan.variable[self.work.copies[value.index()].from.index()];
                // Those the loop declares are new on every turn.
                if !self.work.vars.get(var.index()).is_some_and(|known| known.declared && known.slot < slots) {
                    continue;
                }
                if !std::mem::replace(&mut known, true) {
                    self.goes_round(head, latch);
                }
                if !self.work.round[self.ir.op(site.op).block.index()] {
                    continue;
                }
                if let Capture::Shared(_) = capture {
                    self.open_cell(self.ir.value(value).reg, var, site.op)?;
                } else {
                    self.close(var, site.op);
                }
            }
        }
        Ok(())
    }

    /// The blocks of a loop from where control can get to the end of a turn.
    fn goes_round(&mut self, head: u32, latch: u32) {
        let (round, todo) = (&mut self.work.round, &mut self.work.labels);
        round.clear();
        round.resize(self.ir.blocks.len(), false);
        round[latch as usize] = true;
        let start = todo.len();
        todo.push(latch);
        while todo.len() > start
            && let Some(at) = todo.pop()
        {
            for &edge in self.ir.entries(BlockId(at)) {
                let source = self.ir.edges[edge.index()].source.0;
                if (head..=latch).contains(&source) && !std::mem::replace(&mut round[source as usize], true) {
                    todo.push(source);
                }
            }
        }
    }

    /// Cells that are open on any way are open.
    pub(super) fn meet_cells(&mut self, others: Span) {
        let work = &mut *self.work;
        for &other in &work.kept_cells[others.range()] {
            let place = work.cells.partition_point(|cell| cell.reg < other.reg);
            match work.cells.get_mut(place).filter(|cell| cell.reg == other.reg) {
                Some(cell) if cell.var != other.var => cell.var = BOTH,
                Some(_) => {}
                None => work.cells.insert(place, other),
            }
        }
    }

    /// At the end of a turn no cell is open that was not at its start.
    pub(super) fn same_cells(&self, start: Span, end: OpId) -> Proof {
        let start = &self.work.kept_cells[start.range()];
        if self.work.cells.iter().all(|cell| start.contains(cell)) {
            return Ok(());
        }
        self.fault(end, "a variable that all turns of a loop share but each one makes anew")
    }
}
