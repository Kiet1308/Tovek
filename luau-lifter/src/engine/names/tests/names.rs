//! What the script says of a name itself: that it is the module it returns, and
//! of what kind a variable is.

use super::{check_all, run, run_typed};
use crate::deserializer::function::*;

/// The names in a script that is called so.
#[track_caller]
fn check_in(script: &str, source: &'static str, expected: &str) {
    assert_eq!(run(source, Some(script), false).names(), expected, "{script}: {source}");
}

#[test]
fn what_a_script_returns_is_called_as_the_script() {
    let component = "local a = Component.new({ Tag = \"Lamp\" }) function a.Start() end return a";
    check_in("client/Lamp.lua", component, "Lamp");
    check_in("Lamp", "local a = Base:extend(\"Light\") function a.f() end return a", "Lamp");
    check_in("Lamp", "local a = Class(\"Light\") a.f = function() end return table.freeze(a)", "Lamp");
    check_in("Lamp", "local a, b = Class(\"Light\", x) function a.f() return b.f() end return a", "Lamp v");
    check_in("Lamp", "local b, a = Class(\"Light\", x) function a.f() return b.f() end return a", "v v2");
    // A name that says nothing, or none at all, is no better.
    check_in("init.client.lua", component, "component");
    assert_eq!(run(component, None, false).names(), "component");
    // It stores nothing in it, or only reads.
    check_in("Lamp", "local a = f() return a", "result");
    check_in("Lamp", "local a = f() a.x = 1 local b = {} function b.f() end return a", "result functions");
    // What it loads is another module.
    check_in("Lamp", "local a = require(x.Maid) function a.f() end return a", "Maid");
    // The name is that of a function of the script.
    check_in("Lamp", "local a = Component.new() function a.f() end local function Lamp() end return a", "component Lamp");
}

#[test]
fn a_returned_function_is_spelled_as_the_script() {
    check_in("Lamp.lua", "local a = function(b) return b.z end return a", "Lamp p");
    check_in("hooks/useTheme.lua", "local a = function(b) return b.z end return a", "useTheme p");
    check_in("hooks/end.lua", "local a = function(b) return b.z end return a", "End p");
    check_in("hooks/theme.lua", "local a = {} function a.f() end return a", "Theme");
    // One with a name of its own keeps it.
    check_in("Lamp.lua", "local function light(b) return b.z end return light", "light p");
}

/// The names of the parameters of one function with these types.
#[track_caller]
fn check_typed(source: &'static str, types: &[u8], expected: &str) {
    assert_eq!(run_typed(source, None, false, &[types]).names(), expected, "{source}");
}

const OPTIONAL_NUMBER: u8 = LBC_TYPE_NUMBER | LBC_TYPE_OPTIONAL_BIT;
const CFRAME: u8 = LBC_TYPE_TAGGED_USERDATA_BASE;
/// What Luau writes for every type it does not know.
const USERDATA: u8 = 7;

#[test]
fn a_recorded_type_refuses_a_name_of_another_kind() {
    let text = "function f(a) y.Text = a end";
    check_typed(text, &[LBC_TYPE_NUMBER], "p");
    check_typed(text, &[OPTIONAL_NUMBER], "p");
    check_typed(text, &[LBC_TYPE_TABLE], "p");
    for fits in [LBC_TYPE_STRING, LBC_TYPE_ANY, USERDATA] {
        check_typed(text, &[fits], "text");
    }
    // The first argument of `ipairs` is a list, if it is no text.
    check_typed("function f(a) for _, b in ipairs(a) do y(b.z) end end", &[LBC_TYPE_STRING], "p _ v");
    check_typed("function f(a) for _, b in ipairs(a) do y(b.z) end end", &[LBC_TYPE_TABLE], "list _ item");
    check_typed("function f(a) y:TakeDamage(a) end", &[LBC_TYPE_VECTOR], "vector3");
    check_typed("function f(a) y:TakeDamage(a) end", &[CFRAME], "p");
    check_typed("function f(a) y:FindFirstChild(a) end", &[LBC_TYPE_NUMBER], "p");
    check_typed("function f(a) if a then y() end end", &[LBC_TYPE_STRING], "p");
    // The next best evidence has its turn.
    check_typed("function f(a) y.Text = a z.level = tonumber(a) end", &[LBC_TYPE_NUMBER], "p");
    check_typed("local function f(a) y.Text = a end f(x.Level)", &[LBC_TYPE_NUMBER], "f level");
}

#[test]
fn what_the_script_calls_a_thing_is_its_name_whatever_it_is() {
    check_typed("function f(a) y.index = a end", &[LBC_TYPE_STRING], "index");
    check_typed("function f(a) y.text = tostring(a) end", &[LBC_TYPE_NUMBER], "p");
    check_typed("function f(a) y.lastPart = a end", &[LBC_TYPE_NUMBER], "lastPart");
    check_typed("local function f(a) y(a) end f(x.Title)", &[LBC_TYPE_TABLE], "f title");
    check_all(&[
        ("local a = x.Amount y(a)", "amount"),
        ("local a = x.LockedToPart == true y(a)", "lockedToPart"),
    ]);
}

#[test]
fn a_value_refuses_a_name_of_another_kind() {
    check_all(&[
        ("local a = tonumber(x.Name) y(a)", "number"),
        ("local a = tonumber(x.Text) y(a)", "number"),
        ("local a = math.floor(x.Text) y(a)", "number"),
        ("local a = tonumber(x.Level) y(a)", "level"),
        ("local a = tostring(x.Character) y(a)", "text"),
        ("local a = tostring(x.Title) y(a)", "title"),
        // What is said of the number goes for it as well.
        ("local a = tonumber(x.Name) local b = tonumber(y.Name) print(math.max(a, b))", "number number2"),
        ("local a = 0 for _, b in x do local c = tonumber(b.Name) if c > a then a = c end end print(a)", "maxNumber _ v number"),
        ("local a = f() * 2 + 1 y.Text = a", "text"),
        ("local a = math.random() * 2 y.Text = a", "v"),
        ("local a = math.random() * 2 y.Text = a y.level = a", "v"),
        ("local a = 1 .. \"x\" y:TakeDamage(a)", "text"),
        // The script has a `math` of its own.
        ("local a = math.random() * 2 y.Text = a math = z", "text"),
    ]);
}

/// A parameter that is recorded as a text goes by what other sources call a
/// `list` or a `value` that is used like it, if that is a text.
#[test]
fn a_recorded_type_is_as_good_as_a_word_for_the_kind() {
    let source = "function f(a, b) return a:sub(1, #b) == b end";
    check_typed(source, &[LBC_TYPE_STRING, LBC_TYPE_STRING], "text prefix");
}

/// What is done with a thing in one arm of a test says nothing of the others.
#[test]
fn a_parameter_of_several_kinds_has_the_name_of_none() {
    let either = "function f(a) if typeof(a) == \"CFrame\" then y.CFrame = a:Inverse() \
        elseif typeof(a) == \"Instance\" and a:IsA(\"BasePart\") then a.CanCollide = z y:Destroy(a.CFrame) end end";
    check_all(&[
        (either, "value"),
        ("function f(a) if typeof(a) == \"CFrame\" then y:PivotTo(a) elseif typeof(a) == \"Vector3\" then y(a.X) end end", "value"),
        // Other sources call what has a `UserId` a player.
        ("function f(a) if typeof(a) == \"Instance\" then y(a.UserId) elseif typeof(a) == \"number\" then y(a) end end", "value"),
        // One kind alone names it.
        ("function f(a) if typeof(a) == \"CFrame\" then y:PivotTo(a) end end", "cframe"),
        ("function f(a) if typeof(a) == \"Instance\" and a:IsA(\"BasePart\") then y(a) end end", "part"),
        ("function f(a) if type(a) == \"userdata\" and typeof(a) == \"CFrame\" then y:PivotTo(a) end end", "cframe"),
        // The type is asked for once.
        ("function f(a) local b = typeof(a) if b == \"CFrame\" then y:PivotTo(a) elseif b == \"Vector3\" then y(a.X) end end", "value typeName"),
        ("function f(a) local b = typeof(a) if b == \"CFrame\" then y:PivotTo(a) end end", "cframe typeName"),
        // Both are sequences.
        (
            "function f(a) if typeof(a) == \"ColorSequence\" then y(a.Keypoints) elseif typeof(a) == \"NumberSequence\" then z(a) end end",
            "sequence",
        ),
        ("function f(a) if type(a) == \"function\" then a() elseif type(a) == \"table\" then a.run() end end", "callback"),
        // What the function or its callers call it.
        ("function f(a) y.goal = a if typeof(a) == \"CFrame\" then y:PivotTo(a) elseif typeof(a) == \"Vector3\" then y:MoveTo(a) end end", "goal"),
        (
            "local function f(a) if typeof(a) == \"CFrame\" then y:PivotTo(a) elseif typeof(a) == \"Vector3\" then y(a.X) end end f(x.Origin)",
            "f origin",
        ),
    ]);
}

#[test]
fn what_one_class_alone_has_names_the_thing() {
    check_all(&[
        ("for _, a in x:GetChildren() do a:Emit(5) end", "_ emitter"),
        ("for _, a in x:GetDescendants() do a.Rate = 5 end", "_ emitter"),
        ("function f(a) a.Drag *= 2 end", "emitter"),
        ("function f(a) a.Parent = y a:Emit(5) a:Destroy() end", "emitter"),
        ("function f(a) a:ScaleTo(2) end", "model"),
        ("function f(a) a.CanQuery = false end", "part"),
        ("function f(a) a.CanTouch = false a.Enabled = z end", "part"),
        ("function f(a) print(a.AssemblyCenterOfMass) end", "part"),
        ("function f(a) a.Width0 = 1 a.CurveSize1 = 2 end", "beam"),
        ("function f(a) a.C0 = a.C1 end", "joint"),
        // The name of what was called is that of another kind of thing.
        ("local a, b = y.Ray(1, 2) if a and a.Anchored then z(b, a.Color) end", "part v"),
        ("local a = y.Ray(1, 2) z(a.Origin)", "ray"),
        ("local a = table.freeze({ Arm = 1, WalkSpeed = 2 }) z(a.Arm, a.WalkSpeed)", "config"),
        ("function f(a) a:AdjustSpeed(2) end", "track"),
        // A clone says more, and so does what the value is read from.
        ("local a = x:Clone() a:ScaleTo(2)", "clone"),
        ("local a = x:Clone() a.CanQuery = false", "clone"),
        ("local a = x.Hat a.CanQuery = false", "hat"),
        ("local a = Player.RightShoulder(x) y(a.C0)", "rightShoulder"),
    ]);
}

#[test]
fn what_others_have_too_names_nothing() {
    check_all(&[
        // A signal of the script, and tables that say how fast and how much.
        ("function f(a) a:Emit(5) end", "object"),
        ("function f(a) print(a.Rate) end", "p"),
        // Of a light, and of what a player chose for his screen.
        ("function f(a) print(a.Shadows) end", "p"),
        ("function f(a) a.Rate = 1 a.Damage = 2 end", "state"),
        ("function f(a) a.Width0 = 1 a.Damage = 2 end", "state"),
        ("function f(a) a:FireServer(5) end", "remote"),
        // Owners that disagree, and a class it is asked for that is another.
        ("function f(a) a.Width0 = 1 a.C0 = 2 end", "state"),
        ("for _, a in x:GetChildren() do if a:IsA(\"BasePart\") then a.CanQuery = false elseif a:IsA(\"Decal\") then a:Destroy() end end", "_ child"),
        ("for _, a in x:GetChildren() do if a:IsA(\"BasePart\") then a.CanQuery = false end end", "_ part"),
        ("local a = script.Parent if not a:IsA(\"Tool\") then return end a.Equipped:Connect(f)", "tool"),
        ("function f(a) if typeof(a) == \"Instance\" then a.CanQuery = false elseif typeof(a) == \"table\" then a.go() end end", "value"),
        // Shared by many: a label, a button and a box; a light, a beam and a trail; a part and `RaycastParams`.
        ("for _, a in x:GetChildren() do a.TextTransparency = 1 end", "_ child"),
        ("for _, a in x:GetChildren() do a.Brightness = 1 end", "_ child"),
        ("for _, a in x:GetChildren() do a.CollisionGroup = y end", "_ child"),
        ("for _, a in x:GetChildren() do a.TimePosition = 0 end", "_ child"),
    ]);
}

/// `FindPlayer(part)` gives a player and takes none, unless the verb does something
/// to it, or what it gives is only something of it.
#[test]
fn what_a_function_gives_is_not_what_it_takes() {
    check_all(&[
        ("function FindPlayer(a) return x[a.Parent] end", "p"),
        // It gives what it was given.
        ("function FindPlayer(a) if a.Parent then return a end return x[a.Parent] end", "player"),
        ("function getHumanoid(a) return x[a.Name] end", "p"),
        ("function RemovePlayer(a) x[a.Name] = nil end", "player"),
    ]);
}
