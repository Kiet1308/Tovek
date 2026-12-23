//! What makes the text mean what the tree does.

use super::*;

#[test]
fn operators_get_the_parentheses_they_need() {
    let shown = |build: fn(&Build, Id, Id, Id) -> Id| value(|b| build(b, b.global("a"), b.global("b"), b.global("c")));
    use Binary::*;
    assert_eq!(shown(|b, x, y, _| b.unary(Unary::Minus, b.binary(x, Pow, y))), "-a ^ b");
    assert_eq!(shown(|b, x, y, _| b.binary(b.unary(Unary::Minus, x), Pow, y)), "(-a) ^ b");
    assert_eq!(shown(|b, x, y, _| b.binary(x, Pow, b.unary(Unary::Minus, y))), "a ^ (-b)");
    assert_eq!(shown(|b, x, y, z| b.binary(x, Sub, b.binary(y, Sub, z))), "a - (b - c)");
    assert_eq!(shown(|b, x, y, z| b.binary(b.binary(x, Sub, y), Sub, z)), "a - b - c");
    assert_eq!(shown(|b, x, y, z| b.binary(b.binary(x, Add, y), Mul, z)), "(a + b) * c");
    assert_eq!(shown(|b, x, y, z| b.binary(x, Add, b.binary(y, IDiv, z))), "a + b // c");
    assert_eq!(shown(|b, x, y, z| b.binary(b.binary(x, Concat, y), Concat, z)), "(a .. b) .. c");
    assert_eq!(shown(|b, x, y, z| b.binary(x, Concat, b.binary(y, Concat, z))), "a .. b .. c");
    assert_eq!(shown(|b, x, y, z| b.binary(b.binary(x, Pow, y), Pow, z)), "(a ^ b) ^ c");
    assert_eq!(shown(|b, x, y, z| b.or(&[b.and(&[x, y]), z])), "a and b or c");
    assert_eq!(shown(|b, x, y, z| b.and(&[b.or(&[x, y]), z])), "(a or b) and c");
    assert_eq!(shown(|b, x, y, z| b.and(&[x, b.and(&[y, z])])), "a and (b and c)");
    assert_eq!(shown(|b, x, y, _| b.not(b.or(&[x, y]))), "not (a or b)");
    assert_eq!(shown(|b, x, y, _| b.unary(Unary::Length, b.binary(x, Concat, y))), "#(a .. b)");
    assert_eq!(shown(|b, x, _, _| b.unary(Unary::Minus, b.unary(Unary::Minus, x))), "-(-a)");
    assert_eq!(shown(|b, x, _, _| b.not(b.not(b.unary(Unary::Length, x)))), "not not #a");
    // Not needed, but `a == b == c` leaves the reader to work it out.
    assert_eq!(shown(|b, x, y, z| b.binary(b.binary(x, Equal, y), NotEqual, z)), "(a == b) ~= c");
    assert_eq!(shown(|b, x, y, z| b.binary(x, Less, b.binary(y, LessEqual, z))), "a < (b <= c)");
    assert_eq!(shown(|b, x, y, _| b.binary(b.not(x), Equal, y)), "(not a) == b");
    assert_eq!(shown(|b, x, y, z| b.binary(b.select(&[x, y], z), Concat, z)), "(if a then b else c) .. c");
}

#[test]
fn numbers_with_a_sign_group_like_a_negation() {
    assert_eq!(value(|b| b.binary(b.number(2.0), Binary::Pow, b.number(f64::NEG_INFINITY))), "2 ^ (-1e999)");
    assert_eq!(value(|b| b.binary(b.number(-1.0), Binary::Pow, b.number(0.5))), "(-1) ^ 0.5");
    assert_eq!(value(|b| b.unary(Unary::Minus, b.number(-1.0))), "-(-1)");
    assert_eq!(value(|b| b.unary(Unary::Minus, b.add(Expr::Integer(-42)))), "-(-42i)");
    assert_eq!(value(|b| b.binary(b.global("x"), Binary::Sub, b.number(-1.0))), "x - -1");
    assert_eq!(value(|b| b.binary(b.number(-f64::NAN), Binary::Pow, b.number(2.0))), "(0 / 0) ^ 2");
    assert_eq!(value(|b| b.binary(b.number(f64::NAN), Binary::Pow, b.number(2.0))), "(-(0 / 0)) ^ 2");
}

#[test]
fn only_names_paths_and_calls_are_called_or_indexed_bare() {
    let f = |b: &Build| b.call(b.global("f"), &[]);
    assert_eq!(value(|b| b.field(b.one(f(b)), "k")), "f().k");
    assert_eq!(value(|b| b.field(f(b), "k")), "(f()).k");
    assert_eq!(value(|b| b.one(b.method(b.string("x"), "rep", &[b.number(3.0)]))), "((\"x\"):rep(3))");
    assert_eq!(value(|b| b.field(b.array(&[b.global("v")]), "b")), "({ v }).b");
    assert_eq!(value(|b| b.call(b.function(&[], &[]), &[])), "(function() end)()");
    assert_eq!(
        value(|b| b.field(b.select(&[b.global("a"), b.global("b")], b.global("c")), "x")),
        "(if a then b else c).x"
    );
    assert_eq!(value(|b| b.index(b.one(b.add(Expr::VarArg)), b.number(1.0))), "(...)[1]");
    assert_eq!(value(|b| b.field(b.one(b.array(&[])), "x")), "({}).x");
    let grouped = CallMarks { grouped: true, ..Default::default() };
    assert_eq!(value(|b| b.marked(b.path("math.abs"), &[b.global("x")], grouped)), "(math.abs)(x)");
    // This call prints as a string, which has no methods without parentheses.
    let format = |b: &Build| b.one(b.method(b.string("a%*"), "format", &[b.global("x")]));
    assert_eq!(value(|b| b.method(format(b), "upper", &[])), "(`a{x}`):upper()");
}

#[test]
fn a_call_is_cut_to_one_result_where_it_could_give_more() {
    let two = |b: &Build| b.one(b.call(b.global("two"), &[]));
    assert_eq!(value(two), "(two())");
    assert_eq!(value(|b| b.call(b.global("f"), &[two(b), two(b)])), "f(two(), (two()))");
    assert_eq!(value(|b| b.array(&[two(b), two(b)])), "{ two(), (two()) }");
    assert_eq!(value(|b| b.record(&[("a", two(b))])), "{ a = two() }");
    assert_eq!(value(|b| b.binary(two(b), Binary::Add, two(b))), "two() + two()");
    assert_eq!(value(|b| b.one(b.add(Expr::VarArg))), "(...)");
    assert_eq!(program(|b| vec![b.declare(&["x"], &[two(b)])]), "local x = two()");
    // Bare it would fill all that is left to fill.
    let open = |b: &Build| b.call(b.global("two"), &[]);
    assert_eq!(program(|b| vec![b.declare(&["x", "y"], &[two(b)])]), "local x, y = (two())");
    assert_eq!(program(|b| vec![b.declare(&["x", "y"], &[open(b)])]), "local x, y = two()");
    assert_eq!(program(|b| vec![b.assign(&[b.global("x"), b.global("y")], &[two(b)])]), "x, y = (two())");
    // Parentheses around one value keep the compiler from sizing the table.
    assert_eq!(program(|b| vec![b.declare(&["x"], &[b.one(b.array(&[]))])]), "local x = ({})");
    let made = |b: &Build| b.one(b.one(b.call(b.global("setmetatable"), &[b.array(&[]), b.global("meta")])));
    assert_eq!(program(|b| vec![b.declare(&["x"], &[made(b)])]), "local x = (setmetatable({}, meta))");
}

#[test]
fn a_format_of_plain_places_is_a_backtick_string() {
    let format = |b: &Build, text: &str, args: &[Id]| b.one(b.method(b.string(text), "format", args));
    let x = |b: &Build| b.global("x");
    assert_eq!(value(|b| format(b, "[%*] %* [%*kg]", &[x(b), b.number(1.0), x(b)])), "`[{x}] {1} [{x}kg]`");
    assert_eq!(value(|b| format(b, "100%% %*", &[x(b)])), "`100% {x}`");
    assert_eq!(value(|b| format(b, "a`b{c} \"d\" 'e' \\ \n%*", &[x(b)])), "`a\\`b\\{c} \"d\" 'e' \\\\ \\n{x}`");
    // `{{` is no token.
    let table = |b: &Build| b.array(&[]);
    assert_eq!(
        value(|b| format(b, "π %* %*", &[b.binary(table(b), Binary::Equal, x(b)), table(b)])),
        "`π {({} == x)} {({})}`"
    );
    assert_eq!(value(|b| format(b, "%*", &[b.binary(b.field(table(b), "a"), Binary::Equal, x(b))])), "`{({}).a == x}`");
    // Any other place, a place too many or too few, and text no backtick holds.
    for text in ["count: %d", "%* and %*", "%*%", "%", "%*\u{7}", "%*\u{85}"] {
        assert!(value(|b| format(b, text, &[x(b)])).starts_with("((\""), "{text:?}");
    }
    assert_eq!(value(|b| b.one(b.method(b.string(b"%*\xff"), "format", &[x(b)]))), "((\"%*\\255\"):format(x))");
    // An open call may give no value, which `format` refuses.
    let one = |b: &Build, single| {
        let call = b.marked(b.global("f"), &[], CallMarks { single, ..Default::default() });
        format(b, "%*", &[call])
    };
    assert_eq!(value(|b| one(b, false)), "((\"%*\"):format(f()))");
    assert_eq!(value(|b| one(b, true)), "`{f()}`");
}

/// A hooked `string.format` may give several values where all are wanted.
#[test]
fn a_format_keeps_its_method_where_it_spreads() {
    let text = program(|b| {
        let format = || b.method(b.string("c%*"), "format", &[b.global("x")]);
        let show = |args: &[Id]| b.call(b.global("print"), args);
        vec![
            b.run(show(&[format()])),
            b.run(show(&[format(), b.number(1.0)])),
            b.run(show(&[show(&[b.one(format())])])),
            b.run(show(&[b.array(&[format()])])),
            b.assign(&[b.global("a"), b.global("b")], &[format()]),
            b.run(format()),
            b.give(&[format()]),
        ]
    });
    assert_eq!(
        text,
        "print((\"c%*\"):format(x))\nprint(`c{x}`, 1)\nprint(print(`c{x}`))\nprint({ (\"c%*\"):format(x) })\n\
         a, b = (\"c%*\"):format(x);\n(\"c%*\"):format(x)\nreturn (\"c%*\"):format(x)"
    );
}

#[test]
fn names_no_identifier_spells_keep_their_brackets() {
    let t = |b: &Build| b.local("t");
    for (name, shown) in [
        ("name", ".name"),
        ("_1", "._1"),
        ("goto", ".goto"),
        ("continue", ".continue"),
        ("", "[\"\"]"),
        ("1a", "[\"1a\"]"),
        ("end", "[\"end\"]"),
        ("function", "[\"function\"]"),
        ("a b", "[\"a b\"]"),
        ("é", "[\"é\"]"),
    ] {
        assert_eq!(value(|b| b.field(t(b), name)), format!("t{shown}"));
    }
    assert_eq!(value(|b| b.record(&[("a", t(b)), ("nil", t(b))])), "{ a = t, [\"nil\"] = t }");
    // A string for a key is brackets that have to stay.
    assert_eq!(value(|b| b.index(t(b), b.string("name"))), "t[\"name\"]");
    assert_eq!(value(|b| b.items(&[Item { key: Key::Value(b.string("a")), value: t(b), line: 0 }])), "{ [\"a\"] = t }");
    assert_eq!(value(|b| b.global("a b")), "getfenv(1)[\"a b\"]");
    // The long string would open another bracket.
    let long = "first line\nsecond line\nend";
    assert_eq!(value(|b| b.field(t(b), long)), format!("t[ [[\n{long}]] ]"));
    let sum = |b: &Build| b.binary(b.string(long), Binary::Concat, t(b));
    assert_eq!(value(|b| b.index(t(b), sum(b))), format!("t[ [[\n{long}]] .. t ]"));
}

#[test]
fn an_else_that_is_a_choice_goes_on_as_elseif() {
    let g = |b: &Build, name: &str| b.global(name);
    let chain = |b: &Build| b.select(&[g(b, "a"), g(b, "x"), g(b, "b"), g(b, "y")], g(b, "z"));
    assert_eq!(value(chain), "if a then x elseif b then y else z");
    assert_eq!(
        value(|b| b.select(&[g(b, "c"), chain(b)], g(b, "z"))),
        "if c then (if a then x elseif b then y else z) else z"
    );
}

#[test]
fn statements() {
    let text = program(|b| {
        let (x, t) = (|| b.local("x"), || b.local("t"));
        let count = |step| {
            let body = b.body(&[]);
            (Stmt::Count { local: b.variable("i"), from: b.number(1.0), to: b.number(3.0), step, body }, 0)
        };
        let until = b.global("done");
        let repeated = Stmt::Repeat { body: b.body(&[b.step("f"), (Stmt::Continue, 0)]), until };
        vec![
            b.repeat_while(b.add(Expr::True), &[b.repeat_while(x(), &[])]),
            (repeated, 0),
            count(NONE),
            count(b.number(2.0)),
            b.branch(&[(x(), &[b.step("f")]), (t(), &[])], &[(Stmt::Break, 0)]),
            (Stmt::Do(b.body(&[b.give(&[])])), 0),
            (Stmt::Compound { op: Binary::Concat, target: b.field(t(), "x"), value: b.string("!") }, 0),
            (
                Stmt::Compound {
                    op: Binary::Sub,
                    target: x(),
                    value: b.binary(b.global("a"), Binary::Sub, b.global("b")),
                },
                0,
            ),
            b.assign(&[x(), b.field(t(), "y")], &[b.field(t(), "y"), x()]),
        ]
    });
    assert_eq!(
        text,
        "while true do\n\twhile x do\n\tend\nend\n\nrepeat\n\tf()\n\tcontinue\nuntil done\n\nfor i = 1, 3 do\nend\n\n\
         for i = 1, 3, 2 do\nend\n\nif x then\n\tf()\nelseif t then\nelse\n\tbreak\nend\n\ndo\n\treturn\nend\n\n\
         t.x ..= \"!\"\nx -= a - b\nx, t.y = t.y, x"
    );
}

/// The VM fills up what a `for` is not given with nil.
#[test]
fn a_for_leaves_trailing_nils_out() {
    let each = |build: fn(&Build) -> Vec<Id>| {
        program(|b| {
            let values = b.list(&build(b));
            vec![(Stmt::Each { names: b.bindings(&["k", "v"]), values, body: b.body(&[]) }, 0)]
        })
    };
    fn make(b: &Build) -> Id {
        b.call(b.global("make"), &[])
    }
    assert_eq!(each(|b| vec![make(b)]), "for k, v in make() do\nend");
    assert_eq!(each(|b| vec![b.one(make(b))]), "for k, v in (make()) do\nend");
    assert_eq!(each(|b| vec![b.add(Expr::VarArg)]), "for k, v in ... do\nend");
    assert_eq!(each(|b| vec![b.global("next"), b.global("t"), b.add(Expr::Nil)]), "for k, v in next, t do\nend");
    // Now the call would give all it has.
    assert_eq!(each(|b| vec![make(b), b.add(Expr::Nil)]), "for k, v in (make()) do\nend");
    // Roblox's methods that list things give one table anyway.
    for (method, shown) in [("GetChildren", "game:GetChildren()"), ("Pack", "(game:Pack())")] {
        let text = program(|b| {
            let values = b.list(&[b.method(b.global("game"), method, &[]), b.add(Expr::Nil), b.add(Expr::Nil)]);
            vec![(Stmt::Each { names: b.bindings(&["v"]), values, body: b.body(&[]) }, 0)]
        });
        assert_eq!(text, format!("for v in {shown} do\nend"));
    }
}

#[test]
fn a_declaration_of_nil_is_bare() {
    let nil = |b: &Build| b.add(Expr::Nil);
    assert_eq!(program(|b| vec![b.declare(&["a", "b"], &[nil(b), nil(b)])]), "local a, b");
    assert_eq!(program(|b| vec![b.declare(&["a", "b"], &[nil(b)])]), "local a, b");
    assert_eq!(program(|b| vec![b.declare(&["a"], &[nil(b), nil(b)])]), "local a = nil, nil");
    assert_eq!(program(|b| vec![b.declare(&["a", "b"], &[nil(b), b.add(Expr::False)])]), "local a, b = nil, false");
}

/// Luau reads a line that starts with `(` as arguments to the one before.
#[test]
fn a_semicolon_stands_before_a_bracket_that_would_go_on() {
    let ends = |build: &dyn Fn(&Build) -> Line| {
        let text = program(|b| {
            let called = b.or(&[b.global("f"), b.global("g")]);
            vec![build(b), b.run(b.call(called, &[]))]
        });
        text.contains(";\n(f or g)()") || text.contains(";\n\n(f or g)()")
    };
    let gives = |build: fn(&Build) -> Id| ends(&move |b| b.assign(&[b.global("a")], &[build(b)]));
    assert!(ends(&|b| b.step("f")));
    assert!(ends(&|_| (Stmt::Continue, 0)));
    assert!(!ends(&|_| (Stmt::Break, 0)));
    assert!(!ends(&|b| b.declare(&["a", "b"], &[])));
    assert!(!ends(&|b| b.repeat_while(b.global("x"), &[b.step("f")])));
    assert!(ends(&|b| (Stmt::Repeat { body: b.body(&[]), until: b.global("x") }, 0)));
    assert!(gives(|b| b.global("x")));
    assert!(gives(|b| b.index(b.global("t"), b.number(1.0))));
    assert!(gives(|b| b.one(b.call(b.global("f"), &[]))));
    assert!(gives(|b| b.select(&[b.global("x"), b.number(1.0)], b.number(2.0))));
    assert!(gives(|b| b.number(f64::NAN)));
    assert!(gives(|b| b.binary(b.number(1.0), Binary::Mul, b.binary(b.number(1.0), Binary::Add, b.number(2.0)))));
    assert!(gives(|b| b.and(&[b.global("x"), b.or(&[b.number(1.0), b.number(2.0)])])));
    assert!(gives(|b| b.not(b.or(&[b.number(1.0), b.number(2.0)]))));
    for plain in [
        |b: &Build| b.number(1.0),
        |b: &Build| b.string("x"),
        |b: &Build| b.add(Expr::Nil),
        |b: &Build| b.array(&[]),
        |b: &Build| b.add(Expr::VarArg),
        |b: &Build| b.binary(b.global("x"), Binary::Add, b.number(1.0)),
        |b: &Build| b.or(&[b.global("x"), b.number(1.0)]),
        |b: &Build| b.not(b.number(1.0)),
    ] {
        assert!(!gives(plain));
    }
    assert!(ends(&|b| b.declare(&["t"], &[b.one(b.array(&[]))])));
    // Every way a statement can start with one.
    let starts = |build: fn(&Build) -> Line| program(|b| vec![b.step("f"), build(b)]).starts_with("f();\n");
    assert!(starts(|b| b.assign(&[b.field(b.field(b.array(&[]), "x"), "y")], &[b.number(3.0)])));
    assert!(starts(|b| b.run(b.call(b.one(b.call(b.function(&[], &[]), &[])), &[]))));
    assert!(starts(|b| b.run(b.method(b.field(b.string("x"), "y"), "z", &[]))));
    assert!(starts(|b| b.run(b.marked(b.global("f"), &[], CallMarks { grouped: true, ..Default::default() }))));
    assert!(!starts(
        |b| b.assign(&[b.global("x")], &[b.binary(b.array(&[]), Binary::Equal, b.field(b.array(&[]), "x"))])
    ));
}

#[test]
fn functions_are_defined_by_the_path_they_are_stored_at() {
    let stored = |target: fn(&Build) -> Id, change: fn(&mut Function)| {
        program(|b| vec![b.assign(&[target(b)], &[b.function_as(&["self", "x"], &[], change)])])
    };
    let keep = |_: &mut Function| {};
    assert_eq!(stored(|b| b.global("make"), keep), "function make(self, x) end");
    assert_eq!(stored(|b| b.global("a b"), keep), "getfenv(1)[\"a b\"] = function(self, x) end");
    assert_eq!(stored(|b| b.field(b.field(b.local("t"), "a"), "b"), keep), "function t.a.b(self, x) end");
    assert_eq!(stored(|b| b.field(b.field(b.local("t"), "a"), "b"), |f| f.method = true), "function t.a:b(x) end");
    assert_eq!(stored(|b| b.field(b.field(b.local("t"), "a b"), "b"), keep), "t[\"a b\"].b = function(self, x) end");
    assert_eq!(stored(|b| b.field(b.one(b.call(b.global("f"), &[])), "b"), keep), "f().b = function(self, x) end");
    assert_eq!(stored(|b| b.index(b.local("t"), b.string("b")), keep), "t[\"b\"] = function(self, x) end");
    // The engine calls back through it: it is no function of the script.
    assert_eq!(stored(|b| b.field(b.local("t"), "OnClientInvoke"), keep), "t.OnClientInvoke = function(self, x) end");
    // A variable: `function f` names the function, `f = function` does not.
    assert_eq!(stored(|b| b.local("f"), keep), "f = function(self, x) end");
    assert_eq!(stored(|b| b.local("f"), |f| f.name = 1), "function f(self, x) end");
    assert_eq!(stored(|b| b.field(b.local("t"), "f"), |f| f.unnamed = true), "t.f = function(self, x) end");
}

#[test]
fn the_heads_of_functions() {
    let declared = |parameters: &[&str], change: fn(&mut Function)| {
        program(|b| vec![b.declare(&["f"], &[b.function_as(parameters, &[], change)])])
    };
    assert_eq!(declared(&[], |_| {}), "local function f() end");
    assert_eq!(declared(&["a", "..."], |f| f.native = true), "@native local function f(a, ...) end");
    assert_eq!(declared(&["..."], |f| f.unnamed = true), "local f = function(...) end");
    assert_eq!(value(|b| b.function_as(&[], &[b.give(&[])], |f| f.native = true)), "@native function()\n\treturn\nend");
    // Luau names the function of a field after it.
    let field = |b: &Build| b.record(&[("f", b.function_as(&[], &[], |f| f.unnamed = true))]);
    assert_eq!(value(field), "{\n\tf = (function() end),\n}");
    let typed = program(|b| {
        let (number, boolean) = (b.text("number"), b.text("boolean"));
        let function = b.function_as(&["a", "b"], &[], |f| f.returns = boolean.0 + 1);
        let a = b.variable("a");
        b.0.borrow_mut().tree.locals[a.index()].annotation = number.0 + 1;
        vec![b.declare(&["f"], &[function])]
    });
    assert_eq!(typed, "local function f(a: number, b): boolean end");
}

/// The first is bare, so the function can call itself.
#[test]
fn a_function_stored_right_after_its_declaration_is_a_local_function() {
    let text =
        |name: &str| program(|b| vec![b.declare(&["f"], &[]), b.assign(&[b.local(name)], &[b.function(&[], &[])])]);
    assert_eq!(text("f"), "local function f() end");
    assert_eq!(text("f#2"), "local f\n\nf = function() end");
    // The name would show where the script asks for it.
    let unnamed = program(|b| {
        let function = b.function_as(&[], &[], |f| f.unnamed = true);
        vec![b.declare(&["f"], &[]), b.assign(&[b.local("f")], &[function])]
    });
    assert_eq!(unnamed, "local f\n\nf = function() end");
}

/// Each copy reads what the next one overwrites.
#[test]
fn copies_down_a_row_of_variables_are_one_assignment() {
    let shift = |names: &[&str]| {
        program(|b| names.windows(2).map(|pair| b.assign(&[b.local(pair[0])], &[b.local(pair[1])])).collect())
    };
    assert_eq!(shift(&["a", "b", "c", "d", "e"]), "a, b, c, d = b, c, d, e");
    assert_eq!(shift(&["a", "b", "c", "d"]), "a = b\nb = c\nc = d");
    // The first one would be read after it is written.
    assert_eq!(shift(&["a", "b", "c", "d", "a"]), "a = b\nb = c\nc = d\nd = a");
    assert_eq!(shift(&["a", "b", "c", "d", "e", "f", "a"]), "a, b, c, d, e = b, c, d, e, f\nf = a");
    // Two variables of one name.
    assert_eq!(shift(&["a", "b", "c", "d", "a#2"]), "a = b\nb = c\nc = d\nd = a");
    assert_eq!(
        shift(&["s0", "s1", "s2", "s3", "s4", "s5", "s6", "s7"]),
        "s0, s1, s2, s3, s4, s5 = s1, s2, s3, s4, s5, s6\ns6 = s7"
    );
    let long: Vec<_> = (0..5).map(|n| format!("{}{n}", "x".repeat(18))).collect();
    assert_eq!(shift(&long.iter().map(String::as_str).collect::<Vec<_>>()).lines().count(), 4);
    // The source has them on lines of their own.
    let told = program(|b| {
        ["a", "b", "c", "d", "e"]
            .windows(2)
            .map(|pair| (b.assign(&[b.local(pair[0])], &[b.local(pair[1])]).0, 7))
            .collect()
    });
    assert_eq!(told, "a = b\nb = c\nc = d\nd = e");
}

/// Neither a chain nor a path nor an `elseif` costs the stack anything.
#[test]
fn length_is_no_depth() {
    const COUNT: usize = 20_000;
    let run = || {
        let b = Build::default();
        let x = b.global("x");
        let left = (0..COUNT).fold(x, |sum, _| b.binary(sum, Binary::Add, x));
        let right = (0..COUNT).fold(x, |sum, _| b.binary(x, Binary::Concat, sum));
        let path = (0..COUNT).fold(x, |base, _| b.field(base, "y"));
        let body = [b.step("f")];
        let arms: Vec<(Id, &[Line])> = (0..COUNT).map(|_| (x, &body[..])).collect();
        let mut all = vec![b.declare(&["a"], &[left]), b.declare(&["b"], &[right]), b.declare(&["c"], &[path])];
        all.push(b.branch(&arms, &[]));
        all.push(b.declare(&["d"], &[b.and(&vec![x; COUNT])]));
        for (_, line) in &mut all {
            *line = 3;
        }
        b.0.borrow_mut().tree.expr_lines[right.index()].own = Lines::at(3);
        let text = b.print(&all);
        // Of `d` a line for every operand but one, of `a` and `b` one for as many
        // as fit, two for every arm, `c`, and the `end`.
        let blank = text.matches("\n\n").count();
        assert_eq!(text.lines().count() - blank, (COUNT + 1).div_ceil(29) + (COUNT + 1).div_ceil(23) + COUNT + 2 * COUNT + 2);
    };
    std::thread::Builder::new().stack_size(512 << 10).spawn(run).unwrap().join().unwrap();
}

/// Nor is the row walked again for every call in it, which would take minutes.
#[test]
fn many_calls_in_a_row_take_a_moment() {
    const COUNT: usize = 20_000;
    let row = |link: &dyn Fn(&Build, Id, u32) -> Id| {
        let b = Build::default();
        let calls = (1..=COUNT as u32).fold(b.global("x"), |before, at| b.one(link(&b, before, at)));
        let Expr::One(last) = b.0.borrow().tree.expr(calls) else { unreachable!("made above") };
        let body = [b.run(last)];
        b.finish(&body);
        let start = std::time::Instant::now();
        let text = b.with(|tree, names, strings| print(tree, names, strings, &[], &Spelling::default(), usize::MAX, &mut Workspace::default()));
        assert!(start.elapsed().as_secs() < 2, "{:?}", start.elapsed());
        text.expect("no limit").lines().count()
    };
    let run = move || {
        // The arguments of the last calls stand on lines of their own.
        assert!(row(&|b, f, _| b.call(b.field(f, "y"), &[b.global("a"), b.global("b")])) > COUNT);
        assert_eq!(row(&|b, x, _| b.method(x, "Go", &[b.global("a"), b.global("b")])), COUNT);
        let told = row(&|b, x, at| b.parts(b.on(at, b.method(x, "Go", &[])), &[(RECEIVER, at)]));
        assert_eq!(told, COUNT);
    };
    std::thread::Builder::new().stack_size(256 << 20).spawn(run).unwrap().join().unwrap();
}

/// Luau parses no expression deeper than a thousand levels.
#[test]
fn the_deepest_program_fits_a_small_stack() {
    let run = || {
        let b = Build::default();
        let x = b.global("x");
        let deep = (0..500).fold(x, |inner, _| b.call(x, &[x, b.array(&[inner])]));
        let sum = (0..1000).fold(x, |inner, _| b.binary(x, Binary::Mul, b.binary(inner, Binary::Add, x)));
        let body = [b.give(&[deep]), b.give(&[sum])];
        assert!(b.print(&body).ends_with(')'));
    };
    // Code that nothing optimized takes several times as much.
    let stack = if cfg!(debug_assertions) { 8 << 20 } else { 1 << 20 };
    std::thread::Builder::new().stack_size(stack).spawn(run).unwrap().join().unwrap();
}
