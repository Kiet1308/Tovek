//! Whether two pieces of the tree say the same, and what follows from it: a
//! loop that Luau wrote out is a loop again.

use super::*;

/// Compares two pieces of the tree. Nothing with a function in it is like
/// anything else: every closure is an object of its own. Nor is a call put
/// back, which counts where it stands, unless the second piece is given up.
pub(super) struct Alike<'t> {
    tree: &'t Tree,
    values: Vec<(Id, Id)>,
    blocks: Vec<(List, List)>,
    /// Variables of the first piece and what stands for them in the second:
    /// each piece declares its own.
    locals: Vec<(Local, Local)>,
    /// Numbers may differ: those of the first piece in order, and those of the
    /// second beside them.
    numbers: Option<Vec<(Id, f64, f64)>>,
    /// The calls put back in the second piece.
    calls: Vec<Id>,
}

impl<'t> Alike<'t> {
    pub fn new(tree: &'t Tree) -> Self {
        Self { tree, values: Vec::new(), blocks: Vec::new(), locals: Vec::new(), numbers: None, calls: Vec::new() }
    }

    pub fn values(&mut self, a: Id, b: Id) -> bool {
        self.values.push((a, b));
        self.run()
    }

    /// Statements by their places in the tree.
    pub fn statements(&mut self, a: usize, b: usize) -> bool {
        let list = |at: usize| List { start: at as u32, len: 1 };
        self.blocks.push((list(a), list(b)));
        self.run()
    }

    fn run(&mut self) -> bool {
        let same = self.all();
        self.values.clear();
        self.blocks.clear();
        same
    }

    fn all(&mut self) -> bool {
        loop {
            // The values of a statement before the next one, for the order of
            // the numbers and since a statement declares behind its values.
            if let Some((a, b)) = self.values.pop() {
                if !self.value(a, b) {
                    return false;
                }
            } else if let Some((a, b)) = self.blocks.pop() {
                if a.len != b.len {
                    return false;
                }
                if a.is_empty() {
                    continue;
                }
                let rest = |list: List| List { start: list.start + 1, len: list.len - 1 };
                self.blocks.push((rest(a), rest(b)));
                if !self.statement(self.tree.stmts[a.start as usize], self.tree.stmts[b.start as usize]) {
                    return false;
                }
            } else {
                return true;
            }
        }
    }

    fn lists(&mut self, a: List, b: List) -> bool {
        let pairs = self.tree.list(a).iter().copied().zip(self.tree.list(b).iter().copied());
        self.values.extend(pairs.rev());
        a.len == b.len
    }

    fn statement(&mut self, a: Stmt, b: Stmt) -> bool {
        match (a, b) {
            (Stmt::Declare { names, values }, Stmt::Declare { names: others, values: from }) => {
                // The names hold from here on, which is behind its own values
                // as well: none of these mentions a variable not yet there.
                let tree = self.tree;
                let pairs = tree.bindings[names.range()].iter().copied().zip(tree.bindings[others.range()].iter().copied());
                self.locals.extend(pairs);
                names.len == others.len && self.lists(values, from)
            }
            // A pass of a loop declares what the next one, in the same register,
            // only stores: it has a value of its own, too.
            (Stmt::Declare { names, values }, Stmt::Assign { targets, values: from }) if self.numbers.is_some() => {
                let same = self.tree.bindings[names.range()].iter().zip(self.tree.list(targets));
                names.len == targets.len && same.into_iter().all(|(&name, &to)| self.tree.expr(to) == Expr::Local(name)) && self.lists(values, from)
            }
            (Stmt::Assign { targets, values }, Stmt::Assign { targets: others, values: from }) => {
                self.lists(values, from) && self.lists(targets, others)
            }
            (Stmt::Compound { op, target, value }, Stmt::Compound { op: other, target: to, value: from }) => {
                self.values.extend([(value, from), (target, to)]);
                op == other
            }
            (Stmt::Call(a), Stmt::Call(b)) => {
                self.values.push((a, b));
                true
            }
            (Stmt::If { arms, other }, Stmt::If { arms: others, other: rest }) => {
                self.blocks.push((other, rest));
                let tree = self.tree;
                for (a, b) in tree.arms[arms.range()].iter().zip(&tree.arms[others.range()]).rev() {
                    self.blocks.push((a.body, b.body));
                }
                for (a, b) in tree.arms[arms.range()].iter().zip(&tree.arms[others.range()]).rev() {
                    self.values.push((a.test, b.test));
                }
                arms.len == others.len
            }
            (Stmt::Do(a), Stmt::Do(b)) => {
                self.blocks.push((a, b));
                true
            }
            // Where a jump goes depends on what is around it.
            _ => false,
        }
    }

    fn value(&mut self, a: Id, b: Id) -> bool {
        let tree = self.tree;
        let same = match (tree.expr(a), tree.expr(b)) {
            (Expr::Number(x), Expr::Number(y)) => {
                if let Some(numbers) = &mut self.numbers {
                    numbers.push((a, x, y));
                    return true;
                }
                x.to_bits() == y.to_bits()
            }
            (Expr::Local(x), Expr::Local(y)) => match self.locals.iter().find(|pair| pair.0 == x || pair.1 == y) {
                Some(&pair) => pair == (x, y),
                None => x == y,
            },
            (Expr::Function(_), _) => false,
            (Expr::Field { name: x, .. }, Expr::Field { name: y, .. }) => x == y,
            (Expr::Call { count: x, marks, .. }, Expr::Call { count: y, marks: others, .. }) => {
                if marks.restored {
                    self.calls.push(b);
                }
                x == y && marks == others && !(marks.restored && self.numbers.is_none())
            }
            (Expr::Method { name: x, count, .. }, Expr::Method { name: y, count: other, .. }) => x == y && count == other,
            (Expr::Table { items: x }, Expr::Table { items: y }) => {
                x.len == y.len
                    && tree.items[x.range()].iter().zip(&tree.items[y.range()]).all(|(x, y)| match (x.key, y.key) {
                        (Key::Value(_), Key::Value(_)) => true,
                        (x, y) => x == y,
                    })
            }
            (Expr::Unary { op: x, .. }, Expr::Unary { op: y, .. }) => x == y,
            // The VM has shorter ways for some powers, with another last bit.
            (Expr::Binary { op: Binary::Pow, right: x, .. }, Expr::Binary { op: Binary::Pow, right: y, .. }) => {
                !matches!(tree.expr(x), Expr::Number(_)) || tree.expr(x) == tree.expr(y)
            }
            (Expr::Binary { op: x, .. }, Expr::Binary { op: y, .. }) => x == y,
            (Expr::And(x), Expr::And(y)) | (Expr::Or(x), Expr::Or(y)) => x.len == y.len,
            (Expr::Select { arms: x, .. }, Expr::Select { arms: y, .. }) => x.len == y.len,
            (Expr::Index { .. }, Expr::Index { .. }) | (Expr::One(_), Expr::One(_)) => true,
            (x, y) => x == y,
        };
        if same {
            let start = self.values.len();
            let mut count = 0;
            tree.operands(a, &mut |a| self.values.push((a, a)));
            tree.operands(b, &mut |b| {
                self.values[start + count].1 = b;
                count += 1;
            });
            self.values[start..].reverse();
        }
        same
    }
}

/// How many statements a pass of a loop may have.
const PASS: usize = 8;
const PASSES: usize = 32;
/// Where no line tells: as many statements in a row that count on are a loop,
/// up to as many passes as Luau writes out.
pub(super) const LONE: usize = 4;
const WRITTEN_OUT: usize = 25;

/// `f(1) f(2) f(3)` from one line, as Luau writes out a short loop: a block
/// with `for i = 1, 3 do f(i) end` in its place. `above` is the line above it,
/// `until` the condition below it that sees its variables.
pub(super) fn find_repeats(tree: &mut Tree, closed: &mut Vec<Closed>, block: List, above: u32, until: Id) -> Option<List> {
    // Without lines nearly no statement looks like one of the next.
    let alone = tree.expr_lines.is_empty();
    let looks: Vec<u64> = if alone { block.range().map(|at| look(tree, at)).collect() } else { Vec::new() };
    let start = block.range().start;
    let passes = |tree: &Tree, closed: &[Closed], at: usize| match alone {
        true => passes_alone(tree, &closed[at..], &looks[at - start..], start, until, at),
        false => passes(tree, closed, block, above, until, at),
    };
    let (mut at, first) = block.range().find_map(|at| Some((at, passes(tree, closed, at)?)))?;
    let known = |tree: &Tree, closed: &[Closed], at: usize| (tree.stmts[at], tree.lines_at(at), closed[at]);
    let mut made: Vec<_> = (block.start as usize..at).map(|at| known(tree, closed, at)).collect();
    let mut found = Some(first);
    let mut calls = Vec::new();
    let end = block.range().end;
    while at < end {
        if let Some(Passes { length, passes, counter, calls: given_up }) = found.take().or_else(|| passes(tree, closed, at)) {
            calls.extend(given_up);
            let body = List { start: at as u32, len: length as u32 };
            let stmt = write_loop(tree, body, passes, counter);
            let mut inside = Closed { size: 1, ..Closed::default() };
            for closed in &closed[body.range()] {
                inside.span.include(closed.span);
                inside.size += closed.size;
            }
            made.push((stmt, Lines::default(), inside));
            at += length * passes;
        } else {
            made.push(known(tree, closed, at));
            at += 1;
        }
    }
    Some(replace(tree, closed, made, calls))
}

/// A block of other statements, without some calls that were put back.
fn replace(tree: &mut Tree, closed: &mut Vec<Closed>, made: Vec<(Stmt, Lines, Closed)>, mut calls: Vec<Id>) -> List {
    if !calls.is_empty() {
        calls.sort_unstable();
        tree.restored.retain(|call| calls.binary_search(&call.0).is_err());
    }
    let list = List { start: tree.stmts.len() as u32, len: made.len() as u32 };
    for (stmt, lines, known) in made {
        tree.say(stmt, lines);
        closed.push(known);
    }
    list
}

/// The passes of a loop: how many statements one has, how many there are, and
/// the calls put back in all but the first.
struct Passes {
    length: usize,
    passes: usize,
    counter: Option<Counter>,
    calls: Vec<Id>,
}

/// What a loop counts, and the numbers of the first pass that are made of it.
struct Counter {
    places: Vec<(Id, Made)>,
    from: f64,
    step: f64,
}

/// `(i + before) * times + behind`
#[derive(Clone, Copy)]
struct Made {
    before: f64,
    times: f64,
    behind: f64,
}

impl Made {
    /// A number that begins at `first` and gets `more` every time, made of a
    /// counter.
    fn of(from: f64, step: f64, first: f64, more: f64) -> Option<Self> {
        let times = more / step;
        let behind = first - times * from;
        // `i * -4` is `-0` where the counter is 0.
        let signed = times < 0.0 && behind == 0.0 && from % step == 0.0 && from / step <= 0.0;
        if times.fract() != 0.0 || signed {
            return None;
        }
        // `(i - 1) * 4` reads better than `i * 4 - 4`, but `4 - i * 4` than
        // `(i - 1) * -4`, which is `-0` at first.
        let whole = times > 1.0 && behind % times == 0.0;
        Some(if whole { Self { before: behind / times, times, behind: 0.0 } } else { Self { before: 0.0, times, behind } })
    }

    fn cost(self) -> u32 {
        let falls = 2 * u32::from(self.times < 0.0);
        falls + 2 * u32::from(self.before != 0.0) + u32::from(self.times != 1.0) + u32::from(self.behind != 0.0)
    }

    fn write(self, tree: &mut Tree, place: Id, local: Local) {
        let mut value = Expr::Local(local);
        let mut then = |tree: &mut Tree, op: Binary, with: f64| {
            let left = tree.add(value);
            let right = tree.add(Expr::Number(with));
            value = Expr::Binary { op, left, right };
        };
        let sign = |by: f64| if by < 0.0 { Binary::Sub } else { Binary::Add };
        if self.before != 0.0 {
            then(tree, sign(self.before), self.before.abs());
        }
        // `12 - i`
        let falls = self.times < 0.0 && self.behind > 0.0;
        if self.times != 1.0 && !(falls && self.times == -1.0) {
            then(tree, Binary::Mul, if falls { -self.times } else { self.times });
        }
        if falls {
            let right = tree.add(value);
            let left = tree.add(Expr::Number(self.behind));
            value = Expr::Binary { op: Binary::Sub, left, right };
        } else if self.behind != 0.0 {
            then(tree, sign(self.behind), self.behind.abs());
        }
        tree.exprs[place.index()] = value;
    }
}

/// The passes that begin at a statement.
fn passes(tree: &Tree, closed: &[Closed], block: List, above: u32, until: Id, at: usize) -> Option<Passes> {
    let end = block.range().end;
    let line = closed[at].span.first;
    if line == 0 {
        return None;
    }
    for length in 1..=PASS.min((end - at) / 2) {
        // The lines of a call put back are those that were free around it.
        let same = |a: Lines, b: Lines| a == b || !tree.restored.is_empty() && a.first <= b.last && b.first <= a.last;
        let on_lines_of = |copy: usize| (copy..copy + length).all(|at| same(closed[at].span, closed[at - length].span));
        if !on_lines_of(at + length) {
            continue;
        }
        let mut count = 2;
        while at + (count + 1) * length <= end && on_lines_of(at + count * length) {
            count += 1;
        }
        // On one line a loop needs room for its header and its `end`.
        let pass = closed[at..at + length].iter().fold(Lines::default(), |mut all, closed| {
            all.include(closed.span);
            all
        });
        let above = if at > block.start as usize { closed[at - 1].span.last } else { above };
        let below = closed[at + count * length..end].first().map_or(0, |next| next.span.first);
        let apart = above.saturating_add(2) <= line && (below == 0 || below >= pass.last + 2);
        if count > PASSES {
            return None;
        }
        // The last one has all lines up to the next statement, unless that is on
        // its line and both are of another row.
        let next = at + (count + 1) * length;
        let one_more = !tree.restored.is_empty() && next <= end && !(next + length <= end && on_lines_of(next));
        let more = if one_more { counts(tree, at, length, count + 1) } else { None };
        count += usize::from(more.is_some());
        if let Some((counter, calls)) = more.or_else(|| counts(tree, at, length, count)) {
            if at >= block.range().start + length && on_lines_of(at) && begins_above(tree, at, length, count) {
                return None;
            }
            let last = at + count * length;
            // But nobody writes `a[1] = 0 a[2] = 0 a[3] = 0` in one line.
            let counted = count > 2 && (counter.is_some() || begins(tree, block.start as usize, at));
            if (pass.first != pass.last || apart || counted) && !escapes(tree, at..last, last..end, until) {
                return Some(Passes { length, passes: count, counter, calls });
            }
        }
    }
    None
}

/// What a statement looks like from far: two that are alike look the same.
fn look(tree: &Tree, at: usize) -> u64 {
    fn mixed(all: u64, with: u64) -> u64 {
        (all.rotate_left(17) ^ with).wrapping_mul(0x9e37_79b9_7f4a_7c15)
    }
    fn value(tree: &Tree, id: Id) -> u64 {
        match tree.expr(id) {
            Expr::Local(_) => 1,
            Expr::Number(_) => 2,
            Expr::Index { .. } => 3,
            Expr::Global(name) => mixed(4, name.0.into()),
            Expr::String(text) => mixed(5, text.0.into()),
            Expr::Field { name, .. } => mixed(6, name.0.into()),
            Expr::Method { name, count, .. } => mixed(mixed(7, count.into()), name.0.into()),
            Expr::Call { callee, count, .. } => {
                let called = match tree.expr(callee) {
                    Expr::Local(local) => local.0.into(),
                    Expr::Field { name, .. } | Expr::Global(name) => name.0.into(),
                    _ => 0,
                };
                mixed(mixed(8, count.into()), called)
            }
            Expr::Binary { op, .. } => mixed(9, op as u64),
            _ => 0,
        }
    }
    let list = |kind: u64, list: List| tree.list(list).iter().fold(kind, |all, &id| mixed(all, value(tree, id)));
    match tree.stmts[at] {
        Stmt::Declare { names, values } => list(mixed(11, names.len.into()), values),
        Stmt::Assign { targets, values } if tree.list(targets).iter().all(|&to| matches!(tree.expr(to), Expr::Local(_))) => {
            list(mixed(11, targets.len.into()), values)
        }
        Stmt::Assign { targets, values } => list(list(12, targets), values),
        Stmt::Compound { op, target, value: by } => {
            mixed(mixed(mixed(13, op as u64), value(tree, target)), value(tree, by))
        }
        Stmt::Call(call) => mixed(14, value(tree, call)),
        Stmt::If { arms, .. } => mixed(15, arms.len.into()),
        Stmt::Do(_) => 16,
        // Like nothing else.
        _ => at as u64,
    }
}

/// The same without lines. `looks`: of this statement and of those behind it.
fn passes_alone(tree: &Tree, closed: &[Closed], looks: &[u64], start: usize, until: Id, at: usize) -> Option<Passes> {
    let end = at + looks.len();
    for length in 1..=PASS.min((end - at) / 3) {
        if looks[0] != looks[length] || looks[..2 * length] != looks[length..3 * length] {
            continue;
        }
        let same = |pass: usize| {
            let mut alike = Alike { numbers: Some(Vec::new()), ..Alike::new(tree) };
            (0..length).all(|part| alike.statements(at + part, at + pass * length + part))
        };
        let count = 1 + (1..(end - at) / length).take(WRITTEN_OUT + 1).take_while(|&pass| same(pass)).count();
        let size = closed.iter().take(count * length).map(|closed| closed.size).sum::<u32>() as usize;
        if count > WRITTEN_OUT {
            return None;
        }
        if count < 3 || size < LONE && !begins(tree, start, at) {
            continue;
        }
        if let Some((counter, calls)) = counts(tree, at, length, count) {
            if at >= start + length && begins_above(tree, at, length, count) {
                return None;
            }
            let last = at + count * length;
            if !escapes(tree, at..last, last..end, until) {
                return Some(Passes { length, passes: count, counter, calls });
            }
        }
    }
    None
}

/// Whether a variable begins above the first of some steps as a loop has it:
/// nobody adds three terms to 0, nor puts texts together one by one.
fn begins(tree: &Tree, start: usize, at: usize) -> bool {
    let Stmt::Compound { op, target, .. } = tree.stmts[at] else { return false };
    let Some(Stmt::Declare { names, values }) = tree.stmts[start..at].last() else { return false };
    let first = |list: List| tree.list(list).first().map(|&value| tree.expr(value));
    names.len == 1
        && tree.expr(target) == Expr::Local(tree.bindings[names.start as usize])
        && matches!(
            (op, first(*values)),
            (Binary::Add, Some(Expr::Number(0.0))) | (Binary::Mul, Some(Expr::Number(1.0))) | (Binary::Concat, Some(Expr::String(_)))
        )
}

/// Whether the passes are the end of a longer row, which is no loop then.
fn begins_above(tree: &Tree, at: usize, length: usize, passes: usize) -> bool {
    counts(tree, at - length, length, passes + 1).is_some()
}

/// Whether the passes are the same but for numbers that can all be made of one
/// that counts; and the calls put back in all but the first.
fn counts(tree: &Tree, at: usize, length: usize, passes: usize) -> Option<(Option<Counter>, Vec<Id>)> {
    let only_declares = tree.stmts[at..at + length].iter().all(|stmt| matches!(stmt, Stmt::Declare { .. }));
    if only_declares {
        return None;
    }
    // By place: the number of the first pass, and what the second adds to it.
    let mut places: Vec<(Id, f64, f64)> = Vec::new();
    let mut calls = Vec::new();
    for pass in 1..passes {
        let mut alike = Alike { numbers: Some(Vec::new()), ..Alike::new(tree) };
        if !(0..length).all(|part| alike.statements(at + part, at + pass * length + part)) {
            return None;
        }
        calls.append(&mut alike.calls);
        let numbers = alike.numbers.expect("asked for");
        if pass == 1 {
            places = numbers.iter().map(|&(id, first, second)| (id, first, second - first)).collect();
        }
        // `0` and `-0` are equal and not the same.
        let due = |&(_, first, more): &(Id, f64, f64)| if more == 0.0 { first } else { first + more * pass as f64 };
        if !numbers.iter().zip(&places).all(|(number, place)| number.2.to_bits() == due(place).to_bits()) {
            return None;
        }
    }
    places.retain(|place| place.2 != 0.0);
    if places.is_empty() {
        return Some((None, calls));
    }
    // Small enough to be exact whatever is done to them.
    let whole = |number: f64| {
        number.fract() == 0.0 && number.abs() < 2f64.powi(24) && !(number == 0.0 && number.is_sign_negative())
    };
    if !places.iter().all(|&(_, first, more)| whole(first) && whole(more)) {
        return None;
    }
    // What the counter may be, in the order of what is liked best.
    let mut best: Option<(u32, Counter)> = None;
    let mut look = |from: f64, step: f64| {
        let made = |&(place, first, more): &(Id, f64, f64)| Some((place, Made::of(from, step, first, more)?));
        let Some(places) = places.iter().map(made).collect::<Option<Vec<_>>>() else { return };
        let cost = places.iter().map(|place| place.1.cost()).sum::<u32>() + u32::from(step != 1.0);
        if best.as_ref().is_none_or(|best| cost < best.0) {
            best = Some((cost, Counter { places, from, step }));
        }
    };
    for step in [1.0, places[0].2] {
        let firsts = places.iter().filter(|place| place.2 % step == 0.0).map(|&(_, first, more)| first / (more / step));
        for from in [1.0, 0.0].into_iter().filter(|_| step == 1.0).chain(firsts.filter(|first| whole(*first)).take(8)) {
            look(from, step);
        }
    }
    let (_, counter) = best?;
    // Two numbers always make a progression.
    let sure = passes > 2 || counter.places.iter().any(|(_, made)| made.cost() == 0) && counter.step.abs() == 1.0;
    sure.then_some((Some(counter), calls))
}

/// Whether something behind the passes reads a variable declared in them.
fn escapes(tree: &Tree, passes: std::ops::Range<usize>, behind: std::ops::Range<usize>, until: Id) -> bool {
    let mut declared: Vec<Local> = Vec::new();
    for stmt in &tree.stmts[passes] {
        if let Stmt::Declare { names, .. } = stmt {
            declared.extend(&tree.bindings[names.range()]);
        }
    }
    !declared.is_empty() && mentions(tree, List { start: behind.start as u32, len: behind.len() as u32 }, until, &declared)
}

/// Whether statements, or the condition below them, have one of the variables.
fn mentions(tree: &Tree, list: List, until: Id, locals: &[Local]) -> bool {
    let mut blocks = vec![list];
    let mut values: Vec<Id> = Vec::new();
    values.extend((until != NONE).then_some(until));
    while let Some(block) = blocks.pop() {
        for &stmt in tree.block(block) {
            match stmt {
                Stmt::Declare { values: list, .. } | Stmt::Return(list) => values.extend(tree.list(list)),
                Stmt::Assign { targets, values: list } => {
                    values.extend(tree.list(targets));
                    values.extend(tree.list(list));
                }
                Stmt::Compound { target, value, .. } => values.extend([target, value]),
                Stmt::Call(call) => values.push(call),
                Stmt::If { arms, other } => {
                    blocks.push(other);
                    for arm in &tree.arms[arms.range()] {
                        values.push(arm.test);
                        blocks.push(arm.body);
                    }
                }
                Stmt::While { test: value, body } | Stmt::Repeat { body, until: value } => {
                    values.push(value);
                    blocks.push(body);
                }
                Stmt::Count { from, to, step, body, .. } => {
                    values.extend([from, to].into_iter().chain((step != NONE).then_some(step)));
                    blocks.push(body);
                }
                Stmt::Each { values: list, body, .. } => {
                    values.extend(tree.list(list));
                    blocks.push(body);
                }
                Stmt::Do(body) => blocks.push(body),
                Stmt::Break | Stmt::Continue => {}
            }
        }
        while let Some(value) = values.pop() {
            match tree.expr(value) {
                Expr::Local(local) if locals.contains(&local) => return true,
                Expr::Function(function) => {
                    let held = &tree.bindings[tree.functions[function.index()].captures.range()];
                    if held.iter().any(|local| locals.contains(local)) {
                        return true;
                    }
                }
                _ => tree.operands(value, &mut |operand| values.push(operand)),
            }
        }
    }
    false
}

fn write_loop(tree: &mut Tree, body: List, passes: usize, counter: Option<Counter>) -> Stmt {
    let local = Local(tree.locals.len() as u32);
    tree.locals.push(Variable { loops: true, invented: true, register: u8::MAX, ..Variable::default() });
    let (from, step) = match &counter {
        Some(counter) => (counter.from, counter.step),
        None => (1.0, 1.0),
    };
    for &(place, made) in counter.iter().flat_map(|counter| &counter.places) {
        made.write(tree, place, local);
    }
    let to = add(tree, Expr::Number(from + step * (passes - 1) as f64));
    let from = add(tree, Expr::Number(from));
    let step = if step == 1.0 { NONE } else { add(tree, Expr::Number(step)) };
    Stmt::Count { local, from, to, step, body }
}
