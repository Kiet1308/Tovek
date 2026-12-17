//! Canonical helper windows within a single revision of a block.
//!
//! Most queries refer to a contiguous source range. Only a structured
//! statement has children to normalize. Its middle and tail forms differ
//! only for an if. Lend out one slice at a time, swapping in that tail
//! instead of cloning the preceding expressions on each change of width.

use super::{
    Statement, canon, canon_statement, distributes_return, is_foldable_guard, is_match_trivia,
};
use rustc_hash::FxHashMap;
use std::{collections::hash_map::Entry, ops::Range};

enum Layout {
    Source(Range<usize>),
    Shared(Range<usize>),
    Folded(Vec<Statement>),
}

/// A returning branch may absorb the rest of a window. Keep that fact
/// separate from the transformations inside the branch itself. The same
/// statement can be the tail of one window and the middle of another.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Form {
    Plain,
    Returns,
    Rebuild,
}

#[derive(PartialEq, Eq)]
enum Leaf {
    Other,
    Result,
    Store(u64),
}

fn leaf(stmts: &[Statement]) -> Leaf {
    match stmts {
        [Statement::Return(_)] => Leaf::Result,
        [Statement::Assign(a)] if !a.prefix && !a.parallel && !a.compound => {
            match (&a.left[..], &a.right[..]) {
                ([crate::LValue::Local(x)], [_]) => Leaf::Store(x.stable_id()),
                _ => Leaf::Other,
            }
        }
        _ => Leaf::Other,
    }
}

impl Form {
    fn of(node: &Statement) -> Self {
        if is_match_trivia(node) {
            return Self::Rebuild;
        }
        if matches!(node, Statement::Return(_)) {
            return Self::Returns;
        }
        let mut result = Self::Plain;
        let mut previous = Leaf::Other;
        for child in super::nested_blocks(node) {
            let child = child.lock();
            let arm = &child.0[..];
            // A trailing void return may vanish. A declaration followed
            // by a scalar select return may collapse into one statement.
            if arm.last().is_some_and(void)
                || matches!(arm, [.., Statement::Assign(_), Statement::Return(_)])
            {
                return Self::Rebuild;
            }
            // Only a pair of scalar returns or stores of the same local
            // can form a diamond. Never lock both child blocks together.
            let current = leaf(arm);
            if current != Leaf::Other && previous == current {
                return Self::Rebuild;
            }
            previous = current;
            for (i, statement) in arm.iter().enumerate() {
                let nested = Self::of(statement);
                if !nested.borrowable(statement, i + 1 == arm.len()) {
                    return Self::Rebuild;
                }
                if nested == Self::Returns {
                    result = Self::Returns;
                }
            }
        }
        result
    }

    fn borrowable(self, node: &Statement, last: bool) -> bool {
        match self {
            Self::Plain => true,
            Self::Returns => last || !matches!(node, Statement::If(_)),
            Self::Rebuild => false,
        }
    }
}

fn direct(stmts: &[Statement], range: Range<usize>, facts: &mut Vec<Option<Form>>) -> bool {
    let end = range.end;
    range.into_iter().all(|i| {
        if !crate::source_lines::compound(&stmts[i]) {
            return !is_match_trivia(&stmts[i]);
        }
        if facts.len() <= i {
            facts.resize(stmts.len(), None);
        }
        facts[i]
            .get_or_insert_with(|| Form::of(&stmts[i]))
            .borrowable(&stmts[i], i + 1 == end)
    })
}

fn void(statement: &Statement) -> bool {
    matches!(statement, Statement::Return(ret) if ret.values.is_empty())
}

impl Layout {
    fn of(stmts: &[Statement], range: Range<usize>, facts: &mut Vec<Option<Form>>) -> Self {
        // N2 removes placeholders. N1 drops a single trailing void return.
        let mut indices = range.clone().filter(|&i| !is_match_trivia(&stmts[i]));
        let Some(mut tail) = indices.next_back() else {
            return Self::Source(0..0);
        };
        if void(&stmts[tail]) {
            let Some(previous) = indices.next_back() else {
                return Self::Source(0..0);
            };
            tail = previous;
        }
        let previous = indices.next_back();
        let first = indices.next().or(previous).unwrap_or(tail);
        let real = first..tail + 1;
        if direct(stmts, real.clone(), facts) {
            return Self::Source(real);
        }
        // A returning arm may absorb any suffix (N3). A final return may
        // also be distributed to both arms of the immediately preceding if.
        if previous.is_some_and(|i| {
            matches!(&stmts[i], Statement::If(f)
            if distributes_return(f, std::slice::from_ref(&stmts[tail])))
        }) || stmts[first..tail]
            .iter()
            .any(|s| is_match_trivia(s) || is_foldable_guard(s))
        {
            return Self::Folded(canon(&stmts[range]));
        }
        Self::Shared(real)
    }
}

#[derive(Default)]
pub(super) struct Windows {
    layouts: FxHashMap<(usize, usize), Layout>,
    forms: Forms,
    unchanged: Vec<Option<Form>>,
    /// Return candidates always end at the end of the block. Keep the
    /// independently charged return cache separate from ordinary windows.
    returned: Option<Option<Vec<Statement>>>,
}

impl Windows {
    /// A position change discards its charges and folded windows, while
    /// structurally independent forms remain valid.
    pub fn clear(&mut self) {
        self.layouts.clear();
        self.returned = None;
    }

    pub fn spliced(&mut self, stmts: &[Statement], start: usize, removed: usize, added: usize) {
        self.clear();
        self.unchanged.truncate(start);
        self.forms.spliced(stmts, start, removed, added)
    }

    pub fn returned<'a>(&'a mut self, suffix: &'a [Statement]) -> &'a [Statement] {
        self.returned
            .get_or_insert_with(|| {
                (suffix.last().is_some_and(void)
                    || suffix
                        .iter()
                        .enumerate()
                        .any(|(i, node)| !Form::of(node).borrowable(node, i + 1 == suffix.len())))
                .then(|| canon(suffix))
            })
            .as_deref()
            .unwrap_or(suffix)
    }

    /// Charge a new window once even if the returned slice is borrowed.
    /// A failed reservation does not populate the position cache.
    pub fn get<'a>(
        &'a mut self,
        stmts: &'a [Statement],
        start: usize,
        width: usize,
        charge: impl FnOnce() -> bool,
    ) -> &'a [Statement] {
        let layout = match self.layouts.entry((start, width)) {
            Entry::Vacant(entry) => {
                if !charge() {
                    return &[];
                }
                entry.insert(Layout::of(stmts, start..start + width, &mut self.unchanged))
            }
            Entry::Occupied(entry) => entry.into_mut(),
        };
        match layout {
            Layout::Source(range) => &stmts[range.clone()],
            Layout::Folded(owned) => owned,
            Layout::Shared(range) => self.forms.read(stmts, range.clone()),
        }
    }

    #[cfg(test)]
    pub fn materialized(&self) -> usize {
        self.forms.middle.len() + self.forms.tails.len()
    }
}

#[derive(Default)]
struct Forms {
    /// The run of statements already requested, starting at `begin`. A
    /// disjoint query need not canonicalize a large unobserved gap.
    begin: usize,
    middle: Vec<Statement>,
    tails: FxHashMap<usize, Statement>,
    /// At most one tail is installed in middle. Its previous form, if
    /// already requested, stays in the tail entry until the read ends.
    /// An absent entry means the tail was appended. Only build a middle
    /// form when some window actually continues past it.
    installed: Option<usize>,
}

impl Forms {
    fn restore(&mut self) {
        if let Some(i) = self.installed.take() {
            if let Some(middle) = self.tails.get_mut(&i) {
                std::mem::swap(&mut self.middle[i - self.begin], middle);
            } else {
                debug_assert_eq!(self.begin + self.middle.len(), i + 1);
                self.tails.insert(i, self.middle.pop().unwrap());
            }
        }
    }

    fn read(&mut self, stmts: &[Statement], range: Range<usize>) -> &[Statement] {
        self.restore();
        let last = range.end - 1;
        let tail = || canon_statement(stmts[last].clone(), true);
        if range.len() == 1 {
            return std::slice::from_ref(self.tails.entry(last).or_insert_with(tail));
        }
        if self.middle.is_empty()
            || range.start < self.begin
            || range.start > self.begin + self.middle.len()
        {
            self.middle.clear();
            self.begin = range.start;
        }
        let end = self.begin + self.middle.len();
        let as_tail = matches!(stmts[last], Statement::If(_));
        let needed = if as_tail { last } else { range.end };
        if needed > end {
            let tails = &mut self.tails;
            self.middle.extend((end..needed).map(|i| {
                let statement = &stmts[i];
                // A loop backedge always stops tail propagation. The same
                // canonical body works in a singleton, in the middle and at
                // the end. Keep it across disjoint reads of this revision.
                if matches!(
                    statement,
                    Statement::While(_)
                        | Statement::Repeat(_)
                        | Statement::NumericFor(_)
                        | Statement::GenericFor(_)
                ) {
                    tails
                        .entry(i)
                        .or_insert_with(|| canon_statement(statement.clone(), false))
                        .clone()
                } else {
                    canon_statement(statement.clone(), false)
                }
            }));
        }
        if as_tail {
            if last == self.begin + self.middle.len() {
                self.middle
                    .push(self.tails.remove(&last).unwrap_or_else(tail));
            } else {
                let replacement = self.tails.entry(last).or_insert_with(tail);
                std::mem::swap(&mut self.middle[last - self.begin], replacement);
            }
            self.installed = Some(last);
        }
        &self.middle[range.start - self.begin..range.end - self.begin]
    }

    fn spliced(&mut self, stmts: &[Statement], start: usize, removed: usize, added: usize) {
        self.restore();
        // Retain a tail only at an unchanged position.
        self.tails
            .retain(|&i, _| i < start || (removed == added && i >= start + removed));
        let end = self.begin + self.middle.len();
        if start >= end || self.middle.is_empty() {
            return;
        }
        if start + removed <= self.begin {
            self.begin = self.begin - removed + added;
        } else if start < self.begin {
            self.middle.clear();
        } else if start + removed >= end {
            self.middle.truncate(start - self.begin);
        } else {
            let at = start - self.begin;
            self.middle.splice(
                at..at + removed,
                stmts[start..start + added]
                    .iter()
                    .map(|s| canon_statement(s.clone(), false)),
            );
        }
    }
}
