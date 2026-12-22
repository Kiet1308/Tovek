use super::*;
use crate::{
    deserializer::chunk::Chunk,
    engine::{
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
fn outline(bytes: &[u8], name: &str) -> String {
    let chunk = read(bytes);
    let program = Program::new(&chunk, 1, false);
    let named = |id: &u32| program.name(ProtoId(*id)) == Some(name.as_bytes());
    let id = ProtoId((0..program.protos.len() as u32).find(named).expect("a function of this name"));
    let ir = ssa::build(&program, id, &[], &mut ssa::Workspace::default()).expect("it can be built");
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
                _ => panic!("another tail"),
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
                _ => panic!("another tail"),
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
    assert_eq!(outline(SHAPES, name), wanted);
}

#[track_caller]
fn past(name: &str, wanted: &str) {
    assert_eq!(outline(PAST_CODE, name), wanted);
}

#[test]
fn print_all() {
    for (bytes, names) in [
        (SHAPES, "leaves_inside tested_before declared_above joined_before skipped_test until_reached_by_continue loops_that_begin_together goes_round_never breaks_behind_a_choice rest_of_a_choice table_that_holds_a_choice condition_of_a_choice choice_on_several_lines loop_condition both_ways"),
        (PAST_CODE, "found_in_a_loop nested two_loops two_ways_out"),
    ] {
        for name in names.split(' ') {
            println!("{name}: {}", outline(bytes, name));
        }
    }
}
