//! One chunk from its functions to its text. Every function goes through the
//! same stages once: values, plan, checks, statements. A plan that is not
//! proven right is made again in the plain style, and a function that has
//! none either is refused: nothing guesses, and no part of the output is
//! ever taken back.

mod left;

use super::{
    CallFrames, build, calls, check, decide, input::{self, Guarded}, library, names, print,
    program::{self, Facts, Program},
    report::{Origins, Seen},
    schedule,
    ssa::{self, Asks, Built, Callee, Definition, Fault, Ir, Named, Pc, ProtoId, SPARE},
    stages::{Stage, timed},
    tree::{FnId, Function, Local, Tree},
};
use crate::deserializer::chunk::Chunk;
use left::{Asked, Left};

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
    /// Values that tests choose are always `if` expressions.
    pub compact: bool,
    /// How many bytes the text may have.
    pub longest: usize,
    /// The functions of public libraries, if those of the script that are one of
    /// them take their names from there.
    pub library: Option<library::Table<'a>>,
    /// See [`super::Request::game`].
    pub game: Option<&'a names::game::Game>,
}

/// So many orders of its blocks are tried for a script that is refused.
const ORDERS: usize = 16;

/// So many blocks one in the other are the most Luau's parser takes.
const DEEPEST: u32 = 1000;

pub(in crate::engine) enum Stop {
    /// A function that has no source form, or none that is proven right.
    Refused(ProtoId, Fault),
    /// A function has tests that it answers itself.
    Asks(Box<Asked>),
    TooLong,
}

/// Storage that goes from chunk to chunk.
#[derive(Default)]
pub(in crate::engine) struct Workspace {
    planner: Planner,
    build: build::Workspace,
    library: library::Workspace,
    names: names::Workspace,
    tree: Tree,
    /// Beside [`Tree::functions`]: the first variable of each and the one behind
    /// its last. What is in none of them belongs to the script.
    owned: Vec<(Local, Local)>,
    print: print::Workspace,
}

#[derive(Default)]
struct Planner {
    values: ssa::Workspace,
    plans: decide::Workspace,
    proofs: check::Workspace,
    /// The last function that answers what it asks.
    settled: Option<input::Settled>,
}

thread_local! {
    /// For the functions of a large script.
    static PLANNER: std::cell::RefCell<Planner> = std::cell::RefCell::default();
    static WORK: std::cell::RefCell<Option<Box<Workspace>>> = std::cell::RefCell::default();
}

/// The storage a thread keeps is as large as its largest script needs, some
/// 200 bytes for a word. That of a larger one than this is given back: few are,
/// and with many threads it would add up.
const KEPT_WORDS: usize = 16 << 10;

/// So many words are planned at once: what is known of them has to stay at hand.
const TOGETHER: usize = 512;

/// `work` with the storage of this thread, on a script of so many words.
pub(in crate::engine) fn with_storage<T>(words: usize, work: impl FnOnce(&mut Workspace) -> T) -> T {
    // Taken, not borrowed: what a panic leaves behind is no good for the next.
    let mut storage = WORK.take().unwrap_or_default();
    let done = work(&mut storage);
    if words <= KEPT_WORDS {
        WORK.set(Some(storage));
    }
    done
}

/// See [`crate::forget_storage`].
pub(crate) fn forget_storage() {
    WORK.set(None);
    PLANNER.set(Planner::default());
}

/// A function as far as it goes without the ones around it. Both are large, so
/// they stay where they are.
type Planned<'a> = Result<(Box<Ir<'a>>, Box<decide::Plan>), Fault>;

impl Planner {
    /// `built`: the function with its calls back, if it is there already.
    fn plan<'a>(&mut self, program: &'a Program<'a>, proto: ProtoId, calls: &'a Calls, built: Option<Built>) -> Planned<'a> {
        let planned = self.recorded(program, proto, calls, built);
        let asks = |fault: &Fault| fault.reason == ssa::ASKS;
        if program.ranges(proto).is_empty() || planned.as_ref().map_or_else(asks, |_| true) {
            return planned;
        }
        // The VM never looks at the records of variables, so they may lie.
        self.values.unrecorded = true;
        let unrecorded = self.recorded(program, proto, calls, None);
        self.values.unrecorded = false;
        unrecorded.or(planned)
    }

    fn recorded<'a>(&mut self, program: &'a Program<'a>, proto: ProtoId, calls: &'a Calls, built: Option<Built>) -> Planned<'a> {
        let restored = calls.recovered.calls(proto);
        let ir = match built {
            Some(built) => Ok(built.with(program, proto, restored)),
            None => timed(Stage::Values, || ssa::build(program, proto, restored, &mut self.values)),
        };
        if let Ok(ir) = &ir
            && ir.asks != Asks::Nothing
            && !program.chunk.settled
            && (ir.asks == Asks::Given || self.settles(program, proto, calls))
        {
            return Err(Pc(0).fault(ssa::ASKS));
        }
        let planned = ir.and_then(|ir| self.planned(program, calls, ir));
        let planned = if restored.is_empty() { planned } else { planned.or_else(|_| self.plain(program, proto, calls)) };
        planned.or_else(|fault| {
            self.values.copies = true;
            let planned = self.plain(program, proto, calls).map_err(|_| fault);
            self.values.copies = false;
            planned
        })
    }

    /// Whether a test has an answer indeed.
    #[cold]
    fn settles(&mut self, program: &Program, proto: ProtoId, calls: &Calls) -> bool {
        let stores = |child: usize, slot: usize| program.slots(ProtoId(child as u32))[slot].written;
        self.settled = input::settles(program.chunk, proto.index(), &kept(program, calls), &stores);
        self.settled.is_some()
    }

    /// A function as Luau left it: with the code it copied.
    fn plain<'a>(&mut self, program: &'a Program<'a>, proto: ProtoId, calls: &'a Calls) -> Planned<'a> {
        let ir = timed(Stage::Values, || ssa::build(program, proto, &[], &mut self.values))?;
        self.planned(program, calls, ir)
    }

    fn planned<'a>(&mut self, program: &'a Program<'a>, calls: &'a Calls, mut ir: Box<Ir<'a>>) -> Planned<'a> {
        calls.around(&mut ir);
        let mut plan = self.checked(program, &ir, decide::Style::Readable);
        for style in [decide::Style::Apart, decide::Style::Tight, decide::Style::Plain] {
            let Err(fault) = plan else { break };
            if style != decide::Style::Apart || fault.reason == decide::CROWDED && program.keeps_registers {
                plan = self.checked(program, &ir, style).map_err(|_| fault);
            }
        }
        match plan {
            Ok(plan) => Ok((ir, plan)),
            Err(fault) => {
                self.values.recycle(*ir);
                Err(fault)
            }
        }
    }

    fn checked(&mut self, program: &Program, ir: &Ir, style: decide::Style) -> Result<Box<decide::Plan>, Fault> {
        let plan = timed(Stage::Decide, || decide::decide(program, ir, style, &mut self.plans))?;
        match timed(Stage::Check, || check::check(program, ir, &plan, &mut self.proofs)) {
            Ok(()) => Ok(plan),
            Err(fault) => {
                self.plans.recycle(plan);
                Err(fault)
            }
        }
    }

    /// Plans some of the next functions, stage by stage: each stage is more code
    /// than the processor has at hand, so it comes once for all of them. Gives how
    /// many. One that is not proven right at once is left to [`Self::plan`].
    fn together<'a>(
        &mut self,
        program: &'a Program<'a>,
        calls: &'a Calls,
        next: &[Function],
        built: &mut [Option<Built>],
        ahead: &mut [Option<Planned<'a>>],
    ) -> usize {
        let mut all = [const { None }; SPARE];
        let (mut count, mut words, mut seen) = (0, 0, 0);
        for function in next {
            let proto = ProtoId(function.proto);
            let there = |one: &Option<(ProtoId, _, _)>| one.as_ref().is_some_and(|one| one.0 == proto);
            if ahead[proto.index()].is_some() || all[..count].iter().any(there) {
                seen += 1;
                continue;
            }
            words += program.function(proto).instructions.len();
            if count == SPARE || count != 0 && words > TOGETHER {
                break;
            }
            seen += 1;
            let restored = calls.recovered.calls(proto);
            let ir = match built[proto.index()].take() {
                Some(built) => Ok(built.with(program, proto, restored)),
                None => timed(Stage::Values, || ssa::build(program, proto, restored, &mut self.values)),
            };
            let Ok(mut ir) = ir else { continue };
            if ir.asks != Asks::Nothing && !program.chunk.settled {
                built[proto.index()] = Some(ir.kept());
                continue;
            }
            calls.around(&mut ir);
            all[count] = Some((proto, ir, None));
            count += 1;
        }
        for (_, ir, plan) in all.iter_mut().flatten() {
            *plan = timed(Stage::Decide, || decide::decide(program, ir, decide::Style::Readable, &mut self.plans)).ok();
        }
        for (proto, ir, plan) in all.into_iter().flatten() {
            let Some(plan) = plan else {
                self.values.recycle(*ir);
                continue;
            };
            if timed(Stage::Check, || check::check(program, &ir, &plan, &mut self.proofs)).is_ok() {
                ahead[proto.index()] = Some(Ok((ir, plan)));
            } else {
                self.recycle((ir, plan));
            }
        }
        seen
    }

    fn recycle(&mut self, (ir, plan): (Box<Ir<'_>>, Box<decide::Plan>)) {
        self.values.recycle(*ir);
        self.plans.recycle(plan);
    }
}

/// The calls that are put back.
pub(in crate::engine) struct Calls {
    pub recovered: calls::Recovered,
    /// The functions they name, by the one that makes them and the word.
    named: Vec<Named>,
    /// By the function that makes them: see [`Ir::asked`].
    homes: Vec<ProtoId>,
    asked: Vec<(ProtoId, Pc)>,
    /// Of the functions they name: the upvalues their copies held.
    held: Vec<(ProtoId, u8)>,
    /// See [`Ir::copied`].
    copied: Vec<ProtoId>,
}

impl Calls {
    pub fn new(program: &Program, recovered: calls::Recovered) -> Self {
        let mut named = Vec::new();
        let mut asked = Vec::new();
        let mut held = Vec::new();
        let mut helpers = Vec::new();
        for id in (0..program.protos.len() as u32).map(ProtoId) {
            for call in recovered.calls(id) {
                held.extend(call.held.iter().map(|&slot| (call.helper, slot)));
                helpers.extend(program.replaceable.then_some(call.helper));
                match call.callee {
                    Callee::Made(pc) => named.push(Named { home: id, pc, here: true }),
                    Callee::Outer { home, pc } => {
                        named.push(Named { home, pc, here: false });
                        let inner = inside(program, id, home);
                        asked.push((home, (inner, pc)));
                        copied(program, &recovered, inner, home, call.helper, &mut named);
                    }
                }
            }
        }
        // One that is named inside as well comes first.
        named.sort_unstable();
        named.dedup_by_key(|named| (named.home, named.pc));
        held.sort_unstable();
        asked.sort_unstable();
        asked.dedup();
        let (homes, asked) = asked.into_iter().unzip();
        helpers.sort_unstable();
        Self { recovered, named, homes, asked, held, copied: helpers }
    }

    /// What a function is to know of them beside its own.
    fn around<'a>(&'a self, ir: &mut Ir<'a>) {
        ir.called = self.made_in(ir.proto());
        ir.asked = self.asked_in(ir.proto());
        ir.copied = self.copied.binary_search(&ir.proto()).is_ok();
        ir.held = self.held_by(ir.proto());
    }

    pub fn asked_in(&self, home: ProtoId) -> &[(ProtoId, Pc)] {
        let start = self.homes.partition_point(|&other| other < home);
        let end = self.homes.partition_point(|&other| other <= home);
        &self.asked[start..end]
    }

    fn held_by(&self, helper: ProtoId) -> &[(ProtoId, u8)] {
        let start = self.held.partition_point(|held| held.0 < helper);
        let end = self.held.partition_point(|held| held.0 <= helper);
        &self.held[start..end]
    }

    pub fn made_in(&self, home: ProtoId) -> &[Named] {
        let start = self.named.partition_point(|named| named.home < home);
        let end = self.named.partition_point(|named| named.home <= home);
        &self.named[start..end]
    }
}

/// The function that `home` itself makes with `caller` inside.
fn inside(program: &Program, caller: ProtoId, home: ProtoId) -> ProtoId {
    let mut inner = caller;
    while let Some(made) = program.creations(inner).find(|made| made.home <= home) {
        if made.home == home {
            break;
        }
        inner = made.home;
    }
    inner
}

/// Luau may have copied the code of `home` along, with the function `inner` in
/// it. There it calls the `helper` that this copy makes.
fn copied(
    program: &Program,
    recovered: &calls::Recovered,
    inner: ProtoId,
    home: ProtoId,
    helper: ProtoId,
    named: &mut Vec<Named>,
) {
    for other in program.creations(inner).filter(|made| made.home != home) {
        named.extend(program.creations(helper).filter(|made| {
            made.home == other.home
                && !recovered.calls(made.home).iter().any(|call| call.start <= made.pc && made.pc < call.end)
        }).map(|made| Named { home: made.home, pc: made.pc, here: false }));
    }
}

/// `write` a chunk. If it refuses a function, once more with the blocks of the
/// functions in the order of the compiler that somebody had moved.
pub(in crate::engine) fn in_order<T>(
    chunk: &mut Chunk,
    facts: Facts,
    mut write: impl FnMut(&Chunk, Facts, Left) -> Result<T, Stop>,
) -> Result<T, Stop> {
    let guarded = facts.guarded.clone();
    // What the VM rewrote is told by word.
    chunk.settled = !guarded.is_empty();
    let asked = match write(chunk, facts, Left::default()) {
        Err(Stop::Asks(asked)) => asked,
        done => return mended(chunk, done, guarded, &mut write),
    };
    // It asks what the code itself answers, so once more without these questions,
    // or with them if that leads nowhere.
    let (mut before, left) = asked.settled(chunk);
    let done = again(chunk, Vec::new(), left, &mut write);
    let done = mended(chunk, done, Vec::new(), &mut write);
    if before.is_empty() || !matches!(done, Err(Stop::Refused(..))) {
        return done;
    }
    input::exchange(chunk, &mut before);
    let done = again(chunk, Vec::new(), Left::default(), &mut write);
    mended(chunk, done, Vec::new(), &mut write)
}

/// What `write` has `done` with a chunk, or if that was nothing, does with its
/// blocks in order.
fn mended<T>(
    chunk: &mut Chunk,
    done: Result<T, Stop>,
    guarded: Vec<Guarded>,
    write: &mut impl FnMut(&Chunk, Facts, Left) -> Result<T, Stop>,
) -> Result<T, Stop> {
    let Err(Stop::Refused(first, _)) = done else { return done };
    let settled = chunk.settled;
    let mut refused = first;
    let mut behind = vec![input::Behind::Most; chunk.functions.len()];
    for _ in 0..ORDERS {
        let mut guarded = guarded.clone();
        let mut before = input::mend(chunk, &mut guarded, |id| behind[id]);
        // As it was the first one is refused.
        if refused != first || before.iter().any(|function| function.id == first.index()) {
            let mended = match again(chunk, guarded, Left::default(), write) {
                Err(Stop::Asks(asked)) => {
                    let (mut before, left) = asked.settled(chunk);
                    let done = again(chunk, Vec::new(), left, write);
                    if done.is_err() {
                        input::exchange(chunk, &mut before);
                        again(chunk, Vec::new(), Left::default(), write)
                    } else {
                        done
                    }
                }
                mended => mended,
            };
            refused = match mended {
                Err(Stop::Refused(id, _)) => id,
                _ => return mended,
            };
        }
        input::exchange(chunk, &mut before);
        chunk.settled = settled;
        match behind[refused.index()].next() {
            Some(next) => behind[refused.index()] = next,
            None => break,
        }
    }
    done
}

fn again<T>(
    chunk: &Chunk,
    guarded: Vec<Guarded>,
    left: Left,
    write: &mut impl FnMut(&Chunk, Facts, Left) -> Result<T, Stop>,
) -> Result<T, Stop> {
    let facts = program::facts(chunk).map_err(|_| Stop::Refused(ProtoId(chunk.main as u32), Pc(0).fault("code that was put in order")))?;
    write(chunk, Facts { guarded, ..facts }, left)
}

/// The source of a chunk, and [`names::Names::helped`].
pub(in crate::engine) fn source(
    chunk: &Chunk,
    facts: Facts,
    left: Left,
    settings: &Settings,
    work: &mut Workspace,
) -> Result<(String, bool), Stop> {
    let program = timed(Stage::Facts, || Program::with(chunk, facts, settings.key, settings.replaceable));
    let (tree, names) = named(&program, left, settings, work, None)?;
    let text = timed(Stage::Print, || {
        let spelling = spelling(&program, settings, &tree, &names);
        print::print(&tree, &names, &chunk.string_table, chunk.bytes, &spelling, settings.longest, &mut work.print).ok_or(Stop::TooLong)
    });
    work.tree = tree.emptied();
    Ok((text?, names.helped))
}

/// The same source, and all that [`super::report`] tells of it. `brief`:
/// with short comments.
pub(in crate::engine) fn seen(
    chunk: &Chunk,
    facts: Facts,
    left: Left,
    settings: &Settings,
    brief: bool,
    work: &mut Workspace,
) -> Result<Seen, Stop> {
    let program = Program::with(chunk, facts, settings.key, settings.replaceable);
    let mut origins = Origins::default();
    let (tree, names) = named(&program, left, settings, work, Some(&mut origins))?;
    let spelling = spelling(&program, settings, &tree, &names);
    let printed = print::print_seen(&tree, &names, &chunk.string_table, &spelling, settings.longest, brief);
    let (text, events) = printed.ok_or(Stop::TooLong)?;
    Ok(Seen { tree, names, text, events, origins, by_lines: program.lines_tell() })
}

/// The finished program, and what everything in it is called.
pub(in crate::engine) fn named(
    program: &Program,
    left: Left,
    settings: &Settings,
    work: &mut Workspace,
    origins: Option<&mut Origins>,
) -> Result<(Tree, names::Names), Stop> {
    let reasons = origins.is_some();
    let mut tree = tree(program, left, settings, work, origins)?;
    if let Some(table) = settings.library {
        timed(Stage::Library, || {
            library::recognize(&mut tree, &program.chunk.string_table, &work.owned, table, &mut work.library);
        });
    }
    let vector3 = !tree.vectors.is_empty() && program.is_game() && program.is_library(b"Vector3");
    let input = names::Input { chunk: program.chunk, script: settings.script, unique: settings.unique, vector3, game: program.is_game(), others: settings.game, reasons };
    let names = timed(Stage::Names, || names::assign(&mut tree, &input, &mut work.names));
    let names = names.map_err(|why| Stop::Refused(program.main(), Pc(0).fault(why)))?;
    static CHECKED: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var_os("MEDAL_CHECK_NAMES").is_some());
    if *CHECKED {
        names::misread(&tree, &names, &program.chunk.string_table).iter().for_each(|found| eprintln!("NAMES {found}"));
        eprintln!("names checked: {}", names.of.len());
    }
    Ok((tree, names))
}

fn tree(
    program: &Program,
    mut left: Left,
    settings: &Settings,
    work: &mut Workspace,
    mut origins: Option<&mut Origins>,
) -> Result<Tree, Stop> {
    let Workspace { planner, build, tree, owned, .. } = work;
    let built = left.built(program);
    let mut recovered = if settings.calls {
        timed(Stage::Calls, || calls::again(program, settings.frames, &mut planner.values, built))
    } else {
        calls::Recovered::from(built)
    };
    let mut built = std::mem::take(&mut recovered.built);
    built.resize_with(program.protos.len(), || None);
    let mut tree = std::mem::take(tree);
    if recovered.texts.is_empty() {
        // Those get their names last.
        (0..program.chunk.private_count()).for_each(|_| tree.texts.push(""));
    }
    recovered.texts.iter().for_each(|text| tree.texts.push(text));
    let calls = Calls::new(program, recovered);
    let functions = &program.chunk.functions;
    let words = functions.iter().map(|function| function.instructions.len()).sum();
    // Functions know nothing of each other up to here, so those of a large
    // script are planned side by side.
    let mut ahead = left.planned(program, &calls, &mut built);
    ahead.resize_with(functions.len(), || None);
    if schedule::workers(functions.len(), words) > 1 {
        let weight = |&(id, _): &(usize, _)| functions[id].instructions.len();
        let todo = built.iter_mut().map(Option::take).enumerate().filter(|&(id, _)| ahead[id].is_none()).collect();
        let planned = schedule::functions(todo, words, weight, |(_, (id, built))| {
            (id, PLANNER.with_borrow_mut(|planner| planner.plan(program, ProtoId(id as u32), &calls, built)))
        });
        planned.into_iter().for_each(|(id, planned)| ahead[id] = Some(planned));
    }
    build.begin(program, settings.no_nan, &mut tree);
    owned.clear();
    let (mut at, mut tried) = (0, 0);
    while at < tree.functions.len() || build.lost(program, &mut tree) {
        let proto = ProtoId(tree.functions[at].proto);
        let refused = |fault: Fault| Stop::Refused(proto, fault);
        if at >= tried {
            tried = at + planner.together(program, &calls, &tree.functions[at..], &mut built, &mut ahead);
        }
        // One made at two places is written at both.
        let planned = ahead[proto.index()].take();
        let planned = planned.unwrap_or_else(|| planner.plan(program, proto, &calls, built[proto.index()].take()));
        if let Err(Fault { reason: ssa::ASKS, .. }) = planned {
            return Err(Stop::Asks(Asked::new(program, &calls, ahead, built, planner.settled.take())));
        }
        let mut planned = planned.map_err(refused)?;
        let first = Local(tree.locals.len() as u32);
        let mut write = |(ir, plan): &(Box<Ir>, Box<decide::Plan>), tree: &mut Tree| {
            timed(Stage::Build, || build::function(program, ir, plan, FnId(at as u32), tree, build))
        };
        if let Err(fault) = write(&planned, &mut tree) {
            if planned.0.restored.is_empty() {
                return Err(refused(fault));
            }
            planner.recycle(planned);
            planned = planner.plain(program, proto, &calls).map_err(refused)?;
            write(&planned, &mut tree).map_err(refused)?;
        }
        owned.push((first, Local(tree.locals.len() as u32)));
        if let Some(origins) = origins.as_deref_mut() {
            trace(&planned.0, &planned.1, first, origins);
            origins.copies.extend(planned.0.restored.iter().map(|call| (FnId(at as u32), call.start..call.end)));
        }
        planner.recycle(planned);
        at += 1;
    }
    build.finish(program, &mut tree);
    if let Some(origins) = origins {
        origins.functions.clone_from(owned);
    }
    // Names and text are found by recursion.
    if tree.stmts.len() > DEEPEST as usize && tree.depth() > DEEPEST {
        return Err(Stop::Refused(program.main(), Pc(0).fault("statements nested deeper than Luau reads")));
    }
    Ok(tree)
}

/// The copies that are calls again, and the functions they are of.
fn kept(program: &Program, calls: &Calls) -> Vec<input::Kept> {
    let of = |id: ProtoId| {
        calls.recovered.calls(id).iter().flat_map(move |call| {
            let (copy, helper) = (id.index(), call.helper.index());
            [input::Kept { id: copy, start: call.start.0, end: call.end.0 }, input::Kept { id: helper, start: 0, end: u32::MAX }]
        })
    };
    (0..program.protos.len() as u32).map(ProtoId).flat_map(of).collect()
}

/// Notes where the variables of a function come from. In the tree they stand as
/// in the plan, from `first` on.
fn trace(ir: &Ir, plan: &decide::Plan, first: Local, origins: &mut Origins) {
    let local = |var: decide::VarId| Local(first.0 + var.0);
    // A choice stores what each of its arms leaves in the register.
    let mut open = Vec::new();
    let mut reached = vec![decide::VarId::NONE; ir.values.len()];
    for (value, &var) in plan.variable.iter().enumerate().filter(|(_, var)| var.known()) {
        open.push(value);
        while let Some(value) = open.pop() {
            if std::mem::replace(&mut reached[value], var) == var {
                continue;
            }
            match ir.values[value].definition {
                Definition::Parameter => {}
                Definition::Result(op) => origins.stores.push((local(var), ir.op(op).pc)),
                Definition::Join { block, inputs } => {
                    let inputs = &ir.inputs[inputs as usize..][..ir.block(block).into.range().len()];
                    open.extend(inputs.iter().map(|input| input.index()).filter(|&input| !plan.variable[input].known()));
                }
            }
        }
    }
    for (at, var) in plan.vars.iter().enumerate() {
        if let Some(&range) = ir.ranges.get(var.range.index()) {
            origins.ranges.push((local(decide::VarId(at as u32)), range));
        }
    }
}

/// How the constants of a chunk are written.
fn spelling(program: &Program, settings: &Settings, tree: &Tree, names: &names::Names) -> print::Spelling {
    let vectors = !tree.vectors.is_empty();
    // No variable has that name.
    let math = (vectors || !tree.fractions.is_empty())
        && program.is_library(b"math")
        && !names.of.iter().any(|&name| tree.text(&program.chunk.string_table, name) == b"math");
    let vector = if names.vector3 { print::Constructor::Vector3 } else { print::Constructor::Create };
    let mut spelling = print::Spelling::new(math, vector, true, &tree.fractions);
    spelling.compact = settings.compact;
    spelling
}
