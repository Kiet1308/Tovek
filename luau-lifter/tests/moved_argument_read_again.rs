//! A call put back takes its arguments along. Where a later one is made from an
//! earlier one (`pair(bi, bj, |bi.pos - bj.pos|)`) it reads what that one is, not
//! what stood in its register before.
//!
//! The accompanying source was compiled with
//! `luau-compile --binary -O2 -g1 --vector-lib=vector --vector-ctor=create`.

#[test]
fn a_later_argument_reads_the_earlier_one_where_it_is() {
    let bytecode = include_bytes!("fixtures/moved_argument_read_again.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default())
        .expect("fixture decompiles");
    let line = source.lines().find(|line| line.contains("vector.magnitude(")).expect("the distance is computed");
    let call = line.split_once("pair(").map(|(_, rest)| rest).unwrap_or_else(|| panic!("the call is back: {source}"));
    let (arguments, _) = call.split_once(", vector.magnitude(").expect("the distance is the third argument");
    let (first, second) = arguments.split_once(", ").expect("two plain arguments");
    assert!(
        line.contains(&format!("vector.magnitude({first}.pos - {second}.pos)")),
        "the distance reads both bodies: {source}"
    );
    assert!(line.contains("-- "), "a rebuilt call keeps its comment: {source}");
}
