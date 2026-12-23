use super::*;
use crate::{deserializer::chunk::Chunk, engine::input::Input};

/// `tests/fixtures/ssa_shapes.luau` at -O1 -g1.
const SHAPES: &[u8] = include_bytes!("../../../tests/fixtures/ssa_shapes.luaubc");
/// `tests/fixtures/ssa_ranges.luau`, a native module, at -O1 -g2.
const RANGES: &[u8] = include_bytes!("../../../tests/fixtures/ssa_ranges.luaubc");

fn read(bytes: &[u8]) -> Chunk<'_> {
    match Input::read(bytes, 1, Default::default()) {
        Ok(Input::Program(program)) => program.into_chunk(),
        _ => panic!("no program"),
    }
}

/// Build the function called so, compare it with the oracle and look at it.
fn see(chunk: &Chunk<'_>, name: &str, look: impl FnOnce(&Ir<'_>)) {
    let program = Program::new(chunk, 1, false);
    let named = |id: &u32| program.name(ProtoId(*id)) == Some(name.as_bytes());
    let id = ProtoId((0..program.protos.len() as u32).find(named).expect("a function of this name"));
    let ir = build(&program, id, &[], &mut Workspace::default()).expect("it can be built");
    oracle::check(&ir, program.function(id)).unwrap();
    look(&ir);
}

fn bc(op_code: OpCode, a: u8, b: u8, c: u8) -> Instruction {
    Instruction::BC { op_code, a, b, c, aux: 0 }
}

fn ad(op_code: OpCode, a: u8, d: i16) -> Instruction {
    Instruction::AD { op_code, a, d, aux: 0 }
}

/// The word behind an operation that has one.
fn aux(word: Instruction, aux: u32) -> [Instruction; 2] {
    let word = match word {
        Instruction::BC { op_code, a, b, c, .. } => Instruction::BC { op_code, a, b, c, aux },
        Instruction::AD { op_code, a, d, .. } => Instruction::AD { op_code, a, d, aux },
        other => other,
    };
    [word, bc(LOP_NOP, 0, 0, 0)]
}

fn program_of(parameters: u8, instructions: Vec<Instruction>, constants: Vec<Constant>) -> Chunk<'static> {
    Chunk {
        version: 9,
        string_table: vec![b"math", b"max"],
        functions: vec![Function {
            max_stack_size: 12,
            num_parameters: parameters,
            num_upvalues: 0,
            is_vararg: false,
            flags: 0,
            instructions,
            constants,
            functions: Vec::new(),
            line_defined: 0,
            function_name: 0,
            line_gap_log2: None,
            line_info_delta: None,
            abs_line_info_delta: None,
            has_debug_info: false,
            debug_locals: Vec::new(),
            debug_upvalue_name_indices: Vec::new(),
            type_info: None,
        }],
        main: 0,
        userdata_type_names: Vec::new(),
    }
}

fn check(chunk: &Chunk<'_>, look: impl FnOnce(&Ir<'_>)) -> Result<(), &'static str> {
    let program = Program::new(chunk, 1, false);
    let ir = build(&program, ProtoId(0), &[], &mut Workspace::default()).map_err(|fault| fault.reason)?;
    oracle::check(&ir, &chunk.functions[0]).unwrap();
    look(&ir);
    Ok(())
}

fn ops<'x>(ir: &'x Ir<'_>, code: OpCode) -> impl Iterator<Item = OpId> + 'x {
    (0..ir.ops.len() as u32).map(OpId).filter(move |&id| ir.op(id).code == code && ir.op(id).form != Form::Dead)
}

#[test]
fn all_fixtures_agree_with_the_oracle() {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut work = Workspace::default();
    let mut functions = 0;
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|kind| kind != "luaubc") {
            continue;
        }
        let bytes = std::fs::read(&path).unwrap();
        for key in [1, 203] {
            let Ok(Input::Program(program)) = Input::read(&bytes, key, Default::default()) else { continue };
            let chunk = program.into_chunk();
            let program = Program::new(&chunk, key, false);
            for id in (0..chunk.functions.len() as u32).map(ProtoId) {
                // One workspace for all: nothing may stay behind in it.
                let ir = build(&program, id, &[], &mut work).unwrap_or_else(|fault| panic!("{path:?} {id:?} {fault:?}"));
                oracle::check(&ir, program.function(id)).unwrap_or_else(|error| panic!("{path:?} {id:?}: {error}"));
                for at in (0..ir.ops.len() as u32).step_by(7) {
                    let end = OpId((at + 9).min(ir.ops.len() as u32 - 1));
                    let Some(call) = oracle::region(&ir, OpId(at), end) else { continue };
                    let calls = [call];
                    let cut = build(&program, id, &calls, &mut Workspace::default()).unwrap();
                    oracle::compare_region(&ir, &cut, program.function(id)).unwrap_or_else(|error| panic!("{path:?} {id:?}: {error}"));
                }
                work.recycle(ir);
                functions += 1;
            }
        }
    }
    assert!(functions > 1700, "{functions}");
}

/// Any jumps at all, with every register given a value. What is no nest of
/// loops is refused, and only that.
#[test]
fn random_graphs_agree_with_the_oracle_or_have_no_loops_like_luaus() {
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut random = |below: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % below as u64) as usize
    };
    let mut built = 0;
    let mut refused = 0;
    for turn in 0..6_000 {
        let nested = turn % 3 != 0;
        let size = 4 + random(28);
        let mut code = Vec::new();
        // Loops that are nested: where they begin.
        let mut open = Vec::new();
        for at in 0..size {
            let ahead = |random: &mut dyn FnMut(usize) -> usize| random(size - at) as i16;
            let (a, b) = (random(6) as u8, random(6) as u8);
            code.push(match random(12) {
                0..=3 => bc(LOP_MOVE, a, b, 0),
                4 => ad(LOP_LOADN, a, at as i16),
                5 | 6 => ad(LOP_JUMPIF, a, ahead(&mut random)),
                7 => ad(LOP_JUMP, 0, ahead(&mut random)),
                8 if nested => {
                    open.push(at);
                    bc(LOP_ADD, a, b, a)
                }
                9 if nested => match open.pop() {
                    Some(head) => ad(LOP_JUMPBACK, 0, (head as i16) - at as i16 - 1),
                    None => bc(LOP_NOT, a, b, 0),
                },
                8 => ad(LOP_JUMPBACK, 0, -(random(at + 1) as i16) - 1),
                9 => ad(LOP_JUMPIFNOT, a, random(size) as i16 - at as i16 - 1),
                10 => bc(LOP_RETURN, a, 2, 0),
                _ => bc(LOP_RETURN, 0, 1, 0),
            });
        }
        code.push(bc(LOP_RETURN, random(3) as u8, 2, 0));
        let regular = regular(&code);
        match check(&program_of(6, code.clone(), Vec::new()), |_| {}) {
            Ok(()) => built += 1,
            Err(reason) => {
                assert!(!regular, "{reason}: {code:?}");
                refused += 1;
            }
        }
    }
    assert!(built > 2_000 && refused > 600, "{built} {refused}");
}

/// Whether every way back is a JUMPBACK to a word all that leads to it passes,
/// and stays below that word.
fn regular(code: &[Instruction]) -> bool {
    let ways = |at: usize| -> Vec<usize> {
        let to = |d: i16| (at as i64 + 1 + i64::from(d)) as usize;
        match code[at] {
            Instruction::AD { op_code: LOP_JUMP | LOP_JUMPBACK, d, .. } => vec![to(d)],
            Instruction::AD { op_code: LOP_JUMPIF | LOP_JUMPIFNOT, d, .. } => vec![to(d), at + 1],
            Instruction::BC { op_code: LOP_RETURN, .. } => vec![],
            _ => vec![at + 1],
        }
    };
    let mut live = vec![false; code.len()];
    let mut todo = vec![0];
    while let Some(at) = todo.pop() {
        if !std::mem::replace(&mut live[at], true) {
            todo.extend(ways(at));
        }
    }
    (0..code.len()).filter(|&at| live[at]).all(|at| {
        ways(at).into_iter().filter(|&to| to <= at).all(|head| {
            let mut found = vec![false; code.len()];
            let mut todo = vec![at];
            while let Some(of) = todo.pop() {
                if of != head && !std::mem::replace(&mut found[of], true) {
                    todo.extend((0..code.len()).filter(|&from| live[from] && ways(from).contains(&of)));
                }
            }
            let within = |of: usize| found[of] && !(head..=at).contains(&of);
            matches!(code[at], Instruction::AD { op_code: LOP_JUMPBACK, .. }) && !(0..code.len()).any(within)
        })
    })
}

/// The exit of the inner loop is the jump at the end of an arm.
#[test]
fn a_break_goes_behind_its_own_loop() {
    see(&read(SHAPES), "inner_exit", |ir| {
        let test = ops(ir, LOP_JUMPIFEQ).next().unwrap();
        let Form::For { step, .. } = ir.op(ops(ir, LOP_FORGPREP).next().unwrap()).form else { panic!() };
        let behind = BlockId(ir.op(step).block.0 + 1);
        assert_eq!(ir.successors(ir.op(test).block)[0].target, behind);
        // Only a jump: both labels are one place.
        assert_ne!(ir.lands(behind), behind.0);
    });
}

#[test]
fn a_return_nobody_wrote_is_a_jump() {
    let chunk = read(SHAPES);
    see(&chunk, "folded", |ir| {
        // The test at the end of the first arm goes to the end of the arm, not
        // of the function.
        let ready = ops(ir, LOP_JUMPIFNOT).next().unwrap();
        let end = ir.successors(ir.op(ready).block)[0].target;
        assert_eq!(ir.op(ir.end(end)).code, LOP_JUMP);
        assert_eq!(ops(ir, LOP_RETURN).count(), 1);
    });
    see(&chunk, "written", |ir| assert_eq!(ops(ir, LOP_RETURN).count(), 3));
}

#[test]
fn returned_values_meet_only_where_the_source_joined_them() {
    let chunk = read(SHAPES);
    // `result = item break`, and the operands of one `return`.
    for name in ["found", "operands"] {
        see(&chunk, name, |ir| {
            let returned = ops(ir, LOP_RETURN).collect::<Vec<_>>();
            assert_eq!(returned.len(), 1, "{name}");
            assert!(ir.maker(ir.operands(returned[0])[0]).is_none(), "{name}");
        });
    }
    see(&chunk, "chosen", |ir| {
        assert_eq!(ops(ir, LOP_RETURN).count(), 2);
        assert_eq!(ir.joins as usize, ir.values.len());
    });
}

/// Without lines the size of what follows decides.
#[test]
fn a_short_rest_is_an_else_where_no_line_tells() {
    let arm = |rest: usize| {
        let mut code = vec![ad(LOP_JUMPIFNOT, 0, 3)];
        code.extend(aux(bc(LOP_SETTABLEKS, 0, 1, 0), 0));
        code.push(bc(LOP_RETURN, 0, 1, 0));
        (0..rest).for_each(|_| code.extend(aux(bc(LOP_SETTABLEKS, 0, 1, 0), 0)));
        code.push(bc(LOP_RETURN, 0, 1, 0));
        program_of(2, code, vec![Constant::String(1)])
    };
    check(&arm(3), |ir| assert_eq!(ops(ir, LOP_RETURN).count(), 1)).unwrap();
    check(&arm(4), |ir| assert_eq!(ops(ir, LOP_RETURN).count(), 2)).unwrap();
}

#[test]
fn a_loop_at_the_first_word_has_an_entry_above_it() {
    see(&read(SHAPES), "spin", |ir| {
        assert_eq!(ir.op(OpId(0)).form, Form::Dead);
        let [first] = ir.successors(BlockId(0)) else { panic!() };
        assert_eq!(first.kind, EdgeKind::Next);
        assert_eq!(ir.entries(first.target).len(), 2);
        assert_eq!(ir.joins(first.target).count(), 1);
    });
}

/// The next trip makes the variables again, so what the body stores in one is
/// no value of the next trip, and a sum is a number all the way.
#[test]
fn loops_join_what_they_carry_and_nothing_else() {
    see(&read(SHAPES), "numbers", |ir| {
        let head = ir.successors(BlockId(0))[1].target;
        let joins: Vec<_> = ir.joins(head).collect();
        let [sum, text] = joins[..] else { panic!("{joins:?}") };
        // One is a number until the first trip has made it a string.
        assert_eq!((ir.value(sum).kind, ir.value(text).kind), (Kind::Number, Kind::Unknown));
        assert_eq!(ir.op(ops(ir, LOP_CONCAT).next().unwrap()).effect, Effect::Dynamic);
        let [counted, text] = ir.operands(ops(ir, LOP_RETURN).next().unwrap())[..] else { panic!() };
        assert_eq!((ir.value(counted).kind, ir.value(text).kind), (Kind::Number, Kind::Unknown));
        let adds = ops(ir, LOP_ADDK).next().unwrap();
        assert_eq!(ir.op(adds).effect, Effect::Pure);
    });
}

/// Two loops begin at one word, and the inner one steps through the variable of
/// the outer: the outer brings a new one.
#[test]
fn a_loop_at_the_start_of_another_meets_the_new_variable() {
    see(&read(SHAPES), "chains", |ir| {
        let header = ir.op(ops(ir, LOP_FORGPREP).next().unwrap());
        let item = ValueId(header.writes.start + 1);
        let head = ir.successors(header.block)[1].target;
        let [join] = ir.joins(head).collect::<Vec<_>>()[..] else { panic!() };
        // From the header, round the inner loop, from the step.
        let [first, next, again] = ir.inputs(join)[..] else { panic!() };
        assert_eq!((first, again), (item, item));
        assert_ne!(next, item);
    });
}

fn call(start: u32, end: u32, arguments: Vec<Place>, results: Vec<Reg>) -> [Restored; 1] {
    let (start, end) = (Pc(start), Pc(end));
    [Restored { helper: ProtoId(0), start, end, callee: Callee::Own, member: None, arguments, results, exact: true, keeps: Vec::new(), held: Vec::new() }]
}

#[test]
fn a_restored_call_gets_the_values_it_names() {
    let chunk = read(SHAPES);
    let program = Program::new(&chunk, 1, false);
    let named = |id: &u32| program.name(ProtoId(*id)) == Some(b"spin");
    let spin = ProtoId((0..program.protos.len() as u32).find(named).unwrap());
    // `while x do x = step(x) end`: the body, with the loop at the first word.
    let calls = call(1, 5, vec![Place::Entered { pc: Pc(0), reg: Reg(0) }], vec![Reg(1)]);
    let ir = build(&program, spin, &calls, &mut Workspace::default()).unwrap();
    let id = (0..ir.ops.len() as u32).map(OpId).find(|&id| ir.op(id).form == Form::Restored(0)).unwrap();
    let [x] = ir.operands(id)[..] else { panic!() };
    assert!(matches!(ir.value(x).definition, Definition::Join { .. }));
    // A result nobody told of is no value.
    let calls = call(1, 5, vec![Place::Nil], vec![]);
    let fault = build(&program, spin, &calls, &mut Workspace::default()).unwrap_err();
    assert_eq!(fault, Pc(5).fault("a register nothing has written"));
}

#[test]
fn a_library_call_reads_its_operands_in_place() {
    see(&read(SHAPES), "library", |ir| {
        let calls: Vec<_> = ops(ir, LOP_CALL).collect();
        let max = calls[0];
        assert_eq!(ir.op(max).builtin, Some(18));
        // `lib.max(a, b.x, 5)`: the parameter, not its copy for the plain call.
        let [callee, a, x, five] = ir.operands(max)[..] else { panic!() };
        assert_eq!(ir.value(a).definition, Definition::Parameter);
        assert!(!ir.copies_operand(max, 1) && ir.copies_operand(max, 0));
        assert_eq!(ir.op(ir.maker(x).unwrap()).code, LOP_GETTABLEKS);
        assert_eq!(ir.op(ir.maker(five).unwrap()).code, LOP_LOADN);
        assert_eq!(ir.value(ir.op(max).writes.range().map(|value| ValueId(value as u32)).next().unwrap()).kind, Kind::Number);
        // The library is an upvalue, and still the function can be said first.
        let member = ir.op(ir.maker(callee).unwrap());
        assert_eq!((member.code, member.effect), (LOP_GETTABLEKS, Effect::Pure));
        // `math.min(step(b))` takes all of a call.
        let min = *calls.last().unwrap();
        assert_eq!(ir.packs[ir.op(min).consumes.index()].consumer, min);
        assert_eq!(ir.packs[ir.op(min).produces.index()].consumer, ops(ir, LOP_RETURN).next().unwrap());
        assert!(ir.copies_operand(ops(ir, LOP_RETURN).next().unwrap(), 0));
    });
}

/// `FASTCALL1 r0; MOVE r3 r1; ...` copies another register than it reads.
#[test]
fn an_odd_fallback_is_a_plain_call() {
    let code = |copied: u8| {
        let mut code = vec![bc(LOP_FASTCALL1, 2, 0, 3), bc(LOP_MOVE, 3, copied, 0)];
        code.extend(aux(ad(LOP_GETIMPORT, 2, 0), 1 << 30));
        code.extend([bc(LOP_CALL, 2, 2, 2), bc(LOP_RETURN, 2, 2, 0)]);
        program_of(2, code, vec![Constant::String(1)])
    };
    check(&code(0), |ir| {
        let call = ops(ir, LOP_CALL).next().unwrap();
        assert_eq!((ir.op(call).builtin, ir.operands(call)[1]), (Some(2), ValueId(0)));
    })
    .unwrap();
    check(&code(1), |ir| {
        let call = ops(ir, LOP_CALL).next().unwrap();
        assert_eq!(ir.op(call).builtin, None);
        assert_eq!(ops(ir, LOP_MOVE).count(), 1);
    })
    .unwrap();
}

/// `JUMP +1; JUMPX far; JUMPIF -2` is one jump.
#[test]
fn a_jump_too_far_for_its_word_is_followed() {
    let code = vec![
        ad(LOP_JUMP, 0, 1),
        Instruction::E { op_code: LOP_JUMPX, e: 2 },
        ad(LOP_JUMPIF, 0, -2),
        bc(LOP_RETURN, 0, 1, 0),
        bc(LOP_RETURN, 0, 2, 0),
    ];
    check(&program_of(1, code, Vec::new()), |ir| {
        let [test] = ops(ir, LOP_JUMPIF).collect::<Vec<_>>()[..] else { panic!() };
        assert_eq!(ir.op(ir.end(ir.successors(ir.op(test).block)[0].target)).pc, Pc(4));
        assert_eq!(ops(ir, LOP_JUMP).count(), 0);
    })
    .unwrap();
    // `x += 0` for ever, with the way back too far.
    let far = |e| [ad(LOP_JUMP, 0, 1), Instruction::E { op_code: LOP_JUMPX, e }];
    let mut code = vec![bc(LOP_NOT, 0, 0, 0), ad(LOP_JUMPIF, 0, 0), bc(LOP_NOT, 0, 0, 0)];
    code.extend(far(-4));
    code.extend([ad(LOP_JUMPBACK, 0, -2), bc(LOP_RETURN, 0, 1, 0)]);
    check(&program_of(1, code, Vec::new()), |ir| {
        let step = ops(ir, LOP_JUMPBACK).next().unwrap();
        let block = ir.block(ir.op(step).block);
        assert!(block.live && block.ops.len() == 2);
        assert_eq!(ir.op(OpId(block.ops.start)).form, Form::Dead);
    })
    .unwrap();
}

#[test]
fn words_behind_the_last_return_need_no_way_on() {
    let code = vec![bc(LOP_RETURN, 0, 1, 0), bc(LOP_CLOSEUPVALS, 0, 0, 0)];
    check(&program_of(1, code, Vec::new()), |ir| assert!(!ir.blocks[1].live)).unwrap();
}

#[test]
fn the_registers_of_a_loop_are_its_own() {
    let numeric = |body: Instruction, read: u8| {
        let code = vec![ad(LOP_FORNPREP, 0, 2), body, ad(LOP_FORNLOOP, 0, -2), bc(LOP_RETURN, read, 2, 0)];
        check(&program_of(4, code, Vec::new()), |_| {})
    };
    assert_eq!(numeric(bc(LOP_MOVE, 3, 2, 0), 3), Ok(()));
    assert_eq!(numeric(bc(LOP_MOVE, 2, 3, 0), 3), Err("a loop whose own registers are written"));
    assert_eq!(numeric(bc(LOP_MOVE, 3, 0, 0), 3), Err("a register nothing has written"));
    assert_eq!(numeric(bc(LOP_MOVE, 3, 2, 0), 2), Err("a register nothing has written"));
    let step = aux(ad(LOP_FORGLOOP, 0, -2), 1);
    let generic = |read: u8| {
        let mut code = vec![ad(LOP_FORGPREP, 0, 1), bc(LOP_MOVE, 5, 3, 0)];
        code.extend(step);
        code.push(bc(LOP_RETURN, read, 2, 0));
        check(&program_of(6, code, Vec::new()), |_| {})
    };
    assert_eq!(generic(5), Ok(()));
    assert_eq!(generic(3), Err("a register nothing has written"));
}

/// The finder of calls keeps all functions of a chunk side by side. With room
/// for the longest in each, thousands of them took gigabytes.
#[test]
fn a_function_kept_beside_others_has_room_for_itself_alone() {
    let chunk = read(SHAPES);
    let program = Program::new(&chunk, 1, false);
    let (id, function) = chunk.functions.iter().enumerate().min_by_key(|(_, function)| function.instructions.len()).unwrap();
    let ir = build(&program, ProtoId(id as u32), &[], &mut Workspace::default()).unwrap();
    assert!(function.instructions.len() * 4 < program.longest);
    assert!(ir.ops.capacity() < program.longest && ir.values.capacity() < program.longest);
}

#[test]
fn registers_a_call_ran_over_hold_nothing() {
    let after = |word: Instruction, read: u8| {
        check(&program_of(4, vec![word, bc(LOP_RETURN, read, 2, 0)], Vec::new()), |_| {})
    };
    let gone = Err("a register nothing has written");
    // One result in r1, arguments in r2: the function had r2 and r3 for itself.
    let call = bc(LOP_CALL, 1, 2, 2);
    assert_eq!([0, 1, 2, 3].map(|read| after(call, read)), [Ok(()), Ok(()), gone, gone]);
    // The parts are put together where they lie.
    let concat = bc(LOP_CONCAT, 0, 1, 2);
    assert_eq!([0, 1, 2, 3].map(|read| after(concat, read)), [Ok(()), gone, gone, Ok(())]);
}

#[test]
fn nils_behind_a_call_in_a_header_are_told_from_its_results() {
    see(&read(SHAPES), "plain", |ir| {
        let headers: Vec<_> = ops(ir, LOP_FORGPREP).map(|header| ir.explicit_nils(header)).collect();
        assert_eq!(headers, [true, false]);
    });
}

/// The names of the variables the values are, in the order of the values.
fn variables(chunk: &Chunk<'_>, id: u32) -> Vec<Option<(u8, u32)>> {
    let program = Program::new(chunk, 1, false);
    let ir = build(&program, ProtoId(id), &[], &mut Workspace::default()).unwrap();
    oracle::check(&ir, program.function(ProtoId(id))).unwrap();
    ir.values.iter().map(|value| ir.ranges.get(value.range.index()).map(|range| (range.reg.0, range.end.0))).collect()
}

/// A native module keeps the registers of its variables but no names. Both
/// ways to know them say the same, but for the parameters.
#[test]
fn ranges_without_names_give_the_same_variables() {
    let named = read(RANGES);
    let mut plain = read(RANGES);
    plain.functions.iter_mut().for_each(|function| function.debug_locals.clear());
    for id in 0..2 {
        let parameters = usize::from(named.functions[id as usize].num_parameters);
        let (named, plain) = (variables(&named, id), variables(&plain, id));
        assert_eq!(named[parameters..], plain[parameters..], "function {id}");
        assert!(named[parameters..].iter().flatten().count() > 1);
    }
}

#[test]
fn a_second_name_of_a_register_owns_no_value() {
    let chunk = read(RANGES);
    see(&chunk, "scopes", |ir| {
        let program = Program::new(&chunk, 1, false);
        let names = |id: RangeId| program.string(ir.ranges[id.index()].name as usize).unwrap();
        let mut owners: Vec<_> = ir.values.iter().filter(|value| value.range.known()).map(|value| names(value.range)).collect();
        owners.dedup();
        // `same` is the loop's `value`, `copy` is `first`; the variadic
        // function starts one word below its parameters.
        for name in ["a", "index", "value", "first", "picked"] {
            assert!(owners.contains(&name.as_bytes()), "{name}");
        }
        for name in ["same", "copy"] {
            assert!(!owners.contains(&name.as_bytes()), "{name}");
        }
        // `a and a.first or total`: only the whole is the variable.
        let first = |value: &&Value| value.reg == Reg(2) && value.range.known();
        let [whole] = ir.values.iter().filter(first).collect::<Vec<_>>()[..] else { panic!() };
        assert!(names(whole.range) == b"first" && matches!(whole.definition, Definition::Join { .. }));
    });
}
