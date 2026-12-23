//! What the compiler of Luau 0.751 writes and the ones before it did not. The
//! head of each fixture says how it was compiled.

fn decompile(bytecode: &[u8]) -> String {
    luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).expect("the fixture decompiles")
}

/// A local ends with its last reader, and the next one gets its register: one
/// variable for both would be a package first and then a class.
#[test]
fn a_register_given_on_is_another_local() {
    let source = decompile(include_bytes!("fixtures/registers_given_on.luaubc"));
    assert!(source.contains("local Package = script.Parent.Parent\n"), "{source}");
    assert!(source.contains("\nlocal Module = {}\nModule.__index = Module\n"), "{source}");
    assert!(source.contains("\tlocal result = {}\n"), "{source}");
    assert!(source.contains("\tlocal function stop()\n\t\tspring:stop()\n\tend\n"), "{source}");
}

#[test]
fn a_local_nothing_reads_keeps_its_name() {
    let source = decompile(include_bytes!("fixtures/names_of_unread_locals.luaubc"));
    assert!(source.contains("local Signal = require(script.Parent.Signal)\n"), "{source}");
    assert!(source.contains("local margins = { left = 4, right = 8 }\n"), "{source}");
    assert!(source.contains("\tlocal before = self.size\n"), "{source}");
}
