//! Roblox's compiler gives the register of a dead local to the next local of
//! the source; the stock compiler only ever stores into a used register for
//! an assignment to the local in it. The same instructions therefore mean
//! `services = setmetatable(...)` in stock bytecode and a new local in
//! Roblox's, which no name fits when printed as one variable (about one game
//! script in six had such a variable: `local v = game:GetService(...)`,
//! `v = setmetatable(...)`).
//!
//! See the fixture's source for how both files were made.

fn decompile(bytecode: &[u8], key: u8) -> String {
    luau_lifter::try_decompile_bytecode_with_options(bytecode, key, None, Default::default())
        .expect("the fixture decompiles")
}

#[test]
fn roblox_bytecode_gives_each_unrelated_value_its_own_local() {
    let source = decompile(include_bytes!("fixtures/register_of_a_dead_local_roblox.luaubc"), 203);
    assert!(source.contains("local ReplicatedStorage = game:GetService(\"ReplicatedStorage\")"), "{source}");
    assert!(source.contains(" = setmetatable({}, { __mode = \"k\" })"), "{source}");
    assert!(!source.contains("\nReplicatedStorage = "), "{source}");
    // Two lookups by different names are two locals, each named for its own.
    assert!(source.contains("local SetPointer = script.Parent:FindFirstChild(\"SetPointer\")"), "{source}");
    assert!(source.contains("local SetLook = script.Parent:FindFirstChild(\"SetLook\")"), "{source}");
    // Nothing reads the first count any more: two locals say more than one.
    assert!(source.contains("\nlocal count = Sift.count(Flags)\nprint(count)\nlocal count2 = Sift.count(Sift)\n"), "{source}");
}

#[test]
fn stock_bytecode_keeps_the_assignment_it_was() {
    let source = decompile(include_bytes!("fixtures/register_of_a_dead_local.luaubc"), 1);
    assert!(source.contains(" = setmetatable({}, { __mode = \"k\" })"), "{source}");
    assert!(!source.contains("local ReplicatedStorage"), "{source}");
    assert!(source.contains("\nv2 = script.Parent:FindFirstChild(\"SetLook\")\n"), "{source}");
}
