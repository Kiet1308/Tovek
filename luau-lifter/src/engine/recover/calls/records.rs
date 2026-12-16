//! Rebuild record constructors only at the intersection of three facts:
//! an exact helper SSA template, the same lexical definition in the current
//! tree, and a remaining DUPTABLE allocation with matching owner, line,
//! ordered keys and literal bits. Duplicate source lines alone buy nothing.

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
type Bits = [u64; MAX_FIELDS];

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
        matches!(table.2, TableShape::Template { keys } if keys as usize == self.fields.len())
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

    fn raw_bits(&self, chunk: &Chunk<'_>, f: &Function, index: usize) -> Option<Bits> {
        let Constant::TableWithConstants(items) = f.constants.get(index)? else {
            return None;
        };
        if items.len() != self.fields.len() {
            return None;
        }
        let mut bits = Bits::default();
        for (&(k, v), &(expected, slot)) in items.iter().zip(&self.fields) {
            let v = usize::try_from(v).ok()?;
            if v >= index || key(chunk, f, k)? != expected {
                return None;
            }
            let Constant::Number(number) = f.constants.get(v)? else {
                return None;
            };
            if !number.is_finite() {
                return None;
            }
            bits[slot] = number.to_bits();
        }
        Some(bits)
    }

    fn source_bits(&self, table: &Table) -> Option<Bits> {
        if !self.matches_keys(table) {
            return None;
        }
        let mut bits = Bits::default();
        for ((_, expr), &(_, slot)) in table.0.iter().zip(&self.fields) {
            let RValue::Literal(Literal::Number(n)) = expr else {
                return None;
            };
            bits[slot] = n.to_bits();
        }
        Some(bits)
    }
}

struct Census<'a> {
    templates: FxHashMap<u32, Template<'a>>,
    // Two allocations of a numerically identical object get two tickets.
    sites: FxHashMap<(ProtoId, u32, Bits), usize>,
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
            for (pc, &insn) in f.instructions.iter().enumerate() {
                let Instruction::AD {
                    op_code: LOP_DUPTABLE,
                    d,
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
                    && let Some(bits) = t.raw_bits(chunk, f, d as usize)
                {
                    *sites.entry((owner, line, bits)).or_default() += 1;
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

    fn recover(&mut self, owner: ProtoId, table: &Table) -> Option<ast::Call> {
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
        let bits = template.source_bits(table)?;
        let count = self.census.sites.get_mut(&(owner, line, bits))?;
        *count = count.checked_sub(1)?;
        let arguments = bits[..template.fields.len()]
            .iter()
            .map(|&b| Literal::Number(f64::from_bits(b)).into())
            .collect();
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
