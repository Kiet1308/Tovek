//! Demand-driven block parameters. The register file of a finished block
//! holds its outgoing versions. A read of a live-in creates a pending block
//! parameter. Once all blocks are sealed, process those requests with an
//! iterative queue, including ones discovered through back edges.

use super::super::ir::*;

const UNSET: ValueId = ValueId(u32::MAX);
const MAX_STATES: usize = 256 * 1024;
pub(super) const MAX_OPERANDS: usize = 256 * 1024;

#[derive(Default)]
pub(super) struct Versions {
    width: usize,
    outgoing: Vec<ValueId>,
    pending: Vec<ValueId>,
}

impl Versions {
    pub fn start(
        &mut self,
        ir: &mut FunctionIr<'_>,
        width: u8,
        parameters: u8,
    ) -> Result<(), Issue> {
        let width = usize::from(width);
        let slots = width * ir.blocks.len();
        if slots > MAX_STATES {
            return Err(Pc(0).issue(Refusal::Budget("register_states")));
        }
        self.width = width;
        self.outgoing.clear();
        self.outgoing.resize(slots, UNSET);
        self.pending.clear();
        for r in 0..parameters {
            self.write(ir, BlockId(0), Reg(r), Definition::Parameter, Pc(0))?;
        }
        Ok(())
    }

    pub(super) fn retire(&mut self) {
        self.width = 0;
        crate::engine::scratch::empty(&mut self.outgoing);
        crate::engine::scratch::empty(&mut self.pending);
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

    /// A register holds a value made before from here on.
    pub fn hold(&mut self, block: BlockId, reg: Reg, value: ValueId, pc: Pc) -> Result<(), Issue> {
        let slot = self.slot(block, reg, pc)?;
        self.outgoing[slot] = value;
        Ok(())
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

    pub fn seal(&mut self, ir: &mut FunctionIr<'_>) -> Result<(), Issue> {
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

/// Share the numeric join solver with the general CFG. Keep all original
/// IDs for tracing and rewrite uses only after the complete solution exists.
fn simplify(ir: &mut FunctionIr<'_>, pending: &[ValueId]) -> Result<(), Issue> {
    let aliases = cfg::ssa::trivial::Aliases::solve(
        ir.values.len(),
        pending.iter().rev().map(|&id| {
            let Definition::Join { inputs, .. } = ir.value(id).definition else {
                unreachable!("every pending parameter was sealed")
            };
            (
                id.0,
                ir.incoming[inputs.indices()].iter().map(|a| a.value.0),
            )
        }),
    );
    if let Some(id) = aliases.unseeded() {
        let Definition::Join { block, .. } = ir.value(ValueId(id)).definition else {
            return Err(Pc(0).issue(Refusal::Unsafe("lost_parameter")));
        };
        let pc = ir.ops[ir.blocks[block.index()].ops.start as usize].pc;
        return Err(pc.issue(Refusal::Unsupported("cyclic_value_without_entry")));
    }
    let root = |id: ValueId| ValueId(aliases.value(id.0));
    for &id in pending {
        let value = root(id);
        if id != value {
            ir.values[id.index()].definition = Definition::Alias(value);
        }
    }
    for value in &mut ir.reads {
        *value = root(*value);
    }
    for arg in &mut ir.incoming {
        arg.value = root(arg.value);
    }
    for capture in &mut ir.captures {
        if let Capture::Value(value) = capture {
            *value = root(*value);
        }
    }
    Ok(())
}
