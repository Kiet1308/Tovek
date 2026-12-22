use super::*;
use crate::{
    deserializer::{chunk::Chunk, function::Function},
    engine::{
        calls,
        decide::{self, control},
        input::Input,
        program::Program,
        ssa,
    },
};

/// `tests/fixtures/control_shapes.luau` at -O1 -g1.
const SHAPES: &[u8] = include_bytes!("../../../../tests/fixtures/control_shapes.luaubc");
/// `tests/fixtures/control_past_code.luau` at -O2 -g1: the small functions are
/// copied into those that call them.
const PAST_CODE: &[u8] = include_bytes!("../../../../tests/fixtures/control_past_code.luaubc");

fn read(bytes: &[u8]) -> Chunk<'_> {
    match Input::read(bytes, 1, Default::default()) {
        Ok(Input::Program(program)) => program.into_chunk(),
        _ => panic!("no program"),
    }
}

/// Plan the function called so, derive its edges again and outline it. A lone
/// letter is a statement or a test: `s`, `t`.
fn outline(bytes: &[u8], name: &str, put_back: bool) -> String {
    outline_of(&read(bytes), name, put_back)
}

fn outline_of(chunk: &Chunk<'_>, name: &str, put_back: bool) -> String {
    let program = Program::new(chunk, 1, false);
    let named = |id: &u32| program.name(ProtoId(*id)) == Some(name.as_bytes());
    let id = ProtoId((0..program.protos.len() as u32).find(named).expect("a function of this name"));
    let mut values = ssa::Workspace::default();
    let calls = if put_back { calls::recover(&program, Default::default(), &mut values) } else { Default::default() };
    let ir = ssa::build(&program, id, calls.calls(id), &mut values).expect("it can be built");
    let (mut work, mut plan) = (decide::Workspace::default(), Plan::default());
    work.uncut(&ir);
    control(&program, &ir, &mut work, &mut plan).expect("it can be planned");
    oracle::check(&ir, &plan).unwrap();
    text(&ir, &plan)
}

fn text(ir: &Ir<'_>, plan: &Plan) -> String {
    let node = |id: NodeId| condition(plan, id);
    let mut out = String::new();
    // What closes behind each block.
    let mut open: Vec<(u32, String, Option<u32>)> = Vec::new();
    let (mut loops, mut tails) = (plan.loops.iter().peekable(), plan.tails.iter().enumerate().collect::<Vec<_>>());
    for at in 0..=ir.blocks.len() as u32 {
        while let Some((_, close, more)) = open.pop_if(|(end, ..)| *end == at) {
            out += &close;
            if let Some(end) = more {
                out += "else{";
                open.push((end, "}".into(), None));
            }
        }
        let Some(block) = ir.blocks.get(at as usize) else { break };
        while let Some(lasting) = loops.next_if(|lasting| lasting.head.0 == at && lasting.kind != LoopKind::For) {
            let (begin, close) = match lasting.kind {
                LoopKind::While { test, .. } => (format!("while({}){{", node(test)), "}".into()),
                LoopKind::Repeat { test, .. } => ("repeat{".into(), format!("}}until({})", node(test))),
                _ => ("loop{".into(), "}".into()),
            };
            out += &begin;
            open.push((lasting.latch.0 + 1, close, None));
        }
        tails.retain(|&(_, tail)| {
            if tail.tail.0 != at {
                return true;
            }
            match tail.how {
                How::Flag(flag) => {
                    out += &format!("unless{}{{", flag.0);
                    open.push((tail.join.0, "}".into(), None));
                }
                How::Further(flag) => out += &format!("if{}{{break}}", flag.0),
            }
            false
        });
        if !block.live {
            continue;
        }
        let states = |at: usize| matches!(plan.acts[at], Act::Store | Act::Statement);
        out.extend(block.ops.range().filter(|&at| states(at)).map(|_| 's'));
        let leave = |how: Leave| match how {
            Leave::Break => "break".to_string(),
            Leave::Continue => "continue".into(),
            Leave::Return(_) => "return".into(),
            Leave::Past(id) => match plan.tails[id.index()].how {
                How::Flag(flag) | How::Further(flag) => format!("set{}", flag.0),
            },
        };
        match plan.ends[at as usize] {
            End::Next | End::Operand | End::Header | End::Step => {}
            End::Choose(id) => out += &format!("[{}]", node(plan.choices[id.index()].tree)),
            End::If { test, split, after, .. } => {
                out += &format!("if({}){{", node(test));
                open.push((split.0, "}".into(), (after > split).then_some(after.0)));
            }
            End::Leave { how, test: NodeId::NONE } => out += &leave(how),
            End::Leave { how, test } => out += &format!("if({}){{{}}}", node(test), leave(how)),
            End::Idle(test) => out += &format!("if({}){{}}", node(test)),
            End::For => {
                out += "for{";
                open.push((loops.next().expect("its loop").latch.0 + 1, "}".into(), None));
            }
            End::Return => out += "return",
        }
    }
    out
}

fn condition(plan: &Plan, id: NodeId) -> String {
    let node = |id| condition(plan, id);
    match plan.nodes[id.index()] {
        Node::Test(_) => "t".into(),
        Node::Value { .. } => "v".into(),
        Node::Not(a) => format!("!{}", node(a)),
        Node::And(a, b) => format!("({}&{})", node(a), node(b)),
        Node::Or(a, b) => format!("({}|{})", node(a), node(b)),
        Node::Select(a, b, c) => format!("({}?{}:{})", node(a), node(b), node(c)),
    }
}

#[track_caller]
fn shape(name: &str, wanted: &str) {
    assert_eq!(outline(SHAPES, name, false), wanted);
}

#[track_caller]
fn past(name: &str, wanted: &str) {
    assert_eq!(outline(PAST_CODE, name, false), wanted);
}

#[test]
fn an_arm_that_goes_on_behind_its_test_has_no_else() {
    shape("leaves_inside", "if(!t){ssif(!t){sreturn}}sreturn");
}

#[test]
fn a_variable_that_was_there_is_not_handed_on() {
    // `max = max or min` would leave `min` out.
    shape("tested_before", "if((!t&t)){}return");
    shape("joined_before", "if(t){ss}else{s}if(t){}return");
    // Something ran between the store and the test.
    shape("used_between", "sif(!t){}return");
    shape("tested_both_ways", "if(t){if(!t){s}}sreturn");
}

#[test]
fn a_store_on_a_line_above_the_test_is_a_statement() {
    shape("stored_above_the_test", "if(!t){}return");
}

#[test]
fn a_call_put_back_has_no_line_that_tells_anything() {
    assert_eq!(outline(PAST_CODE, "call_in_a_choice", true), "[((t&t)|v)]sreturn");
}

#[test]
fn a_store_that_one_way_takes_along_is_no_operand() {
    shape("stored_on_one_way", "if(t){if(t){return}}return");
    shape("loaded_on_one_way", "if(t){if(t){return}}return");
    shape("read_behind_the_loop", "loop{sif(!t){break}s}return");
}

#[test]
fn a_value_the_arm_reads_is_no_part_of_its_condition() {
    shape("read_in_the_arm", "if(t){if(t){s}}return");
}

#[test]
fn either_side_of_a_condition_can_be_negated() {
    shape("not_or", "if((!t|t)){s}return");
}

#[test]
fn a_boolean_on_a_line_above_the_test_is_a_statement() {
    shape("declared_above", "if(t){}return");
}

#[test]
fn a_jump_that_skips_the_test_makes_no_repeat() {
    shape("skipped_test", "loop{sif(t){s}else{if(t){s}else{if(t){break}}}}return");
}

#[test]
fn a_continue_in_a_repeat_runs_the_test() {
    shape("until_reached_by_continue", "repeat{if(t){if(t){continue}}}until(t)return");
}

#[test]
fn of_loops_that_begin_together_the_inner_has_the_test() {
    shape("loops_that_begin_together", "repeat{while(t){s}}until(t)return");
    shape("out_of_loops_that_begin_together", "loop{while(t){s}break}sreturn");
}

#[test]
fn a_loop_nothing_goes_round_stays_one() {
    shape("goes_round_never", "while(t){return}return");
}

/// `return x[1] and 1 or y[1]` in a `while true`, whose jump back was sent on to
/// where `or` goes on: the other way into the `return` is one from outside.
#[test]
fn a_loop_jumped_into_that_nothing_goes_round_is_none() {
    let mut chunk = read(SHAPES);
    let named = |function: &Function| chunk.string_table.get(function.function_name.wrapping_sub(1)) == Some(&&b"goes_round_never"[..]);
    let id = chunk.functions.iter().position(named).expect("a function of this name");
    let word = |op_code, a, b, c| Instruction::BC { op_code, a, b, c, aux: 0 };
    let jump = |op_code, a, d| Instruction::AD { op_code, a, d, aux: 0 };
    let function = &mut chunk.functions[id];
    (function.num_parameters, function.max_stack_size) = (2, 4);
    (function.line_gap_log2, function.line_info_delta, function.abs_line_info_delta) = (None, None, None);
    function.instructions = vec![
        word(LOP_GETTABLEN, 3, 0, 0),
        jump(LOP_JUMPIF, 3, 1),
        jump(LOP_JUMP, 0, 2),
        jump(LOP_LOADN, 2, 1),
        jump(LOP_JUMP, 0, 1),
        word(LOP_GETTABLEN, 2, 1, 0),
        word(LOP_RETURN, 2, 2, 0),
        jump(LOP_JUMPBACK, 0, -3),
        word(LOP_RETURN, 0, 1, 0),
    ];
    assert_eq!(outline_of(&chunk, "goes_round_never", false), "if(t){}else{}return");
}

#[test]
fn a_choice_can_stand_right_before_a_jump() {
    shape("breaks_behind_a_choice", "for{if(t){[(t?v:v)]break}s}sreturn");
}

#[test]
fn a_constant_ends_its_operand_without_a_test() {
    shape("rest_of_a_choice", "[((t&t)|((t&((t&v)|(t&v)))|v))]return");
}

#[test]
fn a_table_is_one_operand_with_the_choices_in_it() {
    shape("table_that_holds_a_choice", "[((t&t)|v)]return");
    shape("condition_of_a_choice", "if((t&t)){s}else{s}return");
    shape("loop_condition", "while((t&!t)){s}return");
    shape("choice_below_a_boolean", "[(t&(t&v))]return");
}

#[test]
fn an_if_over_several_lines_is_no_part_of_a_condition() {
    shape("choice_on_several_lines", "if(t){[(t?v:v)]if(t){s}}return");
}

#[test]
fn an_empty_arm_stays_in_its_chain() {
    shape("chain_with_an_empty_arm", "if(t){s}else{if(t){}else{if(t){s}}}return");
}

#[test]
fn arms_with_more_than_a_value_are_statements() {
    shape("arms_behind_a_statement", "if(t){s}else{if(t){}else{}}return");
}

#[test]
fn what_an_arm_jumps_past_is_its_else() {
    shape("arm_before_a_return", "if(t){ss}else{s}return");
    // The arm ends with a `continue`, and tests in it go past the `else`.
    shape("continue_behind_a_way_out", "for{if(t){if(t){if(t){s}else{scontinue}}else{scontinue}}else{s}s}return");
}

#[test]
fn a_test_without_arms_is_kept() {
    shape("both_ways", "if(t){}return");
}

#[test]
fn what_an_exit_skips_runs_under_a_flag() {
    past("found_in_a_loop", "for{if(t){set0}}unless0{s}sreturn");
    // Out of two arms: the rest of each.
    past("nested", "if(t){sif(t){sset0}unless0{s}}unless0{s}sreturn");
    // A `continue` would leave out what stands above the test in its block.
    past("to_the_end_of_a_repeat", "repeat{if(t){if(t){sset0}unless0{s}}unless0{s}s}until(t)return");
}

#[test]
fn an_exit_leaves_every_loop_on_its_way() {
    past("out_of_two_loops", "repeat{for{set0}if0{break}}until(t)unless0{}sreturn");
}

#[test]
fn an_exit_into_an_else_undoes_it() {
    past("two_ways_out", "if(t){if(t){}else{if(t){s}}if(t){sreturn}}sreturn");
}
