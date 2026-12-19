//! Names a later store gives, and names of what a script loads by its own
//! loader. One game of the corpus loads every module through a `Require` it
//! makes itself, and 4,954 of its locals read `Require2`, `Require10`: the
//! name of the loader, numbered. They now read as `require` would name them.
//!
//! The accompanying source was compiled with `luau-compile --binary -O1 -g1`.

fn decompile() -> String {
    let bytecode = include_bytes!("fixtures/names_from_later_stores.luaubc");
    luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default())
        .expect("the fixture decompiles")
}

#[test]
fn a_loader_the_script_made_names_what_it_loads() {
    let source = decompile();
    assert!(source.contains("local Packs = Require(ReplicatedStorage.Shared.Packs)\n"), "{source}");
    // Unused, it is still an import of the header.
    assert!(source.contains("local DeepCopy = Require(ReplicatedStorage.Shared.DeepCopy)\n"), "{source}");
    assert!(source.contains("local ReplionUtils = Require(\"@game/ReplicatedStorage/Shared/ReplionUtils\")\n"), "{source}");
    assert!(!source.contains("Require2"), "{source}");
}

#[test]
fn what_is_asked_for_by_the_name_data_is_the_data() {
    let source = decompile();
    assert!(source.contains("local data = Packs.Client:WaitReplion(\"Data\")\n"), "{source}");
}

#[test]
fn a_later_store_names_a_local_that_starts_as_a_literal() {
    let source = decompile();
    // The fallback of an entry looked up by a computed key names both stores.
    assert!(source.contains("\tlocal icon = p.Icon\n"), "{source}");
    assert!(source.contains("\t\ticon = p[\"Icon\" .. i] or p.Icon\n"), "{source}");
    // One call names it: the literals it is stored otherwise name nothing.
    assert!(source.contains("\tlocal abilityCooldown = 2\n"), "{source}");
    assert!(source.contains("\t\tabilityCooldown = 0.5\n"), "{source}");
}

#[test]
fn a_local_nothing_names_stored_too_leaves_no_name() {
    let source = decompile();
    // `head` would name what may as well be the fallback.
    assert!(!source.contains("head"), "{source}");
}

#[test]
fn a_value_kept_within_bounds_keeps_its_name() {
    let source = decompile();
    assert!(source.contains("\tlocal shapePartial = math.clamp(p3.ShapePartial or 0, 0, 1)\n"), "{source}");
    // With no name of its own, it is the clamped one.
    assert!(source.contains("\tlocal clamped = math.clamp(p / p2, 0, 1)\n"), "{source}");
}

#[test]
fn a_local_always_stored_from_one_list_is_one_of_its_elements() {
    let source = decompile();
    assert!(source.contains("\tlocal part = parts[#parts]\n"), "{source}");
    assert!(source.contains("\t\tpart = parts[#parts]\n"), "{source}");
}
