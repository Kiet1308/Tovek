//! Compiled with -O2 -g1 --fflags=false. The source writes the fields of
//! `defaults` with brackets, which makes a NEWTABLE of four slots where
//! plain keys make a DUPTABLE of four. Both are filled in one order and
//! `pairs` walks them alike (600 random tables of 1 to 32 literal fields ran
//! the same in the VM at -O0, -O1 and -O2), so the fields print plain. The
//! method table stays mutable.

use luau_lifter::Request;

#[test]
fn distinguish_method_stores_data_fields_and_scalar_selects() {
    let job = Request::new(include_bytes!("fixtures/shape_and_select.luaubc"), 1);
    let source = job.execute().unwrap().source;
    assert!(source.contains("\tshowNames = false,\n"), "{source}");
    assert!(!source.contains("[\"showNames\"]"), "{source}");
    // Fields of plain values stored right behind `{}` read as its entries, and
    // the table they are in is still frozen around it, not itself.
    assert!(source.contains("\tkind = \"sample\",\n"), "{source}");
    assert_eq!(source.matches("table.freeze(").count(), 1, "{source}");
    assert!(source.contains(".enabled = if "), "{source}");
    assert!(source.contains(":allows("), "{source}");
    assert_eq!(source.matches(":allows(").count(), 1);
}
