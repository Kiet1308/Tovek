//! The lines of the instructions tell a local declared above its one reader
//! from a nested expression, and a written `return` from a jump to the end.
//!
//! The accompanying source was compiled with `luau-compile --binary -O2 -g1`.

const BYTECODE: &[u8] = include_bytes!("fixtures/source_locals.luaubc");

#[test]
fn locals_and_returns_stand_as_in_the_source() {
    let source = luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("fixture decompiles");
    for lines in [
        "\tlocal players = object:GetPlayers()\n\n\tif #players == 0 then\n\t\treturn\n\tend\n",
        "\tlocal v = object:Create(p, { Size = p.Size })\n\tv:Play()\n\tobject:Create(p, { Color = p.Color }):Play()\n",
        "\tif not self:Has() then\n\t\tModule.set(self, value)\n\t\treturn\n\tend\n\n\tself.value = value\n",
        "\tif self:Has() then\n\t\tModule.set(self, value)\n\telse\n\t\tself.value = value\n\t\tself.open()\n\tend\n",
        "\t\treturn false\n\tend\n\treturn true\n",
        "\tif p then\n\t\treturn p2.a\n\telseif p2 then\n\t\treturn p2.b\n\tend\n\treturn nil\n",
        "\tif p == 1 then\n\t\treturn p2.a\n\tend\n\n\tif p == 2 then\n\t\treturn p2.b\n\tend\n\treturn nil\n",
    ] {
        assert!(source.contains(lines), "{lines}\n{source}");
    }
}
