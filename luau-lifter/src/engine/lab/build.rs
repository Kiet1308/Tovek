//! `straight`: functions without jumps through build, names and print, with a
//! plan made here: no other part is needed.

use super::Job;
use crate::{
    deserializer::chunk::Chunk,
    engine::{
        build,
        decide::*,
        names, print,
        program::Program,
        ssa::{self, *},
        tree::{FnId, Tree},
    },
    op_code::OpCode::*,
};

pub(super) fn run(mode: &str, job: &Job) -> Option<Result<String, String>> {
    match mode {
        "straight" => Some(job.chunk(|chunk, key| straight(chunk, key, job.name))),
        _ => None,
    }
}

pub(super) fn report() -> Option<String> {
    None
}

fn straight(chunk: &Chunk, key: u8, script: Option<&str>) -> Result<String, String> {
    let program = Program::new(chunk, key, false);
    let (mut tree, mut work, mut values) = (Tree::default(), build::Workspace::default(), ssa::Workspace::default());
    work.begin(&program, &mut tree);
    let mut at = 0;
    while at < tree.functions.len() {
        let id = ProtoId(tree.functions[at].proto);
        let said = |fault: Fault| format!("prototype {}, pc {}: {}", id.0, fault.pc.0, fault.reason);
        let ir = ssa::build(&program, id, &[], &mut values).map_err(said)?;
        if ir.blocks.len() != 1 {
            return Err("jumps".into());
        }
        let plan = plan(&ir);
        build::function(&program, &ir, &plan, FnId(at as u32), &mut tree, &mut work).map_err(said)?;
        values.recycle(ir);
        at += 1;
    }
    let names = names::assign(&mut tree, &names::Input { chunk, script, unique: false });
    print::print(&tree, &names, &chunk.string_table, &print::Spelling::default(), usize::MAX).ok_or("too long".into())
}

/// A value read once, by the operation behind it or by one that starts there,
/// is an operand. All others are variables.
fn plan(ir: &Ir) -> Plan {
    let mut plan = Plan {
        reads: ir.reads.clone(),
        variable: vec![VarId::NONE; ir.values.len()],
        acts: vec![Act::Nothing; ir.ops.len()],
        chosen: vec![ChoiceId::NONE; ir.values.len()],
        ends: vec![End::Return],
        line: vec![BlockId(0)],
        ..Plan::default()
    };
    for at in 0..usize::from(ir.parameters) {
        let reg = ir.values[at].reg;
        plan.variable[at] = VarId(plan.vars.len() as u32);
        plan.vars.push(Var { home: Home::Parameter, reg, range: RangeId::NONE, shared: false, invented: false });
    }
    let captured: Vec<_> = ir.captures.iter().filter_map(|capture| match capture {
        Capture::Value(value) | Capture::Shared(value) => Some(*value),
        Capture::Parent(_) => None,
    }).collect();
    // The statement each operation is part of: its last operation.
    let mut statement = OpId::NONE;
    let mut placed = vec![false; ir.ops.len()];
    let mut literal = vec![LiteralId::NONE; ir.ops.len()];
    let mut member = vec![OpId::NONE; ir.ops.len()];
    for at in (0..ir.ops.len()).rev() {
        let op = &ir.ops[at];
        if op.form == Form::Dead || matches!(op.effect, Effect::Control | Effect::Close(_)) && op.code != LOP_RETURN {
            continue;
        }
        let id = OpId(at as u32);
        let reader = if op.produces.known() && ir.packs[op.produces.index()].demand == Demand::Open {
            ir.packs[op.produces.index()].consumer
        } else if op.writes.len() == 1 {
            let value = ValueId(op.writes.start);
            let read = ir.value(value);
            if read.reads == 1 && !captured.contains(&value) { read.reader } else { OpId::NONE }
        } else {
            OpId::NONE
        };
        if reader.known() && statement.known() && member[reader.index()] == statement {
            placed[at] = true;
        } else {
            statement = id;
        }
        member[at] = statement;
    }
    // A record is followed by the stores that wait for it.
    let mut at = 0;
    while at < ir.ops.len() {
        let op = &ir.ops[at];
        if matches!(op.code, LOP_NEWTABLE | LOP_DUPTABLE) {
            let table = ValueId(op.writes.start);
            let id = LiteralId(plan.literals.len() as u32);
            let (start, mut last) = (plan.entries.len(), OpId(at as u32));
            let waiting = match ir.constant(OpId(at as u32)) {
                Some(crate::deserializer::constant::Constant::TableWithConstants(keys)) => keys.iter().filter(|key| key.1 < 0).count(),
                Some(crate::deserializer::constant::Constant::Table(keys)) => keys.len(),
                _ => 0,
            };
            let mut stores = 0;
            for next in at + 1..ir.ops.len() {
                let store = &ir.ops[next];
                let into = !store.reads.is_empty() && ir.reads[store.reads.start as usize] == table;
                if op.code == LOP_DUPTABLE && stores == waiting {
                    break;
                }
                if into && (store.code == LOP_SETLIST || op.code == LOP_DUPTABLE && store.code == LOP_SETTABLEKS) {
                    stores += 1;
                    last = OpId(next as u32);
                    plan.entries.push(last);
                    literal[next] = id;
                }
            }
            plan.literals.push(Literal { table: OpId(at as u32), last, entries: Span::between(start, plan.entries.len()) });
            literal[at] = id;
        }
        at += 1;
    }
    for at in 0..ir.ops.len() {
        let op = &ir.ops[at];
        let id = OpId(at as u32);
        if op.form == Form::Dead || matches!(op.effect, Effect::Control | Effect::Close(_)) {
            continue;
        }
        let entry = literal[at];
        let table = entry.known() && plan.literals[entry.index()].table == id;
        plan.acts[at] = match () {
            _ if entry.known() && !table => Act::Entry(entry),
            _ if placed[at] && !table => Act::Place,
            _ if op.writes.is_empty() => Act::Statement,
            _ if table => Act::Literal(entry),
            _ => Act::Store,
        };
        if placed[at] && !table {
            continue;
        }
        let home = if table { plan.literals[entry.index()].last } else { id };
        for value in op.writes.range() {
            plan.variable[value] = VarId(plan.vars.len() as u32);
            plan.vars.push(Var { home: Home::At(home), reg: ir.values[value].reg, range: RangeId::NONE, shared: false, invented: false });
        }
    }
    plan
}
