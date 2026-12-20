//! Test-only reference data flow. The production builder demands a value
//! for a particular read. Here every block receives the full register file,
//! even for dead registers. Each edge has its own state, so swapping phi
//! arguments is detectable even when the union of origins stays identical.
//! Operand decoding is shared. Scheduling, convergence, and origins are not.

use super::*;
use crate::engine::{Limits, input::Input};
use std::collections::BTreeSet;

type Sources = BTreeSet<ValueId>;
type State = Vec<Sources>;

const UNDEFINED: ValueId = ValueId(u32::MAX);

fn merge(into: &mut State, source: &State) {
    for (slot, incoming) in into.iter_mut().zip(source) {
        slot.extend(incoming);
    }
}

fn set_outputs(state: &mut State, ir: &FunctionIr<'_>, op: OpId) {
    // The step of a generic loop writes what its preparation does.
    let pc = ir.op(op).pc;
    let source = (0..ir.ops.len() as u32)
        .map(OpId)
        .find(|&head| matches!(ir.op(head).form, Form::For(pair) if !pair.numeric && pair.step == pc))
        .unwrap_or(op);
    for value in ir.op(source).writes.indices() {
        let info = &ir.values[value];
        assert_eq!(info.definition, Definition::Result(source));
        let slot = &mut state[usize::from(info.reg.0)];
        slot.clear();
        slot.insert(ValueId(value as u32));
    }
}

fn dense_schedule(ir: &FunctionIr<'_>, f: &Function) -> (Vec<State>, Vec<State>) {
    let empty = vec![Sources::new(); usize::from(f.max_stack_size)];
    let mut at_block = vec![empty.clone(); ir.blocks.len()];
    let mut at_edge = vec![empty; ir.edges.len()];
    for (reg, initial) in at_block[0].iter_mut().enumerate() {
        initial.insert(if reg < usize::from(f.num_parameters) {
            assert_eq!(ir.values[reg].definition, Definition::Parameter);
            assert_eq!(ir.values[reg].reg, Reg(reg as u8));
            ValueId(reg as u32)
        } else {
            UNDEFINED
        });
    }
    // A definition can reach every edge on a simple path. The extra pass
    // verifies convergence of the complete sweep, including irreducible CFGs.
    for _ in 0..=ir.blocks.len() {
        let mut changed = false;
        for (index, block) in ir.blocks.iter().enumerate() {
            for incoming in &block.incoming {
                merge(&mut at_block[index], &at_edge[incoming.index()]);
            }
            let mut state = at_block[index].clone();
            for id in block.ops.indices() {
                set_outputs(&mut state, ir, OpId(id as u32));
            }
            for id in block.outgoing.indices() {
                assert_eq!(ir.edges[id].source.index(), index);
                if at_edge[id] != state {
                    at_edge[id].clone_from(&state);
                    changed = true;
                }
            }
        }
        if !changed {
            return (at_block, at_edge);
        }
    }
    panic!("full forward schedule did not converge")
}

fn origins(ir: &FunctionIr<'_>, start: ValueId) -> Sources {
    let mut seen = BTreeSet::new();
    let mut result = Sources::new();
    let mut todo = vec![start];
    while let Some(id) = todo.pop() {
        if !seen.insert(id) {
            continue;
        }
        assert_eq!(ir.value(id).reg, ir.value(start).reg);
        match ir.value(id).definition {
            Definition::Parameter | Definition::Result(_) => {
                result.insert(id);
            }
            Definition::Alias(next) => todo.push(next),
            Definition::Join { inputs, .. } => {
                todo.extend(ir.incoming[inputs.indices()].iter().map(|arg| arg.value))
            }
        }
    }
    result
}

pub(super) fn compare(f: &Function, ir: &FunctionIr<'_>) {
    let (at_block, at_edge) = dense_schedule(ir, f);
    let mut counted = vec![0; ir.values.len()];
    for (index, value) in ir.values.iter().enumerate() {
        if let Definition::Join { block, inputs } = value.definition {
            let incoming = &ir.blocks[block.index()].incoming;
            assert_eq!(inputs.len(), incoming.len());
            let reg = usize::from(value.reg.0);
            assert_eq!(
                origins(ir, ValueId(index as u32)),
                at_block[block.index()][reg]
            );
            for (input, &edge) in ir.incoming[inputs.indices()].iter().zip(incoming) {
                assert_eq!(input.edge, edge);
                assert_eq!(ir.edges[edge.index()].target, block);
                assert_eq!(
                    origins(ir, input.value),
                    at_edge[edge.index()][reg],
                    "edge {edge:?}, r{reg}"
                );
                counted[input.value.index()] += 1;
            }
        }
    }

    let mut next_pc = 0;
    for (index, mut state) in at_block.into_iter().enumerate() {
        for position in ir.blocks[index].ops.indices() {
            let id = OpId(position as u32);
            let op = ir.op(id);
            assert_eq!(op.pc.index(), next_pc);
            assert_eq!(op.block.index(), index);
            assert!(op.pc < op.end);
            for pc in op.pc.index()..op.end.index() {
                assert_eq!(ir.by_pc[pc], id, "lost AUX, CAPTURE or fused word");
            }
            next_pc = op.end.index();
            // Code no edge reaches makes no values: the IR gives it none.
            if ir.unreachable(op.block) {
                assert_eq!((ir.operands(id).len(), op.writes.len()), (0, 0));
                continue;
            }
            let mut reads = ir.operands(id).iter().copied();
            let mut writes = op.writes.indices();
            let mut read = |reg: u8, state: &State| {
                let value = reads.next().expect("missing read");
                assert_eq!(ir.value(value).reg, Reg(reg));
                assert_eq!(
                    origins(ir, value),
                    state[usize::from(reg)],
                    "proto {:?} pc {:?} r{reg}",
                    ir.proto,
                    op.pc
                );
                counted[value.index()] += 1;
                value
            };
            let mut visit = |access, r| match access {
                Access::Read | Access::Copy => {
                    read(r, &state);
                }
                Access::Write => {
                    assert_eq!(ir.values[writes.next().expect("missing write")].reg, Reg(r))
                }
            };
            let top = op.consumes.map(|p| {
                let pack = &ir.packs[p.index()];
                assert_eq!(pack.open_consumer, Some(id));
                assert_eq!(pack.demand, Demand::Open);
                assert_eq!(ir.op(pack.producer).produces, Some(p));
                pack.base.0
            });
            match op.form {
                Form::For(pair) => loops::operands(pair, &mut visit),
                Form::Advance => {}
                _ => {
                    assert!(operations::operands(
                        ir.code,
                        op.pc.index(),
                        top,
                        &mut visit
                    ));
                    if let Form::Boolean(cmp) = op.form {
                        visit(Access::Write, cmp.result.0);
                    }
                }
            }
            assert!(writes.next().is_none());
            set_outputs(&mut state, ir, id);
            // CAPTURE sees the newborn closure, including recursive references.
            if let Some(site) = op.closure {
                let closure = &ir.closures[site.index()];
                assert_eq!(closure.op, id);
                assert_eq!(closure.captures.len(), op.end.index() - op.pc.index() - 1);
                for (word, capture) in ir.code[op.pc.index() + 1..op.end.index()]
                    .iter()
                    .zip(&ir.captures[closure.captures.indices()])
                {
                    let &Instruction::BC {
                        op_code: LOP_CAPTURE,
                        a,
                        b,
                        ..
                    } = word
                    else {
                        panic!()
                    };
                    match (a, *capture) {
                        (0, Capture::Value(value)) => assert_eq!(value, read(b, &state)),
                        (1, Capture::Reference(cell)) => {
                            read(b, &state);
                            assert!(
                                matches!(ir.cells[cell.index()], Cell::Local { reg, .. } if reg == Reg(b))
                            );
                        }
                        (2, Capture::Parent(cell)) => {
                            assert_eq!(ir.cells[cell.index()], Cell::Upvalue(b))
                        }
                        other => panic!("unexpected capture {other:?}"),
                    }
                }
            }
            assert!(reads.next().is_none());
        }
    }
    assert_eq!(next_pc, f.instructions.len());
    for (val, expected) in ir.values.iter().zip(counted) {
        assert_eq!(val.uses, expected);
    }
}

#[test]
fn demand_driven_versions_match_edge_split_full_sweeps() {
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut files = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "luaubc"))
        .collect::<Vec<_>>();
    files.sort();
    let mut programs = 0;
    let mut checked = [0; 2];
    let mut joins = 0;
    let mut split = 0;
    for path in files {
        let bytes = std::fs::read(&path).unwrap();
        let Some(program) = [1, 203].into_iter().find_map(|key| {
            match Input::read(&bytes, key, Limits::default()) {
                Ok(Input::Program(program)) => Some(program.into_chunk()),
                _ => None,
            }
        }) else {
            continue;
        };
        programs += 1;
        let mut workspace = Workspace::default();
        for (index, function) in program.functions.iter().enumerate() {
            if function.instructions.len() > 1024 {
                continue;
            }
            for normalized in [false, true] {
                let id = ProtoId(index as u32);
                let fresh = construct(id, function, normalized, &mut Workspace::default());
                if normalized {
                    let actual = workspace.with_output(id, function, |ir| {
                        same_ir(fresh.as_ref().expect("unexpected acceptance"), ir);
                        Ok(())
                    });
                    assert_eq!(
                        actual.err().as_ref(),
                        fresh.as_ref().err(),
                        "{path:?} prototype {index}"
                    );
                }
                let Ok(ir) = fresh else {
                    continue;
                };
                if usize::from(function.max_stack_size) * ir.blocks.len() > 8192 {
                    continue;
                }
                compare(function, &ir);
                checked[usize::from(normalized)] += 1;
                joins += ir
                    .values
                    .iter()
                    .filter(|val| matches!(val.definition, Definition::Join { .. }))
                    .count();
                split += ir
                    .edges
                    .iter()
                    .filter(|edge| {
                        ir.successors(edge.source).len() > 1
                            && ir.blocks[edge.target.index()].incoming.len() > 1
                    })
                    .count();
            }
        }
    }
    eprintln!(
        "programs={programs} raw={} normalized={} joins={joins} critical_edges={split}",
        checked[0], checked[1]
    );
    assert!(programs >= 166 && checked[0] >= 1074 && checked[1] >= 1070);
    assert!(joins >= 1000 && split >= 2200);
}

/// Compare both directions of every index, not only final source text.
/// The raw instruction and constant slices must be the current prototype's.
pub(super) fn same_ir(a: &FunctionIr<'_>, b: &FunctionIr<'_>) {
    assert_eq!(a.proto, b.proto);
    assert!(std::ptr::eq(a.code, b.code));
    assert!(std::ptr::eq(a.constants, b.constants));
    assert_eq!(a.ops, b.ops);
    assert_eq!(a.by_pc, b.by_pc);
    assert_eq!(a.blocks, b.blocks);
    assert_eq!(a.edges, b.edges);
    assert_eq!(a.reads, b.reads);
    assert_eq!(a.values, b.values);
    assert_eq!(a.incoming, b.incoming);
    assert_eq!(a.packs, b.packs);
    assert_eq!(a.cells, b.cells);
    assert_eq!(a.closures, b.closures);
    assert_eq!(a.captures, b.captures);
}
