//! What the values stored in a variable say together. One value names its
//! variable; several do only if they agree. A variable that is changed on its
//! way has a role instead: it counts, sums, keeps a time, a last value or what
//! a search found. A table is named by what is put into it.

use super::{
    Agreed, Best, Namer, Word,
    own::{self, Is, Own, Values},
    uses::{BREAKS, DECLARED, Home, Kind, LOOP, RESULT, THROUGH, Use},
    words,
};
use crate::engine::tree::{Binary, Expr, FnId, Id, Key, Local, NONE, Stmt, Text, Unary};

/// Only the same source of time can tell how long something took.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Clock {
    Tick,
    Time,
    Process,
    Calendar,
}

/// How a variable goes on from its own value.
enum Step {
    /// `x + value` or `x - value`.
    Add(Id),
    Sub,
    Concat,
    /// `math.max(x, value)`.
    Extreme(&'static str, Id),
    /// Anything else made of itself: it stays what it is.
    Same,
}

impl<'t> Namer<'t> {
    pub(super) fn stored(&self, local: Local, best: &mut Best) {
        let binding = &self.census.bindings[local.index()];
        let only = binding.only;
        best.own(self.agreed(local));
        // `frame.Name = "Left"`, and nothing else.
        if let Agreed::On(Some(title)) = binding.title && let Some(name) = words::of_title(self.text(title)) {
            best.offer(name, 75);
        }
        if only != NONE {
            self.one_value(local, only, best);
        }
        if binding.stores > 1 || only != NONE && self.is_constant(only) {
            self.changes(local, best);
        }
        if let Some(clock) = self.clock_in(local, 0) {
            // Read once and subtracted, it is when something started; read
            // again, when something last happened.
            if binding.stores > 1 {
                best.offer("lastTime", 61);
            } else if self.census.uses(local).iter().any(|used| used.kind == Kind::Operand && used.slot == 1
                && matches!(self.tree.expr(used.node), Expr::Binary { op: Binary::Sub, left, .. } if self.clock(left, 0) == Some(clock)))
            {
                best.offer("startTime", 61);
            }
        }
    }

    fn stores(&self, local: Local) -> impl Iterator<Item = Use> {
        self.census.uses(local).iter().copied().filter(|used| used.writes())
    }

    fn is_constant(&self, value: Id) -> bool {
        matches!(self.bare(value), Expr::True | Expr::False | Expr::Number(_) | Expr::String(_) | Expr::Integer(_))
    }

    /// The name all values of a variable give it. `nil` and a change of its own
    /// value say nothing, a literal is where it starts. Any other value without
    /// a name could be anything, unless it is the only one.
    fn agreed(&self, local: Local) -> Option<Own> {
        let only = self.census.bindings[local.index()].only;
        if only != NONE {
            return own::name(self, only);
        }
        let mut found: Option<Own> = None;
        let (mut sources, mut nameless) = (0, false);
        for store in self.stores(local) {
            if store.kind == Kind::Update || store.node == NONE || self.bare(store.node) == Expr::Nil {
                continue;
            }
            let own = if store.has(RESULT) {
                self.result(store)
            } else if self.is_constant(store.node) || self.step(local, store).is_some() {
                continue;
            } else {
                // `zero = class.zero`, then something else: the key names the
                // constant, not the variable.
                let constant = matches!(self.is(store.node), Is::Field { key, .. }
                    if matches!(key, b"zero" | b"one" | b"identity" | b"huge" | b"empty" | b"none" | b"default" | b"new"));
                if constant { None } else { own::name(self, store.node) }
            };
            sources += 1;
            match (own, &mut found) {
                (None, _) => nameless = true,
                (Some(own), None) => found = Some(own),
                (Some(own), Some(seen)) if seen.name == own.name => seen.rank = seen.rank.min(own.rank),
                _ => return None,
            }
        }
        found.filter(|_| sources == 1 || !nameless)
    }

    /// One of several results of a call.
    fn result(&self, store: Use) -> Option<Own> {
        let own = own::result(self, store.node, store.slot.into())?;
        if !matches!(own.name.as_ref(), "state" | "setState") {
            return Some(own);
        }
        // `count` goes with `setCount`.
        let Stmt::Declare { names, .. } = self.tree.stmts[store.other.index()] else { return Some(own) };
        let pair = &self.tree.bindings[names.range()];
        let (other, rank) = self.name(*pair.get(1 - usize::from(store.slot))?);
        let name = if store.slot == 0 {
            other.strip_prefix("set").filter(|rest| rest.starts_with(words::upper) && *rest != "State").and_then(words::camel)
        } else {
            Some(other).filter(|other| rank >= super::SETTLED && *other != "state").and_then(|state| words::kept(&("set".to_owned() + &words::capitalized(state))))
        };
        // Open to what the next round knows of the other one.
        Some(name.map_or(Own { rank: own::MEANINGFUL - 1, ..own }, |name| Own { name: name.into(), rank: 95, noun: true }))
    }

    /// What the one value of a variable is worth beside its own name.
    fn one_value(&self, local: Local, value: Id, best: &mut Best) {
        let uses = self.census.uses(local);
        match self.bare(value) {
            Expr::Table { items } => self.table(local, value, items.is_empty(), best),
            Expr::Call { .. } => match self.callee(value) {
                Some(("", "setmetatable")) => {
                    if let Some(class) = self.arguments(value).get(1).and_then(|&meta| self.text_of(meta)) {
                        best.offer(class, 92);
                    }
                    if self.is_built(local, value) {
                        best.offer("self", 59);
                    }
                }
                Some(("table", "freeze")) if let Expr::Table { items } = self.bare(self.arguments(value)[0])
                    && let [item] = &self.tree.items[items.range()]
                    && matches!(item.key, Key::Name(name) if self.text(name) == "__index") => best.offer("METATABLE", 92),
                Some(("string", "format") | ("table", "concat")) => self.message(uses, best),
                _ => {}
            },
            Expr::Binary { op: Binary::Concat, .. } => self.message(uses, best),
            Expr::Method { name, .. } if self.text(name) == "format" => self.message(uses, best),
            // `now - lastTime`.
            Expr::Binary { op: Binary::Sub, left, right } => {
                if let Some(clock) = self.clock(left, 0) && let Some(base) = self.local(right) && self.clock_in(base, 0) == Some(clock) {
                    best.offer("elapsed", 61);
                }
            }
            Expr::Field { base, name } => {
                let folders = std::iter::successors(Some(value), |&id| match self.tree.expr(id) {
                    Expr::Field { base, name } if self.text(name) == "Parent" => Some(base),
                    _ => None,
                }).last();
                let far = self.text(name) == "Parent" && matches!(self.tree.expr(base), Expr::Field { .. });
                if far && folders.is_some_and(|root| self.is(root) == Is::Global(b"script"))
                    && uses.iter().filter(|used| used.kind == Kind::Imports).count() >= 2
                {
                    best.offer("Package", 92);
                }
                self.member_of_module(local, base, name, best);
            }
            Expr::Local(source) => {
                let store = self.stores(local).find(|store| store.node == value).expect("the one that made it");
                let (name, rank) = self.name(source);
                if !store.has(DECLARED) {
                    self.copies(local, source, store.has(BREAKS) && store.has(LOOP), best);
                } else if rank != 0 && !matches!(name, "_" | "self") && self.census.bindings[source.index()].stores == 1 {
                    best.offer(name.to_owned(), rank.min(60) - 1);
                }
            }
            Expr::Function(_) if best.rank() <= 30 => self.dispatched(uses, best),
            _ => {}
        }
        if own::loads(self, value) && own::member(self, value).is_none() && self.callee(value) != Some(("", "require")) {
            // A module of roblox-ts that is only taken apart.
            let apart = self.census.bindings[local.index()].apart as usize;
            if apart != 0 && apart + 1 == uses.len() && let Some(path) = self.arguments(value).last().and_then(|&path| self.imported(path)) {
                best.offer(path, 76);
            }
        }
    }

    /// The name `_react` of a module of roblox-ts, from its path.
    fn imported(&self, mut path: Id) -> Option<String> {
        while let Expr::Field { base, .. } = self.tree.expr(path) {
            path = base;
        }
        let path = match self.tree.expr(path) {
            Expr::Call { .. } => *self.arguments(path).last()?,
            _ => path,
        };
        let Expr::String(path) = self.tree.expr(path) else { return None };
        let name: String = self.text(path).chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        words::legal(name.as_bytes()).then(|| "_".to_owned() + &name)
    }

    /// `local New = Fusion.New`: a field of a loaded module keeps its spelling
    /// in the head of a script.
    fn member_of_module(&self, local: Local, base: Id, name: Text, best: &mut Best) {
        let name = self.text(name);
        let module = self.local(base).map_or(base, |module| self.census.bindings[module.index()].only);
        if name.starts_with(words::upper) && self.census.bindings[local.index()].home == (Home::Local { top: true })
            && module != NONE && own::loads(self, module)
            && let Some(name) = words::kept(name)
        {
            best.offer(name, 75);
        }
    }

    /// Text that is made to be shown is a message.
    fn message(&self, uses: &[Use], best: &mut Best) {
        if uses.iter().any(|used| used.kind == Kind::Argument && used.slot == 0
            && matches!(self.callee(used.node), Some(("", "error" | "warn" | "print"))))
        {
            best.offer("message", 62);
        }
    }

    /// `if name == "Open" then return f(...)`: `f` opens.
    fn dispatched(&self, uses: &[Use], best: &mut Best) {
        let mut said = Agreed::Unseen;
        for used in uses.iter().filter(|used| used.kind == Kind::Callee) {
            let Some(name) = self.arm_of(used.node) else { return };
            said.note(name);
        }
        if let Some(name) = said.on() {
            best.offer(name.to_owned(), 61);
        }
    }

    /// The word whose arm only returns this call.
    fn arm_of(&self, call: Id) -> Option<&'t str> {
        let at = self.tree.stmts.iter().position(|&statement| {
            matches!(statement, Stmt::Return(values) if self.tree.list(values) == [call])
        })?;
        let arm = self.tree.arms.iter().find(|arm| arm.body.len == 1 && arm.body.start as usize == at)?;
        let Expr::Binary { op: Binary::Equal, left, right } = self.tree.expr(arm.test) else { return None };
        let name = self.local(left).and_then(|_| match self.tree.expr(right) {
            Expr::String(name) => Some(self.text(name)),
            _ => None,
        })?;
        (name.len() <= 32 && words::legal(name.as_bytes())).then_some(name)
    }

    /// `setmetatable({}, Class)` that its function returns: the `self` of a
    /// constructor. `by` is the call that gives it the metatable.
    fn is_built(&self, local: Local, by: Id) -> bool {
        let function = self.census.bindings[local.index()].function;
        function != 0 && (self.census.uses(local).iter().any(|used| used.kind == Kind::Returned)
            || self.census.returns(FnId(function)).iter().any(|(_, values)| self.tree.list(*values) == [by]))
    }

    // ---- roles of variables that change

    /// `x + 1` for `x`, and so on: how a store goes on from the old value.
    fn step(&self, local: Local, store: Use) -> Option<Step> {
        let is = |id: Id| self.local(id) == Some(local);
        let binary = |op, left: bool, other| match op {
            Binary::Add => Step::Add(other),
            Binary::Sub if left => Step::Sub,
            Binary::Concat if left => Step::Concat,
            _ => Step::Same,
        };
        if store.kind == Kind::Update {
            let op = [Binary::Add, Binary::Sub, Binary::Concat].into_iter().find(|&op| op as u8 == store.slot);
            return Some(binary(op.unwrap_or(Binary::Mul), true, store.node));
        }
        match self.bare(store.node) {
            Expr::Binary { op, left, right } if op >= Binary::Concat => {
                if is(left) { Some(binary(op, true, right)) } else if is(right) { Some(binary(op, false, left)) } else { None }
            }
            Expr::Unary { op: Unary::Minus, value } if is(value) => Some(Step::Same),
            Expr::Field { base, .. } | Expr::Index { base, .. } if is(base) => Some(Step::Same),
            Expr::Call { .. } => {
                let arguments = self.arguments(store.node);
                let at = arguments.iter().position(|&argument| is(argument))?;
                match (self.callee(store.node), arguments) {
                    (Some(("math", kind @ ("max" | "min"))), &[a, b]) => {
                        Some(Step::Extreme(if kind == "max" { "max" } else { "min" }, if at == 0 { b } else { a }))
                    }
                    _ => Some(Step::Same),
                }
            }
            Expr::Method { object, .. } => {
                (is(object) || self.arguments(store.node).iter().any(|&argument| is(argument))).then_some(Step::Same)
            }
            Expr::Local(source) if source == local => Some(Step::Same),
            _ => None,
        }
    }

    /// The role of a variable that gets more than one value.
    fn changes(&self, local: Local, best: &mut Best) {
        let mut units = 0;
        let mut sums = Vec::new();
        let (mut debits, mut joins, mut others) = (0, 0, 0);
        let mut extreme = Agreed::Unseen;
        let mut noun: Agreed<Option<String>> = Agreed::Unseen;
        let (mut numbers, mut strings, mut zeros) = (0, 0, 0);
        let (mut truths, mut falses, mut found) = (0, 0, 0);
        let mut copied: Agreed<Local> = Agreed::Unseen;
        let (mut copies, mut searched) = (0, false);
        for store in self.stores(local) {
            if store.kind == Kind::Set && (store.node == NONE || self.bare(store.node) == Expr::Nil) {
                continue;
            }
            match self.step(local, store).filter(|_| !store.has(RESULT)) {
                Some(Step::Add(value)) if self.bare(value) == Expr::Number(1.0) => units += 1,
                Some(Step::Add(value)) => sums.push(value),
                Some(Step::Sub) => debits += 1,
                Some(Step::Concat) => joins += 1,
                Some(Step::Extreme(kind, value)) if !self.is_constant(value) => {
                    extreme.note(kind);
                    noun.note(match self.local(value) {
                        Some(source) => Some(self.name(source)).filter(|&(name, rank)| rank != 0 && !vague(name)).map(|(name, _)| name.to_owned()),
                        None => own::name(self, value).map(|own| own.name.into_owned()),
                    });
                }
                Some(_) => others += 1,
                None => match self.bare(store.node) {
                    _ if store.has(RESULT) => others += 1,
                    Expr::Number(_) => numbers += 1,
                    Expr::Unary { op: Unary::Minus, value } if self.is_constant(value) || self.is_huge(value) => numbers += 1,
                    Expr::Field { .. } if self.is_huge(store.node) => numbers += 1,
                    Expr::String(_) => strings += 1,
                    Expr::True => {
                        truths += 1;
                        found += u32::from(store.has(BREAKS) && store.has(LOOP));
                    }
                    Expr::False => falses += 1,
                    Expr::Local(source) => {
                        copied.note(source);
                        copies += 1;
                        searched |= store.has(BREAKS) && store.has(LOOP);
                    }
                    _ if self.is_zero(store.node) => zeros += 1,
                    _ => others += 1,
                },
            }
        }
        let added = sums.len() as u32;
        let all = units + added + debits + joins + others + numbers + strings + zeros + truths + falses + copies;
        let only = |kinds: u32| others == 0 && all == kinds && extreme == Agreed::Unseen;
        if units + added != 0 && only(units + added + debits + numbers + zeros) {
            let place = self.place(local);
            if let Some(place) = place {
                best.offer(place, 46);
            } else if sums.is_empty() && debits == 0 {
                let indexes = self.census.uses(local).iter().any(|used| used.kind == Kind::Key);
                // A loop below it that counts is the better `i`.
                let binding = &self.census.bindings[local.index()];
                let counters = &self.census.counters;
                let shared = counters.get(counters.partition_point(|&at| at < binding.visible)).is_some_and(|&at| at < binding.end);
                best.offer(if !indexes { "count" } else if shared { "index" } else { "i" }, 46);
            } else {
                // What only ever adds the time of a frame is the time gone by.
                let frames = !sums.is_empty() && units == 0 && sums.iter().all(|&value| self.local(value)
                    .is_some_and(|value| matches!(self.name(value).0, "dt" | "deltaTime")));
                best.offer(if frames { "elapsed" } else { "sum" }, if zeros != 0 { 61 } else { 40 });
            }
        }
        if joins != 0 && only(joins + strings) {
            best.offer("text", 30);
        }
        if let Some(kind) = extreme.on() && others + units + truths + falses + strings + copies + joins == 0 && sums.is_empty() {
            let noun = noun.on().flatten().unwrap_or_else(|| "value".to_owned());
            let name = if noun.to_ascii_lowercase().starts_with(kind) { noun } else { kind.to_owned() + &words::capitalized(&noun) };
            best.offer(name, 44);
        }
        if truths + falses != 0 && only(truths + falses) {
            self.flag(local, truths, falses, found, best);
        }
        if copies != 0 && only(copies + numbers + strings + truths + falses) && let Some(source) = copied.on() {
            self.copies(local, source, searched, best);
        }
    }

    fn is_huge(&self, value: Id) -> bool {
        own::member(self, value) == Some(("math", "huge"))
    }

    /// Reads and writes at a place of a buffer or string.
    fn place(&self, local: Local) -> Option<&'static str> {
        self.census.uses(local).iter().filter(|used| used.kind == Kind::Argument && used.slot == 1).find_map(|used| {
            match self.callee(used.node)? {
                ("buffer", _) => Some("offset"),
                ("string", "sub" | "byte") => Some("pos"),
                _ => None,
            }
        }).or_else(|| self.census.uses(local).iter().find_map(|used| match (used.kind, used.slot) {
            (Kind::Argument, 2) => match self.callee(used.node)? {
                ("string", "find") => Some("pos"),
                _ => None,
            },
            (Kind::Argument, 0) => match self.tree.expr(used.node) {
                Expr::Method { name, .. } if matches!(self.text(name), "sub" | "byte") => Some("pos"),
                _ => None,
            },
            _ => None,
        }))
    }

    fn is_zero(&self, value: Id) -> bool {
        match self.bare(value) {
            Expr::Vector(at) => self.tree.vectors[at as usize].iter().all(|part| *part == 0.0),
            Expr::Field { .. } => matches!(own::member(self, value), Some(("Vector3" | "Vector2" | "vector", "zero"))),
            Expr::Call { .. } => matches!(self.callee(value), Some(("Vector3" | "Vector2", "new") | ("vector", "create")))
                && self.arguments(value).iter().all(|&part| self.bare(part) == Expr::Number(0.0)),
            _ => false,
        }
    }

    /// A variable that is only ever true or false.
    fn flag(&self, local: Local, truths: u32, falses: u32, found: u32, best: &mut Best) {
        let uses = self.census.uses(local);
        // The loop searched, and found.
        if truths != 0 && found == truths {
            return best.offer("found", 45);
        }
        if truths != 0 && let Some(event) = self.event_of(local) {
            return best.offer(event, 45);
        }
        // Tested to leave, then set, and cleared later: only one at a time.
        let guard = uses.iter().any(|used| self.guards(*used) && {
            let sets = |truth: Expr| uses.iter().any(|store| store.kind == Kind::Set && !store.has(DECLARED)
                && store.node != NONE && self.bare(store.node) == truth && store.at > used.at);
            uses.iter().any(|store| store.kind == Kind::Set && store.function == used.function && store.at > used.at
                && store.node != NONE && self.bare(store.node) == Expr::True) && sets(Expr::False)
        });
        if guard && falses != 0 {
            return best.offer("debounce", 45);
        }
        if uses.iter().any(|used| used.kind == Kind::Tested) {
            best.offer("flag", 30);
        }
    }

    /// `stopped`, set only by the functions connected to `Stopped`.
    fn event_of(&self, local: Local) -> Option<String> {
        let mut said = Agreed::Unseen;
        for store in self.stores(local).filter(|store| store.node != NONE && self.bare(store.node) == Expr::True) {
            let event = self.events[store.function as usize];
            said.note(match if event == NONE { Expr::Nil } else { self.tree.expr(event) } {
                Expr::Method { object, .. } => match self.is(object) {
                    Is::Field { key, .. } => Some(own::text(key)),
                    _ => None,
                },
                _ => None,
            });
        }
        said.on().flatten().filter(|event| event.ends_with("ed")).and_then(words::camel)
    }

    /// A variable that keeps what another one held.
    fn copies(&self, local: Local, source: Local, searched: bool, best: &mut Best) {
        let compared = self.census.uses(local).iter().any(|used| used.kind == Kind::Operand
            && matches!(self.tree.expr(used.node), Expr::Binary { op: Binary::Equal | Binary::NotEqual, left, right }
                if self.local(left) == Some(source) || self.local(right) == Some(source)));
        if !searched && !compared {
            return;
        }
        let (name, rank) = self.name(source);
        let noun = Some(name).filter(|name| rank != 0 && !words::generated(name) && !matches!(*name, "_" | "fn" | "i" | "j" | "k" | "n"))
            .map(|name| {
                let noun = ["new", "last", "current"].iter().find_map(|word| name.strip_prefix(word).filter(|rest| rest.starts_with(words::upper)));
                if name == "now" { "Time".to_owned() } else { words::capitalized(noun.unwrap_or(name)) }
            });
        if searched {
            best.offer("found".to_owned() + &noun.unwrap_or_default(), 38);
        } else {
            let kept = if self.census.bindings[local.index()].stores == 1 { "previous" } else { "last" };
            // Without a noun it waits for one.
            best.offer(kept.to_owned() + noun.as_deref().unwrap_or("Value"), if noun.is_some() { 45 } else { 44 });
        }
    }

    // ---- times

    fn clock(&self, value: Id, depth: u32) -> Option<Clock> {
        match self.bare(value) {
            Expr::Call { count: 0, .. } => match self.callee(value)? {
                ("", "tick") => Some(Clock::Tick),
                ("", "time") => Some(Clock::Time),
                ("os", "clock") => Some(Clock::Process),
                ("os", "time") => Some(Clock::Calendar),
                _ => None,
            },
            Expr::Local(local) if depth < 4 => self.clock_in(local, depth + 1),
            _ => None,
        }
    }

    /// The clock all times in a variable are read from. A number or `false` in
    /// it stands for never.
    fn clock_in(&self, local: Local, depth: u32) -> Option<Clock> {
        if !matches!(self.census.bindings[local.index()].home, Home::Local { .. }) {
            return None;
        }
        let mut clock = Agreed::Unseen;
        for store in self.stores(local) {
            if store.kind == Kind::Update || store.has(RESULT) {
                return None;
            }
            if store.node != NONE && !matches!(self.bare(store.node), Expr::Nil | Expr::False | Expr::Number(_)) {
                clock.note(self.clock(store.node, depth)?);
            }
        }
        clock.on()
    }

    // ---- tables

    /// The name a table of methods gives itself: `__tostring` returns it.
    fn text_of(&self, table: Id) -> Option<String> {
        let Expr::Table { items } = self.bare(table) else { return None };
        self.tree.items[items.range()].iter().find_map(|item| match (item.key, self.tree.expr(item.value)) {
            (Key::Name(name), Expr::Function(function)) if self.text(name) == "__tostring" => {
                let body = self.tree.functions[function.index()].body;
                let &[Stmt::Return(values)] = self.tree.block(body) else { return None };
                let &[value] = self.tree.list(values) else { return None };
                match self.tree.expr(value) {
                    Expr::String(name) => Some(self.text(name)).filter(|name| words::type_like(name)).map(str::to_owned),
                    _ => None,
                }
            }
            _ => None,
        })
    }

    fn table(&self, local: Local, table: Id, empty: bool, best: &mut Best) {
        let uses = self.census.uses(local);
        let Expr::Table { items } = self.bare(table) else { return };
        let items = &self.tree.items[items.range()];
        // `ClassName = "Maid"`, `Name = "Sword"`, in the literal or stored later.
        let (mut class, mut name, mut dynamic) = (Agreed::Unseen, Agreed::Unseen, false);
        let mut told = |key: &str, value: Id| {
            let text = if value == NONE { None } else { match self.tree.expr(value) {
                Expr::String(text) => Some(self.text(text)),
                _ => None,
            } };
            match key {
                "ClassName" => class.note(text.filter(|text| words::type_like(text))),
                "Name" => name.note(text.and_then(words::of_title)),
                _ => {}
            }
        };
        for item in items {
            if let Key::Name(key) = item.key {
                told(self.text(key), item.value);
            }
        }
        for used in uses {
            match (used.kind, if used.node == NONE { Expr::Nil } else { self.node(*used) }) {
                (Kind::FieldSet, Expr::Field { name, .. }) => told(self.text(name), used.other),
                (Kind::IndexSet, _) => dynamic = true,
                _ => {}
            }
        }
        if let Some(Some(class)) = class.on() {
            best.offer(class.to_owned(), 92);
        }
        if let Some(Some(name)) = name.on() && !dynamic {
            best.offer(name, 75);
        }
        if let Some(name) = self.behind_public(uses) {
            best.offer(name, 90);
        }
        if uses.iter().any(|used| used.kind == Kind::Argument && used.slot == 0
            && self.callee(used.node) == Some(("", "setmetatable")) && self.is_built(local, used.node))
        {
            best.offer("self", 59);
        }
        if !items.is_empty() && items.iter().all(|item| item.key != Key::Next && self.callee(item.value) == Some(("", "require"))) {
            best.offer(self.folder(items.iter().map(|item| self.arguments(item.value)[0])), 45);
        }
        // `{ __mode = "k" }` is a metatable and no class.
        let function = |value: Id| value != NONE && matches!(self.tree.expr(value), Expr::Function(_));
        let functions = items.iter().any(|item| function(item.value))
            || uses.iter().any(|used| used.kind == Kind::FieldSet && function(used.other));
        if functions && self.is_class(local) || empty && (self.is_class(local) || uses.iter().any(|used| used.kind == Kind::Receiver)) {
            best.offer("class", 34);
        }
        if functions {
            // `return { Penalty = class }`.
            let mut stored = uses.iter().filter(|used| used.kind == Kind::Stored && self.text(used.text()) != "__index");
            if let Some(used) = stored.next() && stored.next().is_none() && words::type_like(self.text(used.text())) {
                best.offer(self.text(used.text()).to_owned(), 97);
            }
        }
        self.filled(uses, empty, best);
    }

    fn node(&self, used: Use) -> Expr {
        match used.kind {
            Kind::FieldSet | Kind::IndexSet => self.tree.expr(used.node),
            _ => Expr::Nil,
        }
    }

    /// `getmetatable(Public).__index = internal`.
    fn behind_public(&self, uses: &[Use]) -> Option<String> {
        let base = uses.iter().find_map(|used| match used.kind {
            Kind::Stored if self.text(used.text()) == "__index" => match self.tree.expr(used.other) {
                Expr::Field { base, .. } if self.callee(base) == Some(("", "getmetatable")) => Some(base),
                _ => None,
            },
            _ => None,
        })?;
        let &[public] = self.arguments(base) else { return None };
        let (name, _) = self.name(self.local(public)?);
        words::type_like(name).then(|| name.to_owned() + "Internal")
    }

    /// The deepest folder with a plural name that holds all modules of a table.
    fn folder(&self, paths: impl Iterator<Item = Id>) -> String {
        let mut common: Option<Vec<&str>> = None;
        for path in paths {
            let mut folders = Vec::new();
            let mut at = path;
            while let Expr::Field { base, name } = self.tree.expr(at) {
                folders.push(self.text(name));
                at = base;
            }
            folders.reverse();
            folders.pop();
            common = Some(match common {
                None => folders,
                Some(mut shared) => {
                    shared.truncate(shared.iter().zip(&folders).take_while(|(a, b)| a == b).count());
                    shared
                }
            });
        }
        common.unwrap_or_default().into_iter().rev()
            .find(|name| name.len() > 3 && name.ends_with('s') && !name.ends_with("ss") && name.bytes().all(|b| b.is_ascii_alphabetic()))
            .and_then(|name| words::camel(&words::uncapitalized(name))).unwrap_or_else(|| "modules".to_owned())
    }

    /// What a table is filled with, and what is done with it then.
    fn filled(&self, uses: &[Use], empty: bool, best: &mut Best) {
        #[derive(Clone, Copy, PartialEq)]
        enum Fill {
            Word(Word),
            Connection,
            /// Named after what was done to it.
            Changed,
            Unknown,
        }
        let (mut values, mut keys) = (Agreed::Unseen, Agreed::Unseen);
        let (mut fills, mut truths, mut elements, mut looped) = (0, 0, 0, false);
        let mut names: Vec<String> = Vec::new();
        let mut fill = |value: Id| -> Fill {
            let own = match self.local(value) {
                Some(local) => {
                    let named = self.named[local.index()];
                    let own = Own { name: self.pool.str(named.name).to_owned().into(), rank: named.rank, noun: named.noun };
                    Some(own).filter(|own| own.rank > own::TYPE)
                }
                None => own::name(self, value),
            };
            let Some(own) = own.filter(|own| !vague(&own.name)) else { return Fill::Unknown };
            if !own.noun {
                return Fill::Changed;
            }
            if own.name.ends_with("onnection") {
                return Fill::Connection;
            }
            let at = names.iter().position(|name| *name == own.name).unwrap_or_else(|| {
                names.push(own.name.into_owned());
                names.len() - 1
            });
            Fill::Word(Word(at as u32))
        };
        for used in uses {
            let (value, key) = match (used.kind, used.slot) {
                (Kind::IndexSet, _) if used.other != NONE => {
                    let Expr::Index { key, .. } = self.tree.expr(used.node) else { continue };
                    (used.other, Some(key))
                }
                (Kind::Argument, 0) if self.callee(used.node) == Some(("table", "insert")) => {
                    let arguments = self.arguments(used.node);
                    let Some(&value) = arguments.last().filter(|_| arguments.len() > 1) else { continue };
                    (value, None)
                }
                _ => continue,
            };
            fills += 1;
            looped |= used.has(LOOP);
            if self.bare(value) == Expr::Nil {
                fills -= 1;
                continue;
            }
            truths += u32::from(self.bare(value) == Expr::True);
            let made = matches!(self.bare(value), Expr::Call { .. }) && matches!(self.callee(value), Some((_, "createElement")));
            elements += if made { 1 + u32::from(used.has(LOOP)) } else { 0 };
            values.note(fill(value));
            if let Some(key) = key {
                // `list[#list + 1] = value` has no keys.
                let next = matches!(self.bare(key), Expr::Binary { left, .. } if matches!(self.bare(left), Expr::Unary { op: Unary::Length, .. }));
                if !next {
                    keys.note(fill(key));
                }
            }
        }
        if fills == 0 {
            return;
        }
        let word = |fill: Agreed<Fill>| match fill {
            Agreed::On(Fill::Word(Word(at))) => Some(names[at as usize].as_str()),
            _ => None,
        };
        if elements >= 2 {
            best.offer("children", 48);
        }
        if values == Agreed::On(Fill::Connection) {
            best.offer("connections", 52);
        }
        if truths == fills {
            match word(keys) {
                Some(key) => best.offer(key.to_owned() + "Set", 44),
                None => best.offer("set", 32),
            }
        } else if let Some(value) = word(values) && let Some(many) = words::plural(value) {
            match word(keys).filter(|key| !many.to_ascii_lowercase().ends_with(&key.to_ascii_lowercase())) {
                Some(key) => best.offer(format!("{many}By{}", words::capitalized(key)), 53),
                None => best.offer(many, 52),
            }
        } else if matches!(values, Agreed::On(Fill::Changed)) {
            best.offer("values", 30);
        }
        if looped && uses.iter().any(|used| used.kind == Kind::Returned && !used.has(THROUGH)) {
            best.offer("result", 33);
        }
        if empty && !uses.iter().any(|used| matches!(used.kind, Kind::Field | Kind::FieldSet)) && uses.iter().any(|used| used.kind == Kind::Index) {
            if uses.iter().any(|used| used.kind == Kind::Length) {
                best.offer("entries", 27);
            } else if uses.iter().any(|used| used.kind == Kind::Iterated || used.kind == Kind::Argument && matches!(self.callee(used.node), Some(("", "pairs")))) {
                best.offer("valuesByKey", 27);
            }
        }
    }
}

/// A name that says nothing of the things in a table.
fn vague(name: &str) -> bool {
    words::generated(name) || super::weak(name) || matches!(name, "_" | "i" | "j" | "k" | "n" | "x" | "y" | "fn" | "key" | "values" | "item"
        | "self" | "v" | "len" | "count")
}
