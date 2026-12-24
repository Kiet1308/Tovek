//! Two variables of which one is stored into the other (`lastRescan = now`) stay two
//! where both are stored into again, and each keeps its register.
//!
//! The accompanying source was compiled with Luau c2ec0d4:
//! `luau-compile --binary -O1 -g0 --fflags=false register_phi_webs.luau`.

const BYTECODE: &[u8] = include_bytes!("fixtures/register_phi_webs.luaubc");

fn source() -> String {
    luau_lifter::try_decompile_bytecode_with_options(BYTECODE, 1, None, Default::default())
        .expect("fixture decompiles")
}

/// Plain `a = b` copies between locals, ignoring declarations.
fn local_copies(body: &str) -> Vec<String> {
    body.lines()
        .map(str::trim)
        .filter(|line| {
            let Some((left, right)) = line.split_once(" = ") else { return false };
            !line.starts_with("local ")
                && [left, right].iter().all(|side| side.chars().all(|c| c.is_alphanumeric() || c == '_'))
                && !right.chars().all(|c| c.is_ascii_digit())
        })
        .map(str::to_owned)
        .collect()
}

#[test]
fn a_rescan_timestamp_is_one_variable_with_one_copy() {
    let source = source();
    let rescan = &source[source.find("rescan").unwrap()..source.find("clamp").unwrap()];
    assert_eq!(local_copies(rescan), ["lastTime = now"], "{rescan}");
    let body = &rescan[rescan.find("for i").unwrap()..];
    assert!(!body.contains("now"), "no copy survives inside the loop:\n{rescan}");
}

#[test]
fn a_clamped_parameter_is_reassigned_in_place() {
    let source = source();
    let clamp = &source[source.find("clamp").unwrap()..];
    assert_eq!(local_copies(clamp), ["value = low", "value = high"], "{clamp}");
    assert!(!clamp.contains("else\n"), "{clamp}");
}

/// The same bytecode without what version 4 brought: flags and types of functions.
#[test]
fn version_3_of_the_bytecode_is_read_as_well() {
    let old = include_bytes!("fixtures/register_phi_webs_version_3.luaubc");
    assert_eq!(luau_lifter::try_decompile_bytecode_with_options(old, 1, None, Default::default()), Ok(source()));
}
