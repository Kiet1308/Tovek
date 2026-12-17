//! Reusable storage local to one chunk's sequential lifting loop.
//! A checked view may only be borrowed during its callback. All identities
//! and input slices are retired before starting a different prototype.

use super::*;
use crate::deserializer::constant::Constant;

use crate::engine::scratch::empty;

#[derive(Default)]
pub(in crate::engine) struct Workspace<'code> {
    spare: Option<FunctionIr<'code>>,
    pub(super) leaders: Vec<bool>,
    pub(super) versions: Versions,
    pub(super) refs: Vec<(Reg, CellId)>,
}

impl<'code> Workspace<'code> {
    /// Reserve one of the small ordinary frames. Larger linear functions
    /// use independent storage and cannot raise the reuse high-water mark.
    pub(in crate::engine) fn with_output<R>(
        &mut self,
        proto: ProtoId,
        f: &'code Function,
        consume: impl FnOnce(&FunctionIr<'code>) -> Result<R, Issue>,
    ) -> Result<R, Issue> {
        if f.instructions.len() > layout::SMALL_FRAME {
            return consume(&for_output(proto, f)?);
        }
        let built = construct(proto, f, true, self);
        self.versions.retire();
        self.leaders.clear();
        empty(&mut self.refs);
        let ir = built?;
        let result = consume(&ir);
        self.retire(ir);
        result
    }

    pub(super) fn start(
        &mut self,
        proto: ProtoId,
        code: &'code [Instruction],
        constants: &'code [Constant],
    ) -> FunctionIr<'code> {
        let mut ir = self.spare.take().unwrap_or_else(|| FunctionIr {
            proto,
            code,
            constants,
            ops: Vec::new(),
            by_pc: Vec::new(),
            blocks: Vec::new(),
            edges: Vec::new(),
            reads: Vec::new(),
            values: Vec::new(),
            incoming: Vec::new(),
            packs: Vec::new(),
            cells: Vec::new(),
            closures: Vec::new(),
            captures: Vec::new(),
        });
        ir.proto = proto;
        ir.code = code;
        ir.constants = constants;
        ir.ops.reserve(code.len());
        ir.by_pc.reserve(code.len());
        ir
    }

    fn retire(&mut self, mut ir: FunctionIr<'code>) {
        ir.proto = ProtoId(0);
        ir.code = &[];
        ir.constants = &[];
        empty(&mut ir.ops);
        empty(&mut ir.by_pc);
        empty(&mut ir.blocks);
        empty(&mut ir.edges);
        empty(&mut ir.reads);
        empty(&mut ir.values);
        empty(&mut ir.incoming);
        empty(&mut ir.packs);
        empty(&mut ir.cells);
        empty(&mut ir.closures);
        empty(&mut ir.captures);
        self.spare = Some(ir);
    }
}
