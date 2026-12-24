//! Small functions, their plans, and what the checks say when one thing in a
//! plan is wrong. The numbers are those of `tests/fixtures/wrong_plans.luau`:
//! `lab plans` shows them.

use super::*;
use crate::{deserializer::chunk::Chunk, engine::input::Input, instruction::Word, op_code::OpCode};

const PLANS: &[u8] = include_bytes!("../../../tests/fixtures/wrong_plans.luaubc");
const EXITS: &[u8] = include_bytes!("../../../tests/fixtures/wrong_exits.luaubc");
/// `luau-compile --binary --fflags=false -O1 -g1`
const COPIES: &[u8] = include_bytes!("../../../tests/fixtures/copies_of_a_copy.luaubc");

/// Plans a function, sees that the plan is accepted, and gives what is said to
/// it after the change.
fn said(bytes: &[u8], name: &str, change: impl FnOnce(&Ir, &mut Plan)) -> Result<(), &'static str> {
    let Ok(Input::Program(input)) = Input::read(bytes, 1, Default::default()) else { panic!("a chunk") };
    let chunk = input.chunk;
    let id = named(&chunk, name);
    let program = Program::new(&chunk, 1, false);
    let ir = crate::engine::ssa::build(&program, ProtoId(id as u32), &[], &mut Default::default()).expect("values");
    let mut plan = decide(&program, &ir, Style::Readable, &mut Default::default()).expect("a plan");
    let mut work = Workspace::default();
    assert_eq!(check(&program, &ir, &plan, &mut work), Ok(()), "{name} as planned");
    change(&ir, &mut plan);
    // The storage of an accepted plan is as good as new.
    check(&program, &ir, &plan, &mut work).map_err(|fault| fault.reason)
}

fn named(chunk: &Chunk, name: &str) -> usize {
    let named = |id: &usize| match chunk.functions[*id].function_name {
        0 => name.is_empty() && *id != chunk.main,
        text => chunk.string_table[text - 1] == name.as_bytes(),
    };
    (0..chunk.functions.len()).rev().find(named).expect("a function of this name")
}

fn refused(name: &str, reason: &str, change: impl FnOnce(&Ir, &mut Plan)) {
    assert_eq!(said(PLANS, name, change), Err(reason), "{name}");
}

/// The nth operation of a kind.
fn nth(ir: &Ir, code: OpCode, nth: usize) -> OpId {
    let mut of = ir.ops.iter().enumerate().filter(|(_, op)| op.code == code && op.form != Form::Dead);
    OpId(of.nth(nth).expect("an operation of this kind").0 as u32)
}

fn made(ir: &Ir, op: OpId) -> ValueId {
    ValueId(ir.op(op).writes.start)
}

/// A value with a variable stands at its reader.
fn place(ir: &Ir, plan: &mut Plan, op: OpId) {
    plan.variable[made(ir, op).index()] = VarId::NONE;
    if plan.acts[op.index()] == Act::Store {
        plan.acts[op.index()] = Act::Place;
    }
}

/// What each operand means once the copies marked so are seen through.
fn see_through(ir: &Ir, plan: &mut Plan) {
    let mut of: Vec<_> = (0..ir.values.len() as u32).map(ValueId).collect();
    for (at, op) in ir.ops.iter().enumerate() {
        for read in op.reads.range() {
            plan.reads[read] = of[ir.reads[read].index()];
        }
        if plan.acts[at] == Act::Forward && op.form != Form::Dead {
            of[op.writes.start as usize] = plan.reads[op.reads.start as usize];
        }
    }
}

/// A copy is seen through.
fn forward(ir: &Ir, plan: &mut Plan, op: OpId) {
    place(ir, plan, op);
    plan.acts[op.index()] = Act::Forward;
    see_through(ir, plan);
}

/// One variable for the values of two operations.
fn join(ir: &Ir, plan: &mut Plan, first: OpId, second: OpId) {
    let [into, gone] = [first, second].map(|op| plan.variable[made(ir, op).index()]);
    plan.variable.iter_mut().filter(|var| **var == gone).for_each(|var| *var = into);
}

#[test]
fn what_happens_happens_once_and_in_order() {
    refused("order", "operations in another order", |ir, plan| place(ir, plan, nth(ir, LOP_CALL, 0)));
    refused("dropped", "an operation the program leaves out", |ir, plan| {
        plan.acts[nth(ir, LOP_CALL, 1).index()] = Act::Nothing;
    });
    refused("lazy", "an operation that runs under another condition", |ir, plan| place(ir, plan, nth(ir, LOP_CALL, 0)));
    refused("eager", "an operand that may not run", |ir, plan| place(ir, plan, nth(ir, LOP_CALL, 0)));
    refused("twice", "an operation that runs twice", |ir, plan| place(ir, plan, nth(ir, LOP_CALL, 0)));
    refused("once", "an operation that runs in another loop", |ir, plan| place(ir, plan, nth(ir, LOP_NEWTABLE, 0)));
}

#[test]
fn a_variable_holds_what_is_read() {
    refused("order", "an operand that is another value", |ir, plan| {
        let reads = ir.op(nth(ir, LOP_RETURN, 0)).reads.range();
        plan.reads.swap(reads.start, reads.start + 1);
    });
    // `old` is `x` of the turn before.
    refused("snapshot", "a variable that holds another value where it is read", |ir, plan| {
        forward(ir, plan, nth(ir, LOP_MOVE, 3));
    });
    // It is `x` of before the loop.
    refused("outside", "a variable that holds another value where it is read", |ir, plan| {
        forward(ir, plan, nth(ir, LOP_MOVE, 1));
    });
    // Right in the first turn, but not in the second.
    refused("mixed", "a variable that a turn of a loop leaves with another value", |ir, plan| {
        join(ir, plan, nth(ir, LOP_CALL, 0), nth(ir, LOP_CALL, 2));
    });
    refused("turn", "a variable that a turn of a loop leaves with another value", |ir, plan| {
        let last = nth(ir, LOP_MOVE, 3);
        plan.variable[made(ir, last).index()] = VarId(plan.vars.len() as u32);
        plan.vars.push(Var { home: Home::At(last), ..plan.vars[1] });
    });
    refused("returned", "a variable that does not get its value on every way", |ir, plan| {
        let stored = made(ir, nth(ir, LOP_MOVE, 1));
        plan.variable[stored.index()] = VarId(plan.vars.len() as u32);
        plan.vars.push(Var { home: Home::At(nth(ir, LOP_MOVE, 1)), ..plan.vars[1] });
    });
    refused("scope", "a variable that is read where it is not in scope", |ir, plan| {
        let first = nth(ir, LOP_CALL, 0);
        plan.scopes.push(Scope { first, last: first });
    });
    // `do local a = f() end return if a < b then 1 else a`: the blocks of the
    // choice stand above its reader.
    refused("lesser", "a variable that is read where it is not in scope", |ir, plan| {
        plan.scopes.push(Scope { first: nth(ir, LOP_CALL, 0), last: nth(ir, LOP_LOADN, 0) });
    });
    refused("returned", "a parameter that is declared elsewhere", |ir, plan| {
        plan.vars[plan.variable[1].index()].home = Home::At(nth(ir, LOP_CALL, 0));
    });
}

#[test]
fn closures_share_what_they_shared() {
    // The closure would see `b`.
    refused("taken", "a store into a variable a closure has taken", |ir, plan| {
        join(ir, plan, nth(ir, LOP_CALL, 0), nth(ir, LOP_CALL, 2));
    });
    // One `n` for all turns, but Luau makes a cell for each, and uses its
    // register for something else in between.
    refused("cell", "another value in the register of a variable closures share", |ir, plan| {
        let var = plan.variable[made(ir, nth(ir, LOP_CALL, 0)).index()];
        plan.vars[var.index()].home = Home::Before(nth(ir, LOP_FORNPREP, 0));
    });
    // `old` is `n` before the call that may change it.
    // `local n` without its zero, which the cell has.
    refused("shared", "a variable that holds another value where it is read", |ir, plan| {
        plan.acts[nth(ir, LOP_LOADN, 0).index()] = Act::Nothing;
        let var = plan.variable[made(ir, nth(ir, LOP_LOADN, 0)).index()];
        plan.vars[var.index()].home = Home::Before(nth(ir, LOP_MOVE, 0));
    });
    refused("shared", "something read after it may have changed", |ir, plan| forward(ir, plan, nth(ir, LOP_MOVE, 1)));
    refused("shared", "a variable closures share without a mark", |ir, plan| {
        let var = plan.variable[made(ir, nth(ir, LOP_LOADN, 0)).index()];
        plan.vars[var.index()].shared = false;
    });
    refused("taken", "a function that takes what is no variable", |ir, plan| place(ir, plan, nth(ir, LOP_CALL, 0)));
}

/// `first` and `second` are `state`, which is what `count` was once: the plan
/// may read `state` for them, but not for what `count` is behind `bump()`.
#[test]
fn a_copy_of_what_closures_share_is_a_value_of_its_own() {
    for name in ["resume", "tally"] {
        assert_eq!(said(COPIES, name, |_, _| ()), Ok(()), "{name}");
        let later = |ir: &Ir, plan: &mut Plan| {
            let shared =
                |value: ValueId| plan.vars.get(plan.variable[value.index()].index()).is_some_and(|var| var.shared);
            let copies = |&op: &OpId| ir.op(op).code == LOP_MOVE && shared(ir.operands(op)[0]);
            let of: Vec<_> = (0..ir.ops.len() as u32).map(OpId).filter(copies).collect();
            let [state, now] = of[..] else { panic!("two reads of `count`") };
            plan.acts[now.index()] = Act::Nothing;
            plan.variable[made(ir, now).index()] = plan.variable[made(ir, state).index()];
            see_through(ir, plan);
        };
        let wrong = "a variable that holds another value where it is read";
        assert_eq!(said(COPIES, name, later), Err(wrong), "{name}");
    }
}

/// Bytecode no compiler makes. No plan can say it, so the fault is found in any.
#[test]
fn a_shared_register_is_its_own_until_it_is_closed() {
    let changed = |name, pc: usize, change: Word| {
        let Ok(Input::Program(input)) = Input::read(PLANS, 1, Default::default()) else { panic!("a chunk") };
        let mut chunk = input.chunk;
        let id = named(&chunk, name);
        chunk.functions[id].instructions[pc] = change;
        let program = Program::new(&chunk, 1, false);
        let ir = crate::engine::ssa::build(&program, ProtoId(id as u32), &[], &mut Default::default()).expect("values");
        let plan = decide(&program, &ir, Style::Readable, &mut Default::default()).expect("a plan");
        check(&program, &ir, &plan, &mut Workspace::default()).map_err(|fault| fault.reason)
    };
    let word = |op_code, a, b| Word::bc(op_code, a, b, 0);
    assert_eq!(changed("shared", 12, word(LOP_NOP, 0, 0)), Err("a variable closures share that is not closed"));
    // It shares the register it is in, which is one of those of the function
    // it is handed to.
    assert_eq!(changed("cell", 10, word(LOP_CAPTURE, 1, 6)), Err("a variable closures share where a function runs"));
}

#[test]
fn a_closure_on_a_way_out_is_not_there_the_next_turn() {
    // So nobody sees `a = 5`, and the plan can do without it.
    let leaves_out = |ir: &Ir, plan: &mut Plan| {
        let five = nth(ir, LOP_LOADN, 1);
        plan.variable[made(ir, five).index()] = VarId::NONE;
        plan.acts[five.index()] = Act::Place;
    };
    assert_eq!(said(PLANS, "leaving", leaves_out), Ok(()));
}

#[test]
fn control_goes_where_it_went() {
    let last = |plan: &Plan| NodeId(plan.nodes.len() as u32 - 1);
    refused("both", "a test that asks for another operand", |_, plan| {
        let Node::And(a, b) = plan.nodes[last(plan).index()] else { panic!("an `and`") };
        *plan.nodes.last_mut().expect("it") = Node::Or(a, b);
    });
    refused("arms", "a jump to another place", |_, plan| {
        let End::If { test, .. } = &mut plan.ends[0] else { panic!("an `if`") };
        plan.nodes.push(Node::Not(*test));
        *test = NodeId(plan.nodes.len() as u32 - 1);
    });
    refused("arms", "a jump to another place", |_, plan| {
        let End::If { split, after, .. } = &mut plan.ends[0] else { panic!("an `if`") };
        *after = *split;
    });
    refused("leave", "a jump to another place", |_, plan| {
        let End::Leave { how, .. } = &mut plan.ends[1] else { panic!("a `break`") };
        *how = Leave::Continue;
    });
    refused("lasting", "a condition of no loop", |_, plan| plan.loops[0].kind = LoopKind::Forever);
    refused("lasting", "a condition of no loop", |_, plan| plan.loops.clear());
    refused("lasting", "a test the program does not have", |_, plan| plan.ends[1] = End::Next);
    refused("lasting", "a statement in the condition of a loop", |ir, plan| {
        let asked = nth(ir, LOP_CALL, 0);
        plan.acts[asked.index()] = Act::Store;
        plan.variable[made(ir, asked).index()] = VarId(plan.vars.len() as u32);
        plan.vars.push(Var { home: Home::At(asked), ..plan.vars[0] });
    });
}

#[test]
fn a_chosen_value_is_the_one_of_its_way() {
    refused("pick", "a jump inside an expression", |_, plan| {
        let node = plan.nodes.last_mut().expect("a choice");
        let Node::Select(test, a, b) = *node else { panic!("a choice") };
        *node = Node::Select(test, b, a);
    });
    refused("pick", "a chosen value that is another one", |_, plan| {
        for node in &mut plan.nodes {
            if let Node::Value { value, .. } = node {
                *value = ValueId(3);
            }
        }
    });
    refused("pick", "a choice that is not written where it begins", |_, plan| plan.ends[0] = End::Operand);
}

#[test]
fn a_literal_has_its_entries_in_order() {
    refused("fields", "a literal with its entries in another order", |_, plan| plan.entries.swap(0, 1));
    refused("fields", "an operation the program leaves out", |_, plan| {
        plan.literals[0].entries.start += 1;
    });
    // `{ f(), x = 1 }` has one value of `f`.
    refused("open", "open results in the middle of a table", |ir, plan| {
        let store = nth(ir, LOP_SETTABLEKS, 0);
        plan.entries.push(store);
        plan.literals[0].entries.end += 1;
        plan.literals[0].last = store;
        plan.acts[store.index()] = Act::Entry(LiteralId(0));
        let var = plan.variable[made(ir, nth(ir, LOP_NEWTABLE, 0)).index()];
        plan.vars[var.index()].home = Home::At(store);
    });
}

#[test]
fn items_behind_a_statement_are_stores() {
    // `local t = {}  t[1] = f()` for `{ (f()) }`, and all results item by item.
    let apart = |ir: &Ir, plan: &mut Plan| {
        let table = nth(ir, LOP_NEWTABLE, 0);
        plan.acts[nth(ir, LOP_SETLIST, 0).index()] = Act::Statement;
        plan.literals[0].entries.end = plan.literals[0].entries.start;
        plan.literals[0].last = table;
        let var = plan.variable[made(ir, table).index()];
        plan.vars[var.index()].home = Home::At(table);
    };
    assert_eq!(said(PLANS, "listed", apart), Ok(()));
    assert_eq!(said(PLANS, "open", apart), Ok(()));
}

/// `a, b = b, a` as one statement, whatever the planner makes of it.
fn swapped(ir: &Ir, plan: &mut Plan) {
    let [first, second] = [nth(ir, LOP_MOVE, 1), nth(ir, LOP_MOVE, 2)];
    plan.multiples = vec![Multiple { stores: Span::between(0, 2), call: OpId::NONE }];
    plan.stores = vec![first, second];
    plan.acts[nth(ir, LOP_MOVE, 0).index()] = Act::Forward;
    plan.acts[first.index()] = Act::Nothing;
    plan.acts[second.index()] = Act::Multiple(0);
    plan.variable[made(ir, first).index()] = plan.variable[1];
    plan.variable[made(ir, second).index()] = plan.variable[0];
    see_through(ir, plan);
}

#[test]
fn several_targets_take_their_values_first() {
    assert_eq!(said(PLANS, "swap", swapped), Ok(()));
    // `a = b  b = a`
    refused("swap", "a variable that holds another value where it is read", |ir, plan| {
        swapped(ir, plan);
        plan.acts[nth(ir, LOP_MOVE, 1).index()] = Act::Store;
        plan.acts[nth(ir, LOP_MOVE, 2).index()] = Act::Store;
    });
    // `b, a = a, b`: all values are there before the first store.
    let turned = |ir: &Ir, plan: &mut Plan| {
        swapped(ir, plan);
        plan.stores.swap(0, 1);
    };
    assert_eq!(said(PLANS, "swap", turned), Ok(()));
    refused("swap", "one variable for two results of a call", |ir, plan| {
        swapped(ir, plan);
        plan.variable[made(ir, nth(ir, LOP_MOVE, 1)).index()] = plan.variable[0];
    });
    // `t[f()] += g()`: the key once.
    refused("grown", "no compound assignment", |ir, plan| {
        let store = nth(ir, LOP_SETTABLE, 0);
        plan.acts[store.index()] = Act::Compound { read: nth(ir, LOP_ADD, 0) };
    });
    // `t += 1` for `t[k] += 1`: the old value has the name of the table.
    refused("grown", "no compound assignment", |ir, plan| {
        let old = ir.operands(nth(ir, LOP_ADD, 0))[0];
        plan.variable[old.index()] = plan.variable[0];
    });
}

#[test]
fn a_jump_past_code_skips_it() {
    let exits = |reason, change: fn(&Ir, &mut Plan)| assert_eq!(said(EXITS, "", change), Err(reason));
    exits("a jump to another place", |_, plan| plan.ends[2] = End::Leave { how: Leave::Break, test: NodeId::NONE });
    exits("a jump to another place", |_, plan| plan.tails[0].tail.0 += 1);
    exits("a flag that is another variable too", |_, plan| {
        let How::Flag(flag) = &mut plan.tails[0].how else { panic!("a flag") };
        *flag = plan.variable[0];
    });
}

#[test]
fn a_function_has_two_hundred_names() {
    refused("many", "more variables at once than a function can have", |ir, plan| {
        for at in 0..ir.ops.len() {
            if ir.ops[at].code == LOP_CALL && plan.acts[at] == Act::Place {
                plan.acts[at] = Act::Store;
                plan.variable[ir.ops[at].writes.start as usize] = VarId(plan.vars.len() as u32);
                plan.vars.push(Var { home: Home::At(OpId(at as u32)), ..plan.vars[0] });
            }
        }
    });
}

#[test]
fn an_above_declaration_stays_in_scope_past_its_do_block() {
    assert_eq!(
        said(PLANS, "scope", |ir, plan| {
            let first = nth(ir, LOP_CALL, 0);
            let var = plan.variable[made(ir, first).index()];
            plan.scopes.push(Scope { first, last: first });
            plan.vars[var.index()].home = Home::Above(first);
        }),
        Ok(())
    );
}

#[test]
fn a_moved_table_filled_by_setlist_is_only_allowed_without_escape() {
    let run = |escape_into_call: bool| -> Result<(), &'static str> {
        let Ok(Input::Program(input)) = Input::read(PLANS, 1, Default::default()) else { panic!("a chunk") };
        let mut chunk = input.chunk;
        let id = named(&chunk, "listed");
        let func = &mut chunk.functions[id];
        // r0 = f (param), r1 = {}, r2 = MOVE r1 (alias below call base r3),
        // r3 = f(1) or f(r2), SETLIST r2, r3, 1, RETURN r2.
        let arg = if escape_into_call {
            Word::bc(LOP_MOVE, 4, 2, 0)
        } else {
            Word::ad(LOP_LOADN, 4, 1)
        };
        func.max_stack_size = 5;
        func.num_parameters = 1;
        func.instructions = vec![
            Word::bc(LOP_NEWTABLE, 1, 0, 0).with_aux(0),
            Word::NOP,
            Word::bc(LOP_MOVE, 2, 1, 0),
            Word::bc(LOP_MOVE, 3, 0, 0),
            arg,
            Word::bc(LOP_CALL, 3, 2, 2),
            Word::bc(LOP_SETLIST, 2, 3, 2).with_aux(1),
            Word::NOP,
            Word::bc(LOP_RETURN, 2, 2, 0),
        ];
        func.lines = None;
        func.type_info = None;
        func.debug_locals.clear();

        let program = Program::new(&chunk, 1, false);
        let ir = crate::engine::ssa::build(&program, ProtoId(id as u32), &[], &mut Default::default()).expect("values");
        let mut plan = decide(&program, &ir, Style::Readable, &mut Default::default()).expect("a plan");
        let setlist = nth(&ir, LOP_SETLIST, 0);
        plan.acts[setlist.index()] = Act::Statement;
        if let Some(lit) = plan.literals.first_mut() {
            let nt = nth(&ir, LOP_NEWTABLE, 0);
            lit.entries.end = lit.entries.start;
            lit.last = nt;
            let var = plan.variable[made(&ir, nt).index()];
            if var.known() {
                plan.vars[var.index()].home = Home::At(nt);
            }
        }
        check(&program, &ir, &plan, &mut Workspace::default()).map_err(|fault| fault.reason)
    };
    assert_eq!(run(false), Ok(()));
    assert_eq!(run(true), Err("an operation that is no statement"));
}
