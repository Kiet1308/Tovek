//! Each test is a small program and how it reads once every block of it has
//! been closed.

use super::again::again;
use crate::engine::{
    names::Names,
    print,
    tree::{
        read::{Parsed, parse},
        *,
    },
};

pub(in crate::engine::build) fn text(mut program: Parsed) -> String {
    let mut names = Names::default();
    names.of = program.names;
    let counter = Text(program.strings.len() as u32);
    program.tree.texts.push("i");
    names.of.resize(program.tree.locals.len(), counter);
    print::print(&program.tree, &names, &program.strings, &[], &Default::default(), usize::MAX, &mut Default::default()).expect("a text")
}

pub(in crate::engine::build) fn without_lines(program: &mut Parsed) {
    program.tree.expr_lines.clear();
    program.tree.stmt_lines.fill(Row::default());
    program.tree.reached();
    program.tree.arms.iter_mut().for_each(|arm| arm.line = 0);
}

/// The words of a text, whatever the lines are.
fn words(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Both see the program after one pass; a second one finds nothing to do.
#[track_caller]
fn compare(source: &'static str, expected: &str, lined: bool) {
    let mut program = parse(source);
    if !lined {
        without_lines(&mut program);
    }
    again(&mut program.tree, false);
    let mut twice = parse(source);
    if !lined {
        without_lines(&mut twice);
    }
    again(&mut twice.tree, false);
    again(&mut twice.tree, false);
    let once = text(program);
    assert_eq!(words(&once), words(expected), "lines: {lined}\n{once}");
    if !lined {
        assert_eq!(text(twice), once, "the second time");
    }
}

/// With the lines the program has here.
#[track_caller]
fn lined(source: &'static str, expected: &str) {
    compare(source, expected, true);
}

#[track_caller]
fn unlined(source: &'static str, expected: &str) {
    compare(source, expected, false);
}

#[track_caller]
fn check(source: &'static str, expected: &str) {
    lined(source, expected);
    unlined(source, expected);
}

#[track_caller]
fn stays(source: &'static str) {
    check(source, source);
}

#[test]
fn nested_tests_are_one() {
    check("if a then if b then f() end end", "if a and b then f() end");
    check("if x.y == 1 then if a or b then f() end end", "if x.y == 1 and (a or b) then f() end");
    check("local v if v then if v and b then f() end end", "local v if v and b then f() end");
    stays("if a then if b then f() else g() end end");
    stays("if a then if b then f() end else g() end");
}

#[test]
fn the_positive_test_stands_first() {
    check("if not a then f() else g() end", "if a then g() else f() end");
    check("if not a or not b then f() else g() end", "if a and b then g() else f() end");
    stays("if not a or b then f() else g() end");
    // The short case would get lost below the long one.
    stays(
        "if not a then f() else
            g(1) g(3) g(4) g(6) g(7) g(9) g(10) g(13) g(15)
        end",
    );
    stays("if a ~= b then f() else g() end");
    check("if a then else f() end", "if not a then f() end");
}

#[test]
fn a_chain_is_a_list() {
    check(
        "if a then f() else if b then g() else if c then h() else k() end end end",
        "if a then f() elseif b then g() elseif c then h() else k() end",
    );
    check("if not a then if b then f() end else g() end", "if a then g() elseif b then f() end");
    // The empty arm says what is left out.
    check(
        "local x if x == 1 then f() else if x == 3 then else if x == 4 then g() else h() end end end",
        "local x if x == 1 then f() elseif x == 3 then elseif x == 4 then g() else h() end",
    );
    unlined(
        "if a then f() else if b then return 1 end g() end",
        "if a then f() elseif b then return 1 else g() end",
    );
    unlined(
        "for i = 1, 2 do if a then f() else if not b and c ~= 1 then break end g() end end",
        "for i = 1, 2 do if a then f() elseif b or c == 1 then g() else break end end",
    );
    // Its lines have a place for the `else` of its own.
    lined(
        "if a then
            f()
        else
            if b then
                return 1
            end
            g()
        end",
        "if a then f() else if b then return 1 end g() end",
    );
}

#[test]
fn a_long_chain_does_not_recurse() {
    let source: String = (0..5000).map(|at| format!("if x.k == {at} then f({at}) else ")).collect();
    let source = source + &"end ".repeat(5000);
    // The reader recurses, the rules do not.
    let done = std::thread::Builder::new().stack_size(1 << 30).spawn(move || {
        let mut program = parse(source.leak());
        again(&mut program.tree, false);
        let Stmt::If { arms, .. } = program.tree.block(program.tree.functions[0].body)[0] else { panic!("no `if`") };
        arms.len
    });
    assert_eq!(done.unwrap().join().unwrap(), 5000);
}

#[test]
fn nothing_stands_in_the_else_of_an_arm_that_leaves() {
    check(
        "if a then return 1 else f() if b then g() end h() end k()",
        "if a then return 1 end f() if b then g() end h() k()",
    );
    check("if a then f() return 1 else return 2 end", "if a then f() return 1 end return 2");
}

#[test]
fn a_lone_leaving_else_is_a_guard() {
    check("if a.b then f() g() else return 1 end h()", "if not a.b then return 1 end f() g() h()");
    check("if a and b == 1 then f() g() else return 1 end", "if not a or b ~= 1 then return 1 end f() g()");
    // Shorter as it is, or no better the other way round.
    stays("if a then f() else return 1 end h()");
    stays("if a < b then f() g() else return 1 end h()");
    stays("if a then f() elseif b then g() h() else return 1 end k()");
}

#[test]
fn what_happens_anyway_is_not_said() {
    check("f() return", "f()");
    check("if a then f() g() else return end", "if a then f() g() end");
    check(
        "if a then k() end if b then f() if c then g() return end return end",
        "if a then k() end if b then f() if c then g() end end",
    );
    stays("if a then f() return end if b then return end g()");
    stays("f() if a then return end");
    stays("while a do if b then f() return end end");
    check("for i = 1, 2 do if a then f() else continue end end", "for i = 1, 2 do if a then f() end end");
    stays("if a then return end f()");
    stays("repeat if a then f() else continue end until b");
}

#[test]
fn tests_of_one_thing_are_a_chain() {
    unlined(
        "local x if x == 1 then return 1 end if x == 2 then return 2 end f()",
        "local x if x == 1 then return 1 elseif x == 2 then return 2 end f()",
    );
    unlined(
        "if t.k == 1 then return 1 end if t.k == 2 then return 2 end if a then return end",
        "if t.k == 1 then return 1 elseif t.k == 2 then return 2 end if a then return end",
    );
    unlined("if a then return end if b then return end", "if a then return end if b then return end");
    unlined("if x == 1 then f() end if x == 2 then return 2 end", "if x == 1 then f() end if x == 2 then return 2 end");
}

#[test]
fn lines_tell_a_chain_from_two_tests() {
    let chain = "if a then f() return 1 elseif b then return 2 end";
    lined(
        "if a then
            f()
            return 1
        elseif b then
            return 2
        end",
        chain,
    );
    let apart = "if a then f() return 1 end if b then return 2 end";
    lined(
        "if a then
            f()
            return 1
        end
        if b then
            return 2
        end",
        apart,
    );
    // Four tests of one thing in a row are a chain even so.
    lined(
        "if t.k == 1 then
            return 1

        elseif t.k == 2 then
            return 2

        elseif t.k == 3 then
            return 3

        elseif t.k == 4 then
            return 4
        end",
        "if t.k == 1 then return 1 elseif t.k == 2 then return 2 elseif t.k == 3 then return 3 elseif t.k == 4 then return 4 end",
    );
}

#[test]
fn the_rest_of_a_loop_behind_a_guard() {
    unlined(
        "for i = 1, 2 do if a then f(1) f(3) f(4) f(8) end end",
        "for i = 1, 2 do if not a then continue end f(1) f(3) f(4) f(8) end",
    );
    unlined(
        "for i = 1, 2 do if a then f(1) if b then f(2) f(4) f(5) f(9) end end end",
        "for i = 1, 2 do if not a then continue end f(1) if not b then continue end f(2) f(4) f(5) f(9) end",
    );
    let same = [
        "for i = 1, 2 do if a then f(1) f(3) f(4) end end",
        "for i = 1, 2 do if a then f(1) f(3) f(4) f(8) end g() end",
        "for i = 1, 2 do if a then f(1) f(3) f(4) f(8) return end end",
        "for i = 1, 2 do if a then f(1) f(3) f(4) f(8) else g() end end",
        "for i = 1, 2 do if a < b then f(1) f(3) f(4) f(8) end end",
        // `until` may read what the guard would skip.
        "repeat if a then f(1) f(3) f(4) f(8) end until b",
    ];
    same.into_iter().for_each(|source| unlined(source, source));
}

#[test]
fn lines_tell_a_guard_from_a_nested_rest() {
    lined(
        "for i = 1, 2 do
            if a then


                f() g()
            end
        end",
        "for i = 1, 2 do if not a then continue end f() g() end",
    );
    // Nor has a call put back: what stands beside it tells.
    let mut program = parse("for i = 1, 2 do\nif a and f(i) then\n\n\nf() g() end end");
    for expr in &mut program.tree.exprs {
        if let Expr::Call { count: 1, marks, .. } = expr {
            marks.restored = true;
        }
    }
    again(&mut program.tree, false);
    assert!(words(&text(program)).starts_with("for i = 1, 2 do if not a or not f(i) then"));
    // A name has no line of its own.
    lined(
        "for _, x in t do
            if not x then


                f() g()
            end
        end",
        "for _, x in t do if x then continue end f() g() end",
    );
    // One statement says it as shortly in the `if`.
    lined(
        "for i = 1, 2 do
            if a then



                f()
            end
        end",
        "for i = 1, 2 do if a then f() end end",
    );
    lined(
        "for i = 1, 2 do
            if a

                and b then
                f()
            end
        end",
        "for i = 1, 2 do if a and b then f() end end",
    );
    lined(
        "for i = 1, 2 do
            if a.x


                and b.x then
                f(1) f(3) f(4) f(8)
            end
        end",
        "for i = 1, 2 do if not a.x then continue end if b.x then f(1) f(3) f(4) f(8) end end",
    );
}

#[test]
fn a_deep_nest_at_the_end_of_a_loop_is_a_row_of_guards() {
    lined(
        "for i = 1, 2 do if a then f(1) if b then f(2) if c then f(3) if d then f(4) end end end end end",
        "for i = 1, 2 do if not a then continue end f(1) if not b then continue end f(2) if c then f(3) if d then f(4) end end end",
    );
    lined(
        "for i = 1, 2 do if a then f(1) if b then f(2) if c then f(3) end end end end",
        "for i = 1, 2 do if a then f(1) if b then f(2) if c then f(3) end end end end",
    );
}

#[test]
fn guards_that_go_the_same_way_are_one() {
    unlined(
        "for i = 1, 2 do if a then continue end if b then continue end f() end",
        "for i = 1, 2 do if a or b then continue end f() end",
    );
    unlined(
        "while x do if a or b then break end if c or d then break end if e then break end f() end",
        "while x do if a or b or c or d then break end if e then break end f() end",
    );
    let same = [
        "while x do if a then break end if b then continue end f() end",
        "if a then return 1 end if b then return 1 end f()",
    ];
    same.into_iter().for_each(|source| unlined(source, source));
}

#[test]
fn loops_with_a_test_at_one_end() {
    check("while true do if a == 1 then break end f() end", "while a ~= 1 do f() end");
    // With a NaN `a < b` and `a >= b` are both false.
    check("while true do if a < b then break end f() end", "while not (a < b) do f() end");
    check("while true do f() if a then break end end", "repeat f() until a");
    check("while true do f() if b then break end g() if a then break end end", "repeat f() if b then break end g() until a");
    let same = [
        // There the test would run, here it does not.
        "while true do if x == 1 then f() continue end g() if a then break end end",
        "while true do f() if a then g() break end end",
    ];
    same.into_iter().for_each(stays);
    // A `break` leaves both alike.
    check("while true do f() if b then break end g() if a then break end end", "repeat f() if b then break end g() until a");
    // The jumps of another loop are none of this one.
    check(
        "while true do for i = 1, 2 do if b then break end f() end if a then break end end",
        "repeat for i = 1, 2 do if b then break end f() end until a",
    );
}

#[test]
fn the_same_end_of_both_arms_stands_behind() {
    check("if a then f() g(1) else h() g(1) end", "if a then f() else h() end g(1)");
    check("if a then g(1) else h() g(1) end", "if not a then h() end g(1)");
    check(
        "if a then f() t.x = 1 elseif b then g() t.x = 1 else h() t.x = 1 end",
        "if a then f() elseif b then g() else h() end t.x = 1",
    );
    check("if a then f() if b then g() end else h() if b then g() end end", "if a then f() else h() end if b then g() end");
    let same = [
        // Every closure is an object of its own.
        "if a then f() g(function() end) else h() g(function() end) end",
        "if a then local x = f() g(x) else local x = h() g(x) end",
        "if a then f() g(1) elseif b then g(1) else h() g(1) end",
        "if a then f() g(1) else h() g(2) end",
    ];
    same.into_iter().for_each(stays);
}

#[test]
fn a_test_can_be_stored() {
    check("local x if a < 1 then x = true else x = false end", "local x = a < 1");
    check("local x f() if a then x = false else x = true end", "local x f() x = not a");
    check("local x if x == 1 then x = true else x = false end", "local x x = x == 1");
    stays("local x if a then x = true else x = false end");
    stays("if a < 1 then t.x = true else t.x = false end");
}

#[test]
fn neighbours_that_do_the_same_are_one_arm() {
    check(
        "if a then f() elseif b == 1 then g() elseif c then g() elseif d then h() else g() end",
        "if a then f() elseif b == 1 or c then g() elseif d then h() else g() end",
    );
    check("if a then f() elseif b then f() else g() end", "if a or b then f() else g() end");
    stays("if a then f() elseif b then f(1) elseif c then f() end");
}

#[test]
fn a_test_for_nothing_keeps_what_it_runs() {
    check("local a if a then end f()", "local a f()");
    check("local a if not a or a == 1 then end f()", "local a f()");
    check("if f(1) then end", "f(1)");
    check("if not f(1) then end", "f(1)");
    check("local a if a and f(1) then end", "local a if a then f(1) end");
    check("local a if a or f(1) then end", "local a if not a then f(1) end");
    check("if a.b == nil then end", "if a.b then end");
    // The comparison may call `__eq`.
    stays("local a, b if a == b then end");
    stays("local a if a < 1 then end");
}

#[test]
fn a_variable_that_keeps_itself() {
    let and = "local x = f() and g()";
    unlined("local x = f() if x then x = g() end", and);
    lined("local x = f() if x then x = g() end", and);
    unlined("local x = f() if not x then x = g() end", "local x = f() or g()");
    unlined("local x x = y.a if x then x = 1 end", "local x x = y.a and 1");
    let same = [
        "local x = f() if x then x = g(x) end",
        "local x = f() if x then x = function() end end",
        // A closure from before may read it.
        "local x x = f() if x then x = g() end",
    ];
    same.into_iter().for_each(|source| unlined(source, source));
    // On lines of its own only what stays short.
    lined(
        "local x = f()
        if not x then x = g(1) end",
        "local x = f() or g(1)",
    );
    lined(
        "local x = f()
        if not x then x = g(t.a, t.b, t.c, t.d) end",
        "local x = f() x = x or g(t.a, t.b, t.c, t.d)",
    );
}

#[test]
fn a_default_on_one_line_is_an_or() {
    let source = "local x x = f(x) h() if not x then x = g() end";
    check(source, "local x x = f(x) h() x = x or g()");
    lined(
        "local x x = f(x) h() if not x then
            x = g()
        end",
        source,
    );
    stays("local x x = f(x) h() if x then x = g() end");
    stays("local x, y x = f(x) h() if not x then y = g() end");
}

#[test]
fn a_test_that_is_returned() {
    check("if a == b then return true end return false", "return a == b");
    check("if a == b and not c then return true else return false end", "return a == b and not c");
    check("if a then return false end return true", "return not a");
    check("if a == b then return false end return true", "return a ~= b");
    for source in [
        // `a` need not be a boolean.
        "if a then return true end return false",
        "if a and b == c then return true end return false",
        "if not a then return false end return true",
        "if a < b then return false end return true",
        "if a and b then return false end return true",
        "if a == b then return true end return nil",
        // One of several guards.
        "if a then return false end if b then return false end return true",
    ] {
        stays(source);
    }
}

#[test]
fn a_loop_luau_wrote_out() {
    // Two on one line may be two statements, three that count are a loop.
    lined("f(1) f(2)", "f(1) f(2)");
    lined("f() f() f()", "f() f() f()");
    lined("f(1) f(2) f(3)", "for i = 1, 3 do f(i) end");
    lined(
        "

        f(1) f(2) f(3)",
        "for i = 1, 3 do f(i) end",
    );
    lined(
        "g()

        t[5] = 5 t[4] = 5 t[3] = 5

        g()",
        "g() for i = 5, 3, -1 do t[i] = 5 end g()",
    );
    lined(
        "if a then

            f(1) g(1) f(2) g(2)
        end",
        "if a then for i = 1, 2 do f(i) g(i) end end",
    );
    // Other numbers are made of the one that counts.
    lined(
        "

        f(0, t[1], 9) f(4, t[2], 8) f(8, t[3], 7)",
        "for i = 0, 2 do f(i * 4, t[i + 1], 9 - i) end",
    );
    lined(
        "

        f(1, 0, 5) f(2, 8, 5) f(3, 16, 5)",
        "for i = 0, 2 do f(i + 1, i * 8, 5) end",
    );
    // `x * x * x` is not always `x ^ i` with a 3.
    unlined("f(x ^ 2) f(x ^ 3) f(x ^ 4) f(x ^ 5)", "f(x ^ 2) f(x ^ 3) f(x ^ 4) f(x ^ 5)");
    // Without lines it takes four, or three of several statements.
    unlined("f(1) f(2) f(3)", "f(1) f(2) f(3)");
    unlined("g() f(1) f(2) f(3) f(4) g()", "g() for i = 1, 4 do f(i) end g()");
    unlined("f() f() f() f()", "for i = 1, 4 do f() end");
    unlined(
        "local a = g(1) f(a, 2) local b = g(2) f(b, 4) local c = g(3) f(c, 6)",
        "for i = 1, 3 do local a = g(i) f(a, i * 2) end",
    );
    // Something reads what the last pass leaves behind.
    let read = "local a = g(1) f(a) local b = g(2) f(b) local c = g(3) f(c) h(c)";
    unlined(read, read);
    unlined("f(1) f(2) f(4) f(8)", "f(1) f(2) f(4) f(8)");
    unlined("f(0.1) f(0.2) f(0.3) f(0.4)", "f(0.1) f(0.2) f(0.3) f(0.4)");
    let same = [
        // Any two numbers are a progression.
        "

        f(1) f(3)

        ",
        "

        f(1) f(2) f(4)",
        "

        f(1, 5) f(2, 6) f(3, 8)",
        // The numbers of a loop that Luau writes out are whole here.
        "

        f(1, 0.5) f(2, 1.5) f(3, 2.5)",
    ];
    for source in same {
        lined(source, source);
    }
}
