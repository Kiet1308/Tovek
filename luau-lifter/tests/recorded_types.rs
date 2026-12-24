//! Types the bytecode records of variables, as native code has them. The fixture
//! compiled with `luau-compile --binary -t1`, `-O2 -g0` and `-O1 -g1`.

use luau_lifter::engine::Request;

fn outputs() -> [String; 2] {
    [&include_bytes!("fixtures/recorded_types_g0.luaubc")[..], include_bytes!("fixtures/recorded_types_g1.luaubc")]
        .map(|bytecode| Request::new(bytecode, 1).execute().unwrap_or_else(|failure| panic!("{}", failure.message)).source)
}

#[test]
fn what_nothing_else_tells_is_annotated() {
    for source in outputs() {
        for part in [
            // Of a variable that only a function inside has a record of, too.
            "local total: number = load(\"total\")\n",
            "\tlocal size: vector = p.size\n",
            "\tlocal item: number = list[1]\n",
            "\tlocal result: string? = find(list, p2)\n",
            "\tlocal weight: number?\n",
            // Two variables of one register.
            "\tlocal entry: string = p[1]\n",
            "\tlocal other: number = p.other\n",
        ] {
            assert!(source.contains(part), "{part}\n{source}");
        }
    }
}

/// The compiler takes every field of a vector but its numbers for a vector.
#[test]
fn what_the_compiler_worked_out_is_not() {
    for source in outputs() {
        assert!(source.contains("\tlocal distance = (vector3 - size).Magnitude\n"), "{source}");
        assert!(source.contains("\tlocal rounded = math.floor(item / 2)\n"), "{source}");
        assert!(source.contains("\tlocal v = 0 + item\n"), "{source}");
    }
}

/// A call that is put back has no function among the values it reads.
#[test]
fn the_result_of_a_call_put_back_has_its_type() {
    let [copied, plain] = outputs();
    assert!(copied.contains("\tlocal pulse: number = fn() -- inferred equivalent call\n"), "{copied}");
    assert!(plain.contains("\tlocal pulse2: number = pulse()\n"), "{plain}");
}
