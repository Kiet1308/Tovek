//! Compiled with -O2 -g1 --fflags=false. The bracketed fields preserve
//! the original NEWTABLE allocation while the method table stays mutable.

use luau_lifter::Request;

#[test]
fn distinguish_method_stores_data_fields_and_scalar_selects() {
    let job = Request::new(include_bytes!("fixtures/shape_and_select.luaubc"), 1);
    let source = job.execute().unwrap().source;
    assert!(source.contains("[\"showNames\"] = false"), "{source}");
    assert!(source.contains(".kind = \"sample\""), "{source}");
    assert!(source.contains(".enabled = if "), "{source}");
    assert!(source.contains(":allows("), "{source}");
    assert_eq!(source.matches(":allows(").count(), 1);
}
