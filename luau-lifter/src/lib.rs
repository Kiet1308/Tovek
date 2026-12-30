mod deserializer;
mod instruction;
mod lifter;
mod metadata_index;
mod op_code;
mod source_layout;
mod source_recovery;
mod temporaries;
mod unfold_returns;
mod value_provenance;
mod capture_effects;
mod incoming_cells;
mod bytecode_validate;
mod builtins;
mod reconstruction_candidates;
pub mod profile;
pub mod stats;
pub mod upvalue_analysis;

use ast::{
    Traverse,
    flatten_guards::flatten_guards,
    local_declarations::LocalDeclarer,
    simplify_gotos::{hoist_locals_for_gotos, simplify_gotos},
};

use by_address::ByAddress;
use cfg::{
    function::Function,
    ssa::{
        self,
        structuring::{structure_jumps, structure_luau_conditionals},
    },
};
use ast::FxIndexMap as IndexMap;

use parking_lot::Mutex;

use rustc_hash::{FxHashMap, FxHashSet};
use triomphe::Arc;

use std::{collections::BTreeMap, sync::Once};

use deserializer::bytecode::Bytecode;

pub const DONT_REUSE_VAR: u32 = 1 << 0;
pub const NO_SYNTH_HELPERS: u32 = 1 << 1;
pub const ASSUME_NO_NAN: u32 = 1 << 2;
/// Preserve the strict no-synthetic-dispatcher policy across public option
/// transports (batch headers, web/worker flags, and cached artifacts).
pub const STRICT_NO_SYNTHETIC_CONTROL: u32 = 1 << 3;
/// Detailed SSA/storage lineage in artifact APIs; no effect on emitted source.
pub const EMIT_BINDING_PROVENANCE: u32 = 1 << 4;
/// Opt-in arithmetic loop synthesis; does not establish original source structure.
pub const SYNTHESIZE_ARITHMETIC_LOOPS: u32 = 1 << 5;
pub const COMPACT_ANNOTATIONS: u32 = 1 << 6;
/// `--style compact`: scalar selects as if-expressions instead of statements.
pub const COMPACT_STYLE: u32 = 1 << 7;
/// Write folded library constants through Roblox's standard libraries.
pub const ASSUME_STANDARD_LIBRARIES: u32 = 1 << 8;
/// Opt-in: skip statement, arithmetic, and expression de-inlining passes
/// (for bytecode that was never compiled with Luau `-O2` inlining).
pub const NO_DEINLINE: u32 = 1 << 9;

#[doc(hidden)]
pub use ast::prof;
macro_rules! ptime {
    ($c:ident) => {
        let _t = crate::prof::Timer::new(&crate::prof::$c);
        let _profile_span = ast::telemetry::Span::new(stringify!($c));
    };
}
// ---- END TEMPORARY PROFILING ----

pub mod engine;
pub use engine::{
    EngineOptions, Libraries, NO_GROUP_BUILTINS, NO_TABLE_HINT_PARENS, PRESERVE_BUILTIN_ARITY,
    RECOVER_METHOD_CALLS, Request,
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DecompileOptions {
    pub dont_reuse_var: bool,
    pub no_synth_helpers: bool,
    pub assume_no_nan: bool,
    pub control_flow_policy: ControlFlowOutputPolicy,
    /// Opt-in detailed lineage, produced only by artifact/analysis APIs.
    pub emit_binding_provenance: bool,
    /// Experimental equivalent loop presentation; disabled by default.
    pub synthesize_arithmetic_loops: bool,
    /// Short source labels; full emitter annotation text stays in provenance.
    pub compact_annotations: bool,
    /// Opt-in presentation: write a scalar select as `if c then a else b`
    /// instead of the default branch statements (ROADMAP V2 §1).
    pub compact_style: bool,
    /// Opt-in: write folded constants as `math.pi`, `math.huge` and
    /// `Vector3.new(...)`. The exact default does not look anything up in the
    /// environment, which another script may replace at run time.
    pub assume_standard_libraries: bool,
    /// Opt-in: skip statement, arithmetic, and expression de-inlining passes.
    pub no_deinline: bool,
}

/// Controls whether the certified CFG dispatcher is an acceptable output
/// representation when source-shaped structuring cannot prove a graph safe.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ControlFlowOutputPolicy {
    /// Permit the semantics-preserving state-machine fallback.
    #[default]
    AllowCertifiedDispatcher,
    /// Fail closed instead of returning synthetic control-flow scaffolding.
    StrictNoSyntheticControl,
}

impl DecompileOptions {
    pub fn from_flag_bits(bits: u32) -> Option<Self> {
        if bits & !(DONT_REUSE_VAR | NO_SYNTH_HELPERS | ASSUME_NO_NAN | STRICT_NO_SYNTHETIC_CONTROL | EMIT_BINDING_PROVENANCE | SYNTHESIZE_ARITHMETIC_LOOPS | COMPACT_ANNOTATIONS | COMPACT_STYLE | ASSUME_STANDARD_LIBRARIES | NO_DEINLINE)
            != 0
        {
            return None;
        }
        Some(Self {
            dont_reuse_var: bits & DONT_REUSE_VAR != 0,
            no_synth_helpers: bits & NO_SYNTH_HELPERS != 0,
            assume_no_nan: bits & ASSUME_NO_NAN != 0,
            emit_binding_provenance: bits & EMIT_BINDING_PROVENANCE != 0,
            synthesize_arithmetic_loops: bits & SYNTHESIZE_ARITHMETIC_LOOPS != 0,
            compact_annotations: bits & COMPACT_ANNOTATIONS != 0,
            compact_style: bits & COMPACT_STYLE != 0,
            assume_standard_libraries: bits & ASSUME_STANDARD_LIBRARIES != 0,
            no_deinline: bits & NO_DEINLINE != 0,
            control_flow_policy: if bits & STRICT_NO_SYNTHETIC_CONTROL != 0 {
                ControlFlowOutputPolicy::StrictNoSyntheticControl
            } else {
                ControlFlowOutputPolicy::AllowCertifiedDispatcher
            },
        })
    }

    pub fn bits(self) -> u32 {
        u32::from(self.dont_reuse_var) * DONT_REUSE_VAR
            | u32::from(self.no_synth_helpers) * NO_SYNTH_HELPERS
            | u32::from(self.assume_no_nan) * ASSUME_NO_NAN
            | u32::from(self.emit_binding_provenance) * EMIT_BINDING_PROVENANCE
            | u32::from(self.synthesize_arithmetic_loops) * SYNTHESIZE_ARITHMETIC_LOOPS
            | u32::from(self.compact_annotations) * COMPACT_ANNOTATIONS
            | u32::from(self.compact_style) * COMPACT_STYLE
            | u32::from(self.assume_standard_libraries) * ASSUME_STANDARD_LIBRARIES
            | u32::from(self.no_deinline) * NO_DEINLINE
            | u32::from(
                self.control_flow_policy == ControlFlowOutputPolicy::StrictNoSyntheticControl,
            ) * STRICT_NO_SYNTHETIC_CONTROL
    }

    pub fn union(self, other: Self) -> Self {
        Self {
            dont_reuse_var: self.dont_reuse_var || other.dont_reuse_var,
            no_synth_helpers: self.no_synth_helpers || other.no_synth_helpers,
            assume_no_nan: self.assume_no_nan || other.assume_no_nan,
            emit_binding_provenance: self.emit_binding_provenance || other.emit_binding_provenance,
            synthesize_arithmetic_loops: self.synthesize_arithmetic_loops || other.synthesize_arithmetic_loops,
            compact_annotations: self.compact_annotations || other.compact_annotations,
            compact_style: self.compact_style || other.compact_style,
            assume_standard_libraries: self.assume_standard_libraries || other.assume_standard_libraries,
            no_deinline: self.no_deinline || other.no_deinline,
            control_flow_policy: if self.control_flow_policy
                == ControlFlowOutputPolicy::StrictNoSyntheticControl
                || other.control_flow_policy == ControlFlowOutputPolicy::StrictNoSyntheticControl
            {
                ControlFlowOutputPolicy::StrictNoSyntheticControl
            } else {
                ControlFlowOutputPolicy::AllowCertifiedDispatcher
            },
        }
    }
}

/// The globals the chunk assigns (SETGLOBAL) and whether it names getfenv or
/// setfenv: what decides if a library fetch can run script code.
fn chunk_globals(chunk: &deserializer::chunk::Chunk) -> ast::ChunkGlobals {
    use op_code::OpCode::{LOP_GETGLOBAL, LOP_GETIMPORT, LOP_SETGLOBAL};
    let mut written = FxHashSet::default();
    let mut unspellable = false;
    for function in &chunk.functions {
        let name = |constant: u32| match function.constants.get(constant as usize) {
            Some(deserializer::constant::Constant::String(index)) => {
                index.checked_sub(1).and_then(|index| chunk.string_table.get(index)).copied()
            }
            _ => None,
        };
        for instruction in &function.instructions {
            let global = match *instruction {
                instruction::Instruction::BC { op_code: op_code @ (LOP_GETGLOBAL | LOP_SETGLOBAL), aux, .. } => {
                    name(aux).map(|global| (op_code == LOP_SETGLOBAL, global))
                }
                // The import path's first name is the global.
                instruction::Instruction::AD { op_code: LOP_GETIMPORT, aux, .. } => {
                    name((aux >> 20) & 1023).map(|global| (false, global))
                }
                _ => None,
            };
            let Some((assigned, global)) = global else { continue };
            unspellable |= !std::str::from_utf8(global).is_ok_and(ast::valid_source_name);
            if assigned {
                written.insert(global.to_vec());
            }
        }
    }
    ast::ChunkGlobals {
        inlined_lines: Vec::new(),
        line_owners: Vec::new(),
        defined_on: chunk.functions.iter().map(|function| u32::try_from(function.line_defined).unwrap_or(u32::MAX)).collect(),
        sized_by_stores: chunk.functions.iter().any(|function| function.instructions.iter().any(emitted_from_o1)),
        dynamic_environment: chunk.string_table.iter().any(|string| *string == b"getfenv" || *string == b"setfenv"),
        written,
        unspellable,
        // The driver knows the opcode encoding.
        reused_registers: false,
    }
}

/// Whether some function's code names getfenv or setfenv, as a global or a
/// key (`_G.setfenv`): a constant, unlike a local's debug name.
fn code_names_environment_function(chunk: &deserializer::chunk::Chunk) -> bool {
    chunk.functions.iter().flat_map(|function| &function.constants).any(|constant| match *constant {
        deserializer::constant::Constant::String(index) => index
            .checked_sub(1)
            .and_then(|index| chunk.string_table.get(index))
            .is_some_and(|name| *name == b"getfenv" || *name == b"setfenv"),
        _ => false,
    })
}

/// The import path a FASTCALL at `pc` calls when it falls back: the
/// GETIMPORT that loads the function its CALL (`skip` past it) calls.
/// The import word the fallback call of a builtin loads, and the constants of
/// the fields it then reads off it: a function with over 1023 constants cannot
/// name `math.lerp` in one import, so it imports `math` and reads `lerp`.
fn fallback_import(instructions: &[instruction::Instruction], pc: usize, skip: usize) -> Option<(u32, Vec<u32>)> {
    use crate::{instruction::Instruction, op_code::OpCode};
    let call = pc + 1 + skip;
    let Some(&Instruction::BC { op_code: OpCode::LOP_CALL | OpCode::LOP_CALLFB, a: base, .. }) = instructions.get(call)
    else {
        return None;
    };
    let mut at = pc + 1;
    let mut import = None;
    while at < call {
        let instruction = instructions.get(at)?;
        if let &Instruction::AD { op_code: OpCode::LOP_GETIMPORT, a, aux, .. } = instruction
            && a == base
        {
            import = Some((aux, Vec::new()));
        } else if let &Instruction::BC { op_code: OpCode::LOP_GETTABLEKS, a, b, aux, .. } = instruction
            && a == base
            && b == base
            && let Some((_, fields)) = &mut import
        {
            fields.push(aux);
        }
        let (Instruction::BC { op_code, .. } | Instruction::AD { op_code, .. } | Instruction::E { op_code, .. }) =
            *instruction;
        at += if op_code.has_aux() { 2 } else { 1 };
    }
    import
}

/// The names an import id (GETIMPORT's AUX) reads, outermost first: the
/// first `count` of the array.
fn import_names<'a>(aux: u32, string: &impl Fn(u32) -> Option<&'a [u8]>) -> Option<([&'a [u8]; 3], usize)> {
    let ids = [(aux >> 20) & 1023, (aux >> 10) & 1023, aux & 1023];
    let count = ((aux >> 30) as usize).min(3);
    let mut names = [&[][..]; 3];
    for (name, &id) in names.iter_mut().zip(&ids[..count]) {
        *name = string(id)?;
    }
    Some((names, count))
}

/// The function a register holds for a generic loop to be prepared over.
#[derive(Clone, Copy)]
enum Generator {
    Unknown,
    /// GETIMPORT: the import word.
    Import(u32),
    /// GETGLOBAL: the constant naming the global.
    Global(u32),
}

/// The pcs a jump, a loop or a fast call's skip can land on: where facts
/// gathered in straight-line code stop holding.
fn jump_targets(instructions: &[instruction::Instruction]) -> Vec<bool> {
    use crate::{instruction::Instruction, op_code::OpCode::*};
    let mut targets = vec![false; instructions.len()];
    let mut mark = |pc: usize, offset: i64| {
        if let Ok(target) = usize::try_from(pc as i64 + 1 + offset)
            && let Some(slot) = targets.get_mut(target)
        {
            *slot = true;
        }
    };
    for (pc, instruction) in instructions.iter().enumerate() {
        match *instruction {
            Instruction::AD {
                op_code:
                    LOP_JUMP | LOP_JUMPBACK | LOP_JUMPIF | LOP_JUMPIFNOT | LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT
                    | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT | LOP_FORNPREP | LOP_FORNLOOP | LOP_FORGLOOP
                    | LOP_FORGPREP_INEXT | LOP_FORGPREP_NEXT | LOP_FORGPREP | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB
                    | LOP_JUMPXEQKN | LOP_JUMPXEQKS | LOP_CMPPROTO,
                d,
                ..
            } => mark(pc, d.into()),
            Instruction::E { op_code: LOP_JUMPX, e } => mark(pc, e.into()),
            Instruction::BC {
                op_code:
                    LOP_LOADB | LOP_FASTCALL | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3 | LOP_FASTPCALL,
                c,
                ..
            } if c != 0 => mark(pc, c.into()),
            _ => {}
        }
    }
    targets
}

/// Updates `generators` for the registers `instruction` writes. A loaded
/// import or global survives the CALL in its own register, whose results are
/// the loop's generator triple (`pairs(t)` calls `pairs`); every other write
/// forgets what the register held. Writes this cannot bound forget all.
fn track_generators(generators: &mut [Generator; 256], instruction: &instruction::Instruction) {
    use crate::{instruction::Instruction, op_code::OpCode::*};
    let mut forget = |from: usize, to: usize| {
        for generator in generators.iter_mut().take(to).skip(from) {
            *generator = Generator::Unknown;
        }
    };
    match *instruction {
        Instruction::AD { op_code: LOP_GETIMPORT, a, aux, .. } => generators[usize::from(a)] = Generator::Import(aux),
        Instruction::BC { op_code: LOP_GETGLOBAL, a, aux, .. } => generators[usize::from(a)] = Generator::Global(aux),
        // Results land in A..A+C-2, all registers from A for a multiple return.
        Instruction::BC { op_code: LOP_CALL, a, c, .. } => {
            let a = usize::from(a);
            forget(a + 1, if c == 0 { 256 } else { a + usize::from(c) - 1 });
        }
        Instruction::BC { op_code: LOP_GETVARARGS, a, b, .. } => {
            let a = usize::from(a);
            forget(a, if b == 0 { 256 } else { a + usize::from(b) - 1 });
        }
        Instruction::BC { op_code: LOP_NAMECALL | LOP_NAMECALLUDATA, a, .. } => forget(usize::from(a), usize::from(a) + 2),
        Instruction::AD { op_code: LOP_FORNPREP | LOP_FORNLOOP | LOP_FORGPREP | LOP_FORGPREP_INEXT | LOP_FORGPREP_NEXT, a, .. } => {
            forget(usize::from(a), usize::from(a) + 3)
        }
        Instruction::AD { op_code: LOP_FORGLOOP, a, .. } => forget(usize::from(a) + 2, 256),
        // Writes nothing: stores, jumps, returns, captures, fast-call guards
        // (their results land through the CALL that follows) and markers.
        Instruction::BC {
            op_code:
                LOP_NOP | LOP_BREAK | LOP_SETGLOBAL | LOP_SETUPVAL | LOP_CLOSEUPVALS | LOP_SETTABLE | LOP_SETTABLEKS
                | LOP_SETTABLEN | LOP_SETUDATAKS | LOP_RETURN | LOP_SETLIST | LOP_CAPTURE | LOP_PREPVARARGS | LOP_FASTCALL
                | LOP_FASTCALL1 | LOP_FASTCALL2 | LOP_FASTCALL2K | LOP_FASTCALL3 | LOP_FASTPCALL,
            ..
        }
        | Instruction::AD {
            op_code:
                LOP_JUMP | LOP_JUMPBACK | LOP_JUMPIF | LOP_JUMPIFNOT | LOP_JUMPIFEQ | LOP_JUMPIFLE | LOP_JUMPIFLT
                | LOP_JUMPIFNOTEQ | LOP_JUMPIFNOTLE | LOP_JUMPIFNOTLT | LOP_JUMPXEQKNIL | LOP_JUMPXEQKB | LOP_JUMPXEQKN
                | LOP_JUMPXEQKS,
            ..
        }
        | Instruction::E { .. } => {}
        // Calls and members whose writes are not bounded here.
        Instruction::BC { op_code: LOP_CALLFB | LOP_NATIVECALL | LOP_NEWCLASSMEMBER, .. }
        | Instruction::AD { op_code: LOP_CMPPROTO, .. } => forget(0, 256),
        // Every other instruction writes its A register only.
        Instruction::BC { a, .. } | Instruction::AD { a, .. } => forget(usize::from(a), usize::from(a) + 1),
    }
}

/// Whether import `names` spell the dotted `path`.
fn names_path(names: &[&[u8]], path: &str) -> bool {
    path.split('.').map(str::as_bytes).eq(names.iter().copied())
}

/// Import `names` as the dotted path source writes.
fn dotted(names: &[&[u8]]) -> String {
    names.iter().map(|name| String::from_utf8_lossy(name)).collect::<Vec<_>>().join(".")
}

/// Libraries whose folded constants compile back unchanged from their library
/// spelling: the chunk never writes the global and never names getfenv or
/// setfenv, exactly the conditions under which the compiler folds them.
/// Per prototype, the upvalue slots its code never reads, writes or passes
/// on (GETUPVAL, SETUPVAL, CAPTURE UPVAL): captures of a constant whose
/// every read Luau folded, which only `-O1` and above do
/// ([`ast::folded_captures`]). Most chunks have none.
fn folded_capture_slots(chunk: &deserializer::chunk::Chunk) -> ast::folded_captures::FoldedSlots {
    use instruction::Instruction::BC;
    use op_code::OpCode::{LOP_CAPTURE, LOP_GETUPVAL, LOP_SETUPVAL};
    let mut folded = ast::folded_captures::FoldedSlots::default();
    for (index, function) in chunk.functions.iter().enumerate() {
        if function.num_upvalues == 0 {
            continue;
        }
        let mut touched = [0u64; 4];
        for instruction in &function.instructions {
            if let BC { op_code: LOP_GETUPVAL | LOP_SETUPVAL, b: slot, .. } | BC { op_code: LOP_CAPTURE, a: 2, b: slot, .. } =
                *instruction
            {
                touched[usize::from(slot) / 64] |= 1 << (slot % 64);
            }
        }
        let slots = (0..function.num_upvalues).filter(|&slot| touched[usize::from(slot) / 64] & (1 << (slot % 64)) == 0).collect::<Vec<_>>();
        if !slots.is_empty() {
            folded.insert(index, slots);
        }
    }
    folded
}

/// Whether some NEWCLOSURE literal of the chunk may print as one Luau
/// shares, which `fresh_closures` keeps new; most chunks have none, and the
/// walk is skipped. The chunk must be compiled at `-O1` or above (some
/// capture folded: `optimized`, or an instruction only `-O1` emits:
/// [`emitted_from_o1`]), and some NEWCLOSURE must capture nothing by
/// reference and only values that may print as a constant, a top-level
/// local or a literal ([`capture_may_print_shared`]). A literal capturing a
/// parameter or a computed value never prints shared.
fn may_print_shared_fresh_closures(chunk: &deserializer::chunk::Chunk, optimized: bool) -> bool {
    use instruction::Instruction::AD;
    use op_code::OpCode::{LOP_DUPCLOSURE, LOP_NEWCLOSURE};
    let functions = &chunk.functions;
    if !optimized && !functions.iter().any(|function| function.instructions.iter().any(emitted_from_o1)) {
        return false;
    }
    // The closure instructions making each prototype: (function, pc).
    let mut creators = vec![Vec::new(); functions.len()];
    let mut fresh = Vec::new();
    for (index, function) in functions.iter().enumerate() {
        for (pc, instruction) in function.instructions.iter().enumerate() {
            let child = match *instruction {
                AD { op_code: LOP_NEWCLOSURE, d, .. } => function.functions.get(d as usize).copied(),
                AD { op_code: LOP_DUPCLOSURE, d, .. } => match function.constants.get(d as usize) {
                    Some(&deserializer::constant::Constant::Closure(child)) => Some(child),
                    _ => None,
                },
                _ => None,
            };
            let Some(child) = child.filter(|&child| child < functions.len()) else { continue };
            creators[child].push((index, pc));
            if matches!(instruction, AD { op_code: LOP_NEWCLOSURE, .. }) && functions[child].num_upvalues > 0 {
                fresh.push((index, pc, functions[child].num_upvalues));
            }
        }
    }
    fresh.iter().any(|&(function, pc, upvalues)| {
        (0..upvalues).all(|upvalue| capture_may_print_shared(chunk, &creators, function, pc, upvalue, 0))
    })
}

/// An instruction Luau emits only from `-O1` on (or under `@native` /
/// `--!native`, which optimize too): a shared closure (DUPCLOSURE), an
/// import (`canImport`), a builtin call (`analyzeBuiltins`), and the
/// constant-operand arithmetic and comparisons that need constant analysis.
/// At `-O0` every constant is loaded into a register first (`LOADK`; even
/// `LOADN` appears there, as a `for` loop's implicit step). A chunk without
/// DUPCLOSURE is still `-O1` code when its closures happen to capture
/// values that are never shared.
fn emitted_from_o1(instruction: &instruction::Instruction) -> bool {
    use instruction::Instruction::{AD, BC, E};
    use op_code::OpCode::*;
    let (BC { op_code, .. } | AD { op_code, .. } | E { op_code, .. }) = *instruction;
    matches!(
        op_code,
        LOP_DUPCLOSURE
            | LOP_GETIMPORT
            | LOP_FASTCALL
            | LOP_FASTCALL1
            | LOP_FASTCALL2
            | LOP_FASTCALL2K
            | LOP_FASTCALL3
            | LOP_FASTPCALL
            | LOP_ADDK
            | LOP_SUBK
            | LOP_MULK
            | LOP_DIVK
            | LOP_MODK
            | LOP_POWK
            | LOP_IDIVK
            | LOP_SUBRK
            | LOP_DIVRK
            | LOP_ANDK
            | LOP_ORK
            | LOP_JUMPXEQKNIL
            | LOP_JUMPXEQKB
            | LOP_JUMPXEQKN
            | LOP_JUMPXEQKS
    )
}

/// Whether the `upvalue`th capture of the closure made at `pc` of `function`
/// may print as a local Luau shares a literal over. By value: in the main
/// function any register (a top-level local); elsewhere one whose last write
/// before the closure, in code order, loads a constant, moves a register,
/// reads an upvalue or makes a closure, or a register no instruction wrote
/// that is no parameter. Through an upvalue: as some instruction making
/// `function` captured it. By reference: never (the local is written).
fn capture_may_print_shared(
    chunk: &deserializer::chunk::Chunk,
    creators: &[Vec<(usize, usize)>],
    function: usize,
    pc: usize,
    upvalue: u8,
    depth: usize,
) -> bool {
    use instruction::Instruction::{AD, BC};
    use op_code::OpCode::*;
    let code = &chunk.functions[function];
    let Some(&BC { op_code: LOP_CAPTURE, a: kind, b: source, .. }) = code.instructions.get(pc + 1 + upvalue as usize) else {
        return true;
    };
    match kind {
        0 if function == chunk.main => true,
        0 => {
            for instruction in code.instructions[..pc].iter().rev() {
                let (op_code, a) = match *instruction {
                    BC { op_code, a, .. } | AD { op_code, a, .. } => (op_code, a),
                    _ => continue,
                };
                // Instructions whose A operand is the one register they write;
                // another writer only makes the answer more permissive.
                let maybe = match op_code {
                    LOP_LOADNIL | LOP_LOADB | LOP_LOADN | LOP_LOADK | LOP_LOADKX | LOP_MOVE | LOP_GETUPVAL
                    | LOP_NEWCLOSURE | LOP_DUPCLOSURE => true,
                    LOP_GETGLOBAL | LOP_GETIMPORT | LOP_GETTABLE | LOP_GETTABLEKS | LOP_GETTABLEN | LOP_GETUDATAKS
                    | LOP_NAMECALL | LOP_NAMECALLUDATA | LOP_CALL | LOP_ADD | LOP_SUB | LOP_MUL | LOP_DIV | LOP_MOD
                    | LOP_POW | LOP_IDIV | LOP_ADDK | LOP_SUBK | LOP_MULK | LOP_DIVK | LOP_MODK | LOP_POWK | LOP_IDIVK
                    | LOP_SUBRK | LOP_DIVRK | LOP_AND | LOP_OR | LOP_ANDK | LOP_ORK | LOP_CONCAT | LOP_NOT | LOP_MINUS
                    | LOP_LENGTH | LOP_NEWTABLE | LOP_DUPTABLE | LOP_GETVARARGS => false,
                    _ => continue,
                };
                if a == source {
                    return maybe;
                }
            }
            source >= code.num_parameters
        }
        2 => {
            depth >= 8
                || creators[function].is_empty()
                || creators[function]
                    .iter()
                    .any(|&(parent, made)| capture_may_print_shared(chunk, creators, parent, made, source, depth + 1))
        }
        _ => false,
    }
}

/// Roblox's readonly constructor can spell constants directly. A generic
/// FASTCALL proves compiler configuration, not an immutable runtime binding.
fn vector_spelling(globals: &ast::ChunkGlobals, roblox_client: bool) -> ast::materialize_vectors::VectorSpelling {
    use ast::materialize_vectors::VectorSpelling;
    if roblox_client && !globals.dynamic_environment && !globals.unspellable
        && !globals.written.contains(b"Vector3".as_slice())
    { VectorSpelling::Vector3New } else { VectorSpelling::Snapshot }
}

fn pristine_libraries(globals: &ast::ChunkGlobals) -> ast::library_constants::Libraries {
    if globals.dynamic_environment {
        return Default::default();
    }
    let written = |name: &[u8]| globals.written.contains(name);
    ast::library_constants::Libraries { math: !written(b"math"), vector3: !written(b"Vector3") }
}

// NOTE: the `#[global_allocator]` (mimalloc by default, dhat under the
// `dhat-heap` feature) lives in the BINARY crate root (`main.rs`), NOT here. A
// `#[global_allocator]` in this library would be inherited by every downstream
// consumer — including `web-server` (which the report wants on the system
// allocator) and, fatally, the `luau-worker` wasm32 cdylib, whose build cannot
// compile mimalloc's C source. Keeping the allocator choice in the binaries
// leaves the library target-agnostic.

/// Install a process-global quiet panic hook exactly once.
///
/// The decompiler intentionally panics on a small fraction of functions and
/// catches them with `catch_unwind`; the default hook would spam stderr with a
/// "thread panicked" line per caught panic. Installing one silent hook up front
/// (before any parallel region) both suppresses that noise and avoids the data
/// race that per-call `set_hook`/`take_hook` would otherwise create across the
/// rayon threads of the `decompile-folder` driver.
/// `MEDAL_TRACE_PANIC=1` prints where each caught panic happened.
pub fn install_quiet_panic_hook() {
    static QUIET_HOOK: Once = Once::new();
    QUIET_HOOK.call_once(|| {
        let trace = ast::env_flag!("MEDAL_TRACE_PANIC");
        std::panic::set_hook(Box::new(move |info| if trace { eprintln!("PANIC {info}") }))
    });
}

/// The stack of every thread that decompiles (reserved address space; pages
/// are committed only as they are used). Each `elseif` nests the next `if` in
/// the previous `else`, and the passes recurse once per level: a 1 MiB main
/// thread overflowed at about 250 arms and a 2 MiB worker at about 500, where
/// Luau compiles chains of a thousand. A stack overflow aborts the process past
/// any `catch_unwind`: a whole `decompile-folder` run, or the web-server.
pub const DECOMPILE_STACK_BYTES: usize = 256 << 20;

/// Build rayon's global pool (`threads == 0`: one thread per logical CPU)
/// with [`DECOMPILE_STACK_BYTES`] stacks. Call it before the first parallel
/// call; it fails when the pool already exists.
pub fn configure_thread_pool(threads: usize) -> Result<(), rayon::ThreadPoolBuildError> {
    let mut builder = rayon::ThreadPoolBuilder::new().stack_size(DECOMPILE_STACK_BYTES);
    if threads != 0 {
        builder = builder.num_threads(threads);
    }
    builder.build_global()
}

/// The instructions from which a script's functions are decompiled in parallel.
const PARALLEL_INSTRUCTIONS: usize = 1024;

/// Schedule by input bytes, returning results in the original input order.
#[doc(hidden)]
pub fn par_by_size<R: Send>(sizes: &[usize], work: impl Fn(usize) -> R + Sync) -> Vec<R> {
    engine::schedule::files(sizes, engine::BatchLimits::default().parallel_input_bytes, work)
}

/// Run `work` on a thread with a [`DECOMPILE_STACK_BYTES`] stack and return
/// its result (a panic in `work` resumes in the caller).
pub fn with_decompile_stack<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    let thread = std::thread::Builder::new()
        .name("decompile".into())
        .stack_size(DECOMPILE_STACK_BYTES)
        .spawn(work)
        .expect("spawn the decompile thread");
    thread.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

pub fn decompile_bytecode(bytecode: &[u8], encode_key: u8) -> String {
    decompile_bytecode_with_script_name(bytecode, encode_key, None)
}

/// Extract the immutable bytecode-level upvalue graph without running the
/// lifter, SSA, naming, or formatting passes.
pub fn analyze_upvalues_raw(
    bytecode: &[u8],
    encode_key: u8,
) -> Result<upvalue_analysis::RawUpvalueAnalysis, String> {
    match deserializer::deserialize(bytecode, encode_key)
        .map_err(|error| format!("deserialize: {error}"))?
    {
        Bytecode::Error(message) => Err(message),
        Bytecode::Chunk(chunk) => {
            // The raw analyzer can describe malformed references. For a
            // valid graph, enforce the same instance bound before expanding.
            if let Ok(expansion) = engine::validate_graph(&chunk.functions, chunk.main) {
                expansion.admit(Default::default()).map_err(|err| err.message)?;
            }
            Ok(upvalue_analysis::RawUpvalueAnalysis::build(&chunk))
        }
    }
}

pub fn decompile_bytecode_with_script_name(
    bytecode: &[u8],
    encode_key: u8,
    script_name: Option<&str>,
) -> String {
    decompile_bytecode_with_options(
        bytecode,
        encode_key,
        script_name,
        DecompileOptions::default(),
    )
}

pub fn decompile_bytecode_with_options(
    bytecode: &[u8],
    encode_key: u8,
    script_name: Option<&str>,
    options: DecompileOptions,
) -> String {
    try_decompile_bytecode_with_options(bytecode, encode_key, script_name, options).unwrap()
}

/// Like [`decompile_bytecode_with_script_name`] but returns the chunk-level
/// deserialize failure as `Err` instead of panicking. Used by the batch
/// (`decompile-folder`) driver so a malformed or empty input is reported as a
/// failure rather than crashing the whole run.
pub fn try_decompile_bytecode_with_script_name(
    bytecode: &[u8],
    encode_key: u8,
    script_name: Option<&str>,
) -> Result<String, String> {
    try_decompile_bytecode_with_options(
        bytecode,
        encode_key,
        script_name,
        DecompileOptions::default(),
    )
}

pub fn try_decompile_bytecode_with_options(
    bytecode: &[u8],
    encode_key: u8,
    script_name: Option<&str>,
    options: DecompileOptions,
) -> Result<String, String> {
    try_decompile_bytecode_with_settings(bytecode, encode_key, script_name, options.into())
}

/// Source-only counterpart of `decompile_batch_with_settings`.
pub fn try_decompile_bytecode_with_settings(
    bytecode: &[u8],
    encode_key: u8,
    script_name: Option<&str>,
    settings: EngineOptions,
) -> Result<String, String> {
    Request { bytecode, encode_key, script_name, settings, analysis: false }.execute()
        .map(|artifact| artifact.source)
        .map_err(|error| error.message)
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DecompileArtifact {
    pub source: String,
    pub upvalue_analysis: Option<upvalue_analysis::ScriptUpvalueAnalysis>,
}

/// Machine-readable evidence for a decompilation rejection. Keeping this
/// independent of CFG internals lets batch/web callers publish actionable
/// per-function diagnostics without changing successful source output.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DecompileDiagnostic {
    pub stage: String,
    pub code: String,
    pub function: String,
    pub message: String,
}

/// A decompilation failure with optional per-function evidence. Existing
/// string-returning APIs render this via `Display`; diagnostic callers can
/// consume the structured vector directly.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DecompileFailure {
    pub message: String,
    pub diagnostics: Vec<DecompileDiagnostic>,
}

impl DecompileFailure {
    fn message(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            diagnostics: Vec::new(),
        }
    }
}

impl std::fmt::Display for DecompileFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)?;
        if !self.diagnostics.is_empty() {
            // Preserve the legacy prefix while appending a parseable JSON
            // envelope for folder manifests and other machine consumers.
            let json = serde_json::to_string(&self.diagnostics).map_err(|_| std::fmt::Error)?;
            write!(f, " | diagnostics={json}")?;
        }
        Ok(())
    }
}

impl std::error::Error for DecompileFailure {}

pub fn try_decompile_bytecode_artifact(
    bytecode: &[u8],
    encode_key: u8,
    script_name: Option<&str>,
) -> Result<DecompileArtifact, String> {
    try_decompile_bytecode_artifact_with_options(
        bytecode,
        encode_key,
        script_name,
        DecompileOptions::default(),
    )
}

pub fn try_decompile_bytecode_artifact_with_options(
    bytecode: &[u8],
    encode_key: u8,
    script_name: Option<&str>,
    options: DecompileOptions,
) -> Result<DecompileArtifact, String> {
    try_decompile_bytecode_internal(bytecode, encode_key, script_name, options, true)
        .map_err(|error| error.message)
}

/// Diagnostic variant preserving typed per-function failure evidence.
pub fn try_decompile_bytecode_artifact_with_diagnostics(
    bytecode: &[u8],
    encode_key: u8,
    script_name: Option<&str>,
    options: DecompileOptions,
) -> Result<DecompileArtifact, DecompileFailure> {
    try_decompile_bytecode_internal(bytecode, encode_key, script_name, options, true)
}

fn try_decompile_bytecode_internal(
    bytecode: &[u8],
    encode_key: u8,
    script_name: Option<&str>,
    options: DecompileOptions,
    emit_upvalue_analysis: bool,
) -> Result<DecompileArtifact, DecompileFailure> {
    engine::Request {
        bytecode,
        encode_key,
        script_name,
        settings: options.into(),
        analysis: emit_upvalue_analysis,
    }.execute()
}

/// A script Roblox could not compile is stored as a zero version byte and the
/// compiler's message, which is not Luau. Written as comments, one per line:
/// a lone `\r` ends a Luau comment as `\n` does, so both split lines.
fn compile_error_source(message: &str, output: &mut impl std::fmt::Write) -> std::fmt::Result {
    output.write_str("-- Roblox could not compile this script")?;
    let message = message.replace("\r\n", "\n");
    let message = message.trim_end_matches(['\n', '\r']);
    if message.is_empty() {
        return Ok(());
    }
    output.write_str(":")?;
    for line in message.split(['\n', '\r']) {
        output.write_str(if line.is_empty() { "\n--" } else { "\n-- " })?;
        output.write_str(line)?;
    }
    Ok(())
}

/// Rejects, before lifting, what no source spells, instead of printing
/// another program: CMPPROTO, a NAMECALL method no identifier names, a NaN
/// constant with a payload neither `0 / 0` nor `-(0 / 0)` makes, a FASTCALL
/// whose fallback call names another function than its builtin, a loop
/// prepared for `next` or `ipairs` over another generator. Only the first
/// comes from a compiler; the others from patched bytecode.
fn validate_source_spellings(chunk: &deserializer::chunk::Chunk) -> Result<(), String> {
    use crate::{instruction::Instruction, op_code::OpCode};
    use deserializer::constant::Constant;
    let spelled_nan = |value: f64| !value.is_nan() || value.to_bits() << 1 == 0x7ff8_0000_0000_0000 << 1;
    let spelled_component = |value: f32| !value.is_nan() || value.to_bits() << 1 == 0x7fc0_0000 << 1;
    for (prototype, function) in chunk.functions.iter().enumerate() {
        let string = |constant: u32| match function.constants.get(constant as usize) {
            Some(Constant::String(index)) => index.checked_sub(1).and_then(|index| chunk.string_table.get(index)).copied(),
            _ => None,
        };
        // The function each register was last loaded with in straight-line
        // code: the generator a generic loop is prepared over.
        let mut generators = [Generator::Unknown; 256];
        let prepares = function.instructions.iter().any(|instruction| matches!(instruction,
            Instruction::AD { op_code: OpCode::LOP_FORGPREP_NEXT | OpCode::LOP_FORGPREP_INEXT, .. }));
        let targets = if prepares { jump_targets(&function.instructions) } else { Vec::new() };
        let mut pc = 0;
        while let Some(instruction) = function.instructions.get(pc) {
            let (Instruction::BC { op_code, .. } | Instruction::AD { op_code, .. } | Instruction::E { op_code, .. }) =
                *instruction;
            let at = pc;
            pc += if op_code.has_aux() { 2 } else { 1 };
            let pc = at;
            if prepares && targets[pc] {
                generators = [Generator::Unknown; 256];
            }
            match *instruction {
                // With the standard environment a loop prepared for `next` or
                // `ipairs` iterates the table itself, whatever the generator;
                // otherwise it calls the generator. Source names one function
                // for both.
                Instruction::AD { op_code: op_code @ (OpCode::LOP_FORGPREP_NEXT | OpCode::LOP_FORGPREP_INEXT), a, .. } => {
                    let paths: &[&str] =
                        if op_code == OpCode::LOP_FORGPREP_NEXT { &["next", "pairs"] } else { &["ipairs"] };
                    let names = match generators[usize::from(a)] {
                        Generator::Import(aux) => import_names(aux, &string),
                        // Past constant 1023 an import cannot encode its name,
                        // so the compiler loads the builtin as a global.
                        Generator::Global(constant) => string(constant).map(|name| ([name, &[][..], &[][..]], 1)),
                        Generator::Unknown => None,
                    };
                    if let Some((names, count)) = names
                        && !paths.iter().any(|path| names_path(&names[..count], path))
                    {
                        return Err(format!(
                            "a loop prepared for {} iterates through another function ({}) at prototype {prototype}, pc {pc}",
                            paths[0],
                            dotted(&names[..count])
                        ));
                    }
                }
                // Runtime prototype identity cannot be reconstructed as a
                // truthiness test. Reject before lifting, even in permissive
                // mode, instead of silently changing which branch executes.
                Instruction::AD { op_code: OpCode::LOP_CMPPROTO, .. } => return Err(format!(
                    "unsupported runtime opcode CMPPROTO at prototype {prototype}, pc {pc}: runtime prototype identity has no faithful source predicate"
                )),
                // `object:name(...)` is the only syntax for NAMECALL; no other
                // call keeps its dispatch (a userdata's `__namecall`), its one
                // read of the object, or its frame. NAMECALLUDATA keeps a
                // userdata atom in the high half of its key.
                Instruction::BC { op_code: op_code @ (OpCode::LOP_NAMECALL | OpCode::LOP_NAMECALLUDATA), aux, .. } => {
                    let key = if op_code == OpCode::LOP_NAMECALLUDATA { aux & 0xFFFF } else { aux };
                    if !string(key).is_some_and(|name| std::str::from_utf8(name).is_ok_and(ast::valid_source_name)) {
                        return Err(format!(
                            "a method name no identifier spells (NAMECALL) at prototype {prototype}, pc {pc}"
                        ));
                    }
                }
                // With the standard environment a FASTCALL runs the builtin of
                // its id, otherwise the call after it: source names one function
                // for both, the builtin's.
                Instruction::BC {
                    op_code:
                        op_code @ (OpCode::LOP_FASTCALL
                        | OpCode::LOP_FASTCALL1
                        | OpCode::LOP_FASTCALL2
                        | OpCode::LOP_FASTCALL2K
                        | OpCode::LOP_FASTCALL3
                        | OpCode::LOP_FASTPCALL),
                    a,
                    c,
                    ..
                } => {
                    let paths = if op_code == OpCode::LOP_FASTPCALL {
                        [&["pcall"][..], &["xpcall"][..]].get(usize::from(a)).copied()
                    } else {
                        builtins::builtin_paths(a)
                    };
                    // A builtin named by compile options (the vector constructor)
                    // still needs a name source spells.
                    if let Some((import, fields)) = fallback_import(&function.instructions, pc, usize::from(c))
                        && let Some((names, count)) = import_names(import, &string)
                        && let Some(names) = names[..count].iter().copied().map(Some)
                            .chain(fields.iter().map(|&field| string(field)))
                            .collect::<Option<Vec<_>>>()
                        && let names = names.as_slice()
                        && !paths.map_or_else(
                            || names.iter().all(|name| std::str::from_utf8(name).is_ok_and(ast::valid_source_name)),
                            |paths| paths.iter().any(|path| names_path(names, path)),
                        )
                    {
                        return Err(format!(
                            "a builtin call names another function ({}) at prototype {prototype}, pc {pc}",
                            dotted(names)
                        ));
                    }
                }
                _ => {}
            }
            if prepares { track_generators(&mut generators, instruction); }
        }
        let spelled = function.constants.iter().all(|constant| match *constant {
            Constant::Number(value) => spelled_nan(value),
            Constant::VectorD(x, y, z, _) => [x, y, z].into_iter().all(spelled_nan),
            Constant::Vector(x, y, z, _) => [x, y, z].into_iter().all(spelled_component),
            _ => true,
        });
        if !spelled {
            return Err(format!("a NaN constant whose payload no source spelling makes, in prototype {prototype}"));
        }
    }
    Ok(())
}

#[cfg(test)]
fn validate_prototype_graph(
    functions: &[deserializer::function::Function], main: usize,
) -> Result<(), String> {
    engine::validate_graph(functions, main).map(|_| ())
}

/// One script to decompile as part of a [`decompile_batch`] call.
pub struct BatchInput<'a> {
    /// Raw, already-base64-decoded Luau bytecode for this script.
    pub bytecode: &'a [u8],
    /// Per-script decode key (`op = op * key % 256`). 203 for Roblox client
    /// bytecode; 1 for unencoded Luau bytecode.
    pub encode_key: u8,
    /// Optional chunk name (used for naming + `require()`-path resolution).
    pub script_name: Option<&'a str>,
}

/// Decompile many scripts in one call, in parallel, preserving input order.
///
/// Each item is decompiled by the very same
/// [`try_decompile_bytecode_with_script_name`] the single-script path uses, so
/// every item's output is **byte-identical to decompiling that script on its
/// own**: that function resets the per-thread local-id counter at entry and gives
/// each of its functions a strided, lift-order-keyed id base, which makes its
/// output independent of the absolute ids and therefore of scheduling and of what
/// other items run concurrently. This is the same outer-parallel-over-items ×
/// inner-parallel-over-functions nesting the `decompile-folder` driver (`batch.rs`
/// → `try_decompile_bytecode_with_script_name`) already relies on for its
/// corpus-byte-identical guarantee.
///
/// Returns one `Result` per input, in input order: `Ok(source)` on success, or
/// `Err(reason)` if that one script failed to deserialize/decompile or panicked.
/// A failure (or panic) in one item never affects the others. Callers should
/// install the process-global quiet panic hook once up front via
/// [`install_quiet_panic_hook`].
pub fn decompile_batch(items: &[BatchInput<'_>]) -> Vec<Result<String, String>> {
    decompile_batch_with_options(items, DecompileOptions::default())
}

pub fn decompile_batch_with_options(
    items: &[BatchInput<'_>],
    options: DecompileOptions,
) -> Vec<Result<String, String>> {
    decompile_batch_with_settings(items, options.into())
}

/// Use a common engine and library contract for a batch, preserving input order.
pub fn decompile_batch_with_settings(
    items: &[BatchInput<'_>],
    settings: EngineOptions,
) -> Vec<Result<String, String>> {
    decompile_batch_with_limits(items, settings, engine::BatchLimits::default())
}

/// Apply identical per-script limits across a batch. A refusal affects
/// only matching slots and never cancels independent scripts.
pub fn decompile_batch_with_limits(
    items: &[BatchInput<'_>],
    settings: EngineOptions,
    limits: engine::BatchLimits,
) -> Vec<Result<String, String>> {
    let request = |index: usize| {
        let item = &items[index];
        Request {
            bytecode: item.bytecode,
            encode_key: item.encode_key,
            script_name: item.script_name,
            settings,
            analysis: false,
        }
    };
    // A diagnostic run must execute each requested item so traces/counters keep
    // their input cardinality. Ordinary batches can share immutable results for
    // identical complete contexts without waiting inside nested Rayon work.
    if items.len() < 2 || requires_fresh_decompilation() {
        return engine::schedule::requests(items.len(), limits, request);
    }
    let (representatives, slots, mut remaining) = batch_layout(items);
    let mut results = engine::schedule::requests(representatives.len(), limits, |at| request(representatives[at]))
        .into_iter().map(Some).collect::<Vec<_>>();
    slots.into_iter().map(|slot| {
        remaining[slot] -= 1;
        if remaining[slot] == 0 { results[slot].take().unwrap() }
        else { results[slot].as_ref().unwrap().clone() }
    }).collect()
}

/// Diagnostic side effects need one full execution per input. Kept shared with
/// the folder cache, whose artifact key already includes the semantic switch.
#[doc(hidden)]
pub fn requires_fresh_decompilation() -> bool {
    // Bare Wasm has no process environment; enumerating it panics. Worker Env
    // bindings are separate and are not mapped into std::env diagnostics.
    #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
    { false }
    #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
    {
        std::env::vars_os().any(|(name, _)| {
            let name = name.to_string_lossy().to_ascii_uppercase();
            (name.starts_with("MEDAL_") && name != "MEDAL_NO_SHARED_TAIL")
                || name == "DEINLINE_ANCHOR_TRACE"
        })
    }
}

fn batch_layout(items: &[BatchInput<'_>]) -> (Vec<usize>, Vec<usize>, Vec<usize>) {
    // Options, executable and semantic environment are constant for this call.
    // Borrow exact bytecode; hash collisions still require byte equality.
    let mut contexts = FxHashMap::default();
    let mut representatives = Vec::new();
    let mut slots = Vec::with_capacity(items.len());
    let mut remaining = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let context = (item.bytecode, item.encode_key,
            item.script_name.and_then(ast::name_locals::script_module_hint));
        let slot = *contexts.entry(context).or_insert_with(|| {
            representatives.push(index);
            remaining.push(0);
            remaining.len() - 1
        });
        remaining[slot] += 1;
        slots.push(slot);
    }
    (representatives, slots, remaining)
}

/// Extract a human-readable message from a caught-panic payload (mirrors the
/// downcast ladder used inside the per-function decompile loop). Lives here in the
/// library (not the bin-only `decompile_core`) so [`decompile_batch`] can use it.
fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else if let Some(s) = payload.downcast_ref::<&'static str>() {
        (*s).to_string()
    } else {
        "<non-string panic payload>".to_string()
    }
}

/// Produce an unmistakably unlowered marker for a CFG that neither the
/// readable structurer nor the certified state-machine fallback can prove
/// safe.  The marker is deliberately an invalid internal AST construct; the
/// final invariant in [`decompile_function`] detects it before output is
/// returned, so callers cannot mistake a failed function for an empty body.
fn unsupported_structuring_sentinel() -> ast::Block {
    let sentinel = ast::RcLocal::default();
    ast::Block::from(vec![
        ast::Comment::new(
            "control-flow structuring failed: unsupported certified fallback".to_string(),
        )
        .into(),
        ast::GenericForNext::new(
            vec![sentinel.clone()],
            sentinel.clone().into(),
            sentinel.clone(),
            sentinel,
        )
        .into(),
    ])
}

/// Select the only state-machine fallback through one policy-aware boundary.
/// Both initial proof rejection and residual-control recovery pass through
/// this boundary, so neither can bypass strict no-synthetic-control mode.
fn certified_fallback_for_policy(
    function: Function,
    locals_to_ignore: &FxHashSet<ast::RcLocal>,
    policy: ControlFlowOutputPolicy,
) -> Option<ast::Block> {
    // Every certified fallback builds a program counter. A strict request
    // can reject it before allocating a single synthetic local or state.
    if policy == ControlFlowOutputPolicy::StrictNoSyntheticControl {
        return None;
    }
    restructure::lift_certified_fallback_with_ignored_locals(function, locals_to_ignore)
        .map(|fallback| fallback.block)
}

/// Diagnostic: dump every block and edge of a lifted CFG to stderr.
/// Enabled with `MEDAL_DUMP_CFG=1`; never used by production output.
fn debug_dump_cfg(function: &Function, stage: &str) {
    use petgraph::visit::EdgeRef;
    let mut out = String::new();
    out.push_str(&format!(
        "==== CFG dump [{stage}] id={} name={:?} entry={:?}
",
        function.id,
        function.name,
        function.entry()
    ));
    let mut nodes = function.graph().node_indices().collect::<Vec<_>>();
    nodes.sort();
    for node in nodes {
        out.push_str(&format!("-- block {}
", node.index()));
        if let Some(block) = function.block(node) {
            for statement in block.iter() {
                out.push_str(&format!("   {statement}
"));
            }
        }
        for edge in function.graph().edges(node) {
            out.push_str(&format!(
                "   -> {} [{:?}] args={:?}
",
                edge.target().index(),
                edge.weight().branch_type,
                edge.weight()
                    .arguments
                    .iter()
                    .map(|(p, a)| format!("{p} <- {a}"))
                    .collect::<Vec<_>>()
            ));
        }
    }
    eprint!("{out}");
}

/// Render one bytecode parameter type as a source annotation and a naming
/// hint.
///
/// Only exactly recoverable types are annotated: primitives, `Vector3` (the
/// Roblox host vector type), `buffer`, `thread` and the tagged host userdata
/// types whose names the chunk carries (`CFrame`, `Color3`, ...).  `table`,
/// `function` and untagged `userdata` lose their source spelling (`{T}`,
/// `(a) -> b`, `Player`) in bytecode, so they are not annotated; `function`
/// and the tagged types still contribute a naming hint.
fn parameter_type_from_bytecode(
    tag: u8,
    userdata_type_names: &[(u8, &[u8])],
) -> (Option<String>, Option<String>) {
    use deserializer::function::*;
    let optional = tag & LBC_TYPE_OPTIONAL_BIT != 0;
    let base = tag & !LBC_TYPE_OPTIONAL_BIT;
    let with_optional = |name: &str| {
        if optional {
            format!("{name}?")
        } else {
            name.to_string()
        }
    };
    match base {
        LBC_TYPE_NIL => (Some("nil".to_string()), None),
        LBC_TYPE_BOOLEAN => (Some(with_optional("boolean")), Some("flag".to_string())),
        LBC_TYPE_NUMBER => (Some(with_optional("number")), None),
        LBC_TYPE_STRING => (Some(with_optional("string")), None),
        LBC_TYPE_VECTOR => (Some(with_optional("Vector3")), Some("vector3".to_string())),
        // `buf`, not `buffer`: the `buffer` library global is almost always in
        // scope wherever a buffer value is, and would force a `buffer2` suffix.
        LBC_TYPE_BUFFER => (Some(with_optional("buffer")), Some("buf".to_string())),
        LBC_TYPE_THREAD => (Some(with_optional("thread")), Some("thread".to_string())),
        LBC_TYPE_FUNCTION => (None, Some("callback".to_string())),
        LBC_TYPE_TAGGED_USERDATA_BASE..LBC_TYPE_TAGGED_USERDATA_END => {
            let index = base - LBC_TYPE_TAGGED_USERDATA_BASE;
            let Some(name) = userdata_type_names
                .iter()
                .find(|(candidate, _)| *candidate == index)
                .map(|(_, name)| String::from_utf8_lossy(name))
            else {
                return (None, None);
            };
            let Some(hint) = userdata_type_hint(&name) else {
                return (None, None);
            };
            (Some(with_optional(&name)), Some(hint))
        }
        _ => (None, None),
    }
}

fn userdata_type_hint(name: &str) -> Option<String> {
    // Vector dimensions are semantic; the namer disambiguates them as vector2_2.
    Some(match name {
        "CFrame" => "cframe".to_string(),
        "Color3" => "color".to_string(),
        "Vector2" => "vector2".to_string(),
        "UDim2" | "UDim" => "udim".to_string(),
        "RaycastResult" => "raycastResult".to_string(),
        "NumberRange" => "range".to_string(),
        other => {
            let mut chars = other.chars();
            chars.next()?.to_lowercase().collect::<String>() + chars.as_str()
        }
    })
}

/// Typed locals need only a role hint. In particular, primitive annotations
/// such as `number?` and `string` must not be allocated just to discard them.
fn type_hint_from_bytecode(tag: u8, userdata_type_names: &[(u8, &[u8])]) -> Option<String> {
    use deserializer::function::*;
    match tag & !LBC_TYPE_OPTIONAL_BIT {
        LBC_TYPE_BOOLEAN => Some("flag".to_string()),
        LBC_TYPE_VECTOR => Some("vector3".to_string()),
        LBC_TYPE_BUFFER => Some("buf".to_string()),
        LBC_TYPE_THREAD => Some("thread".to_string()),
        LBC_TYPE_FUNCTION => Some("callback".to_string()),
        base @ LBC_TYPE_TAGGED_USERDATA_BASE..LBC_TYPE_TAGGED_USERDATA_END => {
            let index = base - LBC_TYPE_TAGGED_USERDATA_BASE;
            let (_, name) = userdata_type_names.iter().find(|(candidate, _)| *candidate == index)?;
            userdata_type_hint(&String::from_utf8_lossy(name))
        }
        _ => None,
    }
}

/// Per-parameter annotations and naming hints for one prototype, aligned
/// with its parameter registers (`self` included).  Both vectors are empty
/// when the prototype carries no signature or the signature does not match
/// the parameter count.
pub(crate) fn parameter_types_from_bytecode(
    type_info: Option<&deserializer::function::FunctionTypeInfo>,
    parameter_count: usize,
    userdata_type_names: &[(u8, &[u8])],
) -> (Vec<Option<String>>, Vec<Option<String>>) {
    let Some(info) = type_info else {
        return (Vec::new(), Vec::new());
    };
    if info.parameter_types.len() != parameter_count {
        return (Vec::new(), Vec::new());
    }
    info.parameter_types
        .iter()
        .map(|&tag| parameter_type_from_bytecode(tag, userdata_type_names))
        .unzip()
}

/// Naming hints for the prototype's typed local registers (`local v: Vector3`,
/// or a local the compiler inferred from a builtin such as `Vector3.new` /
/// `buffer.create` / `coroutine.create`).  Tags without a naming hint
/// (`number`, `string`, `table`, `any`) are dropped.  The register/PC ranges
/// are the compiler's own scope records, so the lifter can attribute each
/// hint to the exact definitions of that source local.
pub(crate) fn typed_local_hints_from_bytecode(
    type_info: Option<&deserializer::function::FunctionTypeInfo>,
    userdata_type_names: &[(u8, &[u8])],
) -> Vec<lifter::TypedLocalHint> {
    let Some(info) = type_info else {
        return Vec::new();
    };
    info.local_types
        .iter()
        .filter(|local| local.end_pc > local.start_pc)
        .filter_map(|local| {
            type_hint_from_bytecode(local.type_tag, userdata_type_names).map(|name| lifter::TypedLocalHint {
                register: local.register,
                start_pc: local.start_pc,
                end_pc: local.end_pc,
                name,
            })
        })
        .collect()
}

/// Diagnostic: dump the compiler-recorded type information of every
/// prototype (`MEDAL_DUMP_TYPES=1`).  One line per prototype:
/// `TYPES proto=<id> params=<n> sig=[tags] upvals=[tags] locals=<count>`,
/// followed by one `TYPES-LOCAL` line per typed local, then a
/// `TYPES-USERDATA` line listing the tagged userdata names of the chunk.
fn debug_dump_types(chunk: &deserializer::chunk::Chunk) {
    let mut out = String::new();
    for (id, function) in chunk.functions.iter().enumerate() {
        let Some(info) = function.type_info.as_ref() else {
            out.push_str(&format!(
                "TYPES proto={id} params={} sig=none\n",
                function.num_parameters
            ));
            continue;
        };
        out.push_str(&format!(
            "TYPES proto={id} params={} sig={:?} upvals={:?} locals={}\n",
            function.num_parameters,
            info.parameter_types,
            info.upvalue_types,
            info.local_types.len()
        ));
        for local in &info.local_types {
            out.push_str(&format!(
                "TYPES-LOCAL proto={id} tag={} reg={} pc={}..{}\n",
                local.type_tag, local.register, local.start_pc, local.end_pc
            ));
        }
    }
    out.push_str(&format!(
        "TYPES-USERDATA {:?}\n",
        chunk
            .userdata_type_names
            .iter()
            .map(|(index, name)| format!("{index}={}", String::from_utf8_lossy(name)))
            .collect::<Vec<_>>()
    ));
    eprint!("{out}");
}

/// A valid terminal block cannot gain CFG edges during SSA expression inlining.
/// Keep malformed/prestructured control on the ordinary cleanup path: a
/// trailing If can mutate its condition before legacy edge validation fails.
fn terminal_cleanup_block(function: &Function) -> Option<petgraph::stable_graph::NodeIndex> {
    if function.graph().node_count() != 1 || function.graph().edge_count() != 0 { return None; }
    let node = function.entry().as_ref().copied()?;
    let block = function.block(node)?;
    ast::telemetry::count("ssa_cleanup_terminal_eligible", 1);
    block.iter().enumerate().all(|(index, statement)| matches!(statement,
        ast::Statement::Assign(_) | ast::Statement::Call(_) | ast::Statement::MethodCall(_)
        | ast::Statement::SetList(_) | ast::Statement::Comment(_) | ast::Statement::Empty(_))
        || (index + 1 == block.len() && matches!(statement, ast::Statement::Return(_))))
        .then_some(node)
}

/// False is the original round/budget schedule, retained as an independent
/// test oracle. Specialization skips only passes proved inert: topology/phi
/// passes on a terminal block, and any pass on what it last left unchanged.
fn cleanup_ssa<const SPECIALIZE: bool>(
    function: &mut Function,
    local_to_group: &ssa::construct::RegisterGroups,
    cells: &mut CellGroups,
    incoming_upvalue_ids: &FxHashSet<u64>,
    mut rounds_left: usize,
) -> bool {
    let mut changed = true;
    let mut dominator_cache = None;
    // Inlining again would change nothing, nor would any other pass that has
    // run since: what it left is what the last one saw.
    let mut settled = false;
    // As if its empty entry block had just been merged into it.
    let mut merged = function.single_block;
    while changed {
        if rounds_left == 0 {
            return false;
        }
        rounds_left -= 1;
        changed = false;
        if SPECIALIZE && terminal_cleanup_block(function).is_some() {
            ast::telemetry::count("ssa_cleanup_terminal_admitted", 1);
            #[cfg(test)]
            SSA_CLEANUP_TERMINAL_ADMISSIONS.with(|count| count.set(count.get() + 1));
            ast::telemetry::count("ssa_cleanup_terminal_statements",
                function.blocks().next().unwrap().1.len() as u64);
            for _ in 0..1 + usize::from(merged) {
                if settled { break; }
                ptime!(F_SSA_INLINE);
                settled = ssa::inline::inline_with_readonly_captures(function, local_to_group,
                    cells.upvalue_to_group, cells.readonly_ids, Some(incoming_upvalue_ids));
            }
            return true;
        }

        let nodes = function.graph().node_count();
        let topology_changed = {
            ptime!(F_STRUCTURE_JUMPS);
            structure_jumps(function, &mut dominator_cache) | std::mem::take(&mut merged)
        };
        changed |= topology_changed;
        if SPECIALIZE && settled && !topology_changed && function.graph().node_count() == nodes {
            return true;
        }

        {
            ptime!(F_SSA_INLINE);
            settled = ssa::inline::inline_with_readonly_captures(function, local_to_group,
                cells.upvalue_to_group, cells.readonly_ids, Some(incoming_upvalue_ids));
        }
        function.settled = None;
        if SPECIALIZE && terminal_cleanup_block(function).is_some() {
            continue;
        }
        // A pass that mints locals on every run may not skip one.
        let minted = ast::current_local_id();

        let sc = {
            ptime!(F_STRUCTURE_CONDS);
            structure_luau_conditionals(function, &|local| cells.protected.contains(local))
        };
        if topology_changed || sc.topology_changed { dominator_cache = None; }
        if sc.changed
        // || {
        //     let post_dominators = post_dominators(function.graph_mut());
        //     structure_for_loops(&mut function, &dominators, &post_dominators)
        // }
        {
            changed = true;
        }
        let mut local_map = FxHashMap::default();
        // TODO: loop until returns false?
        let rp = {
            ptime!(F_REMOVE_PARAMS);
            ssa::construct::remove_unnecessary_params(
                function,
                &mut local_map,
                Some(cells.upvalue_to_group),
                Some(local_to_group),
            )
        };
        if rp {
            changed = true;
            cells.adopt_replacements(&local_map);
        }
        settled &= !sc.changed && !rp && local_map.is_empty() && ast::current_local_id() == minted;
        {
            ptime!(F_APPLY_MAP);
            ssa::construct::apply_local_map(function, local_map);
        }
    }
    true
}

/// The captured cells of a function as SSA cleanup sees them.
struct CellGroups<'a> {
    /// Each version of a cell, by its group root.
    upvalue_to_group: &'a mut IndexMap<ast::RcLocal, ast::RcLocal>,
    /// Versions no source-like allocation may reuse.
    protected: &'a mut FxHashSet<ast::RcLocal>,
    /// Versions of immutable incoming cells: nothing can change them.
    readonly_ids: &'a FxHashSet<u64>,
}

impl CellGroups<'_> {
    /// A captured cell's version replaced by a value of its register from
    /// outside the cell (the trivial phi `enabled = phi(flag, enabled)`
    /// becomes `flag`): that value now is the cell, so it joins the cell's
    /// group and protection. Otherwise later rounds treat it as a plain
    /// value, and the inliner folds a copy into it (`a = b`), making `a` and
    /// `b` one variable.
    fn adopt_replacements(&mut self, local_map: &FxHashMap<ast::RcLocal, ast::RcLocal>) {
        if self.upvalue_to_group.is_empty() || local_map.is_empty() { return; }
        let mut adopted = local_map.iter().filter_map(|(from, to)| {
            let cell = self.upvalue_to_group.get(from)?;
            let mut to = to;
            while let Some(next) = local_map.get(to) {
                to = next;
            }
            (!self.upvalue_to_group.contains_key(to)).then(|| (to.clone(), cell.clone()))
        }).collect::<Vec<_>>();
        if adopted.is_empty() {
            return;
        }
        adopted.sort_by_key(|(local, _)| local.stable_id());
        for (local, cell) in adopted {
            self.protected.insert(local.clone());
            self.upvalue_to_group.entry(local).or_insert(cell);
        }
    }
}

/// The roots of the cells this function passes (`passed_roots`) that no
/// closure writes: every closure capturing one by reference leaves that
/// upvalue unassigned, and so does each closure it hands the upvalue on to
/// (`written_slots`, from `capture_effects`). Only this function's own
/// definitions, which SSA sees, then change such a cell.
fn unwritten_cells(
    function: &Function,
    upvalue_to_group: &IndexMap<ast::RcLocal, ast::RcLocal>,
    mut passed_roots: FxHashSet<ast::RcLocal>,
    written_slots: Option<&[Vec<bool>]>,
) -> FxHashSet<ast::RcLocal> {
    if passed_roots.is_empty() { return passed_roots; }
    let Some(written_slots) = written_slots else { return FxHashSet::default() };
    for (_, block) in function.blocks() {
        for statement in block.iter() {
            statement.traverse_rvalues_ref(&mut |value| {
                let ast::RValue::Closure(closure) = value else { return };
                let prototype = closure.function.0.lock().bytecode_proto_id;
                for (slot, upvalue) in closure.upvalues.iter().enumerate() {
                    let ast::Upvalue::Ref(local) = upvalue else { continue };
                    let Some(cell) = upvalue_to_group.get(local) else { continue };
                    let assigned = prototype
                        .and_then(|prototype| written_slots.get(prototype)?.get(slot).copied())
                        .unwrap_or(true);
                    if assigned {
                        passed_roots.remove(cell);
                    }
                }
            });
        }
    }
    passed_roots
}

/// See [`Function::reassigned_captures`]; `written_slots` as for
/// [`unwritten_cells`].
fn reassigned_captures(function: &Function, written_slots: &[Vec<bool>]) -> FxHashSet<ast::RcLocal> {
    let (mut captured, mut written) = (FxHashSet::default(), FxHashSet::default());
    for (_, block) in function.blocks() {
        for statement in block.iter() {
            statement.traverse_rvalues_ref(&mut |value| {
                let ast::RValue::Closure(closure) = value else { return };
                let prototype = closure.function.0.lock().bytecode_proto_id;
                for (slot, upvalue) in closure.upvalues.iter().enumerate() {
                    let ast::Upvalue::Ref(local) = upvalue else { continue };
                    let assigned = prototype.and_then(|prototype| written_slots.get(prototype)?.get(slot).copied());
                    if assigned.unwrap_or(true) { written.insert(local.clone()) } else { captured.insert(local.clone()) };
                }
            });
        }
    }
    captured.retain(|local| !written.contains(local));
    captured
}

#[cfg(test)]
mod ssa_cleanup_tests;

#[cfg(test)]
thread_local! {
    static SSA_CLEANUP_TERMINAL_ADMISSIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}



/// Two loops that share a header (`repeat while true do ... end until c` at
/// -O0, where both bodies start at one instruction) leave the structurer one
/// header for two loops. The outer one gets an empty header of its own, before
/// the shared one: the edges that enter and its back edges reach that instead.
fn split_shared_loop_headers(function: &mut Function) {
    use cfg::block::{BlockEdge, BranchType};
    use petgraph::stable_graph::NodeIndex;
    for _ in 0..8 {
        let Some(entry) = *function.entry() else { return };
        let dominators = cfg::dominators::Dominators::new(function.graph(), entry);
        let dominates = |above: NodeIndex, mut node: NodeIndex| loop {
            if node == above {
                break true;
            }
            match dominators.immediate_dominator(node) {
                Some(parent) if parent != node => node = parent,
                _ => break false,
            }
        };
        // The nodes of the loop that `latch` closes on `header`.
        let natural = |header: NodeIndex, latch: NodeIndex| {
            let mut nodes = FxHashSet::from_iter([header]);
            let mut stack = vec![latch];
            while let Some(node) = stack.pop() {
                if nodes.insert(node) {
                    stack.extend(function.predecessor_blocks(node));
                }
            }
            nodes
        };
        let split = function.graph().node_indices().find_map(|header| {
            let mut latches = function.predecessor_blocks(header).filter(|&latch| dominates(header, latch)).collect::<Vec<_>>();
            latches.sort_unstable();
            latches.dedup();
            if latches.len() < 2 {
                return None;
            }
            let loops = latches.iter().map(|&latch| natural(header, latch)).collect::<Vec<_>>();
            let mut distinct: Vec<&FxHashSet<NodeIndex>> = Vec::new();
            for nodes in &loops {
                if !distinct.contains(&nodes) {
                    distinct.push(nodes);
                }
            }
            if distinct.len() < 2 {
                return None;
            }
            // The inner loop leaves only into the others: its `break` and its
            // failed condition reach the outer loop's single post-inner-loop
            // continuation (`until`), possibly through empty unconditional
            // jump trampolines emitted at -O0, and every outer latch is reached
            // through that continuation rather than through sibling `if/elseif`
            // arms of a single multi-`continue` loop.
            let resolve_continuation = |mut target: NodeIndex| {
                for _ in 0..8 {
                    let Some(block) = function.block(target) else {
                        break;
                    };
                    if !block.is_empty() {
                        break;
                    }
                    let mut succs = function.successor_blocks(target);
                    let (Some(next), None) = (succs.next(), succs.next()) else {
                        break;
                    };
                    if next == header || next == target {
                        break;
                    }
                    target = next;
                }
                target
            };
            let leaves_into_others = |nodes: &FxHashSet<NodeIndex>| {
                let mut exits = FxHashSet::default();
                for &node in nodes {
                    for target in function.successor_blocks(node) {
                        if target == header || nodes.contains(&target) {
                            continue;
                        }
                        if !distinct.iter().any(|other| *other != nodes && other.contains(&target)) {
                            return false;
                        }
                        let resolved = resolve_continuation(target);
                        if !distinct.iter().all(|other| *other == nodes || other.contains(&resolved)) {
                            return false;
                        }
                        exits.insert(resolved);
                    }
                }
                exits.len() == 1
            };
            // Of several the innermost: its back edge stands first in the code.
            let inner = distinct.iter().copied().find(|nodes| leaves_into_others(nodes))?;
            let inner_latches = latches.iter().zip(&loops).filter(|(_, nodes)| *nodes == inner).map(|(&latch, _)| latch);
            Some((header, inner_latches.collect::<Vec<_>>()))
        });
        let Some((header, inner_latches)) = split else { return };
        let outer = function.new_block();
        let mut entering = function.predecessor_blocks(header).filter(|node| !inner_latches.contains(node)).collect::<Vec<_>>();
        entering.sort_unstable();
        entering.dedup();
        for node in entering {
            let edges = function.remove_edges(node).into_iter()
                .map(|(target, edge)| (if target == header { outer } else { target }, edge))
                .collect();
            function.set_edges(node, edges);
        }
        function.set_edges(outer, vec![(header, BlockEdge::new(BranchType::Unconditional))]);
        function.loop_headers.insert(outer);
        if entry == header {
            function.set_entry(outer);
        }
    }
}
fn decompile_function(
    ast_function: Arc<Mutex<ast::Function>>,
    mut function: Function,
    upvalues_in: Vec<ast::RcLocal>,
    control_flow_policy: ControlFlowOutputPolicy,
    readonly_upvalues: &[bool],
    // Per prototype and upvalue slot, whether closures assign it
    // (`capture_effects`); `None` when that analysis refused.
    written_slots: Option<&[Vec<bool>]>,
    sharing: ast::coalesce_locals::Sharing,
    // In-place updates may print as one variable (`offset += 1`).
    live_self_updates: bool,
    holds_copies: bool,
) -> (
    ByAddress<Arc<Mutex<ast::Function>>>,
    Vec<ast::RcLocal>,
    Option<DecompileDiagnostic>,
    Option<Box<cfg::provenance::FunctionTrace>>,
) {
    let function_id = function.id;
    let minted_ids = ast::current_local_id();
    if function.may_hold_closures && let Some(written_slots) = written_slots {
        function.reassigned_captures = reassigned_captures(&function, written_slots);
    }
    split_shared_loop_headers(&mut function);
    let (_, local_to_group, upvalue_in_groups, upvalue_passed_groups) = {
        ptime!(F_SSA_CONSTRUCT);
        cfg::ssa::construct(&mut function, &upvalues_in)
    };
    if let Some(trace) = &mut function.provenance { trace.phase = "ssa_cleanup"; }
    // Every SSA version belonging to an incoming or passed-upvalue group
    // aliases a captured cell. Keep all of those identities protected
    // from source-like iterator/result-local allocation; protecting only the
    // original `upvalues_in` IDs misses versions introduced on a nested
    // closure's incoming edge and can let a loop register shadow that cell.
    // Passed groups are canonicalized to fresh dummy locals below, so allocate
    // those roots once and include the exact same IDs in the protected set.
    let passed_group_roots = upvalue_passed_groups
        .iter()
        .map(|_| ast::RcLocal::default())
        .collect::<Vec<_>>();
    // Only numeric IDs are retained: an effect certificate must not add AST
    // owners or alter the reference-count based reconstruction decisions.
    // Every other local, including a cell passed to a child closure, is a
    // register of this function.
    let incoming = || upvalue_in_groups.iter()
        .flat_map(|(root, group)| std::iter::once(root).chain(group.iter()));
    let passed = || upvalue_passed_groups.iter().flat_map(|group| group.iter()).chain(&passed_group_roots);
    let incoming_count = upvalue_in_groups.iter().map(|(_, group)| group.len() + 1).sum::<usize>();
    let cell_count = incoming_count + upvalue_passed_groups.iter().map(|group| group.len() + 1).sum::<usize>();
    let mut incoming_upvalue_ids = FxHashSet::with_capacity_and_hasher(incoming_count, Default::default());
    incoming_upvalue_ids.extend(incoming().map(ast::RcLocal::stable_id));
    let readonly_capture_ids = incoming_cells::readonly(
        &upvalues_in, readonly_upvalues, &upvalue_in_groups, &incoming_upvalue_ids,
    );
    let mut protected_upvalue_locals = FxHashSet::with_capacity_and_hasher(cell_count, Default::default());
    protected_upvalue_locals.extend(incoming().chain(passed()).cloned());
    let mut local_capture_bindings = FxHashSet::with_capacity_and_hasher(
        cell_count - incoming_count, Default::default(),
    );
    local_capture_bindings.extend(passed().cloned());
    let passed_roots = passed_group_roots.iter().cloned().collect::<FxHashSet<_>>();
    let mut upvalue_to_group = IndexMap::with_capacity_and_hasher(cell_count, Default::default());
    upvalue_to_group.extend(upvalue_in_groups
        .into_iter()
        .chain(
            upvalue_passed_groups
                .into_iter()
                .zip(passed_group_roots)
                .map(|(group, root)| (root, group)),
        )
        .flat_map(|(i, g)| g.into_iter().map(move |u| (u, i.clone()))));
    // The SSA inliner still treats these as cells: this function writes
    // them, and every version is one variable once destructed.
    let unwritten_cells = unwritten_cells(&function, &upvalue_to_group, passed_roots, written_slots);
    {
        ptime!(F_PRESERVE);
        cfg::source_bindings::preserve_conditional_results(&function, &protected_upvalue_locals);
        cfg::source_bindings::mark_declared_nils(&function, &local_to_group);
    }
    // TODO: REFACTOR: some way to write a macro that states
    // if cfg::ssa::inline results in change then structure_jumps, structure_compound_conditionals,
    // structure_for_loops and remove_unnecessary_params must run again.
    // if structure_compound_conditionals results in change then dominators and post dominators
    // must be recalculated.
    // etc.
    // the macro could also maybe generate an optimal ordering?
    if ast::env_flag!("MEDAL_DUMP_CFG") {
        eprintln!("CFG parameters id={} {:?}; capture groups {:?}", function.id,
            function.parameters.iter().map(ast::RcLocal::stable_id).collect::<Vec<_>>(),
            upvalue_to_group.iter().map(|(local, group)| (local.stable_id(), group.stable_id())).collect::<Vec<_>>());
        debug_dump_cfg(&function, "pre-inline");
    }
    // Each normal round consumes CFG nodes or phi transports. A size-derived
    // budget also bounds an accidental rewrite cycle without imposing a small
    // fixed limit on legitimate large functions.
    let rounds_left = (function.graph().node_count()
        + function.graph().edge_weights().map(|edge| edge.arguments.len()).sum::<usize>()
        + 1).saturating_mul(4).max(64);
    let initial_cell_versions = upvalue_to_group.len();
    let mut cells = CellGroups {
        upvalue_to_group: &mut upvalue_to_group,
        protected: &mut protected_upvalue_locals,
        readonly_ids: &readonly_capture_ids,
    };
    if !cleanup_ssa::<true>(&mut function, &local_to_group, &mut cells, &incoming_upvalue_ids, rounds_left)
    {
        ast_function.lock().body = unsupported_structuring_sentinel();
        return (ByAddress(ast_function), upvalues_in, Some(DecompileDiagnostic {
            stage: "ssa_cleanup".into(), code: "rewrite_budget_exhausted".into(),
            function: format!("p{function_id}"), message: "CFG simplification exceeded its size-derived iteration budget".into(),
        }), function.provenance.take());
    }
    // Cleanup only appends versions. Follow their group roots without
    // revisiting every original version or allocating a second list.
    if !local_capture_bindings.is_empty() {
        for index in initial_cell_versions..upvalue_to_group.len() {
            let (local, root) = upvalue_to_group.get_index(index).unwrap();
            if local_capture_bindings.contains(root) {
                local_capture_bindings.insert(local.clone());
            }
        }
    }
    #[cfg(debug_assertions)]
    debug_assert!(upvalue_to_group.iter().all(|(local, root)|
        !local_capture_bindings.contains(root) || local_capture_bindings.contains(local)));
    // cfg::dot::render_to(&function, &mut std::io::stdout()).unwrap();
    if ast::env_flag!("MEDAL_DUMP_CFG") {
        debug_dump_cfg(&function, "pre-destruct");
    }
    if function.provenance.is_some() {
        cfg::provenance::record_selects(&mut function, "pre_destruct");
        let bindings = cfg::provenance::binding_ids(&function);
        let trace = function.provenance.as_mut().unwrap();
        trace.pre_destruct_bindings = bindings;
        trace.phase = "ssa_destruction";
    }
    {
        ptime!(F_DESTRUCT);
        ssa::Destructor::new(
            &mut function,
            upvalue_to_group,
            upvalues_in.iter().cloned().collect(),
        )
        .with_register_groups(&local_to_group)
        .with_unwritten_cells(&unwritten_cells)
        .with_live_self_updates(live_self_updates)
        .destruct();
    }
    // The orphans the SSA inliner kept aside go to the de-inliner, their
    // captures renamed as the body's locals.
    ast_function.lock().orphans = std::mem::take(&mut function.orphans);
    // Freeze the trace before speculative structuring clones the CFG. This
    // history contains IDs/strings only and must never keep locals alive.
    if function.provenance.is_some() {
        let bindings = cfg::provenance::binding_ids(&function);
        function.provenance.as_mut().unwrap().post_destruct_bindings = bindings;
    }
    let trace = function.provenance.take();
    // Destruction picks a member/root of each captured-cell group. None of
    // these SSA identities belongs to an incoming upvalue group.
    function.local_capture_bindings = local_capture_bindings;
    if ast::env_flag!("MEDAL_DUMP_CFG") {
        debug_dump_cfg(&function, "post-destruct");
    }
    // The proof-driven pass is read-only: it never mutates CFG nodes or nested
    // AST containers, so it can borrow the CFG for its proof. Keep the
    // original in an Option to transfer ownership to at most one fallback.
    let mut fallback_source = Some(function);
    // Source-like structuring may mint temporary export locals while proving
    // nested-loop live-outs.  If that speculative attempt is rejected, rewind
    // the per-function allocator before building the fallback so failed
    // speculation cannot perturb fallback names or local identity ordering.
    let source_like_id_base = ast::current_local_id();
    let mut source_like_protected_locals = protected_upvalue_locals;
    source_like_protected_locals.extend(
        upvalues_in.iter().chain(&fallback_source.as_ref().unwrap().parameters).cloned(),
    );
    let params;
    let is_variadic = fallback_source.as_ref().unwrap().is_variadic;
    let mut used_certified_dispatcher = false;
    // A straight-line function is its own structure. Without a trace (whose
    // node origins record clones) its statements move out of the CFG instead
    // of being cloned, as do most of any function's when source-like
    // structuring succeeds: its result can never need the control-flow fallback.
    let terminal_block = if trace.is_none() {
        restructure::take_terminal_single_block(fallback_source.as_mut().unwrap())
    } else { None };
    let took_terminal_block = terminal_block.is_some();
    let (mut lifted, used_source_like, source_like_rejection) = {
        ptime!(F_RESTRUCTURE);
        let source_like_attempt = match terminal_block {
            Some(block) => restructure::StructureAttempt::Structured(block),
            None if trace.is_none() => restructure::lift_source_like_attempt_moving_with_ignored_locals(
                fallback_source.as_mut().unwrap(),
                &source_like_protected_locals,
            ),
            None => restructure::lift_source_like_attempt_borrowed_with_ignored_locals(
                fallback_source.as_ref().unwrap(),
                &source_like_protected_locals,
            ),
        };
        match source_like_attempt {
            restructure::StructureAttempt::Structured(block) => {
                params = if trace.is_none() {
                    std::mem::take(&mut fallback_source.as_mut().unwrap().parameters)
                } else {
                    fallback_source.as_ref().unwrap().parameters.clone()
                };
                (block, true, None)
            }
            rejection => {
                params = fallback_source.as_ref().unwrap().parameters.clone();
                let rejection_description = match &rejection {
                    restructure::StructureAttempt::Unsupported => (
                        "source_like_unsupported".to_string(),
                        "source-like structurer has no proven representation".to_string(),
                    ),
                    restructure::StructureAttempt::Unsafe(reason) => (
                        format!("source_like_unsafe_{reason:?}"),
                        format!("source-like proof rejected: {reason}"),
                    ),
                    restructure::StructureAttempt::Structured(_) => unreachable!(),
                };
                if ast::env_flag!("MEDAL_DEBUG_RESTRUCTURE") {
                    let function = fallback_source.as_ref().unwrap();
                    eprintln!(
                        "source-like structuring rejected function id={} name={:?}: {:?}",
                        function.id, function.name, rejection
                    );
                }
                ast::set_local_id_base(source_like_id_base);
                // This path has no later dispatcher retry. Consume the
                // original without recursively duplicating its AST.
                let function = fallback_source.take().unwrap();
                used_certified_dispatcher = true;
                let locals_to_ignore = upvalues_in.iter().chain(params.iter()).cloned().collect();
                let block =
                    certified_fallback_for_policy(function, &locals_to_ignore, control_flow_policy)
                        .unwrap_or_else(unsupported_structuring_sentinel);
                (block, false, Some(rejection_description))
            }
        }
    };
    // A straight-line block has no jump or branch for these passes to change.
    if !took_terminal_block {
        ptime!(F_SIMPLIFY_GOTOS);
        simplify_gotos(&mut lifted);
    }
    // Collapse cloned continuations before choosing lexical declarations.
    // Otherwise their shared SSA identities force branch-private temporaries
    // into a common ancestor, and late factoring leaves those declarations
    // stranded outside the helper bodies the de-inliner should recognize.
    if !took_terminal_block {
        ptime!(F_FACTOR_TAILS);
        ast::factor_common_tails::factor_function_tails(&mut lifted, &source_like_protected_locals);
    }
    let checks_timer = prof::Timer::new(&prof::F_CHECKS);
    let mut residual = !took_terminal_block
        && (ast::simplify_gotos::block_has_goto_or_label(&lifted)
            || ast::simplify_gotos::block_has_unlowered_control(&lifted));
    drop(checks_timer);
    // Only coalesce linearly when the AST is already free of raw gotos/labels;
    // functions that still need `structure_irreducible_dispatchers` coalesce
    // right after their dispatchers are lowered into structured loops below.
    let minted = ast::current_local_id().saturating_sub(minted_ids) as usize;
    let apart = sharing == ast::coalesce_locals::Sharing::Apart;
    let want_coalesce = !(apart && holds_copies)
        && (sharing > ast::coalesce_locals::Sharing::Deferred
            || minted + params.len() > ast::coalesce_locals::LOCAL_LIMIT);
    let coalesce_timer = prof::Timer::new(&prof::F_COALESCE);
    if !residual && want_coalesce {
        ast::coalesce_locals::coalesce_generated_locals_in_function(
            &mut lifted, &source_like_protected_locals, &params, &upvalues_in, sharing,
        );
    }
    drop(coalesce_timer);
    if residual && !used_certified_dispatcher {
        let locals_to_ignore = upvalues_in.iter().chain(params.iter()).cloned().collect();
        let source_like_end_id = ast::current_local_id();
        if used_source_like {
            ast::set_local_id_base(source_like_id_base);
        }
        let moved = used_source_like && trace.is_none();
        if control_flow_policy == ControlFlowOutputPolicy::StrictNoSyntheticControl || moved {
            debug_assert!(!moved, "a structured function has no residual control flow");
            lifted = unsupported_structuring_sentinel();
        } else if let Some(fallback) = fallback_source.take().and_then(|function| {
            used_certified_dispatcher = true;
            certified_fallback_for_policy(function, &locals_to_ignore, control_flow_policy)
        }) {
            lifted = fallback;
        } else {
            // Never retain a partially structured block when the certified
            // fallback declines the graph. An unlowered marker makes the final
            // invariant fail closed instead of silently changing the program.
            lifted = unsupported_structuring_sentinel();
            // Keep the allocator above every id minted by either speculative
            // attempt so later cleanup passes cannot alias one of its locals.
            ast::set_local_id_base(source_like_end_id.max(ast::current_local_id()));
        }
    }
    if used_certified_dispatcher
        && control_flow_policy == ControlFlowOutputPolicy::StrictNoSyntheticControl
    {
        // The strict policy is intentionally fail-closed even if a later AST
        // pass happens to simplify the dispatcher into ordinary loops.  The
        // caller asked for proof that no synthetic control was needed, and
        // this function did not have that proof at the structuring boundary.
        lifted = unsupported_structuring_sentinel();
        residual = true;
    }
    if !took_terminal_block {
        ptime!(F_FLATTEN_GUARDS);
        flatten_guards(&mut lifted);
    }
    let block = Arc::new(lifted.into());
    {
        ptime!(F_DECLARE_LOCALS);
        LocalDeclarer::new(minted_ids).declare_locals(
            // TODO: why does block.clone() not work?
            Arc::clone(&block),
            upvalues_in.iter().chain(&params),
        );
    }
    if holds_copies {
        ast::flatten_guards::unnest_loop_exits(&mut block.lock());
    }
    // Nested functions are lowered, and diagnosed, on their own.
    let diagnostic = if residual {
        {
            ptime!(F_HOIST);
            hoist_locals_for_gotos(&mut block.lock());
        }
        // General irreducible Relooper fallback runs after LocalDeclarer: its state
        // transitions cross synthetic loop iterations, so declarations live across
        // those transitions must already be known and can be hoisted outside exactly
        // that local dispatcher (without guessing parameters/upvalues).
        // A dispatcher introduced for an inner region can expose a now-local
        // direct-label set in its parent. Iterate to a fixed point so one pass
        // does not leave a validly lowerable residual label behind.
        if control_flow_policy == ControlFlowOutputPolicy::AllowCertifiedDispatcher {
            while ast::simplify_gotos::structure_irreducible_dispatchers(&mut block.lock()) != 0 {}
        }

        // Capture a typed reason at the function boundary. The final chunk-level
        // invariant still decides success/failure, but this preserves which
        // function and which proof stage produced the residual control flow.
        let has_residual = {
            let body = block.lock();
            ast::simplify_gotos::function_tree_has_residual_control(&body)
        };
        if !has_residual && want_coalesce {
            fn strip_own_declarations(block: &mut ast::Block) {
                block.0.retain_mut(|stmt| match stmt {
                    ast::Statement::Assign(assign) if assign.prefix => {
                        if assign.right.is_empty() {
                            return false;
                        }
                        assign.prefix = false;
                        true
                    }
                    ast::Statement::If(node) => {
                        strip_own_declarations(&mut node.then_block.lock());
                        strip_own_declarations(&mut node.else_block.lock());
                        true
                    }
                    ast::Statement::While(node) => {
                        strip_own_declarations(&mut node.block.lock());
                        true
                    }
                    ast::Statement::Repeat(node) => {
                        strip_own_declarations(&mut node.block.lock());
                        true
                    }
                    ast::Statement::NumericFor(node) => {
                        strip_own_declarations(&mut node.block.lock());
                        true
                    }
                    ast::Statement::GenericFor(node) => {
                        strip_own_declarations(&mut node.block.lock());
                        true
                    }
                    _ => true,
                });
            }
            {
                let mut body = block.lock();
                strip_own_declarations(&mut body);
                ast::coalesce_locals::coalesce_generated_locals_in_function(
                    &mut body,
                    &source_like_protected_locals,
                    &params,
                    &upvalues_in,
                    sharing,
                );
            }
            LocalDeclarer::new(minted_ids).declare_locals(
                Arc::clone(&block),
                upvalues_in.iter().chain(&params),
            );
        }
        has_residual
        .then(|| DecompileDiagnostic {
            stage: "final_invariant".to_string(),
            code: source_like_rejection
                .as_ref()
                .map(|(code, _)| code.clone())
                .unwrap_or_else(|| "residual_control_flow".to_string()),
            function: format!("p{function_id}"),
            message: source_like_rejection
                .map(|(_, message)| message)
                .unwrap_or_else(|| {
                    "structured AST still contains an internal goto/label or loop marker"
                        .to_string()
                }),
        })
    } else {
        None
    };

    {
        let mut ast_function = ast_function.lock();
        ast_function.body = Arc::try_unwrap(block).unwrap().into_inner();
        ast_function.lowered = true;
        ast_function.parameters = params;
        ast_function.is_variadic = is_variadic;
    }
    (ByAddress(ast_function), upvalues_in, diagnostic, trace)
}

#[cfg(test)]
mod option_tests {
    use super::{
        ASSUME_NO_NAN, ControlFlowOutputPolicy, DONT_REUSE_VAR, DecompileOptions, NO_SYNTH_HELPERS,
        STRICT_NO_SYNTHETIC_CONTROL, certified_fallback_for_policy,
    };
    use cfg::function::Function;
    use rustc_hash::FxHashSet;

    #[test]
    fn decompile_option_bits_round_trip() {
        let options = DecompileOptions {
            dont_reuse_var: true,
            no_synth_helpers: true,
            assume_no_nan: true,
            ..DecompileOptions::default()
        };
        assert_eq!(
            DecompileOptions::from_flag_bits(options.bits()),
            Some(options)
        );
        assert_eq!(
            options.bits(),
            DONT_REUSE_VAR | NO_SYNTH_HELPERS | ASSUME_NO_NAN
        );
        assert!(DecompileOptions::from_flag_bits(1 << 31).is_none());
    }

    #[test]
    fn strict_control_policy_round_trips_through_flag_bits() {
        let options = DecompileOptions {
            control_flow_policy: ControlFlowOutputPolicy::StrictNoSyntheticControl,
            ..DecompileOptions::default()
        };
        assert_eq!(
            DecompileOptions::from_flag_bits(options.bits()),
            Some(options)
        );
        assert_ne!(options.bits() & STRICT_NO_SYNTHETIC_CONTROL, 0);
        assert_eq!(
            DecompileOptions::from_flag_bits(STRICT_NO_SYNTHETIC_CONTROL)
                .expect("strict flag is supported")
                .control_flow_policy,
            ControlFlowOutputPolicy::StrictNoSyntheticControl
        );
    }

    #[test]
    fn loop_synthesis_requires_opt_in_and_survives_option_transport() {
        assert!(!DecompileOptions::default().synthesize_arithmetic_loops);
        let enabled = DecompileOptions {
            synthesize_arithmetic_loops: true,
            ..DecompileOptions::default()
        };
        assert_eq!(enabled.bits(), super::SYNTHESIZE_ARITHMETIC_LOOPS);
        assert_eq!(DecompileOptions::from_flag_bits(enabled.bits()), Some(enabled));
        assert_eq!(DecompileOptions::default().union(enabled), enabled);
        assert_eq!(enabled.union(DecompileOptions::default()), enabled);
    }

    #[test]
    fn presentation_opt_ins_round_trip_and_union() {
        let defaults = DecompileOptions::default();
        assert!(!defaults.compact_style && !defaults.assume_standard_libraries && !defaults.no_deinline);
        for (enabled, bit) in [
            (DecompileOptions { compact_style: true, ..defaults }, super::COMPACT_STYLE),
            (DecompileOptions { assume_standard_libraries: true, ..defaults }, super::ASSUME_STANDARD_LIBRARIES),
            (DecompileOptions { no_deinline: true, ..defaults }, super::NO_DEINLINE),
        ] {
            assert_eq!(enabled.bits(), bit);
            assert_eq!(DecompileOptions::from_flag_bits(bit), Some(enabled));
            assert_eq!(defaults.union(enabled), enabled);
        }
    }

    #[test]
    fn provenance_opt_in_round_trips_and_unions() {
        let enabled = DecompileOptions {
            emit_binding_provenance: true,
            ..DecompileOptions::default()
        };
        assert_eq!(DecompileOptions::from_flag_bits(enabled.bits()), Some(enabled));
        assert_eq!(enabled.bits(), super::EMIT_BINDING_PROVENANCE);
        assert_eq!(DecompileOptions::default().union(enabled), enabled);
        assert_eq!(enabled.union(DecompileOptions::default()), enabled);
    }

    #[test]
    fn compact_annotations_require_artifact_provenance_and_separate_cache_options() {
        let compact = DecompileOptions { compact_annotations: true, ..Default::default() };
        assert_eq!(DecompileOptions::from_flag_bits(compact.bits()), Some(compact));
        assert_eq!(DecompileOptions::default().union(compact), compact);
        assert!(super::try_decompile_bytecode_with_options(&[], 1, None, compact)
            .unwrap_err().contains("compact annotations require"));
        assert!(!DecompileOptions::default().compact_annotations);
        assert_ne!(compact.bits(), 0);
    }

    #[test]
    fn strict_policy_rejects_certified_dispatcher_after_fallback_selection() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        function.set_entry(entry);
        function
            .block_mut(entry)
            .unwrap()
            .push(ast::Return::new(Vec::new()).into());

        let allow = certified_fallback_for_policy(
            function.clone(),
            &FxHashSet::default(),
            ControlFlowOutputPolicy::AllowCertifiedDispatcher,
        );
        assert!(
            allow.is_some(),
            "diagnostic dispatcher mode should allow fallback"
        );
        let base = ast::current_local_id();
        assert!(
            certified_fallback_for_policy(
                function,
                &FxHashSet::default(),
                ControlFlowOutputPolicy::StrictNoSyntheticControl,
            )
            .is_none()
        );
        assert_eq!(ast::current_local_id(), base, "strict mode minted a dispatcher local");
    }

    #[test]
    fn irreducible_fallback_preserves_parameters_for_synthetic_local_naming() {
        use triomphe::Arc;

        let mut function = Function::new(0);
        let state_param = ast::RcLocal::default();
        state_param.0.lock().add_source_binding(ast::SourceBinding {
            origin: ast::BindingOrigin::DebugLocal {
                prototype: 0,
                register: 0,
                start_pc: 0,
                end_pc: 1,
            },
            name: "controlFlowState".into(),
        });
        let flag_param = ast::RcLocal::default();
        function.parameters = vec![state_param.clone(), flag_param.clone()];

        // Irreducible two-entry loop: entry branches to either `left` or `right`,
        // `left` jumps to `right`, and `right` loops back to `left` or returns
        // the `controlFlowState` parameter.
        let entry = function.new_block();
        let left = function.new_block();
        let right = function.new_block();
        let exit = function.new_block();
        function.set_entry(entry);

        function.block_mut(entry).unwrap().push(
            ast::If::new(ast::RValue::Local(flag_param.clone()), ast::Block::default(), ast::Block::default()).into(),
        );
        function.block_mut(left).unwrap().push(
            ast::Call::new(ast::Global::from("stepLeft").into(), vec![]).into(),
        );
        function.block_mut(right).unwrap().push(
            ast::Call::new(ast::Global::from("stepRight").into(), vec![]).into(),
        );
        function.block_mut(right).unwrap().push(
            ast::If::new(ast::RValue::Local(flag_param.clone()), ast::Block::default(), ast::Block::default()).into(),
        );
        function.block_mut(exit).unwrap().push(
            ast::Return::new(vec![ast::RValue::Local(state_param.clone())]).into(),
        );

        let edge_then = cfg::block::BlockEdge::new(cfg::block::BranchType::Then);
        let edge_else = cfg::block::BlockEdge::new(cfg::block::BranchType::Else);
        let edge_uncond = cfg::block::BlockEdge::new(cfg::block::BranchType::Unconditional);
        function.set_edges(entry, vec![(left, edge_then.clone()), (right, edge_else.clone())]);
        function.set_edges(left, vec![(right, edge_uncond)]);
        function.set_edges(right, vec![(left, edge_then), (exit, edge_else)]);

        let ast_function = Arc::new(parking_lot::Mutex::new(ast::Function::default()));
        let (_, _, diagnostic, _) = super::decompile_function(
            ast_function.clone(),
            function,
            Vec::new(),
            ControlFlowOutputPolicy::AllowCertifiedDispatcher,
            &[],
            None,
            ast::coalesce_locals::Sharing::Deferred,
            false,
            false,
        );
        assert!(diagnostic.is_none(), "unexpected fallback diagnostic: {diagnostic:?}");
        let lowered = ast_function.lock();
        assert_eq!(lowered.parameters.len(), 2);
        let rendered = lowered.body.to_string();
        assert!(
            !rendered.contains("local controlFlowState ="),
            "fallback synthetic state local shadowed named parameter:\n{rendered}"
        );
        assert!(
            rendered.contains("local controlFlowState_1 ="),
            "expected collision-free synthetic state local:\n{rendered}"
        );
    }
}

#[cfg(test)]
mod v11_fixtures {
    //! Hand-crafted Luau v11 bytecode fixtures.
    //!
    //! These build minimal serialized chunks by hand
    //! to exercise: the per-proto feedback-vector read, the new aux-bearing opcodes
    //! (GETUDATAKS/SETUDATAKS/NAMECALLUDATA/NEWCLASSMEMBER/CALLFB) and the AD-form
    //! CMPPROTO. `encode_key = 1` makes the per-opcode `wrapping_mul` descramble an
    //! identity, so opcode bytes are literal ordinals.

    use super::try_decompile_bytecode_with_script_name as decompile;

    #[test]
    fn renders_parameter_types_from_bytecode() {
        use crate::deserializer::function::*;
        let names: Vec<(u8, &[u8])> = vec![(0u8, b"CFrame"), (1u8, b"Color3")];
        let info = FunctionTypeInfo {
            parameter_types: vec![
                LBC_TYPE_TABLE,
                LBC_TYPE_NUMBER,
                LBC_TYPE_STRING | LBC_TYPE_OPTIONAL_BIT,
                LBC_TYPE_VECTOR,
                LBC_TYPE_FUNCTION,
                LBC_TYPE_TAGGED_USERDATA_BASE,
                LBC_TYPE_TAGGED_USERDATA_BASE + 1 | LBC_TYPE_OPTIONAL_BIT,
                LBC_TYPE_USERDATA,
                LBC_TYPE_ANY,
            ],
            upvalue_types: Vec::new(),
            local_types: Vec::new(),
        };
        let (annotations, hints) = super::parameter_types_from_bytecode(Some(&info), 9, &names);
        assert_eq!(
            annotations,
            vec![
                None,
                Some("number".to_string()),
                Some("string?".to_string()),
                Some("Vector3".to_string()),
                None,
                Some("CFrame".to_string()),
                Some("Color3?".to_string()),
                None,
                None,
            ]
        );
        assert_eq!(
            hints,
            vec![
                None,
                None,
                None,
                Some("vector3".to_string()),
                Some("callback".to_string()),
                Some("cframe".to_string()),
                Some("color".to_string()),
                None,
                None,
            ]
        );
        // A signature that does not match the parameter count is ignored.
        assert_eq!(
            super::parameter_types_from_bytecode(Some(&info), 3, &names),
            (Vec::new(), Vec::new())
        );
        assert_eq!(
            super::parameter_types_from_bytecode(None, 3, &names),
            (Vec::new(), Vec::new())
        );
    }

    #[test]
    fn hint_only_type_decoder_matches_annotations_for_every_tag_and_byte_name() {
        use crate::deserializer::function::*;
        // The old combined decoder is an independent oracle, including lossy
        // byte-name decoding, Unicode lowercasing and first-duplicate wins.
        fn old(tag: u8, names: &[(u8, &[u8])]) -> (Option<String>, Option<String>) {
            let optional = tag & LBC_TYPE_OPTIONAL_BIT != 0;
            let annotation = |name: &str| if optional { format!("{name}?") } else { name.to_string() };
            match tag & !LBC_TYPE_OPTIONAL_BIT {
                LBC_TYPE_NIL => (Some("nil".into()), None),
                LBC_TYPE_BOOLEAN => (Some(annotation("boolean")), Some("flag".into())),
                LBC_TYPE_NUMBER => (Some(annotation("number")), None),
                LBC_TYPE_STRING => (Some(annotation("string")), None),
                LBC_TYPE_VECTOR => (Some(annotation("Vector3")), Some("vector3".into())),
                LBC_TYPE_BUFFER => (Some(annotation("buffer")), Some("buf".into())),
                LBC_TYPE_THREAD => (Some(annotation("thread")), Some("thread".into())),
                LBC_TYPE_FUNCTION => (None, Some("callback".into())),
                base @ LBC_TYPE_TAGGED_USERDATA_BASE..LBC_TYPE_TAGGED_USERDATA_END => {
                    let Some(name) = names.iter().find(|(index, _)| *index == base - LBC_TYPE_TAGGED_USERDATA_BASE)
                        .map(|(_, name)| String::from_utf8_lossy(name).into_owned()) else { return (None, None); };
                    let hint = match name.as_str() {
                        "CFrame" => "cframe".into(),
                        "Color3" => "color".into(),
                        "Vector2" => "vector2".into(),
                        "UDim2" | "UDim" => "udim".into(),
                        "RaycastResult" => "raycastResult".into(),
                        "NumberRange" => "range".into(),
                        other => {
                            let mut chars = other.chars();
                            let Some(first) = chars.next() else { return (None, None); };
                            first.to_lowercase().collect::<String>() + chars.as_str()
                        }
                    };
                    (Some(annotation(&name)), Some(hint))
                }
                _ => (None, None),
            }
        }
        let spellings: &[&[u8]] = &[
            b"CFrame", b"Color3", b"Vector2", b"UDim2", b"UDim", b"RaycastResult",
            b"NumberRange", b"Widget42", b"", b"\xff\x80Name", b"\0Name",
            "\u{130}tem".as_bytes(), "\u{c9}lan".as_bytes(),
        ];
        let all_names = (0..32).map(|index| (index, spellings[index as usize % spellings.len()]))
            .collect::<Vec<_>>();
        for names in [Vec::new(), all_names, vec![(0, b"".as_slice()), (0, b"CFrame".as_slice())],
            vec![(0, b"CFrame".as_slice()), (0, b"".as_slice())]] {
            for tag in 0..=u8::MAX {
                let expected = old(tag, &names);
                assert_eq!(super::parameter_type_from_bytecode(tag, &names), expected, "parameter tag {tag}");
                assert_eq!(super::type_hint_from_bytecode(tag, &names), expected.1, "local tag {tag}");
            }
            let mut info = FunctionTypeInfo::default();
            info.local_types = (0..=u8::MAX).map(|tag| TypedLocal {
                type_tag: tag, register: tag, start_pc: usize::from(tag), end_pc: usize::from(tag) + 1,
            }).collect();
            info.local_types.extend([
                TypedLocal { type_tag: LBC_TYPE_VECTOR, register: 1, start_pc: 8, end_pc: 8 },
                TypedLocal { type_tag: LBC_TYPE_BOOLEAN, register: 2, start_pc: 9, end_pc: 3 },
            ]);
            let expected = info.local_types.iter().filter(|local| local.end_pc > local.start_pc)
                .filter_map(|local| old(local.type_tag, &names).1.map(|name| crate::lifter::TypedLocalHint {
                    register: local.register, start_pc: local.start_pc, end_pc: local.end_pc, name,
                })).collect::<Vec<_>>();
            assert_eq!(super::typed_local_hints_from_bytecode(Some(&info), &names), expected);
        }
        assert!(super::typed_local_hints_from_bytecode(None, &[]).is_empty());
    }

    // --- opcode ordinals used below ---
    const LOADN: u8 = 4;
    const LOADK: u8 = 5;
    const GETGLOBAL: u8 = 7; // aux
    const CALL: u8 = 21;
    const RETURN: u8 = 22;
    const NEWTABLE: u8 = 53; // aux
    const DUPCLOSURE: u8 = crate::op_code::OpCode::LOP_DUPCLOSURE as u8;
    const GETUDATAKS: u8 = 83; // aux
    const SETUDATAKS: u8 = 84; // aux
    const NAMECALLUDATA: u8 = 85; // aux
    const NEWCLASSMEMBER: u8 = 86; // aux
    const CALLFB: u8 = 87; // aux
    const CMPPROTO: u8 = 88; // aux, AD-form

    fn leb128(mut n: u64) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let mut byte = (n & 0x7f) as u8;
            n >>= 7;
            if n != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if n == 0 {
                break;
            }
        }
        out
    }

    fn abc(op: u8, a: u8, b: u8, c: u8) -> u32 {
        (op as u32) | ((a as u32) << 8) | ((b as u32) << 16) | ((c as u32) << 24)
    }
    fn ad(op: u8, a: u8, d: i16) -> u32 {
        (op as u32) | ((a as u32) << 8) | ((d as u16 as u32) << 16)
    }
    /// A `CONSTANT_STRING` (tag 3) pointing at a 1-based string-table index.
    fn const_string(string_index_1based: u64) -> Vec<u8> {
        let mut v = vec![3u8];
        v.extend(leb128(string_index_1based));
        v
    }

    fn const_closure(proto_id: u64) -> Vec<u8> {
        let mut value = vec![6u8];
        value.extend(leb128(proto_id));
        value
    }

    #[derive(Default)]
    struct Proto {
        max_stack: u8,
        num_params: u8,
        num_upvalues: u8,
        is_vararg: u8,
        flags: u8,
        /// Raw 32-bit instruction words, INCLUDING aux words (as the on-wire stream).
        words: Vec<u32>,
        constants: Vec<Vec<u8>>,
        child_protos: Vec<usize>,
        function_name: usize,
        /// v11 feedback slots: (slot_type, pc). slot_type 0 == LFT_CALLTARGET.
        feedback: Vec<(u8, u64)>,
        cost: u64,
    }

    fn build_proto(p: &Proto, version: u8) -> Vec<u8> {
        let mut out = Vec::new();
        out.push(p.max_stack);
        out.push(p.num_params);
        out.push(p.num_upvalues);
        out.push(p.is_vararg);
        out.push(p.flags);
        out.extend(leb128(0)); // typeinfo blob length = 0
        out.extend(leb128(p.words.len() as u64));
        for w in &p.words {
            out.extend(w.to_le_bytes());
        }
        out.extend(leb128(p.constants.len() as u64));
        for c in &p.constants {
            out.extend(c);
        }
        out.extend(leb128(p.child_protos.len() as u64));
        for &cp in &p.child_protos {
            out.extend(leb128(cp as u64));
        }
        out.extend(leb128(0)); // line_defined
        out.extend(leb128(p.function_name as u64)); // debugname (0 = none)
        out.push(0); // has line info
        out.push(0); // has debug info
        if version >= 11 {
            out.extend(leb128(p.feedback.len() as u64));
            for &(slot_type, pc) in &p.feedback {
                out.push(slot_type);
                out.extend(leb128(pc));
            }
        }
        if version >= 12 && p.flags & 8 != 0 {
            out.extend(leb128(p.cost));
        }
        out
    }

    fn build_chunk(
        version: u8,
        types_version: u8,
        strings: &[&str],
        protos: &[Proto],
        main: usize,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.push(version);
        if version >= 4 {
            out.push(types_version);
        }
        out.extend(leb128(strings.len() as u64));
        for s in strings {
            out.extend(leb128(s.len() as u64));
            out.extend(s.as_bytes());
        }
        if types_version == 3 {
            out.push(0); // empty userdata type remapping table
        }
        out.extend(leb128(protos.len() as u64));
        for p in protos {
            let proto = build_proto(p, version);
            if version >= 12 {
                out.extend(leb128(proto.len() as u64));
            }
            out.extend(proto);
        }
        out.extend(leb128(main as u64));
        out
    }

    /// A one-proto chunk that does `LOADN r0, 1; return r0`.
    fn simple_return_proto(feedback: Vec<(u8, u64)>) -> Proto {
        Proto {
            max_stack: 1,
            words: vec![ad(LOADN, 0, 1), abc(RETURN, 0, 2, 0)],
            feedback,
            ..Default::default()
        }
    }

    #[test]
    fn fixed_entry_parameters_are_bound_from_the_module_arguments() {
        for n in 1..=3 {
            let root = Proto {
                num_params: n,
                max_stack: 5,
                words: vec![abc(RETURN, 0, n + 1, 0)],
                ..Default::default()
            };
            let output = decompile(&build_chunk(6, 1, &[], &[root], 0), 1, None).unwrap();
            let (binding, result) = output.trim().split_once(" = ...\nreturn ").unwrap();
            assert_eq!(binding.strip_prefix("local "), Some(result), "{output}");
            assert_eq!(result.split(", ").count(), usize::from(n));
            assert!(!output.contains("UNNAMED_"));
        }
    }

    #[test]
    fn variadic_entry_separates_fixed_parameters_from_open_results() {
        use crate::op_code::OpCode;
        let root = Proto {
            num_params: 2,
            is_vararg: 1,
            max_stack: 5,
            words: vec![
                abc(OpCode::LOP_PREPVARARGS as u8, 2, 0, 0),
                abc(OpCode::LOP_GETVARARGS as u8, 2, 0, 0),
                abc(RETURN, 0, 0, 0),
            ],
            ..Default::default()
        };
        let output = decompile(&build_chunk(6, 1, &[], &[root], 0), 1, None).unwrap();
        assert!(output.contains("function(p, p2, ...)"), "{output}");
        assert!(output.contains("return p, p2, ..."), "{output}");
        assert!(output.trim_end().ends_with("end)(...)"), "{output}");
    }

    #[test]
    fn v11_empty_feedback() {
        let blob = build_chunk(11, 1, &[], &[simple_return_proto(vec![])], 0);
        let out = decompile(&blob, 1, None).expect("v11 empty-feedback chunk must deserialize");
        assert!(out.contains("return"), "got: {out:?}");
    }

    /// A loop too long for 16-bit jump offsets reaches its exit and its body
    /// through `JUMP +1; JUMPX target` trampolines right before FORNPREP and
    /// FORNLOOP (Luau's long-jump expansion); the loop still pairs up.
    #[test]
    fn numeric_loop_through_jump_trampolines() {
        let op = |op: crate::op_code::OpCode| op as u8;
        let jumpx = |offset: i32| op(crate::op_code::OpCode::LOP_JUMPX) as u32 | ((offset as u32) << 8);
        let (jump, fornprep, fornloop) = (
            op(crate::op_code::OpCode::LOP_JUMP),
            op(crate::op_code::OpCode::LOP_FORNPREP),
            op(crate::op_code::OpCode::LOP_FORNLOOP),
        );
        let proto = Proto {
            max_stack: 4,
            words: vec![
                ad(LOADN, 0, 2),     // 0: limit
                ad(LOADN, 1, 1),     // 1: step
                ad(LOADN, 2, 1),     // 2: counter
                ad(jump, 0, 1),      // 3: over the trampoline
                jumpx(5),            // 4: to the exit, 10
                ad(fornprep, 0, -2), // 5: to the trampoline at 4
                ad(LOADN, 3, 7),     // 6: body
                ad(jump, 0, 1),      // 7: over the trampoline
                jumpx(-3),           // 8: to the body, 6
                ad(fornloop, 0, -2), // 9: to the trampoline at 8
                abc(RETURN, 0, 1, 0), // 10
            ],
            ..Default::default()
        };
        let blob = build_chunk(6, 1, &[], &[proto], 0);
        let output = decompile(&blob, 1, None).expect("a trampolined loop decompiles");
        assert!(output.contains("for "), "got: {output}");
    }

    /// The same trampolines around a generic loop: FORGPREP reaches FORGLOOP
    /// and FORGLOOP the body through them.
    #[test]
    fn generic_loop_through_jump_trampolines() {
        use crate::op_code::OpCode;
        let jumpx = |offset: i32| OpCode::LOP_JUMPX as u32 | ((offset as u32) << 8);
        let (loadnil, jump) = (OpCode::LOP_LOADNIL as u8, OpCode::LOP_JUMP as u8);
        let proto = Proto {
            max_stack: 6,
            words: vec![
                abc(loadnil, 0, 0, 0),                       // 0: generator
                abc(loadnil, 1, 0, 0),                       // 1: state
                abc(loadnil, 2, 0, 0),                       // 2: control
                ad(jump, 0, 1),                              // 3: over the trampoline
                jumpx(4),                                    // 4: to FORGLOOP, 9
                ad(OpCode::LOP_FORGPREP as u8, 0, -2),       // 5: to the trampoline at 4
                ad(LOADN, 5, 7),                             // 6: body
                ad(jump, 0, 1),                              // 7: over the trampoline
                jumpx(-3),                                   // 8: to the body, 6
                ad(OpCode::LOP_FORGLOOP as u8, 0, -2), 2,    // 9: to the trampoline at 8; two variables
                abc(RETURN, 0, 1, 0),                        // 11
            ],
            ..Default::default()
        };
        let blob = build_chunk(6, 1, &[], &[proto], 0);
        let output = decompile(&blob, 1, None).expect("a trampolined loop decompiles");
        assert!(output.contains("for "), "got: {output}");
    }

    /// A global no identifier spells is written `getfenv(1)["name"]`, which
    /// needs the standard `getfenv` over the environment the global is read
    /// from: refused once code names getfenv or setfenv (a constant, as a
    /// global or a key).
    #[test]
    fn unspellable_global_in_a_chunk_naming_getfenv_or_setfenv_is_refused() {
        let setglobal = crate::op_code::OpCode::LOP_SETGLOBAL as u8;
        let chunk = |words: Vec<u32>, strings: &[&str]| {
            let constants = (1..=strings.len() as u64).map(const_string).collect();
            build_chunk(6, 1, strings, &[Proto { max_stack: 1, words, constants, ..Default::default() }], 0)
        };
        let read = vec![abc(GETGLOBAL, 0, 0, 0), 0, abc(RETURN, 0, 2, 0)];
        let output = decompile(&chunk(read.clone(), &["bad name"]), 1, None).unwrap();
        assert!(output.contains(r#"getfenv(1)["bad name"]"#), "{output}");
        let assign = vec![abc(GETGLOBAL, 0, 0, 0), 0, abc(setglobal, 0, 0, 0), 1, abc(RETURN, 0, 2, 0)];
        assert!(decompile(&chunk(assign, &["bad name", "getfenv"]), 1, None).is_err());
        assert!(decompile(&chunk(read, &["bad name", "setfenv"]), 1, None).is_err());
    }

    /// Only `object:name(...)` compiles to NAMECALL, and only `0 / 0` and
    /// `-(0 / 0)` spell a NaN: bytecode patched past either is refused.
    #[test]
    fn unspelled_method_and_nan_payload_are_refused() {
        const NAMECALL: u8 = 20;
        let namecall = |method: &str| {
            let words = vec![
                abc(GETGLOBAL, 0, 0, 0), 0, abc(NAMECALL, 0, 0, 0), 1, abc(CALL, 0, 2, 1), abc(RETURN, 0, 1, 0),
            ];
            let constants = vec![const_string(1), const_string(2)];
            build_chunk(6, 1, &["obj", method], &[Proto { max_stack: 3, words, constants, ..Default::default() }], 0)
        };
        assert!(decompile(&namecall("method"), 1, None).unwrap().contains("obj:method()"));
        assert!(decompile(&namecall("bad name"), 1, None).unwrap_err().contains("method name"));
        let number = |bits: u64| {
            let mut constant = vec![2u8];
            constant.extend(f64::from_bits(bits).to_le_bytes());
            let words = vec![ad(LOADK, 0, 0), abc(RETURN, 0, 2, 0)];
            build_chunk(6, 1, &[], &[Proto { max_stack: 1, words, constants: vec![constant], ..Default::default() }], 0)
        };
        for spelled in [0x7ff8_0000_0000_0000, 0xfff8_0000_0000_0000] {
            assert!(decompile(&number(spelled), 1, None).unwrap().contains("(0 / 0)"));
        }
        assert!(decompile(&number(0x7ff8_0000_0000_1234), 1, None).unwrap_err().contains("NaN"));
    }

    /// A FASTCALL runs its builtin by id; only the call after it, run when
    /// the environment is not the standard one, names it. A fallback naming
    /// another function has no source spelling.
    #[test]
    fn fastcall_fallback_naming_another_function_is_refused() {
        use crate::op_code::OpCode;
        let (fastcall1, getimport, call, mov) = (
            OpCode::LOP_FASTCALL1 as u8,
            OpCode::LOP_GETIMPORT as u8,
            OpCode::LOP_CALL as u8,
            OpCode::LOP_MOVE as u8,
        );
        let chunk = |name: &str| {
            let import = (1u32 << 30) | (0 << 20);
            let mut import_constant = vec![4u8];
            import_constant.extend(import.to_le_bytes());
            let words = vec![
                abc(fastcall1, 40, 0, 3), // LBF_TYPE on R0, CALL at pc 4
                abc(mov, 2, 0, 0),
                ad(getimport, 1, 1),
                import,
                abc(call, 1, 2, 2),
                abc(RETURN, 1, 2, 0),
            ];
            let proto = Proto {
                max_stack: 3, num_params: 1, words, constants: vec![const_string(1), import_constant],
                ..Default::default()
            };
            build_chunk(6, 1, &[name], &[proto], 0)
        };
        let source = decompile(&chunk("type"), 1, None).unwrap();
        assert!(source.replace("(type)", "type").contains("type("), "{source}");
        let error = decompile(&chunk("typ "), 1, None).unwrap_err();
        assert!(error.contains("a builtin call names another function"), "{error}");
        assert!(decompile(&chunk("typeof"), 1, None).is_err());
    }

    /// FORNPREP keeps limit and step in registers a source `for` has no name
    /// for: crafted bytecode reading the limit register after the loop must
    /// not become `for _ = 1, 3 do end; local v; return v`.
    #[test]
    fn numeric_for_hidden_limit_read_after_the_loop_is_refused() {
        const FORNPREP: u8 = 56;
        const FORNLOOP: u8 = 57;
        let proto = Proto {
            max_stack: 3,
            words: vec![
                ad(LOADN, 0, 3),
                ad(LOADN, 1, 1),
                ad(LOADN, 2, 1),
                ad(FORNPREP, 0, 1),
                ad(FORNLOOP, 0, -1),
                abc(RETURN, 0, 2, 0),
            ],
            ..Default::default()
        };
        let blob = build_chunk(6, 1, &[], &[proto], 0);
        assert!(decompile(&blob, 1, None).is_err());
    }

    #[test]
    fn v12_proto_size_boundary_skips_extensions_and_cost() {
        // Append an unknown byte to the first declared proto and increase only
        // its size prefix. The second proto and main id must remain aligned.
        // Locate the first proto size after the version/types/string/proto-count
        // prefix (all zero-length in this fixture) and rebuild with an explicit
        // extension through the helper below for clarity.
        let mut expected = Vec::new();
        expected.push(12);
        expected.push(1);
        expected.extend(leb128(0)); // strings
        expected.extend(leb128(2)); // protos
        let mut first = build_proto(
            &{
                let mut p = simple_return_proto(vec![]);
                p.flags = 8;
                p
            },
            12,
        );
        first.push(0xa5); // unknown trailing per-proto field
        expected.extend(leb128(first.len() as u64));
        expected.extend(first);
        let second = build_proto(&simple_return_proto(vec![]), 12);
        expected.extend(leb128(second.len() as u64));
        expected.extend(second);
        expected.extend(leb128(0));
        let blob = expected;
        let out = decompile(&blob, 1, None).expect("v12 extension must be skipped");
        assert!(out.contains("return"), "got: {out:?}");
    }

    #[test]
    fn v12_malformed_proto_sizes_are_rejected() {
        let valid = build_chunk(12, 1, &[], &[simple_return_proto(vec![])], 0);
        // The first proto-size varint is immediately after the zero string and
        // one-proto list prefixes. A zero size cannot contain the known proto.
        let mut zero = valid.clone();
        zero.splice(4..5, leb128(0));
        assert!(decompile(&zero, 1, None).is_err());

        let mut oversized = valid;
        oversized.splice(4..5, leb128(usize::MAX as u64));
        assert!(decompile(&oversized, 1, None).is_err());
    }

    #[test]
    fn v13_vectord_preserves_double_precision() {
        let mut vectord = vec![11u8];
        for value in [1e300f64, 1e-300, 16777217.0, 4.0] {
            vectord.extend(value.to_le_bytes());
        }
        let proto = Proto {
            max_stack: 1,
            words: vec![ad(LOADK, 0, 0), abc(RETURN, 0, 2, 0)],
            constants: vec![vectord],
            ..Default::default()
        };
        let out = decompile(&build_chunk(13, 1, &[], &[proto], 0), 1, None)
            .expect("v13 VectorD chunk must deserialize");
        assert!(out.contains("1e300"), "got: {out:?}");
        assert!(out.contains("1e-300"), "got: {out:?}");
        assert!(out.contains("16777217"), "got: {out:?}");
    }

    /// `return pcall(g, h.k)` as compiled with FASTPCALL (v14): the arguments
    /// are evaluated first and the importable `pcall` is fetched last, in the
    /// fallback between FASTPCALL and CALL.
    fn fastpcall_proto(with_fastpcall: bool) -> Proto {
        const GETTABLEKS: u8 = 15;
        const FASTPCALL: u8 = crate::op_code::OpCode::LOP_FASTPCALL as u8;
        let mut words = vec![
            abc(GETGLOBAL, 1, 0, 0), 0,
            abc(GETGLOBAL, 2, 0, 0), 1,
            abc(GETTABLEKS, 2, 2, 0), 2,
        ];
        if with_fastpcall {
            words.push(abc(FASTPCALL, 0, 2, 2));
        }
        words.extend([abc(GETGLOBAL, 0, 0, 0), 3, abc(CALL, 0, 3, 0), abc(RETURN, 0, 0, 0)]);
        Proto {
            max_stack: 3,
            words,
            constants: (1..=4).map(const_string).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn v14_fastpcall_preserves_arguments_before_callee_lookup() {
        let strings = ["g", "h", "k", "pcall"];
        let blob = build_chunk(14, 3, &strings, &[fastpcall_proto(true)], 0);
        let out = decompile(&blob, 1, None).expect("v14 FASTPCALL chunk must decompile");
        assert_eq!(out.trim(), "return pcall(g, h.k)");
    }

    #[test]
    fn late_global_callee_without_fastpcall_stays_ordered() {
        // Explicit late lookup keeps argument snapshots without FASTPCALL metadata too.
        let strings = ["g", "h", "k", "pcall"];
        let blob = build_chunk(14, 3, &strings, &[fastpcall_proto(false)], 0);
        let out = decompile(&blob, 1, None).expect("chunk must decompile");
        assert_ne!(out.trim(), "return pcall(g, h.k)", "got: {out}");
        assert!(out.contains("pcall("), "got: {out}");
    }

    #[test]
    fn v15_is_rejected() {
        super::install_quiet_panic_hook();
        let blob = build_chunk(15, 3, &[], &[simple_return_proto(vec![])], 0);
        let result = std::panic::catch_unwind(|| decompile(&blob, 1, None));
        assert!(result.map_or(true, |out| out.is_err()));
    }

    // Frozen pre-U16 validator: retain duplicate adjacency construction,
    // sorting and error order as an independent differential oracle.
    fn validate_prototype_graph_reference(
        functions: &[crate::deserializer::function::Function],
        main: usize,
    ) -> Result<(), String> {
        if main >= functions.len() {
            return Err(format!(
                "malformed prototype graph: main prototype {main} is outside {} prototypes",
                functions.len()
            ));
        }

        // Build the graph from both the serialized child table and the closure
        // constructors that actually instantiate prototypes. DUPCLOSURE edges live
        // in Constant::Closure and are not represented by Function::functions.
        let mut adjacency = vec![Vec::new(); functions.len()];
        for (parent, function) in functions.iter().enumerate() {
            for &child in &function.functions {
                if child >= functions.len() {
                    return Err(format!(
                        "malformed prototype graph: prototype {parent} references out-of-range child {child}"
                    ));
                }
                adjacency[parent].push(child);
            }
            for instruction in &function.instructions {
                let crate::instruction::Instruction::AD { op_code, d, .. } = instruction else {
                    continue;
                };
                if !matches!(
                    op_code,
                    crate::op_code::OpCode::LOP_NEWCLOSURE | crate::op_code::OpCode::LOP_DUPCLOSURE
                ) {
                    continue;
                }
                let index = usize::try_from(*d).map_err(|_| {
                    format!(
                        "malformed prototype graph: prototype {parent} has negative {op_code:?} index {d}"
                    )
                })?;
                let child = match op_code {
                    crate::op_code::OpCode::LOP_NEWCLOSURE => {
                        *function.functions.get(index).ok_or_else(|| {
                            format!(
                                "malformed prototype graph: prototype {parent} NEWCLOSURE references out-of-range child-table index {index}"
                            )
                        })?
                    }
                    crate::op_code::OpCode::LOP_DUPCLOSURE => {
                        match function.constants.get(index) {
                            Some(crate::deserializer::constant::Constant::Closure(child)) => *child,
                            Some(_) => {
                                return Err(format!(
                                    "malformed prototype graph: prototype {parent} DUPCLOSURE constant {index} is not a closure"
                                ));
                            }
                            None => {
                                return Err(format!(
                                    "malformed prototype graph: prototype {parent} DUPCLOSURE references out-of-range constant {index}"
                                ));
                            }
                        }
                    }
                    _ => continue,
                };
                if child >= functions.len() {
                    return Err(format!(
                        "malformed prototype graph: prototype {parent} closure constructor references out-of-range child {child}"
                    ));
                }
                adjacency[parent].push(child);
            }
            adjacency[parent].sort_unstable();
            adjacency[parent].dedup();
        }

        // Validate every prototype, including unreachable ones, so malformed chunks
        // cannot become dangerous if a later pass changes traversal roots.
        let mut state = vec![0u8; functions.len()];
        for start in 0..functions.len() {
            if state[start] != 0 {
                continue;
            }
            state[start] = 1;
            let mut stack = vec![(start, 0usize)];
            while let Some((proto, next_child)) = stack.last_mut() {
                let children = &adjacency[*proto];
                if *next_child == children.len() {
                    state[*proto] = 2;
                    stack.pop();
                    continue;
                }
                let parent = *proto;
                let child = children[*next_child];
                *next_child += 1;
                match state[child] {
                    0 => {
                        state[child] = 1;
                        stack.push((child, 0));
                    }
                    1 => {
                        return Err(format!(
                            "malformed prototype graph: cycle from prototype {parent} to ancestor {child}"
                        ));
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn prototype_graph_functions(prototypes: &[Proto]) -> Vec<crate::deserializer::function::Function> {
        let encoded = build_chunk(11, 1, &[], prototypes, 0);
        let crate::deserializer::bytecode::Bytecode::Chunk(chunk) =
            crate::deserializer::deserialize(&encoded, 1).unwrap() else { panic!() };
        chunk.functions
    }

    #[test]
    fn prototype_graph_duplicate_edges_preserve_exact_boundary_errors() {
        let new = |index| ad(crate::op_code::OpCode::LOP_NEWCLOSURE as u8, 0, index);
        let check = |prototypes: Vec<Proto>, main, expected: Option<&str>| {
            let functions = prototype_graph_functions(&prototypes);
            let actual = super::validate_prototype_graph(&functions, main);
            assert_eq!(actual, validate_prototype_graph_reference(&functions, main));
            match expected {
                Some(message) => assert_eq!(actual.unwrap_err(), message),
                None => assert_eq!(actual, Ok(())),
            }
        };
        check(vec![], 0, Some("malformed prototype graph: main prototype 0 is outside 0 prototypes"));
        check(vec![simple_return_proto(vec![])], 1,
            Some("malformed prototype graph: main prototype 1 is outside 1 prototypes"));
        check(vec![Proto { child_protos: vec![99], words: vec![new(-1)], ..Default::default() }], 0,
            Some("malformed prototype graph: prototype 0 references out-of-range child 99"));
        check(vec![Proto { child_protos: vec![1], words: vec![new(i16::MIN)], ..Default::default() }, simple_return_proto(vec![])], 0,
            Some("malformed prototype graph: prototype 0 has negative LOP_NEWCLOSURE index -32768"));
        check(vec![Proto { child_protos: vec![1], words: vec![new(1)], ..Default::default() }, simple_return_proto(vec![])], 0,
            Some("malformed prototype graph: prototype 0 NEWCLOSURE references out-of-range child-table index 1"));
        check(vec![Proto { words: vec![ad(DUPCLOSURE, 0, -1)], ..Default::default() }], 0,
            Some("malformed prototype graph: prototype 0 has negative LOP_DUPCLOSURE index -1"));
        check(vec![Proto { words: vec![ad(DUPCLOSURE, 0, i16::MAX)], ..Default::default() }], 0,
            Some("malformed prototype graph: prototype 0 DUPCLOSURE references out-of-range constant 32767"));
        check(vec![Proto { words: vec![ad(DUPCLOSURE, 0, 0)], constants: vec![vec![0]], ..Default::default() }], 0,
            Some("malformed prototype graph: prototype 0 DUPCLOSURE constant 0 is not a closure"));
        check(vec![Proto { words: vec![ad(DUPCLOSURE, 0, 0)], constants: vec![const_closure(7)], ..Default::default() }], 0,
            Some("malformed prototype graph: prototype 0 closure constructor references out-of-range child 7"));
        // Invalid instructions in later prototypes still precede cycle checking.
        check(vec![Proto { child_protos: vec![0], ..simple_return_proto(vec![]) },
            Proto { words: vec![new(-1)], ..Default::default() }], 0,
            Some("malformed prototype graph: prototype 1 has negative LOP_NEWCLOSURE index -1"));
        // Unreachable cycles remain invalid; child sorting determines which
        // backedge is reported when several cycles are present.
        check(vec![simple_return_proto(vec![]), Proto { child_protos: vec![1], ..simple_return_proto(vec![]) }], 0,
            Some("malformed prototype graph: cycle from prototype 1 to ancestor 1"));
        check(vec![Proto { child_protos: vec![2, 1, 2], words: vec![new(0), new(1), new(2)], ..Default::default() },
            Proto { child_protos: vec![0], ..simple_return_proto(vec![]) },
            Proto { child_protos: vec![0], ..simple_return_proto(vec![]) }], 0,
            Some("malformed prototype graph: cycle from prototype 1 to ancestor 0"));
        check(vec![Proto { words: vec![ad(DUPCLOSURE, 0, 0)], constants: vec![const_closure(1)], ..Default::default() },
            Proto { words: vec![ad(DUPCLOSURE, 0, 0)], constants: vec![const_closure(0)], ..Default::default() }], 0,
            Some("malformed prototype graph: cycle from prototype 1 to ancestor 0"));
        // Maximum positive AD index, repeated instantiations, duplicate child
        // table entries, and an unused closure constant preserve acceptance.
        check(vec![Proto { child_protos: vec![1; i16::MAX as usize + 1],
            words: vec![new(i16::MAX); 2048], constants: vec![const_closure(7)], ..Default::default() },
            simple_return_proto(vec![])], 0, None);
    }

    #[test]
    fn prototype_graph_duplicate_edges_match_reference_for_dags_and_cycles() {
        for seed in 1..=256u64 {
            let mut state = seed;
            let mut random = |limit: usize| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                ((state >> 32) as usize) % limit
            };
            let count = 1 + random(24);
            let acyclic = seed % 2 == 1;
            let mut prototypes = Vec::new();
            for parent in 0..count {
                let first = if acyclic { parent + 1 } else { 0 };
                let targets = count - first;
                let child_protos = if targets == 0 { Vec::new() } else {
                    (0..random(8)).map(|_| first + random(targets)).collect::<Vec<_>>()
                };
                let constants = if targets == 0 { Vec::new() } else {
                    (0..random(4)).map(|_| const_closure((first + random(targets)) as u64)).collect::<Vec<_>>()
                };
                let mut words = Vec::new();
                for _ in 0..random(20) {
                    if !child_protos.is_empty() && random(2) == 0 {
                        words.push(ad(crate::op_code::OpCode::LOP_NEWCLOSURE as u8, 0, random(child_protos.len()) as i16));
                    } else if !constants.is_empty() {
                        words.push(ad(DUPCLOSURE, 0, random(constants.len()) as i16));
                    }
                }
                words.push(abc(RETURN, 0, 1, 0));
                prototypes.push(Proto { words, constants, child_protos, ..Default::default() });
            }
            let functions = prototype_graph_functions(&prototypes);
            for main in [0, count - 1, count, usize::MAX] {
                let actual = super::validate_prototype_graph(&functions, main);
                assert_eq!(actual, validate_prototype_graph_reference(&functions, main), "seed={seed}, main={main}");
                if acyclic && main < count { assert_eq!(actual, Ok(()), "seed={seed}"); }
            }
        }
    }

    #[test]
    fn cyclic_prototype_graph_is_rejected_before_lifting() {
        let mut self_cycle = simple_return_proto(vec![]);
        self_cycle.child_protos.push(0);
        let error = decompile(&build_chunk(11, 1, &[], &[self_cycle], 0), 1, None)
            .expect_err("self-referencing prototype must be rejected");
        assert!(error.contains("prototype graph: cycle"), "{error}");

        let mut first = simple_return_proto(vec![]);
        first.child_protos.push(1);
        let mut second = simple_return_proto(vec![]);
        second.child_protos.push(0);
        let error = decompile(&build_chunk(11, 1, &[], &[first, second], 0), 1, None)
            .expect_err("mutually recursive prototype references must be rejected");
        assert!(error.contains("prototype graph: cycle"), "{error}");
    }

    #[test]
    fn out_of_range_child_prototype_is_rejected_before_lifting() {
        let mut invalid = simple_return_proto(vec![]);
        invalid.child_protos.push(7);
        let error = decompile(&build_chunk(11, 1, &[], &[invalid], 0), 1, None)
            .expect_err("out-of-range child prototype must be rejected");
        assert!(error.contains("out-of-range child 7"), "{error}");
    }

    #[test]
    fn dupclosure_self_cycle_is_rejected_before_lifting() {
        let proto = Proto {
            max_stack: 1,
            words: vec![ad(DUPCLOSURE, 0, 0), abc(RETURN, 0, 2, 0)],
            constants: vec![const_closure(0)],
            ..Default::default()
        };
        let error = decompile(&build_chunk(11, 1, &[], &[proto], 0), 1, None)
            .expect_err("DUPCLOSURE self-cycle must be rejected");
        assert!(error.contains("prototype graph: cycle"), "{error}");
    }

    #[test]
    fn dupclosure_mutual_cycle_is_rejected_before_lifting() {
        let first = Proto {
            max_stack: 1,
            words: vec![ad(DUPCLOSURE, 0, 0), abc(RETURN, 0, 2, 0)],
            constants: vec![const_closure(1)],
            ..Default::default()
        };
        let second = Proto {
            max_stack: 1,
            words: vec![ad(DUPCLOSURE, 0, 0), abc(RETURN, 0, 2, 0)],
            constants: vec![const_closure(0)],
            ..Default::default()
        };
        let error = decompile(&build_chunk(11, 1, &[], &[first, second], 0), 1, None)
            .expect_err("mutual DUPCLOSURE cycle must be rejected");
        assert!(error.contains("prototype graph: cycle"), "{error}");
    }

    #[test]
    fn dupclosure_out_of_range_target_is_rejected_before_lifting() {
        let proto = Proto {
            max_stack: 1,
            words: vec![ad(DUPCLOSURE, 0, 0), abc(RETURN, 0, 2, 0)],
            constants: vec![const_closure(7)],
            ..Default::default()
        };
        let error = decompile(&build_chunk(11, 1, &[], &[proto], 0), 1, None)
            .expect_err("out-of-range DUPCLOSURE target must be rejected");
        assert!(error.contains("out-of-range child 7"), "{error}");
    }

    #[test]
    fn v11_nonempty_feedback_consumes_exact_bytes() {
        // Single proto, main=0, but a NON-empty feedback vector. If the feedback read
        // miscounts bytes, the trailing `main` varint desyncs (reads main=1, which is
        // out of bounds for a 1-proto chunk) and this fails — so success proves the
        // per-slot read (1 byte type + 1 varint pc) is exact.
        let empty = decompile(
            &build_chunk(11, 1, &[], &[simple_return_proto(vec![])], 0),
            1,
            None,
        )
        .unwrap();
        let with_fb = decompile(
            &build_chunk(11, 1, &[], &[simple_return_proto(vec![(0, 7)])], 0),
            1,
            None,
        )
        .expect("v11 non-empty feedback must deserialize");
        assert_eq!(
            empty, with_fb,
            "feedback vector must not affect source output"
        );
    }

    #[test]
    fn v11_multislot_feedback_no_desync_across_protos() {
        // proto0 carries a 2-slot feedback vector and is followed by proto1 (the main).
        // If proto0's feedback read desyncs, proto1's header parses as garbage and the
        // chunk fails — success proves alignment is preserved across protos.
        let proto0 = simple_return_proto(vec![(0, 3), (0, 9)]);
        let proto1 = simple_return_proto(vec![]);
        let blob = build_chunk(11, 1, &[], &[proto0, proto1], 1);
        let out = decompile(&blob, 1, None).expect("multi-slot feedback must not desync");
        assert!(out.contains("return"), "got: {out:?}");
    }

    #[test]
    fn v11_unknown_feedback_slot_type_is_error_not_panic() {
        // slot_type 1 is not LFT_CALLTARGET — must surface as a clean Err, never a
        // silent skip (which would desync) or a panic.
        let blob = build_chunk(11, 1, &[], &[simple_return_proto(vec![(1, 0)])], 0);
        let err = decompile(&blob, 1, None);
        assert!(
            err.is_err(),
            "unknown feedback slot type must be a deserialize error"
        );
    }

    #[test]
    fn v11_getudataks_lifts_like_field_access() {
        // r0 = obj (global); r1 = r0.field (GETUDATAKS); return r1.
        // The aux carries the constant index in its LOW 16 bits (1 -> "field") and a
        // userdata atom-cache value (5) in its HIGH 16 bits. If the lifter failed to
        // mask with & 0xFFFF it would index constant 0x50001 (out of bounds -> panic),
        // so this fixture genuinely exercises the mask rather than passing trivially.
        let proto = Proto {
            max_stack: 2,
            words: vec![
                abc(GETGLOBAL, 0, 0, 0),
                0, // aux: constant index 0 ("obj")
                abc(GETUDATAKS, 1, 0, 0),
                (5 << 16) | 1, // aux: high16 = atom cache, low16 = const index 1 ("field")
                abc(RETURN, 1, 2, 0),
            ],
            constants: vec![const_string(1), const_string(2)],
            ..Default::default()
        };
        let blob = build_chunk(11, 1, &["obj", "field"], &[proto], 0);
        let out = decompile(&blob, 1, None).expect("GETUDATAKS chunk must deserialize+lift");
        assert!(out.contains("field"), "GETUDATAKS key must appear: {out:?}");
    }

    #[test]
    fn v11_setudataks_lifts_like_field_write() {
        // r0 = obj (global); r1 = 5; obj.field = r1 (SETUDATAKS); return r0.
        // aux high16 (7) is the atom cache; low16 (1) is the constant index for "field".
        let proto = Proto {
            max_stack: 2,
            words: vec![
                abc(GETGLOBAL, 0, 0, 0),
                0, // aux: "obj"
                ad(LOADN, 1, 5),
                abc(SETUDATAKS, 1, 0, 0),
                (7 << 16) | 1, // aux: atom cache | const index 1 ("field")
                abc(RETURN, 0, 2, 0),
            ],
            constants: vec![const_string(1), const_string(2)],
            ..Default::default()
        };
        let blob = build_chunk(11, 1, &["obj", "field"], &[proto], 0);
        let out = decompile(&blob, 1, None).expect("SETUDATAKS chunk must deserialize+lift");
        assert!(out.contains("field"), "SETUDATAKS key must appear: {out:?}");
    }

    #[test]
    fn v11_namecalludata_and_callfb_followup_match_namecall() {
        // The most delicate change: NAMECALLUDATA lifts like NAMECALL (with an aux & 0xFFFF
        // key mask), and a NAMECALL/NAMECALLUDATA may be followed by CALLFB instead of CALL
        // (whose injected aux NOP must be consumed by the next loop iteration, not here).
        // Build `obj:method()` three ways and assert all produce identical source.
        const NAMECALL: u8 = 20;
        let strings = ["obj", "method"];
        // aux for the method name: high16 atom cache (only honored by the UDATA variant) | low16 const idx 1.
        let masked_method_aux: u32 = (9 << 16) | 1;

        // (1) plain NAMECALL + CALL
        let nc_call = Proto {
            max_stack: 3,
            words: vec![
                abc(GETGLOBAL, 0, 0, 0),
                0, // aux: "obj"
                abc(NAMECALL, 0, 0, 0),
                1, // aux: full aux = const idx 1 ("method")
                abc(CALL, 0, 2, 1),
                abc(RETURN, 0, 1, 0),
            ],
            constants: vec![const_string(1), const_string(2)],
            ..Default::default()
        };
        // (2) NAMECALLUDATA + CALL — exercises the aux & 0xFFFF method-key mask
        let ncu_call = Proto {
            max_stack: 3,
            words: vec![
                abc(GETGLOBAL, 0, 0, 0),
                0,
                abc(NAMECALLUDATA, 0, 0, 0),
                masked_method_aux, // high bits must be masked off -> const idx 1
                abc(CALL, 0, 2, 1),
                abc(RETURN, 0, 1, 0),
            ],
            constants: vec![const_string(1), const_string(2)],
            ..Default::default()
        };
        // (3) NAMECALL + CALLFB — exercises the CALLFB followup + its injected NOP
        let nc_callfb = Proto {
            max_stack: 3,
            words: vec![
                abc(GETGLOBAL, 0, 0, 0),
                0,
                abc(NAMECALL, 0, 0, 0),
                1,
                abc(CALLFB, 0, 2, 1),
                0xFFFF_FFFF, // aux: feedback slot id (sealed) — discarded
                abc(RETURN, 0, 1, 0),
            ],
            constants: vec![const_string(1), const_string(2)],
            ..Default::default()
        };

        let out_nc_call = decompile(&build_chunk(11, 1, &strings, &[nc_call], 0), 1, None).unwrap();
        let out_ncu_call =
            decompile(&build_chunk(11, 1, &strings, &[ncu_call], 0), 1, None).unwrap();
        let out_nc_callfb =
            decompile(&build_chunk(11, 1, &strings, &[nc_callfb], 0), 1, None).unwrap();

        assert!(
            out_nc_call.contains("method"),
            "method name must appear: {out_nc_call:?}"
        );
        assert!(
            out_nc_call.contains(':'),
            "should be a colon method call: {out_nc_call:?}"
        );
        assert_eq!(
            out_nc_call, out_ncu_call,
            "NAMECALLUDATA must lift identically to NAMECALL (masked key)"
        );
        assert_eq!(
            out_nc_call, out_nc_callfb,
            "a CALLFB followup must lift identically to a CALL followup"
        );
    }

    #[test]
    fn v11_callfb_lifts_identically_to_call() {
        // print(1): GETGLOBAL r0,"print"; LOADN r1,1; <CALL|CALLFB> r0; return
        let strings = ["print"];
        let call_proto = Proto {
            max_stack: 2,
            words: vec![
                abc(GETGLOBAL, 0, 0, 0),
                0, // aux: "print"
                ad(LOADN, 1, 1),
                abc(CALL, 0, 2, 1),
                abc(RETURN, 0, 1, 0),
            ],
            constants: vec![const_string(1)],
            ..Default::default()
        };
        let callfb_proto = Proto {
            max_stack: 2,
            words: vec![
                abc(GETGLOBAL, 0, 0, 0),
                0,
                ad(LOADN, 1, 1),
                abc(CALLFB, 0, 2, 1),
                0xFFFF_FFFF, // aux: feedback slot id (sealed) — discarded
                abc(RETURN, 0, 1, 0),
            ],
            constants: vec![const_string(1)],
            ..Default::default()
        };
        let call_out = decompile(&build_chunk(11, 1, &strings, &[call_proto], 0), 1, None).unwrap();
        let callfb_out =
            decompile(&build_chunk(11, 1, &strings, &[callfb_proto], 0), 1, None).unwrap();
        assert!(call_out.contains("print"), "got: {call_out:?}");
        assert_eq!(call_out, callfb_out, "CALLFB must lift identically to CALL");
    }

    #[test]
    fn v11_newclassmember_lifts_to_field_assign() {
        // local t = {}; t.method = 5; return t
        let proto = Proto {
            max_stack: 2,
            words: vec![
                abc(NEWTABLE, 0, 0, 0),
                0, // aux: array size
                ad(LOADN, 1, 5),
                abc(NEWCLASSMEMBER, 0, 0, 1),
                0, // aux: member-name constant index 0 ("method")
                abc(RETURN, 0, 2, 0),
            ],
            constants: vec![const_string(1)],
            ..Default::default()
        };
        let blob = build_chunk(11, 1, &["method"], &[proto], 0);
        let out = decompile(&blob, 1, None).expect("NEWCLASSMEMBER chunk must deserialize+lift");
        assert!(out.contains("method"), "member name must appear: {out:?}");
    }

    #[test]
    fn cmpproto_refuses_inaccurate_source_in_all_modes() {
        // VM-backed counterexample: nil is not a Luau closure, so the real
        // guard jumps to 222. The former truthiness lowering emitted 111.
        for version in [11, 12, 13] {
            for value in [abc(2, 0, 0, 0), abc(3, 0, 0, 0), ad(LOADN, 0, 1)] {
                for offset in [0, 1, 3] {
                    let proto = Proto {
                        max_stack: 2,
                        words: vec![value, ad(CMPPROTO, 0, offset), 0,
                            ad(LOADN, 1, 111), ad(23, 0, 1),
                            ad(LOADN, 1, 222), abc(RETURN, 1, 2, 0)],
                        ..Default::default()
                    };
                    let blob = build_chunk(version, 3, &[], &[proto], 0);
                    for allow_dispatcher in [false, true] {
                        let error = super::try_decompile_bytecode_with_options(
                            &blob, 1, None, super::DecompileOptions {
                                control_flow_policy: if allow_dispatcher {
                                    super::ControlFlowOutputPolicy::AllowCertifiedDispatcher
                                } else {
                                    super::ControlFlowOutputPolicy::StrictNoSyntheticControl
                                },
                                ..Default::default()
                            },
                        ).unwrap_err();
                        assert!(error.contains("unsupported runtime opcode CMPPROTO"), "{error}");
                        assert!(error.contains("prototype 0, pc 1"), "{error}");
                    }
                }
            }
        }
    }

    #[test]
    fn v12_wide_cost_preserves_next_prototype() {
        for cost in [0, 127, 128, 1u64 << 32, 1u64 << 63, u64::MAX] {
            let proto = Proto {
                max_stack: 1, flags: 8, cost,
                words: vec![abc(RETURN, 0, 1, 0)],
                ..Default::default()
            };
            let main = Proto {
                max_stack: 1,
                words: vec![ad(LOADN, 0, 43), abc(RETURN, 0, 2, 0)],
                ..Default::default()
            };
            let blob = build_chunk(12, 3, &[], &[proto, main], 1);
            assert_eq!(decompile(&blob, 1, None).unwrap().trim(), "return 43");
        }
    }

    #[test]
    fn v10_newclassmember_without_feedback_vector() {
        // Same NEWCLASSMEMBER program but as a v10 chunk: no feedback vector is read,
        // proving the version gate is correct (v10 must NOT try to read v11's section).
        let proto = Proto {
            max_stack: 2,
            words: vec![
                abc(NEWTABLE, 0, 0, 0),
                0,
                ad(LOADN, 1, 5),
                abc(NEWCLASSMEMBER, 0, 0, 1),
                0,
                abc(RETURN, 0, 2, 0),
            ],
            constants: vec![const_string(1)],
            ..Default::default()
        };
        let blob = build_chunk(10, 1, &["method"], &[proto], 0);
        let out = decompile(&blob, 1, None).expect("v10 NEWCLASSMEMBER chunk must deserialize");
        assert!(out.contains("method"), "got: {out:?}");
    }

    #[test]
    fn batch_matches_individual_and_preserves_order() {
        // Three distinguishable chunks so order-preservation is observable.
        let ret = build_chunk(11, 1, &[], &[simple_return_proto(vec![])], 0);

        let print_proto = Proto {
            max_stack: 2,
            words: vec![
                abc(GETGLOBAL, 0, 0, 0),
                0, // aux: "print"
                ad(LOADN, 1, 1),
                abc(CALL, 0, 2, 1),
                abc(RETURN, 0, 1, 0),
            ],
            constants: vec![const_string(1)],
            ..Default::default()
        };
        let print = build_chunk(11, 1, &["print"], &[print_proto], 0);

        let field_proto = Proto {
            max_stack: 2,
            words: vec![
                abc(GETGLOBAL, 0, 0, 0),
                0, // aux: "obj"
                abc(GETUDATAKS, 1, 0, 0),
                (5 << 16) | 1, // aux: atom cache | const idx 1 ("field")
                abc(RETURN, 1, 2, 0),
            ],
            constants: vec![const_string(1), const_string(2)],
            ..Default::default()
        };
        let field = build_chunk(11, 1, &["obj", "field"], &[field_proto], 0);

        // Individual (serial) decompilation — the gold standard.
        let i_ret = decompile(&ret, 1, None).unwrap();
        let i_print = decompile(&print, 1, None).unwrap();
        let i_field = decompile(&field, 1, None).unwrap();
        assert_ne!(i_ret, i_print);
        assert_ne!(i_print, i_field);

        // Batch (outer-parallel) decompilation must match item-for-item, in order.
        let inputs = vec![
            super::BatchInput {
                bytecode: &ret,
                encode_key: 1,
                script_name: None,
            },
            super::BatchInput {
                bytecode: &print,
                encode_key: 1,
                script_name: None,
            },
            super::BatchInput {
                bytecode: &field,
                encode_key: 1,
                script_name: None,
            },
        ];
        let out = super::decompile_batch(&inputs);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].as_ref().unwrap(), &i_ret);
        assert_eq!(out[1].as_ref().unwrap(), &i_print);
        assert_eq!(out[2].as_ref().unwrap(), &i_field);
    }

    #[test]
    fn batch_isolates_per_item_failure() {
        // Quiet the panic the bad item triggers (kept idempotent/global by Once).
        super::install_quiet_panic_hook();

        // First byte 99 is an unsupported bytecode version → the deserializer
        // `panic!`s. decompile_batch's outer catch_unwind must turn that into this
        // item's own Err, leaving the good item byte-identical and in order.
        let good = build_chunk(11, 1, &[], &[simple_return_proto(vec![])], 0);
        let good_src = decompile(&good, 1, None).unwrap();
        let garbage: &[u8] = &[99u8, 0, 0];

        let inputs = vec![
            super::BatchInput {
                bytecode: garbage,
                encode_key: 1,
                script_name: None,
            },
            super::BatchInput {
                bytecode: &good,
                encode_key: 1,
                script_name: None,
            },
        ];
        let out = super::decompile_batch(&inputs);
        assert_eq!(out.len(), 2);
        assert!(
            out[0].is_err(),
            "a panicking item must fail only its own slot, got: {:?}",
            out[0]
        );
        assert_eq!(
            out[1].as_ref().unwrap(),
            &good_src,
            "the good item must be byte-identical and stay at index 1"
        );
    }

    #[test]
    fn results_by_size_keep_index_order() {
        for sizes in [vec![], vec![0], vec![0, 0, 0], vec![5, 900, 1, 40, 40, 3, 0, 2, 7]] {
            let started = parking_lot::Mutex::new(Vec::new());
            let results = crate::par_by_size(&sizes, |index| { started.lock().push(index); index * 2 });
            assert_eq!(results, (0..sizes.len()).map(|index| index * 2).collect::<Vec<_>>());
            assert_eq!(started.lock().len(), sizes.len());
        }
    }

    #[test]
    fn batch_empty_is_empty() {
        assert!(super::decompile_batch(&[]).is_empty());
    }

    #[test]
    fn batch_dedup_uses_exact_bytes_decode_key_and_normalized_module_context() {
        let good = build_chunk(11, 1, &[], &[simple_return_proto(vec![])], 0);
        let items = [
            super::BatchInput { bytecode: &good, encode_key: 1, script_name: Some("A/Widget/init.lua") },
            super::BatchInput { bytecode: &good, encode_key: 1, script_name: Some("B/Widget.lua") },
            super::BatchInput { bytecode: &good, encode_key: 1, script_name: Some("B/Gadget.lua") },
            super::BatchInput { bytecode: &good, encode_key: 203, script_name: Some("B/Widget.lua") },
            super::BatchInput { bytecode: &[99], encode_key: 1, script_name: Some("B/Widget.lua") },
            super::BatchInput { bytecode: &[99], encode_key: 1, script_name: Some("C/Widget/init.lua") },
        ];
        let (representatives, slots, counts) = super::batch_layout(&items);
        assert_eq!(representatives, [0, 2, 3, 4]);
        assert_eq!(slots, [0, 0, 1, 2, 3, 3]);
        assert_eq!(counts, [2, 1, 1, 2]);
        let expected = items.iter().map(|item| decompile(item.bytecode, item.encode_key, item.script_name)).collect::<Vec<_>>();
        assert_eq!(super::decompile_batch(&items), expected);
    }
}

#[cfg(test)]
mod correctness_regressions {
    use base64::prelude::{BASE64_STANDARD, Engine as _};

    /// Compiled with `luau-compile --binary -O2 -g0` from a closure that rebuilds
    /// a captured table, followed by a numeric loop that reads it inside an outer
    /// while loop. The nested loop phis form a mutually-recursive SCC. Keep the
    /// auditable source beside the test even though the test embeds bytecode to
    /// avoid a runtime dependency on a particular Luau compiler binary.
    const NESTED_LOOP_UPVALUE_REBIND_SOURCE: &str =
        include_str!("../tests/fixtures/nested_loop_upvalue_rebind.luau");
    const NESTED_LOOP_UPVALUE_REBIND: &str = "CwMMBWl0ZW1zBmFjdGl2ZQRkYXRhCmZsb29ySW5kZXgDa2V5BXRhYmxlBmluc2VydAR0YXNrBHdhaXQJZ2V0Rmxvb3JzBXByaW50BXNwYXduAAMOAQEAAAApNQEAAAAAAAAKAQAAGQABABYAAQAGAQAAAgIAAAIDAABMAR0AGgUcAA8GBRgAAAAAGgYZAA8GBRgAAAAAAgcAAAIIAABMBhIAGgoRAA8LCuMBAAAAGgsOAA8LCiYCAAAAGgsLAAkMAAA2DQUAEAQNPgMAAAAQCQ1KBAAAAEo0DAMNAAAADAsIAAAcYIAVCwMBOgbt/wIAAAA6AeL/AgAAABYAAQAJAwEDAgMDAwQDBQUCAwQDBgMHBAAcYIAABAAAAAAHAAAACAAcNQAAAAAAAAATAQAARgEAAAwCAgAABACABAMBAFcCAgIAAAAAGgIQAAYCAQAMAwQAAAAwQBUDAQAVAgABBAQBADQCAAAEAwEAOAIGAAwFBgAAAFBADQYABFcFAgEBAAAAOQL6/xgA6v8LAAAAFgABAAcDCAMJBAAEAIADCgQAADBAAwsEAABQQAEAAQAAAAIABwAWAwAAAQIAB0EAAABAAAAADAEDAAAIEIAGAgAAFQECARYAAQAEBgEDCAMMBAAIEIABAQEAAAAAAg==";

    /// Roblox stores a script it could not compile as a zero version byte and
    /// the compiler's message (VoltMCP `ReplicatedStorage/BuilderGui`).
    #[test]
    fn a_roblox_compile_error_is_written_as_comments() {
        let decompile = |bytes: &[u8]| super::try_decompile_bytecode_with_script_name(bytes, 1, None).unwrap();
        assert_eq!(
            decompile(b"\0:16: Expected identifier when parsing method name, got 'end'"),
            "-- Roblox could not compile this script:\n-- :16: Expected identifier when parsing method name, got 'end'"
        );
        // Every line stays a comment, one ended by a lone carriage return too.
        assert_eq!(
            decompile(b"\0first\r\n\nsecond\rthird\n"),
            "-- Roblox could not compile this script:\n-- first\n--\n-- second\n-- third"
        );
        assert_eq!(decompile(b"\0"), "-- Roblox could not compile this script");
    }

    /// Attaching instruction history must not change which temporaries move.
    #[test]
    fn moving_temporaries_while_lifting_changes_no_source() {
        let bytecode = BASE64_STANDARD.decode(NESTED_LOOP_UPVALUE_REBIND).unwrap();
        let options = super::DecompileOptions { emit_binding_provenance: true, ..Default::default() };
        let traced = super::try_decompile_bytecode_artifact_with_options(&bytecode, 1, None, options).unwrap();
        assert_eq!(super::try_decompile_bytecode_with_script_name(&bytecode, 1, None).unwrap(), traced.source);
    }

    #[test]
    fn nested_loop_reads_live_rebound_upvalue_cell() {
        let bytecode = BASE64_STANDARD.decode(NESTED_LOOP_UPVALUE_REBIND).unwrap();
        let output = super::try_decompile_bytecode_with_script_name(&bytecode, 1, None).unwrap();
        assert!(NESTED_LOOP_UPVALUE_REBIND_SOURCE.contains("#cache"));

        let cell = output
            .lines()
            .find_map(|line| {
                line.strip_prefix("\tlocal ")
                    .and_then(|decl| decl.strip_suffix(" = {}"))
                    .filter(|name| !name.contains(char::is_whitespace))
            })
            .expect("fixture must declare the captured table cell");
        let stale_alias_suffix = format!(" = {cell}");

        assert!(
            !output.lines().any(|line| {
                // A snapshot inside rebuild after it assigns the new table is
                // valid (and can be required before a dynamic callee lookup).
                // The stale-cell regression hoisted it into the enclosing run.
                line.starts_with("\tlocal ") && line.ends_with(&stale_alias_suffix)
            }),
            "must not snapshot the captured table before the loop:\n{output}"
        );
        assert!(
            output.lines().any(|line| {
                let line = line.trim();
                line.starts_with("for ") && line.ends_with(&format!("#{cell} do"))
            }),
            "the numeric loop must read the cell rebound by the child closure:\n{output}"
        );
    }
}

fn collect_linked_upvalue_bindings(
    body: &mut ast::Block,
    linked_bindings: &mut BTreeMap<String, Vec<Vec<ast::RcLocal>>>,
) {
    for stat in &mut body.0 {
        stat.traverse_rvalues(&mut |rvalue| {
            if let ast::RValue::Closure(closure) = rvalue {
                let mut function = closure.function.lock();
                if let Some(function_id) = function.bytecode_function_id.clone() {
                    linked_bindings.entry(function_id).or_default().push(
                        closure
                            .upvalues
                            .iter()
                            .map(|upvalue| match upvalue {
                                ast::Upvalue::Copy(local) | ast::Upvalue::Ref(local) => {
                                    local.clone()
                                }
                            })
                            .collect(),
                    );
                }
                collect_linked_upvalue_bindings(&mut function.body, linked_bindings);
            }
        });
        match stat {
            ast::Statement::If(r#if) => {
                collect_linked_upvalue_bindings(&mut r#if.then_block.lock(), linked_bindings);
                collect_linked_upvalue_bindings(&mut r#if.else_block.lock(), linked_bindings);
            }
            ast::Statement::While(r#while) => {
                collect_linked_upvalue_bindings(&mut r#while.block.lock(), linked_bindings);
            }
            ast::Statement::Repeat(repeat) => {
                collect_linked_upvalue_bindings(&mut repeat.block.lock(), linked_bindings);
            }
            ast::Statement::NumericFor(numeric_for) => {
                collect_linked_upvalue_bindings(&mut numeric_for.block.lock(), linked_bindings);
            }
            ast::Statement::GenericFor(generic_for) => {
                collect_linked_upvalue_bindings(&mut generic_for.block.lock(), linked_bindings);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod fresh_closure_gate_tests {
    use super::*;
    use deserializer::{chunk::Chunk, constant::Constant, function::Function};
    use instruction::Instruction::{self, AD, BC};
    use op_code::OpCode::*;

    fn function(num_parameters: u8, num_upvalues: u8, instructions: Vec<Instruction>, constants: Vec<Constant>, functions: Vec<usize>) -> Function {
        Function {
            max_stack_size: 8,
            num_parameters,
            num_upvalues,
            is_vararg: false,
            flags: 0,
            instructions,
            constants,
            functions,
            line_defined: 0,
            function_name: 0,
            line_gap_log2: None,
            line_info_delta: None,
            abs_line_info_delta: None,
            has_debug_info: false,
            debug_locals: Vec::new(),
            debug_upvalue_name_indices: Vec::new(),
            type_info: None,
        }
    }

    fn bc(op_code: op_code::OpCode, a: u8, b: u8) -> Instruction {
        BC { op_code, a, b, c: 0, aux: 0 }
    }

    fn ad(op_code: op_code::OpCode, a: u8, d: i16) -> Instruction {
        AD { op_code, a, d, aux: 0 }
    }

    /// Main shares a closure (proto 3) and makes proto 1, a function with one
    /// parameter whose `body` makes proto 2, capturing one value with `capture`.
    fn chunk(body: Vec<Instruction>, shares: bool) -> Chunk<'static> {
        let mut main = vec![ad(LOP_NEWCLOSURE, 0, 0), bc(LOP_RETURN, 0, 1)];
        if shares {
            main.insert(0, ad(LOP_DUPCLOSURE, 1, 0));
        }
        let inner = function(0, 1, vec![bc(LOP_RETURN, 0, 1)], Vec::new(), Vec::new());
        Chunk {
            version: 6,
            string_table: Vec::new(),
            functions: vec![
                function(0, 0, main, vec![Constant::Closure(3)], vec![1]),
                function(1, 0, body, vec![Constant::Number(1.0)], vec![2]),
                inner,
                function(0, 0, vec![bc(LOP_RETURN, 0, 1)], Vec::new(), Vec::new()),
            ],
            main: 0,
            userdata_type_names: Vec::new(),
        }
    }

    fn makes_closure(prefix: Vec<Instruction>, capture: Instruction) -> Vec<Instruction> {
        let mut body = prefix;
        body.extend([ad(LOP_NEWCLOSURE, 3, 0), capture, bc(LOP_RETURN, 3, 2)]);
        body
    }

    #[test]
    fn a_constant_captured_by_value_may_print_shared() {
        let body = makes_closure(vec![ad(LOP_LOADK, 2, 0)], bc(LOP_CAPTURE, 0, 2));
        assert!(may_print_shared_fresh_closures(&chunk(body.clone(), true), false));
        // Without sharing anywhere (-O0), no literal is told apart.
        assert!(!may_print_shared_fresh_closures(&chunk(body.clone(), false), false));
        // A capture whose reads Luau folded is -O1 code all the same.
        assert!(may_print_shared_fresh_closures(&chunk(body.clone(), false), true));
        // So is a chunk with an import or a constant operand and no shared
        // closure at all.
        for o1 in [ad(LOP_GETIMPORT, 2, 0), bc(LOP_ADDK, 2, 2), ad(LOP_JUMPXEQKS, 2, 0)] {
            let mut chunk = chunk(body.clone(), false);
            chunk.functions[0].instructions.insert(0, o1);
            assert!(may_print_shared_fresh_closures(&chunk, false));
        }
        // `LOADN` is no evidence: -O0 loads a `for` loop's implicit step so.
        let mut chunk = chunk(body, false);
        chunk.functions[0].instructions.insert(0, ad(LOP_LOADN, 2, 1));
        assert!(!may_print_shared_fresh_closures(&chunk, false));
    }

    #[test]
    fn an_upvalue_the_code_never_touches_is_folded() {
        let body = makes_closure(vec![ad(LOP_LOADK, 2, 0)], bc(LOP_CAPTURE, 0, 2));
        let mut chunk = chunk(body, false);
        assert_eq!(folded_capture_slots(&chunk).into_iter().collect::<Vec<_>>(), vec![(2, vec![0])]);
        chunk.functions[2].instructions.insert(0, bc(LOP_GETUPVAL, 0, 0));
        assert!(folded_capture_slots(&chunk).is_empty());
    }

    #[test]
    fn a_parameter_a_computed_value_or_a_reference_never_prints_shared() {
        let parameter = makes_closure(Vec::new(), bc(LOP_CAPTURE, 0, 0));
        assert!(!may_print_shared_fresh_closures(&chunk(parameter, true), false));
        let computed = makes_closure(vec![ad(LOP_LOADK, 2, 0), bc(LOP_CALL, 2, 1)], bc(LOP_CAPTURE, 0, 2));
        assert!(!may_print_shared_fresh_closures(&chunk(computed, true), false));
        let reference = makes_closure(vec![ad(LOP_LOADK, 2, 0)], bc(LOP_CAPTURE, 1, 2));
        assert!(!may_print_shared_fresh_closures(&chunk(reference, true), false));
    }
}

#[cfg(test)]
mod shared_loop_header_tests {
    use super::*;
    use cfg::block::{BlockEdge, BranchType};

    #[test]
    fn multi_continue_dispatch_loop_does_not_split_shared_header() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        let header = function.new_block();
        let arm_left = function.new_block();
        let arm_right = function.new_block();
        let latch_a = function.new_block();
        let latch_b = function.new_block();
        let latch_c = function.new_block();
        let exit = function.new_block();
        function.set_entry(entry);
        function.set_edges(entry, vec![(header, BlockEdge::new(BranchType::Unconditional))]);
        function.set_edges(header, vec![
            (arm_left, BlockEdge::new(BranchType::Then)),
            (arm_right, BlockEdge::new(BranchType::Else)),
        ]);
        function.set_edges(arm_left, vec![
            (latch_a, BlockEdge::new(BranchType::Then)),
            (exit, BlockEdge::new(BranchType::Else)),
        ]);
        function.set_edges(arm_right, vec![
            (latch_b, BlockEdge::new(BranchType::Then)),
            (latch_c, BlockEdge::new(BranchType::Else)),
        ]);
        function.set_edges(latch_a, vec![(header, BlockEdge::new(BranchType::Unconditional))]);
        function.set_edges(latch_b, vec![(header, BlockEdge::new(BranchType::Unconditional))]);
        function.set_edges(latch_c, vec![(header, BlockEdge::new(BranchType::Unconditional))]);

        let before = function.graph().node_count();
        split_shared_loop_headers(&mut function);
        assert_eq!(function.graph().node_count(), before);
    }

    #[test]
    fn nested_repeat_while_shared_header_still_splits() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        let header = function.new_block();
        let inner_body = function.new_block();
        let outer_until = function.new_block();
        let exit = function.new_block();
        function.set_entry(entry);
        function.set_edges(entry, vec![(header, BlockEdge::new(BranchType::Unconditional))]);
        function.set_edges(header, vec![
            (inner_body, BlockEdge::new(BranchType::Then)),
            (outer_until, BlockEdge::new(BranchType::Else)),
        ]);
        function.set_edges(inner_body, vec![
            (header, BlockEdge::new(BranchType::Then)),
            (outer_until, BlockEdge::new(BranchType::Else)),
        ]);
        function.set_edges(outer_until, vec![
            (exit, BlockEdge::new(BranchType::Then)),
            (header, BlockEdge::new(BranchType::Else)),
        ]);

        let before = function.graph().node_count();
        split_shared_loop_headers(&mut function);
        assert_eq!(function.graph().node_count(), before + 1);
    }

    #[test]
    fn nested_repeat_while_with_empty_break_trampoline_splits() {
        let mut function = Function::new(0);
        let entry = function.new_block();
        let header = function.new_block();
        let inner_body = function.new_block();
        let break_trampoline = function.new_block();
        let outer_until = function.new_block();
        let exit = function.new_block();
        function.set_entry(entry);
        function.set_edges(entry, vec![(header, BlockEdge::new(BranchType::Unconditional))]);
        function.set_edges(header, vec![
            (inner_body, BlockEdge::new(BranchType::Then)),
            (outer_until, BlockEdge::new(BranchType::Else)),
        ]);
        function.set_edges(inner_body, vec![
            (header, BlockEdge::new(BranchType::Then)),
            (break_trampoline, BlockEdge::new(BranchType::Else)),
        ]);
        function.set_edges(break_trampoline, vec![(outer_until, BlockEdge::new(BranchType::Unconditional))]);
        function.set_edges(outer_until, vec![
            (exit, BlockEdge::new(BranchType::Then)),
            (header, BlockEdge::new(BranchType::Else)),
        ]);

        let before = function.graph().node_count();
        split_shared_loop_headers(&mut function);
        assert_eq!(function.graph().node_count(), before + 1);
    }
}
