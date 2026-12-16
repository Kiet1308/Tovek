//! Roles with evidence on *both* arms of a scalar choice. These are
//! naming suggestions only, never assumptions about the called library.
//! Gather identities during the existing walk, then check all writes and
//! captures once the whole binding graph is available.

use super::{Candidate, Graph, as_call, local_id, report_witness, string};
use crate::{
    Assign, BinaryOperation, IfExpression, Literal, RValue, Select, Statement, UnaryOperation,
};

pub(super) enum Evidence {
    Length {
        limit: u64,
        sequence: u64,
        count: u64,
        size: Option<u64>,
    },
    Remote {
        flag: u64,
    },
    Basis {
        supplied: u64,
        up: u64,
        direction: u64,
        unit: u64,
        cross: u64,
    },
}

fn field<'a>(value: &'a RValue, key: &str) -> Option<&'a RValue> {
    let RValue::Index(index) = value else {
        return None;
    };
    (string(&index.right)? == key).then_some(index.left.as_ref())
}

fn library(value: &RValue, module: &[u8], key: &str) -> bool {
    matches!(field(value, key), Some(RValue::Global(g)) if g.0 == module)
}

fn length(value: &RValue) -> Option<u64> {
    let RValue::Unary(op) = value else {
        return None;
    };
    if op.operation == UnaryOperation::Length {
        local_id(&op.value)
    } else {
        None
    }
}

fn declaration(statement: &Statement) -> Option<(u64, &RValue)> {
    let Statement::Assign(a) = statement else {
        return None;
    };
    let ([left], [right]) = (&a.left[..], &a.right[..]) else {
        return None;
    };
    (a.prefix && !a.compound && !a.parallel).then_some((left.as_local()?.stable_id(), right))
}

fn extended_size(next: &[Statement], count: u64) -> Option<u64> {
    let (size, RValue::Binary(sum)) = declaration(next.first()?)? else {
        return None;
    };
    if sum.operation != BinaryOperation::Add
        || local_id(&sum.left) != Some(count)
        || !matches!(*sum.right, RValue::Literal(Literal::Number(n)) if n.is_finite() && n > 0.0 && n.fract()==0.0)
    {
        return None;
    }
    // Length plus a constant alone might also be a later offset.
    let Statement::MethodCall(resize) = next.get(1)? else {
        return None;
    };
    let [RValue::Binary(end)] = &resize.arguments[..] else {
        return None;
    };
    (matches!(resize.method.as_str(), "resize" | "Resize" | "_resizeUpTo")
        && end.operation == BinaryOperation::Add
        && local_id(&end.right) == Some(size))
    .then_some(size)
}

fn remote_kind(value: &RValue) -> Option<&str> {
    let call = as_call(value)?;
    let [label] = &call.arguments[..] else {
        return None;
    };
    if library(&call.value, b"Instance", "new") {
        string(label)
    } else {
        None
    }
}

fn cross(value: &RValue, left: u64, right: u64) -> bool {
    let (RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call))) = value else {
        return false;
    };
    call.method == "Cross"
        && local_id(&call.value) == Some(left)
        && matches!(&call.arguments[..],[arg] if local_id(arg) == Some(right))
}

impl Evidence {
    pub(super) fn observe(assign: &Assign, tail: &[Statement]) -> Option<Self> {
        let ([target], [RValue::IfExpression(choice)]) = (&assign.left[..], &assign.right[..])
        else {
            return None;
        };
        if assign.compound || assign.parallel {
            return None;
        }
        let IfExpression {
            condition,
            then_value,
            else_value,
            ..
        } = choice;
        if let RValue::Binary(test) = &**condition
            && test.operation == BinaryOperation::Equal
            && matches!(*test.right, RValue::Literal(Literal::Boolean(true)))
            && remote_kind(then_value) == Some("UnreliableRemoteEvent")
            && remote_kind(else_value) == Some("RemoteEvent")
        {
            return Some(Self::Remote {
                flag: local_id(&test.left)?,
            });
        }
        if !assign.prefix {
            return None;
        }
        let result = target.as_local()?.stable_id();
        if let Some(limit) = local_id(condition) {
            let sequence = length(else_value)?;
            let call = as_call(then_value)?;
            let [a, b] = &call.arguments[..] else {
                return None;
            };
            if library(&call.value, b"math", "min")
                && sequence != limit
                && length(a) == Some(sequence)
                && local_id(b) == Some(limit)
            {
                return Some(Self::Length {
                    limit,
                    sequence,
                    count: result,
                    size: extended_size(tail, result),
                });
            }
            return None;
        }
        // The default up axis and the two cross products together give
        // the roles. A standalone .Unit read is not enough to name an axis.
        let RValue::Binary(test) = &**condition else {
            return None;
        };
        let supplied = local_id(&test.left)?;
        if test.operation != BinaryOperation::Equal
            || !matches!(*test.right, RValue::Literal(Literal::Nil))
            || !library(then_value, b"Vector3", "yAxis")
            || local_id(field(else_value, "Unit")?) != Some(supplied)
        {
            return None;
        }
        let (unit, value) = declaration(tail.first()?)?;
        let direction = local_id(field(value, "Unit")?)?;
        let (first, a) = declaration(tail.get(1)?)?;
        let (_, b) = declaration(tail.get(2)?)?;
        (direction != supplied && cross(a, result, unit) && cross(b, unit, first)).then_some(
            Self::Basis {
                supplied,
                up: result,
                direction,
                unit,
                cross: first,
            },
        )
    }
}

impl Graph {
    pub(super) fn apply_choices(&mut self) {
        use Evidence::*;
        for evidence in std::mem::take(&mut self.choices) {
            let immutable = |keys: &[u64]| keys.iter().all(|&id| self.immutable(id));
            let parameter = |id| {
                self.nodes
                    .get(&id)
                    .is_some_and(|node| node.kind == "parameter")
            };
            match evidence {
                Length {
                    limit,
                    sequence,
                    count,
                    size,
                } if immutable(&[limit, sequence, count]) => {
                    let suggest_limit = parameter(limit);
                    self.choice_name(count, "len", "bounded_length", sequence);
                    if suggest_limit {
                        self.choice_name(limit, "length", "bounded_length", count);
                    }
                    if let Some(size) = size
                        && self.immutable(size)
                    {
                        self.choice_name(size, "size", "length_with_header", count);
                    }
                }
                Remote { flag } if parameter(flag) && self.immutable(flag) => {
                    self.choice_name(flag, "unreliable", "remote_event_class", flag);
                }
                Basis {
                    supplied,
                    up,
                    direction,
                    unit,
                    cross,
                } if parameter(supplied)
                    && parameter(direction)
                    && immutable(&[supplied, up, direction, unit, cross]) =>
                {
                    self.choice_name(supplied, "upVector", "basis_up_argument", up);
                    self.choice_name(up, "up", "basis_up_axis", supplied);
                    self.choice_name(direction, "direction", "basis_direction", unit);
                }
                _ => {}
            }
        }
    }

    fn choice_name(&mut self, id: u64, name: &str, reason: &'static str, source: u64) {
        if self.nodes[&id].source_protected {
            return;
        }
        self.candidate(
            id,
            Candidate {
                name: name.into(),
                priority: 92,
                reason,
                from_binding: (source != id).then_some(source),
                witness: report_witness(self.options.emit_report, || match reason {
                    "bounded_length" if name == "len" => format!(
                        "both arms take the length of b{source} and one caps it with math.min"
                    ),
                    "bounded_length" => format!("b{id} limits the length stored in b{source}"),
                    "length_with_header" => {
                        format!("a resize uses b{source} plus a constant header")
                    }
                    "remote_event_class" => {
                        format!("b{id} selects UnreliableRemoteEvent instead of RemoteEvent")
                    }
                    "basis_up_argument" => {
                        format!("the unit of b{id} or the default y axis supplies b{source}")
                    }
                    "basis_up_axis" => format!(
                        "b{id} combines the unit of b{source} or the y axis with a second direction"
                    ),
                    _ => format!("the unit b{source} of b{id} is used in both cross products"),
                }),
            },
        );
    }
}
