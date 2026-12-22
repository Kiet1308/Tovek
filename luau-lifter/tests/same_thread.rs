//! Storage goes from script to script on a thread. Nothing of one may be left
//! for the next.

use std::{fs, path::Path};

fn decompile(bytes: &[u8]) -> Result<String, String> {
    luau_lifter::try_decompile_bytecode_with_options(bytes, 1, None, Default::default())
}

#[test]
fn the_output_does_not_depend_on_what_came_before() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut files: Vec<_> = fs::read_dir(folder)
        .expect("fixtures")
        .map(|entry| entry.expect("a file").path())
        .filter(|path| path.extension().is_some_and(|kind| kind == "luaubc"))
        .collect();
    files.sort();
    let files: Vec<_> = files.iter().map(|path| (path, fs::read(path).expect("a fixture"))).collect();
    let forwards: Vec<_> = files.iter().map(|(_, bytes)| decompile(bytes)).collect();
    for ((path, bytes), before) in files.iter().zip(&forwards).rev() {
        assert_eq!(&decompile(bytes), before, "{}", path.display());
    }
}
