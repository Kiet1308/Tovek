//! A table of named fields prints as one constructor: what stands between its
//! making and the store of a field it still waits for is part of it.
//!
//! The accompanying source was compiled with `luau-compile --binary -O2 -g1`.

const BYTECODE: &[u8] = include_bytes!("fixtures/constructors_waiting_for_fields.luaubc");

#[test]
fn a_constructor_waiting_for_a_field_is_printed_whole() {
    let source = luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("fixture decompiles");
    for function in [
        // `["red_skirt"]` is not a store of the source here.
        "\treturn {\n\t\tkind = \"skins\",\n\t\tlist = {\n\
         \t\t\tdefault = { price = 0, skin = \"none\" },\n\
         \t\t\tred_skirt = { price = callback(1), skin = \"red\" },\n\
         \t\t\tblue_skirt = { price = callback(2), skin = \"blue\", since = callback2() },\n\
         \t\t},\n\t\ttotal = callback(3),\n\t}\nend\n",
        // Nor are a branch that gives a value and the local holding it.
        "\t\tToolbar = if flag\n\t\t\tthen createElement(Toolbar, {\n\
         \t\t\t\tOrder = 1,\n\t\t\t\tLogs = p.Logs or {},\n\t\t\t\tClear = p.OnClear,\n\
         \t\t\t})\n\t\t\telse nil,\n",
        "\t\tCompress = if data.options and data.options.decompress == false\n\
         \t\t\tthen Enum.HttpCompression.None\n\t\t\telse Enum.HttpCompression.Gzip,\n\t})\n",
        // A value tested where it is made, the other one holding a function.
        "\t\tRejection = props.rejected and createElement(\"TextLabel\", {\n\
         \t\t\tText = callback() and \"no\" or \"off\",\n\
         \t\t\tPosition = props.binding:map(function(value)\n\t\t\t\treturn value * props.scale\n\t\t\tend),\n\
         \t\t}),\n\t\tNote = props.note or createElement(",
        // These two fields have their values.
        "\tlocal state = { score = 0, best = nil, name = callback(\"name\") }\n\
         \tlocal best = callback(\"best\")\n\tcallback2(state)\n\tstate.best = best\n\treturn state\n",
    ] {
        assert!(source.contains(function), "{function}\n{source}");
    }
}
