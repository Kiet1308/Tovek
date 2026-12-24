//! Wrong plans on purpose. An accepted plan is changed at one place; what the
//! checks still accept has to print as the same text, or be looked at. With
//! `MUTANTS=n` each function gets n changes, `KIND=name` keeps one kind, `SEED=n`
//! throws other dice. With
//! `MUTANT_DIR=dir` those with another text go there beside the bytecode, to be
//! run against it in the mock world.

use super::*;
use crate::{
    deserializer::chunk::Chunk,
    engine::{build, names, print, tree::*},
};

/// The same row of numbers on every run.
pub(in crate::engine::lab) struct Dice(pub u64);

impl Dice {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub fn below(&mut self, end: usize) -> usize {
        if end == 0 { 0 } else { (self.next() % end as u64) as usize }
    }
}

fn nudge(id: u32, dice: &mut Dice) -> u32 {
    if dice.below(2) == 0 { id.wrapping_add(1) } else { id.saturating_sub(1) }
}

/// Changes the plan at one place and says what was done, or nothing if the
/// dice fell on a place that has nothing to change.
fn mutate(ir: &Ir, plan: &mut Plan, dice: &mut Dice) -> Option<(&'static str, String)> {
    let ops = plan.acts.len();
    let acting: Vec<usize> = (0..ops).filter(|&at| plan.acts[at] != Act::Nothing).collect();
    let blocks = plan.ends.len() as u32;
    let act = |dice: &mut Dice| acting.get(dice.below(acting.len())).copied();
    macro_rules! pick {
        ($list:expr) => {{
            let count = $list.len();
            if count == 0 {
                return None;
            }
            dice.below(count)
        }};
    }
    let done = |name: &'static str, what: String| Some((name, what));
    match dice.below(39) {
        0 => {
            let (a, b) = (dice.below(acting.len()), dice.below(acting.len()));
            let (a, b) = (*acting.get(a)?, *acting.get(b)?);
            plan.acts.swap(a, b);
            done("swap acts", format!("{a} {b}"))
        }
        1 => {
            let at = act(dice)?;
            let was = plan.acts[at];
            plan.acts[at] = Act::Nothing;
            done("drop act", format!("{at} {was:?}"))
        }
        2 => {
            let at = act(dice)?;
            let was = plan.acts[at];
            plan.acts[at] = *[Act::Place, Act::Store, Act::Statement, Act::Forward].get(dice.below(4))?;
            done("other act", format!("{at} {was:?} {:?}", plan.acts[at]))
        }
        3 | 4 => {
            // Another value of the same register, or any other.
            let at = pick!(plan.reads);
            let was = plan.reads[at];
            let reg = ir.value(was).reg;
            let same: Vec<u32> = (0..ir.values.len() as u32)
                .filter(|&value| ir.values[value as usize].reg == reg && value != was.0)
                .collect();
            let other = if same.is_empty() || dice.below(4) == 0 {
                dice.below(ir.values.len()) as u32
            } else {
                same[dice.below(same.len())]
            };
            plan.reads[at] = ValueId(other);
            done("read another value", format!("read {at} v{} v{other}", was.0))
        }
        5 | 6 => {
            // Two reads of one operation change places.
            let at = pick!(ir.ops);
            let reads = ir.ops[at].reads.range();
            if reads.len() < 2 {
                return None;
            }
            let (a, b) = (reads.start + dice.below(reads.len()), reads.start + dice.below(reads.len()));
            plan.reads.swap(a, b);
            done("swap reads", format!("op {at}: {a} {b}"))
        }
        7 | 8 => {
            let at = pick!(plan.variable);
            let was = plan.variable[at];
            plan.variable[at] = if dice.below(4) == 0 || plan.vars.is_empty() {
                VarId::NONE
            } else {
                VarId(dice.below(plan.vars.len()) as u32)
            };
            done("another variable", format!("v{at} x{} x{}", was.0, plan.variable[at].0))
        }
        9 | 10 => {
            // One variable for two, as a planner would join them.
            if plan.vars.len() < 2 {
                return None;
            }
            let (a, b) = (VarId(dice.below(plan.vars.len()) as u32), VarId(dice.below(plan.vars.len()) as u32));
            if a == b || plan.vars[a.index()].reg != plan.vars[b.index()].reg && dice.below(4) != 0 {
                return None;
            }
            let (a, b) = (a.min(b), a.max(b));
            plan.variable.iter_mut().filter(|var| **var == b).for_each(|var| *var = a);
            plan.vars[a.index()].shared |= plan.vars[b.index()].shared;
            done("join variables", format!("x{} x{}", a.0, b.0))
        }
        11 | 12 => {
            let at = pick!(plan.vars);
            let was = plan.vars[at].home;
            let near = |op: OpId, dice: &mut Dice| {
                OpId((op.0 as i64 + dice.below(9) as i64 - 4).clamp(0, ops as i64 - 1) as u32)
            };
            plan.vars[at].home = match (was, dice.below(3)) {
                (Home::At(op), 0) => Home::Before(op),
                (Home::At(op) | Home::Before(op), 1) => Home::Before(near(op, dice)),
                (Home::At(op) | Home::Before(op), _) => Home::At(near(op, dice)),
                (_, _) => Home::Before(OpId(dice.below(ops) as u32)),
            };
            done("another home", format!("x{at} {was:?} {:?}", plan.vars[at].home))
        }
        13 => {
            let at = pick!(plan.vars);
            plan.vars[at].shared ^= true;
            done("shared", format!("x{at}"))
        }
        14 | 15 => {
            let at = pick!(plan.literals);
            let entries = plan.literals[at].entries;
            if entries.is_empty() {
                return None;
            }
            let what = dice.below(4);
            match what {
                0 => plan.literals[at].entries.end -= 1,
                1 => plan.literals[at].entries.start += 1,
                2 => {
                    plan.literals[at].entries.end -= 1;
                    let last = plan.entries[plan.literals[at].entries.range()].last().copied();
                    plan.acts[plan.literals[at].last.index()] = Act::Statement;
                    plan.literals[at].last = last.unwrap_or(plan.literals[at].table);
                }
                _ => {
                    let (a, b) = (
                        entries.start as usize + dice.below(entries.len()),
                        entries.start as usize + dice.below(entries.len()),
                    );
                    plan.entries.swap(a, b);
                }
            }
            done("entries", format!("literal {at} {what}"))
        }
        16 => {
            // One more store into the literal.
            let at = pick!(plan.literals);
            let Literal { table, last, entries } = plan.literals[at];
            if entries.end as usize != plan.entries.len() || last.index() + 1 >= ops {
                return None;
            }
            let table = ValueId(ir.op(table).writes.start);
            let next = (last.0 + 1..ops as u32).find(|&op| {
                ir.ops[op as usize].effect == Effect::Store
                    && plan.operands(&ir.ops[op as usize]).first() == Some(&table)
            })?;
            plan.entries.push(OpId(next));
            plan.literals[at].entries.end += 1;
            plan.literals[at].last = OpId(next);
            plan.acts[next as usize] = Act::Entry(LiteralId(at as u32));
            done("longer literal", format!("literal {at} takes {next}"))
        }
        17 => {
            let at = pick!(plan.multiples);
            let stores = plan.multiples[at].stores;
            let (a, b) =
                (stores.start as usize + dice.below(stores.len()), stores.start as usize + dice.below(stores.len()));
            plan.stores.swap(a, b);
            done("swap stores", format!("multiple {at}"))
        }
        18 => {
            let at = dice.below(ops);
            if !matches!(
                ir.ops[at].code,
                crate::op_code::OpCode::LOP_JUMPIFLT
                    | crate::op_code::OpCode::LOP_JUMPIFNOTLT
                    | crate::op_code::OpCode::LOP_JUMPIFLE
                    | crate::op_code::OpCode::LOP_JUMPIFNOTLE
            ) {
                return None;
            }
            plan.reversed.resize(ops, false);
            plan.reversed[at] ^= true;
            done("reversed", format!("{at}"))
        }
        19 | 20 | 21 => {
            let at = pick!(plan.ends);
            let was = plan.ends[at];
            if !ir.blocks[at].live {
                return None;
            }
            plan.ends[at] = match was {
                End::Leave { how, test } => match dice.below(3) {
                    0 => End::Leave { how: if how == Leave::Break { Leave::Continue } else { Leave::Break }, test },
                    1 => End::Next,
                    _ => End::Idle(test),
                },
                End::If { test, arm, split, after } => match dice.below(5) {
                    0 => End::If { test, arm: BlockId(nudge(arm.0, dice)), split, after },
                    1 => End::If { test, arm, split: BlockId(nudge(split.0, dice)), after },
                    2 => End::If { test, arm, split, after: BlockId(nudge(after.0, dice)) },
                    3 => End::If { test, arm, split, after: split },
                    _ => End::Leave { how: *[Leave::Break, Leave::Continue].get(dice.below(2))?, test },
                },
                End::Next if dice.below(2) == 0 => {
                    End::Leave { how: *[Leave::Break, Leave::Continue].get(dice.below(2))?, test: NodeId::NONE }
                }
                End::Next => End::Return,
                End::Choose(_) | End::Operand | End::For | End::Header | End::Step | End::Return | End::Gone => End::Next,
                End::Idle(test) => End::Leave { how: Leave::Break, test },
            };
            done("end", format!("b{at} {was:?} {:?}", plan.ends[at]))
        }
        22 | 23 | 24 => {
            let at = pick!(plan.nodes);
            let was = plan.nodes[at];
            plan.nodes[at] = match was {
                Node::And(a, b) => *[Node::Or(a, b), Node::And(b, a)].get(dice.below(2))?,
                Node::Or(a, b) => *[Node::And(a, b), Node::Or(b, a)].get(dice.below(2))?,
                Node::Select(a, b, c) => *[Node::Select(a, c, b), Node::Select(b, a, c)].get(dice.below(2))?,
                Node::Not(a) => plan.nodes[a.index()],
                Node::Value { value, edge } => match dice.below(2) {
                    0 => Node::Value { value: ValueId(dice.below(ir.values.len()) as u32), edge },
                    _ => Node::Value { value, edge: EdgeId(nudge(edge.0, dice)) },
                },
                Node::Test(op) => {
                    plan.nodes.push(Node::Test(op));
                    Node::Not(NodeId(plan.nodes.len() as u32 - 1))
                }
            };
            done("node", format!("n{at} {was:?} {:?}", plan.nodes[at]))
        }
        25 | 26 => {
            let at = pick!(plan.loops);
            let was = plan.loops[at];
            let is = &mut plan.loops[at];
            match dice.below(4) {
                0 => {
                    is.kind = match was.kind {
                        LoopKind::While { .. } | LoopKind::Repeat { .. } => LoopKind::Forever,
                        LoopKind::Forever => LoopKind::For,
                        LoopKind::For => LoopKind::Forever,
                    }
                }
                1 => is.latch = BlockId(nudge(was.latch.0, dice).min(blocks - 1)),
                2 => is.head = BlockId(nudge(was.head.0, dice).min(blocks - 1)),
                _ => {
                    is.kind = match was.kind {
                        LoopKind::While { test, body } => LoopKind::While { test, body: BlockId(nudge(body.0, dice)) },
                        LoopKind::Repeat { test, from } => {
                            LoopKind::Repeat { test, from: BlockId(nudge(from.0, dice)) }
                        }
                        _ => return None,
                    }
                }
            }
            done("loop", format!("{was:?} {:?}", plan.loops[at]))
        }
        27 | 28 => {
            let at = pick!(plan.choices);
            let was = plan.choices[at];
            let is = &mut plan.choices[at];
            match dice.below(3) {
                0 => is.last = BlockId(nudge(was.last.0, dice).min(blocks - 1)),
                1 => is.output = ValueId(dice.below(ir.values.len()) as u32),
                _ => is.kind = *[ChoiceKind::Whole, ChoiceKind::Partial, ChoiceKind::Kept].get(dice.below(3))?,
            }
            done("choice", format!("{was:?} {:?}", plan.choices[at]))
        }
        29 => {
            let (a, b) = (dice.below(ops), dice.below(ops));
            let (first, last) = (OpId(a.min(b) as u32), OpId(a.max(b) as u32));
            plan.scopes.push(Scope { first, last });
            plan.scopes.sort_unstable_by_key(|scope| (scope.first, std::cmp::Reverse(scope.last)));
            done("scope", format!("{} {}", first.0, last.0))
        }
        30 => {
            let at = pick!(plan.multiples);
            let Multiple { stores, .. } = plan.multiples[at];
            plan.multiples[at].stores.end = stores.end - 1;
            done("shorter multiple", format!("{at}"))
        }
        31..=33 => {
            // A value read once goes to its reader, or gets a variable.
            let at = pick!(plan.variable);
            let value = ValueId(at as u32);
            let maker = ir.maker(value)?;
            if ir.op(maker).writes.len() != 1 || matches!(ir.op(maker).form, Form::For { .. }) {
                return None;
            }
            if plan.variable[at].known() {
                plan.variable[at] = VarId::NONE;
                if plan.acts[maker.index()] == Act::Store {
                    plan.acts[maker.index()] = Act::Place;
                }
            } else {
                if plan.acts[maker.index()] == Act::Forward {
                    return None;
                }
                plan.variable[at] = VarId(plan.vars.len() as u32);
                let at = match plan.acts[maker.index()] {
                    Act::Literal(id) => plan.literals[id.index()].last,
                    _ => maker,
                };
                plan.vars.push(Var {
                    home: Home::At(at),
                    reg: ir.value(value).reg,
                    range: RangeId::NONE,
                    shared: false,
                    invented: false,
                });
                if plan.acts[maker.index()] == Act::Place {
                    plan.acts[maker.index()] = Act::Store;
                }
            }
            done("place or name", format!("v{at} {}", plan.variable[at].0))
        }
        34 | 35 => {
            // Another copy that is seen through, or one less.
            let at = act(dice)?;
            if ir.ops[at].code != crate::op_code::OpCode::LOP_MOVE
                || plan.variable[ir.ops[at].writes.start as usize].known()
            {
                return None;
            }
            let of = plan.reads[ir.ops[at].reads.start as usize];
            let made = ValueId(ir.ops[at].writes.start);
            if plan.acts[at] == Act::Forward {
                plan.acts[at] = Act::Store;
                plan.variable[made.index()] = VarId(plan.vars.len() as u32);
                plan.vars.push(Var {
                    home: Home::At(OpId(at as u32)),
                    reg: ir.value(made).reg,
                    range: RangeId::NONE,
                    shared: false,
                    invented: false,
                });
                for (seen, read) in plan.reads.iter_mut().zip(&ir.reads) {
                    if *read == made {
                        *seen = made;
                    }
                }
            } else {
                plan.acts[at] = Act::Forward;
                plan.reads.iter_mut().filter(|read| **read == made).for_each(|read| *read = of);
            }
            done("copy", format!("{at} {:?}", plan.acts[at]))
        }
        36 => {
            // A variable is not copied before it changes.
            let at = act(dice)?;
            if ir.ops[at].code != crate::op_code::OpCode::LOP_MOVE || plan.acts[at] != Act::Store {
                return None;
            }
            let made = ValueId(ir.ops[at].writes.start);
            let of = plan.reads[ir.ops[at].reads.start as usize];
            plan.acts[at] = Act::Forward;
            plan.variable[made.index()] = VarId::NONE;
            plan.reads.iter_mut().filter(|read| **read == made).for_each(|read| *read = of);
            done("no snapshot", format!("{at}"))
        }
        37 => {
            // The second result goes where the first one does.
            let ops: Vec<_> = ir.ops.iter().filter(|op| op.writes.len() > 1).collect();
            let writes = ops.get(dice.below(ops.len()))?.writes;
            let (a, b) =
                (writes.start as usize + dice.below(writes.len()), writes.start as usize + dice.below(writes.len()));
            if a == b || !plan.variable[a].known() {
                return None;
            }
            plan.variable[b] = plan.variable[a];
            done("two results", format!("v{a} v{b}"))
        }
        _ => {
            let (a, b) = (dice.below(plan.vars.len()), dice.below(plan.vars.len()));
            if a == b || plan.vars.is_empty() {
                return None;
            }
            let home = plan.vars[a].home;
            plan.vars[a].home = plan.vars[b].home;
            plan.vars[b].home = home;
            done("swap homes", format!("x{a} x{b}"))
        }
    }
}

fn copy(plan: &Plan) -> Plan {
    macro_rules! copied {
        ($($name:ident),+ $(,)?) => { Plan { $($name: plan.$name.clone(),)+ } };
    }
    copied!(
        reads, variable, vars, acts, reversed, literals, entries, multiples, stores, scopes, nodes, choices, chosen,
        loops, tails, ends, line, full,
    )
}

type Planned<'a> = (Box<Ir<'a>>, Box<Plan>);

/// The text of the chunk, with another plan for one function.
fn text(program: &Program, all: &[Planned], other: Option<(usize, &Plan)>) -> Result<String, String> {
    let (mut tree, mut work) = (Tree::default(), build::Workspace::default());
    work.begin(program, false, &mut tree);
    let mut at = 0;
    while at < tree.functions.len() {
        let proto = tree.functions[at].proto as usize;
        let (ir, plan) = &all[proto];
        let plan = other.filter(|other| other.0 == proto).map_or(&**plan, |other| other.1);
        build::function(program, ir, plan, FnId(at as u32), &mut tree, &mut work)
            .map_err(|fault| format!("build: {}", fault.reason))?;
        at += 1;
    }
    let names = names::assign(&mut tree, &names::Input { chunk: program.chunk, script: None, unique: false, vector3: false, game: false, others: None, reasons: false }, &mut names::Workspace::default())?;
    print::print(&tree, &names, &program.chunk.string_table, &[], &print::Spelling::default(), usize::MAX, &mut Default::default())
        .ok_or("too long".into())
}

pub(super) fn run(chunk: &Chunk, key: u8, name: &str, bytecode: &[u8]) -> Result<String, String> {
    let folder = std::env::var("MUTANT_DIR").ok();
    static FILES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let file = FILES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut written = 0;
    let save = |ending: &str, bytes: &[u8]| {
        if let Some(folder) = &folder {
            std::fs::write(format!("{folder}/{file:05}{ending}"), bytes).expect("the folder of the mutants");
        }
    };
    let program = Program::new(chunk, key, false);
    let mut values = ssa::Workspace::default();
    let (mut plans, mut checks) = (decide::Workspace::default(), check::Workspace::default());
    let mut all = Vec::new();
    for id in 0..chunk.functions.len() as u32 {
        let said = |fault: Fault| fault.reason.to_string();
        let ir = ssa::build(&program, ProtoId(id), &[], &mut values).map_err(said)?;
        let plan = decide(&program, &ir, Style::Readable, &mut plans).map_err(said)?;
        check::check(&program, &ir, &plan, &mut checks).map_err(said)?;
        all.push((ir, plan));
    }
    let right = text(&program, &all, None)?;
    save(&format!("-{key}.luaubc"), bytecode);
    save(".right", right.as_bytes());
    let each = std::env::var("MUTANTS").ok().and_then(|count| count.parse().ok()).unwrap_or(20);
    let only = std::env::var("KIND").ok();
    let mut out = String::new();
    for (id, (ir, plan)) in all.iter().enumerate() {
        let salt = std::env::var("SEED").ok().and_then(|seed| seed.parse::<u64>().ok()).unwrap_or(0).wrapping_mul(0x2545_F491_4F6C_DD1D);
        let mut dice = Dice(0x9e37_79b9_7f4a_7c15 ^ salt ^ (id as u64) << 32 ^ ir.ops.len() as u64 ^ right.len() as u64);
        for _ in 0..each {
            let mut wrong = copy(plan);
            let Some((kind, what)) = mutate(ir, &mut wrong, &mut dice) else { continue };
            if only.as_ref().is_some_and(|only| only != kind) {
                continue;
            }
            let place = || format!("{name} p{id}: {what}");
            // A panic is no answer: the planner may be wrong in any way.
            let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                check::check(&program, ir, &wrong, &mut checks)
            }));
            let Ok(checked) = checked else {
                checks = check::Workspace::default();
                note(format!("{kind}: panic"), place);
                continue;
            };
            if checked.is_err() {
                note(format!("{kind}: refused"), String::new);
                continue;
            }
            let printed =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| text(&program, &all, Some((id, &wrong)))));
            match printed {
                Ok(Ok(text)) if text == right => note(format!("{kind}: the same text"), String::new),
                Ok(Ok(text)) => {
                    note(format!("{kind}: ANOTHER TEXT"), place);
                    save(&format!(".{written}.luau"), format!("{text}\n-- {kind} {}\n", place()).as_bytes());
                    written += 1;
                    out += &format!("==== {} {}\n{}\n", kind, place(), differ(&right, &text));
                }
                Ok(Err(error)) => note(format!("{kind}: {error}"), place),
                Err(_) => note(format!("{kind}: build panics"), place),
            }
        }
    }
    Ok(out)
}

/// The lines from the first to the last that is not the same.
fn differ(a: &str, b: &str) -> String {
    let (a, b): (Vec<_>, Vec<_>) = (a.lines().collect(), b.lines().collect());
    let start = a.iter().zip(&b).take_while(|(a, b)| a == b).count();
    let end = a[start..].iter().rev().zip(b[start..].iter().rev()).take_while(|(a, b)| a == b).count();
    let part = |mark: &str, lines: &[&str]| {
        let lines = &lines[start.saturating_sub(3)..(lines.len() - end + 2).min(lines.len())];
        lines.iter().take(30).map(|line| format!("{mark} {line}\n")).collect::<String>()
    };
    part("-", &a) + &part("+", &b)
}
