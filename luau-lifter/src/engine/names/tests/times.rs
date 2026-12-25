//! What a variable with the value of another one says of when it got it.

use super::check_all;

#[test]
fn a_copy_is_the_one_before_if_a_new_one_stands_in_its_place() {
    check_all(&[
        ("local a = x.Part function f(b) local c = a a = b c.z() end", "part p previousPart"),
        ("local a = x.Part function f(b) local c = a if y then a = b end c.z() end", "part p previousPart"),
        ("local a = x.Part function f(b) local c = a if y then y() else a = b end c.z() end", "part p previousPart"),
        ("local a = x.Part function f(b) local c = a if y then a = b c.z() else y() end end", "part p previousPart"),
        ("local a = x.Part function f(b) local c = a a = b y(function() c.z() end) end", "part p previousPart"),
        // `nil` too, also in a variable with no other value.
        ("local a function g(b) x.Part = b a = b end function f() local c = a a = nil c.z() end", "currentPart part previousPart"),
        (
            "local a function g(b) x.on_board = b a = b end function f() local c = a a = nil c.z() end",
            "current_on_board on_board previous_on_board",
        ),
        ("local a = x.Part function f() local b = a a = function() b() end end", "part previousPart"),
        ("local a = 0 function f() local b = a g() return a - b end function g() a += 2 end", "sum previousSum"),
        // What it held before that is no longer asked for.
        ("local a = x.Part function f(b) local c = a if c ~= b then a = b y(c) end end", "part p previousPart"),
    ]);
}

#[test]
fn a_copy_is_not_the_one_before_while_its_place_may_be_the_same() {
    check_all(&[
        ("local a = x.Part function f(b) local c = a c.z() a = b end", "part p currentPart"),
        // No way leads from the new value to what reads the copy.
        ("local a = x.Part function f(b) local c = a if y then a = b return end c.z() end", "part p currentPart"),
        ("local a = x.Part function f(b) local c = a if y then a = b else c.z() end end", "part p currentPart"),
        ("local a = x.Part function f(b) local c = a if y then a = b elseif c.z then y() end end", "part p currentPart"),
        ("local a = x.Part function f(b) local c = a if y then if z then a = b end return end c.z() end", "part p currentPart"),
        // The function may run at once.
        ("local a = x.Part function f(b) local c = a y(function() c.z() end) a = b end", "part p currentPart"),
        // The part of this turn, whatever comes in the next.
        ("local a = x.Part while y do local b = a y(function() b.z() end) a = a.Parent end", "part part2"),
        // Compared, it is asked just that.
        ("local a = 0 function f() a += 1 local b = a y(function() if b ~= a then return end y() end) end", "count thisCount"),
        ("local a = 0 function f() local b = a y() if b == a then y() end end function g() a += 1 end", "count thisCount"),
        ("local a function f() a = y() local b = a y(function() if b ~= a then return end end) end", "result thisValue"),
    ]);
}

#[test]
fn what_is_kept_is_the_last_one_until_it_is_replaced() {
    check_all(&[
        // Only read where the new one is still to come.
        ("local a function f(b) x.Target = b if a == b then return end a = b end", "previousTarget target"),
        ("local a for _, b in x do local c = b.Target if a ~= c then y(c) end a = c end", "previousTarget _ v target"),
        // Read behind that as well.
        ("local a function f(b) x.Target = b if a == b then return end a = b end function g() return a end", "lastTarget target"),
        ("local a function f(b) x.Target = b if a == b then return end a = b y(a) end", "lastTarget target"),
        ("local a function f(b) x.Now = b a = b y(function(c) return b - a end) end", "lastTime now _"),
        ("local a, b = 0 function f() b = a end function g() a += 1 if a ~= b then y() end end", "count lastCount"),
        // It is the new one that is compared.
        ("local a function f(b) x.Target = b a = b y() if a == b then a = nil end end", "currentTarget target"),
        ("local a function f(b) x.Target = b a = b y(function() if a == b then a = nil end end) end", "currentTarget target"),
        ("local a = 0 function f(b) x.Target = b a = b y() if a ~= b then a = 0 end end", "currentTarget target"),
        ("local a function f(b) x.Target = b y(function() if a == b then a = nil end end) a = b end", "currentTarget target"),
        ("local a, b = 0 b = a function f() a += 1 if a ~= b then y() end end", "count lastCount"),
        ("local a function f(b) x.Now = b a = b y(function() if a == b then a = nil end end) end", "lastTime now"),
    ]);
}

/// Where a copy goes nobody knows that it is one.
#[test]
fn a_copy_is_called_after_its_source_elsewhere() {
    check_all(&[
        ("local a = x.Part local function g(b) y(b) end function f() local c = a a = nil g(c) end", "part g part previousPart"),
        ("local a = x.Part local b = {} function f() local c = a a = nil table.insert(b, c) end", "part parts previousPart"),
        ("local a = x.Part local function f() local b = a a = nil return b end local c = f() y(c)", "part f previousPart part2"),
    ]);
}

/// The name of the source is known only when the copy has one.
#[test]
fn a_copy_waits_for_the_name_of_its_source() {
    check_all(&[
        (
            "local a local function g(b) a = b y(function() return a == b end) end \
             function f(c) g(c.Target) local d = a y(function() return a == d end) end",
            "currentTarget g target p thisTarget",
        ),
        (
            "local a local function g(b) a = b y(function() return a == b end) end \
             function f(c) g(c.Target) local d = a y(d.x) end",
            "currentTarget g target p currentTarget2",
        ),
    ]);
}
