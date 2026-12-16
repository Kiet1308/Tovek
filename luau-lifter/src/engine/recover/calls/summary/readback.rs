//! A void helper followed by a fresh read in the caller. A store can
//! invoke __newindex, and the read can run __index. Their results need
//! not be equal, and both effects must remain in their original order.

use super::{
    Atom, Function, FunctionIr, Instruction, LOP_GETTABLE, LOP_GETTABLEKS, LOP_GETTABLEN,
    LOP_RETURN, OpId, Operator, Pc, ProtoId, Summary, Token, ValueId, opcode,
};
use crate::engine::facts::Facts;
use crate::engine::recover::calls::evidence::{Evidence, parameter};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::engine::recover::calls) struct ReadAfter {
    pub pc: Pc,
    table: Atom,
    key: Atom,
}

impl ReadAfter {
    pub fn materialize(
        self,
        parameters: &[ast::RcLocal],
        strings: &[&[u8]],
    ) -> Option<ast::RValue> {
        Some(
            ast::Index::new(
                self.table.argument(parameters, strings)?,
                self.key.argument(parameters, strings)?,
            )
            .into(),
        )
    }

    /// The outer read must be beyond the witnessed body. In a shared-line
    /// case, require a formal's private lifetime to end at this very read.
    pub fn outside(
        self,
        facts: &Facts<'_>,
        helper: ProtoId,
        caller: ProtoId,
        args: &[Atom],
        proof: Evidence,
    ) -> bool {
        let f = &facts.chunk.functions[caller.index()];
        if proof == Evidence::PrivateLine {
            return facts
                .source_lines(caller.index())
                .get(self.pc.index())
                .copied()
                .flatten()
                .is_some_and(|line| line != 0 && line as usize >= f.line_defined);
        }
        let helper = &facts.chunk.functions[helper.index()];
        args.iter().enumerate().any(|(i, arg)| {
            let Atom::Argument(reg) = *arg else {
                return false;
            };
            let Some(formal) = parameter(helper, i as u8) else {
                return false;
            };
            parameter(f, reg).is_some_and(|outer| outer.name_index != formal.name_index)
                && f.debug_locals.iter().any(|local| {
                    local.register == reg
                        && local.name_index == formal.name_index
                        && local.end_pc == self.pc.index()
                        && local.start_pc < local.end_pc
                })
        })
    }
}

pub(super) struct Boundary {
    pub stop: OpId,
    pub seen: Option<ReadAfter>,
}

impl Boundary {
    fn new(ir: &FunctionIr<'_>) -> Option<Self> {
        let at = ir.ops.len().checked_sub(2)?;
        let stop = OpId(at as u32);
        let ret = OpId(stop.0 + 1);
        let lookup = ir.op(stop);
        if !matches!(
            opcode(ir.instruction(stop)),
            LOP_GETTABLE | LOP_GETTABLEKS | LOP_GETTABLEN
        ) || !matches!(
            ir.instruction(ret),
            Instruction::BC {
                op_code: LOP_RETURN,
                b: 2,
                ..
            }
        ) || lookup.block != ir.op(ret).block
            || lookup.writes.len() != 1
            || ir.operands(ret) != [ValueId(lookup.writes.start)]
        {
            return None;
        }
        Some(Self { stop, seen: None })
    }

    /// All paths must reach the same operation with the same caller-owned
    /// operands. A value computed inside the helper cannot escape here.
    pub fn finish(&mut self, pc: Pc, token: Token) -> Option<()> {
        let Token::Compute(Operator::Index, table @ Atom::Argument(_), Some(key)) = token else {
            return None;
        };
        if matches!(key, Atom::Event(_) | Atom::Snapshot(_)) {
            return None;
        }
        let access = ReadAfter { pc, table, key };
        (*self.seen.get_or_insert(access) == access).then_some(())
    }
}

impl Summary {
    pub(super) fn split_read(
        &self,
        ir: &FunctionIr<'_>,
        f: &Function,
    ) -> Option<(Summary, ReadAfter)> {
        if self.width() != 1
            || self.open
            || !self.tokens.iter().any(|t| matches!(t, Token::Store(..)))
        {
            return None;
        }
        let boundary = Boundary::new(ir)?;
        let (effects, tail) = Self::summarize(ir, f, f.num_parameters, Some(boundary))?;
        let tail = tail?;
        if effects.width() != 0
            || !effects.tokens.iter().any(
                |t| matches!(t,Token::Store(table,key,_) if *table==tail.table && *key==tail.key),
            )
        {
            return None;
        }
        Some((effects, tail))
    }
}
