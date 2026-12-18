//! Final-AST return annotations. Unknown calls, cells, metatables and result
//! packs stay unannotated; naming and bytecode parameter hints are not proofs.
//! A library function that gives one value of one type, or errors, is, in a
//! chunk that cannot have put another in its place.
use crate::{BinaryOperation, Block, LValue, Literal, RValue, Select, Statement, UnaryOperation};
use rustc_hash::FxHashSet;

const NIL: u32 = 1;
const BOOLEAN: u32 = 2;
const NUMBER: u32 = 4;
const STRING: u32 = 8;
const VECTOR: u32 = 16;
const VECTOR3: u32 = 32;
const VECTOR2: u32 = 64;
const COLOR3: u32 = 128;
const UDIM2: u32 = 256;
const UDIM: u32 = 512;
const CFRAME: u32 = 1024;
const COLOR_SEQUENCE: u32 = 1 << 11;
const COLOR_SEQUENCE_KEYPOINT: u32 = 1 << 12;
const NUMBER_SEQUENCE: u32 = 1 << 13;
const NUMBER_SEQUENCE_KEYPOINT: u32 = 1 << 14;
const NUMBER_RANGE: u32 = 1 << 15;
const TWEEN_INFO: u32 = 1 << 16;
const BRICK_COLOR: u32 = 1 << 17;
const RECT: u32 = 1 << 18;
const RAY: u32 = 1 << 19;

const NAMES: [(u32, &str); 20] = [(NIL, "nil"), (BOOLEAN, "boolean"), (NUMBER, "number"), (STRING, "string"),
    (VECTOR, "vector"), (VECTOR3, "Vector3"), (VECTOR2, "Vector2"), (COLOR3, "Color3"), (UDIM2, "UDim2"),
    (UDIM, "UDim"), (CFRAME, "CFrame"), (COLOR_SEQUENCE, "ColorSequence"),
    (COLOR_SEQUENCE_KEYPOINT, "ColorSequenceKeypoint"), (NUMBER_SEQUENCE, "NumberSequence"),
    (NUMBER_SEQUENCE_KEYPOINT, "NumberSequenceKeypoint"), (NUMBER_RANGE, "NumberRange"),
    (TWEEN_INFO, "TweenInfo"), (BRICK_COLOR, "BrickColor"), (RECT, "Rect"), (RAY, "Ray")];

/// What a library function gives: one value of one type, or it errors.
fn library_type(table: Option<&[u8]>, name: &[u8], arguments: &[RValue]) -> Option<u32> {
    Some(match (table, name) {
        (Some(b"math"), b"abs" | b"acos" | b"asin" | b"atan" | b"atan2" | b"ceil" | b"cos" | b"cosh" | b"deg"
            | b"exp" | b"floor" | b"fmod" | b"log" | b"log10" | b"max" | b"min" | b"pow" | b"rad" | b"random"
            | b"sin" | b"sinh" | b"sqrt" | b"tan" | b"tanh" | b"clamp" | b"sign" | b"round" | b"noise" | b"lerp" | b"map")
        | (Some(b"string"), b"len") | (Some(b"os"), b"clock") | (None, b"tick") => NUMBER,
        (Some(b"string"), b"format" | b"sub" | b"rep" | b"lower" | b"upper" | b"reverse" | b"char")
        | (None, b"tostring" | b"type" | b"typeof") => STRING,
        (None, b"select") if matches!(arguments.first(), Some(RValue::Literal(Literal::String(text))) if text == b"#") => NUMBER,
        (Some(b"vector"), b"create") => VECTOR,
        (Some(b"Vector3"), b"new") => VECTOR3,
        (Some(b"Vector2"), b"new") => VECTOR2,
        (Some(b"Color3"), b"new" | b"fromRGB" | b"fromHSV" | b"fromHex") => COLOR3,
        (Some(b"UDim2"), b"new" | b"fromScale" | b"fromOffset") => UDIM2,
        (Some(b"UDim"), b"new") => UDIM,
        (Some(b"CFrame"), b"new" | b"lookAt" | b"Angles" | b"fromEulerAnglesXYZ" | b"fromEulerAnglesYXZ"
            | b"fromOrientation" | b"fromAxisAngle" | b"fromMatrix") => CFRAME,
        (Some(b"ColorSequence"), b"new") => COLOR_SEQUENCE,
        (Some(b"ColorSequenceKeypoint"), b"new") => COLOR_SEQUENCE_KEYPOINT,
        (Some(b"NumberSequence"), b"new") => NUMBER_SEQUENCE,
        (Some(b"NumberSequenceKeypoint"), b"new") => NUMBER_SEQUENCE_KEYPOINT,
        (Some(b"NumberRange"), b"new") => NUMBER_RANGE,
        (Some(b"TweenInfo"), b"new") => TWEEN_INFO,
        (Some(b"BrickColor"), b"new" | b"random" | b"White" | b"Black" | b"Red" | b"Green" | b"Blue"
            | b"Gray" | b"DarkGray" | b"Yellow") => BRICK_COLOR,
        (Some(b"Rect"), b"new") => RECT,
        (Some(b"Ray"), b"new") => RAY,
        _ => return None,
    })
}

/// The globals a chunk may have put another value in: those it assigns, or
/// all of them where it reaches its environment (`getfenv`, `setfenv`).
#[derive(Default)]
struct Libraries {
    written: FxHashSet<Vec<u8>>,
    environment: bool,
}

impl Libraries {
    fn of(chunk: &Block) -> Self {
        let mut libraries = Self::default();
        crate::functions::each_ref(chunk, |body| {
            body.any_statement(&mut |statement| {
                if let Statement::Assign(assign) = statement {
                    for left in &assign.left {
                        if let LValue::Global(global) = left {
                            libraries.written.insert(global.0.clone());
                        }
                    }
                }
                crate::functions::values(statement, &mut |value| {
                    if let RValue::Global(global) = value && matches!(global.0.as_slice(), b"getfenv" | b"setfenv") {
                        libraries.environment = true;
                    }
                });
                false
            });
        });
        libraries
    }

    fn trusted(&self, global: &[u8]) -> bool {
        !self.environment && !self.written.contains(global)
    }
}

fn call_type(call: &crate::Call, libraries: &Libraries) -> Option<u32> {
    match call.value.as_ref() {
        RValue::Global(global) if libraries.trusted(&global.0) => library_type(None, &global.0, &call.arguments),
        RValue::Index(index) => match (index.left.as_ref(), index.right.as_ref()) {
            (RValue::Global(table), RValue::Literal(Literal::String(name))) if libraries.trusted(&table.0) =>
                library_type(Some(&table.0), name, &call.arguments),
            _ => None,
        },
        _ => None,
    }
}

/// `libraries`: which library calls prove their result, none if `None`.
fn value_type(value: &RValue, libraries: Option<&Libraries>) -> Option<u32> {
    let value_type = |value: &RValue| value_type(value, libraries);
    if crate::is_boolean(value) { return Some(BOOLEAN); }
    match value {
        RValue::Literal(Literal::Nil) => Some(NIL),
        RValue::Literal(Literal::Number(_)) => Some(NUMBER),
        RValue::Literal(Literal::String(_)) => Some(STRING),
        RValue::Unary(unary) => match unary.operation {
            UnaryOperation::Negate if value_type(&unary.value) == Some(NUMBER) => Some(NUMBER),
            UnaryOperation::Length if value_type(&unary.value) == Some(STRING)
                || matches!(unary.value.as_ref(), RValue::Table(_)) => Some(NUMBER),
            _ => None,
        },
        RValue::Binary(binary) => {
            let left = value_type(&binary.left)?;
            let right = value_type(&binary.right)?;
            match binary.operation {
                BinaryOperation::And | BinaryOperation::Or => Some(left | right),
                BinaryOperation::Concat if (left | right) & !(STRING | NUMBER) == 0 => Some(STRING),
                BinaryOperation::Add | BinaryOperation::Sub | BinaryOperation::Mul
                | BinaryOperation::Div | BinaryOperation::IDiv | BinaryOperation::Mod
                | BinaryOperation::Pow if left == NUMBER && right == NUMBER => Some(NUMBER),
                _ => None,
            }
        }
        RValue::IfExpression(select) => Some(value_type(&select.then_value)? | value_type(&select.else_value)?),
        RValue::Call(call) | RValue::Select(Select::Call(call)) => call_type(call, libraries?),
        // `text:sub(1, 2)` of a proven string.
        RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) if value_type(&call.value) == Some(STRING) =>
            library_type(Some(b"string"), call.method.as_bytes(), &call.arguments),
        _ => None,
    }
}

/// A successful evaluation cannot yield nil, without trusting calls or hints.
pub(crate) fn is_proven_non_nil(value: &RValue) -> bool {
    match value {
        RValue::Literal(literal) => !matches!(literal, Literal::Nil),
        RValue::Table(_) | RValue::Closure(_) => true,
        _ => value_type(value, None).is_some_and(|ty| ty & NIL == 0),
    }
}

/// [`is_proven_non_nil`], taking library and Roblox constructor calls to be
/// what their names say. For spelling only: a wrong guess, under a replaced
/// global that returns nil, costs no more than `pairs` order.
pub(crate) fn is_non_nil_by_name(value: &RValue) -> bool {
    /// Library and Roblox functions that give a value or raise, of a type no
    /// annotation names (a table, an Instance typed by its class, ...).
    fn gives_a_value(table: Option<&[u8]>, name: &[u8]) -> bool {
        matches!((table, name),
            (None, b"setmetatable")
            | (Some(b"table"), b"freeze" | b"clone" | b"create" | b"pack")
            | (Some(b"string"), b"split")
            | (Some(b"os"), b"time" | b"date")
            | (Some(b"buffer"), b"create")
            | (Some(b"DateTime"), b"now" | b"fromUnixTimestamp" | b"fromUnixTimestampMillis"
                | b"fromUniversalTime" | b"fromLocalTime")
            | (Some(b"Instance"), b"new" | b"fromExisting")
            | (Some(b"Random" | b"Region3" | b"Region3int16" | b"Vector3int16" | b"Vector2int16" | b"Axes" | b"Faces"
                | b"PhysicalProperties" | b"OverlapParams" | b"RaycastParams" | b"Font"), b"new")
            | (Some(b"Font"), b"fromEnum" | b"fromName" | b"fromId"))
    }
    let global = |value: &RValue, name: &[u8]| matches!(value, RValue::Global(global) if global.0 == name);
    let text = |value: &RValue| match value { RValue::Literal(Literal::String(text)) => Some(text.clone()), _ => None };
    is_proven_non_nil(value)
        || matches!(value, RValue::Local(local) if local.0.lock().4.constant)
        || value_type(value, Some(&Libraries::default())).is_some_and(|ty| ty & NIL == 0)
        || match value {
            RValue::Call(call) | RValue::Select(Select::Call(call)) => match call.value.as_ref() {
                RValue::Local(local) => local.0.lock().4.vector_constructor,
                RValue::Global(name) => gives_a_value(None, &name.0),
                RValue::Index(index) => match (index.left.as_ref(), text(&index.right)) {
                    (RValue::Global(table), Some(name)) => gives_a_value(Some(&table.0), &name),
                    _ => false,
                },
                _ => false,
            },
            // `game:GetService("Players")` raises for a name that is no service.
            RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) =>
                global(&call.value, b"game") && call.method == "GetService",
            // `Enum.Material.Plastic` raises for an item that is not there.
            RValue::Index(index) => text(&index.right).is_some() && matches!(index.left.as_ref(),
                RValue::Index(inner) if global(&inner.left, b"Enum") && text(&inner.right).is_some()),
            _ => false,
        }
}

fn merge(pack: &mut Option<Vec<u32>>, next: Vec<u32>) -> Option<()> {
    if let Some(previous) = pack {
        if previous.len() != next.len() { return None; }
        for (previous, next) in previous.iter_mut().zip(next) { *previous |= next; }
    } else {
        *pack = Some(next);
    }
    Some(())
}

/// Whether the end is reachable. Loops may execute zero times or break;
/// return packs inside them still contribute without proving termination.
fn returns(block: &Block, pack: &mut Option<Vec<u32>>, libraries: &Libraries) -> Option<bool> {
    for statement in &block.0 {
        match statement {
            Statement::Return(ret) => {
                merge(pack, ret.values.iter().map(|value| value_type(value, Some(libraries))).collect::<Option<_>>()?)?;
                return Some(false);
            }
            Statement::Break(_) | Statement::Continue(_) => return Some(false),
            Statement::If(branch) => {
                let yes = returns(&branch.then_block.lock(), pack, libraries)?;
                let no = returns(&branch.else_block.lock(), pack, libraries)?;
                if !yes && !no { return Some(false); }
            }
            Statement::While(node) => { returns(&node.block.lock(), pack, libraries)?; }
            Statement::Repeat(node) => { returns(&node.block.lock(), pack, libraries)?; }
            Statement::NumericFor(node) => { returns(&node.block.lock(), pack, libraries)?; }
            Statement::GenericFor(node) => { returns(&node.block.lock(), pack, libraries)?; }
            Statement::Goto(_) | Statement::Label(_) | Statement::NumForInit(_)
            | Statement::NumForNext(_) | Statement::GenericForInit(_) | Statement::GenericForNext(_) => return None,
            _ => {}
        }
    }
    Some(true)
}

fn annotation(block: &Block, libraries: &Libraries) -> Option<String> {
    let mut pack = None;
    if returns(block, &mut pack, libraries)? { merge(&mut pack, Vec::new())?; }
    // `: ()` on every function returning nothing is noise source never writes.
    let types: Vec<_> = pack.filter(|pack| !pack.is_empty())?.into_iter().map(|ty| {
        NAMES.into_iter().filter_map(|(bit, name)| (ty & bit != 0).then_some(name))
            .collect::<Vec<_>>().join(" | ")
    }).collect();
    Some(if types.len() == 1 { types[0].clone() } else { format!("({})", types.join(", ")) })
}

pub fn annotate(block: &Block) {
    let libraries = Libraries::of(block);
    crate::functions::each_function(block, |function| function.return_annotation = annotation(&function.body, &libraries));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Binary, Call, Global, If, Return};
    fn returned(values: Vec<RValue>) -> Block { Block(vec![Return::new(values).into()]) }
    /// In a chunk that replaces no library.
    fn annotation(block: &Block) -> Option<String> { super::annotation(block, &Libraries::default()) }
    fn number() -> RValue { Literal::Number(1.0).into() }
    fn flag() -> RValue { Global::from("flag").into() }

    #[test]
    fn joins_proven_types_only_when_every_path_has_the_same_arity() {
        let branch = |yes, no| Block(vec![If::new(flag(), yes, no).into()]);
        let body = branch(returned(vec![number()]), returned(vec![Literal::String(b"one".to_vec()).into()]));
        assert_eq!(annotation(&body).as_deref(), Some("number | string"));
        assert_eq!(annotation(&returned(vec![number(), Literal::Nil.into()])).as_deref(), Some("(number, nil)"));
        assert!(annotation(&Block::default()).is_none());
        assert!(annotation(&branch(returned(vec![number()]), Block::default())).is_none());
        assert!(annotation(&branch(returned(vec![Literal::Nil.into()]), returned(vec![]))).is_none());
    }

    #[test]
    fn operators_do_not_prove_types_from_names_or_metamethods() {
        let unknown = crate::RcLocal::new(crate::Local::with_type_hint("number".into()));
        let binary = |op| Binary::new(unknown.clone().into(), number(), op).into();
        assert_eq!(annotation(&returned(vec![binary(BinaryOperation::Equal)])).as_deref(), Some("boolean"));
        assert!(annotation(&returned(vec![binary(BinaryOperation::Add)])).is_none());
        assert!(annotation(&returned(vec![Call::new(Global::from("tonumber").into(), vec![number()]).into()])).is_none());
    }

    #[test]
    fn library_functions_of_one_result_type_prove_it() {
        let call = |table: &str, name: &str| -> RValue {
            let callee = RValue::Index(crate::Index::new(Global::from(table).into(), Literal::String(name.as_bytes().to_vec()).into()));
            Call::new(callee, vec![number()]).into()
        };
        assert_eq!(annotation(&returned(vec![call("math", "floor")])).as_deref(), Some("number"));
        assert_eq!(annotation(&returned(vec![call("Vector3", "new"), call("Color3", "fromRGB")])).as_deref(),
            Some("(Vector3, Color3)"));
        let sum = Binary::new(call("math", "sqrt"), number(), BinaryOperation::Add).into();
        assert_eq!(annotation(&returned(vec![sum])).as_deref(), Some("number"));
        // Two results, or a table that is no library.
        assert!(annotation(&returned(vec![call("math", "modf")])).is_none());
        assert!(annotation(&returned(vec![call("utils", "floor")])).is_none());
        // `math = {floor = ...}` somewhere in the chunk, or its environment reached.
        let hooked = Libraries { written: [b"math".to_vec()].into_iter().collect(), environment: false };
        assert!(super::annotation(&returned(vec![call("math", "floor")]), &hooked).is_none());
        let reached = Libraries { environment: true, ..Libraries::default() };
        assert!(super::annotation(&returned(vec![call("Vector3", "new")]), &reached).is_none());
    }

    #[test]
    fn roblox_constructors_are_never_nil_by_name() {
        let call = |table: &str, name: &str| -> RValue {
            let callee = RValue::Index(crate::Index::new(Global::from(table).into(), Literal::String(name.as_bytes().to_vec()).into()));
            Call::new(callee, vec![number()]).into()
        };
        assert_eq!(annotation(&returned(vec![call("ColorSequence", "new")])).as_deref(), Some("ColorSequence"));
        assert!(is_non_nil_by_name(&call("NumberRange", "new")));
        // Never nil, but typed by its class: no `Instance` annotation.
        assert!(is_non_nil_by_name(&call("Instance", "new")));
        assert!(annotation(&returned(vec![call("Instance", "new")])).is_none());
        assert!(!is_non_nil_by_name(&call("utils", "new")));
        assert!(is_non_nil_by_name(&call("table", "freeze")));
        assert!(is_non_nil_by_name(&call("DateTime", "fromUniversalTime")));
        // It gives nil for a string it cannot read.
        assert!(!is_non_nil_by_name(&call("DateTime", "fromIsoDate")));
        assert!(!is_proven_non_nil(&call("Vector2", "new")));
    }

    #[test]
    fn loops_do_not_hide_fallthrough_or_other_returns() {
        let mut body = Block(vec![crate::While::new(flag(), returned(vec![number()])).into()]);
        assert!(annotation(&body).is_none());
        body.0.push(Return::new(vec![Literal::Boolean(false).into()]).into());
        assert_eq!(annotation(&body).as_deref(), Some("boolean | number"));
    }
}
