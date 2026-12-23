//! Argument snapshots for call reconstruction. Local spelling and type hints
//! cannot prove that a cell stays unchanged during a reconstructed helper body.
mod capture_set;
use capture_set::CaptureSet;
use rustc_hash::{FxHashMap, FxHashSet};
use crate::{Block, LValue, Literal, RValue, Statement, Traverse, Upvalue};

/// Facts for one stable local ID in this census only. A loop variable
/// can be rebound by the loop yet be constant throughout each iteration.
/// A statement assignment and a write through an upvalue are stronger.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct CellFacts {
    captured: bool,
    by_reference: bool,
    rebound: bool,
    assigned: bool,
    closure_written: bool,
}

/// Observations of one function handle within one tree revision. Multiple
/// occurrences share the body, but may receive different incoming cells.
#[derive(Debug, Default, PartialEq, Eq)]
struct FunctionInputs {
    locals: CaptureSet,
    occurrences: u32,
    ambiguous: bool,
}

impl FunctionInputs {
    /// A fresh body must be visited after its first inputs are published,
    /// so even a recursive encounter sees them before locking the body.
    fn observe(&mut self, incoming: CaptureSet) -> bool {
        self.occurrences += 1;
        if self.occurrences == 1 {
            self.locals = incoming;
            true
        } else {
            if self.locals != incoming {
                self.ambiguous = true;
                for &id in incoming.iter() { self.locals.insert(id); }
            }
            false
        }
    }
}

/// The creation site matters only for snapshots read by value. It can
/// serve as timing evidence only when there was one occurrence.
struct CapturedCopies {
    locals: CaptureSet,
    owner: Option<usize>,
    order: u32,
    loop_depth: usize,
}

#[derive(Default)]
pub(crate) struct CaptureSafety {
    cells: FxHashMap<u64, CellFacts>,
    /// Globals the module assigns somewhere.
    written_globals: FxHashSet<Vec<u8>>,
    /// The module names `getfenv` or `setfenv` (`_G.setfenv` too).
    dynamic_environment: bool,
    /// A text reads `getfenv` or `setfenv`, whatever it is for.
    environment_text: bool,
    /// How the module reaches `debug.info`, which reads call frames.
    frames: FrameReads,
    /// The locals each function reads as upvalues, by its identity.
    upvalues: FxHashMap<usize, FunctionInputs>,
    /// Only closures copying a local need a creation site.
    copied_upvalues: FxHashMap<usize, CapturedCopies>,
    /// The walk's steps that tell when each local is written and copied, and
    /// what they come to ([`Self::copy_timing`]).
    events: Vec<Event>,
    copy_timing: std::cell::OnceCell<FxHashMap<u64, CopyTiming>>,
    /// The order of the statement being walked, counting from the module's first.
    order: u32,
    statement_order: u32,
    /// The loops around it in its function.
    loops: usize,
    /// Who may run a function that assigns a cell (see [`Self::private_writers`]).
    calls: CallGraph,
    /// Shape-only traversal has no input facts to use as its visited set.
    shape_visited: FxHashSet<usize>,
    nodes: usize,
    literal_bytes: usize,
    /// The caller guarantees that numbers will not be respelled through libraries.
    literal_numbers: bool,
    /// The constants out of the tree while copies are matched.
    kept_constants: std::rc::Rc<crate::deinline::kept_constants::Kept>,
    exhausted: bool,
}

/// Reads of the `debug` library, against those that only call `debug.info`
/// or fetch another member by name: any other use lets `debug.info` run
/// under another name.
#[derive(Default)]
struct FrameReads {
    library: u32,
    members: u32,
    info: u32,
    info_calls: u32,
    computed: bool,
    /// Some `debug.info` call reads which frames run ([`reads_frame_identity`]).
    read: bool,
    /// Some `debug.info` call may hand out a function (`f`), which can then
    /// run without its name.
    functions: bool,
    /// The calls of [`frame_scan`] loops.
    scans: FxHashSet<usize>,
    /// The functions making such a call that one more frame below them may
    /// change ([`reads_beyond_caller`]), by identity.
    callers: FxHashSet<usize>,
    /// The locals naming every function that reads call frames, itself or
    /// through another such call; `None` when one also runs otherwise.
    observers: Option<FxHashSet<u64>>,
}

/// How the module's functions reach each other, by function identity: what
/// tells whether code other than a named call may run a function.
#[derive(Default)]
struct CallGraph {
    /// The local of each read, and each call by a local's name (`f(...)`).
    reads: Vec<u64>,
    called: Vec<Called>,
    counted: std::cell::OnceCell<Counted>,
    /// The one local that declares a function, when the bindings agree.
    bound: FxHashMap<usize, (u32, Option<u64>)>,
    /// The functions assigning each cell.
    writers: FxHashMap<u64, FxHashSet<usize>>,
    private_writers: std::cell::RefCell<FxHashMap<u64, Option<std::rc::Rc<FxHashSet<u64>>>>>,
}

/// A call by a local's name, made in `owner`.
struct Called {
    callee: u64,
    owner: Option<usize>,
    /// The argument positions (below 64) where it passes a literal; none for
    /// a call the de-inliners rebuilt.
    literals: u64,
}

/// What [`CallGraph`] lists, by local: few censuses are asked.
#[derive(Default)]
struct Counted {
    /// Reads of each local, and those calling it by name.
    reads: FxHashMap<u64, u32>,
    callee_reads: FxHashMap<u64, u32>,
    literal_arguments: FxHashMap<u64, u64>,
    /// The functions calling each local.
    callers: FxHashMap<u64, FxHashSet<usize>>,
    /// The function declaring each local (`None`: the chunk). A call it
    /// makes runs on its own activation's cells, never on another's.
    declared_in: FxHashMap<u64, Option<usize>>,
}

/// A step of the walk, for [`CaptureSafety::copy_timing`].
enum Event {
    Declared { local: u64, owner: Option<usize>, parameter: bool },
    Written { local: u64, owner: Option<usize>, order: u32 },
    Captured { local: u64, owner: Option<usize>, order: u32 },
    LoopStart(u32),
    LoopEnd(u32),
    FunctionStart,
    FunctionEnd,
}

/// How much a census traversal records: [`SHAPE`] only its size, depth and
/// literal bounds; [`CAPTURES`] also captured locals and upvalues. [`TIMING`]
/// records assignments and bound closures without reading literal contents
/// or building the event log. [`FULL`] answers all helper queries.
const SHAPE: u8 = 0;
const CAPTURES: u8 = 1;
const TIMING: u8 = 2;
const FULL: u8 = 3;

/// A local's writes against the closures capturing it, within its declaring
/// function: every copy holds its final value when no write follows a
/// capture. A loop runs again, so in a loop the local outlives, writes count
/// at its end and captures at its start.
struct CopyTiming {
    owner: Option<usize>,
    loop_depth: usize,
    last_write: Option<u32>,
    /// Every write, as the orders it may run between.
    writes: Vec<(u32, u32)>,
    first_capture: u32,
    /// Written by another function, or a loop variable: no order holds.
    unordered: bool,
}

impl CopyTiming {
    fn unordered() -> Self {
        Self { owner: None, loop_depth: 0, last_write: None, writes: Vec::new(), first_capture: u32::MAX, unordered: true }
    }
}

impl CaptureSafety {
    fn cell(&self, id: u64) -> CellFacts {
        self.cells.get(&id).copied().unwrap_or_default()
    }

    pub(crate) fn new(body: &Block) -> Self {
        let mut result = Self::default();
        result.block::<FULL, 200_000>(&body.0, 0, &CaptureSet::default(), None);
        result.frames.observers = result.frame_observers();
        result
    }

    /// The captures alone: which locals closures capture, and each function's
    /// upvalues. Only [`Self::uncaptured`], [`Self::register_of`] and [`Self::upvalue_of`] are
    /// answered; the traversal and its budget are the full census's, so
    /// [`Self::complete`] agrees with [`Self::new`] on the same body.
    pub(crate) fn captures(body: &Block) -> Self {
        let mut result = Self::default();
        result.block::<CAPTURES, 200_000>(&body.0, 0, &CaptureSet::default(), None);
        result
    }

    /// Capture identities and writes with the same bounds as read timing.
    pub(crate) fn writes_for_read_timing(body: &Block) -> Self {
        let mut result = Self::default();
        result.block::<TIMING, 200_000>(&body.0, 0, &CaptureSet::default(), None);
        // The full walk also charges deep expressions and literal bytes.
        // Check the observable subset wherever both budgets allow it.
        #[cfg(debug_assertions)]
        if result.complete() {
            let full = Self::new(body);
            if full.complete() {
                debug_assert_eq!(result.nodes, full.nodes);
                debug_assert_eq!(result.cells, full.cells);
                debug_assert_eq!(result.upvalues, full.upvalues);
                debug_assert_eq!(result.calls.bound, full.calls.bound);
            }
        }
        result
    }

    /// Helper admission only needs the census's size/depth/literal bounds.
    /// Reuse the exact traversal without building capture or call-graph facts,
    /// and stop as soon as the helper's smaller node limit is exceeded.
    pub(crate) fn helper_within_shape_budget(body: &Block) -> bool {
        let mut result = Self::default();
        result.block::<SHAPE, 2048>(&body.0, 0, &CaptureSet::default(), None);
        !result.exhausted
    }

    /// [`FrameReads::observers`]: from each function calling `debug.info`,
    /// to the functions calling it by name, as long as each is only ever
    /// called by its one name (see [`Self::private_writers`]).
    fn frame_observers(&self) -> Option<FxHashSet<u64>> {
        let calls = &self.calls;
        let mut pending: Vec<usize> = self.frames.callers.iter().copied().collect();
        let mut seen = FxHashSet::default();
        let mut names = FxHashSet::default();
        while let Some(function) = pending.pop() {
            if !seen.insert(function) {
                continue;
            }
            let &(declarations, name) = calls.bound.get(&function)?;
            let name = name?;
            let counted = self.counted();
            let called_only = counted.reads.get(&name).copied().unwrap_or(0)
                == counted.callee_reads.get(&name).copied().unwrap_or(0);
            if declarations != self.upvalues.get(&function).map_or(0, |input| input.occurrences)
                || self.cell(name).rebound
                || !called_only
            {
                return None;
            }
            names.insert(name);
            pending.extend(counted.callers.get(&name).into_iter().flatten().copied());
        }
        Some(names)
    }

    /// The locals naming every function that may assign `cell`, directly or
    /// by calling one that does, when each such function is only ever called
    /// by that name: then nothing but a call `f(...)` of one of them changes
    /// `cell` while an expression runs. `None` when one may run otherwise
    /// (passed as a value, stored, returned, rebound), so any call or
    /// metamethod might.
    fn private_writers(&self, cell: u64) -> Option<std::rc::Rc<FxHashSet<u64>>> {
        // `debug.info(1, "f")` hands out the running function itself.
        if self.exhausted || self.frames.functions || self.call_frames_untracked() {
            return None;
        }
        let calls = &self.calls;
        if let Some(known) = calls.private_writers.borrow().get(&cell) {
            return known.clone();
        }
        let counted = self.counted();
        let home = counted.declared_in.get(&cell).copied().flatten();
        let result = (|| {
            let mut functions: FxHashSet<usize> = calls.writers.get(&cell).cloned().unwrap_or_default();
            let mut pending: Vec<usize> = functions.iter().copied().collect();
            let mut names = FxHashSet::default();
            while let Some(function) = pending.pop() {
                let &(declarations, name) = calls.bound.get(&function)?;
                let name = name?;
                let called_only = counted.reads.get(&name).copied().unwrap_or(0)
                    == counted.callee_reads.get(&name).copied().unwrap_or(0);
                if declarations != self.upvalues.get(&function).map_or(0, |input| input.occurrences)
                    || self.cell(name).rebound
                    || !called_only
                {
                    return None;
                }
                if names.insert(name) {
                    for &caller in counted.callers.get(&name).into_iter().flatten() {
                        if Some(caller) != home && functions.insert(caller) {
                            pending.push(caller);
                        }
                    }
                }
            }
            Some(std::rc::Rc::new(names))
        })();
        calls.private_writers.borrow_mut().insert(cell, result.clone());
        result
    }

    /// Whether evaluating a value may change `local`: a local no function
    /// assigns as its upvalue never does; one only named functions assign
    /// does by a call of one of them ([`Self::private_writers`]); any other
    /// by any call or metamethod ([`crate::effects::may_write_capture`]).
    pub(crate) fn may_change(&self, local: &crate::RcLocal) -> impl Fn(&RValue) -> bool + '_ {
        let writers = if self.closure_written(local) {
            self.private_writers(local.stable_id())
        } else {
            Some(Default::default())
        };
        move |value: &RValue| match &writers {
            Some(names) => !names.is_empty() && calls_any(value, names),
            None => crate::effects::may_write_capture(value),
        }
    }

    /// Whether no code assigns `local` after its declaration: every read of
    /// it, by value or through a cell, sees the value it was declared with.
    pub(crate) fn never_reassigned(&self, local: &crate::RcLocal) -> bool {
        !self.exhausted && !self.cell(local.stable_id()).rebound
    }

    /// The helper's by-value captures still agree with reads at a call site:
    /// no write to them follows a closure capturing them ([`CopyTiming`]).
    pub(crate) fn copies_unchanged(&self, function: usize) -> bool {
        !self.exhausted && self.copied_upvalues.get(&function).is_none_or(|capture| capture.locals.iter().all(|local| {
            !self.cell(*local).assigned || self.copy_timing().get(local).is_some_and(|timing| {
                !timing.unordered && timing.last_write.is_none_or(|write| write < timing.first_capture)
            })
        }))
    }

    /// [`Self::copies_unchanged`] at one site, in `site`'s function: the
    /// helper's copies agree with the site's own when no write runs between
    /// the two closures' creation in the function declaring the local. A
    /// site there itself reads the local directly, and one in a closure
    /// capturing it by reference reads it whenever that runs: those keep the
    /// module-wide proof.
    pub(crate) fn copies_agree_at(&self, helper: usize, site: Option<usize>) -> bool {
        if self.copies_unchanged(helper) {
            return true;
        }
        !self.exhausted && self.copied_upvalues.get(&helper).is_none_or(|capture| capture.locals.iter().all(|local| {
            if !self.cell(*local).assigned {
                return true;
            }
            let Some(timing) = self.copy_timing().get(local).filter(|timing| !timing.unordered) else { return false };
            if timing.last_write.is_none_or(|write| write < timing.first_capture) {
                return true;
            }
            let (Some(helper), Some(site)) = (self.creation_in(Some(helper), *local, timing), self.creation_in(site, *local, timing)) else {
                return false;
            };
            let (low, high) = (helper.min(site), helper.max(site));
            !timing.writes.iter().any(|&(start, end)| start < high && end > low)
        }))
    }

    /// The order of the statement creating `function`'s closure, or the one
    /// around it, in `timing`'s function, when it is created there once and
    /// every closure on the way copies `local`.
    fn creation_in(&self, mut function: Option<usize>, local: u64, timing: &CopyTiming) -> Option<u32> {
        while function != timing.owner {
            let identity = function?;
            let creation = self.copied_upvalues.get(&identity)?;
            if self.upvalues.get(&identity)?.occurrences != 1 || !creation.locals.contains(&local) {
                return None;
            }
            if creation.owner == timing.owner {
                return (creation.loop_depth == timing.loop_depth).then_some(creation.order);
            }
            function = creation.owner;
        }
        None
    }

    fn counted(&self) -> &Counted {
        self.calls.counted.get_or_init(|| {
            let mut counted = Counted::default();
            for &local in &self.calls.reads {
                *counted.reads.entry(local).or_default() += 1;
            }
            for call in &self.calls.called {
                *counted.callee_reads.entry(call.callee).or_default() += 1;
                *counted.literal_arguments.entry(call.callee).or_default() |= call.literals;
                if let Some(owner) = call.owner {
                    counted.callers.entry(call.callee).or_default().insert(owner);
                }
            }
            for event in &self.events {
                if let Event::Declared { local, owner, parameter: false } = *event {
                    counted.declared_in.insert(local, owner);
                }
            }
            counted
        })
    }

    /// When each local is written and copied, in statement order (see [`Self::copies_unchanged`]).
    fn copy_timing(&self) -> &FxHashMap<u64, CopyTiming> {
        self.copy_timing.get_or_init(|| {
            let mut timings: FxHashMap<u64, CopyTiming> = FxHashMap::default();
            // The loops around the event in its function: the loop statement's
            // order, and the locals declared outside it that it writes.
            let mut loops: Vec<(u32, Vec<u64>)> = Vec::new();
            let mut around = Vec::new();
            for event in &self.events {
                match *event {
                    Event::Declared { local, owner, .. } => {
                        let loop_depth = loops.len();
                        timings.entry(local)
                            .and_modify(|timing| timing.unordered = true)
                            .or_insert(CopyTiming { owner, loop_depth, last_write: None, writes: Vec::new(), first_capture: u32::MAX, unordered: false });
                    }
                    Event::Written { local, owner, order } => {
                        let timing = timings.entry(local).or_insert_with(CopyTiming::unordered);
                        if timing.owner != owner {
                            timing.unordered = true;
                        } else if let Some((_, written)) = loops.get_mut(timing.loop_depth) {
                            written.push(local);
                        } else {
                            timing.last_write = timing.last_write.max(Some(order));
                            timing.writes.push((order, order));
                        }
                    }
                    Event::Captured { local, owner, order } => {
                        let timing = timings.entry(local).or_insert_with(CopyTiming::unordered);
                        // A capture inside another function runs after its creator's own one.
                        if timing.owner == owner {
                            let order = loops.get(timing.loop_depth).map_or(order, |(start, _)| *start);
                            timing.first_capture = timing.first_capture.min(order);
                        }
                    }
                    Event::LoopStart(order) => loops.push((order, Vec::new())),
                    Event::LoopEnd(order) => {
                        let (start, written) = loops.pop().expect("the loop's start");
                        for local in written {
                            if let Some(timing) = timings.get_mut(&local) {
                                timing.last_write = timing.last_write.max(Some(order));
                                timing.writes.push((start, order));
                            }
                        }
                    }
                    Event::FunctionStart => around.push(std::mem::take(&mut loops)),
                    Event::FunctionEnd => loops = around.pop().expect("the function's start"),
                }
            }
            timings
        })
    }

    /// Walk a loop's body: its writes to locals declared outside it count at its end.
    fn loop_body<const FACTS: u8, const NODE_LIMIT: usize>(&mut self, statements: &[Statement], depth: usize, upvalues: &CaptureSet, owner: Option<usize>) {
        if FACTS >= FULL {
            self.events.push(Event::LoopStart(self.statement_order));
            self.loops += 1;
        }
        self.block::<FACTS, NODE_LIMIT>(statements, depth, upvalues, owner);
        if FACTS >= FULL {
            self.loops -= 1;
            self.events.push(Event::LoopEnd(self.order));
        }
    }

    pub(crate) fn uncaptured(&self, local: &crate::RcLocal) -> bool {
        !self.exhausted && !self.cell(local.stable_id()).captured
    }

    /// A call cannot change the register through a by-value capture. A
    /// reference capture anywhere requires a stronger write-timing proof.
    pub(crate) fn stable_register(&self, local: &crate::RcLocal) -> bool {
        !self.exhausted && !self.cell(local.stable_id()).by_reference
    }

    pub(crate) fn complete(&self) -> bool { !self.exhausted }

    /// Whether a call of `callee` the de-inliners did not rebuild may pass a
    /// literal as argument `index` (an exhausted census may).
    pub(crate) fn literal_argument(&self, callee: &crate::RcLocal, index: usize) -> bool {
        self.exhausted || index >= 64
            || self.counted().literal_arguments.get(&callee.stable_id()).is_some_and(|bits| bits & 1 << index != 0)
    }

    /// The full census saw each function body once. Required before using
    /// ordinary tree walkers that do not track repeated closure identities.
    pub(crate) fn unique_function_bodies(&self) -> bool {
        !self.exhausted && self.upvalues.values().all(|input| input.occurrences == 1)
    }

    /// A census that knows nothing, as one past its budget.
    #[cfg(test)]
    pub(crate) fn exhausted_for_tests() -> Self {
        Self { exhausted: true, ..Self::default() }
    }

    /// `debug.info` (or the whole library, or a function calling it) may run
    /// under another name, so no code can be shown free of it.
    pub(crate) fn call_frames_untracked(&self) -> bool {
        self.unresolved_debug_reference() || self.frames.observers.is_none()
    }

    pub(crate) fn unresolved_debug_reference(&self) -> bool {
        let frames = &self.frames;
        self.exhausted
            || frames.computed
            || frames.library > frames.members
            || frames.info > frames.info_calls
    }

    /// Whether running `statements` reads call frames: a `debug.info` call
    /// in them, or a call of a local function that makes one, itself or
    /// through others. Moved into a helper, that code runs a frame deeper. A
    /// closure's body runs in a frame of its own wherever it is created.
    ///
    /// `error(message, level)` reads no frame that matters: its level only
    /// picks the position prefixed to a string message, and a position is
    /// not part of what a decompile keeps (no output line keeps its number
    /// either). A helper raising with level 2 is rebuilt like any other.
    pub(crate) fn reads_frames(&self, statements: &[Statement]) -> bool {
        statements.iter().any(|statement| {
            crate::deinline::stmt_rvalues(statement).into_iter().any(|value| self.value_reads_frames(value))
                || match statement {
                    Statement::If(node) => {
                        self.reads_frames(&node.then_block.lock().0) || self.reads_frames(&node.else_block.lock().0)
                    }
                    Statement::While(node) => self.reads_frames(&node.block.lock().0),
                    Statement::Repeat(node) => self.reads_frames(&node.block.lock().0),
                    Statement::NumericFor(node) => self.reads_frames(&node.block.lock().0),
                    Statement::GenericFor(node) => self.reads_frames(&node.block.lock().0),
                    _ => false,
                }
        })
    }

    /// [`Self::reads_frames`] of one value.
    pub(crate) fn value_reads_frames(&self, value: &RValue) -> bool {
        calls_debug_info(value)
            || self.frames.observers.as_ref().is_some_and(|names| !names.is_empty() && calls_any(value, names))
    }

    /// Whether some function assigns `local` as its upvalue: then a call
    /// made while its declaring function runs may change it.
    pub(crate) fn closure_written(&self, local: &crate::RcLocal) -> bool {
        self.exhausted || self.cell(local.stable_id()).closure_written
    }

    /// Bound callees whose bodies can observe a cell a sibling or the
    /// callee itself mutates. This is only a reason to keep a snapshot.
    pub(crate) fn mutable_capture_users(&self) -> FxHashSet<u64> {
        self.calls.bound.iter().filter_map(|(identity, &(_, binding))| {
            let name = binding?;
            self.upvalues.get(identity)
                .is_some_and(|input| input.locals.iter().any(|&id| self.cell(id).closure_written))
                .then_some(name)
        }).collect()
    }

    /// A module that reads `getfenv`/`setfenv` can give a function its own
    /// globals, so the same code in a helper and in its caller may mean
    /// different things. Luau neither inlines nor imports in such a module:
    /// where line info shows it inlined, a text of that name which is no key
    /// (`countPlain(src, "getfenv")`) is no read of it.
    pub(crate) fn dynamic_environment(&self) -> bool {
        self.exhausted
            || self.dynamic_environment
            || (self.environment_text && crate::deinline::evidence::current().is_none_or(|copies| copies.shows_none()))
    }

    /// A global path no code the script runs can change and whose read
    /// cannot raise, so it may be read at any point: a builtin global
    /// (`print`, `workspace`) or a member of a fixed library table
    /// (`math.clamp`, `Vector2.new`), never assigned in the module, in a
    /// module with a fixed environment. Luau's own builtin calls assume the
    /// same (README, "Output and validation"). Any other path is a read of a
    /// table someone may write (`Shared.x`, `Foo.new`, `script.Parent`), of a
    /// global another chunk may set, or one that may raise ([`import_cannot_raise`]).
    pub(crate) fn constant_import(&self, value: &RValue) -> bool {
        !self.dynamic_environment()
            && import_root(value).is_some_and(|(name, _)| !self.written_globals.contains(name))
            && import_cannot_raise(value)
    }

    #[cfg(test)]
    pub(crate) fn nodes(&self) -> usize { self.nodes }

    /// Whether `local`, read in `function` (`None`: the chunk), is one of its
    /// registers, which Luau reads where an operation uses it; an upvalue is
    /// fetched (GETUPVAL) before.
    pub(crate) fn register_of(&self, local: &crate::RcLocal, function: Option<usize>) -> bool {
        !self.exhausted
            && function.is_none_or(|function| {
                self.upvalues.get(&function).is_some_and(|input| !input.locals.contains(&local.stable_id()))
            })
    }

    /// A known incoming local with the same capture identities at every closure
    /// occurrence; union membership alone cannot prove an eager GETUPVAL read.
    pub(crate) fn upvalue_of(&self, local: &crate::RcLocal, function: Option<usize>) -> bool {
        !self.exhausted && function.is_some_and(|function| {
            self.upvalues.get(&function).is_some_and(|input|
                !input.ambiguous && input.locals.contains(&local.stable_id()))
        })
    }

    pub(crate) fn with_literal_numbers(mut self, literal_numbers: bool) -> Self {
        self.literal_numbers = literal_numbers;
        self
    }

    pub(crate) fn literal_numbers(&self) -> bool { self.literal_numbers }

    pub(crate) fn with_kept_constants(mut self, kept: std::rc::Rc<crate::deinline::kept_constants::Kept>) -> Self {
        self.kept_constants = kept;
        self
    }

    pub(crate) fn kept_constant(&self, local: &crate::RcLocal) -> Option<&Literal> {
        self.kept_constants.get(local)
    }

    pub(crate) fn stable(&self, value: &RValue) -> bool {
        match value {
            RValue::Literal(crate::Literal::Nil | crate::Literal::Boolean(_) | crate::Literal::String(_)) => true,
            RValue::Literal(crate::Literal::Number(n)) => self.literal_numbers || (n.is_finite()
                && n.abs().to_bits() != std::f64::consts::PI.to_bits()),
            // Bytecode vector constants are values, not constructor lookups.
            RValue::Literal(crate::Literal::Vector(x, y, z)) => [x, y, z].iter().all(|n| n.is_finite()),
            RValue::Literal(crate::Literal::VectorD(x, y, z)) => [x, y, z].iter().all(|n| n.is_finite()),
            // A cell shared by reference changes only through an assignment
            // after its declaration. One a nested closure re-captures from
            // its parent (`LCT_UPVAL`) is a reference to a cell that, written
            // once, never changes: each activation and loop iteration
            // declares a fresh one.
            RValue::Local(local) => {
                let cell = self.cell(local.stable_id());
                !self.exhausted && !(cell.by_reference && cell.rebound)
            }
            _ => false,
        }
    }

    /// Whether reading `value` in `function` (`None`: the chunk) gives the
    /// same value across any call: it is [`stable`], or a register of that
    /// function no closure assigns. A call does not run the activation it
    /// is made from, the only code writing such a local; read as an upvalue
    /// it may change, its declaring activation resumed as a coroutine.
    pub(crate) fn stable_at(&self, value: &RValue, function: Option<usize>) -> bool {
        self.stable(value)
            || matches!(value, RValue::Local(local)
                if !self.cell(local.stable_id()).closure_written && self.register_of(local, function))
    }

    /// A read the code a call runs cannot change: a literal, a local [`stable`]
    /// here, or a [`constant_import`].
    pub(crate) fn unchanged_by_calls(&self, value: &RValue) -> bool {
        matches!(value, RValue::Literal(_)) || self.stable(value) || self.constant_import(value)
    }

    fn spend<const NODE_LIMIT: usize>(&mut self, depth: usize) -> bool {
        self.nodes += 1;
        if depth >= 128 || self.nodes > NODE_LIMIT { self.exhausted = true; }
        !self.exhausted
    }

    /// `upvalues`: the locals the function owning `statements` reads as
    /// upvalues; `owner`: its identity (`None`: the chunk).
    fn block<const FACTS: u8, const NODE_LIMIT: usize>(&mut self, statements: &[Statement], depth: usize, upvalues: &CaptureSet, owner: Option<usize>) {
        // Reuse one stack for all expression roots in this lexical block.
        // A nested body has its own lock and cannot lend references here.
        let mut pending = Vec::new();
        if FACTS >= FULL {
            self.frames.scans.extend((0..statements.len()).filter_map(|at| frame_scan(statements, at)));
        }
        for statement in statements {
            if !self.spend::<NODE_LIMIT>(depth) { return; }
            // Check wide containers before Traverse allocates their root list.
            let width = match statement {
                Statement::Assign(s) => s.left.len().saturating_mul(2).saturating_add(s.right.len()),
                Statement::Return(s) => s.values.len(),
                Statement::Call(s) => s.arguments.len(),
                Statement::MethodCall(s) => s.arguments.len(),
                Statement::SetList(s) => s.values.len(),
                Statement::GenericFor(s) => s.res_locals.len().saturating_add(s.right.len()),
                _ => 0,
            };
            if width > 200_000usize.saturating_sub(self.nodes) { self.exhausted = true; return; }
            let statement_order = self.order + 1;
            self.order = statement_order;
            self.statement_order = statement_order;
            if FACTS >= TIMING {
                match statement {
                    Statement::NumericFor(node) => {
                        self.cells.entry(node.counter.stable_id()).or_default().rebound = true;
                    }
                    Statement::GenericFor(node) => {
                        for local in &node.res_locals {
                            self.cells.entry(local.stable_id()).or_default().rebound = true;
                        }
                    }
                    Statement::Call(call) if FACTS >= FULL => self.call(call, owner),
                    // `local function f` / `local f = function`: the closure's name.
                    Statement::Assign(assign) if assign.prefix => {
                        for left in &assign.left {
                            if FACTS >= FULL && let LValue::Local(local) = left {
                                self.events.push(Event::Declared { local: local.stable_id(), owner, parameter: false });
                            }
                        }
                        if let ([LValue::Local(name)], [RValue::Closure(closure)]) = (assign.left.as_slice(), assign.right.as_slice()) {
                            let identity = triomphe::Arc::as_ptr(&closure.function.0) as usize;
                            let entry = self.calls.bound.entry(identity).or_insert((0, Some(name.stable_id())));
                            entry.0 += 1;
                            if entry.1 != Some(name.stable_id()) {
                                entry.1 = None;
                            }
                        }
                    }
                    _ => {}
                }
            }
            if FACTS >= TIMING && let Statement::Assign(assign) = statement {
                for left in &assign.left {
                    match left {
                        LValue::Global(global) if FACTS >= FULL => {
                            self.written_globals.insert(global.0.clone());
                        }
                        // `math.foo = f` replaces a library member.
                        LValue::Index(index) if FACTS >= FULL => {
                            self.dynamic_environment |= names_environment_function(&index.right);
                            let mut base = &*index.left;
                            while let RValue::Index(inner) = base {
                                base = &inner.left;
                            }
                            if let RValue::Global(global) = base {
                                self.written_globals.insert(global.0.clone());
                            }
                        }
                        LValue::Local(local) if !assign.prefix => {
                            let cell = self.cells.entry(local.stable_id()).or_default();
                            cell.rebound = true;
                            cell.assigned = true;
                            if FACTS >= FULL {
                                // NEWCLOSURE stores the closure before running its
                                // captures, so `f = function() f() end` captures the new `f`.
                                let self_capture = matches!(assign.right.as_slice(), [RValue::Closure(closure)]
                                    if assign.left.len() == 1 && closure.upvalues.iter().any(|capture|
                                        matches!(capture, Upvalue::Ref(captured) | Upvalue::Copy(captured) if captured == local)));
                                self.events.push(Event::Written { local: local.stable_id(), owner, order: statement_order - u32::from(self_capture) });
                            }
                            if upvalues.contains(&local.stable_id()) {
                                cell.closure_written = true;
                                if FACTS >= FULL && let Some(owner) = owner {
                                    self.calls.writers.entry(local.stable_id()).or_default().insert(owner);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            match statement {
                Statement::If(s) => {
                    self.block::<FACTS, NODE_LIMIT>(&s.then_block.lock().0, depth + 1, upvalues, owner);
                    self.block::<FACTS, NODE_LIMIT>(&s.else_block.lock().0, depth + 1, upvalues, owner);
                }
                Statement::While(s) => self.loop_body::<FACTS, NODE_LIMIT>(&s.block.lock().0, depth + 1, upvalues, owner),
                Statement::Repeat(s) => self.loop_body::<FACTS, NODE_LIMIT>(&s.block.lock().0, depth + 1, upvalues, owner),
                Statement::NumericFor(s) => self.loop_body::<FACTS, NODE_LIMIT>(&s.block.lock().0, depth + 1, upvalues, owner),
                Statement::GenericFor(s) => self.loop_body::<FACTS, NODE_LIMIT>(&s.block.lock().0, depth + 1, upvalues, owner),
                _ => {}
            }
            if self.exhausted { return; }
            self.statement_order = statement_order;
            crate::deinline::visit_stmt_rvalues(statement, &mut |value| {
                if FACTS == TIMING {
                    self.timing_value::<NODE_LIMIT>(value, depth + 1, owner, &mut pending);
                } else {
                    self.value::<FACTS, NODE_LIMIT>(value, depth + 1, owner);
                }
                !self.exhausted
            });
            if self.exhausted { return; }
        }
    }

    /// A call by a local's name, made in `owner`.
    fn call(&mut self, call: &crate::Call, owner: Option<usize>) {
        if let RValue::Local(callee) = call.value.as_ref() {
            let literals = if call.rebuilt.is_some() { 0 } else {
                call.arguments.iter().take(64).enumerate()
                    .filter(|(_, argument)| matches!(argument, RValue::Literal(_)))
                    .fold(0u64, |bits, (index, _)| bits | 1 << index)
            };
            self.calls.called.push(Called { callee: callee.stable_id(), owner, literals });
        }
    }

    fn value<const FACTS: u8, const NODE_LIMIT: usize>(&mut self, value: &RValue, depth: usize, owner: Option<usize>) {
        self.value_node::<FACTS, NODE_LIMIT>(value, depth, owner);
        if !self.exhausted && !matches!(value, RValue::Closure(_)) {
            value.visit_rvalues(&mut |child| {
                self.value::<FACTS, NODE_LIMIT>(child, depth + 1, owner);
                !self.exhausted
            });
        }
    }

    fn timing_value<'a, const NODE_LIMIT: usize>(&mut self, value: &'a RValue, depth: usize, owner: Option<usize>, pending: &mut Vec<&'a RValue>) {
        debug_assert!(pending.is_empty());
        let mut next = Some(value);
        while let Some(value) = next.take().or_else(|| pending.pop()) {
            self.value_node::<TIMING, NODE_LIMIT>(value, depth, owner);
            if self.exhausted { return; }
            if matches!(value, RValue::Closure(_)) { continue; }
            let start = pending.len();
            value.visit_rvalues(&mut |child| {
                if pending.len() >= NODE_LIMIT.saturating_sub(self.nodes) {
                    self.exhausted = true;
                    return false;
                }
                pending.push(child);
                true
            });
            if self.exhausted { return; }
            // Keep the original census order, including shared closure occurrences.
            pending[start..].reverse();
        }
    }

    fn value_node<const FACTS: u8, const NODE_LIMIT: usize>(&mut self, value: &RValue, depth: usize, owner: Option<usize>) {
        if !self.spend::<NODE_LIMIT>(depth) { return; }
        match value {
            RValue::Local(local) => if FACTS >= FULL { self.calls.reads.push(local.stable_id()) },
            RValue::Global(_) => if FACTS >= FULL {
                self.dynamic_environment |= names_environment_function(value);
                self.frames.library += u32::from(is_debug_library(value));
            },
            RValue::Literal(Literal::String(bytes)) => {
                if FACTS >= FULL {
                    self.environment_text |= names_environment_function(value);
                }
                if FACTS != TIMING {
                    self.literal_bytes = self.literal_bytes.saturating_add(bytes.len());
                    if self.literal_bytes > 8 * 1024 * 1024 { self.exhausted = true; }
                }
            }
            RValue::Index(index) => if FACTS >= FULL {
                self.dynamic_environment |= names_environment_function(&index.right);
                if is_debug_library(value) {
                    self.frames.library += 1;
                } else {
                    match debug_member(value) {
                        Some(Some(name)) => {
                            self.frames.members += 1;
                            self.frames.info += u32::from(name == b"info");
                        }
                        Some(None) => self.frames.computed = true,
                        None => {}
                    }
                }
            },
            RValue::Call(call) | RValue::Select(crate::Select::Call(call)) => {
                if !self.admits(call.arguments.len()) { return; }
                if FACTS >= FULL {
                    self.call(call, owner);
                    self.dynamic_environment |= matches!(call.value.as_ref(), RValue::Global(crate::Global(name)) if name.starts_with(b"raw"))
                        && call.arguments.iter().any(names_environment_function);
                    if debug_member(&call.value) == Some(Some(b"info".as_slice())) {
                        self.frames.info_calls += 1;
                        if reads_frame_identity(call) {
                            self.frames.read = true;
                        }
                        if reads_beyond_caller(call) && !self.frames.scans.contains(&(call as *const crate::Call as usize)) {
                            self.frames.callers.extend(owner);
                        }
                        // The options come last: `debug.info(level, options)`,
                        // `debug.info(thread, level, options)`, `debug.info(f, options)`.
                        self.frames.functions |= !matches!(call.arguments.last(),
                            Some(RValue::Literal(Literal::String(options))) if !options.contains(&b'f'));
                    }
                }
            }
            RValue::MethodCall(call) | RValue::Select(crate::Select::MethodCall(call)) => { self.admits(call.arguments.len()); }
            RValue::Table(table) => { self.admits(table.0.len().saturating_mul(2)); }
            RValue::Closure(closure) => if self.admits(closure.upvalues.len()) {
                self.closure::<FACTS, NODE_LIMIT>(closure, depth, owner);
            },
            _ => {}
        }
    }

    /// Refuses a container of more than the nodes left, before its children
    /// are listed.
    fn admits(&mut self, width: usize) -> bool {
        self.exhausted |= width > 200_000usize.saturating_sub(self.nodes);
        !self.exhausted
    }

    fn closure<const FACTS: u8, const NODE_LIMIT: usize>(&mut self, closure: &crate::Closure, depth: usize, owner: Option<usize>) {
        let identity = triomphe::Arc::as_ptr(&closure.function.0) as usize;
        let first = if FACTS >= CAPTURES {
            let incoming = closure.upvalues.iter().map(|capture| {
                let (Upvalue::Ref(local) | Upvalue::Copy(local)) = capture;
                local.stable_id()
            }).collect();
            self.upvalues.entry(identity).or_default().observe(incoming)
        } else {
            self.shape_visited.insert(identity)
        };
        for capture in &closure.upvalues {
            if !self.spend::<NODE_LIMIT>(depth) { return; }
            if FACTS >= CAPTURES {
                let (Upvalue::Ref(local) | Upvalue::Copy(local)) = capture;
                let cell = self.cells.entry(local.stable_id()).or_default();
                cell.captured = true;
                cell.by_reference |= matches!(capture, Upvalue::Ref(_));
            }
            if FACTS >= FULL {
                let (Upvalue::Ref(local) | Upvalue::Copy(local)) = capture;
                if matches!(capture, Upvalue::Copy(_)) {
                    self.copied_upvalues.entry(identity).or_insert_with(|| CapturedCopies {
                        locals: CaptureSet::default(), owner,
                        order: self.statement_order, loop_depth: self.loops,
                    }).locals.insert(local.stable_id());
                }
                // A cell's closure may copy it into a nested one at any later time.
                self.events.push(Event::Captured { local: local.stable_id(), owner, order: self.statement_order });
            }
        }
        if first {
            // The two write censuses need the function's incoming cells.
            let upvalues = if FACTS >= TIMING { self.upvalues[&identity].locals.clone() } else { Default::default() };
            let (loops, statement_order) = (std::mem::take(&mut self.loops), self.statement_order);
            let function = closure.function.0.lock();
            if FACTS >= FULL {
                self.events.push(Event::FunctionStart);
                for parameter in &function.parameters {
                    self.events.push(Event::Declared { local: parameter.stable_id(), owner: Some(identity), parameter: true });
                }
            }
            self.block::<FACTS, NODE_LIMIT>(&function.body.0, depth + 1, &upvalues, Some(identity));
            if FACTS >= FULL {
                self.events.push(Event::FunctionEnd);
            }
            (self.loops, self.statement_order) = (loops, statement_order);
        }
    }
}

/// The global `name`, or `_G.name` (`_G["name"]`).
fn names_global(value: &RValue, name: &[u8]) -> bool {
    match value {
        RValue::Global(global) => global.0 == name,
        RValue::Index(index) => matches!(index.left.as_ref(), RValue::Global(global) if global.0 == b"_G")
            && matches!(index.right.as_ref(), RValue::Literal(Literal::String(key)) if key == name),
        _ => false,
    }
}

/// `debug`, or `_G.debug`.
fn is_debug_library(value: &RValue) -> bool {
    names_global(value, b"debug")
}

/// For `debug.<name>`, `Some(Some(name))`; for a computed member of
/// `debug`, `Some(None)`; anything else `None`.
fn debug_member(value: &RValue) -> Option<Option<&[u8]>> {
    let RValue::Index(index) = value else { return None };
    if !is_debug_library(&index.left) {
        return None;
    }
    Some(match index.right.as_ref() {
        RValue::Literal(Literal::String(name)) => Some(name.as_slice()),
        _ => None,
    })
}

/// Whether `value` names getfenv or setfenv, as a global or as a key
/// (`_G.setfenv`), as Luau's compiler and the chunk's string table see it.
pub(crate) fn names_environment_function(value: &RValue) -> bool {
    matches!(value, RValue::Global(crate::Global(name)) | RValue::Literal(Literal::String(name))
        if matches!(name.as_slice(), b"getfenv" | b"setfenv"))
}

/// Whether a `debug.info` call reads which frames run. One frame more, a
/// helper's, changes no answer of `debug.info(1, "s"/"l")`: the running
/// function stays in this script (`s`), and no decompiled line keeps its
/// number anyway (`l`). A function (`f`), name (`n`) or arity (`a`), or a
/// caller (level 2 or deeper, which may be in another script), may name
/// another frame.
fn reads_frame_identity(call: &crate::Call) -> bool {
    !matches!(call.arguments.as_slice(), [
        RValue::Literal(Literal::Number(level)),
        RValue::Literal(Literal::String(options)),
    ] if *level == 1.0 && options.iter().all(|option| matches!(option, b's' | b'l')))
}

/// Whether a `debug.info` call in a function that code in a helper calls may
/// see the frame the helper adds, or one it shifts. The function's own frame
/// (level 1) stays; its caller (level 2) becomes the helper, in the same
/// script (`s`) and on no line the output keeps anyway (`l`). Its name (`n`),
/// identity (`f`) or arity (`a`), or a frame above (level 3 or deeper), may
/// change.
fn reads_beyond_caller(call: &crate::Call) -> bool {
    !matches!(call.arguments.as_slice(), [
        RValue::Literal(Literal::Number(level)),
        RValue::Literal(Literal::String(options)),
    ] if *level == 1.0 || (*level == 2.0 && options.iter().all(|option| matches!(option, b's' | b'l'))))
}

/// The call of `repeat level += 1 until debug.info(level, "s") ~=
/// debug.info(1, "s")`, where `level` only tells `error` the frame to blame:
/// the first one of another script. A frame a helper adds is this script's,
/// so the loop passes it and finds the same frame.
fn frame_scan(statements: &[Statement], at: usize) -> Option<usize> {
    let block = match &statements[at] {
        Statement::Repeat(scan) => &scan.block,
        Statement::While(scan) if matches!(scan.condition, RValue::Literal(Literal::Boolean(true))) => &scan.block,
        _ => return None,
    };
    let body = block.lock();
    let (step, test) = match (&statements[at], body.as_slice()) {
        (Statement::Repeat(scan), [Statement::Assign(step)]) => (step, &scan.condition),
        (Statement::While(_), [Statement::Assign(step), Statement::If(exit)])
            if matches!(exit.then_block.lock().as_slice(), [Statement::Break(_)]) && exit.else_block.lock().is_empty() =>
        {
            (step, &exit.condition)
        }
        _ => return None,
    };
    let RValue::Binary(test) = test else { return None };
    let ([LValue::Local(level)], [RValue::Binary(next)]) = (step.left.as_slice(), step.right.as_slice()) else { return None };
    let reads = |value: &RValue| matches!(value, RValue::Local(local) if local == level);
    let one = |value: &RValue| matches!(value, RValue::Literal(Literal::Number(number)) if *number == 1.0);
    let call = |value: &RValue, of: &dyn Fn(&RValue) -> bool| match value {
        RValue::Call(call) | RValue::Select(crate::Select::Call(call))
            if debug_member(&call.value) == Some(Some(b"info".as_slice()))
                && matches!(call.arguments.as_slice(), [frame, RValue::Literal(Literal::String(options))] if of(frame) && options == b"s") =>
        {
            Some(call as *const crate::Call as usize)
        }
        _ => None,
    };
    let declared = |statement: &Statement| matches!(statement, Statement::Assign(assign)
        if assign.prefix && matches!((assign.left.as_slice(), assign.right.as_slice()),
            ([LValue::Local(local)], [RValue::Literal(Literal::Number(_))]) if local == level));
    let blames = |statement: &Statement| matches!(statement, Statement::Call(call)
        if matches!(call.value.as_ref(), RValue::Global(crate::Global(name)) if name == b"error")
            && matches!(call.arguments.as_slice(), [message, blamed] if reads(blamed) && !crate::LocalRw::values_read(message).contains(&level)));
    // `if warn then error(msg, level) else print(msg) end` blames it too.
    fn only_blames(statement: &Statement, level: &crate::RcLocal, blames: &dyn Fn(&Statement) -> bool) -> bool {
        blames(statement)
            || crate::deinline::count_local_reads(std::slice::from_ref(statement), level) == 0
            || matches!(statement, Statement::If(branch) if !crate::LocalRw::values_read(&branch.condition).contains(&level)
                && [&branch.then_block, &branch.else_block].iter().all(|block| block.lock().iter().all(|statement| only_blames(statement, level, blames))))
    }
    (test.operation == crate::BinaryOperation::NotEqual
        && next.operation == crate::BinaryOperation::Add
        && reads(&next.left) && one(&next.right)
        && statements[..at].iter().any(declared)
        && statements[at + 1..].iter().all(|statement| only_blames(statement, level, &blames))
        && call(&test.right, &one).is_some())
    .then(|| call(&test.left, &reads))?
}

/// Whether `value` calls `debug.info` reading which frames run, or
/// `debug.traceback`, which lists them, closure bodies aside: a helper taking
/// a trace itself lists one more frame once its copies are calls. Unlike a
/// `debug.info` call, a trace taken elsewhere (in a function the code calls,
/// in an error handler, `xpcall(f, debug.traceback)`) marks nothing for the
/// module: it is the diagnostic of an error, like the position `error`
/// prefixes, and tracking its callers closed every Promise library, whose
/// error handler (an anonymous closure) takes one.
fn calls_debug_info(value: &RValue) -> bool {
    match value {
        RValue::Closure(_) => false,
        RValue::Call(call) | RValue::Select(crate::Select::Call(call))
            if (debug_member(&call.value) == Some(Some(b"info".as_slice())) && reads_frame_identity(call))
                || debug_member(&call.value) == Some(Some(b"traceback".as_slice())) =>
        {
            true
        }
        _ => !value.visit_rvalues(&mut |child| !calls_debug_info(child)),
    }
}

/// Whether `value` calls one of `names` (`f(...)`), closure bodies aside.
fn calls_any(value: &RValue, names: &FxHashSet<u64>) -> bool {
    match value {
        RValue::Closure(_) => return false,
        RValue::Call(call) | RValue::Select(crate::Select::Call(call))
            if matches!(call.value.as_ref(), RValue::Local(callee) if names.contains(&callee.stable_id())) =>
        {
            return true;
        }
        _ => {}
    }
    !value.visit_rvalues(&mut |child| !calls_any(child, names))
}

/// The root global of an import path (up to three names) and its field count.
fn import_root(value: &RValue) -> Option<(&[u8], usize)> {
    fn root(value: &RValue, depth: usize) -> Option<(&[u8], usize)> {
        match value {
            RValue::Global(global) => Some((&global.0, depth)),
            RValue::Index(index) if depth < 2 && matches!(*index.right, RValue::Literal(Literal::String(_))) => {
                root(&index.left, depth + 1)
            }
            _ => None,
        }
    }
    root(value, 0)
}

/// Classify builtin/library names (`print`, `math.max`, `Enum.KeyCode.E`);
/// an external environment can still make their lookup observable.
/// A builtin global or a member of a fixed library table (`print`,
/// `math.max`): GETIMPORT reads it without raising. A member's own field
/// may not exist (`math.abs.missing` indexes a function), and `Enum`
/// raises for a name it lacks (`Enum.KeyCode.E` included).
fn import_cannot_raise(value: &RValue) -> bool {
    import_root(value).is_some_and(|(name, fields)| match fields {
        0 => builtin_global(name),
        1 => fixed_library(name) && name != b"Enum",
        _ => false,
    })
}

pub fn library_import(value: &RValue) -> bool {
    import_root(value).is_some_and(|(name, fields)| if fields == 0 { builtin_global(name) } else { fixed_library(name) })
}

/// What a chunk's bytecode shows about its globals, for passes that run
/// before an AST census ([`CaptureSafety`]) exists. The default knows of no
/// assignment and no environment change.
#[derive(Clone, Debug, Default)]
pub struct ChunkGlobals {
    /// The chunk names `getfenv` or `setfenv`: a function may get globals of
    /// its own, any of which may be a table with an `__index`.
    pub dynamic_environment: bool,
    /// Globals the chunk assigns (SETGLOBAL): `math = setmetatable(...)`.
    pub written: FxHashSet<Vec<u8>>,
    /// Some global the chunk reads or assigns has a name no identifier
    /// spells (patched bytecode only): source reaches it as
    /// `getfenv(1)["name"]`.
    pub unspellable: bool,
    /// Luau sizes `local t = {}` from the stores that follow (from `-O1` on)
    /// and no constructor of identifier keys this way (as in a function with
    /// more constants than DUPTABLE reaches).
    pub sized_by_stores: bool,
    /// Whether a line is one of a function Luau inlined somewhere.
    pub inlined_lines: Vec<bool>,
    /// The innermost function whose span each line is in.
    pub line_owners: Vec<u32>,
    /// The line each prototype is defined on.
    pub defined_on: Vec<u32>,
    /// Roblox's compiler made the bytecode (its opcode encoding tells): it
    /// gives the register of a dead local to the next local, which the
    /// stock compiler never does.
    pub reused_registers: bool,
}

impl ChunkGlobals {
    /// Whether code of a function Luau inlined nowhere comes from a copy of
    /// one it did.
    pub fn is_copied(&self, lines: crate::source_lines::SourceLines) -> bool {
        lines.first().and_then(|line| self.inlined_lines.get(line as usize)).copied().unwrap_or(false)
    }

    /// Whether two pieces of code were written in one function, as far as
    /// their lines say.
    pub fn same_function(&self, a: crate::source_lines::SourceLines, b: crate::source_lines::SourceLines) -> bool {
        let owner = |lines: crate::source_lines::SourceLines| lines.first().and_then(|line| self.line_owners.get(line as usize));
        match (owner(a), owner(b)) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        }
    }

    /// A library name with no recorded environment/root write in this chunk;
    /// this does not prove lookup purity or exclude replacement by outside code.
    pub fn fixed_library_import(&self, value: &RValue) -> bool {
        !self.dynamic_environment
            && library_import(value)
            && import_root(value).is_some_and(|(name, _)| !self.written.contains(name))
    }
}

/// Names of globals Luau and Roblox provide.
fn builtin_global(name: &[u8]) -> bool {
    fixed_library(name)
        || matches!(
            name,
            b"assert" | b"error" | b"getmetatable" | b"setmetatable" | b"ipairs" | b"pairs" | b"next"
                | b"pcall" | b"xpcall" | b"print" | b"rawequal" | b"rawget" | b"rawset" | b"rawlen"
                | b"select" | b"tonumber" | b"tostring" | b"type" | b"typeof" | b"unpack" | b"require"
                | b"newproxy" | b"gcinfo" | b"game" | b"workspace" | b"Workspace" | b"script" | b"plugin"
                | b"shared" | b"_G" | b"tick" | b"time" | b"wait" | b"spawn" | b"delay" | b"warn"
                | b"elapsedTime" | b"settings" | b"UserSettings"
        )
}

/// Names commonly used for library tables.
pub(crate) fn fixed_library(name: &[u8]) -> bool {
    matches!(
        name,
        b"math" | b"string" | b"table" | b"bit32" | b"utf8" | b"os" | b"coroutine" | b"buffer" | b"vector"
            | b"debug" | b"task" | b"Enum" | b"Instance" | b"Vector3" | b"Vector2" | b"Vector3int16"
            | b"Vector2int16" | b"CFrame" | b"Color3" | b"ColorSequence" | b"ColorSequenceKeypoint"
            | b"NumberSequence" | b"NumberSequenceKeypoint" | b"NumberRange" | b"UDim" | b"UDim2" | b"Rect"
            | b"Ray" | b"Region3" | b"Region3int16" | b"BrickColor" | b"TweenInfo" | b"Random" | b"DateTime"
            | b"PhysicalProperties" | b"Font" | b"Faces" | b"Axes" | b"PathWaypoint" | b"RaycastParams"
            | b"OverlapParams" | b"SharedTable" | b"Content"
    )
}

/// Deterministic work fuel bounds candidate comparisons independently of host
/// speed/thread scheduling. Never commit a match if its ambiguity scan runs out.
pub(crate) struct SearchBudget {
    remaining: std::cell::Cell<usize>,
    exhausted: std::cell::Cell<bool>,
}
/// Node units one module's de-inline search may spend. The largest real
/// module (GardenVisualRegistry, 2,300 lines, 60 helpers) spends about 23M
/// with the value-site result modes and discard variants; past the budget
/// every remaining site is refused, so it bounds pathological inputs only.
const SEARCH_BUDGET: usize = 32_000_000;

impl Default for SearchBudget {
    fn default() -> Self {
        Self { remaining: std::cell::Cell::new(SEARCH_BUDGET), exhausted: std::cell::Cell::new(false) }
    }
}
impl SearchBudget {
    /// Check pruning against an exhaustive matcher without changing
    /// the fuel available to this site or a later competitor.
    #[cfg(debug_assertions)]
    pub(crate) fn probe(&self, check: impl FnOnce() -> bool) -> bool {
        let id = crate::current_local_id();
        let remaining = self.remaining.replace(SEARCH_BUDGET);
        let exhausted = self.exhausted.replace(false);
        let ok = check();
        crate::set_local_id_base(id);
        self.remaining.set(remaining);
        self.exhausted.set(exhausted);
        ok
    }

    pub(crate) fn spend(&self, nodes: usize) -> bool {
        if self.exhausted.get() { return false; }
        let Some(left) = self.remaining.get().checked_sub(nodes.max(1)) else {
            self.exhausted.set(true);
            crate::telemetry::count("deinline_search_budget_refused", 1);
            return false;
        };
        self.remaining.set(left);
        true
    }
    pub(crate) fn exhausted(&self) -> bool { self.exhausted.get() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unassigned_builtin_imports_are_unchanged_by_calls() {
        let math = || RValue::from(crate::Global::from("math"));
        let max = || RValue::from(crate::Index::new(math(), Literal::String(b"max".to_vec()).into()));
        let print = || RValue::from(crate::Global::from("print"));
        let facts = CaptureSafety::new(&Block::default());
        for value in [math(), max(), print()] {
            assert!(facts.unchanged_by_calls(&value));
        }
        // A script table or global may run __index or be set by another chunk.
        let shared = RValue::from(crate::Index::new(crate::Global::from("Shared").into(), Literal::String(b"max".to_vec()).into()));
        assert!(!facts.unchanged_by_calls(&shared));
        assert!(!facts.unchanged_by_calls(&crate::Global::from("handler").into()));
        // `math.max = f` anywhere in the module replaces the member.
        let write = crate::Assign::new(vec![LValue::Index(crate::Index::new(math(), Literal::String(b"max".to_vec()).into()))],
            vec![Literal::Nil.into()]);
        assert!(!CaptureSafety::new(&Block(vec![write.into()])).unchanged_by_calls(&max()));
        assert!(facts.unchanged_by_calls(&crate::RcLocal::default().into()));
        assert!(facts.unchanged_by_calls(&Literal::Number(2.0).into()));
    }
    #[test]
    fn copied_upvalues_need_the_original_value_even_with_shared_closures() {
        let cell = crate::RcLocal::default();
        let function = by_address::ByAddress(triomphe::Arc::new(parking_lot::Mutex::new(crate::Function::default())));
        let identity = triomphe::Arc::as_ptr(&function.0) as usize;
        let capture = |copy| crate::Return::new(vec![crate::Closure {
            node_origin: Default::default(), function: function.clone(),
            upvalues: vec![if copy { Upvalue::Copy(cell.clone()) } else { Upvalue::Ref(cell.clone()) }],
        }.into()]).into();
        let write = crate::Assign::new(vec![cell.clone().into()], vec![Literal::Number(2.0).into()]);
        assert!(CaptureSafety::new(&Block(vec![capture(true)])).copies_unchanged(identity));
        assert!(CaptureSafety::new(&Block(vec![capture(false), write.clone().into()])).copies_unchanged(identity));
        for copies_first in [true, false] {
            let body = Block(vec![capture(copies_first), capture(!copies_first), write.clone().into()]);
            assert!(!CaptureSafety::new(&body).copies_unchanged(identity));
        }
        // A loop variable only its loop rebinds is one value through each
        // iteration, where its closures are made and called; one the body
        // assigns is not.
        let for_loops = |body: Block| {
            let numeric = crate::NumericFor::new(Literal::Number(1.0).into(), Literal::Number(3.0).into(),
                Literal::Number(1.0).into(), cell.clone(), body.clone());
            let generic = crate::GenericFor::new(vec![cell.clone()], vec![crate::Global::from("iterator").into()], body);
            [Statement::from(numeric), Statement::from(generic)]
        };
        for node in for_loops(Block(vec![capture(true)])) {
            assert!(CaptureSafety::new(&Block(vec![node])).copies_unchanged(identity));
        }
        for node in for_loops(Block(vec![capture(true), write.clone().into()])) {
            assert!(!CaptureSafety::new(&Block(vec![node])).copies_unchanged(identity));
        }
        assert!(!CaptureSafety::exhausted_for_tests().copies_unchanged(identity));
    }

    #[test]
    fn copies_hold_the_final_value_when_every_write_precedes_every_capture() {
        let cell = crate::RcLocal::default();
        let function = by_address::ByAddress(triomphe::Arc::new(parking_lot::Mutex::new(crate::Function::default())));
        let identity = triomphe::Arc::as_ptr(&function.0) as usize;
        let closure = |upvalue| RValue::from(crate::Closure {
            node_origin: Default::default(), function: function.clone(), upvalues: vec![upvalue],
        });
        let capture = |upvalue| Statement::from(crate::Return::new(vec![closure(upvalue)]));
        let copy = || capture(Upvalue::Copy(cell.clone()));
        let mut declare = crate::Assign::new(vec![cell.clone().into()], vec![Literal::Number(1.0).into()]);
        declare.prefix = true;
        let declare = Statement::from(declare);
        let write = || Statement::from(crate::Assign::new(vec![cell.clone().into()], vec![Literal::Number(2.0).into()]));
        let in_loop = |body| Statement::from(crate::While::new(Literal::Boolean(true).into(), Block(body)));
        let unchanged = |body| CaptureSafety::new(&Block(body)).copies_unchanged(identity);
        // `local x = 1; x = 2; f = function() x end`: every copy sees 2.
        assert!(unchanged(vec![declare.clone(), write(), copy()]));
        assert!(!unchanged(vec![declare.clone(), copy(), write()]));
        // A later iteration writes after this one's copy, unless the loop declares the local.
        assert!(!unchanged(vec![declare.clone(), in_loop(vec![write(), copy()])]));
        assert!(unchanged(vec![in_loop(vec![declare.clone(), write(), copy()])]));
        assert!(unchanged(vec![declare.clone(), in_loop(vec![write()]), copy()]));
        // A cell's closure may copy it into a nested closure while it runs.
        assert!(!unchanged(vec![declare.clone(), capture(Upvalue::Ref(cell.clone())), write(), copy()]));
        // `f = function() f() end` captures the closure it stores.
        let store_self = Statement::from(crate::Assign::new(vec![cell.clone().into()], vec![closure(Upvalue::Copy(cell.clone()))]));
        assert!(unchanged(vec![declare.clone(), store_self.clone()]));
        assert!(!unchanged(vec![declare, copy(), store_self]));
    }

    #[test]
    fn incoming_upvalues_require_consistent_complete_capture_contexts() {
        let [key, other, owned] = std::array::from_fn(|_| crate::RcLocal::default());
        let function = by_address::ByAddress(triomphe::Arc::new(parking_lot::Mutex::new(crate::Function::default())));
        let identity = triomphe::Arc::as_ptr(&function.0) as usize;
        let closure = |upvalues| -> RValue { crate::Closure {
            node_origin: Default::default(), function: function.clone(), upvalues,
        }.into() };
        for mismatch in [false, true] {
            for reverse in [false, true] {
                let mut values = vec![
                    closure(vec![Upvalue::Copy(key.clone()), Upvalue::Ref(other.clone())]),
                    closure(if mismatch { vec![Upvalue::Ref(key.clone())] } else {
                        // Capture order, duplicates and Copy/Ref modes do not change read timing.
                        vec![Upvalue::Copy(other.clone()), Upvalue::Ref(key.clone()), Upvalue::Copy(key.clone())]
                    }),
                ];
                if reverse { values.reverse(); }
                let body = Block(vec![crate::Return::new(values).into()]);
                for mut safety in [CaptureSafety::captures(&body), CaptureSafety::new(&body),
                    CaptureSafety::writes_for_read_timing(&body)] {
                    assert!(safety.complete());
                    for incoming in [&key, &other] {
                        assert_eq!(safety.upvalue_of(incoming, Some(identity)), !mismatch);
                        assert!(!safety.register_of(incoming, Some(identity)));
                    }
                    assert!(safety.register_of(&owned, Some(identity)));
                    assert!(!safety.upvalue_of(&owned, Some(identity)));
                    assert!(!safety.upvalue_of(&key, None));
                    assert!(!safety.upvalue_of(&key, Some(usize::MAX)));
                    safety.exhausted = true;
                    assert!(!safety.upvalue_of(&key, Some(identity)));
                    assert!(!safety.register_of(&owned, Some(identity)));
                }
            }
        }
    }

    #[test]
    fn helper_shape_budget_matches_full_census_at_boundaries_and_shared_closures() {
        let check = |body: &Block| {
            let full = CaptureSafety::new(body);
            assert_eq!(CaptureSafety::helper_within_shape_budget(body), full.complete() && full.nodes() <= 2048);
        };
        for count in [0, 1, 2047, 2048, 2049, 4096] {
            check(&Block(vec![Statement::Empty(crate::Empty {}); count]));
        }
        // Width is a conservative allocation guard, not the node count: local
        // assignment destinations are not values visited by this census.
        check(&Block(vec![crate::Assign::new(
            (0..2048).map(|_| crate::RcLocal::default().into()).collect(), vec![]).into()]));
        for bytes in [8 * 1024 * 1024, 8 * 1024 * 1024 + 1] {
            check(&Block(vec![crate::Return::new(vec![Literal::String(vec![0; bytes]).into()]).into()]));
        }
        let mut nested = Block(vec![crate::Return::new(vec![Literal::Nil.into()]).into()]);
        for _ in 0..130 {
            check(&nested);
            nested = Block(vec![crate::If::new(Literal::Boolean(true).into(), nested, Block::default()).into()]);
        }
        let local = crate::RcLocal::default();
        let closure = crate::Closure {
            node_origin: Default::default(),
            function: by_address::ByAddress(triomphe::Arc::new(parking_lot::Mutex::new(crate::Function {
                body: Block(vec![crate::Return::new(vec![local.clone().into()]).into(); 600]),
                ..Default::default()
            }))),
            upvalues: vec![Upvalue::Copy(local.clone()), Upvalue::Ref(local)],
        };
        // Each occurrence charges its captures; the shared function body is
        // visited only once, including when reached through an LHS operand.
        check(&Block(vec![crate::Assign::new(
            vec![crate::Index::new(closure.clone().into(), Literal::Nil.into()).into()],
            vec![closure.clone().into(), closure.into()],
        ).into()]));
    }

    #[test]
    fn assignment_in_a_closure_and_loop_rebinding_have_distinct_effects() {
        for mask in 0..32 {
            let looped = mask & 1 != 0;
            let assigned = mask & 2 != 0;
            let captured = mask & 4 != 0;
            let copied = mask & 8 != 0;
            let inner_write = mask & 16 != 0;
            let local = crate::RcLocal::default();
            let write = || crate::Assign::new(vec![local.clone().into()], vec![Literal::Nil.into()]).into();
            let mut body = Block::default();
            if looped {
                let one = || Literal::Number(1.0).into();
                body.push(crate::NumericFor::new(one(), one(), one(), local.clone(), Block::default()).into());
            }
            if assigned { body.push(write()); }
            let mut upvalues = vec![];
            if copied { upvalues.push(Upvalue::Copy(local.clone())); }
            if captured { upvalues.push(Upvalue::Ref(local.clone())); }
            let closure = crate::Closure {
                node_origin: Default::default(),
                function: by_address::ByAddress(triomphe::Arc::new(parking_lot::Mutex::new(crate::Function {
                    body: Block(if inner_write { vec![write()] } else { Vec::new() }),
                    ..Default::default()
                }))),
                upvalues,
            };
            body.push(crate::Return::new(vec![closure.into()]).into());
            let expected = CellFacts {
                by_reference: captured,
                captured: captured || copied,
                rebound: assigned || looped || inner_write,
                assigned: assigned || inner_write,
                closure_written: inner_write && (captured || copied),
            };
            for facts in [CaptureSafety::new(&body), CaptureSafety::writes_for_read_timing(&body)] {
                assert_eq!(facts.cell(local.stable_id()), expected, "{mask}");
                assert_eq!(facts.stable(&local.clone().into()), !(expected.rebound && captured));
            }
        }
    }

    #[test]
    fn closure_occurrences_keep_union_ambiguity_and_copy_sites_separate() {
        let pool: Vec<_> = (0..4).map(|_| crate::RcLocal::default()).collect();
        for first in 0..16 {
            for next in 0..16 {
                let handle = by_address::ByAddress(triomphe::Arc::new(parking_lot::Mutex::new(crate::Function::default())));
                let identity = triomphe::Arc::as_ptr(&handle.0) as usize;
                let occurrence = |mask, copy| {
                    let upvalues = pool.iter().enumerate().filter(|(i, _)| mask & (1 << i) != 0)
                        .map(|(_, local)| if copy { Upvalue::Copy(local.clone()) } else { Upvalue::Ref(local.clone()) })
                        .collect();
                    RValue::Closure(crate::Closure { node_origin: Default::default(), function: handle.clone(), upvalues })
                };
                // Repeating the union cannot clear a previous disagreement.
                let body = Block(vec![crate::Return::new(vec![
                    occurrence(first, false), occurrence(next, true), occurrence(first | next, false),
                ]).into()]);
                let facts = CaptureSafety::new(&body);
                assert!(!facts.unique_function_bodies());
                assert_eq!(facts.upvalues[&identity].occurrences, 3);
                assert_eq!(facts.copied_upvalues.contains_key(&identity), next != 0);
                for (i, local) in pool.iter().enumerate() {
                    let captured = (first | next) & (1 << i) != 0;
                    assert_eq!(facts.register_of(local, Some(identity)), !captured);
                    assert_eq!(facts.upvalue_of(local, Some(identity)), first == next && captured);
                    assert_eq!(facts.copied_upvalues.get(&identity)
                        .is_some_and(|site| site.locals.contains(&local.stable_id())), next & (1 << i) != 0);
                }
            }
        }
    }

    #[test]
    fn capture_census_answers_captures_as_the_full_census() {
        let locals: Vec<crate::RcLocal> = (0..4).map(|_| crate::RcLocal::default()).collect();
        let function = |body: Vec<Statement>| by_address::ByAddress(triomphe::Arc::new(parking_lot::Mutex::new(crate::Function {
            body: Block(body),
            ..Default::default()
        })));
        let inner = crate::Closure {
            node_origin: Default::default(),
            function: function(vec![crate::Return::new(vec![locals[2].clone().into()]).into()]),
            upvalues: vec![Upvalue::Ref(locals[2].clone())],
        };
        let outer_function = function(vec![
            crate::Assign::new(vec![locals[1].clone().into()], vec![inner.clone().into()]).into(),
            crate::Return::new(vec![locals[0].clone().into()]).into(),
        ]);
        let outer = crate::Closure { node_origin: Default::default(), function: outer_function.clone(), upvalues: vec![Upvalue::Copy(locals[0].clone())] };
        let identities = [None, Some(triomphe::Arc::as_ptr(&outer_function.0) as usize),
            Some(triomphe::Arc::as_ptr(&inner.function.0) as usize)];
        let mut bodies = vec![
            Block::default(),
            Block(vec![crate::Assign::new(vec![locals[3].clone().into()], vec![outer.clone().into()]).into()]),
            Block(vec![crate::Return::new(vec![outer.clone().into(), outer.into()]).into()]),
        ];
        // Past the node budget both censuses know nothing.
        bodies.push(Block(vec![Statement::Empty(crate::Empty {}); 200_001]));
        for body in &bodies {
            let full = CaptureSafety::new(body);
            let captures = CaptureSafety::captures(body);
            assert_eq!(full.complete(), captures.complete());
            for local in &locals {
                assert_eq!(full.uncaptured(local), captures.uncaptured(local));
                for function in identities {
                    assert_eq!(full.register_of(local, function), captures.register_of(local, function));
                    assert_eq!(full.upvalue_of(local, function), captures.upvalue_of(local, function));
                }
            }
        }
    }

    #[test]
    fn timing_tracks_aliases_and_captured_writers_without_the_helper_event_log() {
        let cell = crate::RcLocal::default();
        let name = crate::RcLocal::default();
        let closure = crate::Closure {
            node_origin: Default::default(),
            function: by_address::ByAddress(triomphe::Arc::new(parking_lot::Mutex::new(crate::Function {
                body: Block(vec![crate::Assign::new(vec![cell.clone().into()], vec![Literal::Nil.into()]).into()]),
                ..Default::default()
            }))),
            upvalues: vec![Upvalue::Ref(cell.clone())],
        };
        let mut bind = crate::Assign::new(vec![name.clone().into()], vec![closure.clone().into()]);
        bind.prefix = true;
        let body = Block(vec![
            bind.into(), crate::Call::new(name.clone().into(), vec![cell.clone().into()]).into(),
            crate::Return::new(vec![closure.into(), cell.clone().into()]).into(),
        ]);
        let full = CaptureSafety::new(&body);
        let timing = CaptureSafety::writes_for_read_timing(&body);
        assert!(timing.complete() && timing.never_reassigned(&name));
        assert!(timing.closure_written(&cell) && !timing.never_reassigned(&cell));
        assert_eq!(timing.mutable_capture_users(), full.mutable_capture_users());
        assert!(timing.mutable_capture_users().contains(&name.stable_id()));
        assert!(!full.events.is_empty() && !full.calls.called.is_empty());
        assert!(timing.events.is_empty() && timing.calls.called.is_empty() && timing.calls.reads.is_empty());
    }

    #[test]
    fn read_timing_census_keeps_facts_inside_deep_expressions_and_shared_cycles() {
        let cell = crate::RcLocal::default();
        let closure = crate::Closure {
            node_origin: Default::default(),
            function: by_address::ByAddress(triomphe::Arc::new(parking_lot::Mutex::new(crate::Function {
                body: Block(vec![crate::Assign::new(vec![cell.clone().into()], vec![Literal::Nil.into()]).into()]),
                ..Default::default()
            }))),
            upvalues: vec![Upvalue::Ref(cell.clone())],
        };
        let identity = triomphe::Arc::as_ptr(&closure.function.0) as usize;
        let mut value: RValue = closure.clone().into();
        for _ in 0..256 {
            value = crate::Binary::new(Literal::Number(1.0).into(), value, crate::BinaryOperation::Add).into();
        }
        let body = Block(vec![crate::Return::new(vec![value, closure.clone().into()]).into()]);
        assert!(!CaptureSafety::new(&body).complete());
        assert!(!CaptureSafety::captures(&body).complete());
        assert!(!CaptureSafety::helper_within_shape_budget(&body));
        for safety in [CaptureSafety::writes_for_read_timing(&body)] {
            assert!(safety.complete());
            assert!(safety.upvalue_of(&cell, Some(identity)));
            assert!(!safety.uncaptured(&cell));
        }
        let safety = CaptureSafety::writes_for_read_timing(&body);
        assert!(!safety.never_reassigned(&cell));
        assert!(safety.closure_written(&cell));
        assert_eq!(safety.upvalues[&identity].occurrences, 2);

        closure.function.lock().body.0.push(crate::Return::new(vec![closure.clone().into()]).into());
        for safety in [CaptureSafety::writes_for_read_timing(&body)] {
            assert!(safety.complete());
            assert!(safety.upvalue_of(&cell, Some(identity)));
        }
        // Break the deliberately cyclic fixture's Arc ownership after checking the visited set.
        closure.function.lock().body.0.pop();
    }

    #[test]
    fn read_timing_census_retains_control_closure_and_node_limits() {
        for closures in [false, true] {
            let mut body = Block(vec![crate::Return::new(vec![Literal::Nil.into()]).into()]);
            for _ in 0..130 {
                body = if closures {
                    Block(vec![crate::Return::new(vec![crate::Closure {
                        node_origin: Default::default(),
                        function: by_address::ByAddress(triomphe::Arc::new(parking_lot::Mutex::new(crate::Function {
                            body, ..Default::default()
                        }))),
                        upvalues: vec![],
                    }.into()]).into()])
                } else {
                    Block(vec![crate::If::new(Literal::Boolean(true).into(), body, Block::default()).into()])
                };
            }
            assert!(!CaptureSafety::writes_for_read_timing(&body).complete());
        }
        for count in [199_999, 200_000] {
            let body = Block(vec![crate::Return::new(vec![Literal::Nil.into(); count]).into()]);
            for safety in [CaptureSafety::writes_for_read_timing(&body)] {
                assert_eq!(safety.complete(), count == 199_999);
            }
        }
        // A tiny instance of the same node bound also limits pending children.
        let value = crate::Table::new(vec![(None, Literal::Nil.into()); 4]);
        let body = Block(vec![crate::Return::new(vec![value.into()]).into()]);
        let mut safety = CaptureSafety::default();
        safety.block::<TIMING, 5>(&body.0, 0, &CaptureSet::default(), None);
        assert!(!safety.complete());
    }

    #[test]
    fn literal_number_stability_requires_explicit_emission_proof() {
        let exact = CaptureSafety::new(&Block::default()).with_literal_numbers(true);
        assert!(exact.literal_numbers());
        for number in [std::f64::consts::PI, -std::f64::consts::PI, f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
            let value = Literal::Number(number).into();
            assert!(exact.stable(&value) && exact.stable_at(&value, None));
            assert!(!CaptureSafety::new(&Block::default()).stable(&value));
        }
        let lookup = crate::Index::new(crate::Global::from("math").into(), Literal::String(b"pi".to_vec()).into()).into();
        assert!(!exact.stable(&lookup));
        let conservative = exact.with_literal_numbers(false);
        assert!(!conservative.literal_numbers());
        assert!(!conservative.stable(&Literal::Number(std::f64::consts::PI).into()));
    }

    #[test]
    fn budgets_fail_closed_and_literals_do_not_hide_environment_lookups() {
        let safety = CaptureSafety::new(&Block::default());
        for n in [f64::INFINITY, f64::NAN, std::f64::consts::PI, -std::f64::consts::PI] {
            assert!(!safety.stable(&crate::Literal::Number(n).into()));
        }
        for n in [0.0, -0.0, 2.0] { assert!(safety.stable(&crate::Literal::Number(n).into())); }
        let budget = SearchBudget::default();
        assert!(budget.spend(SEARCH_BUDGET));
        assert!(!budget.exhausted());
        assert!(!budget.spend(1));
        assert!(budget.exhausted());
        assert!(!budget.spend(0));
        let huge = Block(vec![crate::Return::new(vec![crate::Literal::String(vec![0; 8 * 1024 * 1024 + 1]).into()]).into()]);
        assert!(!CaptureSafety::new(&huge).complete());
        assert!(!CaptureSafety::captures(&huge).complete());
        assert!(CaptureSafety::writes_for_read_timing(&huge).complete());
    }

    /// `local total; local function bump() total += 1 end`: while `bump` is
    /// only called by name, nothing but `bump()` changes `total`; once it is
    /// passed as a value, any call or metamethod might.
    #[test]
    fn only_calls_of_named_writers_change_a_cell_until_one_escapes() {
        let (total, bump, object) = (crate::RcLocal::default(), crate::RcLocal::default(), crate::RcLocal::default());
        let writer = crate::Function {
            body: Block(vec![crate::Assign::new(vec![total.clone().into()], vec![crate::Literal::Number(1.0).into()]).into()]),
            ..Default::default()
        };
        let declare = |local: &crate::RcLocal, value: RValue| -> Statement {
            let mut assign = crate::Assign::new(vec![local.clone().into()], vec![value]);
            assign.prefix = true;
            assign.into()
        };
        let closure = crate::Closure {
            node_origin: Default::default(),
            function: by_address::ByAddress(triomphe::Arc::new(parking_lot::Mutex::new(writer))),
            upvalues: vec![Upvalue::Ref(total.clone())],
        };
        let mut statements = vec![
            declare(&total, crate::Literal::Number(0.0).into()),
            declare(&bump, closure.into()),
            crate::Call::new(bump.clone().into(), vec![]).into(),
        ];
        let field: RValue = crate::Index::new(object.into(), crate::Literal::String(b"x".to_vec()).into()).into();
        let call: RValue = crate::Call::new(bump.clone().into(), vec![]).into();
        let safety = CaptureSafety::new(&Block(statements.clone()));
        let may_change = safety.may_change(&total);
        assert!(may_change(&call));
        assert!(!may_change(&field));
        statements.push(crate::Call::new(RValue::Global(crate::Global::from("register")), vec![bump.into()]).into());
        let safety = CaptureSafety::new(&Block(statements));
        let may_change = safety.may_change(&total);
        assert!(may_change(&field));
    }

    #[test]
    fn vector_constants_are_stable_but_constructors_are_not() {
        let safety = CaptureSafety::default();
        assert!(safety.stable(&crate::Literal::Vector(0.0, -0.0, 1.0).into()));
        assert!(safety.stable(&crate::Literal::VectorD(0.0, -0.0, 1.0).into()));
        assert!(!safety.stable(&crate::Literal::Vector(f32::NAN, 0.0, 1.0).into()));
        assert!(!safety.stable(&crate::Call::new(member(global("vector"), "create"),
            vec![crate::Literal::Number(1.0).into()]).into()));
    }

    /// A reference capture changes a cell only if something assigns it after
    /// its declaration; a nested closure's re-capture of a parent upvalue is
    /// such a reference to a cell written once.
    #[test]
    fn a_reference_capture_of_a_once_written_cell_is_stable() {
        let (once, rebound) = (crate::RcLocal::default(), crate::RcLocal::default());
        let reader = triomphe::Arc::new(parking_lot::Mutex::new(crate::Function::default()));
        let capture = crate::Closure {
            node_origin: Default::default(),
            function: by_address::ByAddress(reader),
            upvalues: vec![Upvalue::Ref(once.clone()), Upvalue::Ref(rebound.clone())],
        };
        let mut declare_once = crate::Assign::new(vec![once.clone().into()], vec![crate::Literal::Number(1.0).into()]);
        declare_once.prefix = true;
        let mut declare_rebound = crate::Assign::new(vec![rebound.clone().into()], vec![crate::Literal::Number(1.0).into()]);
        declare_rebound.prefix = true;
        let block = Block(vec![
            declare_once.into(),
            declare_rebound.into(),
            crate::Call::new(RValue::Global(crate::Global::from("keep")), vec![capture.into()]).into(),
            crate::Assign::new(vec![rebound.clone().into()], vec![crate::Literal::Number(2.0).into()]).into(),
        ]);
        let safety = CaptureSafety::new(&block);
        assert!(safety.stable(&RValue::Local(once)));
        assert!(!safety.stable(&RValue::Local(rebound)));
    }

    fn global(name: &str) -> RValue { RValue::Global(crate::Global::from(name)) }
    fn member(left: RValue, name: &str) -> RValue {
        crate::Index::new(left, crate::Literal::String(name.as_bytes().to_vec()).into()).into()
    }
    fn census(values: Vec<RValue>) -> CaptureSafety {
        CaptureSafety::new(&Block(values.into_iter().map(|value| crate::Return::new(vec![value]).into()).collect()))
    }

    /// `setfenv` reached through `_G` changes the environment as much as the
    /// bare global does.
    #[test]
    fn environment_functions_count_however_they_are_named() {
        assert!(!census(vec![global("print")]).dynamic_environment());
        assert!(census(vec![global("setfenv")]).dynamic_environment());
        assert!(census(vec![member(global("_G"), "setfenv")]).dynamic_environment());
        assert!(census(vec![member(global("_G"), "getfenv")]).dynamic_environment());
    }

    /// A direct `debug.info(...)` call reads frames; any other use of the
    /// library may call it under another name. Code calling
    /// `debug.traceback(...)` itself reads frames too, but marks nothing for
    /// the module.
    #[test]
    fn debug_info_is_tracked_by_its_calls() {
        let call = |callee: RValue| -> RValue { crate::Call::new(callee, vec![]).into() };
        let traceback = census(vec![call(member(global("debug"), "traceback"))]);
        assert!(!(traceback.exhausted || traceback.frames.read || traceback.call_frames_untracked()) && !traceback.call_frames_untracked());
        let traced = crate::Call::new(member(global("debug"), "traceback"), vec![]);
        assert!(traceback.reads_frames(&[crate::Return::new(vec![traced.into()]).into()]));
        let handler = census(vec![member(global("debug"), "traceback")]);
        assert!(!(handler.exhausted || handler.frames.read || handler.call_frames_untracked()));
        for direct in [member(global("debug"), "info"), member(member(global("_G"), "debug"), "info")] {
            let safety = census(vec![call(direct)]);
            assert!((safety.exhausted || safety.frames.read || safety.call_frames_untracked()) && !safety.call_frames_untracked());
        }
        for escaped in [
            global("debug"),
            member(global("_G"), "debug"),
            member(global("debug"), "info"),
            crate::Index::new(global("debug"), global("key")).into(),
        ] {
            assert!(census(vec![escaped]).call_frames_untracked());
        }
    }

    /// `level` blames the first frame of another script; printed, it counts
    /// this one's.
    #[test]
    fn a_frame_scan_finds_one_frame_whatever_this_script_adds() {
        let level = crate::RcLocal::default();
        let info = |frame: RValue| -> RValue {
            crate::Call::new(member(global("debug"), "info"), vec![frame, RValue::Literal(Literal::String(b"s".to_vec()))]).into()
        };
        let number = || RValue::Literal(Literal::Number(1.0));
        let body = |user: &str| {
            let mut declaration = crate::Assign::new(vec![level.clone().into()], vec![number()]);
            declaration.prefix = true;
            let step = crate::Assign::new(vec![level.clone().into()],
                vec![crate::Binary::new(level.clone().into(), number(), crate::BinaryOperation::Add).into()]);
            let test = crate::Binary::new(info(level.clone().into()), info(number()), crate::BinaryOperation::NotEqual);
            let scan = crate::Repeat::new(test.into(), Block(vec![step.into()]));
            let mut function = crate::Function::default();
            function.body = Block(vec![declaration.into(), scan.into(),
                crate::Call::new(global(user), vec![global("message"), level.clone().into()]).into()]);
            let literal = crate::Closure { function: by_address::ByAddress(triomphe::Arc::new(parking_lot::Mutex::new(function))), upvalues: vec![], node_origin: Default::default() };
            Block(vec![crate::Call::new(global("run"), vec![literal.into()]).into()])
        };
        assert!(!CaptureSafety::new(&body("error")).call_frames_untracked());
        assert!(CaptureSafety::new(&body("print")).call_frames_untracked());
    }

    /// One frame more keeps the running function's source and moves no
    /// line that survives anyway; a caller's (level 2) may be in another
    /// script, and only `f` hands out a function.
    #[test]
    fn debug_info_levels_and_options() {
        let info = |arguments: Vec<RValue>| -> RValue {
            crate::Call::new(member(global("debug"), "info"), arguments).into()
        };
        let number = |n: f64| RValue::Literal(Literal::Number(n));
        let string = |s: &str| RValue::Literal(Literal::String(s.as_bytes().to_vec()));
        let running = census(vec![info(vec![number(1.0), string("sl")])]);
        assert!(!(running.exhausted || running.frames.read || running.call_frames_untracked()) && !running.frames.functions);
        let caller = census(vec![info(vec![number(2.0), string("sl")])]);
        assert!((caller.exhausted || caller.frames.read || caller.call_frames_untracked()) && !caller.frames.functions);
        assert!(census(vec![info(vec![number(1.0), string("f")])]).frames.functions);
        assert!(census(vec![info(vec![number(1.0), global("options")])]).frames.functions);
    }

    /// `function Text:Render() local source = debug.info(2, "s") end`: called
    /// from a helper, the method sees the helper, in the same script, where it
    /// saw the helper's caller; its callers need no tracking, so a method may
    /// read it. Its caller's name, or the frame above, still may change.
    #[test]
    fn a_method_reading_its_callers_source_keeps_the_module_open() {
        let info = |arguments: Vec<RValue>| -> RValue {
            crate::Call::new(member(global("debug"), "info"), arguments).into()
        };
        let number = |n: f64| RValue::Literal(Literal::Number(n));
        let string = |s: &str| RValue::Literal(Literal::String(s.as_bytes().to_vec()));
        let method = |reader: RValue| -> Block {
            let function = crate::Function {
                body: Block(vec![crate::Return::new(vec![reader]).into()]),
                ..Default::default()
            };
            let closure = crate::Closure {
                node_origin: Default::default(),
                function: by_address::ByAddress(triomphe::Arc::new(parking_lot::Mutex::new(function))),
                upvalues: vec![],
            };
            let render = crate::Index::new(global("Text"), string("Render"));
            Block(vec![crate::Assign::new(vec![render.into()], vec![closure.into()]).into()])
        };
        assert!(!CaptureSafety::new(&method(info(vec![number(2.0), string("sl")]))).call_frames_untracked());
        assert!(!CaptureSafety::new(&method(info(vec![number(1.0), string("n")]))).call_frames_untracked());
        assert!(CaptureSafety::new(&method(info(vec![number(2.0), string("n")]))).call_frames_untracked());
        assert!(CaptureSafety::new(&method(info(vec![number(3.0), string("s")]))).call_frames_untracked());
        assert!(CaptureSafety::new(&method(info(vec![global("level"), string("s")]))).call_frames_untracked());
    }

    /// `error(message, level)`, at any level, reads no frame: the level only
    /// picks the position prefixed to a string message, which a decompile
    /// does not keep. `error` passed on as a value is no frame read either.
    #[test]
    fn error_levels_read_no_frames() {
        let number = |n: f64| RValue::Literal(Literal::Number(n));
        let string = RValue::Literal(Literal::String(b"bad".to_vec()));
        let error = |arguments: Vec<RValue>| crate::Call::new(global("error"), arguments);
        let through_g = |arguments: Vec<RValue>| crate::Call::new(member(global("_G"), "error"), arguments);
        for arguments in [
            vec![string.clone()],
            vec![string.clone(), number(0.0)],
            vec![string.clone(), number(2.0)],
            vec![string.clone(), number(3.0)],
            vec![string.clone(), global("level")],
            vec![crate::Call::new(global("reason"), vec![]).into()],
        ] {
            for call in [error(arguments.clone()), through_g(arguments)] {
                let safety = CaptureSafety::new(&Block(vec![call.clone().into()]));
                assert!(!(safety.exhausted || safety.frames.read || safety.call_frames_untracked()) && !safety.call_frames_untracked());
                assert!(!safety.reads_frames(&[call.clone().into()]));
                assert!(!safety.reads_frames(&[crate::Return::new(vec![call.into()]).into()]));
            }
        }
        assert!(!census(vec![global("error")]).call_frames_untracked());
        assert!(!census(vec![member(global("_G"), "error")]).call_frames_untracked());
    }
}
