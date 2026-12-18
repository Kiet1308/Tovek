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
        "\tif p2 == nil then\n\t\tp2 = \"Button\"\n\tend\n",
        "\tlocal v = value\n\tif v ~= nil then\n\t\tv = v[key]\n\tend\n\treturn v\n",
        "\treturn if p == p2 then true else nil\n",
        "\t\twaitForTitle(p.host, \"East\") -- inferred equivalent call\n\t\tModule.check(tostring(p.host))\n",
        "\tModule.yield(\"Intl \" .. encode(p.context)) -- inferred equivalent call\n",
        "\t\tv ..= Module.doubled(data.text)\n\telse\n\t\treturn Module.exhausted(data.style)\n\tend\n\tv ..= Module.trivia(data.trailing, p)\n\treturn v\n",
        "\t\tvalue += p\n\telse\n\t\tvalue -= p\n\tend\n\tvalue = math.clamp(value, 0, 1)\n",
        "\t\tv, v2 = Module.step(v, p2)\n",
        "\tlocal v3 = v2.k + 1\n\tcallback2(v3, v3)\n",
        "\treturn p == nil or p2 ~= nil and p == p2\n",
        "\treturn not isNull(p, p2.z) -- inferred equivalent call\n",
        "\tlocal v = p or p2 == nil and Module.find(p2)\n",
        "\treturn p ~= p2 and Module.find(p)\n",
        "\tif p == nil then\n\t\tv = p2 == nil\n\tend\n",
        "\tlocal v = p ~= nil and Module.find(p)\n\tif v then\n\t\tModule.use(p2)\n\tend\n",
        "\treturn if p.major ~= p2.major\n\t\tthen p.major <= p2.major\n\t\telseif p.minor ~= p2.minor then p.minor <= p2.minor\n\t\telse Module.compare(p, p2)\nend\n",
        "\t\tv = Module.compare(p.major)\n\telse\n\t\tv = Module.compare(p, p2)\n\tend\n\treturn v\n",
        "\t\t\tbreak\n\t\tend\n\t\tif v < finish - start then\n\t\t\tv = finish - start\n\t\tend\n\t\tv2 = finish + 1\n\tend\n\treturn v\n",
        "\treturn p.p and p2 == \"M\" or not p.p and p2 == \"F\"\n",
        "\tlocal v = \"\"\n\tv ..= name.name\n\tif name.lower then\n\t\tv = string.lower(v)\n\tend\n\treturn v\n",
    ] {
        assert!(source.contains(lines), "{lines}\n{source}");
    }
}

#[test]
fn tracing_preserves_the_guard_in_the_inlined_encoder() {
    use luau_lifter::{DecompileOptions, try_decompile_bytecode_artifact_with_options};
    let source = |emit_binding_provenance| {
        try_decompile_bytecode_artifact_with_options(
            BYTECODE,
            1,
            Some("source_locals.lua"),
            DecompileOptions {
                emit_binding_provenance,
                ..Default::default()
            },
        )
        .unwrap()
        .source
    };
    let baseline = source(false);
    assert!(baseline.contains("encode(p.context)"));
    assert_eq!(baseline, source(true));
}
