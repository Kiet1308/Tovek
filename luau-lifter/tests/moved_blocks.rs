//! Code whose blocks somebody moved. `moved_blocks.luaubc` is what
//! Luau (bytecode version 9, -O1 -g0) made of the program beside it; in the others
//! the same blocks lie in another order, with a jump wherever one no longer
//! falls into the next.

use luau_lifter::Request;

fn output(bytecode: &[u8]) -> String {
    Request::new(bytecode, 1).execute().expect("the fixture decompiles").source
}

#[test]
fn moved_blocks_read_as_if_nobody_had_moved_them() {
    let source = output(include_bytes!("fixtures/moved_blocks.luaubc"));
    assert!(source.contains("\t\tif count % 2 == 0 or count == 5 then\n\t\t\tcontinue\n"), "{source}");
    assert_eq!(output(include_bytes!("fixtures/moved_blocks_few.luaubc")), source);
    assert_eq!(output(include_bytes!("fixtures/moved_blocks_all.luaubc")), source);
}
