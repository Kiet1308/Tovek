//! What the script says of a name itself: that it is the module it returns.

use super::run;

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
