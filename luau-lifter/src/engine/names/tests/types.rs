//! Which types are written, and where none is.

use super::{check_returns, run, run_typed};
use crate::deserializer::function::*;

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
