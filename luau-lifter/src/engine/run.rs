//! One chunk from its functions to its text. Every function goes through the
//! same stages once: values, plan, checks, statements. A plan that is not
//! proven right is made again in the plain style, and a function that has
//! none either is refused: nothing guesses, and no part of the output is
//! ever taken back.

use super::{
    CallFrames, build, calls, check, decide, names, print,
    program::Program,
    schedule,
    ssa::{self, Callee, Fault, Ir, Pc, ProtoId},
    tree::{FnId, Tree},
};
use crate::deserializer::{chunk::Chunk, constant::Constant};

pub(in crate::engine) struct Settings<'a> {
    pub key: u8,
    pub script: Option<&'a str>,
    /// Calls that Luau copied a function to are put back.
    pub calls: bool,
    pub frames: CallFrames,
    /// Any library function may be another one.
    pub replaceable: bool,
    /// Numbers are taken to be no NaN.
    pub no_nan: bool,
    /// No name comes twice in the file.
    pub unique: bool,
    /// How many bytes the text may have.
    pub longest: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine) enum Stop {
    /// A function that has no source form, or none that is proven right.
    Refused(ProtoId, Fault),
    TooLong,
}

/// Storage that goes from chunk to chunk.
#[derive(Default)]
pub(in crate::engine) struct Workspace {
    planner: Planner,
    build: build::Workspace,
}

#[derive(Default)]
struct Planner {
    values: ssa::Workspace,
    plans: decide::Workspace,
    proofs: check::Workspace,
}

thread_local! {
    /// For the functions of a large script.
    static PLANNER: std::cell::RefCell<Planner> = std::cell::RefCell::default();
}

/// A function as far as it goes without the ones around it.
type Planned<'a> = Result<(Ir<'a>, decide::Plan), Fault>;

impl Planner {
    /// `raw`: the function without any call put back, if it is there already.
    fn plan<'a>(&mut self, program: &'a Program<'a>, proto: ProtoId, calls: &'a Calls, raw: Option<Ir<'a>>) -> Planned<'a> {
        let restored = calls.recovered.calls(proto);
        let ir = match raw {
            Some(ir) if restored.is_empty() => Ok(ir),
            _ => ssa::build(program, proto, restored, &mut self.values),
        };
        let planned = ir.and_then(|ir| self.planned(program, calls, ir));
        if restored.is_empty() { planned } else { planned.or_else(|_| self.plain(program, proto, calls)) }
    }

    /// A function as Luau left it: with the code it copied.
    fn plain<'a>(&mut self, program: &'a Program<'a>, proto: ProtoId, calls: &'a Calls) -> Planned<'a> {
        let ir = ssa::build(program, proto, &[], &mut self.values)?;
        self.planned(program, calls, ir)
    }

    fn planned<'a>(&mut self, program: &'a Program<'a>, calls: &'a Calls, mut ir: Ir<'a>) -> Planned<'a> {
        ir.called = calls.made_in(ir.proto());
        let readable = self.checked(program, &ir, decide::Style::Readable);
        match readable.or_else(|fault| self.checked(program, &ir, decide::Style::Plain).map_err(|_| fault)) {
            Ok(plan) => Ok((ir, plan)),
            Err(fault) => {
                self.values.recycle(ir);
                Err(fault)
            }
        }
    }

    fn checked(&mut self, program: &Program, ir: &Ir, style: decide::Style) -> Result<decide::Plan, Fault> {
        let plan = decide::decide(program, ir, style, &mut self.plans)?;
        match check::check(program, ir, &plan, &mut self.proofs) {
            Ok(()) => Ok(plan),
            Err(fault) => {
                self.plans.recycle(plan);
                Err(fault)
            }
        }
    }

    fn recycle(&mut self, (ir, plan): (Ir<'_>, decide::Plan)) {
        self.values.recycle(ir);
        self.plans.recycle(plan);
    }
}

/// The calls that are put back.
pub(in crate::engine) struct Calls<'a> {
    pub recovered: calls::Recovered<'a>,
    /// The functions they name, by the one that makes them and the word.
    named: Vec<(ProtoId, Pc)>,
}

impl<'a> Calls<'a> {
    pub fn new(program: &Program, recovered: calls::Recovered<'a>) -> Self {
        let mut named = Vec::new();
        for id in (0..program.protos.len() as u32).map(ProtoId) {
            for call in recovered.calls(id) {
                match call.callee {
                    Callee::Made(pc) => named.push((id, pc)),
                    Callee::Outer { home, pc } => {
                        named.push((home, pc));
                        copied(program, &recovered, id, home, call.helper, &mut named);
                    }
                    Callee::Own => named.extend(program.creation(id).map(|made| (made.home, made.pc))),
                }
            }
        }
        named.sort_unstable();
        named.dedup();
        Self { recovered, named }
    }

    pub fn made_in(&self, home: ProtoId) -> &[(ProtoId, Pc)] {
        let start = self.named.partition_point(|made| made.0 < home);
        let end = self.named.partition_point(|made| made.0 <= home);
        &self.named[start..end]
    }
}

/// Luau may have copied the code of `home` along, with the function `caller` in
/// it. There it calls the `helper` that this copy makes.
fn copied(
    program: &Program,
    recovered: &calls::Recovered,
    caller: ProtoId,
    home: ProtoId,
    helper: ProtoId,
    named: &mut Vec<(ProtoId, Pc)>,
) {
    let mut inner = caller;
    while let Some(made) = program.creations(inner).find(|made| made.home <= home) {
        if made.home == home {
            break;
        }
        inner = made.home;
    }
    for other in program.creations(inner).filter(|made| made.home != home) {
        named.extend(program.creations(helper).filter(|made| {
            made.home == other.home
                && !recovered.calls(made.home).iter().any(|call| call.start <= made.pc && made.pc < call.end)
        }).map(|made| (made.home, made.pc)));
    }
}

/// The source of a chunk.
pub(in crate::engine) fn source(chunk: &Chunk, settings: &Settings, work: &mut Workspace) -> Result<String, Stop> {
    let program = Program::new(chunk, settings.key, settings.replaceable);
    let (tree, names) = named(&program, settings, work)?;
    let strings = &chunk.string_table[..];
    let math = !names.of.iter().any(|&name| tree.text(strings, name) == b"math");
    print::print(&tree, &names, strings, &spelling(&program, math), settings.longest).ok_or(Stop::TooLong)
}

/// The finished program, and what everything in it is called.
pub(in crate::engine) fn named(program: &Program, settings: &Settings, work: &mut Workspace) -> Result<(Tree, names::Names), Stop> {
    let mut tree = tree(program, settings, work)?;
    let input = names::Input { chunk: program.chunk, script: settings.script, unique: settings.unique };
    let names = names::assign(&mut tree, &input);
    Ok((tree, names))
}

fn tree(program: &Program, settings: &Settings, work: &mut Workspace) -> Result<Tree, Stop> {
    let Workspace { planner, build } = work;
    let mut recovered = if settings.calls { calls::recover(program, settings.frames, &mut planner.values) } else { Default::default() };
    let mut raw: Vec<_> = (0..program.protos.len() as u32).map(|id| recovered.raw(ProtoId(id))).collect();
    let mut tree = Tree { texts: std::mem::take(&mut recovered.texts), ..Tree::default() };
    let calls = Calls::new(program, recovered);
    let functions = &program.chunk.functions;
    let words = functions.iter().map(|function| function.instructions.len()).sum();
    // Functions know nothing of each other up to here, so those of a large
    // script are planned side by side.
    let mut ahead = Vec::new();
    if schedule::workers(functions.len(), words) > 1 {
        let weight = |&(id, _): &(usize, _)| functions[id].instructions.len();
        ahead = schedule::functions(raw.drain(..).enumerate().collect(), words, weight, |(_, (id, raw))| {
            PLANNER.with_borrow_mut(|planner| Some(planner.plan(program, ProtoId(id as u32), &calls, raw)))
        });
    }
    build.begin(program, settings.no_nan, &mut tree);
    let mut at = 0;
    while at < tree.functions.len() {
        let proto = ProtoId(tree.functions[at].proto);
        let refused = |fault| Stop::Refused(proto, fault);
        // One made at two places is written at both.
        let planned = ahead.get_mut(proto.index()).and_then(Option::take);
        let planned = planned.unwrap_or_else(|| planner.plan(program, proto, &calls, raw.get_mut(proto.index()).and_then(Option::take)));
        let (mut ir, mut plan) = planned.map_err(refused)?;
        if let Err(fault) = build::function(program, &ir, &plan, FnId(at as u32), &mut tree, build) {
            if ir.restored.is_empty() {
                return Err(refused(fault));
            }
            planner.recycle((ir, plan));
            (ir, plan) = planner.plain(program, proto, &calls).map_err(refused)?;
            build::function(program, &ir, &plan, FnId(at as u32), &mut tree, build).map_err(refused)?;
        }
        planner.recycle((ir, plan));
        at += 1;
    }
    build.finish(&mut tree);
    Ok(tree)
}

/// How the constants of a chunk are written. `math`: no variable has that name.
fn spelling(program: &Program, math: bool) -> print::Spelling {
    let numbers = program.chunk.functions.iter().flat_map(|function| &function.constants).filter_map(|constant| match *constant {
        // A whole number is written as it is.
        Constant::Number(number) if number.fract() != 0.0 => Some(number),
        _ => None,
    });
    let game = program.key == 203 && program.is_library(b"Vector3");
    let vector = if game { print::Constructor::Vector3 } else { print::Constructor::Create };
    print::Spelling::new(math && program.is_library(b"math"), vector, true, numbers)
}
