use super::*;

mod records;
mod returned;

fn function(params: u8, code: Vec<Instruction>) -> Function {
    Function {
        max_stack_size: 8,
        num_parameters: params,
        num_upvalues: 0,
        is_vararg: false,
        flags: 0,
        instructions: code,
        constants: vec![],
        functions: vec![],
        line_defined: 0,
        function_name: 0,
        line_gap_log2: None,
        line_info_delta: None,
        abs_line_info_delta: None,
        has_debug_info: false,
        debug_locals: vec![],
        debug_upvalue_name_indices: vec![],
        type_info: None,
    }
}

fn bc(op_code: crate::op_code::OpCode, a: u8, b: u8, c: u8) -> Instruction {
    Instruction::BC {
        op_code,
        a,
        b,
        c,
        aux: 0,
    }
}

fn ad(op_code: crate::op_code::OpCode, a: u8, d: i16) -> Instruction {
    Instruction::AD {
        op_code,
        a,
        d,
        aux: 0,
    }
}

fn chunk(bytes: &'static [u8]) -> crate::deserializer::chunk::Chunk<'static> {
    use crate::engine::input::Input;
    let Input::Program(program) = Input::read(bytes, 1, Default::default()).unwrap() else {
        panic!()
    };
    program.into_chunk()
}

/// Take a value out of its variable, and drop a variable left without any.
fn unbind(plan: &mut crate::engine::plan::RegionPlan, value: ValueId) {
    let binding = plan.bindings[value.index()].take().unwrap();
    if plan.bindings.contains(&Some(binding)) {
        return;
    }
    plan.sites.remove(binding.index());
    plan.binding_count -= 1;
    for other in plan.bindings.iter_mut().flatten() {
        if *other > binding {
            other.0 -= 1;
        }
    }
}

/// A variable of its own for what this operation computes.
fn bind(plan: &mut crate::engine::plan::RegionPlan, ir: &FunctionIr<'_>, id: OpId) {
    use crate::engine::plan::{Action, Site};
    plan.steps[id.index()].action = Action::Bind;
    plan.bindings[ir.op(id).writes.start as usize] = Some(BindingId(plan.binding_count as u32));
    plan.binding_count += 1;
    plan.sites.push(Site::At(id));
}

/// Read the source of a copy wherever the plan read the copy itself.
fn forward(plan: &mut crate::engine::plan::RegionPlan, ir: &FunctionIr<'_>, copy: OpId) {
    let output = ValueId(ir.op(copy).writes.start);
    let source = plan.inputs(ir.op(copy))[0];
    plan.steps[copy.index()].action = crate::engine::plan::Action::Forward;
    unbind(plan, output);
    for input in plan.inputs.iter_mut().filter(|input| **input == output) {
        *input = source;
    }
}

/// Every variable with several versions needs each of their stores: give them
/// one by one a variable of their own.
fn every_version_is_needed(ir: &FunctionIr<'_>) -> usize {
    use crate::engine::{plan, verify};
    let versions: Vec<_> = {
        let plan = plan::propose(ir).unwrap();
        (0..ir.values.len())
            .filter(|&value| {
                plan.bindings[value].is_some()
                    && plan
                        .bindings
                        .iter()
                        .filter(|&&binding| binding == plan.bindings[value])
                        .count()
                        > 1
            })
            .collect()
    };
    for &value in &versions {
        let mut lost = plan::propose(ir).unwrap();
        lost.bindings[value] = Some(BindingId(lost.binding_count as u32));
        lost.binding_count += 1;
        lost.sites.push(match ir.values[value].definition {
            Definition::Result(id) => plan::Site::At(id),
            _ => plan::Site::At(OpId(0)),
        });
        assert!(verify::check(ir, lost).is_err(), "version {value}");
    }
    versions.len()
}

/// Turn around what the statement at this operation tests.
fn flip(plan: &mut crate::engine::plan::RegionPlan, at: usize) {
    use crate::engine::plan::{Action, Node, NodeId};
    let flipped = NodeId(plan.nodes.len() as u32);
    let (Action::Guard { test, .. }
    | Action::Header(test)
    | Action::Until(test)
    | Action::Transfer {
        test: Some(test), ..
    }) = &mut plan.steps[at].action
    else {
        panic!("{:?}", plan.steps[at].action)
    };
    plan.nodes.push(Node::Not(*test));
    *test = flipped;
}

#[test]
#[should_panic(expected = "edge EdgeId")]
fn full_sweep_catches_a_swapped_pair_even_with_the_same_reaching_set() {
    let f = function(
        2,
        vec![
            ad(LOP_JUMPIFNOT, 0, 1),
            ad(LOP_LOADN, 1, 7),
            bc(LOP_RETURN, 1, 2, 0),
        ],
    );
    let mut ir = build(ProtoId(0), &f).unwrap();
    let Definition::Join { inputs, .. } = ir.value(ir.operands(OpId(2))[0]).definition else {
        panic!()
    };
    let [a, b] = &mut ir.incoming[inputs.indices()] else {
        panic!()
    };
    std::mem::swap(&mut a.value, &mut b.value);
    super::full::compare(&f, &ir);
}

#[test]
fn joins_request_only_the_values_live_on_both_edges() {
    let f = function(
        2,
        vec![
            ad(LOP_JUMPIFNOT, 0, 2),
            ad(LOP_LOADN, 1, 5),
            ad(LOP_JUMP, 0, 1),
            ad(LOP_LOADN, 1, 7),
            bc(LOP_RETURN, 0, 3, 0),
        ],
    );
    let ir = build(ProtoId(9), &f).unwrap();
    assert_eq!(ir.proto, ProtoId(9));
    let &[a, b] = ir.operands(OpId(4)) else {
        panic!()
    };
    assert_eq!(a, ValueId(0));
    assert_eq!(ir.value(a).definition, Definition::Parameter);
    let Definition::Join { block, inputs } = ir.value(b).definition else {
        panic!()
    };
    assert_eq!(block, BlockId(3));
    assert_eq!(inputs.len(), 2);
    let incoming = &ir.incoming[inputs.indices()];
    assert_ne!(incoming[0].edge, incoming[1].edge);
    assert_eq!(
        ir.value(incoming[0].value).definition,
        Definition::Result(OpId(1))
    );
    assert_eq!(
        ir.value(incoming[1].value).definition,
        Definition::Result(OpId(3))
    );
    assert_eq!(ir.value(ValueId(1)).uses, 0);
}

#[test]
fn a_loop_keeps_its_update_and_eliminates_the_invariant_phi() {
    let f = function(
        2,
        vec![
            ad(LOP_LOADN, 2, 1),
            ad(LOP_JUMPIFNOT, 0, 2),
            bc(LOP_ADD, 1, 1, 2),
            ad(LOP_JUMPBACK, 0, -3),
            bc(LOP_RETURN, 1, 2, 0),
        ],
    );
    let ir = build(ProtoId(0), &f).unwrap();
    let [v, one] = ir.operands(OpId(2)) else {
        panic!()
    };
    assert_eq!(ir.operands(OpId(1)), &[ValueId(0)]);
    assert_eq!(ir.operands(OpId(4)), &[*v]);
    assert_eq!(ir.value(*one).definition, Definition::Result(OpId(0)));
    assert!(matches!(ir.value(*v).definition, Definition::Join { .. }));
}

#[test]
fn open_tail_links_exactly_once_and_fixed_nil_is_a_separate_value() {
    let f = function(
        2,
        vec![
            bc(LOP_LOADNIL, 2, 0, 0),
            bc(LOP_GETVARARGS, 3, 0, 0),
            bc(LOP_CALL, 0, 0, 0),
            bc(LOP_RETURN, 0, 0, 0),
        ],
    );
    let ir = build(ProtoId(0), &f).unwrap();
    assert_eq!(ir.operands(OpId(2)), &[ValueId(0), ValueId(1), ValueId(2)]);
    assert_eq!(ir.op(OpId(2)).consumes, Some(PackId(0)));
    assert_eq!(ir.op(OpId(2)).produces, Some(PackId(1)));
    assert_eq!(ir.packs[0].open_consumer, Some(OpId(2)));
    assert_eq!(ir.packs[1].open_consumer, Some(OpId(3)));
    assert_eq!(ir.op(OpId(3)).reads.len(), 0);
    assert_eq!(ir.op(OpId(2)).writes.len(), 0);
    assert_eq!(Demand::decode(1), Demand::Discard);
    assert_eq!(Demand::decode(2), Demand::One);
    assert_eq!(Demand::decode(3), Demand::Fixed(2));
}

#[test]
fn aux_and_method_call_belong_to_one_origin() {
    let f = function(
        1,
        vec![
            bc(LOP_NAMECALL, 0, 0, 0),
            bc(LOP_NOP, 0, 0, 0),
            bc(LOP_CALLFB, 0, 2, 2),
            bc(LOP_NOP, 0, 0, 0),
            bc(LOP_RETURN, 0, 2, 0),
        ],
    );
    let ir = build(ProtoId(0), &f).unwrap();
    assert_eq!(ir.by_pc, [OpId(0), OpId(0), OpId(0), OpId(0), OpId(1)]);
    assert_eq!(ir.op(OpId(0)).end, Pc(4));
    assert_eq!(ir.operands(OpId(0)), &[ValueId(0)]);
    assert_eq!(ir.operands(OpId(1)), &[ValueId(1)]);
}

#[test]
fn two_created_closures_share_a_cell_only_until_it_closes() {
    let mut f = function(
        1,
        vec![
            ad(LOP_NEWCLOSURE, 1, 0),
            bc(LOP_CAPTURE, 1, 0, 0),
            ad(LOP_NEWCLOSURE, 2, 0),
            bc(LOP_CAPTURE, 1, 0, 0),
            bc(LOP_CLOSEUPVALS, 0, 0, 0),
            ad(LOP_NEWCLOSURE, 3, 0),
            bc(LOP_CAPTURE, 1, 0, 0),
            bc(LOP_RETURN, 1, 4, 0),
        ],
    );
    f.functions.push(12);
    let ir = build(ProtoId(13), &f).unwrap();
    assert_eq!(ir.closures.len(), 3);
    assert!(ir.closures.iter().all(|site| site.child == ProtoId(12)));
    assert_ne!(ir.op(OpId(0)).closure, ir.op(OpId(1)).closure);
    assert_eq!(
        ir.captures,
        [
            Capture::Reference(CellId(0)),
            Capture::Reference(CellId(0)),
            Capture::Reference(CellId(1))
        ]
    );
}

#[test]
fn refuse_a_jump_into_the_middle_of_a_method_or_an_unknown_read() {
    let bad = function(
        1,
        vec![
            ad(LOP_JUMP, 0, 2),
            bc(LOP_NAMECALL, 0, 0, 0),
            bc(LOP_NOP, 0, 0, 0),
            bc(LOP_CALL, 0, 2, 2),
            bc(LOP_RETURN, 0, 2, 0),
        ],
    );
    assert_eq!(
        build(ProtoId(0), &bad).unwrap_err(),
        Pc(1).issue(Refusal::Unsafe("split_operation"))
    );
    let bad = function(1, vec![bc(LOP_RETURN, 1, 2, 0)]);
    assert!(matches!(
        build(ProtoId(0), &bad).unwrap_err().cause,
        Refusal::Unsupported("unbound_register")
    ));
}

#[test]
fn checked_guard_rejects_swapping_results_or_losing_a_tail() {
    use super::super::{input::Input, plan, verify};
    let chunk = chunk(include_bytes!("../../../tests/fixtures/guarded_results.luaubc"));
    let ir = build(ProtoId(0), &chunk.functions[0]).unwrap();
    let candidate = || plan::propose(&ir).unwrap();
    let checked = verify::check(&ir, candidate()).unwrap();
    let (_, actions) = checked.parts();
    assert_eq!(actions.binding_count, 3);
    let call = ir
        .ops
        .iter()
        .position(|op| op.effect == Effect::Call)
        .unwrap();
    let mut changed = candidate();
    changed.steps[call].demand = Some(Demand::One);
    assert_eq!(
        verify::check(&ir, changed).err().unwrap().cause,
        Refusal::Unsafe("result_adjustment")
    );
    let mut changed = candidate();
    changed.steps[call].tail = None;
    assert!(verify::check(&ir, changed).is_err());
    let mut changed = candidate();
    changed.steps[0].action = plan::Action::Guard {
        test: plan::NodeId(0),
        arm: BlockId(0),
        split: BlockId(0),
        after: BlockId(0),
    };
    assert!(verify::check(&ir, changed).is_err());
    let mut changed = candidate();
    let ret = ir.ops.last().unwrap().reads.start as usize;
    changed.inputs.swap(ret, ret + 1);
    assert_eq!(
        verify::check(&ir, changed).err().unwrap().cause,
        Refusal::Unsafe("operand_identity")
    );
    let mut changed = candidate();
    let outputs = ir.ops[call].writes.start as usize;
    unbind(&mut changed, ValueId(outputs as u32));
    changed.bindings[outputs] = changed.bindings[outputs + 1];
    assert_eq!(
        verify::check(&ir, changed).err().unwrap().cause,
        Refusal::Unsafe("overwritten_input")
    );
}

#[test]
fn a_call_must_not_overtake_a_mutable_capture_read() {
    use super::super::{plan, verify};
    let mut f = function(
        1,
        vec![
            bc(LOP_GETUPVAL, 1, 0, 0),
            bc(LOP_CALL, 0, 1, 1),
            bc(LOP_RETURN, 1, 2, 0),
        ],
    );
    f.num_upvalues = 1;
    let ir = build(ProtoId(0), &f).unwrap();
    let rejected = verify::check(&ir, plan::propose(&ir).unwrap())
        .err()
        .unwrap();
    assert_eq!(rejected, Pc(0).issue(Refusal::Unsafe("effect_order")));
    let mut snapshot = plan::propose(&ir).unwrap();
    bind(&mut snapshot, &ir, OpId(0));
    verify::check(&ir, snapshot).unwrap();
}

#[test]
fn materialize_the_guarded_pack_with_pc_ancestry() {
    use super::super::{input::Input, plan, present::emit, verify};
    let bytes = include_bytes!("../../../tests/fixtures/guarded_results.luaubc");
    let Input::Program(input) = Input::read(bytes, 1, Default::default()).unwrap() else {
        panic!()
    };
    let chunk = input.into_chunk();
    let f = &chunk.functions[0];
    let ir = build(ProtoId(0), f).unwrap();
    let checked = verify::check(&ir, plan::propose(&ir).unwrap()).unwrap();
    let lines = crate::upvalue_analysis::decode_source_lines(f);
    let materialized = emit::emit(&checked, &chunk, &lines, Some("root:p0"), true, &Default::default(), &[]).unwrap();
    assert_eq!(materialized.upvalues.len(), 2);
    assert_eq!(materialized.parameters.len(), 1);
    let call = ir.ops.iter().find(|op| op.effect == Effect::Call).unwrap();
    let trace = materialized.trace.unwrap();
    let stmt = trace
        .lifted
        .values()
        .find(|stmt| stmt.pcs == [call.pc.index()])
        .unwrap();
    assert_eq!(stmt.written_registers.len(), 2);
    assert_eq!(stmt.lines, [8]);
    assert_eq!(
        trace
            .definitions
            .values()
            .filter(|def| def.block == stmt.block && def.statement == Some(stmt.index))
            .count(),
        2
    );
    let ast::Statement::Return(ret) = materialized.body.last().unwrap() else {
        panic!()
    };
    assert_eq!(ret.values.len(), 3);
}

#[test]
fn dispatch_needs_an_exact_owner_and_equal_fallback_arguments() {
    use super::super::{input::Input, plan, verify};
    let mut chunk = chunk(include_bytes!("../../../tests/fixtures/builtin_profiles.luaubc"));
    let f = &mut chunk.functions[0];
    let ir = build(ProtoId(0), f).unwrap();
    let mut candidate = plan::propose(&ir).unwrap();
    assert_eq!(candidate.steps[3].fastcall.take(), Some(OpId(0)));
    assert_eq!(
        verify::check(&ir, candidate).err().unwrap().cause,
        Refusal::Unsafe("builtin_owner")
    );
    verify::check(&ir, plan::propose(&ir).unwrap()).unwrap();
    let Instruction::BC { b, .. } = &mut f.instructions[0] else {
        panic!()
    };
    *b += 1;
    let ir = build(ProtoId(0), f).unwrap();
    assert_eq!(
        verify::check(&ir, plan::propose(&ir).unwrap())
            .err()
            .unwrap()
            .cause,
        Refusal::Unsafe("builtin_operands")
    );
}

#[test]
fn only_a_confirmed_builtin_may_cross_a_dynamic_argument() {
    use super::super::{plan, verify};
    let mut f = function(
        1,
        vec![
            bc(LOP_GETTABLEKS, 2, 0, 0),
            bc(LOP_NOP, 0, 0, 0),
            bc(LOP_FASTCALL1, 2, 2, 2),
            ad(LOP_GETIMPORT, 1, 0),
            bc(LOP_NOP, 0, 0, 0),
            bc(LOP_CALL, 1, 2, 2),
            bc(LOP_RETURN, 1, 2, 0),
        ],
    );
    // The marker shows a call written on the builtin's own path, whose
    // import the compiler moves after the argument.
    let ir = build(ProtoId(0), &f).unwrap();
    verify::check(&ir, plan::propose(&ir).unwrap()).unwrap();
    // Without it, reading the callee late is another program.
    f.instructions[2] = bc(LOP_NOP, 0, 0, 0);
    let ir = build(ProtoId(0), &f).unwrap();
    assert_eq!(
        verify::check(&ir, plan::propose(&ir).unwrap())
            .err()
            .unwrap()
            .cause,
        Refusal::Unsafe("effect_order")
    );
}

#[test]
fn nested_arms_cannot_swap_sign_or_discard_a_live_return() {
    use super::super::{
        input::Input,
        plan::{self, Action},
        verify,
    };
    let chunk = chunk(include_bytes!("../../../tests/fixtures/checked_branches.luaubc"));
    let ir = build(ProtoId(0), &chunk.functions[0]).unwrap();
    verify::check(&ir, plan::propose(&ir).unwrap()).unwrap();
    let mut wrong_arm = plan::propose(&ir).unwrap();
    let Action::Guard { after, .. } = &mut wrong_arm.steps[1].action else {
        panic!()
    };
    *after = BlockId(2);
    assert!(verify::check(&ir, wrong_arm).is_err());
    let ir = build(ProtoId(1), &chunk.functions[1]).unwrap();
    let mut flipped = plan::propose(&ir).unwrap();
    flip(&mut flipped, 0);
    assert_eq!(
        verify::check(&ir, flipped).err().unwrap().cause,
        Refusal::Unsupported("branch_topology")
    );
    let mut lost = plan::propose(&ir).unwrap();
    lost.steps[2].action = Action::ImplicitReturn;
    assert_eq!(
        verify::check(&ir, lost).err().unwrap().cause,
        Refusal::Unsafe("discarded_arm_results")
    );
}

#[test]
fn updating_a_parameter_must_preserve_a_deferred_snapshot() {
    use super::super::{plan, verify};
    // The MOVE to r1 saves the old r0, which the return needs after r0 has
    // been assigned.
    let f = function(
        1,
        vec![
            bc(LOP_MOVE, 1, 0, 0),
            ad(LOP_GETIMPORT, 2, 0),
            bc(LOP_NOP, 0, 0, 0),
            bc(LOP_CALL, 2, 1, 2),
            bc(LOP_MOVE, 0, 2, 0),
            bc(LOP_MOVE, 3, 0, 0),
            bc(LOP_MOVE, 4, 0, 0),
            bc(LOP_MOVE, 5, 1, 0),
            bc(LOP_RETURN, 3, 4, 0),
        ],
    );
    let ir = build(ProtoId(0), &f).unwrap();
    let mut candidate = plan::propose(&ir).unwrap();
    candidate.bindings[ir.op(OpId(3)).writes.start as usize] = Some(BindingId(0));
    candidate.steps[3].action = plan::Action::Bind;
    for input in &mut candidate.inputs[ir.op(OpId(7)).reads.indices()][..2] {
        *input = ValueId(ir.op(OpId(3)).writes.start);
    }
    verify::check(&ir, plan::propose(&ir).unwrap()).unwrap();
    forward(&mut candidate, &ir, OpId(0));
    assert_eq!(
        verify::check(&ir, candidate).err().unwrap().cause,
        Refusal::Unsafe("overwritten_input")
    );
}

#[test]
fn only_private_boolean_pairs_collapse_into_a_single_value() {
    use super::super::{plan, verify};
    let mut f = function(
        2,
        vec![
            Instruction::AD {
                op_code: LOP_JUMPIFLT,
                a: 0,
                d: 2,
                aux: 1,
            },
            bc(LOP_NOP, 0, 0, 0),
            bc(LOP_LOADB, 2, 0, 1),
            bc(LOP_LOADB, 2, 1, 0),
            bc(LOP_RETURN, 2, 2, 0),
        ],
    );
    let raw = build(ProtoId(0), &f).unwrap();
    assert_eq!(raw.blocks.len(), 4);
    let mut ir = for_output(ProtoId(0), &f).unwrap();
    assert_eq!(ir.blocks.len(), 1);
    assert_eq!(ir.by_pc[..4], [OpId(0); 4]);
    assert_eq!(ir.ops[0].writes.len(), 1);
    verify::check(&ir, plan::propose(&ir).unwrap()).unwrap();
    let Form::Boolean(test) = &mut ir.ops[0].form else {
        panic!()
    };
    test.negate = true;
    assert_eq!(
        verify::check(&ir, plan::propose(&ir).unwrap())
            .err()
            .unwrap()
            .cause,
        Refusal::Unsafe("comparison_result")
    );
    f.instructions.insert(0, ad(LOP_JUMPIFNOT, 0, 2));
    assert_eq!(
        for_output(ProtoId(0), &f).err().unwrap().cause,
        Refusal::Unsafe("split_operation")
    );
}

#[test]
fn joins_cannot_substitute_the_wrong_initial_value_or_lose_one_writer() {
    use super::super::{plan, verify};
    let chunk = chunk(include_bytes!("../../../tests/fixtures/checked_branches.luaubc"));
    let ir = for_output(ProtoId(2), &chunk.functions[2]).unwrap();
    let candidate = || plan::propose(&ir).unwrap();
    verify::check(&ir, candidate()).unwrap();
    // Two values of one join are an expression: each arm gives its own.
    let [decision] = candidate().decisions[..] else {
        panic!()
    };
    let plan::Node::Select(test, yes, no) = candidate().nodes[decision.tree.index()] else {
        panic!()
    };
    for wrong in [
        plan::Node::Select(test, no, yes),
        plan::Node::Select(test, yes, yes),
        plan::Node::And(test, yes),
        plan::Node::Or(test, no),
    ] {
        let mut changed = candidate();
        changed.nodes[decision.tree.index()] = wrong;
        assert!(verify::check(&ir, changed).is_err(), "{wrong:?}");
    }
    for (last, output) in [
        (BlockId(decision.last.0 - 1), decision.output),
        (decision.last, ValueId(0)),
    ] {
        let mut changed = candidate();
        changed.decisions[0].last = last;
        changed.decisions[0].output = output;
        assert!(verify::check(&ir, changed).is_err());
    }
    // The value an assignment replaces on one path only.
    let ir = for_output(ProtoId(4), &chunk.functions[4]).unwrap();
    verify::check(&ir, plan::propose(&ir).unwrap()).unwrap();
    assert_eq!(every_version_is_needed(&ir), 3);
    let mut wrong = plan::propose(&ir).unwrap();
    for (value, binding) in ir.values.iter().zip(&mut wrong.bindings) {
        if value.definition != Definition::Parameter && *binding == Some(BindingId(1)) {
            *binding = Some(BindingId(0));
        }
    }
    assert_eq!(
        verify::check(&ir, wrong).err().unwrap().cause,
        Refusal::Unsafe("join_transport")
    );
}

#[test]
fn conditional_updates_cannot_overwrite_a_saved_copy() {
    use super::super::{plan, verify};
    let f = function(
        2,
        vec![
            bc(LOP_MOVE, 2, 1, 0),
            ad(LOP_JUMPIFNOT, 0, 1),
            ad(LOP_LOADN, 1, 7),
            bc(LOP_RETURN, 1, 3, 0),
        ],
    );
    let ir = for_output(ProtoId(0), &f).unwrap();
    let mut candidate = plan::propose(&ir).unwrap();
    assert_eq!(candidate.steps[0].action, plan::Action::Bind);
    verify::check(&ir, plan::propose(&ir).unwrap()).unwrap();
    forward(&mut candidate, &ir, OpId(0));
    assert_eq!(
        verify::check(&ir, candidate).err().unwrap().cause,
        Refusal::Unsafe("overwritten_input")
    );
}

#[test]
fn cell_replay_distinguishes_closing_a_register_from_reusing_its_binding() {
    use super::super::{plan, verify};
    let mut chunk = chunk(include_bytes!("../../../tests/fixtures/checked_captures.luaubc"));
    let f = &mut chunk.functions[9];
    let ir = for_output(ProtoId(9), f).unwrap();
    let checked = verify::check(&ir, plan::propose(&ir).unwrap()).unwrap();
    let (_, steps) = checked.parts();
    let captured: Vec<_> = ir
        .closures
        .iter()
        .map(|site| {
            let source = steps.inputs(ir.op(site.op))[0];
            steps.bindings[source.index()].unwrap()
        })
        .collect();
    assert_eq!(captured.len(), 2);
    assert_ne!(captured[0], captured[1]);
    assert!(
        !captured.contains(&BindingId(0)),
        "a moved copy is not the input cell"
    );
    // One variable for both closures would share what each of them adds.
    let mut joined = plan::propose(&ir).unwrap();
    let source = joined.inputs(ir.op(ir.closures[1].op))[0];
    joined.bindings[source.index()] = Some(captured[0]);
    assert!(verify::check(&ir, joined).is_err());
    // Without the close both closures do share it.
    f.instructions[4] = bc(LOP_NOP, 0, 0, 0);
    let ir = for_output(ProtoId(9), f).unwrap();
    let checked = verify::check(&ir, plan::propose(&ir).unwrap()).unwrap();
    let (_, steps) = checked.parts();
    let [a, b] = [0, 1].map(|site: usize| {
        let source = steps.inputs(ir.op(ir.closures[site].op))[0];
        steps.bindings[source.index()].unwrap()
    });
    assert_eq!(a, b);
}

#[test]
fn a_shared_variable_is_read_where_the_vm_reads_it() {
    use super::super::{plan, verify};
    let mut f = function(
        1,
        vec![
            ad(LOP_NEWCLOSURE, 1, 0),
            bc(LOP_CAPTURE, 1, 0, 0),
            bc(LOP_MOVE, 2, 0, 0),
            bc(LOP_CALL, 1, 1, 1),
            bc(LOP_RETURN, 2, 2, 0),
        ],
    );
    f.functions.push(0);
    // The copy is older than what the call leaves in the variable.
    let ir = for_output(ProtoId(1), &f).unwrap();
    verify::check(&ir, plan::propose(&ir).unwrap()).unwrap();
    let mut late = plan::propose(&ir).unwrap();
    assert_eq!(late.steps[1].action, plan::Action::Bind);
    forward(&mut late, &ir, OpId(1));
    assert_eq!(
        verify::check(&ir, late).err().unwrap().cause,
        Refusal::Unsafe("shared_order")
    );
}

#[test]
fn replay_checks_both_loop_transfers_and_iterator_width() {
    use super::super::{
        plan::{self, Action},
        verify,
    };
    let chunk = chunk(include_bytes!("../../../tests/fixtures/checked_iteration.luaubc"));
    let ir = for_output(ProtoId(5), &chunk.functions[5]).unwrap();
    let candidate = || plan::propose(&ir).unwrap();
    verify::check(&ir, candidate()).unwrap();
    assert_eq!(every_version_is_needed(&ir), 4);
    let find = |wanted: fn(&Action) -> bool| {
        candidate().steps.iter().position(|step| wanted(&step.action)).unwrap()
    };
    let mut wrong = candidate();
    let Action::For { packed, .. } =
        &mut wrong.steps[find(|action| matches!(action, Action::For { .. }))].action
    else {
        panic!()
    };
    assert!(*packed);
    *packed = false;
    assert!(verify::check(&ir, wrong).is_err());
    let mut broken = candidate();
    broken.steps[find(|action| *action == Action::Advance)].action = Action::Omit;
    assert!(verify::check(&ir, broken).is_err());
}

#[test]
fn for_frames_cannot_leak_or_be_read_as_ordinary_registers() {
    use super::super::{plan, verify};
    let mut f = function(
        0,
        vec![
            ad(LOP_LOADN, 2, 1),
            ad(LOP_LOADN, 0, 4),
            ad(LOP_LOADN, 1, 1),
            ad(LOP_FORNPREP, 0, 2),
            bc(LOP_MOVE, 3, 0, 0),
            ad(LOP_FORNLOOP, 0, -2),
            bc(LOP_RETURN, 0, 1, 0),
        ],
    );
    let issue = |f: &Function| {
        let ir = for_output(ProtoId(0), f).unwrap();
        verify::check(&ir, plan::propose(&ir).unwrap())
            .err()
            .unwrap()
            .cause
    };
    assert_eq!(issue(&f), Refusal::Unsafe("private_iterator_read"));
    f.instructions[4] = bc(LOP_NOP, 0, 0, 0);
    f.instructions[6] = bc(LOP_RETURN, 2, 2, 0);
    assert_eq!(issue(&f), Refusal::Unsafe("iterator_escape"));
    f.instructions[5] = ad(LOP_FORNLOOP, 0, -1);
    assert_eq!(
        for_output(ProtoId(0), &f).err().unwrap().cause,
        Refusal::Unsupported("threaded_for")
    );
}

#[test]
fn a_constructor_taken_apart_cannot_leave_its_call_behind() {
    use super::super::{
        plan::{self, Action},
        verify,
    };
    let chunk = chunk(include_bytes!("../../../tests/fixtures/import_constructor.luaubc"));
    let ir = for_output(ProtoId(0), &chunk.functions[0]).unwrap();
    let mut plan = plan::propose(&ir).unwrap();
    assert_eq!(opcode(ir.instruction(OpId(0))), LOP_GETIMPORT);
    assert_eq!(plan.steps[0].action, Action::Inline);
    let table = plan
        .steps
        .iter()
        .position(|step| matches!(step.action, Action::Build(_)))
        .unwrap();
    verify::check(&ir, plan::propose(&ir).unwrap()).unwrap();
    // The stores of its fields run before the function is looked up.
    bind(&mut plan, &ir, OpId(table as u32));
    for step in &mut plan.steps {
        if step.action == Action::Field {
            step.action = Action::Statement;
        }
    }
    assert_eq!(
        verify::check(&ir, plan).err().unwrap().cause,
        Refusal::Unsafe("effect_order")
    );
}

#[test]
fn guarded_recurrences_require_the_written_and_bypass_versions() {
    use super::super::{plan, verify};
    let chunk = chunk(include_bytes!("../../../tests/fixtures/checked_reductions.luaubc"));
    for id in 0..=3 {
        let ir = for_output(ProtoId(id), &chunk.functions[id as usize]).unwrap();
        verify::check(&ir, plan::propose(&ir).unwrap()).unwrap();
        assert!(every_version_is_needed(&ir) >= 3, "p{id}");
    }
}

#[test]
fn while_check_rejects_hoisted_tests_wrong_edges_and_crossed_recurrences() {
    use super::super::{
        plan::{self, Action, LoopKind},
        verify,
    };
    let chunk = chunk(include_bytes!("../../../tests/fixtures/checked_while.luaubc"));
    for index in 0..4 {
        let f = &chunk.functions[index];
        let ir = for_output(ProtoId(index as u32), f).unwrap();
        assert_eq!(ir.first_block(), usize::from(index == 0 || index == 3));
        assert_eq!(ir.op(ir.by_pc[0]).pc, Pc(0));
        let candidate = || plan::propose(&ir).unwrap();
        verify::check(&ir, candidate()).unwrap();
        let guard = candidate()
            .steps
            .iter()
            .position(|step| matches!(step.action, Action::Header(_)))
            .unwrap();
        let mut wrong = candidate();
        flip(&mut wrong, guard);
        assert!(verify::check(&ir, wrong).is_err());
        let [cycle] = candidate().loops[..] else {
            panic!()
        };
        let LoopKind::While { body } = cycle.kind else {
            panic!()
        };
        for wrong in [
            plan::Loop {
                latch: BlockId(cycle.latch.0 + 1),
                ..cycle
            },
            plan::Loop {
                kind: LoopKind::Forever,
                ..cycle
            },
            plan::Loop {
                kind: LoopKind::Repeat,
                ..cycle
            },
            plan::Loop {
                kind: LoopKind::While {
                    body: BlockId(body.0 + 1),
                },
                ..cycle
            },
        ] {
            let mut changed = candidate();
            changed.loops[0] = wrong;
            assert!(verify::check(&ir, changed).is_err(), "p{index} {wrong:?}");
        }
        let mut missing = candidate();
        missing.steps[(ir.blocks[cycle.latch.index()].ops.end - 1) as usize].action = Action::Omit;
        assert!(verify::check(&ir, missing).is_err());
        if index < 3 {
            assert!(every_version_is_needed(&ir) >= 3, "p{index}");
        } else {
            let test = ir
                .ops
                .iter()
                .position(|op| op.effect == Effect::Call)
                .unwrap();
            assert!(test < guard);
            // Evaluating this once outside the loop might never terminate.
            let mut hoisted = candidate();
            bind(&mut hoisted, &ir, OpId(test as u32));
            assert_eq!(
                verify::check(&ir, hoisted).err().unwrap().cause,
                Refusal::Unsafe("statement_in_condition")
            );
        }
    }
}

#[test]
fn an_exit_must_replay_its_polarity_and_exact_innermost_target() {
    use super::super::{
        input::Input,
        plan::{self, Action, Transfer},
        verify,
    };
    let chunk = chunk(include_bytes!("../../../tests/fixtures/checked_exits.luaubc"));
    for index in 0..5 {
        let ir = for_output(ProtoId(index), &chunk.functions[index as usize]).unwrap();
        let proposed = || plan::propose(&ir).unwrap();
        let checked = verify::check(&ir, proposed()).unwrap();
        let mut transfers = 0;
        for (i, step) in checked.parts().1.steps.iter().enumerate() {
            let Action::Transfer {
                kind,
                test: Some(test),
            } = step.action
            else {
                continue;
            };
            transfers += 1;
            let mut bad = proposed();
            let switched = if kind == Transfer::Break {
                Transfer::Continue
            } else {
                Transfer::Break
            };
            bad.steps[i].action = Action::Transfer {
                kind: switched,
                test: Some(test),
            };
            assert!(verify::check(&ir, bad).is_err());
            let mut bad = proposed();
            flip(&mut bad, i);
            assert!(verify::check(&ir, bad).is_err());
        }
        // Without lines the last loop reads `while test() and not stop() do`.
        assert_eq!(transfers, if matches!(index, 2 | 4) { 1 } else { 2 }, "p{index}");
    }
}

#[test]
fn nil_elision_never_drops_an_argument_or_a_captured_cell_update() {
    use super::super::{
        plan::{self, Action},
        verify,
    };
    let f = function(
        1,
        vec![
            bc(LOP_LOADNIL, 1, 0, 0),
            bc(LOP_CALL, 0, 2, 1),
            bc(LOP_RETURN, 0, 1, 0),
        ],
    );
    let ir = for_output(ProtoId(0), &f).unwrap();
    let mut candidate = plan::propose(&ir).unwrap();
    assert_eq!(candidate.steps[0].action, Action::Inline);
    candidate.steps[0].action = Action::Omit;
    assert!(verify::check(&ir, candidate).is_err());
    let mut f = function(
        1,
        vec![
            ad(LOP_NEWCLOSURE, 1, 0),
            bc(LOP_CAPTURE, 1, 0, 0),
            bc(LOP_LOADNIL, 0, 0, 0),
            bc(LOP_RETURN, 1, 2, 0),
        ],
    );
    f.functions.push(0);
    let ir = for_output(ProtoId(1), &f).unwrap();
    verify::check(&ir, plan::propose(&ir).unwrap()).unwrap();
    let mut candidate = plan::propose(&ir).unwrap();
    assert_eq!(candidate.steps[1].action, Action::Bind);
    candidate.steps[1].action = Action::Omit;
    assert!(verify::check(&ir, candidate).is_err());
}

#[test]
fn greater_than_spelling_must_keep_the_order_of_the_two_calls() {
    use super::super::{input::Input, plan, verify};
    let chunk = chunk(include_bytes!("../../../tests/fixtures/checked_order.luaubc"));
    let ir = for_output(ProtoId(0), &chunk.functions[0]).unwrap();
    let proposed = || {
        let mut plan = plan::propose(&ir).unwrap();
        plan.arrange(&ir, Evaluation::default(), &[]).unwrap();
        plan
    };
    let checked = verify::check(&ir, proposed()).unwrap();
    let comparison = checked
        .parts()
        .1
        .steps
        .iter()
        .position(|s| s.reversed_relation)
        .unwrap();
    let mut exchanged = proposed();
    exchanged.steps[comparison].reversed_relation = false;
    assert_eq!(
        verify::check(&ir, exchanged).err().unwrap().cause,
        Refusal::Unsafe("effect_order")
    );
    let mut wrong_kind = proposed();
    let call = ir
        .ops
        .iter()
        .position(|op| op.effect == Effect::Call)
        .unwrap();
    wrong_kind.steps[call].reversed_relation = true;
    assert_eq!(
        verify::check(&ir, wrong_kind).err().unwrap().cause,
        Refusal::Unsafe("relation_operands")
    );
}

#[test]
fn an_operand_read_too_early_keeps_its_local() {
    use super::super::{
        plan::{self, Action},
        verify,
    };
    // local x = a.k; return b.k + x
    let f = function(
        2,
        vec![
            bc(LOP_GETTABLEKS, 2, 0, 0),
            bc(LOP_NOP, 0, 0, 0),
            bc(LOP_GETTABLEKS, 3, 1, 0),
            bc(LOP_NOP, 0, 0, 0),
            bc(LOP_ADD, 4, 3, 2),
            bc(LOP_RETURN, 4, 2, 0),
        ],
    );
    let ir = build(ProtoId(0), &f).unwrap();
    let mut plan = plan::propose(&ir).unwrap();
    assert_eq!(plan.steps[0].action, Action::Inline);
    assert_eq!(
        verify::check(&ir, plan::propose(&ir).unwrap()).err().unwrap().cause,
        Refusal::Unsafe("effect_order")
    );
    plan.arrange(&ir, Evaluation::default(), &[]).unwrap();
    // Only the first lookup needs a statement of its own.
    assert_eq!(plan.steps[0].action, Action::Bind);
    assert_eq!(plan.steps[1].action, Action::Inline);
    verify::check(&ir, plan).unwrap();
}

#[test]
fn immutable_cell_facts_are_slot_specific_and_never_cover_a_field_read() {
    use super::super::{facts::Facts, input::Input, plan, verify};
    let Input::Program(input) = Input::read(
        include_bytes!("../../../tests/fixtures/checked_order.luaubc"),
        1,
        Default::default(),
    )
    .unwrap() else {
        panic!()
    };
    let (facts, _) = Facts::build(input, false).unwrap();
    let mut chunk = match Input::read(
        include_bytes!("../../../tests/fixtures/checked_order.luaubc"),
        1,
        Default::default(),
    )
    .unwrap()
    {
        Input::Program(input) => input.into_chunk(),
        _ => panic!(),
    };
    // An ordinary callee fetched after its arguments: every ordered read
    // before it is out of place.
    for proto in [4, 6] {
        for instruction in &mut chunk.functions[proto].instructions {
            if matches!(opcode(*instruction), LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3) {
                *instruction = bc(LOP_NOP, 0, 0, 0);
            }
        }
    }
    let replay = |proto: usize, readonly: &[bool]| {
        let ir = for_output(ProtoId(proto as u32), &chunk.functions[proto]).unwrap();
        let plan = plan::propose(&ir).unwrap();
        verify::check_evaluation(
            &ir,
            plan,
            Evaluation { readonly },
        )
        .map(|_| ())
        .map_err(|issue| issue.cause)
    };
    let expected = Err(Refusal::Unsafe("effect_order"));
    assert_eq!(facts.captures.readonly[4], [true, true]);
    assert_eq!(replay(4, &facts.captures.readonly[4]), Ok(()));
    assert_eq!(replay(4, &[true]), expected);
    assert_eq!(replay(4, &[false, true]), expected);
    assert_eq!(replay(4, &[true, false]), expected);
    assert_eq!(facts.captures.readonly[6], [true]);
    assert_eq!(replay(6, &facts.captures.readonly[6]), expected);
}

#[test]
fn a_loop_seed_move_needs_storage_independent_of_its_parameter() {
    use super::super::{plan, verify};
    let chunk = chunk(include_bytes!("../../../tests/fixtures/inlined_reductions.luaubc"));
    let ir = for_output(ProtoId(0), &chunk.functions[0]).unwrap();
    let mut proposed = plan::propose(&ir).unwrap();
    let seed = ir
        .ops
        .iter()
        .enumerate()
        .map(|(i, _)| OpId(i as u32))
        .find(|&id| opcode(ir.instruction(id)) == LOP_MOVE)
        .unwrap();
    assert_eq!(proposed.steps[seed.index()].action, plan::Action::Bind);
    let copy = ir.op(seed).writes.start as usize;
    let original = ir.operands(seed)[0];
    assert_ne!(proposed.bindings[copy], proposed.bindings[original.index()]);
    verify::check(&ir, plan::propose(&ir).unwrap()).unwrap();
    assert_eq!(every_version_is_needed(&ir), 4);
    forward(&mut proposed, &ir, seed);
    assert!(verify::check(&ir, proposed).is_err());
}

#[test]
fn reuse_survives_malformed_operands_refused_plans_and_large_inputs() {
    let mut fresh = function(
        1,
        vec![
            ad(LOP_NEWCLOSURE, 1, 0),
            bc(LOP_CAPTURE, 1, 0, 0),
            bc(LOP_RETURN, 1, 2, 0),
        ],
    );
    fresh.functions.push(16);
    let plain = function(1, vec![bc(LOP_RETURN, 0, 2, 0)]);
    let bad = function(0, vec![ad(LOP_LOADN, 1, 5), bc(LOP_RETURN, 0, 2, 0)]);
    let mut many = vec![ad(LOP_LOADN, 0, 42); super::layout::SMALL_FRAME];
    many.push(bc(LOP_RETURN, 0, 2, 0));
    let wide = function(0, many);
    let mut workspace = Workspace::default();
    let id = ProtoId(17);
    let mut address = None;
    let rejection = Pc(0).issue(Refusal::Unsupported("refused_test_plan"));
    let result = workspace.with_output(id, &fresh, |ir| {
        assert_eq!(ir.captures.len(), 1);
        address = Some(ir.ops.as_ptr());
        Err::<(), _>(rejection)
    });
    assert_eq!(result, Err(rejection));
    workspace
        .with_output(ProtoId(18), &plain, |ir| {
            assert_eq!(Some(ir.ops.as_ptr()), address);
            super::full::same_ir(&for_output(ProtoId(18), &plain).unwrap(), ir);
            Ok(())
        })
        .unwrap();
    workspace
        .with_output(ProtoId(19), &wide, |ir| {
            assert_ne!(Some(ir.ops.as_ptr()), address);
            Ok(())
        })
        .unwrap();
    workspace
        .with_output(ProtoId(20), &plain, |ir| {
            assert_eq!(Some(ir.ops.as_ptr()), address);
            Ok(())
        })
        .unwrap();
    assert_eq!(
        workspace.with_output(id, &bad, |_| panic!("unexpected callback")),
        Err::<(), _>(Pc(1).issue(Refusal::Unsupported("unbound_register")))
    );
    workspace
        .with_output(id, &fresh, |ir| {
            super::full::same_ir(&for_output(id, &fresh).unwrap(), ir);
            Ok(())
        })
        .unwrap();
}

#[test]
fn a_large_allocation_is_released_even_if_it_contains_only_one_value() {
    let mut buf = Vec::<u64>::with_capacity(8192);
    buf.push(1);
    crate::engine::scratch::empty(&mut buf);
    assert_eq!(buf.capacity(), 0);
    let mut plain = vec![9u32; 16];
    let p = plain.as_ptr();
    crate::engine::scratch::empty(&mut plain);
    assert_eq!(plain.len(), 0);
    assert_eq!(plain.as_ptr(), p);
}

#[test]
fn a_rejected_plan_never_seeds_the_following_replay() {
    use super::super::{input::Input, plan, verify};
    let chunk = chunk(include_bytes!("../../../tests/fixtures/guarded_results.luaubc"));
    let ir = build(ProtoId(0), &chunk.functions[0]).unwrap();
    let call = ir
        .ops
        .iter()
        .position(|op| op.effect == Effect::Call)
        .unwrap();
    let plain = function(1, vec![bc(LOP_RETURN, 0, 2, 0)]);
    let small = build(ProtoId(1), &plain).unwrap();
    let mut builder = plan::Workspace::default();
    let mut replay = verify::Workspace::default();
    for defect in [
        "valid",
        "identity",
        "storage",
        "open_tail",
        "arity",
        "input",
        "valid",
    ] {
        let mut plan = plan::propose_in(&ir, &[], &Default::default(), &mut builder).unwrap();
        let mut fresh = plan::propose(&ir).unwrap();
        for p in [&mut plan, &mut fresh] {
            match defect {
                "identity" => p.proto = ProtoId(90),
                "storage" => p.bindings[0] = None,
                "open_tail" => p.steps[call].tail = None,
                "arity" => p.steps[call].demand = Some(Demand::One),
                "input" => *p.inputs.last_mut().unwrap() = ValueId(u32::MAX),
                _ => {}
            }
        }
        let reference = verify::check(&ir, fresh).err();
        let trial = verify::check_in(&ir, plan, Evaluation::default(), &mut replay);
        assert_eq!(reference.as_ref(), trial.as_ref().err(), "{defect}");
        assert_eq!(trial.is_ok(), defect == "valid");
        if let Ok(verified) = trial {
            verified.recycle(&mut builder);
        }
        for current in [&small, &ir] {
            let p = plan::propose_in(current, &[], &Default::default(), &mut builder).unwrap();
            let verified =
                verify::check_in(current, p, Evaluation::default(), &mut replay).unwrap();
            let (_, checked) = verified.parts();
            let expected = plan::propose(current).unwrap();
            assert_eq!(checked.steps, expected.steps);
            assert_eq!(checked.inputs, expected.inputs);
            assert_eq!(checked.bindings, expected.bindings);
            assert_eq!(checked.binding_count, expected.binding_count);
            verified.recycle(&mut builder);
        }
    }
}
