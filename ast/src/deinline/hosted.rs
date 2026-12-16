//! A direct copy of a returned expression is a single assignment into a
//! fresh result cell. No user expression can refer to that cell. Keep the
//! actual value borrowed while checking when its operands are read and
//! which bindings a closure constructed inside it could write.
use super::{RValue, RcLocal, Statement, collect_written, collect_written_in_closures};
use rustc_hash::FxHashSet;

#[derive(Clone, Copy)]
pub(super) enum MatchedRegion<'a> {
    Statements(&'a [Statement]),
    Expression(&'a RValue),
}

impl<'a> MatchedRegion<'a> {
    pub(super) fn statements(self) -> Option<&'a [Statement]> {
        match self {
            Self::Statements(stmts) => Some(stmts),
            Self::Expression(_) => None,
        }
    }

    pub(super) fn late_read(self, local: &RcLocal, may_change: &impl Fn(&RValue) -> bool) -> bool {
        match self {
            Self::Statements(stmts) => {
                crate::evaluation_order::region_late_read_conflict(stmts, local, may_change)
            }
            Self::Expression(value) => {
                crate::evaluation_order::value_late_operand_conflict(value, local, may_change)
            }
        }
    }

    pub(super) fn writes(self) -> FxHashSet<RcLocal> {
        let mut writes = FxHashSet::default();
        match self {
            Self::Statements(stmts) => collect_written(stmts, &mut writes),
            Self::Expression(value) => collect_written_in_closures(value, &mut writes),
        }
        writes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Assign, Block, Call, Closure, Function, Global, IfExpression, Literal, Select, Table,
        Upvalue,
    };
    use by_address::ByAddress;
    use parking_lot::Mutex;
    use triomphe::Arc;

    #[test]
    fn a_view_matches_a_fresh_store_for_reads_and_nested_writes() {
        let (read, written, fresh) = (RcLocal::default(), RcLocal::default(), RcLocal::default());
        let call = Call::new(
            Global::from("probe").into(),
            vec![
                read.clone().into(),
                Call::new(Global::from("effect").into(), vec![]).into(),
            ],
        );
        let function = Function {
            body: Block(vec![
                Assign::new(vec![written.clone().into()], vec![Literal::Nil.into()]).into(),
            ]),
            ..Default::default()
        };
        let closure: RValue = Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(function))),
            upvalues: vec![Upvalue::Ref(written.clone())],
        }
        .into();
        let choice = IfExpression::new(read.clone().into(), closure.clone(), call.clone().into());
        let cases = [
            (call.clone().into(), true, false),
            (RValue::Select(Select::Call(call.clone())), true, false),
            (closure.clone(), false, true),
            (choice.into(), true, true),
            (
                Table::new(vec![(Some(call.into()), closure)]).into(),
                true,
                true,
            ),
            (read.clone().into(), false, false),
        ];
        let change = |v: &RValue| matches!(v, RValue::Call(_));
        for (value, late, writes) in cases {
            let statement = [Assign::new(vec![fresh.clone().into()], vec![value.clone()]).into()];
            let stored = MatchedRegion::Statements(&statement);
            let view = MatchedRegion::Expression(&value);
            let mut expected = stored.writes();
            assert!(expected.remove(&fresh));
            assert_eq!(view.writes(), expected);
            assert_eq!(expected.contains(&written), writes);
            assert_eq!(view.late_read(&read, &change), late);
            for id in [&read, &written, &fresh] {
                assert_eq!(view.late_read(id, &change), stored.late_read(id, &change));
            }
        }
    }

    #[test]
    fn mandatory_prefixes_never_fit_one_expression_store() {
        use super::super::required::Prefix;
        let store =
            [Assign::new(vec![RcLocal::default().into()], vec![Literal::Nil.into()]).into()];
        for prefix in [
            Prefix::Unknown,
            Prefix::Scalars,
            Prefix::Tuple { left: 1, right: 0 },
            Prefix::Tuple { left: 2, right: 1 },
        ] {
            assert_eq!(prefix.allows_expression(), prefix.possible(&store, false));
        }
    }
}
