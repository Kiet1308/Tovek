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
use crate::engine::tree::{Binary, Expr, FnId, Id, Item, Key, Local, NONE, Stmt, Text, Unary};

/// Only the same source of time can tell how long something took.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Clock {
    Tick,
    Time,
    Process,
    Calendar,
    Server,
}

/// How a variable goes on from its own value.
enum Step {
    /// `x + value` or `x - value`.
    Add(Id),
    Sub(Id),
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
        if let Agreed::On(Some(title)) = binding.title
            && let Some(name) = words::of_title(self.text(title))
        {
            best.offer(name, 75);
        }
        if only != NONE {
            self.one_value(local, only, best);
        }
        if binding.stores > 1 || only != NONE && self.is_constant(only) {
            self.changes(local, best);
        }
        if best.rank() == 0
            && binding.stores != 0
            && self.stores(local).all(|store| !store.has(RESULT) && self.is_truth(store.node, 0))
        {
            best.offer("flag", 19);
        }
        if best.rank() < 61
            && let Some(clock) = self.clock_in(local, 0)
        {
            // Read once and subtracted, it is when something started; read
            // again, when something last happened.
            if binding.stores > 1 {
                best.offer("lastTime", 61);
            } else if self.census.uses(local).iter().any(|used| {
                used.kind == Kind::Operand
                    && used.slot == 1
                    && matches!(self.tree.expr(used.node), Expr::Binary { op: Binary::Sub, left, .. }
                        if self.clock(left, 0) == Some(clock))
            }) {
                best.offer("startTime", 61);
            }
        }
    }

    /// Whether a value is true or false, whatever is in it.
    fn is_truth(&self, value: Id, depth: u32) -> bool {
        match self.bare(value) {
            Expr::True | Expr::False | Expr::Unary { op: Unary::Not, .. } => true,
            Expr::Binary { op, .. } => op < Binary::Concat,
            Expr::And(list) | Expr::Or(list) if depth < 8 => {
                self.tree.list(list).iter().all(|&value| self.is_truth(value, depth + 1))
            }
            _ => false,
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
        let (mut sources, mut nameless, mut compared, mut truths) = (0, false, false, 0);
        let mut copied = Agreed::Unseen;
        for store in self.stores(local) {
            if store.kind == Kind::Update || self.bare(store.node) == Expr::Nil {
                continue;
            }
            let own = if store.has(RESULT) {
                self.result(store)
            } else if self.is_constant(store.node) || self.step(local, store).is_some() {
                truths += u32::from(self.bare(store.node) == Expr::True);
                continue;
            } else if let Some(source) = self.local(store.node) {
                // Kept aside and put back.
                if self.local(self.census.bindings[source.index()].only) != Some(local) {
                    let known = self.name(source).1 != 0;
                    copied.note(known.then(|| self.named[source.index()].name));
                }
                continue;
            } else {
                match self.is(store.node) {
                    // `zero = class.zero`, then something else: the key names
                    // the constant, not the variable, but for its type.
                    Is::Field { base, key } if own::starts(key) => own::constructed(self, base),
                    // A hash that is kept in range is no remainder.
                    Is::Binary(Binary::Mod, ..) => None,
                    _ => own::name(self, store.node),
                }
            };
            sources += 1;
            compared |= matches!(self.is(store.node), Is::Binary(Binary::Equal, ..));
            match (own, &mut found) {
                (None, _) => nameless = true,
                (Some(own), None) => found = Some(own),
                (Some(own), Some(seen)) => *seen = own::either(seen.clone(), own)?,
            }
        }
        // What other variables put in only bears it out.
        let borne_out = match copied {
            Agreed::Unseen => true,
            Agreed::On(name) => name.is_some_and(|name| found.as_ref().is_some_and(|own| own.name == self.pool.str(name))),
            Agreed::Not => false,
        };
        // True for `Touch` as well, it is no `isMouseButton1`.
        found.filter(|_| borne_out && (sources == 1 || !nameless) && !(compared && truths != 0))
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
            other
                .strip_prefix("set")
                .filter(|rest| rest.starts_with(|c: char| c == '_' || c.is_ascii_uppercase()) && *rest != "State")
                .and_then(words::camel)
        } else {
            Some(other)
                .filter(|other| rank >= super::SETTLED && *other != "state")
                .and_then(|state| words::kept(&words::joined("set", state)))
        };
        // Open to what the next round knows of the other one.
        Some(name.map_or(Own { rank: own::MEANINGFUL - 1, ..own }, |name| Own {
            name: name.into(),
            rank: 95,
            noun: true,
        }))
    }

    /// What the one value of a variable is worth beside its own name.
    fn one_value(&self, local: Local, value: Id, best: &mut Best) {
        let uses = self.census.uses(local);
        if best.rank() < 46
            && let Some(unit) = self.unit_of_time(value)
        {
            best.offer(unit, 46);
        }
        match self.bare(value) {
            Expr::Table { items } => self.table(local, value, items.is_empty(), best),
            Expr::Call { .. } => match self.callee(value) {
                Some(("", "setmetatable")) => {
                    if self.census.bindings[local.index()].function != 0
                        && uses.iter().any(|used| used.kind == Kind::Returned)
                    {
                        best.offer("self", 59);
                    }
                }
                Some(("table", "freeze"))
                    if let Expr::Table { items } = self.bare(self.arguments(value)[0])
                        && let [item] = &self.tree.items[items.range()]
                        && matches!(item.key, Key::Name(name) if self.text(name) == "__index") =>
                {
                    best.offer("METATABLE", 92)
                }
                Some(("string", "format") | ("table", "concat")) => self.message(uses, best),
                Some((_, "useMemo")) if let Expr::Function(function) = self.bare(self.arguments(value)[0]) => {
                    best.own(self.remembered(function));
                }
                Some(("table", "create")) => self.filled(uses, &[], best),
                _ => {}
            },
            Expr::Binary { op: Binary::Concat, .. } => self.message(uses, best),
            Expr::Method { name, .. } if self.text(name) == "format" => self.message(uses, best),
            Expr::Binary { op: Binary::Div, left, right } if self.counts_up_to(left, right) => best.offer("fraction", 29),
            // `now - lastTime`.
            Expr::Binary { op: Binary::Sub, left, right } => {
                if let Some(clock) = self.clock(left, 0)
                    && let Some(base) = self.local(right)
                    && self.clock_in(base, 0) == Some(clock)
                {
                    best.offer("elapsed", 61);
                }
            }
            Expr::Field { base, name } => {
                let folders = std::iter::successors(Some(value), |&id| match self.tree.expr(id) {
                    Expr::Field { base, name } if self.text(name) == "Parent" => Some(base),
                    _ => None,
                })
                .last();
                let far = self.text(name) == "Parent" && matches!(self.tree.expr(base), Expr::Field { .. });
                if far
                    && folders.is_some_and(|root| self.is(root) == Is::Global("script"))
                    && uses.iter().filter(|used| used.kind == Kind::Imports).count() >= 2
                {
                    best.offer("Package", 92);
                }
                self.member_of_module(local, base, name, best);
            }
            Expr::Local(source) => {
                let store = self.stores(local).find(|store| self.local(store.node) == Some(source));
                let (name, rank) = self.name(source);
                if let Some(store) = store.filter(|store| !store.has(DECLARED)) {
                    self.copies(local, source, store.has(BREAKS) && store.has(LOOP), best);
                } else if rank != 0 && !matches!(name, "_" | "self") && self.census.bindings[source.index()].stores == 1
                {
                    best.offer(name.to_owned(), rank.min(60) - 1);
                }
            }
            _ => {}
        }
    }

    /// `useMemo(function() return x.y end)` is what the function returns.
    fn remembered(&self, function: FnId) -> Option<Own> {
        let mut said = Agreed::Unseen;
        for &(_, values) in self.census.returns(function) {
            let &[value] = self.tree.list(values) else { continue };
            if self.bare(value) != Expr::Nil {
                let named = self.local(value).map(|local| self.name(local)).filter(|name| name.1 != 0);
                said.note(match named {
                    Some((name, rank)) => Some((name.to_owned(), rank)),
                    None => own::name(self, value).filter(|own| own.noun).map(|own| (own.name.into_owned(), own.rank)),
                });
            }
        }
        let (name, rank) = said.on().flatten().filter(|(name, _)| !vague(name) && name != "result")?;
        Some(Own { name: name.into(), rank: rank.min(50), noun: true })
    }

    /// `i / count` in `for i = 1, count do`.
    fn counts_up_to(&self, part: Id, whole: Id) -> bool {
        let Some(counter) = self.local(part) else { return false };
        let Home::Counter(statement) = self.census.bindings[counter.index()].home else { return false };
        let Stmt::Count { to, .. } = self.tree.stmts[statement as usize] else { return false };
        match (self.bare(to), self.bare(whole)) {
            (Expr::Number(to), Expr::Number(whole)) => to == whole,
            (Expr::Local(to), Expr::Local(whole)) => to == whole,
            _ => false,
        }
    }

    /// The hours, minutes and so on of a time that is taken apart. Sixty may
    /// divide anything, so there it needs both the quotient and the rest.
    fn unit_of_time(&self, mut value: Id) -> Option<&'static str> {
        if !matches!(self.tree.expr(value), Expr::Binary { .. } | Expr::Call { count: 1, .. }) {
            return None;
        }
        while let Some(("math", "floor" | "round" | "ceil")) = self.callee(value) {
            value = *self.arguments(value).first()?;
        }
        let by = |value: Id| match self.bare(value) {
            Expr::Binary { op: op @ (Binary::Div | Binary::IDiv | Binary::Mod), left, right } => match self.bare(right) {
                Expr::Number(number) => Some((op == Binary::Mod, left, number)),
                _ => None,
            },
            _ => None,
        };
        let whole = |mut value: Id| {
            while let Some(("math", "floor")) = self.callee(value) {
                value = *self.arguments(value).first()?;
            }
            Some(value)
        };
        match by(value)? {
            (false, _, 86400.0) => Some("days"),
            (false, _, 3600.0) => Some("hours"),
            (true, of, 24.0) if matches!(by(whole(of)?), Some((false, _, 3600.0))) => Some("hours"),
            (true, of, 60.0) if matches!(by(whole(of)?), Some((false, _, 60.0))) => Some("minutes"),
            (false, of, 60.0) if matches!(by(of), Some((true, _, 3600.0))) => Some("minutes"),
            (rest, of, 60.0) => {
                let time = self.local(of)?;
                let split = self.census.uses(time).iter().filter(|used| used.kind == Kind::Operand).any(|used| {
                    match by(used.node) {
                        Some((false, _, number)) => rest && (number == 60.0 || number == 3600.0),
                        Some((true, _, number)) => !rest && number == 60.0,
                        None => false,
                    }
                });
                split.then_some(if rest { "seconds" } else { "minutes" })
            }
            _ => None,
        }
    }

    /// `local New = Fusion.New`: a field of a loaded module keeps its spelling
    /// in the head of a script.
    fn member_of_module(&self, local: Local, base: Id, name: Text, best: &mut Best) {
        let name = self.text(name);
        let module = self.local(base).map_or(base, |module| self.census.bindings[module.index()].only);
        if name.starts_with(words::upper)
            && self.census.bindings[local.index()].home == (Home::Local { top: true })
            && module != NONE
            && own::loads(self, module)
            && let Some(name) = words::kept(name)
        {
            best.offer(name, 75);
        }
    }

    /// Text that is made to be shown is a message.
    fn message(&self, uses: &[Use], best: &mut Best) {
        if uses.iter().any(|used| {
            used.kind == Kind::Argument
                && used.slot == 0
                && matches!(self.callee(used.node), Some(("", "error" | "warn" | "print")))
        }) {
            best.offer("message", 62);
        }
    }

    // ---- roles of variables that change

    /// `x + 1` for `x`, and so on: how a store goes on from the old value.
    fn step(&self, local: Local, store: Use) -> Option<Step> {
        let is = |id: Id| self.local(id) == Some(local);
        let binary = |op, left: bool, other| match op {
            Binary::Add => Step::Add(other),
            Binary::Sub if left => Step::Sub(other),
            Binary::Concat if left => Step::Concat,
            _ => Step::Same,
        };
        if store.kind == Kind::Update {
            let op = [Binary::Add, Binary::Sub, Binary::Concat].into_iter().find(|&op| op as u8 == store.slot);
            return Some(binary(op.unwrap_or(Binary::Mul), true, store.node));
        }
        match self.bare(store.node) {
            Expr::Binary { op, left, right } if op >= Binary::Concat => {
                if is(left) {
                    Some(binary(op, true, right))
                } else if is(right) {
                    Some(binary(op, false, left))
                } else {
                    None
                }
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
        let (mut debits, mut taken, mut joins, mut others) = (0, 0, 0, 0);
        let mut extreme = Agreed::Unseen;
        let mut noun: Agreed<Option<String>> = Agreed::Unseen;
        let (mut numbers, mut strings, mut zeros) = (0, 0, 0);
        let (mut truths, mut falses, mut found) = (0, 0, 0);
        let mut copied: Agreed<Local> = Agreed::Unseen;
        let (mut copies, mut searched) = (0, false);
        for store in self.stores(local) {
            if store.kind == Kind::Set && self.bare(store.node) == Expr::Nil {
                continue;
            }
            match self.step(local, store).filter(|_| !store.has(RESULT)) {
                Some(Step::Add(value)) if self.bare(value) == Expr::Number(1.0) => units += 1,
                Some(Step::Add(value)) => sums.push(value),
                Some(Step::Sub(value)) => {
                    debits += 1;
                    taken += u32::from(self.bare(value) == Expr::Number(1.0));
                }
                Some(Step::Concat) => joins += 1,
                Some(Step::Extreme(kind, value)) if !self.is_constant(value) => {
                    extreme.note(kind);
                    noun.note(match self.local(value) {
                        Some(source) => Some(self.name(source))
                            .filter(|&(name, rank)| rank != 0 && !vague(name))
                            .map(|(name, _)| name.to_owned()),
                        None => own::name(self, value).map(|own| own.name.into_owned()),
                    });
                }
                Some(_) => others += 1,
                None => match self.bare(store.node) {
                    _ if store.has(RESULT) => others += 1,
                    Expr::Number(_) | Expr::Unary { op: Unary::Length, .. } => numbers += 1,
                    Expr::Unary { op: Unary::Minus, value } if self.is_constant(value) || self.is_huge(value) => {
                        numbers += 1
                    }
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
        if debits != 0 && debits == taken && added == 0 && only(units + debits + numbers) {
            best.offer("count", 46);
        } else if units + added != 0 && only(units + added + debits + numbers + zeros) {
            if let Some(place) = self.place(local) {
                best.offer(place, 46);
            } else if sums.is_empty() && debits == 0 {
                let indexes = self.census.uses(local).iter().any(|used| used.kind == Kind::Key);
                // A loop below it that counts is the better `i`.
                let binding = &self.census.bindings[local.index()];
                let counters = &self.census.counters;
                let shared = counters
                    .get(counters.partition_point(|&at| at < binding.visible))
                    .is_some_and(|&at| at < binding.end);
                best.offer(
                    if !indexes {
                        "count"
                    } else if shared {
                        "index"
                    } else {
                        "i"
                    },
                    46,
                );
            } else {
                // What only ever adds the time of a frame is the time gone by.
                let frames = !sums.is_empty()
                    && units == 0
                    && sums.iter().all(|&value| {
                        self.local(value).is_some_and(|value| matches!(self.name(value).0, "dt" | "deltaTime"))
                            || matches!(self.callee(value), Some(("task" | "", "wait")))
                    });
                best.offer(if frames { "elapsed" } else { "sum" }, if zeros != 0 { 61 } else { 40 });
            }
        }
        if joins != 0 && only(joins + strings) {
            best.offer("text", 30);
        }
        if let Some(kind) = extreme.on()
            && others + units + truths + falses + strings + copies + joins == 0
            && sums.is_empty()
        {
            let noun = noun.on().flatten().unwrap_or_else(|| "value".to_owned());
            let name = if noun.to_ascii_lowercase().starts_with(kind) {
                noun
            } else {
                words::joined(kind, &noun)
            };
            best.offer(name, 44);
        }
        if truths + falses != 0 && only(truths + falses) {
            self.flag(local, truths, falses, found, best);
        }
        if copies != 0
            && let Some(source) = copied.on()
            && (only(copies + numbers + strings + truths + falses) || self.measured_against(local, source))
        {
            self.copies(local, source, searched, best);
        }
    }

    fn is_huge(&self, value: Id) -> bool {
        own::member(self, value) == Some(("math", "huge"))
    }

    /// Reads and writes at a place of a buffer or string.
    fn place(&self, local: Local) -> Option<&'static str> {
        self.census
            .uses(local)
            .iter()
            .filter(|used| used.kind == Kind::Argument && used.slot == 1)
            .find_map(|used| match self.callee(used.node)? {
                ("buffer", _) => Some("offset"),
                ("string", "sub" | "byte") => Some("pos"),
                _ => None,
            })
            .or_else(|| {
                self.census.uses(local).iter().find_map(|used| match (used.kind, used.slot) {
                    (Kind::Argument, 2) => match self.callee(used.node)? {
                        ("string", "find") => Some("pos"),
                        _ => None,
                    },
                    (Kind::Argument, 0) => match self.tree.expr(used.node) {
                        Expr::Method { name, .. } if matches!(self.text(name), "sub" | "byte") => Some("pos"),
                        _ => None,
                    },
                    _ => None,
                })
            })
    }

    fn is_zero(&self, value: Id) -> bool {
        match self.bare(value) {
            Expr::Vector(at) => self.tree.vectors[at as usize].iter().all(|part| *part == 0.0),
            Expr::Field { .. } => matches!(own::member(self, value), Some(("Vector3" | "Vector2" | "vector", "zero"))),
            Expr::Call { .. } => {
                matches!(self.callee(value), Some(("Vector3" | "Vector2", "new") | ("vector", "create")))
                    && self.arguments(value).iter().all(|&part| self.bare(part) == Expr::Number(0.0))
            }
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
        if truths != 0
            && let Some(event) = self.event_of(local)
        {
            return best.offer(event, 45);
        }
        // Tested to leave, then set, and cleared later: only one at a time.
        let guard = uses.iter().find(|used| self.guards(**used)).is_some_and(|guard| {
            let later = |truth: Expr| {
                uses.iter()
                    .filter(move |used| used.kind == Kind::Set && used.at > guard.at && self.bare(used.node) == truth)
            };
            later(Expr::True).any(|store| store.function == guard.function) && later(Expr::False).next().is_some()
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
        for store in self.stores(local).filter(|store| self.bare(store.node) == Expr::True) {
            said.note(match self.bare(self.events[store.function as usize]) {
                Expr::Method { object, .. } => match self.is(object) {
                    Is::Field { key, .. } => Some(key),
                    _ => None,
                },
                _ => None,
            });
        }
        said.on().flatten().filter(|event| event.ends_with("ed")).and_then(words::camel)
    }

    /// `(x - last).Magnitude`, or how far `x` is from it in another way.
    fn measured_against(&self, local: Local, source: Local) -> bool {
        self.census.uses(local).iter().any(|used| {
            used.kind == Kind::Operand
                && matches!(self.tree.expr(used.node),
                    Expr::Binary { op: Binary::Sub | Binary::Equal | Binary::NotEqual, left, right }
                        if self.local(left) == Some(source) && self.local(right) == Some(local))
        })
    }

    /// A variable that keeps what another one held: the smallest one a loop
    /// has seen, the last one, or what the loop looked for.
    fn copies(&self, local: Local, source: Local, searched: bool, best: &mut Best) {
        let (mut compared, mut least, mut most) = (false, false, false);
        for used in self.census.uses(local).iter().filter(|used| used.kind == Kind::Operand) {
            let Expr::Binary { op, left, right } = self.tree.expr(used.node) else { continue };
            if self.local(if used.slot == 0 { right } else { left }) != Some(source) {
                continue;
            }
            match op {
                Binary::Equal | Binary::NotEqual => compared = true,
                Binary::Sub if used.slot == 1 => compared = true,
                // `if size < smallest then smallest = size`.
                Binary::Less | Binary::LessEqual => (least, most) = (least || used.slot == 1, most || used.slot == 0),
                Binary::Greater | Binary::GreaterEqual => {
                    (least, most) = (least || used.slot == 0, most || used.slot == 1)
                }
                _ => {}
            }
        }
        // Made in a turn of a loop and kept behind it.
        let outlives = self.census.bindings[source.index()].visible > self.census.bindings[local.index()].visible;
        let kept = self.stores(local).any(|store| store.has(LOOP) && self.local(store.node) == Some(source));
        let (name, rank) = self.name(source);
        let name = match name {
            "k" => "key",
            "i" | "j" => "index",
            _ => name,
        };
        // The one before is told apart from the one there is.
        let same = best.0.as_ref().filter(|own| own.name == name).map(|own| own.rank);
        let noun = Some(name)
            .filter(|name| rank != 0 && !words::generated(name) && !matches!(*name, "_" | "fn" | "n" | "flag"))
            .map(|name| {
                let noun = ["new", "last", "currently", "current"]
                    .iter()
                    .find_map(|word| name.strip_prefix(word).filter(|rest| rest.starts_with(words::upper)));
                if name == "now" { "time".to_owned() } else { words::uncapitalized(noun.unwrap_or(name)) }
            });
        let noun = noun.as_deref();
        // Without a noun it waits for one, and names nothing else.
        let mut keeps = |word: &str| {
            best.own(Some(Own {
                name: words::joined(word, noun.unwrap_or("value")).into(),
                rank: same.map_or(if noun.is_some() { 45 } else { 44 }, |rank| rank.saturating_add(1)),
                noun: noun.is_some(),
            }));
        };
        if least != most {
            keeps(if least { "min" } else { "max" });
        } else if compared && !searched {
            keeps(if self.census.bindings[local.index()].stores == 1 { "previous" } else { "last" });
        } else if searched || outlives && kept && noun.is_some() {
            best.offer(noun.map_or("found".into(), |noun| words::joined("found", noun)), 35);
        } else if let Some(noun) = noun.filter(|noun| !vague(noun) && !words::participle(noun))
            && self.census.bindings[source.index()].function != self.census.bindings[local.index()].function
        {
            // Kept outside of the function that was told.
            best.offer(words::joined("current", noun), 36);
        }
    }

    // ---- times

    pub(super) fn clock(&self, value: Id, depth: u32) -> Option<Clock> {
        match self.bare(value) {
            Expr::Call { count: 0, .. } => match self.callee(value)? {
                ("", "tick") => Some(Clock::Tick),
                ("", "time") => Some(Clock::Time),
                ("os", "clock") => Some(Clock::Process),
                ("os", "time") => Some(Clock::Calendar),
                _ => None,
            },
            Expr::Method { name, .. } if self.text(name) == "GetServerTimeNow" => Some(Clock::Server),
            Expr::Local(local) if depth < 64 => self.clock_in(local, depth + 1),
            _ => None,
        }
    }

    /// The clock all times in a variable are read from. A number or `false` in
    /// it stands for never.
    fn clock_in(&self, local: Local, depth: u32) -> Option<Clock> {
        let known = &self.clocks[local.index()];
        if let Some(clock) = known.get() {
            return clock;
        }
        // One that is asked for on the way to itself has none.
        known.set(Some(None));
        let clock = self.clock_of_stores(local, depth);
        known.set(Some(clock));
        clock
    }

    fn clock_of_stores(&self, local: Local, depth: u32) -> Option<Clock> {
        if !matches!(self.census.bindings[local.index()].home, Home::Local { .. }) {
            return None;
        }
        let mut clock = Agreed::Unseen;
        for store in self.stores(local) {
            if store.kind == Kind::Update || store.has(RESULT) {
                return None;
            }
            if !matches!(self.bare(store.node), Expr::Nil | Expr::False | Expr::Number(_)) {
                clock.note(self.clock(store.node, depth)?);
            }
        }
        clock.on()
    }

    // ---- tables

    fn table(&self, local: Local, table: Id, empty: bool, best: &mut Best) {
        let uses = self.census.uses(local);
        let Expr::Table { items } = self.bare(table) else { return };
        let items = &self.tree.items[items.range()];
        // `ClassName = "Maid"`, `Name = "Sword"`, in the literal or stored later.
        let (mut class, mut name, mut dynamic) = (Agreed::Unseen, Agreed::Unseen, false);
        let mut told = |key: &str, value: Id| {
            let text = self.string(value);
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
            match used.kind {
                Kind::FieldSet if let Expr::Field { name, .. } = self.tree.expr(used.node) => {
                    told(self.text(name), used.other);
                }
                Kind::IndexSet => dynamic = true,
                _ => {}
            }
        }
        let function = |value: Id| matches!(self.bare(value), Expr::Function(_));
        let functions = items.iter().any(|item| function(item.value))
            || uses.iter().any(|used| used.kind == Kind::FieldSet && function(used.other));
        if let Some(Some(class)) = class.on() {
            // Without functions it is a record of one, not the class.
            if let Some(name) = if functions { Some(class.to_owned()) } else { words::one_of(class) } {
                best.offer(name, 92);
            }
        }
        if let Some(Some(name)) = name.on()
            && !dynamic
        {
            best.offer(name, 75);
        }
        // The object of a constructor: it gets its class and is returned.
        let returned = uses.iter().any(|used| used.kind == Kind::Returned);
        if self.census.bindings[local.index()].function != 0
            && uses.iter().any(|used| {
                used.kind == Kind::Argument
                    && used.slot == 0
                    && (returned || used.has(THROUGH))
                    && self.callee(used.node) == Some(("", "setmetatable"))
            })
        {
            best.offer("self", 59);
        }
        // `{ __mode = "k" }` is a metatable and no class.
        if functions && self.is_class(local)
            || empty && (self.is_class(local) || uses.iter().any(|used| used.kind == Kind::Receiver))
        {
            best.offer("class", 34);
        }
        if functions {
            // `return { Penalty = class }`.
            let mut stored =
                uses.iter().filter(|used| used.kind == Kind::Stored && self.text(used.text()) != "__index");
            if let Some(used) = stored.next()
                && stored.next().is_none()
                && words::type_like(self.text(used.text()))
            {
                best.offer(self.text(used.text()).to_owned(), 97);
            }
        }
        self.filled(uses, items, best);
    }

    /// What a table is filled with, and what is done with it then.
    fn filled(&self, uses: &[Use], items: &[Item], best: &mut Best) {
        let empty = items.is_empty();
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
        let fill = |value: Id, names: &mut Vec<String>| -> Fill {
            let own = match self.local(value) {
                Some(local) => {
                    let (name, rank) = self.name(local);
                    let own = Own { name: name.to_owned().into(), rank, noun: self.named[local.index()].noun };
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
        // `red` and `lightRed` are both red.
        let note = |said: &mut Agreed<Fill>, value: Id, names: &mut Vec<String>| {
            let fill = fill(value, names);
            if let (Agreed::On(Fill::Word(seen)), Fill::Word(other)) = (*said, fill)
                && seen != other
                && let Some(end) = words::shared_end(&names[seen.0 as usize], &names[other.0 as usize])
            {
                names.push(end);
                *said = Agreed::On(Fill::Word(Word(names.len() as u32 - 1)));
            } else {
                said.note(fill);
            }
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
            looped |= used.has(LOOP);
            if self.bare(value) == Expr::Nil {
                continue;
            }
            fills += 1;
            truths += u32::from(self.bare(value) == Expr::True);
            let made = matches!(self.bare(value), Expr::Call { .. })
                && matches!(self.callee(value), Some((_, "createElement")));
            elements += if made { 1 + u32::from(used.has(LOOP)) } else { 0 };
            // Once two have different names the rest does not count.
            if values != Agreed::Not {
                note(&mut values, value, &mut names);
            }
            if let Some(key) = key
                && keys != Agreed::Not
            {
                // `list[#list + 1] = value` has no keys.
                let next = matches!(self.bare(key), Expr::Binary { left, .. }
                    if matches!(self.bare(left), Expr::Unary { op: Unary::Length, .. }));
                if !next {
                    note(&mut keys, key, &mut names);
                }
            }
        }
        if fills == 0 {
            // `{ Red = gradients.RedGradient, Blue = gradients.BlueGradient }`.
            for item in items {
                note(&mut values, item.value, &mut names);
                if values == Agreed::Not {
                    return;
                }
            }
            if items.len() > 1
                && let Agreed::On(Fill::Word(Word(at))) = values
                && let Some(many) = words::many(&names[at as usize])
            {
                best.offer(many, 34);
            }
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
            best.offer("connections", 47);
        }
        if truths == fills {
            match word(keys) {
                Some(key) => best.offer(key.to_owned() + "Set", 44),
                None => best.offer("set", 32),
            }
        } else if let Some(value) = word(values)
            && let Some(many) = words::many(value)
        {
            match word(keys)
                .filter(|&key| key != value && !many.to_ascii_lowercase().ends_with(&key.to_ascii_lowercase()))
            {
                Some(key) => best.offer(format!("{many}By{}", words::capitalized(key)), 47),
                None => best.offer(many, 47),
            }
        } else if matches!(values, Agreed::On(Fill::Changed)) {
            best.offer("values", 30);
        }
        if looped && uses.iter().any(|used| used.kind == Kind::Returned && !used.has(THROUGH)) {
            best.offer("result", 33);
        }
        if empty
            && !uses.iter().any(|used| matches!(used.kind, Kind::Field | Kind::FieldSet))
            && uses.iter().any(|used| used.kind == Kind::Index)
        {
            if uses.iter().any(|used| used.kind == Kind::Length) {
                best.offer("entries", 27);
            } else if uses.iter().any(|used| {
                used.kind == Kind::Iterated
                    || used.kind == Kind::Argument && matches!(self.callee(used.node), Some(("", "pairs")))
            }) {
                best.offer("valuesByKey", 27);
            }
        }
    }
}

/// A name that says nothing of the things in a table.
pub(super) fn vague(name: &str) -> bool {
    words::generated(name)
        || super::weak(name)
        || matches!(
            name,
            "_" | "i" | "j" | "k" | "n" | "x" | "y" | "fn" | "key" | "values" | "item" | "self" | "v" | "len" | "count"
        )
}
