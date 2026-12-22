//! Luau copies a variable that is stored again while something else reads what
//! it was, the arguments of a function it copies into another, and the results
//! of that. In the output the variable itself is read, and a call stores its
//! results where they belong: no `local seed2 = seed`, no `a = b` behind a call.
//! With recorded names the parameters of the copy are no variables of the
//! function around it either.
//!
//! `copies_of_variables.luau` was compiled with `luau-compile --binary
//! --fflags=false`, `-O2 -g1` and, as `copies_of_variables_named`, `-O2 -g2`;
//! `copies_in_native_code.luau` with `-O2 -g1 -t1`,
//! `another_name_of_an_upvalue.luau` with `-O1 -g1`.

fn decompile(bytecode: &[u8]) -> String {
    luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default())
        .expect("the fixture decompiles")
}

#[test]
fn a_copy_is_read_as_the_variable_it_is_of() {
    let source = decompile(include_bytes!("fixtures/copies_of_variables.luaubc"));
    for lines in [
        "\tlocal v, v2 = step(7) -- inferred equivalent call\n\tp[1] = v\n",
        "\tlocal v3, v4 = step(v2) -- inferred equivalent call\n\tp[2] = v3\n",
        "\tp.half = half(v6 + p.offset) -- inferred equivalent call\n",
        "\tlocal list = p.list\n\tp.pair(list.a, list.b)\n",
        "\tlocal v7, v8 = callback()\n\n\twhile v7 < v8 do\n\t\tv7, v8 = callback(v7, v8)\n\tend\n\treturn v7, v8\n",
    ] {
        assert!(source.contains(lines), "{lines}\n{source}");
    }
}

#[test]
fn a_parameter_of_a_copy_is_no_variable_of_the_caller() {
    let source = decompile(include_bytes!("fixtures/copies_of_variables_named.luaubc"));
    for lines in [
        "\tlocal value\n\tvalue, state = step(state) -- inferred equivalent call\n\tout[2] = value\n",
        "\tout.half = half(state + out.offset) -- inferred equivalent call\n",
    ] {
        assert!(source.contains(lines), "{lines}\n{source}");
    }
    assert!(!source.contains("local seed") && !source.contains("state2"), "{source}");
}

/// Native code records the parameters of the copy without a name: each was a
/// variable above the call, `local frame = p.Frame`.
#[test]
fn arguments_stand_in_the_call_in_native_code_as_well() {
    let source = decompile(include_bytes!("fixtures/copies_in_native_code.luaubc"));
    assert!(source.contains("\tfit(p.Frame, data.width, { Color = data.color }) -- inferred equivalent call\n"), "{source}");
    assert!(source.contains("\tfit(p.Button, data.height, { Color = 1 }) -- inferred equivalent call\n"), "{source}");
}

/// An upvalue has one name as well, if nothing stores into it any more.
#[test]
fn an_upvalue_nothing_writes_is_read_where_it_is_used() {
    let source = decompile(include_bytes!("fixtures/another_name_of_an_upvalue.luaubc"));
    assert!(source.contains("\t\tcallback(p.first, p.second)\n"), "{source}");
    assert!(source.contains("\t\tlocal v = count\n\t\tcount += 1\n\t\tcallback(v, v)\n"), "{source}");
}
