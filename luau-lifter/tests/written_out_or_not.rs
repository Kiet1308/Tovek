//! Statements that count on are a loop only where one can stand.
//!
//! The source was compiled with `luau-compile --binary --fflags=false -O1 -g0`.

fn function(name: &str) -> String {
    let bytecode = include_bytes!("fixtures/written_out_or_not.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).expect("decompiles");
    let start = source.find(&format!(".{name}(")).unwrap_or_else(|| panic!("{name}: {source}"));
    let end = source[start..].find("\nend\n").expect("the function ends");
    source[start..start + end].to_owned()
}

/// The condition of a `repeat` sees the variables of its body.
#[test]
fn what_until_reads_is_declared_beside_it() {
    let source = function("asks_for_what_it_declares");
    let until = source.lines().last().and_then(|line| line.trim().strip_prefix("until ")).expect("a condition");
    assert!(source.contains(&format!("\t\tlocal {until} = callback(4)\n")), "{source}");
}

/// With 200 variables in scope there is no room for the one that counts.
#[test]
fn a_loop_needs_room_for_what_it_counts_with() {
    let source = function("has_no_room");
    assert!(source.contains("\tcallback(1)\n\tcallback(2)\n\tcallback(3)\n\tcallback(4)\n"), "{source}");
}

/// Luau writes out 25 passes at most: the last of 30 statements are no loop, nor
/// are pairs of them.
#[test]
fn a_row_too_long_for_a_loop_is_none() {
    let source = function("is_a_long_row");
    assert_eq!(source.matches("\tcallback(").count(), 30, "{source}");
}
