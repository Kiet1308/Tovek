//! Small, independent observations attached to a stable binding. Individual
//! field names never establish a concrete type. Competing roles abstain.

use super::{as_call, field_role, module_leaf, string, useful};
use crate::{BinaryOperation, Call, Literal, RValue, RcLocal};

#[derive(Default)]
pub(super) struct Signals {
    fields: u16,
    parent_chain: bool,
    imports: u8,
    metatable: bool,
    index_table: bool,
    predicate: Option<Predicate>,
    instance_field: bool,
    given_metatable: bool,
    id_pair: bool,
    by_id: bool,
    guarded_fields: bool,
    seed: bool,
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
        self.guarded_fields = matches!(value,RValue::Table(t) if t.0.iter().any(|(key,v)|
            key.is_some() && matches!(v,RValue::IfExpression(_))));
        self.parent_chain = script_ancestor(value);
        self.metatable = frozen_index(value);
        self.predicate = comparison(value);
        self.id_pair = fields(value).is_some_and(|(a, b)| {
            a.strip_suffix("Id") == Some(b) || b.strip_suffix("Id") == Some(a)
        });
    }

    pub fn as_instance(&mut self) {
        self.instance_field = true;
    }

    pub fn given_metatable(&mut self) {
        self.given_metatable = true;
    }

    pub fn initial_state(&mut self) {
        self.seed = true;
    }

    pub fn by_id(&mut self) {
        self.by_id = true;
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
        if table && self.instance_field && self.given_metatable && !self.index_table {
            accept("instance", "metatable_instance_field")?;
        } else if table && self.guarded_fields && self.given_metatable && !self.index_table {
            accept("properties", "guarded_metatable_fields")?;
        }
        if self.seed {
            accept("initial", "initial_state_and_target")?;
        }
        if self.id_pair && self.by_id {
            accept("id", "identifier_field_and_lookup")?;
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

/// An optional parameter feeds the field unchanged exactly when non-nil.
/// Matching the binder on the wrong arm would name an unrelated default.
pub(super) fn defaulted(value: &RValue) -> Option<&RcLocal> {
    let RValue::IfExpression(select) = value else {
        return None;
    };
    let RValue::Binary(test) = &*select.condition else {
        return None;
    };
    let local = match (&*test.left, &*test.right) {
        (RValue::Local(l), RValue::Literal(Literal::Nil))
        | (RValue::Literal(Literal::Nil), RValue::Local(l)) => l,
        _ => return None,
    };
    let (present, absent) = match test.operation {
        BinaryOperation::NotEqual => (&*select.then_value, &*select.else_value),
        BinaryOperation::Equal => (&*select.else_value, &*select.then_value),
        _ => return None,
    };
    (present.as_local() == Some(local) && absent.as_local() != Some(local)).then_some(local)
}

/// The two field values of a key/value record can come from parameters
/// in either order. Require two different direct inputs to a single
/// returned table. A dynamic key might overwrite an earlier field.
pub(super) fn key_value_slots(f: &crate::Function) -> Option<[u8; 2]> {
    let [crate::Statement::Return(ret)] = &f.body.0[..] else { return None };
    let [RValue::Table(table)] = &ret.values[..] else { return None };
    if f.is_variadic || !(2..=32).contains(&f.parameters.len()) || table.0.len() > 64 {
        return None;
    }
    let mut pair = [None; 2];
    for (key, value) in &table.0 {
        let field = match string(key.as_ref()?)? {
            "key" => 0,
            "value" => 1,
            _ => continue,
        };
        let source = value.as_local()?;
        let slot = f.parameters.iter().position(|p| p == source)?;
        if pair[field].replace(slot as u8).is_some() { return None; }
    }
    let [Some(key), Some(value)] = pair else { return None };
    (key != value).then_some([key, value])
}

/// The initial and target values of a state record are seeded from
/// one input. Require the two fields on this same constructor.
pub(super) fn state_seed(table: &crate::Table) -> Option<&RcLocal> {
    let mut current = None;
    let mut target = None;
    for (key, value) in &table.0 {
        match string(key.as_ref()?)? {
            "Current" | "current" if current.is_none() => current = Some(value.as_local()?),
            "Target" | "target" if target.is_none() => target = Some(value.as_local()?),
            "Current" | "current" | "Target" | "target" => return None,
            _ => {}
        }
    }
    let seed = current?;
    (seed == target?).then_some(seed)
}

/// Two static property reads from the very same receiver.
fn fields(value: &RValue) -> Option<(&str, &str)> {
    let RValue::Binary(or) = value else {
        return None;
    };
    if or.operation != BinaryOperation::Or {
        return None;
    }
    let (RValue::Index(left), RValue::Index(right)) = (&*or.left, &*or.right) else {
        return None;
    };
    let (RValue::Local(a), RValue::Local(b)) = (&*left.left, &*right.left) else {
        return None;
    };
    if a != b {
        return None;
    }
    Some((string(&left.right)?, string(&right.right)?))
}

/// Hints from syntax that retains a name. These observations never
/// participate in method resolution or evaluation order.
pub(super) fn derived(
    value: &RValue,
    imported: impl Fn(u64) -> bool,
) -> Option<(String, &'static str)> {
    if let Some((a, b)) = fields(value) {
        for (qualified, base) in [(a, b), (b, a)] {
            if ["original", "default", "fallback", "custom"]
                .iter()
                .any(|prefix| {
                    qualified.strip_prefix(prefix).is_some_and(|tail| {
                        tail.starts_with(|c: char| c.is_ascii_uppercase())
                            && tail.eq_ignore_ascii_case(base)
                    })
                })
            {
                return Some((field_role(base)?, "fallback_property"));
            }
        }
        return None;
    }
    let call = as_call(value)?;
    let RValue::Index(member) = &*call.value else {
        return None;
    };
    match (string(&member.right)?, call.arguments.as_slice()) {
        ("get" | "Get", []) => {
            let source = module_leaf(&member.left)?;
            let name = ["Config", "Settings", "Options"]
                .iter()
                .find(|suffix| source.ends_with(**suffix))?;
            Some((name.to_ascii_lowercase(), "module_settings_getter"))
        }
        ("named", [arg]) => {
            let RValue::Local(symbols) = &*member.left else {
                return None;
            };
            let label = string(arg)?;
            (label.starts_with(|c: char| c.is_ascii_uppercase())
                && useful(label)
                && imported(symbols.stable_id()))
            .then(|| (label.to_owned(), "symbol_label"))
        }
        _ => None,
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
    fn a_label_only_names_a_confirmed_symbol_and_fallbacks_must_share_a_receiver() {
        use crate::{Binary, Index, Literal, RcLocal};
        let field = |v, key: &str| {
            RValue::Index(Index::new(
                v,
                Literal::String(key.as_bytes().to_vec()).into(),
            ))
        };
        let owner = RcLocal::default();
        let label: RValue = Call::new(
            field(owner.clone().into(), "named"),
            vec![Literal::String(b"Token".to_vec()).into()],
        )
        .into();
        assert_eq!(derived(&label, |_| false), None);
        assert_eq!(
            derived(&label, |id| id == owner.stable_id()),
            Some(("Token".into(), "symbol_label"))
        );
        let fallback = |other: RcLocal| {
            RValue::Binary(Binary::new(
                field(owner.clone().into(), "originalContext"),
                field(other.into(), "context"),
                BinaryOperation::Or,
            ))
        };
        assert_eq!(derived(&fallback(RcLocal::default()), |_| false), None);
        assert_eq!(
            derived(&fallback(owner.clone()), |_| false),
            Some(("context".into(), "fallback_property"))
        );
    }

    #[test]
    fn a_metatable_needs_independent_instance_evidence() {
        let mut signals = Signals::default();
        signals.given_metatable();
        assert_eq!(signals.role(true), None);
        signals.as_instance();
        assert_eq!(signals.role(false), None);
        assert_eq!(
            signals.role(true),
            Some(("instance", "metatable_instance_field"))
        );
        signals.index_table();
        assert_eq!(signals.role(true), Some(("class", "method_index_table")));
    }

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
