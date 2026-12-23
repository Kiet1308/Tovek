//! Comments about restored calls, and what an observer is told.

use super::*;

const SITE: &str = " -- inferred equivalent call";

/// A function whose calls were put back.
fn helper(b: &Build, calls: u32, body: &[Line]) -> Line {
    b.declare(&["helper"], &[b.function_as(&[], body, |f| f.restored = calls)])
}

#[test]
fn every_line_a_restored_call_starts_on_says_so() {
    let text = program(|b| {
        let call = |n: f64| b.restored("helper", &[b.number(n)]);
        let test = b.branch(&[(call(4.0), &[b.step("f")]), (b.global("x"), &[]), (call(5.0), &[])], &[]);
        vec![
            helper(b, 4, &[]),
            b.run(call(1.0)),
            b.declare(&["y"], &[b.binary(call(2.0), Binary::Add, call(3.0))]),
            test,
            b.repeat_while(call(6.0), &[b.step("f")]),
            (Stmt::Repeat { body: b.body(&[b.step("f")]), until: call(7.0) }, 0),
        ]
    });
    assert_eq!(
        text,
        format!(
            "local function helper() end -- 4 equivalent calls inferred from this helper\n\nhelper(1){SITE}\n\
             local y = helper(2) + helper(3){SITE}\n\nif helper(4) then{SITE}\n\tf()\nelseif x then\nelseif helper(5) then{SITE}\nend\n\n\
             while helper(6) do{SITE}\n\tf()\nend\n\nrepeat\n\tf()\nuntil helper(7){SITE}"
        )
    );
    let one = program(|b| vec![helper(b, 1, &[b.step("f")])]);
    assert_eq!(one, "local function helper() -- 1 equivalent call inferred from this helper\n\tf()\nend");
    // However it is written.
    let stored = |target: fn(&Build) -> Id, unnamed| {
        program(|b| {
            let body = [(b.give(&[b.global("x")]).0, 1)];
            let function = b.function_as(&[], &body, |f| {
                (f.restored, f.unnamed, f.lines) = (3, unnamed, Lines::at(1));
            });
            vec![b.assign(&[target(b)], &[b.on(1, function)])]
        })
    };
    let count = " -- 3 equivalent calls inferred from this helper\n\treturn x\nend";
    assert_eq!(stored(|b| b.global("helper"), false), format!("function helper(){count}"));
    assert_eq!(stored(|b| b.path("M.helper"), false), format!("function M.helper(){count}"));
    assert_eq!(stored(|b| b.local("helper"), true), format!("helper = function(){count}"));
}

/// The comment is about the call, not about the function that ends the line
/// or what is in it.
#[test]
fn a_statement_that_goes_on_below_says_it_above() {
    let text = program(|b| {
        let body = [b.step("f"), b.run(b.restored("helper", &[b.number(2.0)]))];
        vec![
            b.run(b.restored("helper", &[b.number(3.0), b.function(&[], &body)])),
            b.run(b.call(b.global("run"), &[b.function(&[], &body)])),
        ]
    });
    assert_eq!(
        text,
        format!(
            "helper(3, function(){SITE}\n\tf()\n\thelper(2){SITE}\nend)\n\nrun(function()\n\tf()\n\thelper(2){SITE}\nend)"
        )
    );
    let entries = |b: &Build| b.record(&["a", "b", "c", "d", "e", "f", "g", "h"].map(|name| (name, b.restored("helper", &[]))));
    let hugged = program(|b| vec![b.run(b.restored("helper", &[b.number(4.0), entries(b)]))]);
    assert!(hugged.starts_with(&format!("helper(4, {{{SITE}\n\ta = helper(),{SITE}\n")), "{hugged}");
    assert_eq!(hugged.matches(SITE).count(), 9);
    // In front of the comment, which would hide it.
    let bracket = program(|b| {
        let called = b.or(&[b.global("f"), b.global("g")]);
        vec![b.run(b.restored("helper", &[])), b.run(b.call(called, &[]))]
    });
    assert_eq!(bracket, format!("helper();{SITE}\n(f or g)()"));
}

/// No comment can stand in a backtick string, nor in a long one: it stands
/// where the line goes on to its end.
#[test]
fn a_call_in_a_string_says_it_at_the_end() {
    let lines = program(|b| {
        let string = |b: &Build| b.one(b.method(b.string("a%*"), "format", &[b.one(b.restored("helper", &[]))]));
        let one = || b.number(1.0);
        let call = b.one(b.restored("helper", &[]));
        let more = ["d", "e", "f", "g", "h"].map(|name| (name, one()));
        let entries = [&[("a", string(b)), ("b", one()), ("c", call)], &more[..]].concat();
        vec![b.assign(&[b.global("x")], &[b.record(&entries)])]
    });
    let expected = "x = {\n\ta = `a{helper()}`,SITE\n\tb = 1,\n\tc = helper(),SITE\n\td = 1,\n\te = 1,\n\tf = 1,\n\tg = 1,\n\th = 1,\n}";
    assert_eq!(lines, expected.replace("SITE", SITE));
    let text = program(|b| {
        let call = b.one(b.restored("helper", &[]));
        let string = b.one(b.method(b.string("a%*"), "format", &[call]));
        vec![b.run(b.call(b.global("print"), &[string])), b.step("f")]
    });
    assert_eq!(text, format!("print(`a{{helper()}}`){SITE}\nf()"));
    // A function in the string has lines, and what follows it has none.
    let text = program(|b| {
        let body = [b.step("f"), b.run(b.restored("helper", &[]))];
        let call = b.one(b.call(b.restored("helper", &[]), &[b.function(&[], &body)]));
        vec![b.assign(&[b.global("x")], &[b.one(b.method(b.string("a%*"), "format", &[call]))])]
    });
    assert_eq!(text, format!("x = `a{{(helper())(function()\n\tf()\n\thelper(){SITE}\nend)}}`{SITE}"));
    // Nor before one, where it would hide the rest of the line.
    let text = program(|b| {
        let call = b.one(b.call(b.global("f"), &[b.function(&[], &[b.step("f")])]));
        let string = b.one(b.method(b.string("%*"), "format", &[call]));
        vec![b.assign(&[b.global("x")], &[b.binary(b.one(b.restored("helper", &[])), Binary::Concat, string)])]
    });
    assert_eq!(text, format!("x = helper() .. `{{f(function()\n\tf()\nend)}}`{SITE}"));
    let long = "first line\nsecond line\nend";
    let text = program(|b| vec![b.run(b.restored("helper", &[b.string(long)])), b.step("f")]);
    assert_eq!(text, format!("helper([[\n{long}]]){SITE}\nf()"));
}

/// What was seen, as the text it stands at.
fn seen(build: impl FnOnce(&Build) -> Vec<Line>, compact: bool) -> (String, Vec<(What, String)>) {
    let b = Build::default();
    let body = build(&b);
    b.finish(&body);
    let (text, events) = b
        .with(|tree, names, strings| print_seen(tree, names, strings, &Spelling::default(), usize::MAX, compact))
        .expect("no limit");
    for event in &events {
        for at in [event.start, event.end] {
            let before = &text[..at.byte];
            assert_eq!(at.line, before.matches('\n').count() + 1);
            assert_eq!(at.column, before.rsplit('\n').next().unwrap().chars().count() + 1);
        }
    }
    assert!(events.is_sorted_by_key(|event| event.start.byte));
    let events =
        events.into_iter().map(|event| (event.what, text[event.start.byte..event.end.byte].to_owned())).collect();
    (text, events)
}

#[test]
fn an_observer_learns_how_every_function_is_written() {
    let (text, events) = seen(
        |b| {
            let named = |name: &str| b.field(b.local("t"), name);
            let method = b.function_as(&["self"], &[], |f| f.method = true);
            let anonymous = b.function_as(&[], &[], |f| f.native = true);
            vec![
                helper(b, 2, &[]),
                b.assign(&[named("a")], &[b.function(&[], &[])]),
                b.assign(&[named("b")], &[method]),
                b.assign(&[named("OnClientInvoke")], &[b.function(&[], &[])]),
                // Tried on one line first, which must leave nothing behind.
                b.run(b.call(b.global("run"), &[b.string("é".repeat(100)), anonymous])),
            ]
        },
        false,
    );
    let functions: Vec<_> = events
        .iter()
        .filter_map(|(what, shown)| match what {
            What::Function { kind, name, .. } => Some((*kind, &text[name.clone()], shown.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        functions,
        [
            (Kind::Local, "helper", "function helper() end"),
            (Kind::Named, "t.a", "function t.a() end"),
            (Kind::Method, "t:b", "function t:b() end"),
            (Kind::Assigned, "t.OnClientInvoke", "function() end"),
            (Kind::Anonymous, "", "@native function() end"),
        ]
    );
}

#[test]
fn an_observer_learns_the_part_of_every_name() {
    let (_, events) = seen(
        |b| {
            let i = b.variable("i");
            let body =
                b.body(&[b.assign(&[b.local("x"), b.field(b.local("x"), "y")], &[b.local("i"), b.local("x#2")])]);
            let count = (Stmt::Count { local: i, from: b.number(1.0), to: b.local("x"), step: NONE, body }, 0);
            vec![b.declare(&["x"], &[]), b.declare(&["f"], &[b.function(&["x#2"], &[count])])]
        },
        false,
    );
    let names: Vec<_> = events
        .iter()
        .filter_map(|(what, shown)| match what {
            What::Variable { local, role } => Some((shown.as_str(), local.0, *role)),
            _ => None,
        })
        .collect();
    let x = names[0].1;
    let other = names[2].1;
    let i = names[3].1;
    assert!(x != other);
    assert_eq!(
        names,
        [
            ("x", x, Role::Declaration),
            ("f", names[1].1, Role::FunctionDeclaration),
            ("x", other, Role::Parameter),
            ("i", i, Role::Iteration),
            ("x", x, Role::Read),
            ("x", x, Role::Target),
            ("x", x, Role::Read),
            ("i", i, Role::Read),
            ("x", other, Role::Read),
        ]
    );
}

#[test]
fn short_comments_say_no_less_to_an_observer() {
    let build = |b: &Build| vec![helper(b, 2, &[]), b.run(b.restored("helper", &[b.string("é")]))];
    let (text, events) = seen(build, true);
    assert_eq!(text, "local function helper() end -- inferred helper\n\nhelper(\"é\") -- inferred call");
    let comments: Vec<_> = events
        .iter()
        .filter_map(|(what, shown)| match what {
            What::Comment(calls) => Some((comment(*calls), shown.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        comments,
        [
            ("2 equivalent calls inferred from this helper".to_owned(), "-- inferred helper"),
            ("inferred equivalent call".to_owned(), "-- inferred call"),
        ]
    );
    let calls: Vec<_> =
        events.iter().filter(|(what, _)| matches!(what, What::Call(_))).map(|(_, shown)| shown.as_str()).collect();
    assert_eq!(calls, ["helper(\"é\")"]);
}
