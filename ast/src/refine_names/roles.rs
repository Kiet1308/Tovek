//! Small, independent observations attached to a stable binding. Individual
//! field names never establish a concrete type. Competing roles abstain.

use super::{as_call, string};
use crate::{BinaryOperation, Call, RValue};

#[derive(Default)]
pub(super) struct Signals {
    fields: u16,
    parent_chain: bool,
    imports: u8,
    metatable: bool,
    index_table: bool,
    predicate: Option<Predicate>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Predicate {
    Match,
    Success,
}

fn comparison(value: &RValue) -> Option<Predicate> {
    fn from_sides(left: &RValue, right: &RValue) -> Option<Predicate> {
        let RValue::Index(field) = left else {
            return None;
        };
        let key = string(&field.right)?.trim_start_matches('_');
        if let RValue::Index(member) = right
            && let RValue::Index(group) = member.left.as_ref()
            && matches!(key, "Status" | "status" | "State" | "state")
            && string(&group.right).is_some_and(|s| s.eq_ignore_ascii_case(key))
            && matches!(
                string(&member.right),
                Some("Success" | "Succeeded" | "Resolved" | "Fulfilled")
            )
        {
            return Some(Predicate::Success);
        }
        (matches!(field.left.as_ref(), RValue::Local(_)) && matches!(right, RValue::Local(_)))
            .then_some(Predicate::Match)
    }
    let RValue::Binary(test) = value else {
        return None;
    };
    if test.operation != BinaryOperation::Equal {
        return None;
    }
    from_sides(&test.left, &test.right).or_else(|| from_sides(&test.right, &test.left))
}

const REPEAT: u16 = 1;
const REVERSE: u16 = 2;
const DURATION: u16 = 4;
const DELAY: u16 = 8;
const STYLE: u16 = 16;
const DIRECTION: u16 = 32;
const INPUT_TYPE: u16 = 64;
const INPUT_STATE: u16 = 128;
const KEY_CODE: u16 = 256;
const NORMAL: u16 = 512;
const INSTANCE: u16 = 1024;
const MATERIAL: u16 = 2048;
const POSITION: u16 = 4096;

impl Signals {
    pub fn field(&mut self, key: &str) {
        self.fields |= match key {
            "RepeatCount" => REPEAT,
            "Reverses" => REVERSE,
            "Time" => DURATION,
            "DelayTime" => DELAY,
            "EasingStyle" => STYLE,
            "EasingDirection" => DIRECTION,
            "UserInputType" => INPUT_TYPE,
            "UserInputState" => INPUT_STATE,
            "KeyCode" => KEY_CODE,
            "Normal" => NORMAL,
            "Instance" => INSTANCE,
            "Material" => MATERIAL,
            "Position" => POSITION,
            _ => 0,
        };
    }

    pub fn initializer(&mut self, value: &RValue) {
        self.parent_chain = script_ancestor(value);
        self.metatable = frozen_index(value);
        self.predicate = comparison(value);
    }

    pub fn import(&mut self) {
        self.imports = self.imports.saturating_add(1);
    }
    pub fn index_table(&mut self) {
        self.index_table = true;
    }

    pub fn role(&self, table: bool) -> Option<(&'static str, &'static str)> {
        let all = |mask| self.fields & mask == mask;
        let any = |mask| self.fields & mask != 0;
        let mut result = None;
        let mut accept = |name, reason| {
            if result.is_some() {
                return None;
            }
            result = Some((name, reason));
            Some(())
        };
        match self.predicate {
            Some(Predicate::Success) => accept("success", "successful_status_test")?,
            Some(Predicate::Match) => accept("match", "field_equality_test")?,
            None => {}
        }
        if self.parent_chain && self.imports >= 2 {
            accept("Package", "package_require_root")?;
        }
        if self.metatable {
            accept("METATABLE", "frozen_metatable")?;
        }
        if table && self.index_table {
            accept("class", "method_index_table")?;
        }
        let tween = (all(REPEAT | REVERSE) && any(DURATION | DELAY | STYLE))
            || (all(STYLE | DIRECTION) && any(DURATION | DELAY | REPEAT));
        let input = all(INPUT_TYPE) && any(INPUT_STATE | KEY_CODE);
        let raycast = all(INSTANCE | NORMAL | MATERIAL | POSITION);
        if [tween, input, raycast].into_iter().filter(|&v| v).count() > 1 {
            // An earlier, single-field heuristic may already have called a
            // composite object "input". Prefer a neutral description.
            accept("data", "conflicting_field_roles")?;
        } else if tween {
            accept("tweenInfo", "tween_fields")?;
        } else if input {
            accept("input", "input_event_fields")?;
        } else if raycast {
            accept("raycastResult", "raycast_fields")?;
        }
        result
    }
}

fn script_ancestor(mut value: &RValue) -> bool {
    for depth in 0..32 {
        match value {
            RValue::Index(index) if string(&index.right) == Some("Parent") => value = &index.left,
            RValue::Global(global) => return depth >= 2 && global.0 == b"script",
            _ => return false,
        }
    }
    false
}

pub(super) fn require_root(call: &Call) -> Option<u64> {
    if !matches!(&*call.value, RValue::Global(g) if g.0 == b"require") {
        return None;
    }
    let [path] = call.arguments.as_slice() else {
        return None;
    };
    let mut current = path;
    for depth in 0..32 {
        match current {
            RValue::Index(index) if string(&index.right).is_some() => current = &index.left,
            RValue::Local(local) if depth > 0 => return Some(local.stable_id()),
            _ => return None,
        }
    }
    None
}

fn frozen_index(value: &RValue) -> bool {
    let Some(call) = as_call(value) else {
        return false;
    };
    let RValue::Index(index) = &*call.value else {
        return false;
    };
    let [RValue::Table(table)] = call.arguments.as_slice() else {
        return false;
    };
    matches!(&*index.left, RValue::Global(library) if library.0 == b"table")
        && string(&index.right) == Some("freeze")
        && matches!(&table.0[..], [(Some(key),RValue::Local(_))] if string(key) == Some("__index"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn predicates_require_the_right_comparison_and_status_group() {
        use crate::{Binary, Index, Literal, RcLocal};
        fn field(object: RValue, key: &str) -> RValue {
            Index::new(object, Literal::String(key.as_bytes().to_vec()).into()).into()
        }
        let test = |key: &str, value, op| {
            RValue::Binary(Binary::new(
                field(RcLocal::default().into(), key),
                value,
                op,
            ))
        };
        let status = || field(field(RcLocal::default().into(), "Status"), "Resolved");
        assert_eq!(
            comparison(&test("_status", status(), BinaryOperation::Equal)),
            Some(Predicate::Success)
        );
        assert_eq!(
            comparison(&test("Item", status(), BinaryOperation::Equal)),
            None
        );
        assert_eq!(
            comparison(&test("status", status(), BinaryOperation::NotEqual)),
            None
        );
        assert_eq!(
            comparison(&test(
                "Item",
                RcLocal::default().into(),
                BinaryOperation::Equal
            )),
            Some(Predicate::Match)
        );
    }

    #[test]
    fn require_multiple_signals_and_reject_conflicting_shapes() {
        let mut signals = Signals::default();
        signals.field("RepeatCount");
        signals.field("Reverses");
        assert_eq!(signals.role(false), None);
        signals.field("Time");
        assert_eq!(signals.role(false), Some(("tweenInfo", "tween_fields")));
        signals.field("UserInputType");
        signals.field("KeyCode");
        assert_eq!(
            signals.role(false),
            Some(("data", "conflicting_field_roles"))
        );
    }
}
