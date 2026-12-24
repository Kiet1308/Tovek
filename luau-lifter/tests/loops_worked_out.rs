//! Loops that Luau writes out although their passes hang together: each goes on
//! with what the one before worked out. The fixture compiled with
//! `luau-compile --binary -O2`, `-g0` and `-g1`.

use luau_lifter::engine::Request;

fn output(bytecode: &[u8]) -> String {
    Request::new(bytecode, 1).execute().unwrap_or_else(|failure| panic!("{}", failure.message)).source
}

#[test]
fn a_value_worked_out_step_by_step_is_a_loop_again() {
    for bytecode in [&include_bytes!("fixtures/loops_worked_out_g0.luaubc")[..], include_bytes!("fixtures/loops_worked_out_g1.luaubc")] {
        let source = output(bytecode);
        for part in [
            // Up to the statement that asks for it, and in a `return`.
            "\tlocal sum = 0\n\tfor i = 1, 4 do\n\t\tsum += list[i] * i\n\tend\n",
            "\tfor i = 1, 3 do\n\t\tsum2 += list[i] * list2[i]\n\tend\n",
            // Nothing counts.
            "\tfor _ = 1, 4 do\n\t\tsum += object:NextNumber()\n\tend\n",
            // A step of three operations, through variables that hold it.
            "\tlocal v = 7\n\tfor i = 1, 5 do\n\t\tv = (v * 31 + string.byte(text, i)) % 65536\n\tend\n",
            "\tlocal text = \"\"\n\tfor i = 1, 3 do\n\t\ttext ..= list[i]\n\tend\n",
        ] {
            assert!(source.contains(part), "{part}\n{source}");
        }
        // Three terms of a sum are what somebody wrote.
        assert!(source.contains("\treport(p + list[1] + list[2] + list[3])\n"), "{source}");
    }
}

#[test]
fn passes_may_store_what_the_first_one_declares() {
    let source = output(include_bytes!("fixtures/loops_worked_out_g0.luaubc"));
    let filtered = "\tfor i = 1, 3 do\n\t\tlocal item = list[i]\n\t\tif item > 1 then\n\t\t\tlist2[#list2 + 1] = item * i\n\t\tend\n\tend\n";
    assert!(source.contains(filtered), "{source}");
    assert!(source.contains("\tlocal item = list[1]\n\n\tfor i = 2, 4 do\n\t\tif item < list[i] then\n\t\t\titem = list[i]\n"), "{source}");
    // The last value is still asked for.
    assert!(source.contains("\tlocal item3 = list[3]\n\tif item3 > 1 then\n\t\treport(item3)\n\tend\n\n\treturn item3\n"), "{source}");
}

/// `luau-compile --binary -O2 -g1 steps_seen_by_closures.luau`: a loop would store
/// each step where a function that is called on the way looks.
#[test]
fn a_variable_that_closures_see_is_stored_once() {
    let source = output(include_bytes!("fixtures/steps_seen_by_closures.luaubc"));
    assert!(source.contains("\tv = 0 + weigh(list[1]) + weigh(list[2]) + weigh(list[3]) -- inferred equivalent call\n"), "{source}");
}
