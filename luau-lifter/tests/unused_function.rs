//! A function nothing uses is still one of the source.

use std::process::Command;

/// `luau-compile --binary -O1 -g1 unused_function.luau`
#[test]
fn a_function_nothing_uses_is_printed() {
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/unused_function.luaubc");
    let run = Command::new(env!("CARGO_BIN_EXE_luau-lifter"))
        .arg(fixture)
        .output()
        .unwrap();
    let source = String::from_utf8_lossy(&run.stdout);
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    for line in ["PaddingTop = UDim.new(0, 4)", "print(\"updated\", "] {
        assert!(source.contains(line), "{source}");
    }
}
