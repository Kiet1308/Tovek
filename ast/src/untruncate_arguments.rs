//! A call's last argument keeps all of its values unless parenthesized:
//! `f(g())` passes every result of `g`, `f((g()))` only the first. Where
//! the callee drops the extra values anyway, the parentheses say nothing:
//! `emit((x:FindFirstChild("Beams")))` reads as `emit(x:FindFirstChild("Beams"))`.
//! Nor does the adjustment, so a `("...%*"):format(x)` there is adjusted
//! instead, and prints as the backtick string `` emit(`...{x}`) ``: in a
//! spreading position it keeps `:format`, as a hooked `string.format` may
//! return more than one value.
//!
//! A callee drops them when the argument sits at or after its last
//! parameter and it takes no `...`: a local function declared once. A call
//! returning nothing then leaves that parameter `nil`, which such a function
//! cannot tell from an explicit `nil`. A library function can: `tostring()`
//! raises "missing argument" where `tostring(nil)` is `"nil"`, so its
//! parentheses stay.
//!
//! A call giving exactly one value reads the same without the parentheses
//! adjusting it to one, wherever it is: `print((tostring(x)))` is
//! `print(tostring(x))`: a local function declared once each path of which
//! returns one value that is not a call's, or a builtin of one result the
//! chunk fast-calls. A builtin may be replaced at run time by one giving more
//! values, which the fast call's fallback adjusts to one either way at -O2;
//! at -O1 only where the source wrote `(math.max(a, b))`, so there
//! (`one_result`) they stay unless the standard libraries are assumed.
//!
//! An equivalent call a de-inliner inferred ends in no `nil` after another
//! argument: its copy cannot tell a `nil` passed from one left out, and the
//! source most often leaves those out (`getCutscene("House")`, not
//! `getCutscene("House", nil, nil)`). A lone `nil` is most often written
//! (`purchase(nil)`), and stays.
use rustc_hash::{FxHashMap, FxHashSet};

use crate::{Block, Call, LValue, RValue, RcLocal, Select, Statement, Traverse};

/// An explicit library contract is separate from the legacy chunk heuristic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinContract {
    Replaceable,
    Legacy,
    Standard,
}

impl BuiltinContract {
    fn can_relax_return(self, call: &Call) -> bool {
        if self == Self::Replaceable || call.group_callee { return false; }
        // Verified signatures from Luau 0.736. All other fixed-result calls
        // retain the existing adjustment at a return.
        match call.builtin_fastcall {
            // At -O2 `return setmetatable(x, y)` takes one value as well.
            Some((61, 2)) => true,
            _ if self == Self::Legacy => false,
            // Math (except frexp/modf), bit32, type, the single-result
            // string functions, typeof, raw access and metatable functions.
            Some((2..=13 | 15..=19 | 21..=40 | 42..=51 | 55..=56 | 58 | 60..=64, 2)) => true,
            // The host can configure the vector constructor. Its numeric
            // identity alone does not establish a standard binding.
            Some((54, 2)) => matches!(&*call.value, RValue::Index(index)
                if matches!((&*index.left, &*index.right),
                    (RValue::Global(root), RValue::Literal(crate::Literal::String(field)))
                    if (root.0 == b"vector" && field == b"create")
                        || (root.0 == b"Vector3" && field == b"new"))),
            _ => false,
        }
    }
}

pub fn untruncate_arguments(body: &mut Block, one_result: bool, census: Option<&crate::preserve_builtin_calls::Census>) {
    let contract = if one_result { BuiltinContract::Legacy } else { BuiltinContract::Replaceable };
    untruncate_with_contract(body, contract, census);
}

pub fn untruncate_with_contract(body: &mut Block, contract: BuiltinContract, census: Option<&crate::preserve_builtin_calls::Census>) {
    let one_result = contract != BuiltinContract::Replaceable;
    if census.is_some_and(|census| !census.truncates) {
        return;
    }
    let writes = crate::expr_deinline::chunk_write_counts(body);
    let mut parameters = FxHashMap::default();
    let mut one_valued = FxHashSet::default();
    crate::functions::each_creating(body, |body, _| local_functions(&body.0, &writes, &mut parameters, &mut one_valued));
    if parameters.is_empty() && one_valued.is_empty() && !one_result {
        return;
    }
    let arity = |callee: &RValue| match callee {
        RValue::Local(local) => parameters.get(local).copied(),
        _ => None,
    };
    let one = |call: &Call| {
        (one_result && !call.group_callee && call.builtin_fastcall.is_some_and(|(builtin, _)| one_result_builtin(builtin)))
            || matches!(call.value.as_ref(), RValue::Local(local) if one_valued.contains(local))
    };
    crate::functions::each(body, |body, _| block(&mut body.0, &arity, &one, contract));
}

/// Luau's builtins (`LuauBuiltinFunction`) returning one value
/// (`getBuiltinInfo(id).results == 1`): every id up to `bit32.byteswap`'s
/// but none, `assert`, `math.frexp`/`modf`, `string.byte`, `table.insert`/
/// `unpack`, `select(n, ...)` and the buffer writes.
pub fn one_result_builtin(id: u8) -> bool {
    id <= 131 && !matches!(id, 0 | 1 | 14 | 20 | 41 | 52 | 53 | 57 | 67 | 70 | 73 | 75 | 77)
}

/// The parameter count of every non-variadic local function whose binder
/// is written only by its declaration, and those of them each path of
/// which returns exactly one value.
fn local_functions(stmts: &[Statement], writes: &FxHashMap<RcLocal, usize>, out: &mut FxHashMap<RcLocal, usize>,
    one_valued: &mut FxHashSet<RcLocal>) {
    for statement in stmts {
        if let Statement::Assign(assign) = statement
            && assign.prefix
            && let [LValue::Local(local)] = assign.left.as_slice()
            && let [RValue::Closure(closure)] = assign.right.as_slice()
            && writes.get(local) == Some(&1)
        {
            let function = closure.function.0.lock();
            if !function.is_variadic {
                out.insert(local.clone(), function.parameters.len());
            }
            if crate::deinline::returns_exactly_one(&function.body.0) {
                one_valued.insert(local.clone());
            }
        }
        for_each_block(statement, &mut |nested| local_functions(nested, writes, out, one_valued));
    }
}

fn block(stmts: &mut [Statement], arity: &impl Fn(&RValue) -> Option<usize>, one: &impl Fn(&Call) -> bool, contract: BuiltinContract) {
    for statement in stmts {
        match statement {
            Statement::Call(call) => {
                one_valued_last(&mut call.arguments, one);
                untruncate(call, arity, contract);
            }
            Statement::MethodCall(call) => one_valued_last(&mut call.arguments, one),
            // A fixed-result FASTCALL can run its fallback when the
            // environment changes. Preserve its arity at the return boundary
            // even if a different optimization level would spread that call.
            Statement::Return(ret) => one_valued_last(&mut ret.values, &|call| {
                one(call) && (!matches!(call.builtin_fastcall, Some((_, 2))) || contract.can_relax_return(call))
            }),
            Statement::Assign(assign) if assign.left.len() > assign.right.len() => one_valued_last(&mut assign.right, one),
            _ => {}
        }
        statement.traverse_rvalues(&mut |value| match value {
            RValue::Call(call) | RValue::Select(Select::Call(call)) => {
                one_valued_last(&mut call.arguments, one);
                untruncate(call, arity, contract);
            }
            RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) => one_valued_last(&mut call.arguments, one),
            RValue::Table(table) => {
                if let Some((None, last)) = table.0.last_mut() {
                    one_valued_last(std::slice::from_mut(last), one);
                }
            }
            _ => {}
        });
        for_each_block_mut(statement, &mut |nested| block(nested, arity, one, contract));
    }
}

/// The last of `values`, where all of a call's results spread, without the
/// parentheses adjusting it to one where it gives exactly one.
fn one_valued_last(values: &mut [RValue], one: &impl Fn(&Call) -> bool) {
    if let Some(last) = values.last_mut()
        && let RValue::Select(Select::Call(call)) = last
        && one(call)
    {
        call.one_result = true;
        *last = crate::untruncated(std::mem::replace(last, RValue::Literal(crate::Literal::Nil)));
    }
}

/// How many numbers a builtin takes, where it takes exactly that many. At
/// -O2 Luau gives such a builtin one value of its last argument,
/// parenthesized or not, and given no value it raises either way: `math.rad(
/// (offset:Dot(axis)))` reads as `math.rad(offset:Dot(axis))`. Not `math.max`
/// or `math.log`, which take more where there are more, nor `tostring` and
/// `type`, which tell no value from `nil`.
pub(crate) fn numeric_arity(builtin: u8) -> Option<usize> {
    Some(match builtin {
        // abs, acos, asin; ceil to floor; log10; rad to tan; bnot; sign, round.
        2..=4 | 7..=12 | 16 | 22..=27 | 30 | 47 | 48 => 1,
        // atan2, fmod, ldexp, pow; the shifts and rotations.
        5 | 13 | 15 | 21 | 28 | 35 | 36 | 38 | 39 => 2,
        // clamp.
        46 => 3,
        _ => return None,
    })
}

fn untruncate(call: &mut crate::Call, arity: &impl Fn(&RValue) -> Option<usize>, contract: BuiltinContract) {
    // A call or `...` left last would spread into the parameters the `nil`s fill.
    while call.is_inferred()
        && arity(&call.value).is_some()
        && call.arguments.len() > 1
        && matches!(call.arguments.last(), Some(RValue::Literal(crate::Literal::Nil)))
        && !matches!(call.arguments.iter().rev().nth(1), Some(RValue::Call(_) | RValue::MethodCall(_) | RValue::VarArg(_)))
    {
        call.arguments.pop();
    }
    let Some(last) = call.arguments.len().checked_sub(1) else { return };
    let argument = &call.arguments[last];
    // Only parentheses that print are dropped; a format call that prints as
    // a backtick string is the one form adjusted.
    let interpolates = matches!(argument, RValue::MethodCall(format) if crate::formatter::prints_as_interpolation(format));
    // A builtin the chunk fast-calls with all the numbers it takes, where
    // the standard libraries stand.
    let numbers = || {
        (contract == BuiltinContract::Standard && !call.group_callee)
            .then(|| call.builtin_fastcall.and_then(|(builtin, _)| numeric_arity(builtin)))
            .flatten()
            .filter(|&taken| taken == call.arguments.len())
    };
    if !(interpolates || crate::formatter::needs_truncation_parens(argument))
        || !arity(&call.value).or_else(numbers).is_some_and(|parameters| last + 1 >= parameters)
    {
        return;
    }
    let value = std::mem::replace(&mut call.arguments[last], RValue::Literal(crate::Literal::Nil));
    call.arguments[last] = match value {
        RValue::MethodCall(format) if interpolates => RValue::Select(Select::MethodCall(format)),
        value => crate::untruncated(value),
    };
}

fn for_each_block(statement: &Statement, visit: &mut impl FnMut(&Block)) {
    match statement {
        Statement::If(branch) => {
            visit(&branch.then_block.lock());
            visit(&branch.else_block.lock());
        }
        Statement::While(node) => visit(&node.block.lock()),
        Statement::Repeat(node) => visit(&node.block.lock()),
        Statement::NumericFor(node) => visit(&node.block.lock()),
        Statement::GenericFor(node) => visit(&node.block.lock()),
        _ => {}
    }
}

fn for_each_block_mut(statement: &mut Statement, visit: &mut impl FnMut(&mut [Statement])) {
    match statement {
        Statement::If(branch) => {
            visit(&mut branch.then_block.lock().0);
            visit(&mut branch.else_block.lock().0);
        }
        Statement::While(node) => visit(&mut node.block.lock().0),
        Statement::Repeat(node) => visit(&mut node.block.lock().0),
        Statement::NumericFor(node) => visit(&mut node.block.lock().0),
        Statement::GenericFor(node) => visit(&mut node.block.lock().0),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Assign, Call, Closure, Function, Global, Index, Literal, Local};
    use by_address::ByAddress;
    use parking_lot::Mutex;
    use triomphe::Arc;

    fn local(name: &str) -> RcLocal {
        RcLocal::new(Local::new(Some(name.to_string())))
    }

    fn global(name: &str) -> RValue {
        RValue::Global(Global::from(name))
    }

    fn field(library: &str, name: &str) -> RValue {
        Index::new(global(library), RValue::Literal(Literal::String(name.as_bytes().to_vec()))).into()
    }

    fn one_result() -> RValue {
        RValue::Select(Select::Call(Call::new(global("g"), Vec::new())))
    }

    fn function(name: &RcLocal, parameters: usize, is_variadic: bool) -> Statement {
        let function = Function {
            parameters: (0..parameters).map(|i| local(&format!("p{i}"))).collect(),
            is_variadic,
            ..Function::default()
        };
        let closure = Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(function))),
            upvalues: Vec::new(),
        };
        Assign::new(vec![LValue::Local(name.clone())], vec![RValue::Closure(closure)]).into()
    }

    fn declare(statement: Statement) -> Statement {
        let Statement::Assign(mut assign) = statement else { unreachable!() };
        assign.prefix = true;
        assign.into()
    }

    fn call(callee: RValue, mut arguments: Vec<RValue>) -> Statement {
        arguments.push(one_result());
        Call::new(callee, arguments).into()
    }

    fn run(mut statements: Vec<Statement>) -> String {
        let mut block = Block(std::mem::take(&mut statements));
        let census = crate::preserve_builtin_calls::Census::of(&block, false);
        untruncate_arguments(&mut block, false, Some(&census));
        block.to_string()
    }

    #[test]
    fn vector_return_requires_the_standard_constructor() {
        for (library, method, allowed) in [
            ("vector", "create", true), ("Vector3", "new", true), ("Factory", "create", false),
        ] {
            let mut call = Call::new(field(library, method), vec![]);
            call.builtin_fastcall = Some((54, 2));
            assert_eq!(BuiltinContract::Standard.can_relax_return(&call), allowed);
            assert!(!BuiltinContract::Replaceable.can_relax_return(&call));
        }
    }

    #[test]
    fn standard_math_adjustments_are_contextual() {
        for (id, library, results, expected) in [
            (2, BuiltinContract::Replaceable, 2, false),
            (2, BuiltinContract::Legacy, 2, false),
            (61, BuiltinContract::Legacy, 2, true),
            (2, BuiltinContract::Standard, 2, true),
            (18, BuiltinContract::Standard, 2, true),
            (19, BuiltinContract::Standard, 2, true),
            (20, BuiltinContract::Standard, 2, false),
            (14, BuiltinContract::Standard, 2, false),
            (25, BuiltinContract::Standard, 2, true),
            (41, BuiltinContract::Standard, 2, false),
            (52, BuiltinContract::Standard, 2, false),
            (53, BuiltinContract::Standard, 2, false),
            (61, BuiltinContract::Standard, 2, true),
            (2, BuiltinContract::Standard, 0, false),
            (255, BuiltinContract::Standard, 2, false),
        ] {
            let mut call = Call::new(field("math", "abs"), vec![global("x")]);
            call.builtin_fastcall = Some((id, results));
            assert_eq!(library.can_relax_return(&call), expected);
            call.group_callee = true;
            assert!(!library.can_relax_return(&call));
        }
    }

    #[test]
    fn fixed_result_builtin_stays_single_at_return() {
        let mut call = Call::new(field("math", "max"), vec![global("a"), global("b")]);
        call.builtin_fastcall = Some((18, 2));
        let mut block = Block(vec![
            crate::Return::new(vec![RValue::Select(Select::Call(call))]).into(),
        ]);
        untruncate_arguments(&mut block, true, None);
        let Statement::Return(ret) = &block.0[0] else { unreachable!() };
        assert!(matches!(ret.values.as_slice(), [RValue::Select(Select::Call(_))]));
    }

    #[test]
    fn parentheses_go_where_the_callee_drops_extra_values() {
        let emit = local("emit");
        let pair = local("pair");
        let rest = local("rest");
        let output = run(vec![
            declare(function(&emit, 1, false)),
            declare(function(&pair, 2, false)),
            declare(function(&rest, 1, true)),
            call(RValue::Local(emit.clone()), Vec::new()),
            call(RValue::Local(pair.clone()), Vec::new()),
            call(RValue::Local(pair.clone()), vec![global("a")]),
            call(RValue::Local(rest.clone()), Vec::new()),
            call(global("type"), Vec::new()),
            call(field("math", "abs"), Vec::new()),
            call(global("tonumber"), Vec::new()),
            call(field("math", "random"), vec![global("a")]),
            call(field("math", "max"), vec![global("a")]),
        ]);
        let calls: Vec<&str> = output.lines().filter(|line| line.contains("g()")).collect();
        assert_eq!(
            calls,
            [
                "emit(g())",
                "pair((g()))",
                "pair(a, g())",
                "rest((g()))",
                // A library function counts its arguments: `type()` raises
                // where `type(nil)` is `"nil"`.
                "type((g()))",
                "math.abs((g()))",
                "tonumber((g()))",
                "math.random(a, (g()))",
                "math.max(a, (g()))",
            ],
            "{output}"
        );
    }

    #[test]
    fn an_inferred_call_leaves_trailing_nils_out() {
        let show = local("show");
        let nil = || RValue::Literal(Literal::Nil);
        let inferred = |arguments: Vec<RValue>| -> Statement {
            Call::new(RValue::Local(show.clone()), arguments).reconstructed(crate::call_origins::Kind::StatementDeinline).into()
        };
        let output = run(vec![
            declare(function(&show, 3, false)),
            inferred(vec![global("a"), nil(), nil()]),
            inferred(vec![nil(), global("b"), nil()]),
            inferred(vec![nil(), nil()]),
            // `g()` left last would fill the parameters the `nil` fills.
            inferred(vec![global("a"), Call::new(global("g"), Vec::new()).into(), nil()]),
            // A call the bytecode makes passes its `nil`.
            Call::new(RValue::Local(show.clone()), vec![global("a"), nil()]).into(),
        ]);
        let calls: Vec<&str> = output.lines().filter(|line| line.starts_with("show(")).collect();
        assert_eq!(
            calls,
            [
                "show(a) -- inferred equivalent call",
                "show(nil, b) -- inferred equivalent call",
                "show(nil) -- inferred equivalent call",
                "show(a, g(), nil) -- inferred equivalent call",
                "show(a, nil)"
            ],
            "{output}"
        );
    }

    #[test]
    fn parentheses_stay_where_the_callee_may_be_replaced() {
        let emit = local("emit");
        let output = run(vec![
            declare(function(&emit, 1, false)),
            // `emit` is written again: the call may reach another function.
            function(&emit, 3, false),
            call(RValue::Local(emit.clone()), Vec::new()),
            // The script assigns `type`.
            Assign::new(vec![LValue::Global(Global::from("type"))], vec![global("print")]).into(),
            call(global("type"), Vec::new()),
        ]);
        assert!(output.contains("emit((g()))"), "{output}");
        assert!(output.contains("type((g()))"), "{output}");
    }

    /// A `%*` format call passed where the callee drops the rest prints as a
    /// backtick string; elsewhere it spreads and keeps `:format`.
    #[test]
    fn a_format_call_the_callee_truncates_prints_as_a_backtick_string() {
        let emit = local("emit");
        let format = || -> RValue {
            crate::MethodCall::new(RValue::Literal(Literal::String(b"id %*".to_vec())), "format".into(), vec![global("x")]).into()
        };
        let output = run(vec![
            declare(function(&emit, 1, false)),
            Call::new(RValue::Local(emit.clone()), vec![format()]).into(),
            Call::new(global("print"), vec![format()]).into(),
        ]);
        assert!(output.contains("emit(`id {x}`)"), "{output}");
        assert!(output.contains("print((\"id %*\"):format(x))"), "{output}");
    }
}
