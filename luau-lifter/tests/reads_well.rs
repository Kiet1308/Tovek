//! Forms a reader does not have to stop at, on one small module.
//!
//! The accompanying source was compiled with `luau-compile --binary
//! --fflags=false reads_well.luau` and `-O1 -g1`, for the second `-O0 -g0`.

fn text(bytecode: &[u8]) -> String {
    luau_lifter::decompile_bytecode(bytecode, 1)
}

#[track_caller]
fn has(source: &str, part: &str) {
    assert!(source.contains(part), "no\n{part}\nin\n{source}");
}

#[test]
fn one_thing_has_one_name() {
    for source in [text(include_bytes!("fixtures/reads_well.luaubc")), text(include_bytes!("fixtures/reads_well_g0.luaubc"))] {
        // The register of a parameter is the parameter, however often it is read.
        has(&source, "\ttext = string.gsub(text, \"&\", \"&amp;\")\n\ttext = string.gsub(text, \"<\", \"&lt;\")\n\treturn text\n");
        // `local first, second = from, to`
        has(&source, "\t\tself.size = p.size\n\t\tself.name = p.name\n\t\treturn self\n");
        // A name for what is returned right away says nothing.
        has(&source, "\treturn a.value + b.value\n");
        has(&source, "\tp = bit32.bxor(p, bit32.lshift(p, 13))\n");
        // It keeps what it has in the last case.
        has(&source, "\telseif last ~= last then\n\t\tlast = 1\n\tend\n");
        // Each step of a variable is a statement, and so is an exchange.
        has(&source, "\traw = string.upper(raw)\n\traw = string.reverse(raw)\n");
        has(&source, " = v2, v\n");
        // `or false`, `or nil`
        assert!(!source.contains(" or "), "{source}");
    }
}

/// `{ ["name"] = name, size = size }` is the same table, but nobody writes it.
#[test]
fn tables_look_as_they_are_written() {
    let source = text(include_bytes!("fixtures/reads_well.luaubc"));
    has(&source, "\tv.name = name\n\tv.size = size\n");
    has(&source, "= { 0.5, 1, 2 }\n");
}

#[test]
fn a_group_too_long_for_a_line_opens() {
    has(&text(include_bytes!("fixtures/reads_well.luaubc")), "\treturn (\n\t\tself.position.unit * self.direction.unit * self.size.unit * ");
}

/// `return (f())` makes a reader wonder where the lines say that there was a
/// variable.
#[test]
fn a_call_that_may_give_more_keeps_its_name() {
    has(&text(include_bytes!("fixtures/reads_well.luaubc")), "\tlocal result = object:Find(p)\n\treturn result\n");
}

/// No line tells anything here.
#[test]
fn blank_lines_stand_where_an_author_sets_them() {
    let source = text(include_bytes!("fixtures/reads_well_g0.luaubc"));
    has(&source, "\nlocal RunService = game:GetService(\"RunService\")\n\nlocal Signal = require(script.Signal)\n\nlocal ");
    // What a loop fills stands right above it.
    has(&source, "= ({})\n\tfor i = 1, 4 do\n");
    has(&source, "\tend\n\n\tif result[1] > 3 then\n\t\tRunService");
}
