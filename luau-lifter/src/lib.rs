//! Tovek: Luau bytecode back to Luau source.
//!
//! [`Request`] is the whole interface; the functions here are short ways to
//! it, for one script and for many. A script is decompiled or refused with a
//! reason: no part of a source is ever returned as if it were all of it.
//!
//! The allocator is the choice of each program, not of this library: the wasm
//! builds cannot compile the one that the others use.

mod builtins;
mod classes;
mod deserializer;
pub mod engine;
mod instruction;
mod op_code;
mod options;
pub mod stats;
#[cfg(test)]
mod tests;
pub mod upvalue_analysis;

pub use engine::Request;
pub use options::{
    ASSUME_NO_NAN, ASSUME_STANDARD_LIBRARIES, COMPACT_ANNOTATIONS, COMPACT_STYLE, ControlFlowOutputPolicy,
    DONT_REUSE_VAR, DecompileOptions, EMIT_BINDING_PROVENANCE, EngineOptions, Libraries, NO_DEINLINE, NO_LIBRARY_NAMES,
    NO_SYNTH_HELPERS, PRESERVE_BUILTIN_ARITY, STRICT_NO_SYNTHETIC_CONTROL, SYNTHESIZE_ARITHMETIC_LOOPS,
};

pub use deserializer::key_of;

use deserializer::bytecode::Bytecode;
use rustc_hash::FxHashMap;
use std::sync::Once;

/// What a request gives.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DecompileArtifact {
    pub source: String,
    /// If it was asked for.
    pub upvalue_analysis: Option<upvalue_analysis::ScriptUpvalueAnalysis>,
    /// Behind the script stands another one, which is not in the source.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub second_script: bool,
    /// Another script of the game told what an object is called.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub helped: bool,
}

/// Why a script was refused, for a program to read.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DecompileDiagnostic {
    pub stage: String,
    pub code: String,
    pub function: String,
    pub message: String,
}

/// Why a script was refused. As text it is the message, and behind it the
/// diagnostics as JSON.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DecompileFailure {
    pub message: String,
    pub diagnostics: Vec<DecompileDiagnostic>,
}

impl DecompileFailure {
    fn message(message: impl Into<String>) -> Self {
        Self { message: message.into(), diagnostics: Vec::new() }
    }
}

impl std::fmt::Display for DecompileFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)?;
        if !self.diagnostics.is_empty() {
            // The manifest of a folder takes it apart again.
            let json = serde_json::to_string(&self.diagnostics).map_err(|_| std::fmt::Error)?;
            write!(f, " | diagnostics={json}")?;
        }
        Ok(())
    }
}

impl std::error::Error for DecompileFailure {}

/// Install a panic hook that says nothing, once per process.
///
/// A panic costs its script and is told in the result of that script. One hook
/// up front, before any thread starts, keeps stderr clean without a race
/// between threads that change it. `MEDAL_TRACE_PANIC=1` prints where each
/// panic happened.
pub fn install_quiet_panic_hook() {
    static QUIET_HOOK: Once = Once::new();
    QUIET_HOOK.call_once(|| {
        let trace = std::env::var_os("MEDAL_TRACE_PANIC").is_some();
        std::panic::set_hook(Box::new(move |info| if trace { eprintln!("PANIC {info}") }))
    });
}

/// The stack of every thread that decompiles. Blocks are named and printed by
/// recursion, as deep as Luau reads them, and a stack that overflows ends the
/// process past any `catch_unwind`: a whole folder, or a server. Only the
/// address space is taken; a page counts when it is used.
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

/// Give back what this thread keeps for its next script, for a program that
/// waits for one.
pub fn forget_storage() {
    engine::forget_storage();
}

/// Schedule by input bytes, returning results in the original input order.
#[doc(hidden)]
pub fn par_by_size<R: Send>(sizes: &[usize], work: impl Fn(usize) -> R + Sync) -> Vec<R> {
    engine::schedule::files(sizes, engine::BatchLimits::default().parallel_input_bytes, work)
}

/// The source of a script. Panics if it is refused.
pub fn decompile_bytecode(bytecode: &[u8], encode_key: u8) -> String {
    decompile_bytecode_with_script_name(bytecode, encode_key, None)
}

/// The source of a script. Panics if it is refused.
pub fn decompile_bytecode_with_script_name(bytecode: &[u8], encode_key: u8, script_name: Option<&str>) -> String {
    decompile_bytecode_with_options(bytecode, encode_key, script_name, DecompileOptions::default())
}

/// The source of a script. Panics if it is refused.
pub fn decompile_bytecode_with_options(
    bytecode: &[u8],
    encode_key: u8,
    script_name: Option<&str>,
    options: DecompileOptions,
) -> String {
    try_decompile_bytecode_with_options(bytecode, encode_key, script_name, options).unwrap()
}

/// The source of a script, or why it is refused.
pub fn try_decompile_bytecode_with_script_name(
    bytecode: &[u8],
    encode_key: u8,
    script_name: Option<&str>,
) -> Result<String, String> {
    try_decompile_bytecode_with_options(bytecode, encode_key, script_name, DecompileOptions::default())
}

/// The source of a script, or why it is refused.
pub fn try_decompile_bytecode_with_options(
    bytecode: &[u8],
    encode_key: u8,
    script_name: Option<&str>,
    options: DecompileOptions,
) -> Result<String, String> {
    try_decompile_bytecode_with_settings(bytecode, encode_key, script_name, options.into())
}

/// The source of a script, or why it is refused.
pub fn try_decompile_bytecode_with_settings(
    bytecode: &[u8],
    encode_key: u8,
    script_name: Option<&str>,
    settings: EngineOptions,
) -> Result<String, String> {
    let request = Request { bytecode, encode_key, script_name, settings, analysis: false, game: None };
    request.source().map_err(|error| error.message)
}

/// The source of a script and the analysis of its upvalues.
pub fn try_decompile_bytecode_artifact(
    bytecode: &[u8],
    encode_key: u8,
    script_name: Option<&str>,
) -> Result<DecompileArtifact, String> {
    try_decompile_bytecode_artifact_with_options(bytecode, encode_key, script_name, DecompileOptions::default())
}

/// The source of a script and the analysis of its upvalues.
pub fn try_decompile_bytecode_artifact_with_options(
    bytecode: &[u8],
    encode_key: u8,
    script_name: Option<&str>,
    options: DecompileOptions,
) -> Result<DecompileArtifact, String> {
    try_decompile_bytecode_artifact_with_diagnostics(bytecode, encode_key, script_name, options)
        .map_err(|error| error.message)
}

/// The same, with all that is known of a refusal.
pub fn try_decompile_bytecode_artifact_with_diagnostics(
    bytecode: &[u8],
    encode_key: u8,
    script_name: Option<&str>,
    options: DecompileOptions,
) -> Result<DecompileArtifact, DecompileFailure> {
    Request { bytecode, encode_key, script_name, settings: options.into(), analysis: true, game: None }.execute()
}

/// The upvalues of all functions as the bytecode has them, without any source.
pub fn analyze_upvalues_raw(bytecode: &[u8], encode_key: u8) -> Result<upvalue_analysis::RawUpvalueAnalysis, String> {
    match deserializer::deserialize(bytecode, encode_key).map_err(|error| format!("deserialize: {error}"))? {
        Bytecode::Error(message) => Err(message),
        Bytecode::Chunk(chunk) => {
            // It can say of a malformed graph what is wrong with it. One that
            // is right has a size, and too large a one is refused as elsewhere.
            if let Ok(expansion) = engine::validate_graph(&chunk.functions, chunk.main) {
                expansion.admit(Default::default()).map_err(|err| err.message)?;
            }
            Ok(upvalue_analysis::RawUpvalueAnalysis::build(&chunk))
        }
    }
}

/// One script of a [`decompile_batch`] call.
pub struct BatchInput<'a> {
    /// The bytecode itself, no longer in base64.
    pub bytecode: &'a [u8],
    /// Each opcode was multiplied by it: 203 for bytecode of a Roblox client,
    /// 1 for bytecode as Luau makes it.
    pub encode_key: u8,
    /// The path or name of the script, which names its module table.
    pub script_name: Option<&'a str>,
}

/// Decompile many scripts side by side.
///
/// The results stand in the order of the inputs, and each is byte for byte
/// what the script gives on its own, on however many threads. A script that is
/// refused, or that makes the decompiler panic, only costs its own result.
/// Call [`install_quiet_panic_hook`] once before.
pub fn decompile_batch(items: &[BatchInput<'_>]) -> Vec<Result<String, String>> {
    decompile_batch_with_options(items, DecompileOptions::default())
}

/// [`decompile_batch`] with options.
pub fn decompile_batch_with_options(items: &[BatchInput<'_>], options: DecompileOptions) -> Vec<Result<String, String>> {
    decompile_batch_with_settings(items, options.into())
}

/// [`decompile_batch`] with all options.
pub fn decompile_batch_with_settings(items: &[BatchInput<'_>], settings: EngineOptions) -> Vec<Result<String, String>> {
    decompile_batch_with_limits(items, settings, engine::BatchLimits::default())
}

/// [`decompile_batch`] with limits, which are the same for every script.
pub fn decompile_batch_with_limits(
    items: &[BatchInput<'_>],
    settings: EngineOptions,
    limits: engine::BatchLimits,
) -> Vec<Result<String, String>> {
    batch(items, settings, limits, None)
}

/// Decompile the scripts of one game side by side.
///
/// Unlike in [`decompile_batch`], a script may come out other than on its own:
/// an object that only one other script has the methods of is called after that
/// script. Nothing but names depends on it, and they are the same in whatever
/// order the scripts come and on however many threads.
pub fn decompile_game(items: &[BatchInput<'_>], settings: EngineOptions) -> Vec<Result<String, String>> {
    let sizes: Vec<usize> = items.iter().map(|item| item.bytecode.len()).collect();
    let told = par_by_size(&sizes, |index| {
        let BatchInput { bytecode, encode_key, script_name } = items[index];
        engine::Told::read(bytecode, encode_key, script_name.unwrap_or_default()).ok()
    });
    let game = engine::Game::new(told.into_iter().flatten());
    batch(items, settings, engine::BatchLimits::default(), Some(&game))
}

fn batch(
    items: &[BatchInput<'_>],
    settings: EngineOptions,
    limits: engine::BatchLimits,
    game: Option<&engine::Game>,
) -> Vec<Result<String, String>> {
    let request = |index: usize| {
        let BatchInput { bytecode, encode_key, script_name } = items[index];
        Request { bytecode, encode_key, script_name, settings, analysis: false, game }
    };
    if items.len() < 2 || requires_fresh_decompilation() {
        return engine::schedule::requests(items.len(), limits, request);
    }
    // Scripts that are the same are decompiled once.
    let (representatives, slots, mut remaining) = batch_layout(items);
    let results = engine::schedule::requests(representatives.len(), limits, |at| request(representatives[at]));
    let mut results: Vec<_> = results.into_iter().map(Some).collect();
    let copies = slots.into_iter().map(|slot| {
        remaining[slot] -= 1;
        if remaining[slot] == 0 { results[slot].take() } else { results[slot].clone() }
    });
    copies.map(|result| result.expect("the last one takes it")).collect()
}

/// The first of each kind among the scripts, the kind of every script, and how
/// many there are of each.
fn batch_layout(items: &[BatchInput<'_>]) -> (Vec<usize>, Vec<usize>, Vec<usize>) {
    let mut kinds = FxHashMap::default();
    let (mut representatives, mut slots, mut remaining) = (Vec::new(), Vec::with_capacity(items.len()), Vec::new());
    for (index, item) in items.iter().enumerate() {
        // All that the source depends on, but for the options they share.
        let kind = (item.bytecode, item.encode_key, item.script_name.and_then(engine::script_module_hint));
        let slot = *kinds.entry(kind).or_insert_with(|| {
            representatives.push(index);
            remaining.push(0);
            remaining.len() - 1
        });
        remaining[slot] += 1;
        slots.push(slot);
    }
    (representatives, slots, remaining)
}

/// Whether every script has to be decompiled for its own sake, not taken from
/// a cache or from another one like it: a variable `MEDAL_*` asks for something
/// to be told on the way.
#[doc(hidden)]
pub fn requires_fresh_decompilation() -> bool {
    // Bare wasm has no environment, and asking for it panics.
    if cfg!(all(target_arch = "wasm32", target_os = "unknown")) {
        return false;
    }
    std::env::vars_os().any(|(name, _)| name.to_string_lossy().to_ascii_uppercase().starts_with("MEDAL_"))
}
