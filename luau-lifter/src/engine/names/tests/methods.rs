//! Which functions are written with a colon, and what the others call what
//! they take. Each program is one that was made for its rule.

use super::{check, check_methods, run, run_typed};
use crate::deserializer::function::{LBC_TYPE_ANY, LBC_TYPE_NUMBER, LBC_TYPE_TABLE};

/// `Doors.open(door, speed)` works on the record of one door.
#[test]
fn a_stored_field_makes_no_method_of_a_plain_table() {
    let doors = "local T = {} function T.open(a, b) a.State = 1 a.Speed = b end function T.shut(a) a.State = 0 end return T";
    check_methods(doors, "");
    check(doors, "Module self speed self");
    // Beside a function that reads the field they store.
    let read = "local T = {} function T.open(a) a.State = 1 end function T.isOpen(a) return a.State == 1 end";
    check_methods(read, "");
    // The same table as a class.
    let class = "local T = {} T.__index = T function T.open(a, b) a.State = 1 a.Speed = b end function T.shut(a) a.State = 0 end return T";
    check_methods(class, "open shut");
    // Something else made the table, and knows what it is.
    check_methods("local T = Component.new({}) function T.Start(a) a.State = 1 end", "Start");
    check_methods("return function(T) function T.Start(a) a.State = 1 end end", "Start");
    // A better name than `self` stays.
    check("local T = {} function T.play(a) assert(a:IsA(\"Sound\")) a._times = 1 end return T", "Module sound");
}

#[test]
fn a_private_field_is_the_tables_or_of_a_record() {
    check_methods("local T = {} function T.open(a) return a._state end", "");
    check("local T = {} function T.open(a) return a._state end", "functions self");
    check_methods("local T = {} function T.open(a) return a._state end function T.count() return 1 end", "");
    check_methods("local T = { _state = 1 } function T.open(a) return a._state end", "open");
    check_methods("local T = {} T._state = 1 function T.open(a) return a._state end function T.count() return 1 end", "open");
}

#[test]
fn a_method_uses_what_its_table_has() {
    check_methods("local T = { Speed = 1 } function T.faster(a) a.Speed += 1 end function T.max(a) return a.Limit end", "faster");
    // The field one method keeps up to date is read by another.
    check_methods(
        "local T = { Speed = 1 } function T.faster(a) a.Speed += 1 a.Last = 1 end function T.last(a) return a.Last end",
        "faster last",
    );
    // `setmetatable({}, { __index = methods })` somewhere else: they are methods
    // by the fields they share with those that call each other.
    check_methods(
        "local T = {} function T.id(a) return a.data.id end function T.setId(a, b) a.data.id = b end \
         function T.name(a) return a:id() .. a.data.name end function T.count(a) return a.total end return T",
        "id setId name",
    );
    // The same with what they call and the table has not.
    check_methods(
        "local T = {} function T.a(p) p:b() p:Save(1) end function T.b(p) return p.x end function T.c(p) p:Save(2) end function T.d(p) p:Load() end",
        "a b c",
    );
    // The table has a `maid` by chance, which says nothing of `effect`.
    check_methods(
        "local T = {} T.maid = 1 function T.show(a) return a.maid, a.effect end function T.hide(a) return a.effect end return T",
        "show",
    );
    // A frame has a size as well.
    check_methods("local T = { Size = 1 } function T.place(a) a.Size = T.Size a.Position = 1 end", "");
    // That both call a function `run` says nothing.
    check_methods("local T = {} function T.run() end function T.f(a) return a.run end g(T.run)", "");
    check_methods("local T = {} function T.run(a) end function T.f(a) return a.run end function T.g(a) return a.run end T:f()", "run f");
}

#[test]
fn a_method_calls_and_is_called_with_a_colon() {
    check_methods("local T = {} function T.a(p) p:b(1) end function T.b(p, x) print(p.x, x) end function T.c(p) p.y = 1 end", "a b");
    check_methods("local T = {} function T.a(p) p.x = 1 end T:a()", "a");
    // On something else, which has a function of that name as well.
    check_methods("local T = {} function T.play(p) p.x = 1 end Audio.Effects:play()", "");
    check("local T = {} function T.play(p) return p.x end Audio.Effects:play()", "functions self");
    // A sound is stopped, and this table has a `Stop` for something else.
    let sounds = "local T = {} function T.Restart(a) a:Stop() a:Play() end function T.Stop(a) x.find(a).Playing = false end";
    check_methods(sounds, "");
    check_methods("local T = {} function T.Restart(a) a:Stop() end function T.Stop(a) a.Playing = false end", "Restart Stop");
    // What is some Instance is called that, and not `self`.
    check("local T = {} function T.Clone(a, b) local c = a:Clone() c.Parent = b end", "functions instance parent clone");
    // It only passes the call on.
    check_methods("local T = {} function T.fade(p, x) return p:fade(x, 1) end", "");
    // Called with something else.
    check_methods("local T = {} function T.a(p) p:b() end function T.b(p) p.x = 1 end T.a(x.y)", "");
}

/// `function NumberTools:Double(p)`: a module whose author writes colons and has
/// no use for the table.
#[test]
fn a_table_nobody_reads_is_written_with_colons() {
    let tools = "local T = {} function T.Double(a, b) return b * 2 end function T.Half(a, b) return b / 2 end";
    check_methods(tools, "Double Half");
    let with = |beside: &str| run(format!("{tools} {beside} return T").leak(), None, false).methods();
    assert_eq!(with("function T.new() return {} end"), "Double Half");
    assert_eq!(with("T.Double(T, 3)"), "Double Half");
    // The author writes dots as well: nothing shows where.
    assert_eq!(with("function T.Zero() return 0 end"), "");
    assert_eq!(with("function T.Third(a) return a / 3 end"), "");
    assert_eq!(with("T.Double(nil, 3)"), "");
    assert_eq!(with("function T.Third(a, b) a = b end"), "");
    // But where one is a method, the others are.
    assert_eq!(with("function T.Zero() return 0 end T:Half(3)"), "Double Half");
    // In a constructor there is no colon.
    check("local T = { Double = function(a, b) return b * 2 end } function T.Half(a, b) return b / 2 end", "functions _ p self p");
    // React calls these with a dot.
    check_methods(
        "local T = React.Component:extend(\"T\") function T.validateProps(a, b) return b end function T.render(a) return 1 end",
        "render",
    );
    // Who takes a function out by its key passes something else, and so does an event.
    assert_eq!(with("x(function(p, k) T[k](p, 1) end)"), "");
    assert_eq!(with("for k, v in T do x[k].OnServerInvoke = v end"), "");
    assert_eq!(with("for k, v in pairs(T) do v(x, k) end"), "");
    assert_eq!(with("x.Changed:Connect(T.Double)"), "");
    assert_eq!(with("task.spawn(T.Double, T)"), "Double Half");
    // Roblox calls these, and not with the object.
    check_methods("local a = x.Remote a.OnServerInvoke = function(b, c) return c end a.OnInvoke = function(b) b.Seen = 1 end", "");
    check_methods("local T = {} T.__index = T function T.OnInvoke(a, b) a.handler = b end", "OnInvoke");
    // `self` is a name of the script here.
    check_methods("local T = {} function T.Double(a, b) return self * b end", "");
}

/// Roblox calls the first with a player, and a function called like the method it
/// calls on what it is given is none of a player's either.
#[test]
fn what_is_handed_out_or_named_like_its_call_takes_no_self() {
    let table = "local T = {} function T.One(a, b) a.Count = b return a.Count end function T.Two(a, b) print(a.Count, b) end";
    check_methods(&[table, "x.Fn.OnServerInvoke = T.One return T"].join(" ").leak()[..], "");
    check("local T = {} function T.One(a, b) a.Count = b end x.Fn.OnServerInvoke = T.One return T", "Module p count");
    check("local T = {} function T.Kick(a, b) print(a.Name) a:Kick(b) end return T", "Module player message");
    // An object that begins again.
    check_methods("local T = {} T.__index = T function T.Play(a) if a._x then a:Play() end end", "Play");
}

#[test]
fn a_method_in_a_method_leaves_it_its_object() {
    let source = "local T = { x = 1 } function T.make(a) local U = {} function U.get(b, c) return a.x + c end return U end";
    check_methods(source, "make");
    check(source, "v self functions _ p");
    // Nothing in there asks for the outer one.
    check_methods("local T = { x = 1 } function T.make(a) print(a.x) local U = {} function U.get(b, c) return c end return U end", "make get");
}

#[test]
fn a_recorded_type_tells_who_wrote_the_parameter() {
    let methods = |source, first| run_typed(source, None, false, &[&[first, LBC_TYPE_NUMBER]]).methods();
    let unread = "local T = {} function T.Double(a, b) return b * 2 end";
    assert_eq!(methods(unread, LBC_TYPE_TABLE), "Double");
    assert_eq!(methods(unread, LBC_TYPE_ANY), "");
    // `player: Player` is no object of a class either.
    let userdata = 7;
    let class = "local T = {} T.__index = T function T.greet(a, b) a.x = b end";
    assert_eq!(methods(class, LBC_TYPE_TABLE), "greet");
    assert_eq!(methods(class, LBC_TYPE_ANY), "greet");
    assert_eq!(methods(class, userdata), "");
}

/// A name the bytecode recorded is no guess.
#[test]
fn a_recorded_self_that_stores_is_a_method() {
    check_methods("local T = {} function T.open(self!) self.State = 1 end", "open");
}

#[test]
fn large_tables_take_no_longer() {
    let many = |one: &str| one.repeat(20_000);
    for source in [
        "local T = {} ".to_owned() + &many("function T.a(p) p.b = 1 p:c() end T.d = 1 "),
        "local T = {} ".to_owned() + &many("function T.a(p, q) return q end "),
        many("do local T = { x = 1 } function T.a(p) p.x = 1 end end "),
    ] {
        let source: &str = source.leak();
        let took = run(source, None, false).took;
        assert!(took.as_secs() < 2, "{took:?} {}", &source[..60]);
    }
}
