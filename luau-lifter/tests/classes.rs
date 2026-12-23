//! Classes of Luau, bytecode version 100, read as their author wrote them.
//!
//! `classes.luau`, `classes_apart.luau` and `classes_named.luau` were compiled with luau 751,
//! `classes_first.luau` and `classes_first_small.luau` with 736, whose classes have another form:
//! `luau-compile --binary -O1 -g1 --fflags=DebugLuauUserDefinedClasses=true`.

use luau_lifter::try_decompile_bytecode_with_options;

fn read(bytecode: &[u8]) -> Result<String, String> {
    try_decompile_bytecode_with_options(bytecode, 1, None, Default::default())
}

fn text(bytecode: &[u8]) -> String {
    read(bytecode).expect("a source")
}

#[track_caller]
fn has(source: &str, part: &str) {
    assert!(source.contains(part), "no\n{part}\nin\n{source}");
}

const CLASSES: [&[u8]; 3] = [
    include_bytes!("fixtures/classes.luaubc"),
    include_bytes!("fixtures/classes_O0g0.luaubc"),
    include_bytes!("fixtures/classes_O2g2.luaubc"),
];

#[test]
fn a_class_has_its_fields_and_methods() {
    for source in CLASSES.map(text) {
        has(&source, "local open class Entity\n\tpublic name\n\tpublic hp\n\n\tfunction __init(self, name, hp)\n\t\tself.name = name\n");
        has(&source, "\tend\n\n\tfunction __tostring(self)\n\t\treturn \"<\" .. self.name .. \">\"\n\tend\nend\n");
        has(&source, "local class Boss extends Entity\n\tpublic phase\n\tprivate _rage\n\tprivate _");
        has(&source, "\t\tEntity.__init(self, name, 100)\n");
        has(&source, "\t\treturn Entity.describe(self) .. \"!\"\n");
        // One that has no `self` is told apart from one that has.
        assert!(!source.contains("function of(self"), "{source}");
        // Without `local` it goes to a global, and with one to a variable.
        has(&source, "\nclass Pair\n\tpublic first\n\tpublic second\n");
        has(&source, "\nlocal class Node\n");
        has(&source, "\t\tlocal class Extra extends base\n\t\t\tpublic extra\n\t\tend\n");
    }
}

/// Their names are not in the bytecode, so what the class does with them says it.
#[test]
fn private_members_are_called_after_their_use() {
    for source in CLASSES.map(text) {
        has(&source, "\tfunction getRage(self)\n\t\treturn self._rage\n");
        has(&source, "\t\tself._rage += 1\n");
        has(&source, "\t\t\treturn self._rage\n\t\tend\n");
    }
    for source in [CLASSES[0], CLASSES[1]].map(text) {
        has(&source, "\t\tself._data[#self._data + 1] = p\n");
    }
    // With debug information what goes in has a name.
    has(&text(CLASSES[2]), "\t\tself._whats[#self._whats + 1] = what\n");
    // A method keeps the name a function has.
    has(&text(CLASSES[0]), "\tprivate function _note(self, p)\n");
    has(&text(CLASSES[0]), "\t\treturn self:_note(\"hit\"), function()\n");
    has(&text(CLASSES[1]), "\tprivate function _method1(self, p)\n");
}

/// What is put into a table, stored from a variable or added up says it too, and
/// so does a call of the class of what its `__init` takes.
#[test]
fn private_members_and_parameters_are_called_after_what_they_get() {
    let source = text(include_bytes!("fixtures/classes_named.luaubc"));
    has(&source, "\tfunction __init(self, signal, callback)\n\t\tself.connected = true\n\t\tself._signal = signal\n");
    has(&source, "\tprivate _connections\n\tprivate _elapsed\n\tprivate _callback\n");
    has(&source, "\t\tfor _, connection in self._connections do\n");
    has(&source, "\t\tself._toolsById[id] = Tool(id)\n");
    has(&source, "\t\tlocal tool = self._toolsById[key]\n\t\tself._tool = tool\n");
}

/// Luau makes every function in a class anew, so nothing has to say that.
#[test]
fn a_function_in_a_class_needs_no_variable() {
    let source = text(include_bytes!("fixtures/classes_named.luaubc"));
    has(&source, "callback or function(a, b)\n\t\t\treturn a - b\n");
}

#[test]
fn a_table_beside_a_class_makes_an_object() {
    for source in CLASSES.map(text) {
        has(&source, " Node { value = value, next = self }\n");
        has(&source, "local node = Node { value = 1 }\n");
        // As the source had it.
        has(&source, "class.isa(boss, Entity), Node({ value = 3 }).value)\n");
    }
}

/// `tostring` tells the name of a class, so it stays where its variable cannot
/// be called so.
#[test]
fn a_class_keeps_its_name_in_a_block() {
    let source = text(include_bytes!("fixtures/classes_apart.luaubc"));
    has(&source, "local X2\ndo\n\tlocal class X\n\t\tpublic v\n");
    has(&source, "\tend\n\tX2 = X\nend\n\nlocal class X\n");
    has(&source, "return \"second\" .. self.v .. X2 { v = 0 }:who()\n");
    has(&source, "print(X2 { v = 1 }:who(), X { v = 2 }:who(), X2 == X)\n");
}

/// `-O1 -g2`. The variable of a class begins behind it, also of one without
/// methods: what its register held before is no `Empty`.
#[test]
fn a_recorded_class_begins_with_itself() {
    let source = text(include_bytes!("fixtures/classes_ranges.luaubc"));
    assert_eq!(source.matches("local function note(value)\n").count(), 2, "{source}");
    has(&source, "\nlocal open class Empty\nend\nseen[Empty] = \"empty\"\n");
    // What it extends is loaded in between.
    has(&source, "\nlocal class Full extends seen.Empty\nend\n");
}

/// `-O1 -g2`. What is evaluated behind the function that holds the class is not
/// used in it, so a variable there may have the name of `part.Name`.
#[test]
fn a_class_in_an_argument_leaves_the_others_where_they_are() {
    let source = text(include_bytes!("fixtures/classes_in_an_argument.luaubc"));
    has(&source, "\t\tlocal part = tostring(1)\n\t\tclass Derived extends Base\n");
    has(&source, "\tend, part.Name)\n");
}

/// Luau looks for `_n` in the inner class first.
#[test]
fn a_class_in_a_method_has_private_members_of_its_own() {
    let source = text(include_bytes!("fixtures/classes_apart.luaubc"));
    has(&source, "\tfunction inner(outer)\n\t\tlocal class Inner\n\t\t\tprivate _field2\n");
    has(&source, "\t\t\tfunction sum(self)\n\t\t\t\treturn self._field2 + outer._field1\n");
}

#[test]
fn methods_of_a_class_that_is_gone_are_still_shown() {
    let source = text(include_bytes!("fixtures/classes_apart.luaubc"));
    has(&source, "local function get(p)\n\t\treturn p._field1\n");
}

/// Those are seen above their declaration, which has no `local`, and `new`
/// makes the objects.
/// Its shape reads as one of the later form as well, but its methods do not fit
/// that. And its variable is stored in, so every function with it is new anyway.
#[test]
fn a_small_class_of_the_first_form_is_none_of_the_other() {
    let source = text(include_bytes!("fixtures/classes_first_small.luaubc"));
    has(&source, "\nopen class Sum\n\tpublic left\n\n\tfunction __add(a, _)\n\t\treturn a\n\tend\nend\n");
    has(&source, "\t\t\treturn Sum.new()\n");
}

#[test]
fn the_first_form_of_classes_is_read_too() {
    let source = text(include_bytes!("fixtures/classes_first.luaubc"));
    has(&source, "local function later()\n\treturn Shape\nend\n\nopen class Shape\n\tpublic _sides\n");
    has(&source, "\nclass Square extends Shape\n\tpublic size\n");
    has(&source, "print(later() == Shape, Square.new(2):sides(), Plain.new({ x = 1 }).x)");
    assert!(!source.contains("local Shape") && !source.contains("function new"), "{source}");
}

/// Whatever is changed, there is a source or a reason, and that is short.
#[test]
fn damaged_classes_are_refused_with_a_reason() {
    let first: &[u8] = include_bytes!("fixtures/classes_first.luaubc");
    for original in [CLASSES[0], include_bytes!("fixtures/classes_apart.luaubc"), first] {
        let (mut read_on, mut refused) = (0, 0);
        for at in 0..original.len() {
            for change in [1, 0x80, 0xff, original[at]] {
                let mut bytecode = original.to_vec();
                bytecode[at] ^= change;
                match read(&bytecode) {
                    Ok(source) => {
                        assert!(!source.is_empty(), "nothing at {at}");
                        read_on += 1;
                    }
                    Err(reason) => {
                        assert!(!reason.contains("panicked") && reason.len() < 400, "{at} ^ {change}: {reason}");
                        refused += 1;
                    }
                }
            }
            assert!(read(&original[..at]).is_err(), "cut at {at}");
        }
        assert!(read_on > 100 && refused > 100, "{read_on} and {refused}");
    }
}

/// Version 14 has the numbers of these operations, but nothing that says what a
/// class has. A store into a field becomes one into a private one here.
#[test]
fn an_operation_of_a_class_needs_a_version_that_has_classes() {
    let bytes = include_bytes!("fixtures/combined_argument_before_a_change.luaubc");
    let refused = (0..bytes.len() - 4).filter(|&at| bytes[at] == 16).filter_map(|at| {
        let mut bytes = bytes.to_vec();
        (bytes[at], bytes[at + 3]) = (94, 0);
        read(&bytes).err()
    });
    assert!(refused.into_iter().any(|message| message == "bytecode version 14 has no classes"));
}
