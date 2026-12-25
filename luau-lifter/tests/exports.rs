//! Modules with `export` in them. Luau keeps what they export in a table that
//! the source does not have. Compiled with luau 751 and
//! `--fflags=DebugLuauUserDefinedClasses=true`: `exports.luaubc` with `-O1 -g1`,
//! `exports_O0g2.luaubc` with `-O0 -g2`, and `exports_plain.luaubc` with `-O2 -g0`
//! and `LuauOptimizeExportTable=false`, where that table has all functions too.

use luau_lifter::try_decompile_bytecode_with_options;

fn text(bytecode: &[u8]) -> String {
    try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).expect("a source")
}

#[track_caller]
fn has(source: &str, part: &str) {
    assert!(source.contains(part), "no\n{part}\nin\n{source}");
}

#[test]
fn a_module_declares_what_it_exports() {
    let all: [&[u8]; 3] = [
        include_bytes!("fixtures/exports.luaubc"),
        include_bytes!("fixtures/exports_O0g2.luaubc"),
        include_bytes!("fixtures/exports_plain.luaubc"),
    ];
    for source in all.map(text) {
        has(&source, "export local limit = 10\n");
        // Folded wherever it was read.
        has(&source, "export local NAME = \"shop\"\n");
        has(&source, "\nexport local count, last = 0, nil\nexport local onChange = nil\n\nexport function add(");
        has(&source, " + sum(");
        has(&source, "\nexport class Item\n\tpublic name\n");
        // Luau reads this one from the table.
        has(&source, "\t\treturn Item { name = self.name }\n");
        has(&source, "\nexport function raise(");
        has(&source, "\nfunction onChange(a, b)\n");
        assert!(!source.contains("freeze") && source.ends_with(":describe())"), "{source}");
    }
}

/// `limit` above its declaration is another variable, so the table stays.
#[test]
fn a_name_that_means_two_things_keeps_the_table() {
    let source = text(include_bytes!("fixtures/exports_kept.luaubc"));
    assert_eq!(source, "print(limit)\n\nprint(10)\nlocal Module = { limit = 10 }\nreturn table.freeze(Module)");
}

/// A module that exports nothing but types gives away an empty table, and types
/// are not in the bytecode.
#[test]
fn a_module_of_types_returns_its_table() {
    let source = text(include_bytes!("fixtures/exports_types.luaubc"));
    assert_eq!(source, "print(\"types\")\nlocal Module = {}\nreturn table.freeze(Module)");
}

/// `-O1 -g0`. `extends` takes a name and one field of it, and what is exported
/// is a field already: it gets a variable, whatever else is easy about it.
#[test]
fn a_class_extends_a_field_of_what_is_exported() {
    let source = text(include_bytes!("fixtures/exports_base.luaubc"));
    has(&source, "\nlocal lib2 = lib\nexport class Derived extends lib2.Base\nend\n");
}

/// `-O0 -g1`. Luau stores the class first, and the template of the table has
/// only the function.
#[test]
fn a_class_is_stored_between_the_entries_of_the_template() {
    let source = text(include_bytes!("fixtures/exports_between.luaubc"));
    has(&source, "export function clamp(");
    has(&source, "\nexport class Slider\n\tpublic value\n");
}
