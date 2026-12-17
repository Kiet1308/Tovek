//! Emit a checked tree of private tables directly in allocation and store
//! order. All hidden local identities remain in the operation trace.

use super::*;
use crate::engine::verify::returned::Part;

impl Writer<'_, '_> {
    pub(super) fn returned_table(&mut self, parts: Vec<Part>) -> Result<Statement, Issue> {
        let mut stack: Vec<ast::Table> = Vec::new();
        for part in parts {
            match part {
                Part::Begin(id) => {
                    let mut value = self.expression(id)?;
                    node_origins::inlined(&mut value);
                    let RValue::Table(mut table) = value else {
                        return Err(self
                            .ir
                            .op(id)
                            .pc
                            .issue(Refusal::Unsafe("record_allocation")));
                    };
                    if table.0.is_empty() {
                        let object = ValueId(self.ir.op(id).writes.start);
                        table
                            .0
                            .reserve_exact(self.ir.value(object).uses as usize - 1);
                    }
                    stack.push(table);
                }
                Part::Field { store, slot, child } => {
                    let value = if child {
                        RValue::Table(stack.pop().expect("verified child"))
                    } else {
                        self.read(store, 1)?
                    };
                    let table = stack.last_mut().expect("verified builder");
                    let tag = if let Some(index) = slot {
                        table.0[index].1 = value;
                        table.0[index].0.as_ref().and_then(ast::Table::key_tag)
                    } else {
                        let Instruction::BC { aux, .. } = self.ir.instruction(store) else {
                            unreachable!()
                        };
                        let key = self.literal(store, aux as usize)?.into();
                        let tag = ast::Table::key_tag(&key);
                        table.0.push((Some(key), value));
                        tag
                    };
                    table.note_line(tag, self.lines(self.ir.op(store)).first());
                }
            }
        }
        let last = OpId(self.ir.ops.len() as u32 - 1);
        let mut result = self.return_at(
            last,
            vec![RValue::Table(stack.pop().expect("verified root"))],
        )?;
        self.locate(last, &mut result);
        Ok(result)
    }
}
