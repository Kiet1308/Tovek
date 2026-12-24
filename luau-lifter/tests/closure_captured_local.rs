//! A variable that closures share is one variable from its declaration on,
//! also where that only says nil, and is read when it is read.
//!
//! The first fixture is the `-O2 -g0` bytecode of:
//! ```luau
//! local UIS = game:GetService("UserInputService")
//! local conn
//! local conn2
//! if script.Parent then
//!     conn = UIS.InputEnded:Connect(function(i)
//!         if i.UserInputType == Enum.UserInputType.MouseButton1 then
//!             conn:Disconnect(); conn2:Disconnect()
//!         end
//!     end)
//!     conn2 = UIS.InputChanged:Connect(function(i)
//!         if i.UserInputType == Enum.UserInputType.MouseMovement then
//!             conn:Disconnect(); conn2:Disconnect()
//!         end
//!     end)
//! end
//! ```

const BYTECODE: &[u8] = include_bytes!("fixtures/closure_captured_nil_init.luaubc");

#[test]
fn closure_captured_nil_init_is_one_variable() {
    let out = luau_lifter::decompile_bytecode(BYTECODE, 1);

    // The defining symptom: a captured connection whose result has no surviving
    // reader was emitted as a throwaway `local _ = …`.
    assert!(
        !out.contains("local _ ="),
        "regressed: reader-less captured write collapsed to `local _ =`\n{out}"
    );

    // Both connections must be declared once and then plain-assigned (not
    // re-declared with a fresh `local`), and the closures must reference the
    // assigned cell.
    assert!(
        out.contains("\tinputEndedConnection = "),
        "missing plain assignment for inputEndedConnection:\n{out}"
    );
    assert!(
        out.contains("\tinputChangedConnection = "),
        "missing plain assignment for inputChangedConnection:\n{out}"
    );
    assert!(
        out.contains("inputEndedConnection:Disconnect()") && out.contains("inputChangedConnection:Disconnect()"),
        "closures must reference the assigned connections, not dead nil locals:\n{out}"
    );

    // There must be no leftover dead `nil` handle that a closure then disconnects
    // (the pre-fix output declared `local v = nil` / `local v2 = nil` and called
    // `v:Disconnect()` on them).
    assert!(
        !out.contains("v:Disconnect()") && !out.contains("v2:Disconnect()"),
        "a closure still disconnects a dead nil local:\n{out}"
    );
}

/// `rebuild` makes another table each time, so a loop beside it may not count
/// one that was there before. `-O2 -g0` of the source beside it.
#[test]
fn a_table_made_anew_in_a_closure_is_read_where_it_is_used() {
    let out = luau_lifter::decompile_bytecode(include_bytes!("fixtures/nested_loop_upvalue_rebind.luaubc"), 1);
    assert!(out.contains("\n\t\tfn(getFloors())\n\n\t\tfor i = 1, #list do\n\t\t\tprint(list[i])\n"), "{out}");
    assert!(!out.contains(" = list\n"), "{out}");
}

/// `closure_in_a_chosen_arm`: the register of the variable is written in the arm
/// where the closure is not made.
#[test]
fn a_closure_shares_a_variable_only_on_its_way() {
    let bytecode = include_bytes!("fixtures/closure_in_a_chosen_arm.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    assert!(source.contains("\t\tthen (function()\n\t\t\tv = limit\n\t\tend)(p)\n\t\telse nil\n\ttake(v2)\n"), "{source}");
}

/// `captured_target_stored_early`: what runs behind such a target gets a name first.
/// Where nothing runs, a swap is one statement.
#[test]
fn a_captured_target_waits_for_no_call() {
    let bytecode = include_bytes!("fixtures/captured_target_stored_early.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    assert!(source.contains("\t\t\tlocal difference = i - fn(v)\n\t\t\tp, v = v, difference\n"), "{source}");
    assert!(source.contains("\tp, p2, p3 = p2, p3, p\n\tfn()\n\tp2, p = p, p2\n"), "{source}");
}

/// `zero_beside_a_minus_zero`: which literal was the variable a function takes.
#[test]
fn zero_is_not_the_minus_zero_a_closure_takes() {
    let bytecode = include_bytes!("fixtures/zero_beside_a_minus_zero.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    assert!(source.contains("\t\tprint(n, 0, b)\n\t\treturn v\n"), "{source}");
}

/// `one_copy_twice_in_a_table`: `{ a, a }` leads twice to the one copy that has to
/// stand above the call.
#[test]
fn a_copy_read_twice_in_a_table_gets_its_name() {
    let bytecode = include_bytes!("fixtures/one_copy_twice_in_a_table.luaubc");
    let source = luau_lifter::try_decompile_bytecode_with_options(bytecode, 1, None, Default::default()).unwrap();
    assert!(source.contains("\tlocal v = p\n\ttake(p, { v, v })\n"), "{source}");
}
