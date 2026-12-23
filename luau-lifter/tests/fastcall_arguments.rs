//! Arguments of a library call that spread print as the source wrote them:
//! `table.insert(out, s:rep(n))`.
//!
//! The accompanying source was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O2 -g0 --fflags=false fastcall_arguments.luau`.

const BYTECODE: &[u8] = include_bytes!("fixtures/fastcall_arguments.luaubc");

#[test]
fn spreading_builtin_arguments_keep_the_source_spelling() {
    let source = luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("a FASTCALL fallback only loads its callee");
    assert!(source.contains(r#"table.insert(texts, ("  "):rep(p + 1))"#), "{source}");
    assert!(source.contains(r#"table.insert(texts, string.format("%q", tostring(item)))"#), "{source}");
    assert!(!source.contains("local insert"), "{source}");
}
