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

/// The VM puts a copy of a function beside a call that is made again and again.
/// What it printed is the call, whatever the copy looks like: of a function with
/// several results, extra arguments or a loop, of a method, in another copy.
#[test]
fn calls_the_vm_copied_are_calls() {
    let plain = decompile(include_bytes!("fixtures/guarded_calls.luaubc"));
    for call in [
        "\tlocal v, v2 = area(object.size, 4) -- inferred equivalent call\n",
        "\tlocal v3 = pick(items, \"b\") or 0 -- inferred equivalent call\n",
        "\t\tv3 += total(v3, 1, 2) -- inferred equivalent call\n",
        "\tprint(v4, v5, counter(v4)()) -- inferred equivalent call\n",
        "\t\tobject:scale(2, \"x\") -- inferred equivalent call\n",
        "\treturn object:twice(v3) + object.size -- inferred equivalent call\n",
        "local function area(a, b) -- 2 equivalent calls inferred from this helper\n",
        ":scale(p, name) -- 3 equivalent calls inferred from this helper\n",
    ] {
        assert!(plain.contains(call), "{call}{plain}");
    }
    assert_eq!(plain, decompile(include_bytes!("fixtures/guarded_calls_folded.luaubc")));
}

/// The VM threw away the step of a loop that always leaves on its first turn,
/// and the body of one that is only a `break`.
#[test]
fn loops_the_vm_cut_open_are_loops() {
    let source = decompile(include_bytes!("fixtures/guarded_calls_cut_loops.luaubc"));
    for part in [
        "\tfor i = start, 9 do\n\t\tfor j = i, 9 do\n\t\t\tsum += half(j) -- inferred equivalent call\n\t\t\tbreak\n\t\tend\n\n\t\tbreak\n\tend\n",
        "\tfor _ in list do\n\t\tbreak\n\tend\n",
        "\tfor i = 1, #list do\n\t\tif half(i) ~= 1 then -- inferred equivalent call\n\t\t\tbreak\n\t\tend\n",
    ] {
        assert!(source.contains(part), "{part}{source}");
    }
}

/// The VM copies functions of other scripts too. The call is all there is of
/// one, and no function here is said to be called there.
#[test]
fn copies_of_functions_from_elsewhere_are_calls() {
    let source = decompile(include_bytes!("fixtures/guarded_calls_elsewhere.luaubc"));
    for part in [
        "\tlocal lerped = Library.lerp(a, b, 0.5) -- inferred equivalent call\n",
        "\treturn lerped * Library.sign(lerped) -- inferred equivalent call\n",
        // This one is made below the function that calls it.
        "\t\tsum += plain(p + i) -- inferred equivalent call\n",
        "\tlocal function plain(p: number) -- 1 equivalent call inferred from this helper\n",
    ] {
        assert!(source.contains(part), "{part}{source}");
    }
    assert_eq!(source.matches("from this helper").count(), 1, "{source}");
}

/// A guard whose copy does something else than the function it is for is
/// refused, not left out.
#[test]
fn a_changed_copy_is_refused() {
    let mut bytecode = include_bytes!("fixtures/guarded_calls.luaubc").to_vec();
    // JUMPIFNOTLT and MUL: the area in the copy, behind the comparison of its sides.
    let at = bytecode.windows(12).rposition(|words| words[0] == 32 && words[8] == 35).expect("a comparison before a product");
    bytecode[at + 8] = 33;
    let refused = luau_lifter::try_decompile_bytecode_with_options(&bytecode, 1, None, Default::default());
    let message = refused.expect_err("something else");
    assert!(message.contains("the VM copied a function there"), "{message}");
}
