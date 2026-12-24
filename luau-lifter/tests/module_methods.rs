//! The methods of a module read `function M:m()`, also where Luau made the module one
//! constructor: `return { RemoteEvent = function(_, name) ... end, ... }`.
//!
//! The accompanying source was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g1 --fflags=false module_methods.luau`.

const BYTECODE: &[u8] = include_bytes!("fixtures/module_methods.luaubc");

#[test]
fn constructor_methods_take_self() {
    let source = luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("fixture decompiles");
    assert!(source.contains("function Module:RemoteEvent("), "{source}");
    assert!(source.contains("function Module:Connect("), "{source}");
    assert!(source.contains("return self:RemoteEvent("), "{source}");
}

fn decompile(bytecode: &[u8]) -> String {
    luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).expect("fixture decompiles")
}

/// A script that returns a table of functions is a module. Compiled with
/// `luau-compile --binary -O1 -g1`.
#[test]
fn a_returned_table_of_functions_is_a_module() {
    let source = decompile(include_bytes!("fixtures/module_of_functions.luaubc"));
    assert!(source.contains("local Module = {}\nModule.LIMIT = 3\n"), "{source}");
    assert!(source.contains("\nfunction Module.open(self)") && source.contains("\nfunction Module.close(self)"), "{source}");
    assert!(source.trim_end().ends_with("return Module"), "{source}");
}

/// A record that is mostly data stays one.
#[test]
fn a_returned_record_with_functions_stays_one() {
    let source = decompile(include_bytes!("fixtures/record_with_functions.luaubc"));
    assert!(source.starts_with("return {\n\tName = \"kick\",\n"), "{source}");
    assert!(source.contains("\tRun = function("), "{source}");
}

/// Without names a function is defined where it is stored if its register is free
/// behind that. Compiled with `luau-compile --binary -O1 -g0`.
#[test]
fn a_function_nobody_keeps_is_defined_where_it_is_stored() {
    let source = decompile(include_bytes!("fixtures/methods_of_a_global_class.luaubc"));
    assert!(source.contains("\nfunction Parser.new(tokens)\n"), "{source}");
    assert!(source.contains("\nfunction Parser:peekType()\n\treturn self:current().type\n"), "{source}");
    assert!(!source.contains("local function"), "{source}");
}
