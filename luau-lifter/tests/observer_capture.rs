//! A statistics request used to run extra de-inliner rounds on helpers with
//! no copies, moving an outer constant into a closure. Rebuild the fixture
//! with luau-compile --binary --fflags=false -O0 -g1 observer_capture.luau.

use std::{fs, process::Command};

#[test]
fn statistics_never_move_captured_constants() {
    let stats = std::env::temp_dir().join(format!("tovek-observer-{}.json", std::process::id()));
    let source = |observe| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_luau-lifter"));
        command.arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/observer_capture.luaubc"
        ));
        if observe {
            command.arg("--stats-json").arg(&stats);
        }
        let output = command.output().expect("run lifter");
        assert!(output.status.success(), "{:?}", output.stderr);
        String::from_utf8(output.stdout).unwrap()
    };
    let plain = source(false);
    let observed = source(true);
    let report: serde_json::Value = serde_json::from_slice(&fs::read(&stats).unwrap()).unwrap();
    fs::remove_file(stats).unwrap();
    assert_eq!(report["scripts"].as_array().unwrap().len(), 1);
    assert_eq!(plain.matches("This method is deprecated").count(), 1);
    assert_eq!(plain, observed);
}
