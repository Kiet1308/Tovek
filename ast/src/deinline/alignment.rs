//! Shape language of a helper after constant branches have disappeared.
//!
//! Compute all possible next statements once, walking the pattern backwards.
//! A window can only seed a specialization if some path consumes it. Tests
//! on values, target names and agreement between uses of a parameter are
//! deliberately absent here. Only the exact matcher may accept a call.

use super::{
    Arc, Block, FxHashMap, Mutex, RValue, RcLocal, Statement, Target, fold,
    sequence_has_terminal_tail,
};
use std::cell::{OnceCell, RefCell};
use std::mem::{Discriminant, discriminant};
use std::rc::Rc;

#[derive(Default)]
pub(super) struct Facts {
    pub prefix: OnceCell<super::required::Prefix>,
    pub spread: OnceCell<usize>,
    pub enables: OnceCell<(RcLocal, bool)>,
    search: OnceCell<Box<Search>>,
}

struct Search {
    paths: Option<Paths>,
    arms: RefCell<FxHashMap<*const Mutex<Block>, Rc<Arm>>>,
}

pub(super) struct Arm {
    pub statements: Vec<Statement>,
    pub exits: bool,
}

impl Facts {
    fn search(&self, target: &Target) -> &Search {
        self.search.get_or_init(|| {
            Box::new(Search {
                paths: Paths::compile(target),
                arms: Default::default(),
            })
        })
    }

    /// The immutable target owns these blocks throughout the search.
    /// Snapshot each arm once so the recursive matcher never holds a
    /// block lock while trying another arm or unifying a closure.
    pub fn arm(&self, target: &Target, block: &Arc<Mutex<Block>>) -> Rc<Arm> {
        let mut arms = self.search(target).arms.borrow_mut();
        arms.entry(Arc::as_ptr(block))
            .or_insert_with(|| {
                let statements = block.lock().0.clone();
                let exits = sequence_has_terminal_tail(&statements);
                Rc::new(Arm { statements, exits })
            })
            .clone()
    }

    pub fn may_align(&self, target: &Target, window: &[Statement]) -> bool {
        self.search(target)
            .paths
            .as_ref()
            .is_none_or(|paths| paths.accepts(window))
    }
}

// The high bit accepts the empty suffix. A bigger helper can always use
// the bounded matcher directly. No path truncation or search budget change.
const DONE: u64 = 1 << 63;

#[derive(PartialEq)]
enum Shape {
    Assign(bool, bool, usize, usize),
    Other(Discriminant<Statement>, usize),
    Result,
}

impl Shape {
    fn of(statement: &Statement) -> Self {
        let count = match statement {
            Statement::Assign(a) => {
                return Self::Assign(a.prefix, a.parallel, a.left.len(), a.right.len());
            }
            Statement::Call(c) => c.arguments.len(),
            Statement::MethodCall(c) => c.arguments.len(),
            Statement::Return(r) => r.values.len(),
            _ => 0,
        };
        Self::Other(discriminant(statement), count)
    }

    fn admits(&self, site: &Self) -> bool {
        self == site || matches!((self, site), (Self::Result, Self::Assign(_, _, 1, 1)))
    }
}

struct Step {
    shape: Shape,
    next: u64,
}

struct Paths {
    start: u64,
    steps: Vec<Step>,
    tables: u64,
}

impl Paths {
    fn compile(target: &Target) -> Option<Self> {
        let mut paths = Self {
            start: 0,
            steps: Vec::new(),
            tables: 0,
        };
        paths.start = paths.block(target, &target.pat, DONE, true)?;
        Some(paths)
    }

    fn block(
        &mut self,
        target: &Target,
        statements: &[Statement],
        mut next: u64,
        terminal: bool,
    ) -> Option<u64> {
        for (index, statement) in statements.iter().rev().enumerate() {
            if self.steps.len() >= 63 {
                return None;
            }
            let result = terminal && index == 0 && matches!(statement, Statement::Return(_));
            let mut here = 1 << self.steps.len();
            if matches!(statement, Statement::Assign(a) if matches!(&a.right[..], [RValue::Table(_)]))
            {
                self.tables |= here;
            }
            let shape = if result {
                Shape::Result
            } else {
                Shape::of(statement)
            };
            self.steps.push(Step { shape, next });
            if result {
                // A trailing return can also disappear when the result is unused.
                here |= DONE;
            }
            if let Statement::If(branch) = statement
                && target
                    .params
                    .iter()
                    .any(|param| fold::reads(&branch.condition, param) > 0)
            {
                for arm in [&branch.then_block, &branch.else_block] {
                    let arm = arm.lock();
                    let exits = sequence_has_terminal_tail(&arm.0);
                    here |= self.block(target, &arm.0, if exits { DONE } else { next }, exits)?;
                }
            }
            next = here;
        }
        Some(next)
    }

    fn accepts(&self, window: &[Statement]) -> bool {
        let mut states = self.start;
        for statement in window {
            if states & !DONE == 0 {
                return false;
            }
            // unfold_site_entries can match several pattern stores against
            // one table constructor. Do not reject such a suffix on width.
            if self.tables & states != 0
                && matches!(statement, Statement::Assign(a) if matches!(&a.right[..], [RValue::Table(_)]))
            {
                return true;
            }
            let site = Shape::of(statement);
            let mut active = states & !DONE;
            states = 0;
            while active != 0 {
                let step = &self.steps[active.trailing_zeros() as usize];
                active &= active - 1;
                if step.shape.admits(&site) {
                    states |= step.next;
                }
            }
        }
        states & DONE != 0
    }
}
