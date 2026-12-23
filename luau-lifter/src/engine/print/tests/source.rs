//! Line breaks the source had, as its lines tell.

use super::*;

/// Calls named after the lines they carry.
fn steps(lines: &[u32]) -> String {
    program(|b| lines.iter().map(|&line| (b.step(&format!("f{line}")).0, line)).collect())
}

#[test]
fn a_gap_in_the_source_is_one_blank_line() {
    assert_eq!(steps(&[2, 3]), "f2()\nf3()");
    assert_eq!(steps(&[2, 5, 40]), "f2()\n\nf5()\n\nf40()");
    // Code that moved says nothing.
    assert_eq!(steps(&[5, 2, 0, 9]), "f5()\nf2()\nf0()\nf9()");
}

/// No instruction tells the line of an `end`: it is the one below the body.
#[test]
fn a_block_ends_a_line_below_its_last_statement() {
    let after = |line: u32| {
        program(|b| {
            let mut test = b.branch(&[(b.global("x"), &[(b.step("f").0, 2)])], &[]);
            b.0.borrow_mut().tree.arms[0].line = 1;
            test.1 = 0;
            vec![test, (b.step("g").0, line)]
        })
    };
    assert_eq!(after(4), "if x then\n\tf()\nend\ng()");
    assert_eq!(after(5), "if x then\n\tf()\nend\n\ng()");
    // The function falls off its end, which has the line of the `end`.
    let function = |line: u32| {
        program(|b| {
            let body = b.function_as(&[], &[(b.step("f").0, 2)], |f| f.lines = Lines { first: 1, last: 3 });
            vec![(b.declare(&["h"], &[b.on(1, body)]).0, 1), (b.step("g").0, line)]
        })
    };
    assert_eq!(function(4), "local function h()\n\tf()\nend\ng()");
    assert_eq!(function(5), "local function h()\n\tf()\nend\n\ng()");
}

/// So does a closing bracket below what stands on lines of its own.
#[test]
fn a_bracket_closes_a_line_below_the_last_entry() {
    let gap = |value: &dyn Fn(&Build) -> Id, line: u32| {
        let text = program(|b| vec![(b.declare(&["x"], &[b.on(1, value(b))]).0, 1), (b.step("g").0, line)]);
        text.ends_with("\n\ng()")
    };
    let table = |b: &Build| b.items(&[Item { key: Key::Next, value: b.number(1.0), line: 2 }]);
    assert!(!gap(&table, 4) && gap(&table, 5));
    let call = |b: &Build| b.parts(b.call(b.global("f"), &[b.global("x")]), &[(0, 2)]);
    assert!(!gap(&call, 4) && gap(&call, 5));
    let returns = |b: &Build| b.function_as(&[], &[(b.give(&[]).0, 2)], |f| f.lines = Lines { first: 1, last: 2 });
    assert!(!gap(&returns, 4) && gap(&returns, 5));
    // Two entries without lines take one each if just that many are there.
    let plain = |b: &Build| b.array(&[b.number(1.0), b.number(2.0)]);
    assert!(gap(&plain, 4) && !gap(&plain, 5) && gap(&plain, 6));
}

#[test]
fn variables_declared_on_one_line_stay_together() {
    let text = program(|b| {
        let on = |name: &str, line| (b.declare(&[name], &[]).0, line);
        vec![on("a", 2), on("b", 2), on("c", 3), on("d", 0), on("e", 0)]
    });
    // Nothing says that the last two were apart.
    assert_eq!(text, "local a, b\nlocal c\nlocal d, e");
    // The last one belongs to the function.
    let text = program(|b| {
        let on = |name: &str| (b.declare(&[name], &[]).0, 2);
        vec![on("a"), on("b"), on("f"), b.assign(&[b.local("f")], &[b.function(&[], &[])])]
    });
    assert_eq!(text, "local a, b\nlocal function f() end");
}

/// How the entries of a table whose brackets start on line one stand, given
/// the lines of their stores.
fn rows(lines: &[u32], value: impl Fn(&Build, usize) -> Id) -> String {
    let text = program(|b| {
        let items: Vec<_> =
            lines.iter().enumerate().map(|(at, &line)| Item { key: Key::Next, value: value(b, at), line }).collect();
        vec![b.give(&[b.on(1, b.items(&items))])]
    });
    text.strip_prefix("return ").unwrap().to_owned()
}

fn word(b: &Build, at: usize) -> Id {
    b.global(["a", "b", "c", "d"][at % 4])
}

#[test]
fn entries_keep_their_rows() {
    assert_eq!(rows(&[2, 2, 3, 3], word), "{\n\ta, b,\n\tc, d,\n}");
    assert_eq!(rows(&[2, 3, 5], word), "{\n\ta,\n\tb,\n\n\tc,\n}");
    // Nobody reads down a column of numbers.
    let number = |b: &Build, at: usize| b.number(at as f64);
    assert_eq!(rows(&[2, 3, 5], number), "{ 0, 1, 2 }");
    assert_eq!(rows(&[2, 2, 3, 3], number), "{\n\t0, 1,\n\t2, 3,\n}");
    // All beside the bracket: nothing says that it was open.
    assert_eq!(rows(&[1, 1], word), "{ a, b }");
    // One without a line has one of its own, if there are enough for all.
    assert_eq!(rows(&[0, 0, 2, 2], word), "{\n\ta, b,\n\tc, d,\n}");
    assert_eq!(rows(&[0, 0, 0, 4], word), "{\n\ta, b, c,\n\n\td,\n}");
    assert_eq!(rows(&[0, 0, 4, 4], word), "{\n\ta,\n\tb,\n\tc, d,\n}");
    assert_eq!(rows(&[2, 0, 0, 3], word), "{\n\ta, b, c,\n\td,\n}");
    // Above an entry behind a variable stood the code that computes that.
    assert_eq!(rows(&[2, 6], |b, _| b.local("x")), "{\n\tx,\n\tx,\n}");
    // A value made further up says nothing about where the entry ends.
    let above = |b: &Build, at: usize| if at == 1 { b.one(b.on(1, b.call(b.global("f"), &[]))) } else { b.number(0.0) };
    assert_eq!(rows(&[2, 4, 5], above), "{\n\t0,\n\n\t(f()),\n\n\t0,\n}".replace("(f())", "f()"));
    // A row the reader would have to scroll for goes on below.
    let long = rows(&[2; 8], |b, _| b.string("x".repeat(30)));
    assert_eq!(long.lines().map(|line| line.matches(',').count()).collect::<Vec<_>>(), [0, 5, 3, 0]);
    // It does so in front of a small table, not inside of it.
    let pair = |b: &Build, _: usize| {
        let item = |value| Item { key: Key::Next, value, line: 2 };
        b.on(2, b.items(&[item(b.string("x".repeat(20))), item(b.number(1.0))]))
    };
    let long = rows(&[2; 6], pair);
    assert!(long.lines().all(|line| !line.ends_with('{') || line == "{"), "{long}");
    assert_eq!(long.lines().map(|line| line.matches(" },").count()).collect::<Vec<_>>(), [0, 3, 3, 0]);
    // Rows of data that long are made even instead.
    assert_eq!(rows(&[2; 48], number).lines().count(), 5);
}

/// `[key] = nil` in front only makes room in the table.
#[test]
fn padding_has_lines_of_its_own() {
    let text = value(|b| {
        let pad = Item { key: Key::Value(b.string("a")), value: b.add(Expr::Nil), line: 0 };
        let entry = |name: &str, line| Item { key: Key::Name(b.text(name)), value: b.number(1.0), line };
        b.on(1, b.items(&[pad, pad, entry("a", 2), entry("b", 2), entry("c", 3)]))
    });
    assert_eq!(text, "{\n\t[\"a\"] = nil,\n\t[\"a\"] = nil,\n\ta = 1, b = 1,\n\tc = 1,\n}");
    // Also where the source has the first entry beside the bracket.
    let text = value(|b| {
        let pad = Item { key: Key::Value(b.number(1.0)), value: b.add(Expr::Nil), line: 0 };
        let entry = |line| Item { key: Key::Next, value: b.number(1.0), line };
        b.on(1, b.items(&[pad, entry(1), entry(2)]))
    });
    assert_eq!(text, "{\n\t[1] = nil,\n\t1,\n\t1,\n}");
}

/// The template of a table of constants has one line. What follows it tells
/// how many it took.
#[test]
fn constants_are_measured_to_what_follows() {
    let text = |table: fn(&Build) -> Id, other: u32| {
        program(|b| {
            let last = (b.give(&[b.on(2, table(b))]).0, 2);
            let branch = b.branch(&[(b.global("c"), &[last])], &[(b.step("other").0, other)]);
            vec![branch, (b.step("after").0, 40)]
        })
    };
    assert!(text(|b| b.array(&[b.string("a"), b.string("b")]), 6).contains("\treturn { \"a\", \"b\" }\n"));
    assert!(text(|b| b.array(&[b.string("a"), b.string("b")]), 7).contains("\treturn {\n\t\t\"a\",\n"));
    // No `end` stands between a body and the `elseif` below it.
    let chain = |line: u32| {
        program(|b| {
            let last = (b.give(&[b.on(2, b.array(&[b.string("a"), b.string("b")]))]).0, 2);
            let branch = b.branch(&[(b.global("c"), &[last]), (b.on(line, b.not(b.global("d"))), &[])], &[]);
            vec![branch]
        })
    };
    assert!(chain(5).contains("\treturn { \"a\", \"b\" }\n") && chain(6).contains("\treturn {\n\t\t\"a\",\n"));
    // One entry may have a comment, and a table inside takes lines as well.
    assert!(text(|b| b.array(&[b.number(1.0)]), 20).contains("\treturn { 1 }\n"));
    let tables = |b: &Build| b.array(&[b.array(&[b.number(1.0)]), b.array(&[b.number(2.0)])]);
    assert!(text(tables, 5).contains("\treturn { { 1 }, { 2 } }\n"));
    assert!(text(tables, 9).contains("\treturn {\n\t\t{ 1 },\n"));
    // An entry that is no constant is stored on its own line, and has none.
    assert!(
        text(|b| b.array(&[b.local("x"), b.array(&[]), b.string("a"), b.string("b")]), 30).contains("{ x, {}, \"a\", \"b\" }")
    );
}

#[test]
fn arguments_keep_their_lines() {
    let call = |second: u32, width: usize| {
        value(|b| {
            let call = b.call(b.global("f"), &[b.global("x"), b.string("y".repeat(width))]);
            b.parts(b.on(1, call), &[(0, 1), (1, second)])
        })
    };
    let wide = "y".repeat(90);
    assert_eq!(call(2, 90), format!("f(\n\tx,\n\t\"{wide}\"\n)"));
    assert_eq!(call(1, 90), format!("f(x, \"{wide}\")"));
    // A few short words need no lines of their own.
    assert_eq!(call(2, 1), "f(x, \"y\")");
    // One alone reads as well beside the call.
    let one =
        |width: usize| value(|b| b.parts(b.on(1, b.call(b.global("f"), &[b.string("y".repeat(width))])), &[(0, 2)]));
    assert_eq!(one(5), "f(\"yyyyy\")");
    assert!(one(120).starts_with("f(\n\t\"yyy"));
    // Also in a call that is tried first.
    let inner = value(|b| {
        let one = b.parts(b.on(1, b.call(b.global("f"), &[b.string("y")])), &[(0, 2)]);
        b.call(b.global("g"), &[b.global("x"), one])
    });
    assert_eq!(inner, "g(x, f(\"y\"))");
    // Where the one before ends is what counts, not where it starts.
    let after_function = |line: u32| {
        program(|b| {
            let body = b.function_as(&[], &[(b.step("g").0, 2)], |f| f.lines = Lines { first: 1, last: 3 });
            let call = b.call(b.global("f"), &[b.on(1, body), b.global("x")]);
            vec![(b.run(b.parts(b.on(1, call), &[(0, 1), (1, line)])).0, 1)]
        })
    };
    // One short entry is not worth three lines, whatever the source had.
    let entries = |names: &[&str]| {
        value(|b| {
            let entry = |(at, name): (usize, &&str)| Item { key: Key::Name(b.text(name)), value: b.global("x"), line: 2 + at as u32 };
            b.on(1, b.items(&names.iter().enumerate().map(entry).collect::<Vec<_>>()))
        })
    };
    assert_eq!(entries(&["a"]), "{ a = x }");
    assert_eq!(entries(&["a", "b"]), "{\n\ta = x,\n\tb = x,\n}");
    // The next one starts beside the bracket of this one, which leaves the
    // table in it the line it has.
    let beside = value(|b| {
        let names = ["a", "b", "c", "d", "e"];
        let inner = b.on(2, b.record(&names.map(|name| (name, b.number(1.0)))));
        let table = b.on(1, b.items(&[Item { key: Key::Next, value: inner, line: 2 }]));
        b.parts(b.on(1, b.call(b.global("f"), &[table, b.global("x")])), &[(1, 3)])
    });
    assert_eq!(beside, "f({\n\t{ a = 1, b = 1, c = 1, d = 1, e = 1 },\n}, x)");
    // The bracket below takes one of the lines up to the next statement.
    let table = |word: bool, after: u32| {
        program(|b| {
            let table = b.on(3, b.array(&[b.string("a"), b.string("b")]));
            let first = if word { b.global("x") } else { b.on(2, b.call(b.global("x"), &[])) };
            let call = b.parts(b.on(1, b.call(b.global("f"), &[first, table])), &[(0, 2), (1, 3)]);
            vec![(b.run(call).0, 1), (b.step("g").0, after)]
        })
    };
    assert!(table(false, 7).starts_with("f(\n\tx(),\n\t{ \"a\", \"b\" }\n)"));
    assert!(table(false, 8).starts_with("f(\n\tx(),\n\t{\n\t\t\"a\","));
    // Behind words alone it opens beside them.
    assert!(table(true, 7).starts_with("f(x, { \"a\", \"b\" })"));
    assert!(table(true, 8).starts_with("f(x, {\n\t\"a\","));
    let function = value(|b| {
        let body = b.function_as(&[], &[(b.step("g").0, 4)], |f| f.lines = Lines { first: 3, last: 5 });
        b.parts(b.on(1, b.call(b.global("f"), &[b.global("x"), b.on(3, body)])), &[(0, 2), (1, 3)])
    });
    assert_eq!(function, "f(x, function()\n\tg()\nend)");
    assert_eq!(after_function(3), "f(function()\n\tg()\nend, x)");
    // As `setmetatable({ ... }, Class)`, though it had a line of its own.
    assert_eq!(after_function(4), after_function(3));
}

/// `object:Method()` where the object was made on a line above.
#[test]
fn a_method_keeps_its_line_below_a_call() {
    let text = |receiver: u32, line: u32| {
        value(|b| {
            let made = b.on(1, b.call(b.global("make"), &[b.global("x")]));
            let call = b.on(line, b.method(b.one(made), "Name", &[]));
            if receiver != 0 { b.parts(call, &[(RECEIVER, receiver)]) } else { call }
        })
    };
    assert_eq!(text(1, 2), "make(x)\n\t:Name()");
    assert_eq!(text(1, 1), "make(x):Name()");
    assert_eq!(text(0, 2), "make(x):Name()");
    // Entries without lines hide where the table ends.
    let table = value(|b| {
        let made = b.on(1, b.call(b.global("make"), &[b.array(&[b.number(1.0)])]));
        b.parts(b.on(3, b.method(b.one(made), "Name", &[])), &[(RECEIVER, 1)])
    });
    assert_eq!(table, "make({ 1 }):Name()");
}

#[test]
fn a_branch_on_one_line_stays_there() {
    let text = |line: u32, body: fn(&Build) -> Line| {
        program(|b| {
            let branch = b.branch(&[(b.global("x"), &[(body(b).0, line)])], &[]);
            b.0.borrow_mut().tree.arms[0].line = 1;
            vec![branch]
        })
    };
    assert_eq!(text(1, |b| b.give(&[])), "if x then return end");
    assert_eq!(text(1, |b| b.step("f")), "if x then f() end");
    assert_eq!(text(2, |b| b.step("f")), "if x then\n\tf()\nend");
    assert_eq!(text(1, |_| (Stmt::Break, 0)), "if x then\n\tbreak\nend");
    // Too long for it, or with a call that needs its comment.
    assert!(text(1, |b| b.run(b.call(b.global("f"), &[b.string("x".repeat(90))]))).starts_with("if x then\n"));
    let restored = text(1, |b| b.run(b.restored("f", &[])));
    assert_eq!(restored, "if x then\n\tf() -- inferred equivalent call\nend");
}

#[test]
fn a_function_on_one_line_stays_there() {
    let function = |b: &Build, body: Line, last: u32| {
        b.on(1, b.function_as(&["x"], &[(body.0, 1)], |f| f.lines = Lines { first: 1, last }))
    };
    let mapped =
        |last: u32| value(|b| b.call(b.global("map"), &[b.global("t"), function(b, b.give(&[b.local("x")]), last)]));
    assert_eq!(mapped(1), "map(t, function(x) return x end)");
    assert_eq!(mapped(2), "map(t, function(x)\n\treturn x\nend)");
    // It fits the line it is tried on but not the one hundred columns.
    let far = value(|b| b.call(b.global("map"), &[b.string("y".repeat(80)), function(b, b.give(&[b.local("x")]), 1)]));
    assert_eq!(far, format!("map(\"{}\", function(x)\n\treturn x\nend)", "y".repeat(80)));
    let restored = value(|b| b.call(b.global("map"), &[b.global("t"), function(b, b.run(b.restored("f", &[])), 1)]));
    assert_eq!(restored, "map(t, function(x)\n\tf() -- inferred equivalent call\nend)");
}

/// An `elseif` of a long choice keeps its value beside it, unless the source
/// has it below.
#[test]
fn a_value_below_its_condition_stays_there() {
    let text = |line: u32| {
        value(|b| {
            let test = b.on(3, b.not(b.global("y")));
            let shown = b.on(line, b.not(b.global("z")));
            let choice = b.select(&[b.global("x"), b.string("v".repeat(120)), test, shown], b.number(1.0));
            b.record(&[("k", choice)])
        })
    };
    assert!(text(3).ends_with("\n\t\telseif not y then not z\n\t\telse 1,\n}"));
    assert!(text(4).ends_with("\n\t\telseif not y\n\t\tthen not z\n\t\telse 1,\n}"));
}
