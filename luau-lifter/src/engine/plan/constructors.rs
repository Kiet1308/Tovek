//! Tables built inside another expression. No statement can start while an
//! operand of another is pending, so a table made above one, and read in its
//! place there, is a constructor of the source with all of its fields.

use crate::{engine::ir::*, instruction::Instruction, op_code::OpCode::*};
use crate::engine::verify::records::Template;

#[derive(Clone, Copy, Debug)]
pub(super) struct Build {
    pub table: OpId,
    /// The last store of a field.
    pub last: OpId,
    /// What reads the finished table, unless a join does.
    pub reader: Option<OpId>,
}

#[derive(Default)]
pub(super) struct Builds(Vec<Build>);

/// An operand in the frame of a call or a list. A local is copied there.
pub(super) fn in_frame(ir: &FunctionIr<'_>, reader: OpId) -> bool {
    match opcode(ir.instruction(reader)) {
        LOP_CONCAT | LOP_SETLIST | LOP_CALL | LOP_CALLFB | LOP_NAMECALL | LOP_NAMECALLUDATA => true,
        LOP_RETURN => ir.op(reader).reads.len() > 1 || ir.op(reader).consumes.is_some(),
        _ => false,
    }
}

/// A key or a value of a field of a table made after `declared`, in a register
/// below: the local a nil declared there is out of scope, or the table would
/// stand above it (`do local a, b = f() end`, then `{ [1] = x }`).
pub(super) fn field_operand(ir: &FunctionIr<'_>, reads: &[(u32, OpId)], value: ValueId, declared: OpId) -> bool {
    let (count, reader) = reads[value.index()];
    ir.value(value).uses == 1
        && count == 1
        && matches!(opcode(ir.instruction(reader)), LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN)
        && ir.operands(reader)[0] != value
        && matches!(ir.value(ir.operands(reader)[0]).definition, Definition::Result(table)
            if table > declared
                && matches!(opcode(ir.instruction(table)), LOP_NEWTABLE | LOP_DUPTABLE)
                && ir.value(ir.operands(reader)[0]).reg < ir.value(value).reg)
}

/// The constant that names the field of a store.
fn field_key(ir: &FunctionIr<'_>, store: OpId) -> Option<usize> {
    match ir.instruction(store) {
        Instruction::BC {
            op_code: LOP_SETTABLEKS,
            aux,
            ..
        } => Some(aux as usize),
        // Without optimizations the key has a register.
        Instruction::BC {
            op_code: LOP_SETTABLE,
            ..
        } => {
            let Definition::Result(load) = ir.value(ir.operands(store)[1]).definition else {
                return None;
            };
            match ir.instruction(load) {
                Instruction::AD {
                    op_code: LOP_LOADK,
                    d,
                    ..
                } => Some(d as usize),
                Instruction::BC {
                    op_code: LOP_LOADKX,
                    aux,
                    ..
                } => Some(aux as usize),
                _ => None,
            }
        }
        _ => None,
    }
}

impl Builds {
    pub fn find(
        ir: &FunctionIr<'_>,
        reads: &[(u32, OpId)],
        copied: &dyn Fn(&Op) -> bool,
    ) -> Self {
        let mut found = Self::default();
        // The table around a nested constructor comes first.
        for i in 0..ir.ops.len() {
            let id = OpId(i as u32);
            // Code after a `break` or a `return` makes no value.
            if matches!(
                opcode(ir.instruction(id)),
                LOP_NEWTABLE | LOP_DUPTABLE
            ) && !ir.unreachable(ir.op(id).block)
                && let Some(build) = found.build(ir, reads, id, copied)
            {
                found.0.push(build);
            }
        }
        found
    }

    fn build(
        &self,
        ir: &FunctionIr<'_>,
        reads: &[(u32, OpId)],
        table: OpId,
        copied: &dyn Fn(&Op) -> bool,
    ) -> Option<Build> {
        let op = ir.op(table);
        let value = ValueId(op.writes.start);
        let mut left = reads[value.index()].0;
        let joined = ir.value(value).uses - left;
        let mut template = match ir.instruction(table) {
            Instruction::AD {
                op_code: LOP_DUPTABLE,
                d,
                ..
            } => Some(Template::read(ir, d as usize)?),
            _ => None,
        };
        let mut items = 0;
        let mut keyed = false;
        let mut numbered = false;
        let mut last = None;
        let mut reader = None;
        for i in table.index() + 1..ir.ops.len() {
            if left == 0 {
                break;
            }
            let id = OpId(i as u32);
            let operands = ir.operands(id);
            let count = operands.iter().filter(|&&read| read == value).count() as u32;
            if count == 0 {
                continue;
            }
            left -= count;
            let code = opcode(ir.instruction(id));
            let field = count == 1
                && operands[0] == value
                && match (&mut template, ir.instruction(id)) {
                    (Some(template), _) => field_key(ir, id).is_some_and(|key| {
                        template.mask() != 0
                            && template.next_store().is_some_and(|(_, next)| next == key)
                    }),
                    (None, Instruction::BC { op_code: LOP_SETLIST, aux, .. }) if !keyed => {
                        let first = aux as usize == items + 1;
                        items += operands.len() - 1;
                        first
                    }
                    // shortcut: no list items beside computed keys, as the items are
                    // evaluated before the keys and stored after them.
                    (None, Instruction::BC { op_code: key @ (LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN), .. }) if items == 0 => {
                        keyed = true;
                        numbered |= key != LOP_SETTABLEKS;
                        true
                    }
                    _ => false,
                };
            if field {
                last = Some(id);
            } else if left == 0 && !matches!(code, LOP_NEWCLOSURE | LOP_DUPCLOSURE) {
                reader = Some(id);
            } else {
                return None;
            }
        }
        let last = last?;
        // `x and { ... } or y` tests the table it may keep.
        let tested = joined == 1
            && reader.is_some_and(|reader| {
                matches!(opcode(ir.instruction(reader)), LOP_JUMPIF | LOP_JUMPIFNOT)
                    && ir.op(reader).block == op.block
            });
        if joined > 1
            || (joined == 1) == reader.is_some() && !tested
            || template.is_some_and(|template| template.mask() != 0)
        {
            return None;
        }
        let inside = match reader {
            None => true,
            Some(_) if tested => true,
            Some(reader) => {
                // `x = { [2] = a }` moves a finished table down to `x`. Only a
                // constructor gets a hash part for keys that are no names.
                let sized = || numbered && matches!(ir.instruction(table), Instruction::BC { b: 1.., .. });
                copied(op) && (opcode(ir.instruction(reader)) != LOP_MOVE || sized())
                    || in_frame(ir, reader)
                    || self.pending(ir, table, reader)
            }
        };
        inside.then_some(Build {
            table,
            last,
            reader,
        })
    }

    /// Whether the store that reads a table has computed where to put it
    /// before the table was made.
    fn pending(&self, ir: &FunctionIr<'_>, table: OpId, reader: OpId) -> bool {
        let value = ValueId(ir.op(table).writes.start);
        let operands = ir.operands(reader);
        if !matches!(
            opcode(ir.instruction(reader)),
            LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN | LOP_SETUDATAKS
        ) || operands.last() != Some(&value)
        {
            return false;
        }
        let Definition::Result(object) = ir.value(operands[0]).definition else {
            return false;
        };
        if self.of(object).is_some_and(|around| reader <= around.last) {
            return true;
        }
        if opcode(ir.instruction(object)) == LOP_DUPTABLE {
            // A field of a constructor around it.
            let Instruction::AD { d, .. } = ir.instruction(object) else {
                return false;
            };
            return Template::read(ir, d as usize).is_some_and(|mut template| {
                field_key(ir, reader).is_some_and(|key| {
                    std::iter::from_fn(|| (template.mask() != 0).then(|| template.next_store())?)
                        .any(|(_, name)| name == key)
                })
            });
        }
        operands[..operands.len() - 1].iter().any(|&place| {
            let place = ir.value(place);
            place.uses == 1
                && place.reg < ir.value(value).reg
                && matches!(place.definition, Definition::Result(id)
                    if id < table
                        && !matches!(opcode(ir.instruction(id)), LOP_MOVE | LOP_NEWTABLE)
                        && ir.op(id).effect != Effect::Pure)
        })
    }

    pub fn of(&self, table: OpId) -> Option<&Build> {
        let at = self
            .0
            .binary_search_by_key(&table, |build| build.table)
            .ok()?;
        Some(&self.0[at])
    }

    /// The constructor a store fills a field of.
    pub fn field(&self, ir: &FunctionIr<'_>, store: OpId) -> Option<&Build> {
        if self.0.is_empty()
            || !matches!(
                opcode(ir.instruction(store)),
                LOP_SETTABLE | LOP_SETTABLEKS | LOP_SETTABLEN | LOP_SETLIST
            )
        {
            return None;
        }
        let Definition::Result(table) = ir.value(ir.operands(store)[0]).definition else {
            return None;
        };
        self.of(table).filter(|build| store <= build.last)
    }
}
