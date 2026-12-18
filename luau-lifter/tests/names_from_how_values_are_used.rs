//! Names a reader can trust, each from how its value is made or used. About
//! three locals in ten and four parameters in nine of the game corpus had
//! none (`v`, `p`), and some had one that was a guess: every receiver of
//! `:GetDescendants()` was a `folder`, every parameter with a `Position` an
//! `input` (what a third of open sources call such a parameter), and a
//! utility `Module.heal(humanoid, amount)` printed as a method of `Module`
//! because it stores into its first parameter.
//!
//! The accompanying source was compiled with `luau-compile --binary -O1 -g1`.

fn decompile() -> String {
    let bytecode = include_bytes!("fixtures/names_from_how_values_are_used.luaubc");
    luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default())
        .expect("the fixture decompiles")
}

#[test]
fn a_loader_names_what_it_loads() {
    let source = decompile();
    assert!(source.contains("local Maid = load(\"Maid\")"), "{source}");
    assert!(source.contains("local Promise = load(\"package:Promise\")"), "{source}");
}

#[test]
fn a_function_called_on_another_value_is_no_method() {
    let source = decompile();
    assert!(source.contains(".heal(humanoid, health)\n\thumanoid.Health = health\n"), "{source}");
    assert!(!source.contains(":heal("), "{source}");
}

#[test]
fn parameters_take_the_names_of_what_they_are_passed_to() {
    let source = decompile();
    // What `check` passes straight on is what `isDecal` takes.
    assert!(source.contains("local function check(decal)\n\treturn isDecal(decal)\n"), "{source}");
    // A function connected by its name takes the event's parameters.
    assert!(source.contains("local function onInput(input, gameProcessed)\n"), "{source}");
    // The second argument of `:Lerp` is its `alpha`.
    assert!(source.contains(":Lerp(p2.Value, alpha)"), "{source}");
}

#[test]
fn values_are_named_for_how_they_are_made() {
    let source = decompile();
    for line in [
        "local offset = instance.Position - p.Position\n",
        "local cframe = instance.CFrame * CFrame.new(0, 5, 0)\n",
        "local isBasePart = part:IsA(\"BasePart\")\n",
        "local formatted = string.format(\"%d sounds\", #descendants)\n",
        "local parts = string.split(formatted, \" \")\n",
    ] {
        assert!(source.contains(line), "{line}\n{source}");
    }
}

#[test]
fn a_guess_most_sources_do_not_make_names_nothing() {
    let source = decompile();
    // Whatever has descendants is no `folder`, and what has a `Position` no `input`.
    assert!(source.contains("for _, descendant in part:GetDescendants() do"), "{source}");
    assert!(!source.contains("folder"), "{source}");
    assert!(source.contains("local function describe(part, instance, p)\n"), "{source}");
}
