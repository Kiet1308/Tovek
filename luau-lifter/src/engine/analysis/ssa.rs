//! Demand-driven block parameters. The register file of a finished block
//! holds its outgoing versions. A read of a live-in creates a pending block
//! parameter. Once all blocks are sealed, process those requests with an
//! iterative queue, including ones discovered through back edges.

use super::super::ir::*;

const UNSET: ValueId = ValueId(u32::MAX);
const MAX_STATES: usize = 256 * 1024;
pub(super) const MAX_OPERANDS: usize = 256 * 1024;

pub(super) struct Versions {
    width: usize,
    outgoing: Vec<ValueId>,
    pending: Vec<ValueId>,
}

impl Versions {
    pub fn new(ir: &mut FunctionIr<'_>, width: u8, parameters: u8) -> Result<Self, Issue> {
        let width = usize::from(width);
        let slots = width * ir.blocks.len();
        if slots > MAX_STATES {
            return Err(Pc(0).issue(Refusal::Budget("register_states")));
        }
        let mut state = Self {
            width,
            outgoing: vec![UNSET; slots],
            pending: Vec::new(),
        };
        for r in 0..parameters {
            state.write(ir, BlockId(0), Reg(r), Definition::Parameter, Pc(0))?;
        }
        Ok(state)
    }

    fn slot(&self, block: BlockId, reg: Reg, pc: Pc) -> Result<usize, Issue> {
        let index = usize::from(reg.0);
        if index >= self.width {
            return Err(pc.issue(Refusal::Unsafe("register_outside_frame")));
        }
        Ok(block.index() * self.width + index)
    }

    pub fn write(
        &mut self,
        ir: &mut FunctionIr<'_>,
        block: BlockId,
        reg: Reg,
        definition: Definition,
        pc: Pc,
    ) -> Result<ValueId, Issue> {
        let slot = self.slot(block, reg, pc)?;
        if ir.values.len() >= MAX_OPERANDS {
            return Err(pc.issue(Refusal::Budget("definitions")));
        }
        let id = ValueId(ir.values.len() as u32);
        ir.values.push(Value {
            reg,
            definition,
            uses: 0,
        });
        self.outgoing[slot] = id;
        Ok(id)
    }

    pub fn read(
        &mut self,
        ir: &mut FunctionIr<'_>,
        block: BlockId,
        reg: Reg,
        pc: Pc,
    ) -> Result<ValueId, Issue> {
        let value = self.outgoing[self.slot(block, reg, pc)?];
        if value != UNSET {
            return Ok(value);
        }
        if ir.blocks[block.index()].incoming.is_empty() {
            // Never guess that reading an uninitialized slot supplies nil.
            return Err(pc.issue(Refusal::Unsupported("unbound_register")));
        }
        let placeholder = Definition::Join {
            block,
            inputs: Span::default(),
        };
        let id = self.write(ir, block, reg, placeholder, pc)?;
        self.pending.push(id);
        Ok(id)
    }

    pub fn seal(mut self, ir: &mut FunctionIr<'_>) -> Result<(), Issue> {
        if self.pending.is_empty() {
            count_uses(ir);
            return Ok(());
        }
        let mut next = 0;
        while next < self.pending.len() {
            let id = self.pending[next];
            next += 1;
            let Value {
                reg,
                definition: Definition::Join { block, .. },
                ..
            } = *ir.value(id)
            else {
                return Err(Pc(0).issue(Refusal::Unsafe("lost_parameter")));
            };
            let pc = ir.ops[ir.blocks[block.index()].ops.start as usize].pc;
            let start = ir.incoming.len();
            if start + ir.blocks[block.index()].incoming.len() > MAX_OPERANDS {
                return Err(pc.issue(Refusal::Budget("edge_arguments")));
            }
            for i in 0..ir.blocks[block.index()].incoming.len() {
                let edge = ir.blocks[block.index()].incoming[i];
                let source = ir.edges[edge.index()].source;
                let value = self.read(ir, source, reg, pc)?;
                ir.incoming.push(Incoming { edge, value });
            }
            let inputs = Span::between(start, ir.incoming.len());
            ir.values[id.index()].definition = Definition::Join { block, inputs };
        }
        simplify(ir, &self.pending)?;
        count_uses(ir);
        Ok(())
    }
}

fn count_uses(ir: &mut FunctionIr<'_>) {
    for &value in &ir.reads {
        ir.values[value.index()].uses += 1;
    }
    for index in 0..ir.values.len() {
        if let Definition::Join { inputs, .. } = ir.values[index].definition {
            for arg in &ir.incoming[inputs.indices()] {
                ir.values[arg.value.index()].uses += 1;
            }
        }
    }
}

/// Walk only affected joins. Each alias points to a distinct canonical
/// value. A loop invariant carried as (initial, self) reduces to initial.
fn simplify(ir: &mut FunctionIr<'_>, pending: &[ValueId]) -> Result<(), Issue> {
    let mut uses = vec![Vec::new(); ir.values.len()];
    for &id in pending {
        if let Definition::Join { inputs, .. } = ir.value(id).definition {
            for arg in &ir.incoming[inputs.indices()] {
                uses[arg.value.index()].push(id);
            }
        }
    }
    let mut fuel = 16 * (ir.incoming.len() + pending.len());
    let mut todo = pending.to_vec();
    while let Some(id) = todo.pop() {
        let Definition::Join { inputs, block } = ir.value(id).definition else {
            continue;
        };
        let pc = ir.ops[ir.blocks[block.index()].ops.start as usize].pc;
        let mut first = None;
        let mut trivial = true;
        for arg in &ir.incoming[inputs.indices()] {
            let value = canonical(&mut ir.values, arg.value, pc, &mut fuel)?;
            if value == id {
                continue;
            }
            if first.is_some_and(|other| value != other) {
                trivial = false;
                break;
            }
            first = Some(value);
        }
        if trivial {
            let Some(value) = first else {
                return Err(pc.issue(Refusal::Unsupported("cyclic_value_without_entry")));
            };
            ir.values[id.index()].definition = Definition::Alias(value);
            let affected = std::mem::take(&mut uses[id.index()]);
            if matches!(ir.value(value).definition, Definition::Join { .. }) {
                fuel = fuel
                    .checked_sub(affected.len())
                    .ok_or_else(|| pc.issue(Refusal::Budget("join_work")))?;
                uses[value.index()].extend_from_slice(&affected);
            }
            todo.extend(affected);
        }
    }
    fuel += (ir.reads.len() + ir.incoming.len() + ir.captures.len() + pending.len()) * 4;
    for &id in pending {
        canonical(&mut ir.values, id, Pc(0), &mut fuel)?;
    }
    for value in &mut ir.reads {
        *value = canonical(&mut ir.values, *value, Pc(0), &mut fuel)?;
    }
    for arg in &mut ir.incoming {
        arg.value = canonical(&mut ir.values, arg.value, Pc(0), &mut fuel)?;
    }
    for capture in &mut ir.captures {
        if let Capture::Value(value) = capture {
            *value = canonical(&mut ir.values, *value, Pc(0), &mut fuel)?;
        }
    }
    Ok(())
}

fn canonical(
    values: &mut [Value],
    start: ValueId,
    pc: Pc,
    fuel: &mut usize,
) -> Result<ValueId, Issue> {
    let mut current = start;
    loop {
        *fuel = fuel
            .checked_sub(1)
            .ok_or_else(|| pc.issue(Refusal::Budget("join_work")))?;
        if let Definition::Alias(next) = values[current.index()].definition {
            current = next;
        } else {
            break;
        }
    }
    if start != current {
        values[start.index()].definition = Definition::Alias(current);
    }
    Ok(current)
}
