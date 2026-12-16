//! Statements which must survive *every* specialization of a helper.
//!
//! The ordinary first-statement test is unsound after constant substitution.
//! An if can lose either arm, a local can become a literal, and a snapshot
//! can turn into a direct call. Recognize only prefixes whose definitions
//! cannot be removed by any of those operations. Unknown means try the full
//! matcher, including competing helpers and their original priorities.

use super::{
    BinaryOperation, LValue, RValue, Select, Statement, TKind, Target, fold, is_import_path,
    is_match_trivia,
};
use crate::RcLocal;

#[derive(Clone, Copy, Default)]
pub(super) enum Prefix {
    #[default]
    Unknown,
    Tuple {
        left: usize,
        right: usize,
    },
    Scalars,
}

fn scalar(statement: &Statement) -> Option<(&RcLocal, &RValue)> {
    let Statement::Assign(a) = statement else {
        return None;
    };
    match (&a.left[..], &a.right[..]) {
        ([LValue::Local(local)], [value]) if a.prefix && !a.parallel && !a.compound => {
            Some((local, value))
        }
        _ => None,
    }
}

/// What specialize_rvalue never turns into a literal. Calls through
/// parameters may turn into builtins, so only fixed paths qualify here.
fn dynamic(value: &RValue) -> bool {
    match value {
        RValue::Call(call) | RValue::Select(Select::Call(call)) => {
            is_import_path(&call.value)
                && !fold::specialization_folds(call)
                && !matches!(&*call.value, RValue::Global(g) if g.0==b"type" || g.0==b"typeof")
        }
        RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) => {
            call.method != "format"
        }
        RValue::Index(_) | RValue::Table(_) | RValue::Closure(_) => true,
        _ => false,
    }
}

impl Prefix {
    pub fn of(t: &Target) -> Self {
        let Some(Statement::Assign(a)) = t.pat.first() else {
            return Self::Unknown;
        };
        // All declaration-dropping rules and guarded-select fusion require
        // one local initialized by one expression. A bare declaration is
        // never a constant snapshot. Permuting a tuple keeps both arities.
        if a.prefix && (a.left.len() != 1 || a.right.len() != 1) {
            return Self::Tuple {
                left: a.left.len(),
                right: a.right.len(),
            };
        }
        // A value helper can return its own local in the caller's result
        // register. Only void copies must keep both declarations here.
        if t.kind != TKind::Void || t.pat.len() < 2 {
            return Self::Unknown;
        }
        let (Some((x, init)), Some((y, RValue::Binary(expression)))) =
            (scalar(&t.pat[0]), scalar(&t.pat[1]))
        else {
            return Self::Unknown;
        };
        // The second declaration unconditionally reads the first in an
        // arithmetic operand. Neither declaration can fold to a literal.
        // Nor can an unread call become a statement or an import be used
        // solely as a callee. No conditional or closure motion is assumed.
        if x != y
            && !t.params.contains(x)
            && !t.params.contains(y)
            && dynamic(init)
            && matches!(
                expression.operation,
                BinaryOperation::Add
                    | BinaryOperation::Sub
                    | BinaryOperation::Mul
                    | BinaryOperation::Div
                    | BinaryOperation::IDiv
                    | BinaryOperation::Mod
                    | BinaryOperation::Pow
            )
            && [&*expression.left, &*expression.right]
                .iter()
                .any(|part| matches!(part,RValue::Local(local) if local==x))
        {
            return Self::Scalars;
        }
        Self::Unknown
    }

    /// A copy embedded in an expression has a single synthetic store
    /// with no declaration. Neither kind of mandatory prefix fits it.
    pub(super) fn allows_expression(self) -> bool {
        match self {
            Self::Unknown => true,
            Self::Tuple { .. } | Self::Scalars => false,
        }
    }

    pub fn possible(self, statements: &[Statement], raw: bool) -> bool {
        // Check a bounded prefix. Stop the proof on long runs of trivia
        // or argument temporaries rather than scanning the whole suffix.
        let mut head = statements.iter().take(8).filter(|s| !is_match_trivia(s));
        // Canonicalization can fuse an if into a store. A site can also
        // have extra one-value locals which fold_site_temps absorbs.
        let uncertain = |s: &Statement| raw && matches!(s, Statement::If(_));
        let temp = |s: &Statement| {
            matches!(s, Statement::Assign(a)
            if a.prefix && !a.parallel && matches!(&a.left[..], [LValue::Local(_)]) && a.right.len()==1)
        };
        match self {
            Self::Unknown => true,
            Self::Tuple { left, right } => {
                for statement in head {
                    if uncertain(statement) {
                        return true;
                    }
                    if temp(statement) {
                        continue;
                    }
                    return matches!(statement, Statement::Assign(a)
                        if a.prefix && a.left.len()==left && a.right.len()==right);
                }
                statements.len() > 8
            }
            Self::Scalars => {
                for _ in 0..2 {
                    let Some(statement) = head.next() else {
                        return statements.len() > 8;
                    };
                    if uncertain(statement) {
                        return true;
                    }
                    if !temp(statement) {
                        return false;
                    }
                }
                true
            }
        }
    }
}
