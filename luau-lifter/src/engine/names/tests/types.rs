//! Which types are written, and where none is. A parameter here has a name of
//! its own (`value!`), so that a program says what it is about; `p: vector3` is
//! not used, a recorded type is given beside the program.

use super::{Done, check_returns, parse::parse, run, run_parsed, run_typed};
use crate::{
    deserializer::function::*,
    engine::tree::{FnId, Text},
};

/// `value: number? key: string` of the parameters of the first function.
fn parameters(done: &Done) -> String {
    let tree = &done.program.tree;
    let locals = &tree.bindings[tree.functions[FnId(1).index()].parameters.range()];
    let written = locals.iter().filter_map(|local| {
        let text = tree.locals[local.index()].annotation.checked_sub(1)?;
        Some(format!("{}: {}", done.text(done.names.of[local.index()]), done.text(Text(text))))
    });
    written.collect::<Vec<_>>().join(" ")
}

#[track_caller]
fn check_parameters(cases: &[(&'static str, &str)]) {
    for (source, expected) in cases {
        assert_eq!(parameters(&run(source, None, false)), *expected, "{source}");
    }
}

#[track_caller]
fn check_results(cases: &[(&'static str, &str)]) {
    cases.iter().for_each(|(source, expected)| check_returns(source, expected));
}

#[test]
fn nil_alone_is_no_result() {
    check_results(&[
        ("function f() return nil end", ""),
        ("function f(a) if a then return nil end return nil end", ""),
        ("function f() return nil, nil end", ""),
        ("function f() return nil, \"x\" end", "(nil, string)"),
        ("function f(a) if a then return nil end return 1 end", "number?"),
    ]);
}

#[test]
fn a_variable_with_one_value_has_its_type() {
    check_results(&[
        ("function f() local a = 1 print(a) return a end", "number"),
        ("function f() local a = 1 local b = a + 1 print(b) return b end", "number"),
        // Something else is stored in it, or it was nothing before.
        ("function f(x) local a = 1 if x then a = \"x\" end return a end", ""),
        ("function f(x) local a = 1 if x then a = nil end return a end", ""),
        ("function f(x) local a if x then a = 1 end return a end", ""),
        ("function f() local a = 1 a += x return a end", ""),
        ("function f() local a, b = x() return a end", ""),
        ("function f(a) return a end", ""),
        ("function f(x) for i = 1, 5 do if x[i] then return i end end return nil end", "number?"),
        ("function f(x) for k, v in x do return k end return nil end", ""),
    ]);
}

/// Which variables have a type, by when they are declared: Luau would take them
/// for numbers by how they begin, and turn `2 * a` round.
#[test]
fn a_variable_that_only_begins_as_a_number_is_any() {
    let cases: &[(&str, &[usize])] = &[
        ("local a = 1 a = x() y = 2 * a", &[0]),
        ("local a = 1 a = x() y = 2 + a", &[0]),
        ("local a = 1 local function f() a = x() end y = 2 * a", &[0]),
        ("local a = 1 a = x() y = 2 * -(a + 1)", &[0]),
        ("local a = 1 a = x() local b = a y = 2 * b", &[0]),
        ("local a, b = 1, 2 a, b = x() y = 2 * (a * b)", &[0, 1]),
        ("local a = 1 a *= x y = 2 * a", &[0]),
        ("local a = 1 a ..= x y = 2 * a", &[0]),
        ("local a = #x a = nil y = 2 * a", &[0]),
        ("local a = math.floor(x) a = nil y = 2 * a", &[0]),
        ("local a = if x then 1 else 2 a = x() y = 2 * a", &[0]),
        ("for i = 1, 5 do local a = i a = x() y = 2 * (a * i) end", &[1]),
        // One of two results, what is left empty, and text of numbers.
        ("local a = 1 x, a = math.floor(z) y = 2 * a", &[0]),
        ("local a = 1 x, a = 2 y = 2 * a", &[0]),
        ("local a = 1 a ..= 2 y = 2 * a", &[0]),
        // What Luau takes for a number, and what may be none at once.
        ("local a = buffer.readi16(x, 0) a = x() y = 2 * a", &[0]),
        ("local a = tonumber(x) y = 2 * a", &[0]),
        ("local a = string.byte(x) a = x() y = 2 * a", &[0]),
        // A vector is scaled from both sides.
        ("local a = vector.create(1, 2, 3) a = x() y = 2 * a", &[0]),
        ("local a = vector.create(1, 2, 3) a = x() y = 2 * (a * 3)", &[0]),
        // The other way round, or worked out in one operation, it stays as it is.
        ("local a = 1 a = x() y = a * 2 z = 2 - a", &[]),
        // It is a number whatever happens.
        ("local a = 1 a = 5 a += 1 a = math.max(a, x) y = 2 * a", &[]),
        ("local a = #x local b = a + 1 y = 2 * b", &[]),
        // Also what is made of what it held, but not of what another one did.
        ("local a = 1 a = 1 - a y = 2 * a", &[]),
        ("local a = 1 a = if x then a else a / 2 a += a y = 2 * a", &[]),
        ("local a = 1 a = a - x() y = 2 * a", &[0]),
        ("local a, b = 1, 2 a = x() b = a - b y = 2 * b", &[1]),
        // Luau knows nothing of these, or not of all that is multiplied.
        ("local a a = 1 a = x() y = 2 * a", &[]),
        ("local a = 1 or x a = x() y = 2 * a", &[]),
        ("local a = x() a = 1 y = 2 * a", &[]),
        ("local a = if x then 1 else z a = x() y = 2 * a", &[]),
        ("local a = 1 a = x() y = 2 * (a + x)", &[]),
        ("local a = (x()) a = 1 y = 2 * a", &[]),
        ("local a = os.clock() a = x() y = 2 * a", &[]),
        ("local a = math.nothing(x) a = x() y = 2 * a", &[]),
        ("local a = math.random(x) a = x() y = 2 * a", &[]),
        ("local a = buffer.readstring(x, 0, 1) a = x() y = 2 * a", &[]),
        // It is a vector whatever happens, or nothing a number is put to.
        ("local a = vector.create(1, 2, 3) a *= 2 a = -a y = 2 * a", &[]),
        ("local a = vector.create(1, 2, 3) a = x() y = 2 + a", &[]),
        ("local a = math.floor(x) y = 2 * a", &[]),
        ("local a, b = math.floor(x) b = x() y = 2 * b", &[]),
        ("local a = 1 a = x() y = 2 * (a .. 1)", &[]),
    ];
    let any = |done: &Done| -> Vec<usize> {
        let locals = done.program.tree.locals.iter().enumerate();
        locals.filter(|(_, local)| local.annotation != 0 && done.text(Text(local.annotation - 1)) == "any").map(|local| local.0).collect()
    };
    for (source, expected) in cases {
        assert_eq!(any(&run(source, None, false)), *expected, "{source}");
    }
    // Of a parameter the source tells, and of a variable it may.
    let source = "function f(p) local a = 1 a = x() y = 2 * (a * p) end";
    assert_eq!(any(&run_typed(source, None, false, &[&[LBC_TYPE_NUMBER]])), [1]);
    assert_eq!(any(&run_typed(source, None, false, &[&[LBC_TYPE_NUMBER | LBC_TYPE_OPTIONAL_BIT]])), [0; 0]);
    let source = "local a = 1 a = x() y = 2 * a";
    let mut program = parse(source);
    program.tree.locals[0].annotation = 1;
    assert_eq!(any(&run_parsed(program, source, None, false, &[])), [0; 0]);
}

/// Each asks for the one before it twice.
#[test]
fn a_chain_of_variables_is_not_followed_for_ever() {
    let mut source = "function f() local a0 = 1 ".to_owned();
    for at in 1..60 {
        source += &format!("local a{at} = a{0} + a{0} ", at - 1);
    }
    let source: &'static str = (source + "return a59 end").leak();
    assert!(run(source, None, false).took.as_secs() < 2);
}

#[test]
fn a_recorded_parameter_has_its_type() {
    let returns = |source, types: &[u8]| run_typed(source, None, false, &[types]).returns(1).to_owned();
    assert_eq!(returns("function f(a) return a end", &[LBC_TYPE_NUMBER]), "number");
    assert_eq!(returns("function f(a) return a * 2 end", &[LBC_TYPE_NUMBER | LBC_TYPE_OPTIONAL_BIT]), "number");
    assert_eq!(returns("function f(a) return a end", &[LBC_TYPE_STRING | LBC_TYPE_OPTIONAL_BIT]), "string?");
    assert_eq!(returns("function f(a) return a or \"x\" end", &[LBC_TYPE_STRING | LBC_TYPE_OPTIONAL_BIT]), "string");
    assert_eq!(returns("function f(a) return a end", &[LBC_TYPE_TABLE]), "");
    assert_eq!(returns("function f(a) if x then a = x end return a end", &[LBC_TYPE_NUMBER]), "");
}

#[test]
fn what_roblox_gives() {
    check_results(&[
        ("function f(a) return a:FindFirstChild(\"x\") end", "Instance?"),
        ("function f(a) return a:WaitForChild(\"x\", 5) end", "Instance?"),
        // That it is an instance everybody sees.
        ("function f(a) return a:WaitForChild(\"x\") end", ""),
        ("function f(a) return a:FindFirstChild(\"x\") or a:WaitForChild(\"y\") end", ""),
        ("function f(a) return workspace:Raycast(a, a) end", "RaycastResult?"),
        ("function f(a) return a:IsA(\"Model\") end", "boolean"),
        ("function f() return workspace:GetServerTimeNow() end", "number"),
        ("function f(a, b) return a:LoadAnimation(b) end", "AnimationTrack"),
        ("function f(a, b) return a:WorldToViewportPoint(b) end", "(Vector3, boolean)"),
        ("function f(a, b) return (a:WorldToViewportPoint(b)) end", "Vector3"),
        ("function f(a) return 1, a:gsub(\"x\", \"y\") end", "(number, string, number)"),
        ("function f(a, b) return a:ToObjectSpace(b) end", "CFrame"),
        ("function f(a, b, c) return a:ToObjectSpace(b, c) end", ""),
        ("function f(a) return a:Anything() end", ""),
        // One class or nothing, and no class beside a value.
        ("function f(a) if a then return a:FindFirstChild(\"x\") end return workspace:Raycast(a, a) end", ""),
        ("function f(a) if a then return a:FindFirstChild(\"x\") end return 1 end", ""),
        ("function f(a) if a then return a:FindFirstChild(\"x\") end return a:FindFirstAncestor(\"y\") end", "Instance?"),
        // It is no object of Roblox, or the script has a method of that name.
        ("local a = require(x.Rays) function f(b) return a:Raycast(b, b) end", ""),
        ("local T = {} function T.m(a, b) a.x = b return a:Raycast(b, b) end", ""),
        ("function f(a) return a:Raycast(1) end function x:Raycast(a) return a end", ""),
        ("function f(a) return (\"%s\"):format(a) end x = { format = function(a) return a end }", "string"),
        ("function f(a) return a:gsub(1) end x = { gsub = function(a) return a end }", ""),
    ]);
}

#[test]
fn what_libraries_give() {
    check_results(&[
        ("function f(a) return tonumber(a) end", "number?"),
        ("function f(a) return tonumber(a) or 0 end", "number"),
        ("function f(a) return tonumber(a) .. \"x\" end", "string"),
        ("function f() return os.time() end", "number"),
        ("function f(a) return os.time(a) end", ""),
        ("function f(a) return math.pi end", "number"),
        ("function f(a) return bit32.band(a, 1) end", "number"),
        ("function f(a) return RaycastParams.new() end", "RaycastParams"),
        ("function f(a) return Instance.new(a) end", ""),
        ("local floor = math.floor function f(a) return floor(a) end", "number"),
        ("function f(a) return bit32.band(a, 1) end bit32 = x", ""),
        ("local floor = math.floor function f(a) return floor(a) end math = x", ""),
    ]);
}

#[test]
fn vectors_and_frames() {
    check_results(&[
        ("function f() return Vector3.new(1) + Vector3.new(2) end", "Vector3"),
        ("function f() return Vector3.new(1) * 2 end", "Vector3"),
        ("function f() return 2 * Vector2.new(1) end", "Vector2"),
        ("function f() return -Vector3.new(1) end", "Vector3"),
        ("function f() return CFrame.new(1) * CFrame.new(2) end", "CFrame"),
        ("function f() return CFrame.new(1) * Vector3.new(2) end", "Vector3"),
        ("function f() return CFrame.new(1) + Vector3.new(2) end", "CFrame"),
        ("function f() return Vector3.new(1).Magnitude end", "number"),
        ("function f() return CFrame.new(1).Position:Lerp(x, 0.5) end", "Vector3"),
        ("function f(a) return a:Lerp(x, 0.5) end", ""),
        ("function f(a) return Vector3.new(1) * a end", ""),
        ("function f() return Vector3.new(1) + 1 end", ""),
        ("function f() return Vector3.new(1) + Vector2.new(1) end", ""),
    ]);
}

#[test]
fn a_false_that_is_passed_over_is_none() {
    check_results(&[
        ("function f(a) return a == 1 and 1 or 2 end", "number"),
        ("function f(a) return a == 1 and 1 end", "boolean | number"),
        ("function f(a) return a == 1 or 1 end", "boolean | number"),
        ("function f(a) return a == 1 or false end", "boolean"),
    ]);
}

#[test]
fn a_silent_parameter_has_the_type_its_uses_take() {
    check_parameters(&[
        ("function f(value!) return math.floor(value) end", "value: number"),
        ("function f(p!) return string.rep(\"x\", p) end", "p: number"),
        ("function f(key!) return x:GetAttribute(key) end", "key: string"),
        ("function f(value!, p!) return workspace:Raycast(value, p) end", "value: Vector3 p: Vector3"),
        ("function f(p!, value!) return CFrame.new(p), CFrame.new(value, 0, 0) end", "p: Vector3 value: number"),
        ("function f(p!) return p + 1 end", "p: number"),
        ("function f(p!) return x < 1, 1 < p end", "p: number"),
        ("function f(kind!) if kind == \"a\" then print(1) end end", "kind: string"),
        ("function f(value!) return value or 5 end", "value: number?"),
        ("function f(value!) print(value or \"x\") end", "value: string?"),
        ("function f(p!) if p == nil then return end print(p + 1) end", "p: number?"),
        ("function f(p!) if p then print(p + 1) end end", "p: number?"),
        ("function f(p!) for i = 1, p do print(i) end end", "p: number"),
        ("function f(object!) return object:NextNumber(1, 2) end", "object: Random"),
        ("function f(object!) object:AdjustSpeed(1) print(object.Length) end", "object: AnimationTrack"),
        ("function f(value!) return value:lower() end", "value: string"),
        // Two that leave a choice, together.
        ("function f(value!) return value .. \"x\", value * 2 end", "value: number"),
        ("function f(value!) return value .. \"x\", #value end", "value: string"),
        ("local f = function(p!) return p + 1 end print(f)", "p: number"),
        ("x.f = function(p!) return p + 1 end", "p: number"),
        ("x = { f = function(p!) return p + 1 end }", "p: number"),
    ]);
}

#[test]
fn a_parameter_that_is_stored_into() {
    check_parameters(&[
        ("function f(value!) value = value or 5 print(value + 1) end", "value: number?"),
        ("function f(p!) p = math.floor(p) return p end", "p: number"),
        ("function f(p!) print(p + 1) p *= 2 p -= x return p end", "p: number"),
        // What it is afterwards says nothing of what was given.
        ("function f(value!) value = tonumber(value) or 0 return value + 1 end", ""),
        ("function f(p!) print(p + 1) p = tostring(p) return p end", ""),
        ("function f(p!) print(p + 1) p = x() return p end", ""),
        ("function f(p!) print(p + 1) p ..= \"x\" return p end", ""),
        ("function f(p!) print(p + 1) p *= x return p end", ""),
    ]);
}

#[test]
fn where_a_parameter_stays_without_a_type() {
    check_parameters(&[
        // Its name says it, or who calls it.
        ("function f(count!) return count + 1 end", ""),
        ("x(function(p!) return p + 1 end)", ""),
        // Luau passes anything to a metamethod.
        ("x.__index = function(self!, key!) if key == \"a\" then return 1 end return y[key] end", ""),
        ("x = { __index = function(self!, key!) return key == \"a\" end }", ""),
        // One sign of two, and what proves nothing.
        ("function f(value!) return value * 2 end", ""),
        ("function f(value!) return -value end", ""),
        ("function f(value!) return value .. \"x\" end", ""),
        ("function f(value!) return value + x end", ""),
        ("function f(value!) return value == 5 end", ""),
        ("function f(value!) return value or true end", ""),
        ("function f(value!) return value or x:FindFirstChild(\"a\") end", ""),
        ("function f(object!) return object.DisplayName end", ""),
        ("function f(object!, key!) object[key] = 1 end", ""),
        ("function f(object!) return object:FindFirstChild(\"a\") end", ""),
        ("function f(object!) object:SetNetworkOwner(nil) print(object.Handle) end", ""),
        ("function f(object!) object:NextNumber() object:Shuffle() end", ""),
        // `(value or "?")` is for a reader, and may stand for a number.
        ("function f(value!) x.Text = \"Level \" .. (value or \"?\") end", ""),
        ("function f(value!) return tostring(value or \"\"):lower() end", ""),
        // Not every kind of it is a text.
        ("function f(kind!) if kind == \"all\" then return 1 elseif kind == 2 then return 2 end end", ""),
        ("function f(kind!) if kind == \"\" or kind == false then return 1 end end", ""),
        // It takes two kinds, or asks which it is.
        ("function f(value!) if x then return value + 1 end return value:lower() end", ""),
        ("function f(value!) if type(value) == \"number\" then return value + 1 end end", ""),
        ("function f(value!) local kind = typeof(value) print(kind) return value + 1 end", ""),
        ("local type = type function f(value!) if type(value) == \"number\" then return value + 1 end end", ""),
        ("function f(value!) assert(x.number(value), \"Bad\") return value + 1 end", ""),
        // A validator takes anything: somebody is asked first.
        ("function f(value!) local a, b = x.number(value) if not a then return false, b end return value % 1 == 0 end", ""),
        ("function f(value!) print(value) assert(value) return value % 1 == 0 end", "value: number"),
        // Functions of the script, and of a module.
        ("local a = require(x.Attributes) function f(key!) return a:GetAttribute(key) end", ""),
        ("function f(value!) return math.floor(value) end math = x", ""),
        ("function f(value!) return a:GetAttribute(value) end function a:GetAttribute(b) return b end", ""),
        ("function f(value!) return value:lower() end function a:lower() return 1 end", ""),
    ]);
}

/// With the type Luau turns the operands round, and an object with a `__mul`
/// would see that.
#[test]
fn behind_a_constant_no_number_is_written() {
    check_parameters(&[
        ("function f(p!) return 2 * p, p % 2 end", ""),
        ("function f(p!) return 2 + p, p % 2 end", ""),
        ("function f(p!) return 2 * (p - 1) end", ""),
        ("function f(p!) return 2 + -p, p % 2 end", ""),
        ("function f(p!) local a = p - 1 print(a) return 2 * a end", ""),
        ("function f(p!) return 2 * (if x then p else 1), p % 2 end", ""),
        ("function f(p!) return 2 * p.X, x:GetAttribute(p) end", ""),
        ("function f(value!) return workspace:Raycast(value, x), 2 * value end", ""),
        ("local a = 2 function f(p!) return a * p, p % 2 end print(a)", ""),
        ("function f(p!) return p * 2, p % 2, 2 - p, 2 / p end", "p: number"),
        ("function f(p!) return x * p, p % 2 end", "p: number"),
        ("function f(p!) return 2 * x(p, 1), p % 2 end", "p: number"),
        // Of `number?` it concludes nothing.
        ("function f(p!) if p then return 2 * p, p % 2 end end", "p: number?"),
    ]);
}

#[test]
fn a_record_goes_before_uses() {
    let written = |source, tag| parameters(&run_typed(source, None, false, &[&[tag]]));
    let number = "function f(value!) return value + 1 end";
    // The author wrote something wider.
    assert_eq!(written(number, 15), "");
    assert_eq!(written(number, LBC_TYPE_TABLE), "");
    assert_eq!(written(number, LBC_TYPE_STRING), "value: string");
    // Some object, and which one its uses say.
    const USERDATA: u8 = 7;
    let track = "function f(object!) object:AdjustSpeed(1) end";
    assert_eq!(written(track, USERDATA), "object: AnimationTrack");
    assert_eq!(written(track, USERDATA | LBC_TYPE_OPTIONAL_BIT), "object: AnimationTrack?");
    assert_eq!(written("function f(object!) if object then object:AdjustSpeed(1) end end", USERDATA), "object: AnimationTrack");
    assert_eq!(written(number, USERDATA), "");
    // A `Sound` or a `Tween` as well.
    assert_eq!(written("function f(object!) object:Play() end", USERDATA), "");
}
