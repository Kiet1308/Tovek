//! Complex return guards stay statements; short atomic arms may use if-expressions.
//!
//! The accompanying source was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g0 --fflags=false return_guard.luau`.
//! Once the FASTCALL argument fold left nothing between the guard and the
//! final `return`, SSA structuring fused the two RETURNs into
//! `return v <= p2 and 1 or 1 + math.clamp(...)` (SkyGarden
//! `PlantReplicator` `calculateScaleFactor`), and guards returning `true`
//! then `false` into `return c and true or false` (SkyGarden
//! `ItemDropFXClient`). `return c and a or b` compiles to a single RETURN,
//! so complex guards retain their source-shaped statements. V2.7 permits the
//! two atomic boolean arms as an if-expression, which still coerces the result.

const BYTECODE: &[u8] = include_bytes!("fixtures/return_guard.luaubc");

fn decompile() -> String {
    luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("fixture decompiles")
}

#[test]
fn guard_return_is_not_fused_into_and_or() {
    let source = decompile();
    assert!(!source.contains(" and 1 or "), "{source}");
    assert!(source.contains("\t\treturn 1\n\tend\n"), "{source}");
    // The call stores into the local it reads, as in the source.
    assert!(source.contains("\tv2 = math.clamp(v2, 0, 1)\n\treturn 1 + v2 * (p3 - 1)\n"), "{source}");
}

#[test]
fn boolean_returns_fold_only_on_a_boolean_condition() {
    let source = decompile();
    assert!(!source.contains("and true or false"), "{source}");
    assert!(source.contains("return if callback(p) then true else false"), "{source}");
    assert!(!source.contains("return callback(p)\n"), "truthy values must still become booleans: {source}");
    assert!(source.contains("\tif p < 1 then\n\t\treturn true\n\tend\n\n\treturn false\n"), "{source}");
}
