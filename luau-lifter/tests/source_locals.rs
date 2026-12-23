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
        "\tlocal result = object:Create(p, { Size = p.Size })\n\tresult:Play()\n\tobject:Create(p, { Color = p.Color }):Play()\n",
        "\tif not self:Has() then\n\t\tModule.set(self, value)\n\t\treturn\n\tend\n\n\tself.value = value\n",
        "\tif self:Has() then\n\t\tModule.set(self, value)\n\telse\n\t\tself.value = value\n\t\tself.open()\n\tend\n",
        "\t\treturn false\n\tend\n\treturn true\n",
        "\tif p then\n\t\treturn p2.a\n\telseif p2 then\n\t\treturn p2.b\n\tend\n\treturn nil\n",
        "\tif p == 1 then\n\t\treturn p2.a\n\tend\n\n\tif p == 2 then\n\t\treturn p2.b\n\tend\n\treturn nil\n",
        "\tif p2 == nil then\n\t\tp2 = \"Button\"\n\tend\n",
        "\tlocal v = value\n\tif v ~= nil then\n\t\tv = v[key]\n\tend\n\treturn v\n",
        "\treturn if a == b then true else nil\n",
        "\t\twaitForTitle(p.host, \"East\") -- inferred equivalent call\n\t\tModule.check(tostring(p.host))\n",
        "\tModule.yield(\"Intl \" .. encode(p.context)) -- inferred equivalent call\n",
        "\t\ttrivia ..= Module.doubled(data.text)\n\telse\n\t\treturn Module.exhausted(data.style)\n\tend\n\treturn trivia .. Module.trivia(data.trailing, p)\n",
        "\tlocal value2 = if object.hovering then value + p else value - p\n\n\tlocal fill = math.clamp(value2, 0, 1)\n",
        "\t\tv, v2 = Module.step(v, p2)\n",
        "\tlocal v = result2.k + 1\n\tcallback2(v, v)\n",
        "\treturn p == nil or p2 ~= nil and p == p2\n",
        "\treturn not isNull(p, p2.z) -- inferred equivalent call\n",
        "\tlocal v = p or p2 == nil and Module.find(p2)\n",
        "\treturn p ~= p2 and Module.find(p)\n",
        "\tif p == nil then\n\t\tflag = p == p2\n\tend\n",
        "\tif p ~= nil and Module.find(p) then\n\t\tModule.use(p2)\n\tend\n",
        "\tif a.major ~= b.major then\n\t\treturn a.major <= b.major\n\telseif a.minor ~= b.minor then\n\t\treturn a.minor <= b.minor\n\tend\n\treturn (Module.compare(a, b))\nend\n",
        "\treturn if p.major ~= p2.major then Module.compare(p.major) else Module.compare(p, p2)\n",
        "\t\t\tbreak\n\t\tend\n\t\tif v < finish - start then\n\t\t\tv = finish - start\n\t\tend\n\t\tv2 = finish + 1\n\tend\n\treturn v\n",
        "\treturn p.p and kind == \"M\" or not p.p and kind == \"F\"\n",
        "\tlocal text = \"\" .. p.name\n\tif p.lower then\n\t\ttext = string.lower(text)\n\tend\n\treturn text\n",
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
