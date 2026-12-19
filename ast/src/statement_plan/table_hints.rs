//! Luau's table-size prediction follows a named empty constructor and
//! its subsequent stores, even inside nested functions. An extra field
//! hint can change iteration order. Preserve explicitly recorded empty
//! allocations by grouping the initializer when bracket spelling alone
//! cannot keep the predictor from adding slots.
//!
//! One predicted field changes nothing: the first key stored into a table
//! of no slots makes it one slot, the table a single predicted field starts
//! as. From two fields on the tables differ (in the VM, 1 of 1,000 random
//! store sequences walked differently with two fields, 445 with three, none
//! with one), so only then is the initializer grouped.
use crate::{Assign, LValue, Literal, RValue, Select, Statement, TableShape, formatter::Formatter};
use rustc_hash::{FxHashMap, FxHashSet};

#[derive(Default)]
pub(crate) struct TableHints {
    empty: FxHashMap<u64, Predicted>,
    small_loops: FxHashSet<u64>,
}

/// What the compiler would size a plain `{}` from.
#[derive(Default)]
struct Predicted {
    /// The fields stored with a dot, each once.
    fields: Vec<Vec<u8>>,
    /// A store at `[1]`, or at the counter of a short loop from one.
    indexed: bool,
}

impl Predicted {
    fn grouped(&self) -> bool {
        self.indexed || self.fields.len() > 1
    }
}

fn empty(value: &RValue) -> bool {
    let table = match value {
        RValue::Table(table) => table,
        RValue::Call(call) | RValue::Select(Select::Call(call)) if matches!(&*call.value,RValue::Global(name) if name.0 == b"setmetatable") =>
        {
            let [RValue::Table(table), _] = &call.arguments[..] else {
                return false;
            };
            table
        }
        _ => return false,
    };
    table.0.is_empty() && matches!(table.2, TableShape::NewTable { hash: 0, array: 0 })
}

impl TableHints {
    pub(crate) fn observe(&mut self, statement: &Statement) {
        let a = match statement {
            Statement::Assign(a) => a,
            Statement::NumericFor(n)
                if matches!(n.initial, RValue::Literal(Literal::Number(1.0)))
                    && matches!(n.step, RValue::Literal(Literal::Number(1.0)))
                    && matches!(n.limit,RValue::Literal(Literal::Number(v)) if (1.0..=16.0).contains(&v)) =>
            {
                self.small_loops.insert(n.counter.stable_id());
                return;
            }
            _ => return,
        };
        if a.prefix {
            if let ([LValue::Local(local)], [value]) = (&a.left[..], &a.right[..])
                && empty(value)
            {
                self.empty.entry(local.stable_id()).or_default();
            }
            return;
        }
        if self.empty.is_empty() {
            return;
        }
        for left in &a.left {
            let LValue::Index(index) = left else { continue };
            let RValue::Local(local) = &*index.left else {
                continue;
            };
            let Some(predicted) = self.empty.get_mut(&local.stable_id()) else {
                continue;
            };
            match &*index.right {
                RValue::Literal(Literal::String(name)) => {
                    if Formatter::<String>::is_valid_name(name)
                        && (matches!(&a.right[..], [RValue::Closure(_)])
                            || !local.0.lock().4.bracket_stores)
                        && !predicted.fields.contains(name)
                    {
                        predicted.fields.push(name.clone());
                    }
                }
                RValue::Literal(Literal::Number(1.0)) => predicted.indexed = true,
                RValue::Local(counter) => predicted.indexed |= self.small_loops.contains(&counter.stable_id()),
                _ => {}
            }
        }
    }

    pub(crate) fn needed(&self) -> bool {
        self.empty.values().any(Predicted::grouped)
    }

    pub(crate) fn grouped(&self, a: &Assign) -> bool {
        a.prefix
            && matches!((&a.left[..],&a.right[..]),([LValue::Local(local)],[value])
            if empty(value) && self.empty.get(&local.stable_id()).is_some_and(Predicted::grouped))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Block, Call, Closure, Function, Global, Index, Local, NumericFor, RcLocal, Table, Upvalue,
    };
    use by_address::ByAddress;
    use parking_lot::Mutex;
    use triomphe::Arc;

    const ZERO: TableShape = TableShape::NewTable { hash: 0, array: 0 };
    fn receiver() -> RcLocal {
        RcLocal::new(Local::new(Some("receiver".into())))
    }
    fn new_table(shape: TableShape) -> RValue {
        Table(Vec::new(), Default::default(), shape).into()
    }
    fn init(id: &RcLocal, value: RValue) -> Assign {
        Assign {
            prefix: true,
            ..Assign::new(vec![id.clone().into()], vec![value])
        }
    }
    fn write(id: &RcLocal, key: RValue) -> Statement {
        Assign::new(
            vec![Index::new(id.clone().into(), key).into()],
            vec![Literal::Boolean(true).into()],
        )
        .into()
    }
    fn field(s: &str) -> RValue {
        Literal::String(s.as_bytes().to_vec()).into()
    }

    #[test]
    fn allocation_hints_distinguish_bindings_and_nested_function_stores() {
        let (outer, other) = (receiver(), receiver());
        let local = init(&outer, new_table(ZERO));
        let mut facts = TableHints::default();
        facts.observe(&local.clone().into());
        facts.observe(&write(&other, field("alias")));
        assert!(!facts.grouped(&local));
        let closure = Closure {
            node_origin: Default::default(),
            upvalues: vec![Upvalue::Ref(outer.clone())],
            function: ByAddress(Arc::new(Mutex::new(Function {
                body: Block(vec![write(&outer, field("member")), write(&outer, field("other"))]),
                ..Default::default()
            }))),
        };
        let body = Block(vec![
            local.into(),
            crate::Return::new(vec![closure.into()]).into(),
        ]);
        let baseline = Arc::count(&outer.0.0);
        assert!(
            body.to_string().starts_with("local receiver = ({})"),
            "{body}"
        );
        assert_eq!(Arc::count(&outer.0.0), baseline);
    }

    #[test]
    fn preallocated_tables_and_unpredicted_keys_keep_plain_spelling() {
        for (shape, key, grouped) in [
            (ZERO, field("valid"), true),
            (ZERO, field("not a name"), false),
            (ZERO, Literal::Number(1.0).into(), true),
            (ZERO, Literal::Number(2.0).into(), false),
            (TableShape::Unknown, field("valid"), false),
            (
                TableShape::NewTable { hash: 4, array: 0 },
                field("valid"),
                false,
            ),
            (
                TableShape::NewTable { hash: 0, array: 4 },
                Literal::Number(1.0).into(),
                false,
            ),
        ] {
            let table = receiver();
            for wrap in [false, true] {
                let mut value = new_table(shape);
                if wrap {
                    value = Call::new(
                        Global::from("setmetatable").into(),
                        vec![value, Global::from("meta").into()],
                    )
                    .into();
                }
                let decl = init(&table, value);
                let mut facts = TableHints::default();
                facts.observe(&decl.clone().into());
                assert!(!facts.grouped(&decl));
                facts.observe(&write(&table, key.clone()));
                // One field, stored however often, sizes the table as its
                // first store would anyway.
                let named = matches!(&key, RValue::Literal(Literal::String(_)));
                if named {
                    facts.observe(&write(&table, key.clone()));
                    assert!(!facts.grouped(&decl), "{shape:?}, {key:?}, wrap {wrap}");
                    facts.observe(&write(&table, field("second")));
                }
                assert_eq!(
                    facts.grouped(&decl),
                    grouped,
                    "{shape:?}, {key:?}, wrap {wrap}"
                );
            }
        }
    }

    #[test]
    fn only_the_exact_counter_of_a_short_unit_loop_supplies_an_array_hint() {
        for (from, to, step, real, group) in [
            (1., 16., 1., true, true),
            (1., 17., 1., true, false),
            (2., 6., 1., true, false),
            (1., 8., 2., true, false),
            (1., 8., 1., false, false),
        ] {
            let table = receiver();
            let named = RcLocal::new(Local::new(Some("i".into())));
            let index = if real {
                named.clone()
            } else {
                RcLocal::new(Local::new(Some("i".into())))
            };
            let loop_ = NumericFor::new(
                Literal::Number(from).into(),
                Literal::Number(to).into(),
                Literal::Number(step).into(),
                named,
                Block(vec![write(&table, index.into())]),
            );
            let body = Block(vec![
                init(&table, new_table(ZERO)).into(),
                Box::new(loop_).into(),
            ]);
            assert_eq!(
                body.to_string().starts_with("local receiver = ({})"),
                group,
                "{body}"
            );
        }
    }
}
