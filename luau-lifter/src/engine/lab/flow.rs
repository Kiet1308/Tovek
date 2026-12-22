//! `flow`: the control of every function as pseudo code. `flow-plan`: only
//! plan it. `flow-check`: derive every edge from the plan again.

use super::{Job, ssa::functions};
use crate::{
    engine::{decide::{*, flow::{self, flow, oracle}}, ssa::*},
    deserializer::constant::Constant,
    instruction::Instruction,
    op_code::OpCode::*,
};
use std::{cell::RefCell, fmt::Write};

#[derive(Default)]
struct Kept {
    work: flow::Workspace,
    plan: Plan,
    ranges: Ranges,
    operands: Operands,
    strings: Vec<String>,
}

pub(super) fn run(mode: &str, job: &Job) -> Option<Result<String, String>> {
    let show: fn(&Ir, &Kept) -> Result<String, String> = match mode {
        "flow-plan" => |_, _| Ok(String::new()),
        "flow-check" => |ir, kept| oracle::check(ir, &kept.plan).map(|()| String::new()),
        "flow" => |ir, kept| Ok(text(ir, kept)),
        _ => return None,
    };
    Some(job.chunk(|chunk, key| {
        let mut kept = Kept::default();
        kept.strings.extend(chunk.string_table.iter().map(|string| String::from_utf8_lossy(string).into_owned()));
        let kept = RefCell::new(kept);
        functions(chunk, key, |_, ir| {
            let kept = &mut *kept.borrow_mut();
            operands(ir, &mut kept.plan, &mut kept.operands);
            flow(ir, &kept.operands, &mut kept.work, &mut kept.plan, &mut kept.ranges)
                .map_err(|fault| format!("pc {}: {}", fault.pc.0, fault.reason))?;
            show(ir, kept)
        })
    }))
}

/// Stands in for the part that decides about values: what is read once is an
/// operand, the stores right behind a table are its entries.
fn operands(ir: &Ir, plan: &mut Plan, out: &mut Operands) {
    out.forced.clear();
    out.forced.resize(ir.values.len(), false);
    out.entry.clear();
    out.entry.resize(ir.ops.len(), LiteralId::NONE);
    out.cut.clear();
    out.cut.resize(ir.blocks.len(), false);
    plan.literals.clear();
    plan.entries.clear();
    for capture in &ir.captures {
        if let Capture::Value(value) | Capture::Shared(value) = capture {
            out.forced[value.index()] = true;
        }
    }
    for at in 0..ir.ops.len() as u32 {
        let table = OpId(at);
        let op = ir.op(table);
        if !matches!(op.code, LOP_NEWTABLE | LOP_DUPTABLE) || op.writes.is_empty() {
            continue;
        }
        let value = ValueId(op.writes.start);
        let into = |id: OpId| {
            let all = ir.operands(id);
            match ir.op(id).code {
                LOP_SETTABLEKS | LOP_SETTABLE | LOP_SETTABLEN => {
                    all.last() == Some(&value) && !all[..all.len() - 1].contains(&value)
                }
                LOP_SETLIST => all.first() == Some(&value),
                _ => false,
            }
        };
        let reads = ir.value(value).reads as usize;
        let start = plan.entries.len();
        let mut next = at + 1;
        while plan.entries.len() - start < reads && next <= ir.value(value).reader.0 {
            if into(OpId(next)) {
                plan.entries.push(OpId(next));
            } else if ir.operands(OpId(next)).contains(&value) {
                break;
            }
            next += 1;
        }
        let used = reads - (plan.entries.len() - start) + ir.value(value).joined as usize;
        if used != 1 {
            plan.entries.truncate(start);
        }
        let entries = Span::between(start, plan.entries.len());
        let id = LiteralId(plan.literals.len() as u32);
        let last = plan.entries[entries.range()].last().copied().unwrap_or(table);
        plan.literals.push(Literal { table, last, entries });
        for entry in plan.entries[entries.range()].iter().chain([&table]) {
            out.entry[entry.index()] = id;
        }
    }
}


/// What is written as statements, with a register for every variable. An
/// operand a condition holds that is no operand of it shows as `!!`.
struct Text<'x, 'a> {
    ir: &'x Ir<'a>,
    kept: &'x Kept,
    out: String,
    depth: usize,
}

enum Close {
    End,
    Else { end: u32 },
    Until(NodeId),
}

fn text(ir: &Ir, kept: &Kept) -> String {
    let mut text = Text { ir, kept, out: String::new(), depth: 0 };
    let parameters: Vec<_> = (0..ir.parameters).map(|reg| format!("r{reg}")).collect();
    writeln!(text.out, "function {}({})", ir.proto, parameters.join(", ")).unwrap();
    text.depth = 1;
    text.body();
    text.out.push_str("end\n\n");
    text.out
}

impl Text<'_, '_> {
    fn line(&mut self, line: impl std::fmt::Display) {
        for _ in 0..self.depth {
            self.out.push('\t');
        }
        writeln!(self.out, "{line}").unwrap();
    }

    fn body(&mut self) {
        let (ir, plan) = (self.ir, &self.kept.plan);
        let mut open: Vec<(u32, Close)> = Vec::new();
        let mut loops = plan.loops.iter().peekable();
        for at in 0..=ir.blocks.len() as u32 {
            while let Some((_, close)) = open.pop_if(|(end, _)| *end == at) {
                self.depth -= 1;
                match close {
                    Close::End => self.line("end"),
                    Close::Until(test) => {
                        let test = self.node(test);
                        self.line(format!("until {test}"));
                    }
                    Close::Else { end } => {
                        self.line("else");
                        self.depth += 1;
                        open.push((end, Close::End));
                    }
                }
            }
            let Some(block) = ir.blocks.get(at as usize) else { break };
            while let Some(lasting) = loops.next_if(|lasting| lasting.head.0 == at && lasting.kind != LoopKind::For) {
                let end = lasting.latch.0 + 1;
                match lasting.kind {
                    LoopKind::While { test, .. } => {
                        let test = self.node(test);
                        self.line(format!("while {test} do"));
                        open.push((end, Close::End));
                    }
                    LoopKind::Repeat { test, .. } => {
                        self.line("repeat");
                        open.push((end, Close::Until(test)));
                    }
                    _ => {
                        self.line("while true do");
                        open.push((end, Close::End));
                    }
                }
                self.depth += 1;
            }
            if !block.live {
                continue;
            }
            for op in block.ops.range() {
                self.operation(OpId(op as u32), plan.ends[at as usize]);
            }
            match plan.ends[at as usize] {
                End::Next | End::Operand | End::Header | End::Step => {}
                End::Choose(id) => {
                    let choice = plan.choices[id.index()];
                    if !self.placed(choice.output) || choice.kind != ChoiceKind::Whole {
                        let (reg, tree) = (ir.value(choice.output).reg.0, self.node(choice.tree));
                        let more = if choice.kind == ChoiceKind::Partial { " -- more" } else { "" };
                        self.line(format!("r{reg} = {tree}{more}"));
                    }
                }
                End::If { test, split, after, .. } => {
                    let test = self.node(test);
                    self.line(format!("if {test} then"));
                    self.depth += 1;
                    open.push((split.0, if after > split { Close::Else { end: after.0 } } else { Close::End }));
                }
                End::Leave { how, test } => {
                    let how = self.leave(how, at, test);
                    if test.known() {
                        let test = self.node(test);
                        self.line(format!("if {test} then {how} end"));
                    } else {
                        self.line(how);
                    }
                }
                End::Idle(test) => {
                    let test = self.node(test);
                    self.line(format!("if {test} then end"));
                }
                End::For => {
                    let header = ir.end(BlockId(at));
                    let lasting = loops.next().expect("its loop");
                    let Form::For { numeric, .. } = ir.op(header).form else { panic!("a header") };
                    let values: Vec<_> = ir.operands(header).iter().map(|&value| self.value(value)).collect();
                    let names: Vec<_> = ir.op(header).writes.range().map(|value| format!("r{}", ir.values[value].reg.0)).collect();
                    self.line(format!("for {} {} {} do", names.join(", "), if numeric { "=" } else { "in" }, values.join(", ")));
                    self.depth += 1;
                    open.push((lasting.latch.0 + 1, Close::End));
                }
                End::Return => {
                    let values: Vec<_> = ir.operands(ir.end(BlockId(at))).iter().map(|&value| self.value(value)).collect();
                    self.line(format!("return {}", values.join(", ")).trim_end());
                }
            }
        }
    }

    fn leave(&self, how: Leave, at: u32, test: NodeId) -> String {
        match how {
            Leave::Break => "break".into(),
            Leave::Continue => "continue".into(),
            Leave::Return(id) => {
                let to = self.ir.op(id).block;
                let from = |edge: &&EdgeId| self.ir.edges[edge.index()].source.0 >= at;
                let edge = self.ir.entries(to).iter().find(from).copied();
                let values: Vec<_> = self.ir.operands(id).iter().map(|&value| match self.ir.value(value).definition {
                    Definition::Join { block, .. } if block == to => match edge {
                        Some(edge) => self.value(self.ir.input(value, edge)),
                        None => "?".into(),
                    },
                    _ => self.value(value),
                }).collect();
                let _ = test;
                format!("return {}", values.join(", ")).trim_end().into()
            }
            Leave::Past(id) => format!("goto past_{}", id.0),
        }
    }

    /// Whether a value stands at its one reader.
    fn placed(&self, id: ValueId) -> bool {
        let value = self.ir.value(id);
        let literal = self.ir.maker(id).map_or(LiteralId::NONE, |maker| self.kept.operands.entry[maker.index()]);
        let entries = self.kept.plan.literals.get(literal.index()).map_or(0, |literal| literal.entries.len() as u32);
        value.reads - entries == 1 && value.joined == 0 && !self.kept.operands.forced[id.index()]
            && (self.ir.maker(id).is_some() || self.kept.plan.chosen[id.index()].known())
    }

    fn operation(&mut self, id: OpId, end: End) {
        let ir = self.ir;
        let op = ir.op(id);
        let last = ir.end(op.block) == id && ir.successors(op.block).len() == 2;
        if op.form == Form::Dead || op.effect == Effect::Control && op.writes.is_empty() || last {
            return;
        }
        if self.kept.operands.entry[id.index()].known() && op.writes.is_empty() {
            return;
        }
        if op.produces.known() && ir.packs[op.produces.index()].demand == Demand::Open {
            return;
        }
        if let [first, ..] = op.writes.range().collect::<Vec<_>>()[..] {
            let value = ValueId(first as u32);
            let goes = |id: ValueId| ir.value(id).joined == 1;
            if op.writes.len() == 1 && (self.placed(value) || goes(value) && matches!(end, End::Operand | End::Choose(_) | End::Header)) {
                return;
            }
            let names: Vec<_> = op.writes.range().map(|value| format!("r{}", ir.values[value].reg.0)).collect();
            let text = self.made(id);
            let mark = if end == End::Operand { "!! " } else { "" };
            self.line(format!("{mark}{} = {text}", names.join(", ")));
        } else {
            let text = self.made(id);
            let mark = if end == End::Operand { "!! " } else { "" };
            self.line(format!("{mark}{text}"));
        }
    }

    fn value(&self, id: ValueId) -> String {
        if !self.placed(id) {
            return format!("r{}", self.ir.value(id).reg.0);
        }
        self.inner(id)
    }

    fn inner(&self, id: ValueId) -> String {
        match self.ir.maker(id) {
            Some(maker) => self.made(maker),
            None => match self.kept.plan.chosen.get(id.index()) {
                Some(choice) if choice.known() => format!("({})", self.node(self.kept.plan.choices[choice.index()].tree)),
                _ => format!("r{}", self.ir.value(id).reg.0),
            },
        }
    }

    /// The operand of a test, which may go along as the value.
    fn tested(&self, test: OpId, id: ValueId) -> String {
        let made = self.ir.maker(id).is_some_and(|maker| self.ir.op(maker).block == self.ir.op(test).block);
        if made && self.ir.value(id).reads == 1 && self.ir.op(test).block.index() < usize::MAX
            && self.kept.plan.ends[self.ir.op(test).block.index()] != End::Next
            && matches!(self.kept.plan.ends[self.ir.op(test).block.index()], End::Operand | End::Choose(_) | End::Header)
        {
            return self.inner(id);
        }
        self.value(id)
    }

    fn node(&self, id: NodeId) -> String {
        match self.kept.plan.nodes[id.index()] {
            Node::Test(op) => {
                let values: Vec<_> = self.ir.operands(op).iter().map(|&value| self.tested(op, value)).collect();
                let constant = || self.ir.constant(op).map_or_else(|| self.word(op), |constant| self.constant(constant));
                match self.ir.op(op).code {
                    LOP_JUMPIF | LOP_JUMPIFNOT => values[0].clone(),
                    LOP_JUMPIFEQ | LOP_JUMPIFNOTEQ => format!("{} == {}", values[0], values[1]),
                    LOP_JUMPIFLT | LOP_JUMPIFNOTLT => format!("{} < {}", values[0], values[1]),
                    LOP_JUMPIFLE | LOP_JUMPIFNOTLE => format!("{} <= {}", values[0], values[1]),
                    LOP_JUMPXEQKNIL => format!("{} == nil", values[0]),
                    LOP_JUMPXEQKB => format!("{} == {}", values[0], matches!(self.ir.word(op), Instruction::AD { aux, .. } if aux & 1 != 0)),
                    _ => format!("{} == {}", values[0], constant()),
                }
            }
            Node::Value { value, .. } => self.inner(value),
            Node::Not(a) => format!("not ({})", self.node(a)),
            Node::And(a, b) => format!("({} and {})", self.node(a), self.node(b)),
            Node::Or(a, b) => format!("({} or {})", self.node(a), self.node(b)),
            Node::Select(a, b, c) => format!("if {} then {} else {}", self.node(a), self.node(b), self.node(c)),
        }
    }

    fn constant(&self, constant: &Constant) -> String {
        match constant {
            Constant::String(at) => format!("{:?}", self.kept.strings[at.wrapping_sub(1)]),
            Constant::Number(number) => number.to_string(),
            other => format!("{other:?}"),
        }
    }

    fn word(&self, id: OpId) -> String {
        format!("{:?}", self.ir.word(id))
    }

    fn made(&self, id: OpId) -> String {
        let ir = self.ir;
        let op = ir.op(id);
        let mut values: Vec<_> = ir.operands(id).iter().map(|&value| self.value(value)).collect();
        if op.consumes.known() {
            values.push(format!("{}...", self.made(ir.packs[op.consumes.index()].producer)));
        }
        let constant = || ir.constant(id).map_or_else(String::new, |constant| self.constant(constant));
        let entry = self.kept.operands.entry[id.index()];
        match op.code {
            _ if matches!(op.form, Form::Boolean(_)) => format!("({:?} {} {})", op.code, values.join(" "), constant()).replace("LOP_JUMP", ""),
            LOP_MOVE => values.remove(0),
            LOP_LOADNIL => "nil".into(),
            LOP_LOADB => format!("{}", matches!(ir.word(id), Instruction::BC { b: 1, .. })),
            LOP_LOADN => match ir.word(id) {
                Instruction::AD { d, .. } => d.to_string(),
                _ => unreachable!(),
            },
            LOP_LOADK | LOP_GETGLOBAL => constant(),
            LOP_GETIMPORT => format!("import_{}", id.0),
            LOP_GETUPVAL => match ir.word(id) {
                Instruction::BC { b, .. } => format!("up{b}"),
                _ => unreachable!(),
            },
            LOP_GETTABLEKS => format!("{}[{}]", values[0], constant()),
            LOP_GETTABLE => format!("{}[{}]", values[0], values[1]),
            LOP_CALL => format!("{}({})", values[0], values[1..].join(", ")),
            LOP_NAMECALL => format!("{}:{}({})", values[0], constant(), values[1..].join(", ")),
            LOP_NEWTABLE | LOP_DUPTABLE => {
                let literal = self.kept.plan.literals.get(entry.index());
                let entries = literal.map_or(&[][..], |literal| &self.kept.plan.entries[literal.entries.range()]);
                let entries: Vec<_> = entries.iter().map(|&entry| {
                    let all: Vec<_> = ir.operands(entry).iter().map(|&value| {
                        if ir.maker(value) == Some(id) { String::new() } else { self.value(value) }
                    }).collect();
                    format!("{}={}", ir.constant(entry).map_or_else(String::new, |constant| self.constant(constant)), all.join(" "))
                }).collect();
                format!("{{{}}}", entries.join("; "))
            }
            LOP_NEWCLOSURE | LOP_DUPCLOSURE => format!("function#{}", ir.closures[op.closure.index()].child.0),
            LOP_GETVARARGS => "...".into(),
            code => format!("{code:?}({}{}{})", values.join(", "), if values.is_empty() { "" } else { ", " }, constant()).replace("LOP_", ""),
        }
    }
}
