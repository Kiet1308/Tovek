//! What the values stored in a variable say together. One value names its
//! variable; several do only if they agree. A variable that is changed on its
//! way has a role instead: it counts, sums, keeps a time, a last value or what
//! a search found. A table is named by what is put into it.

use super::{
    Agreed, Best, Namer, SETTLED,
    learned::HOW_MADE,
    own::{self, Is, Values},
    pool::{CAPITALIZED, GENERATED, Own, Pool, Word},
    uses::{self, BREAKS, DECLARED, Home, Kind, LOOP, NEGATED, RESULT, THROUGH, Use, any},
    vocabulary as w, words,
};
use crate::engine::tree::{Binary, Expr, FnId, Id, Item, Key, List, Local, NONE, Stmt, Unary};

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
pub(super) enum Step {
    /// `x + value` or `x - value`.
    Add(Id),
    Sub(Id),
    Concat,
    /// `math.max(x, value)`.
    Extreme(Word, Id),
    /// Anything else made of itself: it stays what it is.
    Same,
}

/// Of the stores and the reads of one variable that all are held against all of
/// another so many are looked at.
const FEW: usize = 8;

impl Namer<'_> {
    pub(super) fn stored(&mut self, local: Local, best: &mut Best) {
        let binding = self.binding(local);
        let only = binding.only;
        best.own(self.agreed(local));
        // `frame.Name = "Left"`, and nothing else.
        if binding.has(any(&[Kind::FieldSet]))
            && let Some(title) = self.title(local)
            && let Some(name) = words::of_title(self.pool.str(title))
        {
            best.offer(self.pool.word(&name), 75);
        }
        if only != NONE {
            self.one_value(local, only, best);
        } else if let Some(table) = self.cleared(local) {
            self.table(local, table, true, best);
        }
        if binding.stores > 1 || only != NONE && self.is_constant(only) {
            self.changes(local, best);
        }
        if best.rank() == 0
            && binding.stores > 1
            && let Some(name) = self.starts_as(local)
        {
            best.own(Some(Own { name, rank: 24, noun: false }));
        }
        if best.rank() == 0 && !binding.has_other_than(any(&[Kind::Set, Kind::Tested])) && binding.has(any(&[Kind::Tested])) {
            // `local ok, text = load() if ok then`.
            let mut stores = self.stores(local);
            let several = |used: Use| {
                used.has(RESULT)
                    && used.slot == 0
                    && matches!(self.tree.stmts[used.other.index()], Stmt::Declare { names, .. } if names.len > 1)
            };
            if stores.next().is_some_and(several) && stores.next().is_none() {
                best.offer(w::success, 33);
            }
        }
        // `local success, result = load()`
        if best.rank() == 0
            && only == NONE
            && binding.stores == 1
            && let Some(&store) = self.census.uses(local).iter().find(|used| used.writes())
            && store.has(RESULT)
            && store.slot == 1
            && let Stmt::Declare { names, .. } = self.tree.stmts[store.other.index()]
            && let &[first, _] = &self.tree.bindings[names.range()]
            && self.name(first).0 == w::success
        {
            best.offer(w::result, 12);
        }
        if best.rank() == 0
            && binding.stores != 0
            && self.stores(local).all(|store| !store.has(RESULT) && self.is_truth(store.node, 0))
        {
            best.offer(w::flag, 19);
        }
        if best.rank() < 61
            && (binding.stores > 1 || binding.has(any(&[Kind::Operand])))
            && (only == NONE || matches!(self.tree.expr(only), Expr::Call { count: 0, .. } | Expr::Method { .. } | Expr::Local(_)))
            && let Some(clock) = self.clock_in(local, 0)
        {
            // Read once and subtracted, it is when something started; read
            // again, when something last happened.
            if binding.stores > 1 {
                best.offer(w::lastTime, 61);
            } else if self.census.uses(local).iter().any(|used| {
                used.kind == Kind::Operand
                    && used.slot == 1
                    && matches!(self.tree.expr(used.node), Expr::Binary { op: Binary::Sub, left, .. }
                        if self.clock(left, 0) == Some(clock))
            }) {
                best.offer(w::startTime, 61);
            }
        }
    }

    /// `{}`, if that is all a variable ever holds: a table that is thrown away
    /// to clear it is still one, and so is one that two variables exchange.
    fn cleared(&self, local: Local) -> Option<Id> {
        let mut stores = self.stores(local).filter(|store| store.kind != Kind::Set || self.bare(store.node) != Expr::Nil);
        let empty = |store: Use| {
            store.kind == Kind::Set && matches!(self.bare(store.node), Expr::Table { items } if items.is_empty())
        };
        let first = stores.next().filter(|&store| empty(store))?;
        let table = |store: Use| {
            empty(store) || self.local(store.node).is_some_and(|other| self.stores(other).next().is_some_and(empty))
        };
        stores.all(table).then_some(first.node)
    }

    /// The literal all stores into its field `Name` give it.
    fn title(&mut self, local: Local) -> Option<Word> {
        let mut title = Agreed::Unseen;
        let source = self.source;
        let named = |used: &&Use| used.kind == Kind::FieldSet && source.bytes(used.name) == b"Name";
        for used in self.census.uses(local).iter().filter(named) {
            title.note(self.literal(used.other));
        }
        title.on()?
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

    fn stores(&self, local: Local) -> impl Iterator<Item = Use> + use<'_> {
        self.census.uses(local).iter().copied().filter(|used| used.writes())
    }

    pub(super) fn is_constant(&self, value: Id) -> bool {
        matches!(self.bare(value), Expr::True | Expr::False | Expr::Number(_) | Expr::String(_) | Expr::Integer(_))
    }

    /// The name all values of a variable give it. `nil` and a change of its own
    /// value say nothing, a literal is where it starts. Any other value without
    /// a name could be anything, unless it is the only one.
    fn agreed(&mut self, local: Local) -> Option<Own> {
        let only = self.binding(local).only;
        if only != NONE {
            return own::name(self, only);
        }
        let mut found: Option<Own> = None;
        let (mut sources, mut nameless, mut compared, mut truths) = (0, false, false, 0);
        let mut copied = Agreed::Unseen;
        for &store in self.census.uses(local).iter().filter(|used| used.kind == Kind::Set) {
            if self.bare(store.node) == Expr::Nil {
                continue;
            }
            let own = if store.has(RESULT) {
                self.result(store)
            } else if self.is_constant(store.node) || self.step(local, store).is_some() {
                truths += u32::from(self.bare(store.node) == Expr::True);
                continue;
            } else if let Some(source) = self.local(store.node) {
                // Kept aside and put back.
                if self.local(self.binding(source).only) != Some(local) {
                    let (name, rank) = self.name(source);
                    copied.note((rank > HOW_MADE).then_some(name));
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
            // What stands in for a thing that is not there, and where a vector
            // starts that is something with a name later.
            if own.is_none() && self.is(store.node) == Is::Table || store.has(DECLARED) && self.is_zero(store.node) {
                continue;
            }
            sources += 1;
            compared |= matches!(self.is(store.node), Is::Binary(Binary::Equal, ..));
            match (own, found) {
                (None, _) => nameless = true,
                (Some(own), None) => found = Some(own),
                (Some(own), Some(seen)) => found = Some(own::either(self.pool, seen, own)?),
            }
        }
        // What other variables put in only bears it out.
        let borne_out = match copied {
            Agreed::Unseen => true,
            Agreed::On(name) => name.is_some_and(|name| found.is_some_and(|own| own.name == name)),
            Agreed::Not => false,
        };
        // True for `Touch` as well, it is no `isMouseButton1`.
        found.filter(|_| borne_out && (sources == 1 || !nameless) && !(compared && truths != 0))
    }

    /// One of several results of a call.
    fn result(&mut self, store: Use) -> Option<Own> {
        let own = own::result(self, store.node, store.slot.into())?;
        if !matches!(own.name, w::state | w::setState) {
            return Some(own);
        }
        // `count` goes with `setCount`.
        let Stmt::Declare { names, .. } = self.tree.stmts[store.other.index()] else { return Some(own) };
        let pair = &self.tree.bindings[names.range()];
        let (other, rank) = self.name(*pair.get(1 - usize::from(store.slot))?);
        let text = self.pool.str(other);
        let name = if store.slot == 0 {
            let set = |rest: &&str| rest.starts_with(|c: char| c == '_' || c.is_ascii_uppercase()) && *rest != "State";
            text.strip_prefix("set").filter(set).and_then(words::camel)
        } else if rank >= super::SETTLED && other != w::state {
            words::kept(&words::joined("set", text))
        } else {
            None
        };
        // Open to what the next round knows of the other one.
        Some(match name {
            None => Own { rank: own::MEANINGFUL - 1, ..own },
            Some(name) => Own::new(self.pool.word(&name), 95),
        })
    }

    /// What the one value of a variable is worth beside its own name.
    fn one_value(&mut self, local: Local, value: Id, best: &mut Best) {
        let binding = self.binding(local);
        let uses = self.census.uses(local);
        if best.rank() < 46
            && let Some(unit) = self.unit_of_time(value)
        {
            best.offer(unit, 46);
        }
        if best.own.is_some_and(|own| own.name == w::color)
            && let Some((w::Color3, kind @ (w::new | w::fromRGB))) = self.callee(value)
            && let Some(color) = self.plain_color(value, if kind == w::new { 1.0 } else { 255.0 })
        {
            best.offer(color, best.rank() + 1);
        }
        match self.bare(value) {
            Expr::Table { items } => self.table(local, value, items.is_empty(), best),
            // What is named for the function that made it is none of these.
            Expr::Call { callee, .. } if best.rank() != 60 || self.frozen(callee) => match self.callee(value) {
                Some((w::NOTHING, w::setmetatable)) => {
                    let function = |used: &Use| used.kind == Kind::FieldSet && matches!(self.bare(used.other), Expr::Function(_));
                    if binding.function != 0 && binding.has(any(&[Kind::Returned])) {
                        best.offer(w::SELF, 59);
                    } else if uses.iter().any(function) {
                        // It takes from another one.
                        best.offer(w::class, 59);
                        self.exported(uses, best);
                    }
                }
                Some((w::table, w::freeze))
                    if let Some(&frozen) = self.arguments(value).first()
                        && let Expr::Table { items } = self.bare(frozen)
                        && let [item] = &self.tree.items[items.range()]
                        && let Key::Name(name) = item.key
                        && self.text(name) == w::__index =>
                {
                    best.offer(w::METATABLE, 92)
                }
                Some((w::string, w::format) | (w::table, w::concat)) => self.message(uses, best),
                Some((_, w::useMemo))
                    if let Some(&first) = self.arguments(value).first()
                        && let Expr::Function(function) = self.bare(first) =>
                {
                    let own = self.remembered(function);
                    best.own(own);
                }
                Some((_, w::useCallback)) => best.offer(w::callback, 21),
                Some((w::table, w::create)) => self.filled(local, &[], best),
                Some((w::table, w::freeze))
                    if let Some(&frozen) = self.arguments(value).first()
                        && let Expr::Table { items } = self.bare(frozen) =>
                {
                    self.table(local, frozen, items.is_empty(), best)
                }
                _ => {}
            },
            Expr::Binary { op: Binary::Concat, .. } => self.message(uses, best),
            Expr::Method { name, .. } if self.text(name) == w::format => self.message(uses, best),
            Expr::Binary { op: Binary::Div, left, right } if self.counts_up_to(left, right) => best.offer(w::fraction, 29),
            // `now - lastTime`.
            Expr::Binary { op: Binary::Sub, left, right } => {
                if let Some(clock) = self.clock(left, 0)
                    && let Some(base) = self.local(right)
                    && self.clock_in(base, 0) == Some(clock)
                {
                    best.offer(w::elapsed, 61);
                }
            }
            Expr::Field { base, name } => {
                let name = self.text(name);
                if name == w::Parent && binding.has(any(&[Kind::Imports])) && self.is_package(base, uses) {
                    best.offer(w::Package, 92);
                }
                self.member_of_module(local, base, name, best);
            }
            Expr::Local(source) => {
                let kept = self.stores(local).find(|store| self.local(store.node) == Some(source) && !store.has(DECLARED));
                let (name, rank) = self.name(source);
                if let Some(store) = kept {
                    self.copies(local, source, store.has(BREAKS) && store.has(LOOP), best);
                } else if self.binding(source).has(uses::LATER) && self.copies(local, source, false, best) {
                    // What it held then, as it gets something else now and then.
                } else if self.binding(source).stores <= 1 && rank > HOW_MADE && !matches!(name, w::UNREAD | w::SELF) {
                    // A name that waits for a better one makes no strong one.
                    let most = if self.on.named[source.index()].noun { 60 } else { 36 };
                    best.offer(name, rank.min(most) - 1);
                }
            }
            _ => {}
        }
    }

    /// The word for a color each part of which is there in full or not at all.
    fn plain_color(&self, call: Id, full: f64) -> Option<Word> {
        let mut parts = [false; 3];
        for (part, &value) in parts.iter_mut().zip(self.arguments(call)) {
            *part = match self.bare(value) {
                Expr::Number(0.0) => false,
                Expr::Number(share) if share == full => true,
                _ => return None,
            };
        }
        Some(match parts {
            [false, false, false] => w::black,
            [true, true, true] => w::white,
            [true, false, false] => w::red,
            [false, true, false] => w::green,
            [false, false, true] => w::blue,
            [true, true, false] => w::yellow,
            _ => return None,
        })
    }

    /// `table.freeze`, or a variable that may stand for it.
    fn frozen(&mut self, callee: Id) -> bool {
        match self.tree.expr(callee) {
            Expr::Field { name, .. } => self.text(name) == w::freeze,
            Expr::Local(_) => true,
            _ => false,
        }
    }

    /// `script.Parent.Parent`, where several modules are loaded from.
    fn is_package(&mut self, folder: Id, uses: &[Use]) -> bool {
        let mut root = folder;
        while let Expr::Field { base, name } = self.tree.expr(root)
            && self.text(name) == w::Parent
        {
            root = base;
        }
        matches!(self.tree.expr(folder), Expr::Field { .. })
            && self.global(root) == Some(w::script)
            && uses.iter().filter(|used| used.kind == Kind::Imports).count() >= 2
    }

    /// `useMemo(function() return x.y end)` is what the function returns.
    fn remembered(&mut self, function: FnId) -> Option<Own> {
        let mut said = Agreed::Unseen;
        for &(_, values) in self.census.returns(function) {
            let &[value] = self.tree.list(values) else { continue };
            if self.bare(value) != Expr::Nil {
                let named = self.local(value).map(|local| self.name(local)).filter(|name| name.1 != 0);
                said.note(match named {
                    Some((name, rank)) => Some((name, rank)),
                    None => own::name(self, value).filter(|own| own.noun).map(|own| (own.name, own.rank)),
                });
            }
        }
        let (name, rank) = said.on().flatten().filter(|&(name, _)| !vague(self.pool, name) && name != w::result)?;
        Some(Own::new(name, rank.min(50)))
    }

    /// `i / count` in `for i = 1, count do`.
    fn counts_up_to(&self, part: Id, whole: Id) -> bool {
        let Some(counter) = self.local(part) else { return false };
        let Home::Counter(statement) = self.binding(counter).home else { return false };
        let Stmt::Count { to, .. } = self.tree.stmts[statement as usize] else { return false };
        match (self.bare(to), self.bare(whole)) {
            (Expr::Number(to), Expr::Number(whole)) => to == whole,
            (Expr::Local(to), Expr::Local(whole)) => to == whole,
            _ => false,
        }
    }

    /// The hours, minutes and so on of a time that is taken apart. Sixty may
    /// divide anything, so there it needs both the quotient and the rest.
    fn unit_of_time(&mut self, value: Id) -> Option<Word> {
        if !matches!(self.tree.expr(value), Expr::Binary { .. } | Expr::Call { count: 1, .. }) {
            return None;
        }
        let mut value = value;
        while let Some((w::math, w::floor | w::round | w::ceil)) = self.callee(value) {
            value = *self.arguments(value).first()?;
        }
        let (rest, of, number) = self.quotient(value)?;
        if rest && (number == 24.0 || number == 60.0) {
            let mut whole = of;
            while let Some((w::math, w::floor)) = self.callee(whole) {
                whole = *self.arguments(whole).first()?;
            }
            match self.quotient(whole) {
                Some((false, _, 3600.0)) if number == 24.0 => return Some(w::hours),
                Some((false, _, 60.0)) if number == 60.0 => return Some(w::minutes),
                _ => {}
            }
        }
        let by = |value| self.quotient(value);
        match (rest, of, number) {
            (false, _, 86400.0) => Some(w::days),
            (false, _, 3600.0) => Some(w::hours),
            (false, of, 60.0) if matches!(by(of), Some((true, _, 3600.0))) => Some(w::minutes),
            (rest, of, 60.0) => {
                let time = self.local(of)?;
                let split = self.census.uses(time).iter().filter(|used| used.kind == Kind::Operand).any(|used| {
                    match by(used.node) {
                        Some((false, _, number)) => rest && (number == 60.0 || number == 3600.0),
                        Some((true, _, number)) => !rest && number == 60.0,
                        None => false,
                    }
                });
                split.then_some(if rest { w::seconds } else { w::minutes })
            }
            _ => None,
        }
    }

    /// `x / number` or `x % number`: whether it is the rest, `x` and the number.
    fn quotient(&self, value: Id) -> Option<(bool, Id, f64)> {
        let Expr::Binary { op: op @ (Binary::Div | Binary::IDiv | Binary::Mod), left, right } = self.bare(value) else {
            return None;
        };
        match self.bare(right) {
            Expr::Number(number) => Some((op == Binary::Mod, left, number)),
            _ => None,
        }
    }

    /// `local New = Fusion.New`: a field of a loaded module keeps its spelling
    /// in the head of a script.
    fn member_of_module(&mut self, local: Local, base: Id, name: Word, best: &mut Best) {
        if self.binding(local).home != (Home::Local { top: true }) || !self.pool.is(name, CAPITALIZED) {
            return;
        }
        let module = self.local(base).map_or(base, |module| self.binding(module).only);
        if module != NONE
            && own::loads(self, module)
            && let Some(name) = self.pool.kept(name)
        {
            best.offer(name, 75);
        }
    }

    /// Text that is made to be shown is a message.
    fn message(&mut self, uses: &[Use], best: &mut Best) {
        if uses.iter().any(|used| {
            used.kind == Kind::Argument
                && used.slot == 0
                && matches!(self.callee(used.node), Some((w::NOTHING, w::error | w::warn | w::print)))
        }) {
            best.offer(w::message, 62);
        }
    }

    // ---- roles of variables that change

    /// `x + 1` for `x`, and so on: how a store goes on from the old value.
    pub(super) fn step(&mut self, local: Local, store: Use) -> Option<Step> {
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
                    // `x + a + b`
                    let mut first = left;
                    while let Expr::Binary { op: Binary::Add | Binary::Sub, left, .. } = self.bare(first)
                        && matches!(op, Binary::Add | Binary::Sub)
                    {
                        first = left;
                    }
                    (first != left && is(first)).then_some(Step::Add(left))
                }
            }
            Expr::Unary { op: Unary::Minus, value } if is(value) => Some(Step::Same),
            Expr::Field { base, .. } | Expr::Index { base, .. } if is(base) => Some(Step::Same),
            // `if type(x) == "function" then x = x() end`
            Expr::Call { callee, .. } if is(callee) => Some(Step::Same),
            Expr::Call { .. } => {
                let arguments = self.arguments(store.node);
                let at = arguments.iter().position(|&argument| is(argument))?;
                match (self.callee(store.node), arguments) {
                    (Some((w::math, kind @ (w::max | w::min))), &[a, b]) => {
                        Some(Step::Extreme(kind, if at == 0 { b } else { a }))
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
    fn changes(&mut self, local: Local, best: &mut Best) {
        let binding = self.binding(local);
        let mut units = 0;
        let mut sums = Vec::new();
        let (mut debits, mut taken, mut joins, mut others) = (0, 0, 0, 0);
        let mut extreme = Agreed::Unseen;
        let mut noun: Agreed<Option<Word>> = Agreed::Unseen;
        let (mut numbers, mut strings, mut zeros) = (0, 0, 0);
        let (mut truths, mut falses, mut found) = (0, 0, 0);
        let mut copied: Agreed<Local> = Agreed::Unseen;
        let (mut copies, mut searched) = (0, false);
        for &store in self.census.uses(local).iter().filter(|used| used.writes()) {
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
                        Some(source) => {
                            let (name, rank) = self.name(source);
                            (rank > HOW_MADE && !vague(self.pool, name)).then_some(name)
                        }
                        None => own::name(self, value).map(|own| own.name),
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
            best.offer(w::count, 46);
        } else if units + added != 0 && only(units + added + debits + numbers + zeros) {
            if let Some(place) = self.place(local) {
                best.offer(place, 46);
            } else if sums.is_empty() && debits == 0 {
                // A loop below it that counts is the better `i`.
                let counters = &self.census.counters;
                let shared = counters
                    .get(counters.partition_point(|&at| at < binding.visible))
                    .is_some_and(|&at| at < binding.end);
                best.offer(
                    if !binding.has(any(&[Kind::Key])) {
                        w::count
                    } else if shared {
                        w::index
                    } else {
                        w::i
                    },
                    46,
                );
            } else {
                // What only ever adds the time of a frame is the time gone by.
                let frames = !sums.is_empty()
                    && units == 0
                    && sums.iter().all(|&value| {
                        self.local(value).is_some_and(|value| matches!(self.name(value).0, w::dt | w::deltaTime))
                            || matches!(self.callee(value), Some((w::task | w::NOTHING, w::wait)))
                    });
                best.offer(if frames { w::elapsed } else { w::sum }, if zeros != 0 { 61 } else { SETTLED - 1 });
            }
        }
        if joins != 0 && only(joins + strings) {
            best.offer(w::text, 30);
        }
        if let Some(kind) = extreme.on()
            && others + units + truths + falses + strings + copies + joins == 0
            && sums.is_empty()
        {
            let noun = noun.on().flatten().unwrap_or(w::value);
            let said = self.pool.str(noun).to_ascii_lowercase().starts_with(self.pool.str(kind));
            best.offer(if said { noun } else { self.pool.joined(kind, noun) }, 44);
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

    fn is_huge(&mut self, value: Id) -> bool {
        own::member(self, value) == Some((w::math, w::huge))
    }

    /// Reads and writes at a place of a buffer or string.
    fn place(&mut self, local: Local) -> Option<Word> {
        if !self.binding(local).has(any(&[Kind::Argument])) {
            return None;
        }
        let uses = self.census.uses(local);
        let second = uses.iter().filter(|used| used.kind == Kind::Argument && used.slot == 1);
        let place = second.map(|used| used.node).find_map(|call| match self.callee(call)? {
            (w::buffer, _) => Some(w::offset),
            (w::string, w::sub | w::byte) => Some(w::pos),
            _ => None,
        });
        place.or_else(|| {
            uses.iter().filter(|used| used.kind == Kind::Argument).find_map(|used| match used.slot {
                2 => (self.callee(used.node)? == (w::string, w::find)).then_some(w::pos),
                0 => match self.tree.expr(used.node) {
                    Expr::Method { name, .. } if matches!(self.text(name), w::sub | w::byte) => Some(w::pos),
                    _ => None,
                },
                _ => None,
            })
        })
    }

    fn is_zero(&mut self, value: Id) -> bool {
        match self.bare(value) {
            Expr::Vector(at) => self.tree.vectors[at as usize].iter().all(|part| *part == 0.0),
            Expr::Field { .. } => matches!(own::member(self, value), Some((w::Vector3 | w::Vector2 | w::vector, w::zero))),
            Expr::Call { .. } => {
                matches!(self.callee(value), Some((w::Vector3 | w::Vector2, w::new) | (w::vector, w::create)))
                    && self.arguments(value).iter().all(|&part| self.bare(part) == Expr::Number(0.0))
            }
            _ => false,
        }
    }

    /// A variable that is only ever true or false.
    fn flag(&mut self, local: Local, truths: u32, falses: u32, found: u32, best: &mut Best) {
        let uses = self.census.uses(local);
        // The loop searched, and found.
        if truths != 0 && found == truths {
            return best.offer(w::found, 45);
        }
        if truths != 0
            && let Some(event) = self.event_of(local)
        {
            return best.offer(event, 45);
        }
        // Tested to leave, then set, and cleared later: only one at a time.
        let guard = uses.iter().find(|used| self.guards(**used)).is_some_and(|guard| {
            let mut later = uses.iter().filter(|used| used.kind == Kind::Set && used.at > guard.at);
            later.clone().any(|store| store.function == guard.function && self.bare(store.node) == Expr::True)
                && later.any(|store| self.bare(store.node) == Expr::False)
        });
        if guard && falses != 0 {
            return best.offer(w::debounce, 45);
        }
        if let Some(name) = self.phase(local) {
            return best.offer(name, 45);
        }
        if self.binding(local).has(any(&[Kind::Tested])) {
            best.offer(w::flag, 30);
        }
    }

    /// What a flag tells whose tests and stores show the order they go in.
    fn phase(&self, local: Local) -> Option<Word> {
        let uses = self.census.uses(local);
        let test = uses.iter().find(|used| used.kind == Kind::Tested)?;
        let stored = |value: Expr| uses.iter().filter(move |used| used.kind == Kind::Set && self.bare(used.node) == value);
        let last = |value: Expr| stored(value).last().filter(|store| store.at > test.at);
        let ends = uses.iter().find_map(|used| match self.tree.stmts.get(used.node.index()) {
            _ if used.kind != Kind::Tested => None,
            // `while x do`, `repeat until not x`
            Some(Stmt::While { .. }) => Some(used.has(NEGATED)),
            Some(Stmt::Repeat { .. }) => Some(!used.has(NEGATED)),
            _ => None,
        });
        match ends {
            Some(true) => return stored(Expr::True).next().map(|_| w::done),
            // `while x do x = false ... x = true end`
            Some(false) => {
                let again = |store: &Use| store.has(LOOP) && store.function == test.function;
                let cleared = stored(Expr::False).find(|store| again(store));
                let changed = cleared.is_some_and(|cleared| stored(Expr::True).any(|store| again(store) && store.at > cleared.at));
                return stored(Expr::False).next().map(|_| if changed { w::changed } else { w::running });
            }
            None => {}
        }
        // `if x then return end x = true`, for good.
        if self.guards(*test)
            && stored(Expr::False).all(|store| store.has(DECLARED))
            && last(Expr::True).is_some_and(|store| store.function == test.function)
        {
            return Some(w::done);
        }
        // `if x then ... end x = false` in a loop, and never true again.
        let first = test.has(LOOP)
            && stored(Expr::True).all(|store| store.has(DECLARED))
            && last(Expr::False).is_some_and(|store| store.has(LOOP) && store.function == test.function)
            && stored(Expr::False).all(|store| store.at > test.at);
        first.then_some(w::first)
    }

    /// `stopped`, set only by the functions connected to `Stopped`.
    fn event_of(&mut self, local: Local) -> Option<Word> {
        let mut said = Agreed::Unseen;
        for store in self.census.uses(local).iter().filter(|used| used.writes()) {
            if self.bare(store.node) != Expr::True {
                continue;
            }
            said.note(match self.bare(self.on.events[store.function as usize]) {
                Expr::Method { object, .. } => match self.is(object) {
                    Is::Field { key, .. } => Some(key),
                    _ => None,
                },
                _ => None,
            });
        }
        let event = said.on()??;
        if self.pool.str(event).ends_with("ed") { self.pool.camel(event) } else { None }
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

    /// What the value a variable starts with makes of it, whatever comes
    /// later: `local color = part.Color if x then color = y end`, or
    /// `local current = part while current do current = current.Parent end`.
    fn starts_as(&mut self, local: Local) -> Option<Word> {
        let first = self.stores(local).next().filter(|first| first.has(DECLARED) && !first.has(RESULT))?;
        if let Some(source) = self.local(first.node) {
            return self.copy_of(source, w::current);
        }
        // Where it starts, and not what it is.
        let class = match self.is(first.node) {
            Is::Field { base, key } if own::starts(key) || key == w::Default => match self.is(base) {
                Is::Field { key: class, .. } | Is::Global(class) if self.pool.type_like(class) => Some(base),
                _ => return None,
            },
            // `Enum.NormalId.Front`
            Is::Field { base, .. } if let Is::Field { base: library, .. } = self.is(base) => {
                (self.global(library) == Some(w::Enum)).then_some(base)
            }
            _ => None,
        };
        let own = match class {
            Some(class) => own::constructed(self, class),
            None => own::name(self, first.node),
        }?;
        let text = self.pool.str(own.name);
        let nothing = matches!(text, "zero" | "none" | "empty")
            || text.strip_prefix("no").is_some_and(|rest| rest.starts_with(words::upper));
        let unsaid = nothing || self.pool.is(own.name, CAPITALIZED) || vague(self.pool, own.name);
        if !own.noun || own.rank <= own::MEANINGFUL || unsaid {
            return None;
        }
        // Another kind of thing that goes into it later is another variable of
        // the author in the same register, and so is one that is told in the
        // same way to be something else.
        let kind = self.is(first.node);
        let another = self.census.uses(local).iter().filter(|used| used.kind == Kind::Set).any(|store| {
            let is = self.is(store.node);
            let made = matches!(is, Is::Call { callee, .. } if self.global(callee) == Some(w::setmetatable));
            made || is == Is::Table
                || class.is_none()
                    && std::mem::discriminant(&is) == std::mem::discriminant(&kind)
                    && own::name(self, store.node)
                        .is_some_and(|other| other.rank > own::MEANINGFUL && other.name != own.name)
        });
        (!another).then_some(own.name)
    }

    /// `currentPart` of `part`. A map, a function and a constant are called by
    /// what they are for, which their copy is not.
    fn copy_of(&mut self, source: Local, when: Word) -> Option<Word> {
        let noun = self.copied(source).1.filter(|&noun| !vague(self.pool, noun) && !self.pool.participle(noun))?;
        let only = self.binding(source).only;
        let fixed = only != NONE && (matches!(self.bare(only), Expr::Function(_)) || self.is_constant(only) || self.is_huge(only));
        let name = self.name(source).0;
        let text = self.pool.str(name);
        let of_all = text.starts_with("by") || text.contains("By") || text == "zero" || text.starts_with("empty") || self.pool.is(name, CAPITALIZED);
        (!fixed && !of_all && name != w::dict).then(|| self.pool.joined(when, noun))
    }

    /// What a variable is called that is copied, and the word for a copy of it
    /// that stands behind `last` or `current`.
    fn copied(&mut self, source: Local) -> (Word, Option<Word>) {
        let (name, rank) = self.name(source);
        let name = match name {
            w::k => w::key,
            w::i | w::j => w::index,
            _ => name,
        };
        let named = rank > HOW_MADE && !self.pool.is(name, GENERATED) && !matches!(name, w::UNREAD | w::r#fn | w::n | w::flag);
        let noun = named.then(|| match name {
            w::now => w::time,
            _ => {
                let text = self.pool.str(name);
                let noun = ["new", "last", "currently", "current", "previous", "this", "initial", "default"].iter().find_map(|word| {
                    let rest = text.strip_prefix(word)?;
                    rest.strip_prefix('_').filter(|noun| !noun.is_empty()).or(rest.starts_with(words::upper).then_some(rest))
                });
                match noun.map(words::uncapitalized) {
                    Some(noun) => self.pool.word(&noun),
                    None => self.pool.uncapitalized(name),
                }
            }
        });
        (name, noun)
    }

    /// A variable that keeps what another one held: the smallest one a loop
    /// has seen, the last one, or what the loop looked for. Whether it is called
    /// after that.
    fn copies(&mut self, local: Local, source: Local, searched: bool, best: &mut Best) -> bool {
        let copies = || self.stores(local).filter(|store| self.local(store.node) == Some(source));
        let (mut compared, mut moved, mut above, mut least, mut most) = (false, false, false, false, false);
        for used in self.census.uses(local).iter().filter(|used| used.kind == Kind::Operand) {
            let Expr::Binary { op, left, right } = self.tree.expr(used.node) else { continue };
            if self.local(if used.slot == 0 { right } else { left }) != Some(source) {
                continue;
            }
            match op {
                // Above the store it is still the one before.
                Binary::Equal | Binary::NotEqual => {
                    compared = true;
                    above |= copies().take(FEW).any(|store| store.function == used.function && store.at > used.at);
                }
                // How far it has come since then.
                Binary::Sub if used.slot == 1 => (compared, moved) = (true, true),
                // `if size < smallest then smallest = size`.
                Binary::Less | Binary::LessEqual => (least, most) = (least || used.slot == 1, most || used.slot == 0),
                Binary::Greater | Binary::GreaterEqual => {
                    (least, most) = (least || used.slot == 0, most || used.slot == 1)
                }
                _ => {}
            }
        }
        // Made in a turn of a loop and kept behind it.
        let outlives = self.binding(source).visible > self.binding(local).visible;
        let kept = copies().any(|store| store.has(LOOP));
        // Taken once, where it is declared; else kept from one call or turn to the next.
        let once = self.binding(local).stores == 1;
        let taken = copies().all(|store| store.has(DECLARED));
        let outside = self.binding(source).function != self.binding(local).function;
        let (name, noun) = self.copied(source);
        let when = if once && (taken || !compared && !outside) && (moved || self.is_replaced(local, source)) {
            Some(w::previous)
        } else if once && taken && compared {
            // Whether it is still the one, nobody knows here.
            Some(w::this)
        } else if compared && !taken && (above || moved || name == w::now || self.goes_on(local, source)) {
            Some(if once && self.is_read_only_before(local) { w::previous } else { w::last })
        } else if compared && !taken || outside {
            Some(w::current)
        } else {
            None
        };
        // Without a noun it waits for one, and names nothing else.
        let known = noun.filter(|&noun| noun != w::value);
        let keeps = |namer: &mut Self, word: Word, best: &mut Best| {
            // The one before is told apart from the one there is.
            let same = best.own.take_if(|own| own.name == name).map_or(44, |own| own.rank);
            best.own(Some(Own {
                name: namer.pool.joined(word, known.unwrap_or(w::value)),
                rank: if known.is_some() { same.saturating_add(1) } else { 44 },
                noun: known.is_some(),
            }));
        };
        if least != most {
            keeps(self, if least { w::min } else { w::max }, best);
        } else if compared && !searched && (once || !taken)
            && let Some(when) = when
        {
            keeps(self, when, best);
        } else if searched || outlives && kept && noun.is_some() {
            best.offer(noun.map_or(w::found, |noun| self.pool.joined(w::found, noun)), 35);
        } else if let Some(when) = when {
            let Some(name) = self.copy_of(source, when) else { return false };
            best.offer(name, 36);
        } else if once && taken && noun.is_some_and(|noun| !vague(self.pool, noun)) {
            best.offer(name, 35);
        } else {
            return false;
        }
        true
    }

    /// The first store that takes the value of another variable.
    fn copy_from(&self, local: Local, source: Local) -> Option<Use> {
        self.stores(local).find(|store| self.local(store.node) == Some(source))
    }

    /// Whether the source of a copy gets a new value behind it or elsewhere.
    fn goes_on(&self, local: Local, source: Local) -> bool {
        let Some(copy) = self.copy_from(local, source) else { return false };
        self.stores(source).any(|new| !new.has(DECLARED) && (new.function != copy.function || new.at > copy.at))
    }

    /// The variable that tells what a thing is called where it goes: it is a
    /// `previousPart` only here.
    pub(super) fn known_as(&self, local: Local) -> Local {
        let name = self.pool.str(self.on.named[local.index()].name);
        let only_here = name.starts_with("previous") || name.starts_with("this");
        self.local(self.binding(local).only).filter(|_| only_here).unwrap_or(local)
    }

    /// Whether a variable gets a new value while a copy of it is still read: the
    /// copy is the one before. What a function made above the new value reads may
    /// be read before it.
    fn is_replaced(&self, local: Local, source: Local) -> bool {
        let Some(copy) = self.copy_from(local, source) else { return false };
        let reads = self.census.uses(local).iter().rev().filter(|used| !used.writes()).take(FEW);
        let mut later = self.stores(source).filter(|store| store.function == copy.function && store.at > copy.at).take(FEW);
        later.any(|store| {
            // `local old = draw draw = function() old() end`
            let own = match self.bare(store.node) {
                Expr::Function(function) => self.census.functions[function.index()].visible,
                _ => store.at,
            };
            reads.clone().any(|read| read.at > own && (read.at < store.at || self.census.reaches(store.at, read.at)))
        })
    }

    /// Whether what is read of a variable is always from the call or the turn
    /// before: all of it stands above its one store.
    fn is_read_only_before(&self, local: Local) -> bool {
        let Some(own) = self.stores(local).find(|store| self.bare(store.node) != Expr::Nil) else { return false };
        self.census.uses(local).iter().all(|used| used.writes() || used.function == own.function && used.at < own.at)
    }

    // ---- times

    pub(super) fn clock(&mut self, value: Id, depth: u32) -> Option<Clock> {
        match self.bare(value) {
            Expr::Call { count: 0, .. } => match self.callee(value)? {
                (w::NOTHING, w::tick) => Some(Clock::Tick),
                (w::NOTHING, w::time) => Some(Clock::Time),
                (w::os, w::clock) => Some(Clock::Process),
                (w::os, w::time) => Some(Clock::Calendar),
                _ => None,
            },
            Expr::Method { name, .. } if self.text(name) == w::GetServerTimeNow => Some(Clock::Server),
            Expr::Local(local) if depth < 64 => self.clock_in(local, depth + 1),
            _ => None,
        }
    }

    /// The clock all times in a variable are read from. A number or `false` in
    /// it stands for never.
    fn clock_in(&mut self, local: Local, depth: u32) -> Option<Clock> {
        if let Some(clock) = self.on.clocks[local.index()] {
            return clock;
        }
        // One that is asked for on the way to itself has none.
        self.on.clocks[local.index()] = Some(None);
        let clock = self.clock_of_stores(local, depth);
        self.on.clocks[local.index()] = Some(clock);
        clock
    }

    fn clock_of_stores(&mut self, local: Local, depth: u32) -> Option<Clock> {
        let binding = self.binding(local);
        if !matches!(binding.home, Home::Local { .. }) || binding.has(any(&[Kind::Update])) {
            return None;
        }
        let mut clock = Agreed::Unseen;
        for store in self.census.uses(local).iter().filter(|used| used.kind == Kind::Set) {
            if store.has(RESULT) {
                return None;
            }
            if !matches!(self.bare(store.node), Expr::Nil | Expr::False | Expr::Number(_)) {
                clock.note(self.clock(store.node, depth)?);
            }
        }
        clock.on()
    }

    // ---- tables

    fn table(&mut self, local: Local, table: Id, empty: bool, best: &mut Best) {
        let binding = self.binding(local);
        let uses = self.census.uses(local);
        let Expr::Table { items } = self.bare(table) else { return };
        let items = &self.tree.items[items.range()];
        // `ClassName = "Maid"`, `Name = "Sword"`, in the literal or stored later.
        let (mut class, mut name) = (Agreed::Unseen, Agreed::Unseen);
        let mut told = |namer: &mut Self, key: Word, value: Id| match key {
            w::ClassName => {
                let text = namer.literal(value);
                class.note(text.filter(|&text| namer.pool.type_like(text)));
            }
            w::Name => {
                let title = namer.literal(value).and_then(|text| words::of_title(namer.pool.str(text)));
                name.note(title.map(|title| namer.pool.word(&title)));
            }
            _ => {}
        };
        let function = |namer: &Self, value: Id| matches!(namer.bare(value), Expr::Function(_));
        let mut functions = false;
        for item in items {
            functions = functions || function(self, item.value);
            if let Key::Name(key) = item.key
                && !matches!(self.tree.expr(item.value), Expr::Number(_) | Expr::True | Expr::False)
            {
                let key = self.text(key);
                told(self, key, item.value);
            }
        }
        if binding.has(any(&[Kind::FieldSet])) {
            for used in uses.iter().filter(|used| used.kind == Kind::FieldSet) {
                functions = functions || function(self, used.other);
                let key = self.text(used.name);
                told(self, key, used.other);
            }
        }
        if let Some(Some(class)) = class.on() {
            // Without functions it is a record of one, not the class.
            if let Some(name) = if functions { Some(class) } else { self.pool.camel(class) } {
                best.offer(name, 92);
            }
        }
        if let Some(Some(name)) = name.on()
            && !binding.has(any(&[Kind::IndexSet]))
        {
            best.offer(name, 75);
        }
        // The object of a constructor: it gets its class and is returned.
        let returned = binding.has(any(&[Kind::Returned]));
        if binding.function != 0
            && binding.has(any(&[Kind::Argument]))
            && uses.iter().any(|used| {
                used.kind == Kind::Argument
                    && used.slot == 0
                    && (returned || used.has(THROUGH))
                    && self.callee(used.node) == Some((w::NOTHING, w::setmetatable))
            })
        {
            best.offer(w::SELF, 59);
        }
        // A record that changes, one that is only read, and one that is only
        // passed on. The last two hold what is written there.
        if !functions && items.len() > 1 && items.iter().all(|item| matches!(item.key, Key::Name(_))) {
            let only = |kind: Kind| !binding.has_other_than(any(&[Kind::Set, kind])) && binding.has(any(&[kind]));
            if binding.has(any(&[Kind::FieldSet])) {
                best.offer(w::state, 26);
            } else if only(Kind::Field) && items.iter().all(|item| self.is_fixed(item.value, 0)) {
                best.offer(w::config, 25);
            } else if only(Kind::Argument)
                && uses.iter().filter(|used| used.kind == Kind::Argument).all(|used| {
                    // What comes first is what the call is about.
                    (used.slot != 0 || self.arguments(used.node).len() == 1)
                        && self.callee(used.node).is_none_or(|(library, name)| {
                            !words::builtin(if library == w::NOTHING { name } else { library })
                        })
                })
                && items.iter().all(|item| self.is_fixed(item.value, 0))
            {
                best.offer(w::options, 24);
            }
        }
        // `{ __mode = "k" }` is a metatable and no class.
        if (functions || empty) && self.is_class(local) || empty && binding.has(any(&[Kind::Receiver])) {
            best.offer(w::class, 34);
        }
        if functions && binding.has(any(&[Kind::Stored])) {
            self.exported(uses, best);
        }
        // `{ "rbxassetid://1", "rbxassetid://2" }`.
        let asset = |namer: &mut Self, item: &Item| {
            item.key == Key::Next && namer.literal(item.value).is_some_and(|text| namer.pool.str(text).starts_with("rbxassetid://"))
        };
        if items.len() > 1 && items[..items.len().min(4)].iter().all(|item| asset(self, item)) {
            best.offer(w::assetIds, 35);
        }
        self.filled(local, items, best);
    }

    /// Whether a value is all there is of it: `0.5`, `Enum.Font.Arial`,
    /// `Color3.new(1, 0, 0)`, `{ 1, 2 }`.
    fn is_fixed(&self, value: Id, depth: u32) -> bool {
        let fixed = |value: Id| depth < 4 && self.is_fixed(value, depth + 1);
        match self.bare(value) {
            Expr::Vector(_) | Expr::Nil => true,
            Expr::Unary { value, .. } | Expr::Field { base: value, .. } => fixed(value),
            Expr::Global(name) => self.source.bytes(name).first().is_some_and(u8::is_ascii_uppercase) || self.source.bytes(name) == b"math",
            Expr::Binary { left, right, .. } => fixed(left) && fixed(right),
            Expr::Call { callee, args, count, .. } => {
                fixed(callee) && self.tree.list(List { start: args, len: count.into() }).iter().all(|&value| fixed(value))
            }
            Expr::Table { items } => self.tree.items[items.range()].iter().all(|item| fixed(item.value)),
            _ => self.is_constant(value),
        }
    }

    /// `return { Penalty = class }`.
    fn exported(&mut self, uses: &[Use], best: &mut Best) {
        let mut stored = uses.iter().filter(|used| used.kind == Kind::Stored && self.source.bytes(used.name) != b"__index");
        if let Some(used) = stored.next()
            && stored.next().is_none()
            && let name = self.pool.read(self.source, used.name)
            && self.pool.type_like(name)
        {
            best.offer(name, 97);
        }
    }

    /// What a table is filled with, and what is done with it then.
    fn filled(&mut self, local: Local, items: &[Item], best: &mut Best) {
        const FILLING: uses::Kinds = any(&[Kind::IndexSet, Kind::Argument]);
        let binding = self.binding(local);
        let uses = self.census.uses(local);
        let (mut values, mut keys) = (Agreed::Unseen, Agreed::Unseen);
        let (mut fills, mut truths, mut tallies, mut elements, mut looped) = (0, 0, 0, 0, false);
        for used in if binding.has(FILLING) { uses } else { &[] } {
            let (value, key) = match (used.kind, used.slot) {
                (Kind::IndexSet, _) if used.other != NONE => {
                    let Expr::Index { key, .. } = self.tree.expr(used.node) else { continue };
                    (used.other, Some(key))
                }
                (Kind::Argument, 0) if self.callee(used.node) == Some((w::table, w::insert)) => {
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
            // `seen[name] = (seen[name] or 0) + 1`
            tallies += u32::from(matches!(self.bare(value), Expr::Binary { op: Binary::Add, left, right }
                if self.bare(right) == Expr::Number(1.0)
                    && matches!(self.bare(left), Expr::Or(list)
                        if matches!(self.bare(self.tree.list(list)[0]), Expr::Index { base, .. } if self.local(base) == Some(local)))));
            let made = matches!(self.bare(value), Expr::Call { .. })
                && matches!(self.callee(value), Some((_, w::createElement)));
            elements += if made { 1 + u32::from(used.has(LOOP)) } else { 0 };
            // Once two have different names the rest does not count.
            let is_key = |namer: &mut Self| namer.local(value).is_some_and(|one| matches!(namer.name(one).0, w::k | w::key));
            if key.is_none() && is_key(self) {
                values.note(Fill::Word(w::key));
            } else if values != Agreed::Not {
                self.filled_with(&mut values, value);
            }
            if let Some(key) = key
                && keys != Agreed::Not
            {
                // `list[#list + 1] = value` has no keys.
                let next = matches!(self.bare(key), Expr::Binary { left, .. }
                    if matches!(self.bare(left), Expr::Unary { op: Unary::Length, .. }));
                if !next {
                    self.filled_with(&mut keys, key);
                }
            }
        }
        if fills == 0 {
            // `{ Red = gradients.RedGradient, Blue = gradients.BlueGradient }`.
            for item in items {
                self.filled_with(&mut values, item.value);
                if !matches!(values, Agreed::On(Fill::Word(_))) {
                    return;
                }
            }
            if items.len() > 1
                && let Agreed::On(Fill::Word(value)) = values
                && let Some(many) = self.pool.many(value)
            {
                best.offer(many, 34);
            }
            return;
        }
        if elements >= 2 {
            best.offer(w::children, 48);
        }
        if tallies != 0 {
            best.offer(w::counts, 45);
        }
        if values == Agreed::On(Fill::Connection) {
            best.offer(w::connections, 47);
        }
        // Any key may be a text.
        let key = keys.word().filter(|&key| key != w::text);
        if truths == fills {
            match key {
                Some(key) => {
                    let name = self.pool.str(key).to_owned() + "Set";
                    best.offer(self.pool.word(&name), 44)
                }
                None => best.offer(w::set, 32),
            }
        } else if let Some(name) = values.word().and_then(|value| self.pool.many_by(value, key)) {
            // Of what, something else may say.
            best.offer(name, if name == w::keys { 33 } else { 47 });
        } else if matches!(values, Agreed::On(Fill::Changed)) {
            best.offer(w::values, 30);
        }
        if looped && uses.iter().any(|used| used.kind == Kind::Returned && !used.has(THROUGH)) {
            best.offer(w::result, 33);
        }
        if items.is_empty() && binding.has(any(&[Kind::Index])) && !binding.has(any(&[Kind::Field, Kind::FieldSet])) {
            if binding.has(any(&[Kind::Length])) {
                best.offer(w::entries, 27);
            } else if binding.has(any(&[Kind::Iterated]))
                || uses.iter().any(|used| {
                    used.kind == Kind::Argument && matches!(self.callee(used.node), Some((w::NOTHING, w::pairs)))
                })
            {
                best.offer(w::valuesByKey, 27);
            }
        }
    }

    /// Whether all a variable ever holds are texts that are written there.
    pub(super) fn holds_texts(&self, local: Local) -> bool {
        let mut texts = 0;
        let text = |value: Id| {
            let known = matches!(self.bare(value), Expr::String(_));
            known || self.bare(value) == Expr::Nil
        };
        let all = self.stores(local).all(|store| {
            texts += u32::from(self.bare(store.node) != Expr::Nil);
            store.kind == Kind::Set
                && !store.has(RESULT)
                && match self.bare(store.node) {
                    Expr::Select { arms, other } => {
                        text(other) && self.tree.list(arms).iter().skip(1).step_by(2).all(|&value| text(value))
                    }
                    // `x and "a" or "b"`
                    Expr::Or(list) => self.tree.list(list).iter().all(|&value| match self.bare(value) {
                        Expr::And(list) => self.tree.list(list).last().is_some_and(|&value| text(value)),
                        _ => text(value),
                    }),
                    _ => text(store.node),
                }
        });
        all && texts != 0
    }

    /// `list` for a table of things in a row, `functions` for one of functions,
    /// `nameSet`, `byName` or `dict` for one that is looked into by other keys.
    pub(super) fn container(&mut self, local: Local) -> Option<Word> {
        let binding = self.binding(local);
        let items: &[Item] = match binding.home {
            // What it holds is not there to see.
            Home::Parameter(_) if binding.has(any(&[Kind::Index, Kind::IndexSet])) => &[],
            Home::Local { .. } => {
                let mut table = if binding.only != NONE { binding.only } else { self.cleared(local)? };
                match self.callee(table) {
                    Some((w::table, w::create)) => return Some(w::list),
                    Some((w::table, w::freeze)) => table = *self.arguments(table).first()?,
                    _ => {}
                }
                let Expr::Table { items } = self.bare(table) else { return None };
                &self.tree.items[items.range()]
            }
            _ => return None,
        };
        if !items.is_empty() && items.iter().all(|item| item.key == Key::Next) {
            return Some(w::list);
        }
        let uses = self.census.uses(local);
        let stored = uses.iter().filter(|used| matches!(used.kind, Kind::FieldSet | Kind::IndexSet)).map(|used| used.other);
        let mut values = items.iter().map(|item| item.value).chain(stored).map(|value| self.bare(value)).peekable();
        if values.peek().is_some() && values.all(|value| matches!(value, Expr::Function(_))) {
            let mut stored = uses.iter().filter(|used| used.kind == Kind::FieldSet);
            return Some(if stored.any(|used| self.source.bytes(used.name) == b"new") { w::class } else { w::functions });
        }
        let record = binding.has(any(&[Kind::Field, Kind::FieldSet, Kind::Receiver]));
        if record && (!items.is_empty() || binding.home.is_parameter()) {
            return None;
        }
        let mut keys = Agreed::Unseen;
        for used in uses {
            match used.kind {
                Kind::Length => return Some(w::list),
                Kind::Argument if used.slot == 0 => match self.callee(used.node) {
                    Some((w::table, w::insert | w::concat | w::sort | w::unpack)) => return Some(w::list),
                    _ => {}
                },
                Kind::Index | Kind::IndexSet => {
                    let Expr::Index { key, .. } = self.tree.expr(used.node) else { continue };
                    let counts = match self.bare(key) {
                        Expr::Number(_) => true,
                        Expr::Local(key) => {
                            matches!(self.binding(key).home, Home::Counter(_)) || self.name(key).0 == w::index
                        }
                        // `list[at + 1]`
                        Expr::Binary { op, .. } => op > Binary::Concat,
                        _ => false,
                    };
                    if counts {
                        if record {
                            continue;
                        }
                        return Some(w::list);
                    }
                    // `object[Internal]` is a field nobody else knows.
                    if let Some(key) = self.local(key)
                        && let name = self.name(key).0
                        && self.pool.is(name, CAPITALIZED)
                    {
                        if binding.home.is_parameter() {
                            return None;
                        }
                        keys.note(None);
                        continue;
                    }
                    let name = match self.bare(key) {
                        Expr::Local(key) => Some(self.name(key).0).filter(|&name| !vague(self.pool, name) && name != w::text),
                        Expr::Field { name, .. } => {
                            let name = self.text(name);
                            self.pool.of_key(name).ok()
                        }
                        _ => None,
                    };
                    keys.note(name);
                }
                _ => {}
            }
        }
        // `byCurrentlyEquippedSword` is no help.
        let key = match keys {
            Agreed::Unseen => return None,
            keys => keys.on().flatten().filter(|&key| self.pool.str(key).len() <= 12),
        };
        let truths = !items.is_empty() && items.iter().all(|item| self.bare(item.value) == Expr::True);
        let Some(key) = key else { return Some(if truths { w::set } else { w::dict }) };
        let key = self.pool.str(key);
        let name = match (truths, key.contains('_')) {
            (true, _) => key.to_owned() + "Set",
            (false, true) => "by_".to_owned() + key.trim_end_matches('_'),
            (false, false) => "by".to_owned() + &words::capitalized(key),
        };
        Some(self.pool.word(&name))
    }

    /// Notes one more of the things in a table. `red` and `lightRed` are both red.
    pub(super) fn filled_with(&mut self, said: &mut Agreed<Fill>, value: Id) {
        let fill = self.fill(value);
        if let (Agreed::On(Fill::Word(seen)), Fill::Word(other)) = (*said, fill)
            && seen != other
            && let Some(end) = self.pool.shared_end(seen, other)
        {
            *said = Agreed::On(Fill::Word(end));
        } else {
            said.note(fill);
        }
    }

    fn fill(&mut self, value: Id) -> Fill {
        let own = match self.local(value) {
            Some(local) => {
                let local = self.known_as(local);
                let (name, rank) = self.name(local);
                let noun = self.on.named[local.index()].noun;
                Some(Own { name, rank, noun }).filter(|own| own.rank > own::TYPE)
            }
            None => own::name(self, value),
        };
        match own.filter(|own| !vague(self.pool, own.name)) {
            None => Fill::Unknown,
            Some(own) if !own.noun => Fill::Changed,
            Some(own) if self.pool.str(own.name).ends_with("onnection") => Fill::Connection,
            Some(own) => Fill::Word(own.name),
        }
    }
}

impl Agreed<Fill> {
    pub(super) fn word(self) -> Option<Word> {
        match self {
            Agreed::On(Fill::Word(word)) => Some(word),
            _ => None,
        }
    }
}

/// What a thing in a table is called.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Fill {
    Word(Word),
    Connection,
    /// Named after what was done to it.
    Changed,
    Unknown,
}

/// A name that says nothing of the things in a table.
pub(super) fn vague(pool: &Pool, name: Word) -> bool {
    super::weak(name)
        || matches!(
            name,
            w::UNREAD | w::i | w::j | w::k | w::n | w::x | w::y | w::r#fn | w::key | w::values | w::item | w::SELF | w::v | w::len | w::count
        )
        || pool.is(name, GENERATED)
}
