//! How vector constants print: in place, as the constructor the library of the
//! chunk has. Sources, compiled with Luau c2ec0d4e5ca5 at
//! `--binary -O2 -g1`:
//!
//! vector_spelling_proof (`--vector-lib=Vector3 --vector-ctor=new`): the
//! FASTCALL of the vector builtin in `offset` falls back to `Vector3.new`,
//! which says how Luau was asked to compile it, not that every VM has it.
//!     local function offset(x) return Vector3.new(x, 1, 2) end
//!     local base = Vector3.new(4, 1, 2)
//!     local down = -Vector3.new(0, 10, 0)
//!     local vector = offset(3)
//!     print(base, down, vector)
//!
//! vector_spelling_roblox (same options, opcodes then encoded as a Roblox
//! client encodes them, op * 227): no call proves the constructor, the
//! encoding does.
//!     local base = Vector3.new(4, 1, 2)
//!     local down = -Vector3.new(0, 10, 0)
//!     print(base, down)
//!
//! vector_spelling_names (same options, and encoded as well):
//!     local function above(at) return workspace:Raycast(at + Vector3.new(0, 2, 0), Vector3.new(0, -8, 0)) end
//!     return above
//!
//! vector_spelling_inline (no vector options):
//!     local base = vector.create(4, 1, 2)
//!     local function lift(v) return v + vector.create(0, 0.5, 0) end
//!     print(lift(base))
//!
//! vector_single_constant (`--fflags=false --vector-lib=vector --vector-ctor=create`):
//!     return vector.create(1, 2, 3)

const PROOF: &[u8] = include_bytes!("fixtures/vector_spelling_proof.luaubc");
const ROBLOX: &[u8] = include_bytes!("fixtures/vector_spelling_roblox.luaubc");
const INLINE: &[u8] = include_bytes!("fixtures/vector_spelling_inline.luaubc");

fn decompile(bytecode: &[u8], key: u8) -> String {
    luau_lifter::try_decompile_bytecode_with_options(bytecode, key, None, Default::default())
        .expect("decompiles")
}

#[test]
fn a_vector3_new_call_says_nothing_of_the_constants() {
    let source = decompile(PROOF, 1);
    assert!(source.contains("return Vector3.new(x, 1, 2)"), "{source}");
    assert!(source.contains("print(vector.create(4, 1, 2), vector.create(-0, -10, -0), vector.create(3, 1, 2))"), "{source}");
    assert!(!source.contains("Vector3.new(4, 1, 2)"), "{source}");
}

#[test]
fn roblox_client_bytecode_spells_constants_as_vector3_new() {
    let source = decompile(ROBLOX, 203);
    assert!(source.contains("print(Vector3.new(4, 1, 2), -Vector3.new(0, 10, 0))"), "{source}");
    assert!(!source.contains("vector.create"), "{source}");
}

/// `vector` is a library, but nothing says that word here.
#[test]
fn a_variable_may_be_called_vector_beside_a_vector3() {
    let source = decompile(include_bytes!("fixtures/vector_spelling_names.luaubc"), 203);
    assert!(source.contains("local function above(vector): RaycastResult?\n"), "{source}");
    assert!(source.contains("(vector + Vector3.new(0, 2, 0), Vector3.new(0, -8, 0)"), "{source}");
}

/// The constructor every host has, where the constant is read. No local of its
/// own stands above the program.
#[test]
fn other_chunks_spell_constants_as_vector_create() {
    let single = include_bytes!("fixtures/vector_single_constant.luaubc");
    for (bytecode, expected) in [
        (INLINE, " + vector.create(0, 0.5, 0)\n"),
        (INLINE, "print(vector.create(4, 1.5, 2))"),
        (single.as_slice(), "return vector.create(1, 2, 3)"),
    ] {
        let (source, trace, _) = crate::reports::traced(luau_lifter::Request::new(bytecode, 1));
        assert!(source.contains(expected) && !source.contains("Vector3"), "{source}");
        assert_eq!(trace["summary"]["introduced"], 0);
    }
}
