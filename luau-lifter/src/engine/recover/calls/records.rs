//! Rebuild record constructors only at the intersection of three facts:
//! an exact helper SSA template, the same lexical definition in the current
//! tree, and a remaining DUPTABLE allocation with matching owner, line,
//! ordered keys, argument order and literal bits. Duplicate source lines alone buy nothing.

use super::binding;
use crate::engine::{analysis, facts::Facts, ir::*};
use crate::{
    deserializer::{chunk::Chunk, constant::Constant, function::Function},
    instruction::Instruction,
    op_code::OpCode::*,
};
use ast::{Block, Literal, RValue, RcLocal, Statement, Table, TableShape, Traverse};
use rustc_hash::{FxHashMap, FxHashSet};

const MAX_FIELDS: usize = 6;
const MAX_TEMPLATES: usize = 32;
/// Indexed by helper parameter position. Literal values keep their exact
/// IEEE bits. A bit in `computed` represents a register filled before
/// DUPTABLE and read by an adjacent store into the new record.
#[derive(Clone, Copy, Default, Hash, Eq, PartialEq)]
struct Inputs {
    bits: [u64; MAX_FIELDS],
    computed: u8,
}

impl Inputs {
    fn literal(&mut self, slot: usize, n: f64) -> Option<()> {
        if !n.is_finite() {
            return None;
        }
        self.bits[slot] = n.to_bits();
        Some(())
    }
}

struct Template<'a> {
    helper: ProtoId,
    line: u32,
    // Field order is observable through iteration. The compiler need not
    // list parameters in this order.
    fields: Vec<(&'a [u8], usize)>,
}

fn key<'a>(chunk: &Chunk<'a>, f: &Function, index: usize) -> Option<&'a [u8]> {
    let Constant::String(i) = f.constants.get(index)? else {
        return None;
    };
    chunk.string_table.get(i.checked_sub(1)?).copied()
}

impl<'a> Template<'a> {
    fn read(facts: &Facts<'a>, helper: ProtoId) -> Option<Self> {
        let chunk = &facts.chunk;
        let f = &chunk.functions[helper.index()];
        let n = usize::from(f.num_parameters);
        if !(2..=MAX_FIELDS).contains(&n)
            || f.num_upvalues != 0
            || f.is_vararg
            || f.function_name == 0
            || f.instructions.len() != 2 + 2 * n
        {
            return None;
        }
        let Instruction::AD {
            op_code: LOP_DUPTABLE,
            a,
            d,
            ..
        } = f.instructions[0]
        else {
            return None;
        };
        let Constant::Table(keys) = f.constants.get(d as usize)? else {
            return None;
        };
        if keys.len() != n || a < f.num_parameters {
            return None;
        }
        let lines = facts.source_lines(helper.index());
        let line = lines.first().copied().flatten()?;
        if (line as usize) <= f.line_defined {
            return None;
        }

        let ir = analysis::build(helper, f).ok()?;
        if ir.blocks.len() != 1 || ir.ops.len() != n + 2 {
            return None;
        }
        let object = ValueId(ir.ops[0].writes.start);
        let mut fields = Vec::with_capacity(n);
        let mut seen = 0u8;
        for (i, &index) in keys.iter().enumerate() {
            let id = OpId((i + 1) as u32);
            let Instruction::BC {
                op_code: LOP_SETTABLEKS,
                aux,
                ..
            } = ir.instruction(id)
            else {
                return None;
            };
            let &[table, rhs] = ir.operands(id) else {
                return None;
            };
            if table != object
                || index != aux as usize
                || lines[ir.op(id).pc.index()] != Some(line)
                || ir.value(rhs).definition != Definition::Parameter
            {
                return None;
            }
            let name = key(chunk, f, index)?;
            let param = ir.value(rhs).reg.0;
            if param >= f.num_parameters
                || seen & (1 << param) != 0
                || fields.iter().any(|&(known, _)| known == name)
                || !ast::valid_source_name(std::str::from_utf8(name).ok()?)
            {
                return None;
            }
            fields.push((name, usize::from(param)));
            seen |= 1 << param;
        }
        let last = OpId(n as u32 + 1);
        if opcode(ir.instruction(last)) != LOP_RETURN || ir.operands(last) != [object] {
            return None;
        }
        Some(Self {
            helper,
            line,
            fields,
        })
    }

    fn matches_keys(&self, table: &Table) -> bool {
        matches!(table.2, TableShape::Template { keys, .. } if keys as usize == self.fields.len())
            && table.0.len() == self.fields.len()
            && table.0.iter().zip(&self.fields).all(|((k, _), (name, _))|
                matches!(k, Some(RValue::Literal(Literal::String(s))) if s.as_slice() == *name))
    }

    fn definition(&self, f: &ast::Function) -> bool {
        if f.parameters.len() != self.fields.len() || f.is_variadic {
            return false;
        }
        let [Statement::Return(ret)] = f.body.0.as_slice() else {
            return false;
        };
        let [RValue::Table(table)] = ret.values.as_slice() else {
            return false;
        };
        self.matches_keys(table)
            && table
                .0
                .iter()
                .zip(&self.fields)
                .all(|((_, v), (_, slot))| v.as_local() == Some(&f.parameters[*slot]))
    }

    fn raw_inputs(
        &self,
        chunk: &Chunk<'_>,
        f: &Function,
        lines: &[Option<u32>],
        pc: usize,
        targets: &std::cell::OnceCell<Vec<bool>>,
    ) -> Option<Inputs> {
        let Instruction::AD {
            op_code: LOP_DUPTABLE,
            a: reg,
            d,
            ..
        } = f.instructions[pc]
        else {
            return None;
        };
        let index = usize::try_from(d).ok()?;
        let template = f.constants.get(index)?;
        let n = self.fields.len();
        let entry = |i: usize| match template {
            Constant::Table(keys) if keys.len() == n => Some((keys[i], -1)),
            Constant::TableWithConstants(items) if items.len() == n => Some(items[i]),
            _ => None,
        };
        let mut inputs = Inputs::default();
        let mut next = pc + 1;
        for (i, &(expected, slot)) in self.fields.iter().enumerate() {
            let (k, v) = entry(i)?;
            if key(chunk, f, k)? != expected {
                return None;
            }
            if v == -1 {
                // Each register already holds its argument when DUPTABLE
                // runs. Accept only the consecutive stores of this fresh
                // allocation, in the template's private source region.
                let Instruction::BC {
                    op_code: LOP_SETTABLEKS,
                    a,
                    b,
                    aux,
                    ..
                } = *f.instructions.get(next)?
                else {
                    return None;
                };
                if b != reg
                    || aux as usize != k
                    || lines.get(next) != Some(&Some(self.line))
                    || a != reg.checked_add(1 + inputs.computed.count_ones() as u8)?
                {
                    return None;
                }
                inputs.computed |= 1 << slot;
                next += 2;
            } else {
                let v = usize::try_from(v).ok()?;
                if v >= index {
                    return None;
                }
                let Constant::Number(number) = f.constants.get(v)? else {
                    return None;
                };
                inputs.literal(slot, *number)?;
            }
        }
        // A reordered set of constants is safe. Expressions can read cells
        // or invoke metamethods, so keep the exact order of every operand.
        if inputs.computed != 0
            && (self.line as usize >= f.line_defined
                || self
                    .fields
                    .iter()
                    .enumerate()
                    .any(|(i, &(_, slot))| i != slot))
        {
            return None;
        }
        if inputs.computed != 0 {
            let targets = targets.get_or_init(|| crate::jump_targets(&f.instructions));
            if targets.get(pc + 1..next)?.iter().any(|&enters| enters) {
                return None;
            }
        }
        Some(inputs)
    }

    fn source_inputs(&self, table: &Table) -> Option<Inputs> {
        if !self.matches_keys(table) {
            return None;
        }
        let mut inputs = Inputs::default();
        for ((_, expr), &(_, slot)) in table.0.iter().zip(&self.fields) {
            match expr {
                RValue::Literal(Literal::Number(n)) => inputs.literal(slot, *n)?,
                // These syntax roots always deliver one value in both a
                // keyed field and a final argument. Never open a call tail.
                RValue::Local(_)
                | RValue::Binary(_)
                | RValue::Unary(_)
                | RValue::IfExpression(_) => inputs.computed |= 1 << slot,
                _ => return None,
            }
        }
        Some(inputs)
    }
}

struct Census<'a> {
    templates: FxHashMap<u32, Template<'a>>,
    // Two allocations of a numerically identical object get two tickets.
    sites: FxHashMap<(ProtoId, u32, Inputs), usize>,
}

impl<'a> Census<'a> {
    fn new(facts: &Facts<'a>) -> Option<Self> {
        let chunk = &facts.chunk;
        let mut templates = FxHashMap::default();
        let mut ambiguous = FxHashSet::default();
        for i in 0..chunk.functions.len() {
            if let Some(template) = Template::read(facts, ProtoId(i as u32)) {
                let line = template.line;
                if templates.insert(line, template).is_some() {
                    ambiguous.insert(line);
                }
                if templates.len() > MAX_TEMPLATES {
                    return None;
                }
            }
        }
        templates.retain(|line, _| !ambiguous.contains(line));
        if templates.is_empty() {
            return None;
        }
        let mut sites = FxHashMap::default();
        for (i, f) in chunk.functions.iter().enumerate() {
            if f.num_upvalues >= 190 {
                continue;
            }
            let owner = ProtoId(i as u32);
            let lines = facts.source_lines(i);
            let targets = std::cell::OnceCell::new();
            for (pc, &insn) in f.instructions.iter().enumerate() {
                let Instruction::AD {
                    op_code: LOP_DUPTABLE,
                    ..
                } = insn
                else {
                    continue;
                };
                let Some(&Some(line)) = lines.get(pc) else {
                    continue;
                };
                let Some(t) = templates.get(&line) else {
                    continue;
                };
                if owner != t.helper
                    && let Some(inputs) = t.raw_inputs(chunk, f, &lines, pc, &targets)
                {
                    *sites.entry((owner, line, inputs)).or_default() += 1;
                }
            }
        }
        (!sites.is_empty()).then_some(Self { templates, sites })
    }
}

struct Walk<'a> {
    census: Census<'a>,
    writes: FxHashMap<RcLocal, usize>,
    scope: Vec<(ProtoId, RcLocal)>,
    restored: usize,
}

impl Walk<'_> {
    fn block(&mut self, body: &mut Block, owner: ProtoId, depth: usize) {
        if depth >= 96 {
            return;
        }
        let outer = self.scope.len();
        for statement in &mut body.0 {
            statement.traverse_rvalues(&mut |value| match value {
                RValue::Closure(closure) => {
                    let mut f = closure.function.lock();
                    if let Some(id) = f.bytecode_proto_id {
                        self.block(&mut f.body, ProtoId(id as u32), depth + 1);
                    }
                }
                RValue::Table(table) => {
                    if let Some(call) = self.recover(owner, table) {
                        *value = call.into();
                        self.restored += 1;
                    }
                }
                _ => {}
            });
            ast::functions::child_blocks(statement, &mut |child| {
                self.block(child, owner, depth + 1)
            });
            let Some((local, closure)) = binding(statement) else {
                continue;
            };
            let f = closure.function.lock();
            let Some(id) = f.bytecode_proto_id else {
                continue;
            };
            if self
                .census
                .templates
                .values()
                .any(|t| t.helper.index() == id && t.definition(&f))
                && self.writes.get(local) == Some(&1)
            {
                self.scope.push((ProtoId(id as u32), local.clone()));
            }
        }
        self.scope.truncate(outer);
    }

    fn recover(&mut self, owner: ProtoId, table: &mut Table) -> Option<ast::Call> {
        let lines = table.1.1;
        let line = lines.first()?;
        if lines.last()? != line {
            return None;
        }
        let template = self.census.templates.get(&line)?;
        let mut active = self.scope.iter().filter(|(p, _)| *p == template.helper);
        let (_, local) = active.next()?;
        if active.next().is_some() {
            return None;
        }
        let inputs = template.source_inputs(table)?;
        let count = self.census.sites.get_mut(&(owner, line, inputs))?;
        // Expressions have no literal fingerprint. Do not assign them
        // between multiple candidates on the same line.
        if inputs.computed != 0 && *count != 1 {
            return None;
        }
        *count = count.checked_sub(1)?;
        let arguments = if inputs.computed == 0 {
            inputs.bits[..template.fields.len()]
                .iter()
                .map(|&b| Literal::Number(f64::from_bits(b)).into())
                .collect()
        } else {
            // Preserve the existing AST occurrences and evaluation order.
            std::mem::take(&mut table.0)
                .into_iter()
                .map(|(_, value)| value)
                .collect()
        };
        let mut call =
            ast::Call::inferred_helper(local.clone(), template.helper.index(), arguments);
        call.one_result = true;
        call.node_origin.merge(&table.1);
        Some(call)
    }
}

pub(super) fn restore(body: &mut Block, facts: &Facts<'_>) -> usize {
    let Some(census) = Census::new(facts) else {
        return 0;
    };
    if !ast::functions::unshared(body) {
        return 0;
    }
    let mut walk = Walk {
        census,
        writes: ast::expr_deinline::chunk_write_counts(body),
        scope: Vec::new(),
        restored: 0,
    };
    walk.block(body, ProtoId(facts.chunk.main as u32), 0);
    walk.restored
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::input::Input;

    fn facts() -> Facts<'static> {
        let bytes = include_bytes!("../../../../tests/fixtures/inlined_dynamic_record.luaubc");
        let Input::Program(program) = Input::read(bytes, 1, Default::default()).unwrap() else {
            unreachable!()
        };
        Facts::build(program, false, None).unwrap().0
    }

    fn read(facts: &Facts<'_>, helper: u32, owner: usize) -> Option<Inputs> {
        let template = Template::read(facts, ProtoId(helper))?;
        let f = &facts.chunk.functions[owner];
        let pc = f
            .instructions
            .iter()
            .position(|&op| opcode(op) == LOP_DUPTABLE)?;
        let lines = facts.source_lines(owner);
        if lines[pc] != Some(template.line) {
            return None;
        }
        template.raw_inputs(&facts.chunk, f, &lines, pc, &Default::default())
    }

    #[test]
    fn computed_slots_are_ordered_private_and_filled_before_allocation() {
        let baseline = facts();
        assert_eq!(read(&baseline, 0, 1).unwrap().computed, 3);
        let mixed = read(&baseline, 0, 2).unwrap();
        assert_eq!(mixed.computed, 1);
        assert_eq!(mixed.bits[1], (-0.0_f64).to_bits());
        assert_eq!(read(&baseline, 0, 3).unwrap().computed, 3);
        for manual in [4, 5] {
            assert!(read(&baseline, 0, manual).is_none());
        }
        assert!(read(&baseline, 6, 7).is_none(), "reordered effects");
        for edit in ["slot", "target", "key", "branch", "caller"] {
            let mut data = facts();
            let f = &mut data.chunk.functions[3];
            let pc = f
                .instructions
                .iter()
                .position(|&op| opcode(op) == LOP_DUPTABLE)
                .unwrap();
            let Instruction::BC { a, b, aux, .. } = &mut f.instructions[pc + 1] else {
                unreachable!()
            };
            match edit {
                "slot" => *a += 1,
                "target" => *b += 1,
                "key" => *aux += 1,
                "branch" => {
                    f.instructions[0] = Instruction::AD {
                        op_code: LOP_JUMPIF,
                        a: 0,
                        d: pc as i16,
                        aux: 0,
                    }
                }
                "caller" => f.line_defined = 1,
                _ => unreachable!(),
            }
            assert!(read(&data, 0, 3).is_none(), "{edit}");
        }
    }

    #[test]
    fn mixed_inputs_consume_one_unique_site_after_validation_only() {
        let facts = facts();
        let template = Template::read(&facts, ProtoId(0)).unwrap();
        let line = template.line;
        let point = RcLocal::default();
        let bound = RcLocal::default();
        let owner = ProtoId(2);
        let key = (owner, line, read(&facts, 0, 2).unwrap());
        let mut walk = Walk {
            census: Census::new(&facts).unwrap(),
            writes: Default::default(),
            scope: vec![(ProtoId(0), point.clone())],
            restored: 0,
        };
        let make = |number| {
            let mut t = Table::new(vec![
                (Some(Literal::from("x").into()), bound.clone().into()),
                (
                    Some(Literal::from("y").into()),
                    Literal::Number(number).into(),
                ),
            ]);
            t.1.1 = ast::source_lines::SourceLines::at(line);
            t.2 = TableShape::Template { keys: 2, waiting: 0 };
            t
        };
        let mut wrong = make(0.0);
        assert!(walk.recover(owner, &mut wrong).is_none());
        assert_eq!(wrong.0.len(), 2);
        let mut good = make(-0.0);
        *walk.census.sites.get_mut(&key).unwrap() = 2;
        assert!(walk.recover(owner, &mut good).is_none());
        assert_eq!(good.0.len(), 2);
        *walk.census.sites.get_mut(&key).unwrap() = 1;
        let call = walk.recover(owner, &mut good).unwrap();
        assert!(call.one_result);
        assert_eq!(call.value.as_local(), Some(&point));
        assert_eq!(call.arguments[0].as_local(), Some(&bound));
        assert!(
            matches!(call.arguments[1], RValue::Literal(Literal::Number(n)) if n.to_bits()==(-0.0_f64).to_bits())
        );
        assert!(walk.recover(owner, &mut make(-0.0)).is_none());
    }
}
