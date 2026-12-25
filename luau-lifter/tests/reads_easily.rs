//! What Luau took apart is one thing again, and what an author wrote as
//! several statements stays that.
//!
//! The accompanying source was compiled with `luau-compile --binary
//! --fflags=true -O2 -g1 reads_easily.luau` 0.736.

#[track_caller]
fn has(part: &str) {
    let source = luau_lifter::decompile_bytecode(include_bytes!("fixtures/reads_easily.luaubc"), 1);
    assert!(source.contains(part), "no\n{part}\nin\n{source}");
}

/// The end of the loop above has the line of its header, which is none of the
/// statement below it.
#[test]
fn a_loop_below_a_loop_is_no_row_of_calls() {
    has("\tfor i = 48, 57 do\n\t\ttable.insert(result, callback(i))\n\tend\n\n\ttable.insert(result, callback(43))\n");
}

/// Each lands in the register of the variable, where no operand would be.
#[test]
fn every_step_of_a_variable_is_a_statement() {
    has("\t\tsum += p.left(i)\n\t\tsum += p.right(i + 17)\n\t\tsum -= p2\n");
    has("\t\tv = bit32.bxor(v, buffer.readu8(buf, i))\n\t\tv = v * 16777619 % 4294967296\n");
}

/// Nobody writes `if not (price <= 0) then`, and `price > 0` is something else
/// for what is no number.
#[test]
fn a_comparison_without_an_opposite_is_a_guard() {
    has("\t\tif tool.price <= 0 then\n\t\t\tcontinue\n\t\tend\n");
    has("\t\tif not tool:IsA(\"Tool\") or tool.price <= 0 then\n\t\t\tcontinue\n\t\tend\n");
}

/// They are stores into the variables the loop had, not into new ones.
#[test]
fn what_a_loop_leaves_goes_on_as_the_same_variables() {
    has("\tend\n\tv, v2 = callback(v, v2, 3)\n\tv, v2 = callback2(v2, v, v)\n\tv, v2 = callback(v, v2, v)\n\treturn v + v2\n");
}

/// Closures that share both may look at them only between statements.
#[test]
fn a_swap_of_shared_variables_is_one_statement() {
    has("\t\tp, value = value, p\n\telse\n");
    has("\t\tlocal v = value\n\t\tvalue = callback(p)\n\t\tp = v\n");
}

/// The function does not open inside the brackets.
#[test]
fn a_table_opens_around_a_function_that_does_not_fit_beside_it() {
    has("\tfirst = {\n\t\tinvoke = function(p, p2) return { \"first-\" .. tostring(p2.name), p2.price, p.count } end,\n\t},\n");
}

/// `a > b` is `b < a` for Luau, whichever was written: what is tested stands
/// first, what bounds it second.
#[test]
fn a_comparison_begins_with_what_is_tested() {
    has("\t\tif distance >= data.near and distance < minDistance then\n");
    has("\tif difference > data.MaxAge or data.now() - difference >= p2 then\n");
    has("\t\tlocal weight2 = data.weight(b)\n\t\treturn weight > weight2\n");
}

/// Luau writes the call in place and asks the last argument for as many
/// results as the function has parameters left.
#[test]
fn the_last_argument_of_a_call_put_back_gives_all_that_is_left() {
    has("\tpair(\"near\", data.pair(p)) -- inferred equivalent call\n\tpair(\"far\", data.pair(p2)) -- inferred equivalent call\n");
}

/// Without lines and names (`-O2 -g0`): nobody writes a function for nothing,
/// so one that nothing uses was copied where its code stands. The function made
/// for `__tostring` has a register that is free again behind the constructor
/// below it, and a class that takes from another one is a class.
#[test]
fn a_stripped_script_is_told_by_its_code() {
    let source = luau_lifter::decompile_bytecode(include_bytes!("fixtures/reads_easily_stripped.luaubc"), 1);
    for part in [
        "rate = fn(p, 0, 0.2) }, Account) -- inferred equivalent call\n",
        "\nfunction Account:__tostring()\n\treturn self.owner .. \": \" .. fn(self.balance, 0, self.most) -- inferred equivalent call\n",
        "\nlocal Savings = setmetatable({}, { __index = Account })\n",
    ] {
        assert!(source.contains(part), "no\n{part}\nin\n{source}");
    }
}

/// Luau writes short loops out: the calls in them count as one again, and the
/// numbers are made of the one that counts.
#[test]
fn a_loop_written_out_is_a_loop_without_lines() {
    let source = luau_lifter::decompile_bytecode(include_bytes!("fixtures/reads_easily_stripped.luaubc"), 1);
    for part in [
        "\nlocal function fn2(buf, offset, item: number) -- 1 equivalent call inferred from this helper\n",
        "\n\tfor i = 0, 7 do\n\t\tfn2(buf, i * 4, list[i + 1]) -- inferred equivalent call\n\tend\n",
        "\n\tfor i = 0, 3 do\n\t\tlist2[12 - i] = bit32.extract(list[9], i * 8, 8)\n\tend\n",
    ] {
        assert!(source.contains(part), "no\n{part}\nin\n{source}");
    }
}

/// Both ends of a range are asked of the thing that may lie in it.
#[test]
fn a_range_is_asked_of_one_thing() {
    has("\t\tif p >= item.base and p < item.base + item.size then\n");
    has("p < list[1].base or p >= list[#list].base");
}

/// `floor` gives one value, also as the last argument, whatever it is called.
#[test]
fn a_library_function_in_a_variable_gives_one_value() {
    has("\nlocal floor = math.floor\n");
    has(", floor(start / 4))\n");
}

#[test]
fn what_is_not_equal_is_said_to_differ() {
    has("self.open = start ~= self.start\n");
}

/// Five lines say no more than the one the source has.
#[test]
fn a_choice_on_one_line_of_the_source_stays_there() {
    has(".BackgroundTransparency = if instance:GetAttribute(\"Highlight\") then instance:GetAttribute(\"Shade\") else 1\n");
}
