//! Whether two pieces of the tree say the same, and what follows from it: a
//! loop that Luau wrote out is a loop again.

use super::*;

/// Compares two pieces of the tree. Nothing with a function in it is like
/// anything else: every closure is an object of its own. Nor is a call put
/// back, which counts where it stands.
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
}

impl<'t> Alike<'t> {
    pub fn new(tree: &'t Tree) -> Self {
        Self { tree, values: Vec::new(), blocks: Vec::new(), locals: Vec::new(), numbers: None }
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
                x == y && marks == others && !marks.restored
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

/// `f(1) f(2) f(3)` from one line, as Luau writes out a short loop: a block
/// with `for i = 1, 3 do f(i) end` in its place. `above` is the line above it.
pub(super) fn find_repeats(tree: &mut Tree, closed: &mut Vec<Closed>, block: List, above: u32) -> Option<List> {
    let (mut at, first) = block.range().find_map(|at| Some((at, passes(tree, closed, block, above, at)?)))?;
    let known = |tree: &Tree, closed: &[Closed], at: usize| (tree.stmts[at], tree.lines_at(at), closed[at]);
    let mut made: Vec<_> = (block.start as usize..at).map(|at| known(tree, closed, at)).collect();
    let mut found = Some(first);
    let end = block.range().end;
    while at < end {
        if let Some((length, passes, counter)) = found.take().or_else(|| passes(tree, closed, block, above, at)) {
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
    let list = List { start: tree.stmts.len() as u32, len: made.len() as u32 };
    for (stmt, lines, known) in made {
        tree.stmts.push(stmt);
        tree.stmt_lines.push(lines);
        closed.push(known);
    }
    Some(list)
}

/// The numbers of the first pass that count, from where and by how much.
struct Counter {
    places: Vec<Id>,
    from: f64,
    step: f64,
}

/// The passes that begin at a statement: how long one is and how many.
fn passes(tree: &Tree, closed: &[Closed], block: List, above: u32, at: usize) -> Option<(usize, usize, Option<Counter>)> {
    let end = block.range().end;
    let line = closed[at].span.first;
    if line == 0 {
        return None;
    }
    for length in 1..=PASS.min((end - at) / 2) {
        let on_lines_of = |copy: usize| (0..length).all(|part| closed[copy + part].span == closed[at + part].span);
        if closed[at + length].span.first != line || !on_lines_of(at + length) {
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
        if count > PASSES || pass.first == pass.last && !apart {
            continue;
        }
        if let Some(counter) = counts(tree, at, length, count) {
            let last = at + count * length;
            if !escapes(tree, at..last, last..end) {
                return Some((length, count, counter));
            }
        }
    }
    None
}

/// Whether the passes are the same but for numbers that all count alike.
fn counts(tree: &Tree, at: usize, length: usize, passes: usize) -> Option<Option<Counter>> {
    let only_declares = tree.stmts[at..at + length].iter().all(|stmt| matches!(stmt, Stmt::Declare { .. }));
    if only_declares {
        return None;
    }
    // By place: the number of the first pass, and what the second adds to it.
    let mut places: Vec<(Id, f64, f64)> = Vec::new();
    for pass in 1..passes {
        let mut alike = Alike { numbers: Some(Vec::new()), ..Alike::new(tree) };
        if !(0..length).all(|part| alike.statements(at + part, at + pass * length + part)) {
            return None;
        }
        let numbers = alike.numbers.expect("asked for");
        if pass == 1 {
            places = numbers.into_iter().map(|(id, first, second)| (id, first, second - first)).collect();
        } else if !numbers.iter().zip(&places).all(|(number, place)| number.2 == place.1 + place.2 * pass as f64) {
            return None;
        }
    }
    places.retain(|place| place.2 != 0.0);
    let Some(&(_, from, step)) = places.first() else { return Some(None) };
    let whole = |number: f64| number.fract() == 0.0 && number.abs() < 2f64.powi(31) && !(number == 0.0 && number.is_sign_negative());
    // Two numbers always make a progression.
    let counts = whole(from)
        && whole(step)
        && places.iter().all(|place| place.1.to_bits() == from.to_bits() && place.2 == step)
        && (passes > 2 || step.abs() == 1.0);
    counts.then(|| Some(Counter { places: places.iter().map(|place| place.0).collect(), from, step }))
}

/// Whether something behind the passes reads a variable declared in them.
fn escapes(tree: &Tree, passes: std::ops::Range<usize>, behind: std::ops::Range<usize>) -> bool {
    let mut declared: Vec<Local> = Vec::new();
    for stmt in &tree.stmts[passes] {
        if let Stmt::Declare { names, .. } = stmt {
            declared.extend(&tree.bindings[names.range()]);
        }
    }
    !declared.is_empty() && mentions(tree, List { start: behind.start as u32, len: behind.len() as u32 }, &declared)
}

/// Whether statements read or write one of the variables.
fn mentions(tree: &Tree, list: List, locals: &[Local]) -> bool {
    let mut blocks = vec![list];
    let mut values: Vec<Id> = Vec::new();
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
    for place in counter.iter().flat_map(|counter| &counter.places) {
        tree.exprs[place.index()] = Expr::Local(local);
    }
    let to = add(tree, Expr::Number(from + step * (passes - 1) as f64));
    let from = add(tree, Expr::Number(from));
    let step = if step == 1.0 { NONE } else { add(tree, Expr::Number(step)) };
    Stmt::Count { local, from, to, step, body }
}
