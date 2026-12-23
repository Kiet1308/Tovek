//! Every name a script prints means the variable it stands for.

use std::process::Command;

#[test]
fn every_fixture_prints_names_in_their_scope() {
    let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
    let mut checked = 0;
    for entry in std::fs::read_dir(fixtures).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|extension| extension != "luaubc") {
            continue;
        }
        let run = Command::new(env!("CARGO_BIN_EXE_luau-lifter"))
            .arg(&path)
            .env("MEDAL_CHECK_NAMES", "1")
            .output()
            .unwrap();
        let told = String::from_utf8_lossy(&run.stderr);
        let misread: Vec<_> = told.lines().filter(|line| line.starts_with("NAMES")).collect();
        assert!(misread.is_empty(), "{}: {misread:?}", path.display());
        assert_eq!(told.contains("names checked: "), run.status.success(), "{}: {told}", path.display());
        checked += usize::from(run.status.success());
    }
    assert!(checked > 100, "{checked}");
}

/// `luau-compile --binary -O2 -g1 variable_of_the_staying_branch.luau`
#[test]
fn a_variable_stored_where_the_function_goes_on_is_declared_above() {
    let source = luau_lifter::try_decompile_bytecode_with_options(
        include_bytes!("fixtures/variable_of_the_staying_branch.luaubc"), 1, None, Default::default())
        .expect("fixture decompiles");
    for lines in [
        "\tlocal connection\n",
        "\t\tconnection = object:Once(callback)\n",
        "\t\tif connection then\n\t\t\tconnection:Disconnect()\n\t\t\tconnection = nil\n",
    ] {
        assert!(source.contains(lines), "{lines}\n{source}");
    }
}

/// `luau-compile --binary -O1 -g2 --fflags=false records_that_lie.luau`, with one
/// record of `drain` changed: `queue` is said to be in the register of `item`.
/// The VM does not read these records.
#[test]
fn records_of_variables_that_lie_are_left_out() {
    let source = luau_lifter::try_decompile_bytecode_with_options(
        include_bytes!("fixtures/records_that_lie.luaubc"), 1, None, Default::default())
        .expect("fixture decompiles");
    assert!(source.contains("function()\n\t\t\t\treturn item\n"), "{source}");
    assert!(source.contains("\t\t\titem += i\n"), "{source}");
}
