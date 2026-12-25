//! Variables where the author had them: the registers and lines tell, and what is
//! only one short operation stands in place all the same. The fixture compiled with
//! `luau-compile --binary -O2`, `-g0` and `-g1`.

use luau_lifter::engine::Request;

const BARE: &[u8] = include_bytes!("fixtures/steps_of_the_author_g0.luaubc");
const LINES: &[u8] = include_bytes!("fixtures/steps_of_the_author_g1.luaubc");

fn each_has(bytecodes: &[&[u8]], parts: &[&str]) {
    for &bytecode in bytecodes {
        let source = Request::new(bytecode, 1).execute().unwrap_or_else(|failure| panic!("{}", failure.message)).source;
        // Where no lines tell, blank ones stand elsewhere.
        let lines = source.replace("\n\n", "\n");
        for part in parts {
            assert!(lines.contains(part), "{part}\n{source}");
        }
    }
}

fn has(parts: &[&str]) {
    each_has(&[BARE, LINES], parts);
}

#[test]
fn two_operations_are_a_step_and_one_is_none() {
    has(&["\t\tlocal v = i * 0.65 + 15\n", " = callback(callback2(0.3, 0.2), v, i * 2)\n"]);
}

#[test]
fn an_item_of_a_table_is_a_step() {
    has(&["\tlocal item = list[key]\n\tcallback(item, 4)\n"]);
}

/// The key says what a table is, a place among arguments does not.
#[test]
fn a_table_is_an_argument_by_its_variable() {
    has(&["\tlocal list = { \"one\", \"two\", \"three\", \"four\", \"five\", \"six\" }\n\tfor _, item in items, list do\n"]);
    has(&["\tcallback.size = { x = 1, y = 2 }\n"]);
}

/// No operand is made in the register of a variable it reads.
#[test]
fn what_is_made_of_a_variable_in_its_register_is_stored_there() {
    has(&["\tlabel = label or \"none\"\n\tprint(\"label\", tostring(label))\n"]);
    has(&["\t\titem = data[item]\n\t\tprint(item, item)\n"]);
}

#[test]
fn a_constant_starts_several_steps_and_not_one() {
    has(&["\tlocal v = 1203\n\tv *= data.scale\n\tv += data.extra\n"]);
    has(&["\tlocal v2 = 1203 * data.scale\n"]);
}

#[test]
fn variables_are_declared_in_the_order_of_their_registers() {
    has(&["\tlocal v, v2\n\tlocal product = p.size * p2\n\tif product > 4 then\n\t\tv2 = 2\n\t\tv = product\n"]);
}

#[test]
fn a_result_is_kept_if_nothing_else_tells_of_the_call() {
    has(&["\tlocal _ = tostring(p)\n\treturn p\n"]);
}

/// Without lines only the next statement tells whether a register is still taken.
#[test]
fn a_call_put_back_says_nothing_of_the_one_before_it() {
    has(&["(14, callback(1000)) -- inferred equivalent call\n"]);
}

#[test]
fn a_field_on_the_last_line_of_a_call_belongs_to_it() {
    has(&[
        "\tcallback(done(ended, 5)).never.fails()\n",
        "\tend).ended = ended\n",
        "\tlocal result = callback(done(ended, 6))\n\tresult.never.fails()\n",
    ]);
}

#[test]
fn an_argument_of_a_call_put_back_has_no_line_but_a_register() {
    has(&["\tlocal children = p2.waiting.children\n", "(p, p2, children, callback) -- inferred equivalent call\n"]);
}

#[test]
fn a_variable_that_closures_share_is_updated_as_well() {
    has(&["\tlocal lock = p.locks[key] or 0\n\tlock += 1\n\tp.locks[key] = lock\n"]);
}

#[test]
fn a_result_moved_on_a_line_below_is_another_statement() {
    each_has(&[LINES], &["\t\tlocal v, v2 = callback()\n\t\tcallback = v\n\t\tif v2 ~= nil then\n"]);
}

/// What comes next needs the register if that was only an operand.
#[test]
fn a_condition_of_several_lines_has_its_operands_in_place() {
    each_has(&[LINES], &[
        "\tif bit32.band(p.flags, p3) ~= p2.None then\n",
        "\tlocal none = bit32.band(p.flags, 4)\n\tif none ~= p2.None then\n",
    ]);
}

/// Nobody reads what only such a test asks for, wherever its register goes next.
#[test]
fn a_test_that_chooses_nothing_takes_its_variable_along() {
    has(&["(p, p2)\n\tp.run(p2)\n"]);
    // Nothing else tells of a call that only gives a result, and comparing two
    // values may do something.
    each_has(&[LINES], &[
        "\tp.run(p2)\n\tlocal _ = tostring(p2)\n",
        "\tlocal result = p.run(p2, 2)\n\tif result > p.limit then\n\tend\n",
    ]);
    each_has(&[GIVEN_BACK], &["\tlocal _wheel = callback.Wheel\n\tlocal result4 = callback(4)\n"]);
}

#[test]
fn a_step_of_a_variable_does_not_change_its_name() {
    has(&[
        "\tlocal xScale = data.done / data.all\n\txScale = math.clamp(xScale, 0, 1)\n",
        "\tlocal result = callback(data)\n\tresult = math.min(result, 10)\n",
    ]);
    // One of its values is no product.
    has(&["\tlocal v = 0\n\tif data.wide then\n\t\tv = data.wide * state.wide\n"]);
}

/// The line and the registers tell what was one statement.
#[test]
fn short_values_of_one_statement_stay_together() {
    each_has(&[LINES], &[
        "\tlocal x, y, z = data.X, data.Y, data.Z\n\tlocal dx, dy = vector.X - data.X, vector.Y - data.Y\n",
        "\tlocal item, item2 = items[key], items[key + 1]\n\tlocal sum, count = 0, 0\n",
        "\tlocal result = callback(key - 1)\n\tlocal result2 = callback(key)\n",
        "\tlocal wide = data.Wide\n\tlocal v = wide + 2\n",
        "\tlocal product = vector.Y * data.Y\n\tlocal z2 = vector.Z\n",
        "\tlocal foundItem\n\tlocal maxItem = 7\n",
        "\tlocal open = data.Open\n\tlocal shut = data.Shut\n",
        "\tlocal absolutePosition = data.AbsolutePosition\n\tlocal absoluteRotation = data.AbsoluteRotation\n",
    ]);
}

/// Native code records the types of its variables, but not those of its parameters.
#[test]
fn what_native_code_stores_into_a_parameter_goes_there() {
    let source = Request::new(include_bytes!("fixtures/native_parameters.luaubc"), 1).execute().unwrap().source;
    assert!(source.contains("(p, p2: number, list)\n\tp = list[1]\n\tprint(p, p)\n"), "{source}");
    assert!(source.contains("\t\tp2 -= 2\n\t\tprint(p2, p2)\n"), "{source}");
}

const GIVEN_BACK: &[u8] = include_bytes!("fixtures/registers_given_back.luaubc");

/// What is made in a register that was given back says nothing of those above it.
#[test]
fn a_variable_is_known_above_a_register_that_was_given_back() {
    each_has(&[GIVEN_BACK], &["\tlocal result2 = callback(2)\n\tv += 1\n\tcallback(result2, v)\n"]);
}

/// `entry` gets the register of `result3`, and what it is made of was read from that
/// on a line above: no step of it.
#[test]
fn a_register_that_was_given_back_goes_to_another_variable() {
    each_has(&[GIVEN_BACK], &["\tlocal entry = callback[result3[1]]\n\tcallback(entry, entry)\n"]);
}
