//! Names for the locals a script keeps its state in. A local that starts as
//! `false`, `0` or `""` and is stored again later had no name (`v3`): the
//! literal it starts from counted as a value that names nothing, which
//! outvoted every later store. About one generic local in ten of the game
//! corpus is such a cell. They are now named from what is stored and where:
//! a flag a search sets before `break`, a flag the handler of an event sets,
//! what a comparison keeps of a value for next time, the text a loop builds,
//! the time frames add up to.
//!
//! A name the bytecode gives a function is a fact. A local whose name is a
//! guess (`local clone = stand:Clone()`) took it first and the function
//! printed as `clone2`; the guess now gives way.
//!
//! The accompanying source was compiled with `luau-compile --binary -O1 -g1`.

fn decompile() -> String {
    let bytecode = include_bytes!("fixtures/names_of_state_variables.luaubc");
    luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default())
        .expect("the fixture decompiles")
}

#[test]
fn a_search_names_its_flag_and_what_it_found() {
    let source = decompile();
    assert!(source.contains("\tlocal found = false\n"), "{source}");
    assert!(source.contains("\t\t\tfound = true\n\t\t\tbreak\n"), "{source}");
    // What `findQuest` returns is the quest.
    assert!(source.contains("\t\t\tquest = item\n\t\t\tbreak\n"), "{source}");
}

#[test]
fn a_flag_takes_the_name_of_what_is_stored_in_it() {
    let source = decompile();
    // `false` is only where it starts.
    assert!(source.contains("\tlocal visible = false\n"), "{source}");
    assert!(source.contains("\t\tvisible = Details.Visible\n"), "{source}");
    // Set by the handler of `Stopped`, and by nothing else.
    assert!(source.contains("\tlocal stopped = false\n\tp.Stopped:Once(function()\n\t\tstopped = true\n"), "{source}");
}

#[test]
fn a_value_kept_for_the_next_comparison_is_the_last_one() {
    let source = decompile();
    assert!(source.contains("local lastSpeed = 1\n"), "{source}");
    assert!(source.contains("\tif speed ~= lastSpeed then\n\t\tlastSpeed = speed\n"), "{source}");
}

#[test]
fn clocks_and_sums_say_what_they_measure() {
    let source = decompile();
    // Read once: when it started.
    assert!(source.contains("\tlocal startTime = time()\n"), "{source}");
    assert!(source.contains("local elapsed = time() - startTime\n"), "{source}");
    // Only frames' `dt` are added: the time gone by.
    assert!(source.contains("local elapsed = 0\nRunService.Heartbeat:Connect(function(dt)\n\telapsed += dt\n"), "{source}");
    assert!(source.contains("\tlocal text = \"\"\n"), "{source}");
    assert!(source.contains("\t\ttext ..= item.Name\n"), "{source}");
}

#[test]
fn a_function_named_for_what_it_gets_names_what_it_returns() {
    let source = decompile();
    // A cache outside the function, returned with a default.
    assert!(source.contains("local rank\nlocal function getRank("), "{source}");
    assert!(source.contains("\treturn rank or 0\n"), "{source}");
    assert!(source.contains("\tlocal sortedTiers = {}\n"), "{source}");
}

#[test]
fn several_results_take_the_names_the_api_gives_them() {
    let source = decompile();
    for line in [
        "\tlocal rx, ry, rz = cframe:ToOrientation()\n",
        "\tlocal hue, saturation, value = p:ToHSV()\n",
        "\tlocal viewportPoint, onScreen = object:WorldToViewportPoint(instance.Position)\n",
        "\tlocal start, finish = string.find(text, \"a\")\n",
        "\tlocal replaced, count = string.gsub(text, \"a\", \"b\")\n",
        "\tlocal whole, fraction = math.modf(rx)\n",
    ] {
        assert!(source.contains(line), "{line}\n{source}");
    }
}

#[test]
fn a_function_keeps_the_name_the_bytecode_gives_it() {
    let source = decompile();
    assert!(source.contains("\tlocal function clone(instance2)\n"), "{source}");
    assert!(source.contains("\treturn clone(instance.Base), clone(instance.Top)\n"), "{source}");
    assert!(!source.contains("local function clone2"), "{source}");
}
