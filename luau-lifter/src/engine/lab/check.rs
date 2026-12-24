//! `check`: every function planned and its plan proved. With `+calls`: with
//! calls put back; `+plain`: in the plain style. Counts functions, not files. `refused`: the functions whose
//! plan was refused, with their operations and the plan; `plans`: all of them.
//! Both go into the one file `SHOWN` names. `mutants`: wrong plans and what the
//! checks say to them.

pub(super) mod mutants;

use super::Job;
use crate::engine::{
    calls, check,
    decide::{self, *},
    program::Program,
    run,
    ssa::{self, dump::dump, *},
};
use std::{
    collections::BTreeMap,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::Instant,
};

/// By what came out: how often, and one place.
static SEEN: Mutex<BTreeMap<String, (usize, String)>> = Mutex::new(BTreeMap::new());

/// What `refused` and `plans` have to show.
static SHOWN: Mutex<String> = Mutex::new(String::new());
/// Nanoseconds in the checks alone.
static TIME: AtomicU64 = AtomicU64::new(0);

fn note(what: String, at: impl FnOnce() -> String) {
    let mut seen = SEEN.lock().expect("the counts");
    seen.entry(what).or_insert_with(|| (0, at())).0 += 1;
}

pub(super) fn report() -> Option<String> {
    let mut seen: Vec<_> = std::mem::take(&mut *SEEN.lock().expect("the counts")).into_iter().collect();
    seen.sort_by_key(|(_, (count, _))| std::cmp::Reverse(*count));
    let rows = seen.iter().map(|(what, (count, at))| format!("  {count:7}  {what}   {at}\n"));
    if let Ok(path) = std::env::var("SHOWN") {
        std::fs::write(path, &*SHOWN.lock().expect("the text")).expect("the file to show it in");
    }
    let time = TIME.swap(0, Relaxed) as f64 / 1e6;
    (!seen.is_empty()).then(|| format!("  the checks alone: {time:.1} ms\n{}", rows.collect::<String>()))
}

pub(super) fn run(mode: &str, job: &Job) -> Option<Result<String, String>> {
    let (mode, plain) = mode.strip_suffix("+plain").map_or((mode, false), |mode| (mode, true));
    let (mode, calls) = mode.strip_suffix("+calls").map_or((mode, false), |mode| (mode, true));
    if mode == "mutants" {
        return Some(job.chunk(|chunk, key| mutants::run(chunk, key, job.name.unwrap_or("?"), job.bytecode)));
    }
    if !matches!(mode, "check" | "refused" | "plans") {
        return None;
    }
    let style = if plain { Style::Plain } else { Style::Readable };
    Some(job.chunk(|chunk, key| {
        let mut out = String::new();
        let program = Program::new(chunk, key, false);
        let mut values = ssa::Workspace::default();
        let (mut plans, mut checks) = (decide::Workspace::default(), check::Workspace::default());
        let mut recovered =
            if calls { calls::recover(&program, Default::default(), &mut values) } else { Default::default() };
        let mut built = std::mem::take(&mut recovered.built);
        built.resize_with(chunk.functions.len(), || None);
        let restored = run::Calls::new(&program, recovered);
        for id in 0..chunk.functions.len() as u32 {
            let place = |fault: Fault| format!("{} p{id} pc{}", job.name.unwrap_or("?"), fault.pc.0);
            let of = restored.recovered.calls(ProtoId(id));
            let built = match built[id as usize].take() {
                Some(built) => Ok(built.with(&program, ProtoId(id), of)),
                None => ssa::build(&program, ProtoId(id), of, &mut values),
            };
            let ir = match built {
                Ok(ir) => Ir { called: restored.made_in(ProtoId(id)), asked: restored.asked_in(ProtoId(id)), ..*ir },
                Err(fault) => {
                    note(format!("ssa: {}", fault.reason), || place(fault));
                    continue;
                }
            };
            match decide(&program, &ir, style, &mut plans) {
                Ok(plan) => {
                    let start = Instant::now();
                    let checked = check::check(&program, &ir, &plan, &mut checks);
                    TIME.fetch_add(start.elapsed().as_nanos() as u64, Relaxed);
                    match checked {
                        Ok(()) => {
                            note("right".into(), String::new);
                            if mode == "plans" {
                                out += &format!("---- {id}\n{}{}\n", dump(&ir), said(&ir, &plan));
                            }
                        }
                        Err(fault) => {
                            note(format!("check: {}", fault.reason), || place(fault));
                            if mode != "check" {
                                out += &format!(
                                    "---- {}: {}\n{}{}\n",
                                    place(fault),
                                    fault.reason,
                                    dump(&ir),
                                    said(&ir, &plan)
                                );
                            }
                        }
                    }
                    plans.recycle(plan);
                }
                Err(fault) => note(format!("decide: {}", fault.reason), || place(fault)),
            }
            values.recycle(ir);
        }
        SHOWN.lock().expect("the text").push_str(&out);
        Ok(String::new())
    }))
}

/// A plan in few lines: by operation what it says, by value its variable.
fn said(ir: &Ir, plan: &Plan) -> String {
    let id = |id: u32| if id == u32::MAX { "-".into() } else { id.to_string() };
    let ids = |span: Span, of: &[OpId]| of[span.range()].iter().map(|op| op.0).collect::<Vec<_>>();
    let mut out = String::from("acts");
    for (at, act) in plan.acts.iter().enumerate().filter(|(_, act)| **act != Act::Nothing) {
        out += &format!(" {at}:{act:?}{}", if plan.reversed[at] { "!" } else { "" });
    }
    out += "\nvalues";
    for (at, var) in plan.variable.iter().enumerate().filter(|(_, var)| var.known()) {
        out += &format!(" v{at}=x{}", var.0);
    }
    for (at, var) in plan.vars.iter().enumerate() {
        let pc = |op: OpId| ir.ops.get(op.index()).map_or("-".into(), |op| format!("pc{}", op.pc.0));
        let home = match var.home {
            Home::Parameter => "parameter".into(),
            Home::At(op) => format!("at {}", pc(op)),
            Home::Before(op) => format!("before {}", pc(op)),
            Home::Above(op) => format!("above {}", pc(op)),
            Home::Loop(op) => format!("loop {}", pc(op)),
        };
        out += &format!(
            "\nx{at} r{} {home}{}{}",
            var.reg.0,
            if var.shared { " shared" } else { "" },
            if var.invented { " invented" } else { "" }
        );
    }
    for (at, literal) in plan.literals.iter().enumerate() {
        out += &format!(
            "\nliteral {at}: op {} to {} {:?}",
            literal.table.0,
            literal.last.0,
            ids(literal.entries, &plan.entries)
        );
    }
    for (at, multiple) in plan.multiples.iter().enumerate() {
        out += &format!("\nmultiple {at}: call {} {:?}", id(multiple.call.0), ids(multiple.stores, &plan.stores));
    }
    for (at, end) in plan.ends.iter().enumerate().filter(|(_, end)| **end != End::Next) {
        out += &format!("\nb{at}: {end:?}");
    }
    for (at, node) in plan.nodes.iter().enumerate() {
        out += &format!("\nn{at}: {node:?}");
    }
    for part in [
        format!("{:?}", plan.choices),
        format!("{:?}", plan.loops),
        format!("{:?}", plan.tails),
        format!("{:?}", plan.scopes),
    ] {
        if part != "[]" {
            out += &format!("\n{part}");
        }
    }
    let short = |name: &str, text: String| text.replace(&format!("{name}(4294967295)"), "-");
    ["VarId", "NodeId", "OpId", "ValueId", "EdgeId", "BlockId", "ChoiceId"]
        .iter()
        .fold(out, |text, name| short(name, text))
}
