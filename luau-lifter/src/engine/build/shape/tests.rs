//! Each test is a small program and how it reads once every block of it has
//! been closed.

use crate::engine::{build::shape::again::again, names::Names, print, tree::{read::parse, *}};

/// The program with its lines, or without.
fn shaped(source: &'static str, lined: bool) -> String {
    let mut program = parse(source);
    if !lined {
        program.tree.expr_lines.fill(Lines::default());
        program.tree.stmt_lines.fill(Lines::default());
        program.tree.arms.iter_mut().for_each(|arm| arm.line = 0);
    }
    again(&mut program.tree, false);
    let mut names = Names { of: program.names };
    let counter = Text(program.strings.len() as u32);
    program.tree.texts.push("i".into());
    names.of.resize(program.tree.locals.len(), counter);
    print::print(&program.tree, &names, &program.strings, &Default::default(), usize::MAX).expect("a text")
}

/// The words of a text, whatever the lines are.
fn words(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[track_caller]
fn check(source: &'static str, expected: &str) {
    let text = shaped(source, true);
    assert_eq!(words(&text), words(expected), "{text}");
}

#[track_caller]
fn check_unlined(source: &'static str, expected: &str) {
    let text = shaped(source, false);
    assert_eq!(words(&text), words(expected), "{text}");
}

#[track_caller]
fn stays(source: &'static str) {
    check(source, source);
    check_unlined(source, source);
}

#[test]
fn nested_tests_are_one() {
    check("if a then if b then f() end end", "if a and b then f() end");
    check("if a then if b then f() else g() end end", "if a then if b then f() else g() end end");
    check("if x.y == 1 then if a or b then f() end end", "if x.y == 1 and (a or b) then f() end");
}

#[test]
fn a_row_of_one_line_tests() {
    check(
        "local A, B, C, D
        function f(t)
            if t == A then return 1 end
            if t == B then return 2 end
            if t == C then return 3 end
            if t == D then return 4 end
            return 5
        end",
        "",
    );
}
