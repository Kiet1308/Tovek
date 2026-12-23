mod builtins;
mod bytecode_validate;
mod capture_effects;
mod deserializer;
mod instruction;
mod op_code;
pub mod stats;
pub mod upvalue_analysis;

use rustc_hash::FxHashMap;
use std::sync::Once;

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

pub mod engine;
pub use engine::{EngineOptions, Libraries, PRESERVE_BUILTIN_ARITY, Request};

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
fn track_generators(generators: &mut [Generator], instruction: &instruction::Instruction) {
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
        let trace = std::env::var_os("MEDAL_TRACE_PANIC").is_some();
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

/// Decompile on the calling thread alone from now on, without a pool.
pub fn stay_on_one_thread() {
    engine::schedule::alone();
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
            if let Ok(expansion) = engine::validate_graph(&chunk.functions, chunk.main, &[]) {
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
/// another program: a NAMECALL method no identifier names, a NaN
/// constant with a payload neither `0 / 0` nor `-(0 / 0)` makes, a FASTCALL
/// whose fallback call names another function than its builtin, a loop
/// prepared for `next` or `ipairs` over another generator. All of them come
/// from patched bytecode.
/// `seen`: what [`bytecode_validate::validate`] saw.
fn validate_source_spellings(chunk: &deserializer::chunk::Chunk, seen: &[bytecode_validate::Seen]) -> Result<(), String> {
    use crate::{instruction::Instruction, op_code::OpCode};
    use deserializer::constant::Constant;
    const PREPARES: u128 = bytecode_validate::set(&[OpCode::LOP_FORGPREP_NEXT, OpCode::LOP_FORGPREP_INEXT]);
    const CHECKED: u128 = bytecode_validate::set(&[
        OpCode::LOP_FASTCALL, OpCode::LOP_FASTCALL1, OpCode::LOP_FASTCALL2, OpCode::LOP_FASTCALL2K, OpCode::LOP_FASTCALL3,
        OpCode::LOP_FASTPCALL,
    ]);
    let spelled_nan = |value: f64| !value.is_nan() || value.to_bits() << 1 == 0x7ff8_0000_0000_0000 << 1;
    let spelled_component = |value: f32| !value.is_nan() || value.to_bits() << 1 == 0x7fc0_0000 << 1;
    for (prototype, (function, seen)) in chunk.functions.iter().zip(seen).enumerate() {
        let string = |constant: u32| match function.constants.get(constant as usize) {
            Some(Constant::String(index)) => index.checked_sub(1).and_then(|index| chunk.string_table.get(index)).copied(),
            _ => None,
        };
        // The function each register was last loaded with in straight-line
        // code: the generator a generic loop is prepared over.
        let prepares = seen.any(PREPARES);
        let mut generators = vec![Generator::Unknown; if prepares { 256 } else { 0 }];
        let targets = if prepares { jump_targets(&function.instructions) } else { Vec::new() };
        let some = prepares || seen.odd_method || seen.any(CHECKED);
        let code = if some { &function.instructions[..] } else { &[] };
        for pc in bytecode_validate::starts(code) {
            let instruction = &code[pc];
            if prepares && targets[pc] {
                generators.fill(Generator::Unknown);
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
                // `object:name(...)` is the only syntax for NAMECALL; no other
                // call keeps its dispatch (a userdata's `__namecall`), its one
                // read of the object, or its frame. NAMECALLUDATA keeps a
                // userdata atom in the high half of its key.
                Instruction::BC { op_code: op_code @ (OpCode::LOP_NAMECALL | OpCode::LOP_NAMECALLUDATA), aux, .. } => {
                    let key = if op_code == OpCode::LOP_NAMECALLUDATA { aux & 0xFFFF } else { aux };
                    if !string(key).is_some_and(|name| engine::is_name(name)) {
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
                            || names.iter().all(|name| engine::is_name(name)),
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
    engine::validate_graph(functions, main, &[]).map(|_| ())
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
            name.starts_with("MEDAL_") || name == "DEINLINE_ANCHOR_TRACE"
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
            item.script_name.and_then(engine::script_module_hint));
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





#[cfg(test)]
mod option_tests {
    use super::{
        ASSUME_NO_NAN, ControlFlowOutputPolicy, DONT_REUSE_VAR, DecompileOptions, NO_SYNTH_HELPERS,
        STRICT_NO_SYNTHETIC_CONTROL,
    };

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
        assert_eq!(output, "local v, v2 = ...\nreturn v, v2, select(3, ...)");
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

    /// Nothing a source compiles to. Each took minutes, or all of the stack.
    #[test]
    fn code_that_nests_or_crosses_without_end_is_refused_at_once() {
        use crate::op_code::OpCode;
        let refused = |words: Vec<u32>| {
            let proto = Proto { max_stack: 3, num_params: 1, words, ..Default::default() };
            decompile(&build_chunk(6, 1, &[], &[proto], 0), 1, None).unwrap_err()
        };
        let not = || abc(OpCode::LOP_NOT as u8, 0, 0, 0);
        // `while` in `while`, each with an end of its own.
        let loops = |count: i32| {
            let mut words = vec![not(); count as usize];
            for at in 0..count {
                let head = count - 1 - at;
                words.push(ad(OpCode::LOP_JUMPIF as u8, 0, 1));
                words.push(ad(OpCode::LOP_JUMPBACK as u8, 0, (head - words.len() as i32 - 1) as i16));
            }
            words.push(abc(RETURN, 0, 1, 0));
            words
        };
        let error = refused(loops(1100));
        assert!(error.contains("nested deeper than Luau reads"), "{error}");
        // Each jump ends behind the next one.
        let count = 1500;
        let mut words = Vec::new();
        for at in 0..count {
            words.extend([ad(OpCode::LOP_JUMPIFNOT as u8, 0, (2 * (count - at) - 1 + 3 * at) as i16), not()]);
        }
        words.extend(vec![not(); 3 * count as usize + 3]);
        words.push(abc(RETURN, 0, 1, 0));
        let error = refused(words);
        assert!(error.contains("more jumps past code"), "{error}");
    }

    #[test]
    fn late_global_callee_without_fastpcall_stays_ordered() {
        // What is read for an argument may put another function in its place,
        // where the host lets it.
        let strings = ["g", "h", "k", "pcall"];
        let blob = build_chunk(14, 3, &strings, &[fastpcall_proto(false)], 0);
        assert_eq!(decompile(&blob, 1, None).unwrap(), "return pcall(g, h.k)");
        let settings = crate::EngineOptions::default().with_libraries(crate::Libraries::Replaceable);
        let out = crate::try_decompile_bytecode_with_settings(&blob, 1, None, settings).unwrap();
        assert_eq!(out, "local g = g\nlocal k = h.k\nreturn pcall(g, k)");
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
        assert!(error.contains("pc 0: invalid closure prototype"), "{error}");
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
    fn v11_newclassmember_is_refused() {
        // A member of a class is no field, and nothing else in Luau's grammar yet.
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
        assert_eq!(decompile(&blob, 1, None).unwrap_err(), "prototype 0, pc 3: an operation that is no statement");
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
        // Refused for the class, not for bytes read as something else.
        assert_eq!(decompile(&blob, 1, None).unwrap_err(), "prototype 0, pc 3: an operation that is no statement");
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


