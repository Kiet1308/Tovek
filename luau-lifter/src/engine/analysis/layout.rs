//! Partition VM words into indivisible operations before discovering blocks.
//! The CFG keeps both edges of a conditional, even with one destination.

use super::super::ir::*;
use crate::{deserializer::function::Function, instruction::Instruction, op_code::OpCode::*};

const MAX_WORDS: usize = 32 * 1024;
const MAX_LINEAR_WORDS: usize = 64 * 1024;
const MAX_BLOCKS: usize = 4096;
pub(super) const SMALL_FRAME: usize = 32768;

/// Long initialization routines can consist entirely of independent
/// stores. There is no parameter propagation, control-flow search or
/// backward MOVE search in this family. Walk real opcodes only, skipping
/// their AUX words. Check the plan's binding and expression limits as usual.
pub(in crate::engine) fn fits_direct(f: &Function) -> bool {
    let code = &f.instructions;
    if code.len() <= SMALL_FRAME {
        return true;
    }
    if code.len() > MAX_LINEAR_WORDS || f.num_upvalues != 0 || f.num_parameters != 0 {
        return false;
    }
    let mut at = 0;
    while let Some(&instruction) = code.get(at) {
        let op = opcode(instruction);
        match op {
            LOP_RETURN => return at + 1 == code.len(),
            LOP_LOADB if branch(instruction).is_none() => {}
            LOP_NOP | LOP_PREPVARARGS | LOP_LOADN | LOP_LOADK | LOP_LOADNIL | LOP_GETIMPORT
            | LOP_GETGLOBAL | LOP_SETGLOBAL | LOP_NEWTABLE | LOP_DUPTABLE | LOP_GETTABLEKS
            | LOP_GETTABLE | LOP_GETTABLEN | LOP_SETTABLEKS | LOP_SETTABLE | LOP_SETTABLEN
            | LOP_CALL | LOP_CALLFB | LOP_LOADKX | LOP_NOT | LOP_MINUS | LOP_LENGTH
            | LOP_CONCAT | LOP_ADD | LOP_SUB | LOP_MUL | LOP_DIV | LOP_MOD | LOP_IDIV | LOP_POW
            | LOP_ADDK | LOP_SUBK | LOP_MULK | LOP_DIVK | LOP_MODK | LOP_IDIVK | LOP_POWK
            | LOP_SUBRK | LOP_DIVRK => {}
            _ => return false,
        }
        at += 1 + usize::from(op.has_aux());
    }
    false
}

/// Taken offset from the word after the opcode, and whether a fallthrough
/// exists. FORNPREP actually tests the initial index, even before the first
/// iteration. This is the VM graph, before loop reconstruction.
fn branch(instruction: Instruction) -> Option<(i32, bool)> {
    match instruction {
        Instruction::BC {
            op_code: LOP_LOADB,
            c,
            ..
        } if c != 0 => Some((i32::from(c), false)),
        Instruction::AD {
            op_code: LOP_JUMP | LOP_JUMPBACK | LOP_FORGPREP | LOP_FORGPREP_NEXT | LOP_FORGPREP_INEXT,
            d,
            ..
        } => Some((i32::from(d), false)),
        Instruction::AD {
            op_code:
                LOP_JUMPIF | LOP_JUMPIFNOT | LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT
                | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB
                | LOP_JUMPXEQKN | LOP_JUMPXEQKS | LOP_FORNPREP | LOP_FORNLOOP | LOP_FORGLOOP,
            d,
            ..
        } => Some((i32::from(d), true)),
        Instruction::E {
            op_code: LOP_JUMPX,
            e,
        } => Some((e, false)),
        _ => None,
    }
}

fn after(code: &[Instruction], pc: Pc) -> Result<usize, Issue> {
    let op = opcode(code[pc.index()]);
    let mut end = pc.index() + 1 + usize::from(op.has_aux());
    match op {
        LOP_NAMECALL | LOP_NAMECALLUDATA => {
            let Some(call @ (LOP_CALL | LOP_CALLFB)) = code.get(end).copied().map(opcode) else {
                return Err(pc.issue(Refusal::Unsafe("method_without_call")));
            };
            end += 1 + usize::from(call.has_aux());
        }
        LOP_NEWCLOSURE | LOP_DUPCLOSURE => {
            while code.get(end).copied().map(opcode) == Some(LOP_CAPTURE) {
                end += 1;
            }
        }
        LOP_CAPTURE => return Err(pc.issue(Refusal::Unsafe("unowned_capture"))),
        LOP_CMPPROTO | LOP_FASTPCALL | LOP_BREAK | LOP_NATIVECALL | LOP__COUNT => {
            return Err(pc.issue(Refusal::Unsupported("specialized_opcode")));
        }
        _ => {}
    }
    if end > code.len() {
        return Err(pc.issue(Refusal::Unsafe("truncated_operation")));
    }
    Ok(end)
}

fn edge(ir: &mut FunctionIr<'_>, source: BlockId, pc: usize, kind: EdgeKind) {
    let target = ir.op(ir.by_pc[pc]).block;
    let id = EdgeId(ir.edges.len() as u32);
    ir.blocks[target.index()].incoming.push(id);
    ir.edges.push(Edge {
        source,
        target,
        kind,
    });
}

/// The compiler spells a relational result with a branch over LOADB
/// and a second LOADB that it skips. Consume the pair only for output.
/// The inverse matcher still needs the unfused instruction boundaries.
fn comparison(code: &[Instruction], start: usize, next: usize) -> Option<Comparison> {
    let Instruction::AD {
        op_code, d: 2, aux, ..
    } = code[start]
    else {
        return None;
    };
    let jumps_on_true = match op_code {
        LOP_JUMPIFEQ | LOP_JUMPIFLT | LOP_JUMPIFLE => true,
        LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLT | LOP_JUMPIFNOTLE => false,
        LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN | LOP_JUMPXEQKS => aux >> 31 == 0,
        _ => return None,
    };
    let [
        Instruction::BC {
            op_code: LOP_LOADB,
            a,
            b,
            c: 1,
            ..
        },
        Instruction::BC {
            op_code: LOP_LOADB,
            a: other,
            b: alt,
            c: 0,
            ..
        },
    ] = code.get(next..next + 2)?
    else {
        return None;
    };
    (a == other && matches!((*b, *alt), (0, 1) | (1, 0))).then_some(Comparison {
        result: Reg(*a),
        negate: (*b == 1) == jumps_on_true,
    })
}

pub(super) fn layout<'a>(
    proto: ProtoId,
    f: &'a Function,
    for_output: bool,
    workspace: &mut super::Workspace<'a>,
) -> Result<FunctionIr<'a>, Issue> {
    let code = &f.instructions;
    if code.is_empty() || (code.len() > MAX_WORDS && !(for_output && fits_direct(f))) {
        return Err(Pc(0).issue(Refusal::Budget("words")));
    }
    let mut ir = workspace.start(proto, code, &f.constants);
    let ops = &mut ir.ops;
    let by_pc = &mut ir.by_pc;
    let leaders = &mut workspace.leaders;
    leaders.clear();
    leaders.resize(code.len() + 1, false);
    let mut entry_loop = false;
    leaders[0] = true;
    while by_pc.len() < code.len() {
        let pc = Pc(by_pc.len() as u32);
        let mut end = after(code, pc)?;
        let instruction = code[pc.index()];
        let comparison = if for_output {
            comparison(code, pc.index(), end)
        } else {
            None
        };
        let form = if let Some(test) = comparison {
            end += 2;
            Form::Boolean(test)
        } else if for_output {
            super::loops::decode(code, pc)?
        } else {
            Form::Plain
        };
        if let Form::For(pair) = form {
            leaders[pair.step.index()] = true;
        }
        if comparison.is_none()
            && let Some((offset, _)) = branch(instruction)
        {
            let target = (pc.index() + 1).wrapping_add_signed(offset as isize);
            if target >= code.len() {
                return Err(pc.issue(Refusal::Unsafe("branch_target")));
            }
            entry_loop |= for_output && target == 0 && opcode(instruction) == LOP_JUMPBACK;
            leaders[target] = true;
            leaders[end] = true;
        } else if opcode(instruction) == LOP_RETURN {
            leaders[end] = true;
        }
        by_pc.resize(end, OpId(ops.len() as u32));
        ops.push(Op {
            pc,
            end: Pc(end as u32),
            block: BlockId(0),
            effect: Effect::Pure,
            reads: Span::default(),
            writes: Span::default(),
            consumes: None,
            produces: None,
            closure: None,
            form,
        });
    }
    let blocks = &mut ir.blocks;
    if entry_loop {
        // A loop starting at PC zero still has two distinct initial and
        // repeated inputs. Its incoming edge owns no synthetic VM word.
        blocks.push(Block {
            ops: Span::default(),
            outgoing: Span::default(),
            incoming: Vec::new(),
        });
    }
    for (i, op) in ops.iter_mut().enumerate() {
        if leaders[op.pc.index()] {
            if blocks.len() >= MAX_BLOCKS {
                return Err(op.pc.issue(Refusal::Budget("blocks")));
            }
            blocks.push(Block {
                ops: Span::between(i, i),
                incoming: Vec::new(),
                outgoing: Span::default(),
            });
        }
        if leaders[op.pc.index() + 1..op.end.index()].contains(&true) {
            return Err(op.pc.issue(Refusal::Unsafe("split_operation")));
        }
        op.block = BlockId((blocks.len() - 1) as u32);
        blocks[op.block.index()].ops.end += 1;
    }
    let n = ops.len();
    ir.edges.reserve(blocks.len());
    ir.values.reserve(n + usize::from(f.num_parameters));
    ir.reads.reserve(n);
    ir.cells.extend((0..f.num_upvalues).map(Cell::Upvalue));
    for i in 0..ir.blocks.len() {
        let source = BlockId(i as u32);
        if i == 0 && entry_loop {
            edge(&mut ir, source, 0, EdgeKind::Next);
            ir.blocks[0].outgoing = Span::between(0, 1);
            continue;
        }
        let last = OpId(ir.blocks[i].ops.end - 1);
        let pc = ir.op(last).pc;
        let instruction = ir.instruction(last);
        let start = ir.edges.len();
        let transfer = match ir.op(last).form {
            Form::Boolean(_) => None,
            // Generic prep enters the iterator step even on its first
            // trip. A normalized header represents that first call, too.
            Form::For(pair) if !pair.numeric => Some(((pair.step.0 + 1 - pc.0) as i32, true)),
            _ => branch(instruction),
        };
        let fallthrough = match transfer {
            Some((offset, conditional)) => {
                let target = (pc.index() + 1).wrapping_add_signed(offset as isize);
                edge(
                    &mut ir,
                    source,
                    target,
                    if conditional {
                        EdgeKind::Taken
                    } else {
                        EdgeKind::Jump
                    },
                );
                conditional.then_some(EdgeKind::Fallthrough)
            }
            None if opcode(instruction) == LOP_RETURN => None,
            None => Some(EdgeKind::Next),
        };
        if let Some(kind) = fallthrough {
            let next = ir.op(last).end.index();
            if next >= code.len() {
                return Err(pc.issue(Refusal::Unsupported("implicit_exit")));
            }
            edge(&mut ir, source, next, kind);
        }
        ir.blocks[i].outgoing = Span::between(start, ir.edges.len());
    }
    if for_output {
        drop_unreachable(&mut ir);
    }
    if !ir.blocks[0].incoming.is_empty() {
        // A virtual entry with separate initial arguments is required.
        return Err(Pc(0).issue(Refusal::Unsupported("entry_backedge")));
    }
    Ok(ir)
}

/// Luau keeps the jumps it compiles after a `break`. They lead nowhere from
/// nowhere: forget their edges, and those of what only they enter.
fn drop_unreachable(ir: &mut FunctionIr<'_>) {
    let count = ir.blocks.len();
    let mut reached = vec![false; count];
    let mut pending = vec![0usize];
    while let Some(block) = pending.pop() {
        if std::mem::replace(&mut reached[block], true) {
            continue;
        }
        pending.extend(
            ir.successors(BlockId(block as u32))
                .iter()
                .map(|edge| edge.target.index()),
        );
    }
    if reached.iter().all(|&reached| reached) {
        return;
    }
    for block in 0..count {
        let edges = &ir.edges;
        if reached[block] {
            ir.blocks[block]
                .incoming
                .retain(|edge| reached[edges[edge.index()].source.index()]);
        } else {
            ir.blocks[block].incoming.clear();
        }
    }
}
