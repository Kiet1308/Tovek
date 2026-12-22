//! `flow`: the control of every function as pseudo code. `flow-plan`: only
//! plan it. `flow-check`: derive every edge from the plan again. `MODE+calls`:
//! with the calls put back that Luau copied a function to.

use super::Job;
use crate::{
    deserializer::constant::Constant,
    engine::{
        calls,
        decide::{self, flow::oracle, *},
        program::Program,
        ssa::{self, dump::dump, *},
    },
    instruction::Instruction,
    op_code::OpCode::*,
};
use std::fmt::Write;

struct Kept<'x> {
    plan: &'x Plan,
    operands: &'x Operands,
    strings: &'x [String],
}

pub(super) fn run(mode: &str, job: &Job) -> Option<Result<String, String>> {
    let (mode, calls) = mode.strip_suffix("+calls").map_or((mode, false), |mode| (mode, true));
    let show: fn(&Ir, &Kept) -> Result<String, String> = match mode {
        "flow-plan" => |_, _| Ok(String::new()),
        "flow-check" => |ir, kept| oracle::check(ir, kept.plan).map(|()| String::new()),
        "flow" => |ir, kept| Ok(text(ir, kept)),
        // As `ir`, for its other form.
        "flow-ir" => |ir, _| Ok(dump(ir)),
        _ => return None,
    };
    Some(job.chunk(|chunk, key| {
        let strings: Vec<_> = chunk.string_table.iter().map(|string| String::from_utf8_lossy(string).into_owned()).collect();
        let program = Program::new(chunk, key, false);
        let (mut values, mut work, mut plan) = (ssa::Workspace::default(), decide::Workspace::default(), Plan::default());
        let recovered = if calls { calls::recover(&program, Default::default(), &mut values) } else { Default::default() };
        let mut out = String::new();
        let mut wrong = None;
        for id in 0..chunk.functions.len() as u32 {
            let ir = ssa::build(&program, ProtoId(id), recovered.calls(ProtoId(id)), &mut values)
                .map_err(|fault| format!("prototype {id}, pc {}: {}", fault.pc.0, fault.reason))?;
            work.uncut(&ir);
            let done = control(&program, &ir, &mut work, &mut plan)
                .map_err(|fault| format!("pc {}: {}", fault.pc.0, fault.reason))
                .and_then(|()| show(&ir, &Kept { plan: &plan, operands: work.operands(), strings: &strings }));
            match done {
                Ok(shown) => out += &shown,
                Err(error) => {
                    let error = format!("prototype {id}: {error}");
                    writeln!(out, "-- ERROR {error}\n").unwrap();
                    wrong.get_or_insert(error);
                }
            }
            values.recycle(ir);
        }
        if mode == "flow" { Ok(out) } else { wrong.map_or(Ok(out), Err) }
    }))
}

/// What is written as statements, with a register for every variable. An
/// operand a condition holds that is no operand of it shows as `!!`.
struct Text<'x, 'a> {
    ir: &'x Ir<'a>,
    kept: &'x Kept<'x>,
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
        let operands = self.kept.operands;
        operands.uses[id.index()] == 1 && self.ir.value(id).joined == 0 && !operands.forced[id.index()]
            && (self.ir.maker(id).is_some() || self.kept.plan.chosen[id.index()].known())
    }

    fn operation(&mut self, id: OpId, end: End) {
        let ir = self.ir;
        let op = ir.op(id);
        let last = ir.end(op.block) == id && ir.successors(op.block).len() == 2;
        if op.form == Form::Dead || op.effect == Effect::Control && op.writes.is_empty() || last {
            return;
        }
        if matches!(self.kept.plan.acts[id.index()], Act::Entry(_) | Act::Nothing) && op.effect != Effect::Control && !matches!(op.effect, Effect::Close(_)) {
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
        if made && self.kept.operands.uses[id.index()] == 1 && self.ir.op(test).block.index() < usize::MAX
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
            _ if matches!(op.form, Form::Restored(_)) => format!("put_back({})", values.join(", ")),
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
