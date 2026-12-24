//! Where lines break when the source says nothing.

use super::*;

fn returned(build: impl FnOnce(&Build) -> Id) -> String {
    value(build)
}

fn numbers(b: &Build, count: usize) -> Vec<Id> {
    (1..=count).map(|n| b.number(n as f64)).collect()
}

/// A call of `name` with a string of forty letters.
fn long(b: &Build, name: &str) -> Id {
    b.call(b.global(name), &[b.string("v".repeat(40))])
}

/// `statement` so many loops deep.
fn nested(b: &Build, statement: Line, depth: usize) -> Vec<Line> {
    (0..depth).fold(vec![statement], |body, _| vec![b.repeat_while(b.global("running"), &body)])
}

#[test]
fn short_tables_of_single_words_stay_on_one_line() {
    let named = |b: &Build, count: usize| {
        let names = ["a", "b", "c", "d", "e", "f", "g", "h"];
        b.record(&names[..count].iter().map(|&name| (name, b.number(1.0))).collect::<Vec<_>>())
    };
    assert_eq!(returned(|b| named(b, 7)), "{ a = 1, b = 1, c = 1, d = 1, e = 1, f = 1, g = 1 }");
    assert!(returned(|b| named(b, 8)).starts_with("{\n\ta = 1,\n"));
    let words = |b: &Build, count: usize| b.array(&vec![b.global("w"); count]);
    assert_eq!(returned(|b| words(b, 8)), "{ w, w, w, w, w, w, w, w }");
    assert!(returned(|b| words(b, 9)).starts_with("{\n\tw,\n"));
    // Twice as many numbers.
    assert_eq!(returned(|b| b.array(&numbers(b, 9))), "{ 1, 2, 3, 4, 5, 6, 7, 8, 9 }");
    let size = |b: &Build| b.call(b.path("UDim2.fromScale"), &[b.number(1.0), b.number(0.0)]);
    assert_eq!(
        returned(|b| b.record(&[("Size", size(b)), ("Empty", b.array(&[]))])),
        "{ Size = UDim2.fromScale(1, 0), Empty = {} }"
    );
    // A call in it holds thirty characters.
    let call = |b: &Build, width: usize| b.record(&[("a", b.call(b.global("f"), &[b.string("x".repeat(width))]))]);
    assert!(!returned(|b| call(b, 25)).contains('\n'));
    assert!(returned(|b| call(b, 26)).contains('\n'));
    // A table, a function, a choice, or both kinds of entries: a line each.
    for open in [
        |b: &Build| b.record(&[("inner", b.record(&[("x", b.number(1.0))]))]),
        |b: &Build| b.record(&[("run", b.function(&[], &[]))]),
        |b: &Build| b.record(&[("x", b.binary(b.global("a"), Binary::Add, b.global("b")))]),
        |b: &Build| {
            b.items(&[
                Item { key: Key::Next, value: b.number(1.0), line: 0 },
                Item { key: Key::Name(b.text("x")), value: b.number(2.0), line: 0 },
            ])
        },
    ] {
        assert!(returned(open).starts_with("{\n\t"));
    }
    // Up to column 100.
    let message = |width: usize| returned(|b| b.record(&[("Message", b.string("m".repeat(width)))]));
    assert!(!message(100 - "return { Message = \"\" }".len()).contains('\n'));
    assert!(message(101 - "return { Message = \"\" }".len()).contains('\n'));
}

/// What was tried in the sixty columns of a call may stand past column 120,
/// where a function has no room for its parameters.
#[test]
fn a_try_that_leaves_the_line_is_not_what_stays() {
    let deep = |body: fn(&Build) -> Vec<Line>| {
        program(|b| {
            let function = b.function(&["a", "b"], &body(b));
            nested(b, b.run(b.call(b.global("call"), &[b.string("x".repeat(30)), function])), 25)
        })
    };
    assert!(deep(|_| vec![]).contains("\", function(\n"));
    assert!(deep(|b| vec![b.step("f")]).contains("\", function(\n"));
}

#[test]
fn a_character_is_one_column() {
    let call = |count: usize| returned(|b| b.call(b.global("f"), &[b.string("é".repeat(count)), b.number(1.0)]));
    assert!(!call(120 - "return f(\"\", 1)".len()).contains('\n'));
    assert!(call(121 - "return f(\"\", 1)".len()).contains('\n'));
    // Escaped it is as many as are written.
    let call = |count: usize| {
        returned(|b| b.call(b.global("f"), &[b.string(format!("{}\u{85}", "x".repeat(count))), b.number(1.0)]))
    };
    assert!(!call(120 - "return f(\"\\194\\133\", 1)".len()).contains('\n'));
    assert!(call(121 - "return f(\"\\194\\133\", 1)".len()).contains('\n'));
    // The room of a value counts from what stands before it, here thirty
    // characters of two bytes, or the last line of a long string.
    let call = |b: &Build| b.call(b.global("g"), &[b.global("x"), b.string("y".repeat(70))]);
    let target = |b: &Build| b.index(b.global("t"), b.string("é".repeat(30)));
    assert_eq!(program(|b| vec![b.assign(&[target(b)], &[call(b)])]).lines().count(), 1);
    let long = format!("{}\nsecond line\nend", "first line ".repeat(9));
    assert_eq!(returned(|b| b.call(b.global("f"), &[b.string(&long), call(b)])).lines().count(), 4);
}

/// A tab counts four. In a try the three it adds count once more for the
/// level the entries of a table are on, though it opens no line.
#[test]
fn indentation_takes_from_the_room() {
    let deep = |depth: usize| {
        program(|b| {
            let table = b.record(&[("Message", b.string("m".repeat(40)))]);
            nested(b, b.give(&[table]), depth)
        })
    };
    assert!(deep(9).contains("return { Message = "));
    assert!(deep(12).contains("return {\n"));
    let call = |table: bool, width: usize| {
        returned(|b| {
            let call = b.call(b.global("f"), &[b.string("x".repeat(width)), b.number(1.0)]);
            if table { b.array(&[call]) } else { call }
        })
    };
    // `return f("...", 1)` and `return { f("...", 1) }`.
    assert!(!call(false, 120 - "return f(\"\", 1)".len()).contains('\n'));
    assert!(call(false, 121 - "return f(\"\", 1)".len()).contains('\n'));
    assert!(!call(true, 117 - "return { f(\"\", 1)".len()).contains('\n'));
    assert!(call(true, 118 - "return { f(\"\", 1)".len()).contains('\n'));
}

#[test]
fn one_item_keeps_its_brackets() {
    let child = |b: &Build, name: &str| {
        let entries: Vec<_> = ["A", "B", "C", "D", "E", "F", "G"].iter().map(|&name| (name, b.number(1.0))).collect();
        b.call(b.global("New"), &[b.record(&[&[("Name", b.string(name))], &entries[..]].concat())])
    };
    let one = returned(|b| b.array(&[child(b, "only")]));
    assert!(one.starts_with("{ New({\n\t\tName") && one.ends_with("\n\t}) }"), "{one}");
    let two = returned(|b| b.array(&[child(b, "first"), child(b, "second")]));
    assert!(
        two.starts_with("{\n\tNew({\n") && two.contains("\n\t}),\n\tNew({\n") && two.ends_with("\n\t}),\n}"),
        "{two}"
    );
}

#[test]
fn long_lists_of_numbers_go_in_even_rows() {
    let rows = |count: usize, number: f64| {
        let text = returned(|b| b.array(&vec![b.number(number); count]));
        text.lines().map(|line| line.matches(',').count()).collect::<Vec<_>>()
    };
    assert_eq!(rows(32, 1.0), [0, 16, 16, 0]);
    // As many in each row, or the most there is room for.
    assert_eq!(rows(20, 1.0), [0, 10, 10, 0]);
    assert_eq!(rows(31, 1.0), [0, 16, 15, 0]);
    // Sixteen of seven columns take 112 of the 117 there are.
    assert_eq!(rows(32, 12345.0), [0, 16, 16, 0]);
    assert_eq!(rows(32, 123456.0), [0, 8, 8, 8, 8, 0]);
    assert_eq!(rows(40, 123456789.0), [0, 10, 10, 10, 10, 0]);
    assert_eq!(rows(33, 1.2345678901234567e-300), [0, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 0]);
    // Short words too, where nothing says that they had lines.
    let words = returned(|b| b.array(&["Jan", "Feb", "Mar"].repeat(4).iter().map(|name| b.string(*name)).collect::<Vec<_>>()));
    assert_eq!(words.lines().count(), 3, "{words}");
    // They stand as those with other letters would, also inside of a call.
    let list = |letter: &str, wrap: bool| {
        let text = returned(|b| {
            let list = b.array(&vec![b.string(letter.repeat(6)); 24]);
            if wrap { b.call(b.global("f"), &[b.number(1.0), list]) } else { list }
        });
        text.replace(letter, "e")
    };
    assert_eq!([list("é", false), list("é", true)], [list("e", false), list("e", true)]);
    // Twelve are a position and three axes.
    let cframe = returned(|b| b.call(b.path("CFrame.new"), &vec![b.number(-0.123456789); 12]));
    assert_eq!(cframe.lines().map(|line| line.matches("-0.123456789").count()).collect::<Vec<_>>(), [0, 3, 3, 3, 3, 0]);
    let mixed = returned(|b| b.array(&[vec![b.number(1.0); 40], vec![b.add(Expr::True)]].concat()));
    assert_eq!(mixed.lines().count(), 43);
}

#[test]
fn arguments_break_when_the_call_is_too_long() {
    // Sixty columns wherever it starts.
    let font = program(|b| {
        let weight = b.path("Enum.FontWeight.ExtraBold");
        let font = b.call(b.path("Font.fromName"), &[b.string("Montserrat"), weight]);
        nested(b, b.declare(&["font"], &[font]), 22)
    });
    assert!(font.contains("local font = Font.fromName(\"Montserrat\", Enum.FontWeight.ExtraBold)\n"), "{font}");
    let wide =
        |b: &Build, last: Id| b.call(b.global("collect"), &[b.string("a".repeat(70)), b.string("b".repeat(70)), last]);
    let two = |b: &Build| b.call(b.global("two"), &[]);
    let (a, z) = ("a".repeat(70), "b".repeat(70));
    assert_eq!(returned(|b| wide(b, two(b))), format!("collect(\n\t\"{a}\",\n\t\"{z}\",\n\ttwo()\n)"));
    assert!(returned(|b| wide(b, b.one(two(b)))).ends_with("\n\t(two())\n)"));
    // A function at the end goes on below, and so does a table that would open
    // anyway: `f(a, {`.
    let hug = returned(|b| b.call(b.global("on"), &[b.global("event"), b.function(&[], &[b.step("f")])]));
    assert_eq!(hug, "on(event, function()\n\tf()\nend)");
    let entries = |b: &Build| b.record(&[("a", b.string("x".repeat(60))), ("b", b.string("y".repeat(60)))]);
    let table = returned(|b| b.call(b.global("new"), &[b.global("name"), entries(b)]));
    assert!(table.starts_with("new(\"name\", {\n") || table.starts_with("new(name, {\n\ta = "), "{table}");
    assert!(table.ends_with(",\n})"), "{table}");
    let far = returned(|b| b.call(b.global("new"), &[b.string("n".repeat(120)), entries(b)]));
    assert!(far.starts_with("new(\n") && far.contains(",\n\t{\n\t\ta = "), "{far}");
    // What fits the line of the call has to be right in itself: this table
    // ends past column 100, and this list does not end on its line.
    let wide = returned(|b| b.call(b.global("new"), &[b.global("name"), b.record(&[("a", b.string("x".repeat(80)))])]));
    assert_eq!(wide, format!("new(name, {{\n\ta = \"{}\",\n}})", "x".repeat(80)));
    let broken = returned(|b| {
        let list = b.array(&[b.global("x"), b.function(&[], &[b.step("f")])]);
        b.call(b.global("new"), &[b.global("name"), list])
    });
    assert_eq!(broken, "new(name, {\n\tx,\n\tfunction()\n\t\tf()\n\tend,\n})");
    // Room after an argument that ends below is taken as it comes.
    let after = returned(|b| {
        b.call(b.global("on"), &[b.function(&[], &[b.step("f")]), b.string("x".repeat(110)), b.number(1.0)])
    });
    assert_eq!(after, format!("on(function()\n\tf()\nend, \"{}\", 1)", "x".repeat(110)));
}

#[test]
fn values_too_many_for_the_line_are_returned_one_to_a_line() {
    let text = program(|b| vec![b.give(&[long(b, "f"), long(b, "g"), b.one(long(b, "h"))])]);
    let v = "v".repeat(40);
    assert_eq!(text, format!("return\n\tf(\"{v}\"),\n\tg(\"{v}\"),\n\t(h(\"{v}\"))"));
    assert_eq!(program(|b| vec![b.give(&[b.number(1.0), b.number(2.0)])]), "return 1, 2");
}

#[test]
fn parameters_too_many_for_the_line_go_one_to_a_line() {
    let head = |count: usize| {
        let names: Vec<_> = (0..count).map(|n| format!("parameterNumber{n}")).collect();
        let names: Vec<_> = names.iter().map(String::as_str).chain(["..."]).collect();
        program(|b| vec![b.declare(&["check"], &[b.function(&names, &[])])])
    };
    assert_eq!(head(2), "local function check(parameterNumber0, parameterNumber1, ...) end");
    let text = head(6);
    assert!(text.starts_with("local function check(\n\tparameterNumber0,\n\tparameterNumber1,\n"), "{text}");
    assert!(text.ends_with("\n\tparameterNumber5,\n\t...\n) end"), "{text}");
    // One that is too long has nowhere to go.
    let name = "p".repeat(130);
    assert_eq!(value(|b| b.function(&[&name], &[])), format!("function({name}) end"));
}

fn state(b: &Build, name: &str) -> Id {
    b.binary(b.global("state"), Binary::Equal, b.path(&format!("Enum.HumanoidStateType.{name}")))
}

#[test]
fn long_conditions_have_a_line_for_every_operand() {
    let any = |b: &Build| b.or(&[state(b, "FallingDown"), state(b, "Freefall"), state(b, "Jumping")]);
    assert_eq!(
        program(|b| vec![b.branch(&[(any(b), &[b.step("jump")])], &[])]),
        "if\n\tstate == Enum.HumanoidStateType.FallingDown\n\tor state == Enum.HumanoidStateType.Freefall\n\
         \tor state == Enum.HumanoidStateType.Jumping\nthen\n\tjump()\nend"
    );
    // A group opens over lines of its own.
    let inside = "\t\tstate == Enum.HumanoidStateType.FallingDown\n\t\tor state == Enum.HumanoidStateType.Freefall\n\
         \t\tor state == Enum.HumanoidStateType.Jumping";
    assert_eq!(
        program(|b| vec![b.repeat_while(b.and(&[b.global("ready"), any(b)]), &[b.step("step")])]),
        format!("while\n\tready\n\tand (\n{inside}\n\t)\ndo\n\tstep()\nend")
    );
    assert_eq!(
        program(|b| vec![b.branch(&[(b.not(any(b)), &[])], &[])]),
        format!("if\n\tnot (\n{inside}\n\t)\nthen\nend")
    );
    // `until` closes nothing.
    let until = program(|b| vec![(Stmt::Repeat { body: b.body(&[]), until: any(b) }, 0)]);
    assert!(until.starts_with("repeat\nuntil\n\tstate == ") && until.ends_with("HumanoidStateType.Jumping"), "{until}");
    // The keyword and the closer count.
    let ends =
        |width: usize| program(|b| vec![b.branch(&[(b.or(&[b.global("a"), b.string("x".repeat(width))]), &[])], &[])]);
    assert!(ends(120 - "if a or \"\" then".len()).starts_with("if a or "));
    assert!(ends(121 - "if a or \"\" then".len()).starts_with("if\n\ta\n\tor "));
    // A comparison has no place to break.
    let one =
        program(|b| vec![b.branch(&[(b.binary(b.global("a"), Binary::Equal, b.string("x".repeat(130))), &[])], &[])]);
    assert!(one.starts_with("if a == \"xxx"), "{one}");
}

#[test]
fn a_group_is_measured_with_a_space_inside_its_parentheses() {
    let group = |width: usize| {
        let text = program(|b| {
            let group = b.or(&[b.global("a"), b.string("x".repeat(width))]);
            vec![b.branch(&[(b.and(&[b.string("y".repeat(100)), group]), &[])], &[])]
        });
        !text.contains("and (\n")
    };
    // `\tand ( a or "..." )`, its tab four wide.
    let rest = 4 + "and ( a or \"\" )".len();
    assert!(group(120 - rest));
    assert!(!group(121 - rest));
}

#[test]
fn many_short_arguments_fill_their_lines() {
    let call = |last: fn(&Build) -> Id| {
        returned(|b| b.call(b.global("f"), &[vec![b.path("part.Position"); 8], vec![last(b)]].concat()))
    };
    let row = ["part.Position"; 7].join(", ");
    assert_eq!(call(|b| b.global("x")), format!("f(\n\t{row},\n\tpart.Position, x\n)"));
    // One that is not short gives each a line.
    assert_eq!(call(|b| b.binary(b.global("x"), Binary::Add, b.number(1.0))).lines().count(), 11);
}

#[test]
fn a_value_too_long_for_its_line_hangs_from_its_operators() {
    let v = "v".repeat(40);
    let sum =
        |b: &Build| b.binary(b.binary(long(b, "first"), Binary::Add, long(b, "second")), Binary::Sub, long(b, "third"));
    assert_eq!(
        program(|b| vec![b.declare(&["total"], &[sum(b)])]),
        format!("local total = first(\"{v}\")\n\t+ second(\"{v}\")\n\t- third(\"{v}\")")
    );
    // What binds more is one operand.
    let product = |b: &Build| b.binary(b.global("scale"), Binary::Mul, long(b, "second"));
    assert_eq!(
        returned(|b| b.binary(b.binary(long(b, "first"), Binary::Add, product(b)), Binary::Add, long(b, "third"))),
        format!("first(\"{v}\")\n\t+ scale * second(\"{v}\")\n\t+ third(\"{v}\")")
    );
    let text = |b: &Build| {
        let end = b.binary(long(b, "second"), Binary::Concat, long(b, "third"));
        b.binary(long(b, "first"), Binary::Concat, b.binary(b.string(": "), Binary::Concat, end))
    };
    // The pieces of a text fill their lines.
    assert_eq!(returned(text), format!("first(\"{v}\") .. \": \"\n\t.. second(\"{v}\") .. third(\"{v}\")"));
    // And so do the words of a sum, but not what is a test each.
    let word = |b: &Build| b.path("part.Position.Magnitude");
    let words = |b: &Build| (1..6).fold(word(b), |sum, _| b.binary(sum, Binary::Add, word(b)));
    let row = ["part.Position.Magnitude"; 4].join(" + ");
    let rest = ["part.Position.Magnitude"; 2].join(" + ");
    assert_eq!(returned(words), format!("{row}\n\t+ {rest}"));
    assert_eq!(returned(|b| b.and(&[word(b); 6])).lines().count(), 6);
    // But the source had two strings on two lines.
    let lines = |b: &Build| {
        let end = b.binary(b.string(&v), Binary::Concat, b.global("x"));
        b.binary(b.string(&v), Binary::Concat, b.binary(b.string(&v), Binary::Concat, end))
    };
    assert_eq!(returned(lines), format!("\"{v}\"\n\t.. \"{v}\"\n\t.. \"{v}\" .. x"));
    // What binds less goes on at the same level.
    let either = |b: &Build| b.or(&[b.and(&[b.global("enabled"), long(b, "first"), long(b, "second")]), b.string("0")]);
    assert_eq!(returned(either), format!("enabled\n\tand first(\"{v}\")\n\tand second(\"{v}\")\n\tor \"0\""));
    let compound = |b: &Build| (Stmt::Compound { op: Binary::Add, target: b.global("n"), value: sum(b) }, 0);
    assert_eq!(program(|b| vec![compound(b)]), format!("n += first(\"{v}\")\n\t+ second(\"{v}\")\n\t- third(\"{v}\")"));
    // An argument or an entry has to have a line of its own for that.
    assert_eq!(
        returned(|b| b.call(b.global("apply"), &[sum(b)])),
        format!("apply(\n\tfirst(\"{v}\")\n\t\t+ second(\"{v}\")\n\t\t- third(\"{v}\")\n)")
    );
    assert_eq!(
        returned(|b| b.record(&[("Total", sum(b)), ("Count", b.number(1.0))])),
        format!("{{\n\tTotal = first(\"{v}\")\n\t\t+ second(\"{v}\")\n\t\t- third(\"{v}\"),\n\tCount = 1,\n}}")
    );
    // The last item of a list does not, as it gives all its results there.
    let list = returned(|b| b.array(&[sum(b), sum(b)]));
    assert_eq!(list.lines().count(), 6, "{list}");
    assert_eq!(returned(|b| b.binary(b.global("a"), Binary::Add, b.global("b"))), "a + b");
    // A function in it has broken it already.
    let broken = returned(|b| b.or(&[b.global("f"), b.function(&[], &[b.step(&"x".repeat(120))])]));
    assert!(broken.starts_with("f or function()\n"), "{broken}");
}

#[test]
fn a_long_choice_hangs_from_its_keywords() {
    let v = "a".repeat(80);
    let choice = |b: &Build, width: usize| {
        let wide = || b.string("a".repeat(width));
        b.select(&[b.global("condition"), wide(), b.global("condition"), wide()], b.string("b"))
    };
    assert_eq!(returned(|b| choice(b, 3)), "if condition then \"aaa\" elseif condition then \"aaa\" else \"b\"");
    // One that is returned is statements then, an entry cannot be.
    let entry = |width| returned(|b| b.record(&[("k", choice(b, width))]));
    assert_eq!(
        entry(80),
        format!("{{\n\tk = if condition then \"{v}\"\n\t\telseif condition then \"{v}\"\n\t\telse \"b\",\n}}")
    );
    // One that has a line to itself goes there whole, if it fits.
    let one = |width: usize| {
        returned(|b| {
            let choice = b.select(&[b.global("condition"), b.string("a".repeat(width))], b.string("b"));
            b.record(&[("Transparency", choice), ("Color", b.number(1.0))])
        })
    };
    let v = "a".repeat(80);
    assert_eq!(one(80), format!("{{\n\tTransparency =\n\t\tif condition then \"{v}\" else \"b\",\n\tColor = 1,\n}}"));
    assert!(one(100).contains("\n\tTransparency = if condition\n\t\tthen \""));
    // An `elseif` too long for the line breaks as the `if` does.
    let v = "a".repeat(100);
    assert!(entry(100).contains(&format!("\n\t\telseif condition\n\t\tthen \"{v}\"\n\t\telse")));
}

/// Too long for a line, a choice is a statement, whatever takes its value.
#[test]
fn a_long_choice_is_an_if_around_what_takes_it() {
    let long = "a".repeat(60);
    let choice = |b: &Build, value: Id| b.select(&[b.global("ready"), value], b.string(long.as_str()));
    let text = program(|b| {
        let count = |b: &Build| b.binary(b.local("size"), Binary::Mul, b.field(b.global(&long), "x"));
        vec![
            b.declare(&["size"], &[choice(b, b.string(long.as_str()))]),
            b.assign(&[b.local("size")], &[choice(b, count(b))]),
            b.give(&[choice(b, b.call(b.global(&long), &[]))]),
        ]
    });
    assert_eq!(
        text,
        format!(
            "local size\nif ready then\n\tsize = \"{long}\"\nelse\n\tsize = \"{long}\"\nend\n\n\
             if ready then\n\tsize *= {long}.x\nelse\n\tsize = \"{long}\"\nend\n\n\
             if ready then\n\treturn ({long}())\nend\nreturn \"{long}\""
        )
    );
}

#[test]
fn a_long_chain_of_method_calls_hangs_every_call_after_the_first() {
    let chain = |names: &[&str]| {
        returned(|b| {
            let find = |object, name: &&str| b.one(b.method(object, "WaitForChild", &[b.string(name)]));
            b.binary(names.iter().fold(b.global("gui"), find), Binary::Equal, b.add(Expr::Nil))
        })
    };
    let names = ["ScreenInterface", "LoginBoardFrame", "LoginWindowFrame", "LoginButtonFrame", "TitleLabelText"];
    assert_eq!(
        chain(&names),
        "gui:WaitForChild(\"ScreenInterface\")\n\t:WaitForChild(\"LoginBoardFrame\")\n\
         \t:WaitForChild(\"LoginWindowFrame\")\n\t:WaitForChild(\"LoginButtonFrame\")\n\t:WaitForChild(\"TitleLabelText\") == nil"
    );
    assert_eq!(chain(&names[..2]), "gui:WaitForChild(\"ScreenInterface\"):WaitForChild(\"LoginBoardFrame\") == nil");
    // One call is no chain.
    let name = "x".repeat(120);
    assert_eq!(chain(&[&name]), format!("gui:WaitForChild(\"{name}\") == nil"));
}

/// Control flow and functions stand apart, the rest together.
#[test]
fn blank_lines_surround_what_has_several_lines() {
    let text = program(|b| {
        vec![
            b.step("a"),
            b.step("b"),
            b.branch(&[(b.global("x"), &[])], &[]),
            b.step("c"),
            b.declare(&["f"], &[b.function(&[], &[])]),
            b.declare(&["x", "y"], &[]),
            // An argument is part of a line that goes on.
            b.run(b.call(b.global("on"), &[b.function(&[], &[])])),
            b.step("d"),
        ]
    });
    assert_eq!(
        text,
        "a()\nb()\n\nif x then\nend\n\nc()\n\nlocal function f() end\n\nlocal x, y\non(function() end)\nd()"
    );
}

/// The text ends at what the caller takes.
#[test]
fn a_text_that_gets_too_long_is_none() {
    let b = Build::default();
    let word = b.string("x".repeat(1000));
    b.finish(&vec![b.give(&[word]); 100]);
    b.with(|tree, names, strings| {
        let printed = |limit| print(tree, names, strings, &[], &Spelling::default(), limit, &mut Workspace::default());
        let whole = printed(usize::MAX).unwrap();
        assert_eq!(printed(whole.len()).as_ref(), Some(&whole));
        assert_eq!(printed(whole.len() - 1), None);
        assert_eq!(printed(10), None);
    });
}
