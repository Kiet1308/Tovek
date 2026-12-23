//! Loops Luau `-O2` unrolled roll back up: `for i = 1, 7 do
//! buffer.writeu8(g, i, 255) end` printed as seven calls before. Only the
//! copies of an unrolled loop repeat one run of source lines, so consecutive
//! groups of statements on the same lines, equal but for numbers that count
//! along with the groups, are a `for` over those numbers. Luau unrolls the
//! loop into the same copies again.

use rustc_hash::FxHashSet;

use crate::{Block, LValue, Literal, LocalRw, NumericFor, RValue, RcLocal, Statement, Traverse};

/// The most statements one copy may have, and the most copies.
const MAX_BODY: usize = 8;
const MAX_COPIES: usize = 32;

pub fn reroll_unrolled_loops(body: &mut Block, globals: &crate::ChunkGlobals) {
    crate::functions::each(body, |block, _| walk(block, globals));
}

fn walk(block: &mut Block, globals: &crate::ChunkGlobals) {
    for statement in &block.0 {
        crate::functions::child_blocks(statement, &mut |child| walk(child, globals));
    }
    let mut lines: Vec<Option<u32>> = block.0.iter().map(|statement| line(statement, globals)).collect();
    let mut at = 0;
    while at + 1 < block.0.len() {
        // Two equal lines in a row start every run.
        if lines[at].is_some() && lines[at..].iter().skip(1).take(MAX_BODY).any(|line| *line == lines[at])
            && let Some((end, rolled)) = roll_at(&block.0, &lines, at)
        {
            block.0.splice(at..end, [rolled]);
            lines.splice(at..end, [None]);
        }
        at += 1;
    }
}

/// The line a copy repeats for `statement` (an `if`'s is its condition's),
/// where that is the function's own: a copy of a function Luau inlined
/// repeats that function's lines.
fn line(statement: &Statement, globals: &crate::ChunkGlobals) -> Option<u32> {
    let lines = lines_of(statement);
    lines.first().filter(|_| !globals.is_copied(lines))
}

fn lines_of(statement: &Statement) -> crate::source_lines::SourceLines {
    match statement {
        Statement::If(branch) => crate::source_lines::value(&branch.condition),
        _ => crate::source_lines::statement(statement),
    }
}

/// The loop a run starting at `at` rolls up to, and where the run ends;
/// `lines`: [`line`] of each statement.
fn roll_at(statements: &[Statement], lines: &[Option<u32>], at: usize) -> Option<(usize, Statement)> {
    let lines = &lines[at..lines.len().min(at + MAX_BODY * MAX_COPIES)];
    for body in 1..=MAX_BODY {
        if 2 * body > lines.len() || lines[body - 1].is_none() {
            break;
        }
        let first = &lines[..body];
        let mut copies = 1;
        while copies < MAX_COPIES && (copies + 1) * body <= lines.len() && lines[copies * body..(copies + 1) * body] == *first {
            copies += 1;
        }
        let end = at + copies * body;
        // `x:Destroy(); x:Destroy()` is written on one line too; a loop's
        // body alone on its line has the `for` line above it and the `end`
        // line below with no code.
        let one_line = first.iter().all(|line| *line == first[0]);
        let apart = || {
            let line = first[0].unwrap_or(0);
            // The block's own start or end, or a statement of unknown lines,
            // shows nothing either way: one side shows the gap.
            let above = at.checked_sub(1).and_then(|before| crate::source_lines::statement(&statements[before]).last());
            let below = statements.get(end).and_then(|after| lines_of(after).first());
            let gap_above = above.map(|above| above + 1 < line);
            let gap_below = below.map(|below| below > line + 1);
            gap_above.unwrap_or(true) && gap_below.unwrap_or(true) && (gap_above.is_some() || gap_below.is_some())
        };
        if copies >= 2 && (!one_line || apart()) && let Some(rolled) = roll(&statements[at..end], body, &statements[end..]) {
            return Some((end, rolled));
        }
    }
    None
}

/// The loop whose copies `run` is, `body` statements each, before `after`.
fn roll(run: &[Statement], body: usize, after: &[Statement]) -> Option<Statement> {
    // `local a, b = {}, {}` is two declarations on one line, no loop: a copy
    // does something besides declaring.
    let declares = |statement: &Statement| matches!(statement, Statement::Assign(assign) if assign.prefix);
    if !run.iter().all(plain) || run[..body].iter().all(declares) {
        return None;
    }
    // Locals of the body are the loop's alone.
    let mut declared = FxHashSet::default();
    crate::deinline::collect_declared_locals(run, &mut declared);
    if declared.iter().any(|local| crate::deinline::count_local_reads(after, local) > 0 || writes(after, local)) {
        return None;
    }
    // The first copy with each number a hole, then what each copy has there.
    let mut template = crate::simplify_gotos::deep_clone_block(&Block(run[..body].to_vec())).0;
    let mut holes = Vec::new();
    for statement in &mut template {
        statement.visit_lvalues_mut(&mut |left| {
            left.visit_rvalues_mut(&mut |value| { hole(value, &mut holes); true });
            true
        });
        statement.visit_rvalues_mut(&mut |value| { hole(value, &mut holes); true });
        if let Statement::If(branch) = statement {
            for block in [&branch.then_block, &branch.else_block] {
                for inner in &mut block.lock().0 {
                    inner.visit_lvalues_mut(&mut |left| {
                        left.visit_rvalues_mut(&mut |value| { hole(value, &mut holes); true });
                        true
                    });
                    inner.visit_rvalues_mut(&mut |value| { hole(value, &mut holes); true });
                }
            }
        }
    }
    let params: FxHashSet<RcLocal> = holes.iter().cloned().collect();
    let copies = run.len() / body;
    let mut columns = vec![Vec::with_capacity(copies); holes.len()];
    for copy in run.chunks(body) {
        let bindings = crate::factor_common_tails::block_bindings_with_params(&template, copy, &params)?;
        for (column, hole) in columns.iter_mut().zip(&holes) {
            match bindings.params.get(hole) {
                Some(RValue::Literal(Literal::Number(number))) => column.push(*number),
                _ => return None,
            }
        }
    }
    // Every number that changes counts along one progression.
    let same = |a: &[f64], b: &[f64]| a.iter().zip(b).all(|(a, b)| a.to_bits() == b.to_bits());
    let mut counted: Option<&Vec<f64>> = None;
    for column in &columns {
        if same(column, &vec![column[0]; copies]) {
            continue;
        }
        match counted {
            Some(counted) if same(counted, column) => {}
            Some(_) => return None,
            None => counted = Some(column),
        }
    }
    let (first, last, step) = match counted {
        None => (1.0, copies as f64, 1.0),
        Some(numbers) => {
            let step = numbers[1] - numbers[0];
            let whole = |number: f64| number.fract() == 0.0 && number.abs() < 2_147_483_648.0;
            // A counter reaches `0`, never `-0`.
            if step == 0.0 || !numbers.iter().enumerate().all(|(at, number)| whole(*number)
                && number.to_bits() == (numbers[0] + at as f64 * step).to_bits()) {
                return None;
            }
            (numbers[0], numbers[copies - 1], step)
        }
    };
    let counter = RcLocal::default();
    let mut filled = |value: &mut RValue| {
        fill(value, &holes, &columns, &counter);
        true
    };
    for statement in &mut template {
        statement.visit_lvalues_mut(&mut |left| left.visit_rvalues_mut(&mut filled));
        statement.visit_rvalues_mut(&mut filled);
        if let Statement::If(branch) = statement {
            for block in [&branch.then_block, &branch.else_block] {
                for inner in &mut block.lock().0 {
                    inner.visit_lvalues_mut(&mut |left| left.visit_rvalues_mut(&mut filled));
                    inner.visit_rvalues_mut(&mut filled);
                }
            }
        }
    }
    let number = |number: f64| RValue::Literal(Literal::Number(number));
    Some(NumericFor::new(number(first), number(last), number(step), counter, Block(template)).into())
}

fn hole(value: &mut RValue, holes: &mut Vec<RcLocal>) {
    if let RValue::Literal(Literal::Number(_)) = value {
        let hole = RcLocal::default();
        holes.push(hole.clone());
        *value = RValue::Local(hole);
        return;
    }
    value.visit_rvalues_mut(&mut |child| { hole(child, holes); true });
}

fn fill(value: &mut RValue, holes: &[RcLocal], columns: &[Vec<f64>], counter: &RcLocal) {
    if let RValue::Local(local) = value && let Some(at) = holes.iter().position(|hole| hole == local) {
        let column = &columns[at];
        *value = if column.iter().all(|number| number.to_bits() == column[0].to_bits()) {
            RValue::Literal(Literal::Number(column[0]))
        } else {
            RValue::Local(counter.clone())
        };
        return;
    }
    value.visit_rvalues_mut(&mut |child| { fill(child, holes, columns, counter); true });
}

/// A statement a copy may hold: no way out of an enclosing loop, no loop of
/// its own, no function literal (made anew each run, capturing per copy).
fn plain(statement: &Statement) -> bool {
    fn closure(value: &RValue) -> bool {
        matches!(value, RValue::Closure(_)) || !value.visit_rvalues(&mut |child| !closure(child))
    }
    let simple = match statement {
        Statement::Break(_) | Statement::Continue(_) | Statement::Goto(_) | Statement::Label(_) => false,
        Statement::Empty(_) | Statement::Comment(_) => false,
        Statement::While(_) | Statement::Repeat(_) | Statement::NumericFor(_) | Statement::GenericFor(_) => false,
        Statement::If(branch) => [&branch.then_block, &branch.else_block].iter().all(|block| {
            block.lock().0.iter().all(|inner| !matches!(inner, Statement::If(_)) && plain(inner))
        }),
        _ => true,
    };
    simple
        && statement.visit_rvalues(&mut |value| !closure(value))
        && statement.visit_lvalues(&mut |left: &LValue| left.visit_rvalues(&mut |value| !closure(value)))
}

/// Whether `statements` assign `local`, at any depth.
fn writes(statements: &[Statement], local: &RcLocal) -> bool {
    statements.iter().any(|statement| {
        let mut written = !statement.visit_local_writes(&mut |write| write != local);
        crate::functions::child_blocks(statement, &mut |block| written = written || writes(&block.0, local));
        written
    })
}
