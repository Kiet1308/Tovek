mod batch;
mod decompile_core;
mod decompile_cache;
mod validate;

use clap::{Parser, Subcommand};
use std::path::PathBuf;

// Global allocator for the `luau-lifter` binary. It lives here (the binary
// crate), not in the library, so it is NOT inherited by library consumers
// (`web-server`, the `luau-worker` wasm cdylib). The decompiler is
// allocator-bound — 2–4M allocations against a 6–9 MB live heap — so mimalloc's
// per-thread free-lists replace the slow Windows `HeapAlloc` and cut single-file
// wall time ~1.5–1.7× (measured), byte-identical output. The mimalloc dependency
// is target-gated off wasm32 (its C source has no wasm build); this binary is
// never built for wasm, so the static is unconditional there.
#[cfg(feature = "dhat-heap")]
#[global_allocator]
static ALLOC: dhat::Alloc = dhat::Alloc;

#[cfg(not(feature = "dhat-heap"))]
#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Parser, Debug)]
#[command(about, version = "V2.7", author)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Decompile every saved-bytecode `.lua` file in a folder, in parallel.
    ///
    /// Each input is a UniversalSynSaveInstance text file (`--` comment header
    /// then a base64 bytecode blob). The output tree mirrors SRC under OUT with
    /// every `.lua` renamed to `.luau`.
    DecompileFolder(FolderArgs),
    /// Decompile a folder, then validate every output with Luau's own parser
    /// (`luau-analyze`): parse gate + local-scope check + the backgroundMusic
    /// regression. The native, parallel replacement for `validate_all.sh`.
    ValidateFolder(ValidateArgs),
}

/// The same source contract for folder generation and validation.
#[derive(clap::Args, Debug)]
struct FolderSettings {
    /// Do not reuse generated regular local names across functions in one file.
    ///
    /// Loop header names such as `i`, `k`, and `v` remain reusable between loops.
    #[arg(long)]
    dont_reuse_var: bool,
    /// Disable P1 terminal-helper synthesis (diagnostic/ablation switch).
    #[arg(long)]
    no_synth_helpers: bool,
    /// Permit relational negation flips without proving operands non-NaN.
    /// Faster/cleaner output, but changes behavior when either operand is NaN.
    #[arg(long)]
    assume_no_nan: bool,
    /// Synthesize equivalent fixed-count arithmetic loops (experimental; source loop unknown).
    #[arg(long)]
    synthesize_arithmetic_loops: bool,
    /// Fail closed when source-like structuring cannot avoid synthetic control
    /// (the folder driver is already strict by default).
    #[arg(long)]
    strict_no_synthetic_control: bool,
    /// Permit the certified synthetic dispatcher (diagnostic opt-in).
    ///
    /// Ordinary folder runs are strict by default; this switch is an explicit
    /// compatibility escape hatch for callers that need a semantics-preserving
    /// dispatcher while investigating an otherwise unstructured function.
    #[arg(long, conflicts_with = "strict_no_synthetic_control")]
    allow_certified_dispatcher: bool,
    /// Output style: `default` writes branch statements; `compact` writes a
    /// scalar select as `if c then a else b`.
    #[arg(long, default_value = "default", value_parser = ["default", "compact"])]
    style: String,
    /// Write folded constants as `math.pi`, `math.huge` and `Vector3.new(...)`
    /// when the script never writes those globals or uses getfenv/setfenv.
    /// Assumes no other script replaces the libraries in its environment.
    #[arg(long)]
    assume_standard_libraries: bool,
    /// Preserve builtin result adjustments when the environment can replace libraries.
    #[arg(long, conflicts_with = "assume_standard_libraries")]
    preserve_builtin_arity: bool,
    /// Skip helper reconstruction, for diagnosing its effect on output.
    #[arg(long)]
    no_deinline: bool,
    /// Select the checked region planner or force the general structurer.
    #[arg(long, value_parser = ["general", "adaptive"])]
    engine: Option<String>,

    /// Preserve disables helper inferences. Relaxed allows indirect debug
    /// observers outside a guarded helper to see an additional call frame.
    #[arg(long, default_value = "conservative", value_parser = ["conservative", "preserve", "relaxed"])]
    call_frames: String,
    /// Recover `receiver:method(...)` syntax from `receiver.method(receiver, ...)`
    /// when receiver and argument evaluation order is provably preserved.
    #[arg(long)]
    recover_method_calls: bool,
    /// Omit `(builtin)(...)` call-grouping parens, fold single-use constant import
    /// aliases, and apply safe readability simplifications.
    #[arg(long)]
    no_group_builtins: bool,
    /// Omit `({})` parens around empty table initializers.
    #[arg(long)]
    no_table_hint_parens: bool,
}

impl FolderSettings {
    fn build(&self, emit_binding_provenance: bool, compact_annotations: bool) -> luau_lifter::EngineOptions {
        let mut settings = luau_lifter::EngineOptions::from(luau_lifter::DecompileOptions {
            dont_reuse_var: self.dont_reuse_var,
            no_synth_helpers: self.no_synth_helpers,
            assume_no_nan: self.assume_no_nan,
            synthesize_arithmetic_loops: self.synthesize_arithmetic_loops,
            emit_binding_provenance,
            compact_annotations,
            compact_style: self.style == "compact",
            assume_standard_libraries: self.assume_standard_libraries,
            no_deinline: self.no_deinline,
            control_flow_policy: folder_control_flow_policy(
                self.strict_no_synthetic_control,
                self.allow_certified_dispatcher,
            ),
        });
        settings.frames = parse_call_frames(&self.call_frames);
        settings.recover_method_calls = self.recover_method_calls;
        settings.no_group_builtins = self.no_group_builtins;
        settings.no_table_hint_parens = self.no_table_hint_parens;
        if self.preserve_builtin_arity {
            settings = settings.with_libraries(luau_lifter::Libraries::Replaceable);
        }
        if let Some(engine) = self.engine.as_deref() {
            settings.engine = parse_engine(engine);
        }
        settings
    }
}

#[derive(clap::Args, Debug)]
struct FolderArgs {
    /// Source directory containing saved-bytecode `.lua` files.
    src: PathBuf,
    /// Output directory (mirrors SRC; `.lua` -> `.luau`).
    out: PathBuf,
    /// Force the Roblox client key (203). Redundant with the default; kept for
    /// parity with the single-file `-e` flag.
    #[arg(short = 'e', long)]
    encoded: bool,
    /// Decode key: op = op * key % 256. Defaults to 203 (Roblox client
    /// bytecode), since that is the only thing this pipeline decodes. Pass
    /// `--key 1` for unencoded Luau bytecode.
    #[arg(short, long, default_value_t = 203)]
    key: u8,
    /// Worker threads (0 = all logical CPUs).
    #[arg(short, long, default_value_t = 0)]
    threads: usize,
    /// Print one line per decompiled file.
    #[arg(short, long)]
    verbose: bool,
    #[command(flatten)]
    settings: FolderSettings,
    /// Emit immutable static upvalue metadata under OUT/.tovek-analysis.
    #[arg(long)]
    emit_upvalue_analysis: bool,
    /// Include detailed SSA/storage lineage in analysis (can produce large files).
    /// Implies --emit-upvalue-analysis.
    #[arg(long)]
    emit_binding_provenance: bool,
    /// Short source labels while retaining full annotation text in metadata.
    #[arg(long, requires = "emit_binding_provenance")]
    compact_annotations: bool,
    /// Source extension written by the folder decompiler.
    #[arg(long, default_value = "luau", value_parser = ["lua", "luau"])]
    output_extension: String,
    /// Volt exporter manifest used to exclude source fallbacks from bytecode analysis.
    #[arg(long)]
    export_manifest: Option<PathBuf>,
    /// Reuse verified artifacts from an executable/options/context keyed cache.
    #[arg(long)]
    cache_dir: Option<PathBuf>,
    /// Maximum cache contents in MiB; least recently used entries are evicted.
    #[arg(long, default_value_t = 512, requires = "cache_dir")]
    cache_max_mib: u64,
    /// Write per-script reconstruction stats (rebuilt calls by kind, helpers,
    /// de-inline refusals) to this JSON file. Every input is decompiled, so
    /// no cache may stand in for one.
    #[arg(long, conflicts_with = "cache_dir")]
    stats_json: Option<PathBuf>,
}

#[derive(clap::Args, Debug)]
struct ValidateArgs {
    /// Source directory containing saved-bytecode `.lua` files.
    src: PathBuf,
    /// Output directory (mirrors SRC; `.lua` -> `.luau`).
    out: PathBuf,
    /// Force the Roblox client key (203).
    #[arg(short = 'e', long)]
    encoded: bool,
    /// Decode key: op = op * key % 256. Defaults to 203 (Roblox client).
    #[arg(short, long, default_value_t = 203)]
    key: u8,
    /// Worker threads (0 = all logical CPUs).
    #[arg(short, long, default_value_t = 0)]
    threads: usize,
    /// Print a timing line to stderr.
    #[arg(short, long)]
    verbose: bool,
    #[command(flatten)]
    settings: FolderSettings,
    /// Path to `luau-analyze.exe` (overrides LUAU_ANALYZE / --tool-dir / ROOT).
    #[arg(long)]
    analyze: Option<PathBuf>,
    /// Directory holding `luau-analyze.exe` (used if --analyze is unset).
    #[arg(long)]
    tool_dir: Option<PathBuf>,
    /// luau-analyze typechecker: `new` (default, the validate_all.sh parity
    /// baseline) or `old` (~8x faster, opt-in fast path; diagnostics may differ
    /// on dirty corpora, so not for CI gating).
    #[arg(long, default_value = "new")]
    solver: String,
}

fn main() {
    // One global quiet panic hook for the whole process (see lib.rs). Caught
    // per-function panics stay silent and the parallel driver stays race-free.
    luau_lifter::install_quiet_panic_hook();

    // Manual pre-dispatch on argv[1] so the legacy single-file invocation
    // (`luau-lifter <file> [-e] [--script-name X]`) is untouched by clap.
    match std::env::args().nth(1).as_deref() {
        Some("decompile-folder") => match Cli::parse().command {
            Command::DecompileFolder(a) => {
                let key = if a.encoded { 203 } else { a.key };
                if let Some(path) = a.stats_json.clone() {
                    luau_lifter::stats::enable(path, String::new());
                }
                let options = a.settings.build(a.emit_binding_provenance, a.compact_annotations);
                let code = batch::run_with_cache(
                    &a.src,
                    &a.out,
                    key,
                    a.threads,
                    a.verbose,
                    options,
                    a.emit_upvalue_analysis || a.emit_binding_provenance,
                    &a.output_extension,
                    a.export_manifest.as_deref(),
                    a.cache_dir.as_deref(),
                    a.cache_max_mib,
                );
                finish(code);
            }
            _ => unreachable!("argv[1] dispatch guarantees the DecompileFolder variant"),
        },
        Some("validate-folder") => match Cli::parse().command {
            Command::ValidateFolder(a) => {
                let key = if a.encoded { 203 } else { a.key };
                let old_solver = match a.solver.as_str() {
                    "old" => true,
                    "new" => false,
                    other => {
                        eprintln!("error: --solver must be 'new' or 'old', got '{other}'");
                        finish(2);
                    }
                };
                let code = validate::run(
                    &a.src,
                    &a.out,
                    key,
                    a.threads,
                    a.verbose,
                    a.settings.build(false, false),
                    a.analyze.as_deref(),
                    a.tool_dir.as_deref(),
                    old_solver,
                );
                finish(code);
            }
            _ => unreachable!("argv[1] dispatch guarantees the ValidateFolder variant"),
        },
        // Route help/version through clap (prints and exits).
        Some("--help") | Some("-h") | Some("--version") | Some("-V") => {
            Cli::parse();
        }
        _ => {
            // Configure the rayon pool inside `run_single_file` once `--threads`
            // has been parsed so an explicit thread count is never silently
            // overridden by an earlier default pool.
            luau_lifter::with_decompile_stack(run_single_file);
        }
    }
}

/// Select the folder driver's control-flow policy.  A normal folder run is
/// fail-closed so an `ok` result can never contain the synthetic state-machine
/// dispatcher.  The explicit allow switch is retained as a diagnostic escape
/// hatch, while the existing strict flag remains accepted for CLI/API
/// compatibility.
fn folder_control_flow_policy(
    strict_requested: bool,
    allow_requested: bool,
) -> luau_lifter::ControlFlowOutputPolicy {
    if allow_requested && !strict_requested {
        luau_lifter::ControlFlowOutputPolicy::AllowCertifiedDispatcher
    } else {
        luau_lifter::ControlFlowOutputPolicy::StrictNoSyntheticControl
    }
}

#[cfg(test)]
mod policy_tests {
    use super::{Cli, Command, folder_control_flow_policy};
    use clap::Parser;
    use luau_lifter::ControlFlowOutputPolicy;

    #[test]
    fn both_folder_routes_use_identical_engine_settings() {
        for command in ["decompile-folder","validate-folder"] {
            let args = ["luau-lifter", command, "src", "out", "--preserve-builtin-arity",
                "--engine", "general", "--call-frames", "preserve", "--style", "compact", "--no-deinline",
                "--recover-method-calls"];
            let parsed = Cli::try_parse_from(args).unwrap();
            let settings = match parsed.command {
                Command::DecompileFolder(args) => args.settings,
                Command::ValidateFolder(args) => args.settings,
            };
            let flags = "FORCE_GENERAL_CFG|PRESERVE_BUILTIN_ARITY|PRESERVE_CALL_FRAMES|COMPACT_STYLE|NO_DEINLINE|STRICT_NO_SYNTHETIC_CONTROL|RECOVER_METHOD_CALLS";
            assert_eq!(settings.build(false, false), flags.parse().unwrap());
            assert!(Cli::try_parse_from(args.into_iter().chain(["--assume-standard-libraries"])).is_err());
        }
    }

    #[test]
    fn loop_synthesis_is_explicit_in_folder_and_validation_cli() {
        for command in ["decompile-folder", "validate-folder"] {
            for enabled in [false, true] {
                let mut argv = vec!["luau-lifter", command, "src", "out"];
                if enabled {
                    argv.push("--synthesize-arithmetic-loops");
                }
                let parsed = Cli::try_parse_from(argv).unwrap();
                let actual = match parsed.command {
                    Command::DecompileFolder(args) => args.settings.synthesize_arithmetic_loops,
                    Command::ValidateFolder(args) => args.settings.synthesize_arithmetic_loops,
                };
                assert_eq!(actual, enabled);
            }
        }
    }

    #[test]
    fn ordinary_folder_defaults_to_strict_no_synthetic_control() {
        assert_eq!(
            folder_control_flow_policy(false, false),
            ControlFlowOutputPolicy::StrictNoSyntheticControl
        );
        assert_eq!(
            folder_control_flow_policy(true, false),
            ControlFlowOutputPolicy::StrictNoSyntheticControl
        );
    }

    #[test]
    fn dispatcher_requires_explicit_diagnostic_opt_in() {
        assert_eq!(
            folder_control_flow_policy(false, true),
            ControlFlowOutputPolicy::AllowCertifiedDispatcher
        );
    }

    #[test]
    fn cli_preserves_strict_flag_and_rejects_conflicting_allow() {
        let parsed = Cli::try_parse_from([
            "luau-lifter",
            "decompile-folder",
            "src",
            "out",
            "--strict-no-synthetic-control",
        ])
        .expect("legacy strict flag remains accepted");
        let Command::DecompileFolder(args) = parsed.command else {
            panic!("expected folder command");
        };
        assert!(args.settings.strict_no_synthetic_control);
        assert!(!args.settings.allow_certified_dispatcher);

        assert!(
            Cli::try_parse_from([
                "luau-lifter",
                "decompile-folder",
                "src",
                "out",
                "--strict-no-synthetic-control",
                "--allow-certified-dispatcher",
            ])
            .is_err()
        );
    }
}

/// The single-file mode's usage line (`luau-lifter --help` lists the folder
/// subcommands).
const SINGLE_FILE_USAGE: &str = "usage: luau-lifter <bytecode file> [-e] [-o PATH] [--threads N] [--script-name NAME] \
[--stats-json PATH] [--style default|compact] [--strict-no-synthetic-control] \
[--allow-certified-dispatcher] [--dont-reuse-var] [--no-synth-helpers] [--no-deinline] [--assume-no-nan] \
[--assume-standard-libraries | --preserve-builtin-arity] [--engine general|adaptive] \
[--call-frames conservative|preserve|relaxed] [--synthesize-arithmetic-loops] [--recover-method-calls]\n       luau-lifter --help";

/// The script's name where the file is named as one (`PlayerData.luac`,
/// `Inventory/init.luac`), as executors dump scripts: the module then reads
/// `local PlayerData = {}`, as the folder mode prints it. A lower-case or
/// hash-like stem (`out.bin`, `a3f9c2.luac`) is only a file name.
fn script_name_of(file: &str) -> Option<String> {
    let named = |name: &str| {
        name.starts_with(|first: char| first.is_ascii_uppercase())
            && name.contains(|letter: char| letter.is_ascii_lowercase())
            && !name.chars().all(|digit| digit.is_ascii_hexdigit())
    };
    let path = std::path::Path::new(file);
    let stem = path.file_stem()?.to_str()?;
    if named(stem) {
        return Some(stem.to_string());
    }
    let folder = path.parent()?.file_name()?.to_str()?;
    (stem.split('.').next()?.eq_ignore_ascii_case("init") && named(folder)).then(|| format!("{folder}/{stem}"))
}

/// Report a bad invocation and exit 2. The process-wide quiet panic hook
/// swallows panic messages, so an `expect` here exited 101 with nothing said.
fn usage_error(message: &str) -> ! {
    eprintln!("error: {message}\n{SINGLE_FILE_USAGE}");
    std::process::exit(2);
}

/// Legacy single-file mode: `luau-lifter <file> [-e] [--script-name NAME]`.
fn run_single_file() {
    let mut args = std::env::args().skip(1);
    let Some(file_name) = args.next() else { usage_error("expected a bytecode file") };
    let mut key = 1;
    let mut encoded = false;
    let mut out_path: Option<PathBuf> = None;
    let mut threads: usize = 0;
    let mut script_name: Option<String> = None;
    let mut stats_json = None;
    let mut options = luau_lifter::DecompileOptions::default();
    let mut preserve_builtin_arity = false;
    let mut recover_method_calls = false;
    let mut engine = luau_lifter::engine::Engine::default();
    let mut frames = luau_lifter::engine::CallFrames::default();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-e" => {
                key = 203;
                encoded = true;
            }
            "-o" | "--output" => {
                out_path = Some(PathBuf::from(args.next().unwrap_or_else(|| usage_error("-o/--output requires a path"))));
            }
            "-t" | "--threads" => {
                let raw = args.next().unwrap_or_else(|| usage_error("--threads requires a number"));
                threads = raw.parse::<usize>().unwrap_or_else(|_| usage_error(&format!("invalid --threads value: {raw}")));
            }
            "--dont-reuse-var" => options.dont_reuse_var = true,
            "--no-synth-helpers" => options.no_synth_helpers = true,
            "--no-deinline" => options.no_deinline = true,
            "--assume-no-nan" => options.assume_no_nan = true,
            "--assume-standard-libraries" => options.assume_standard_libraries = true,
            "--preserve-builtin-arity" => preserve_builtin_arity = true,
            "--engine" => {
                engine = parse_engine(&args.next().unwrap_or_default());
            }
            "--call-frames" => frames = parse_call_frames(&args.next().unwrap_or_default()),
            "--synthesize-arithmetic-loops" => options.synthesize_arithmetic_loops = true,
            "--recover-method-calls" => recover_method_calls = true,
            "--allow-certified-dispatcher" => {
                options.control_flow_policy =
                    luau_lifter::ControlFlowOutputPolicy::AllowCertifiedDispatcher;
            }
            "--strict-no-synthetic-control" => {
                options.control_flow_policy =
                    luau_lifter::ControlFlowOutputPolicy::StrictNoSyntheticControl;
            }
            "--script-name" => {
                script_name = Some(args.next().unwrap_or_else(|| usage_error("--script-name requires a value")));
            }
            "--stats-json" => {
                stats_json = Some(PathBuf::from(args.next().unwrap_or_else(|| usage_error("--stats-json requires a path"))));
            }
            "--style" | "--style=default" | "--style=compact" => {
                let style = match arg.strip_prefix("--style=") {
                    Some(style) => style.to_owned(),
                    None => args.next().unwrap_or_else(|| usage_error("--style requires `default` or `compact`")),
                };
                options.compact_style = match style.as_str() {
                    "compact" => true,
                    "default" => false,
                    other => usage_error(&format!("--style must be `default` or `compact`, got `{other}`")),
                };
            }
            _ => usage_error(&format!("unexpected argument: {arg}")),
        }
    }

    let mut settings = luau_lifter::EngineOptions::from(options);
    settings.engine = engine;
    settings.frames = frames;
    settings.recover_method_calls = recover_method_calls;
    if preserve_builtin_arity {
        if options.assume_standard_libraries {
            usage_error("--preserve-builtin-arity conflicts with --assume-standard-libraries");
        }
        settings = settings.with_libraries(luau_lifter::Libraries::Replaceable);
    }
    let pool_threads = if threads > 0 {
        threads
    } else {
        let size = std::fs::metadata(&file_name).map_or(0, |file| file.len());
        if size < 16 << 10 {
            1
        } else {
            std::thread::available_parallelism().map_or(8, |n| n.get().min(16))
        }
    };
    let _ = luau_lifter::configure_thread_pool(pool_threads);
    if let Some(path) = stats_json {
        luau_lifter::stats::enable(path, file_name.clone());
    }
    let script_name = script_name.or_else(|| script_name_of(&file_name));
    let bytecode = std::fs::read(&file_name).unwrap_or_else(|error| {
        eprintln!("error: cannot read {file_name}: {error}");
        std::process::exit(2);
    });
    let decompile = |encode_key| luau_lifter::Request {
        bytecode: &bytecode,
        encode_key,
        script_name: script_name.as_deref(),
        settings,
        analysis: false,
    }.execute().map(|artifact| artifact.source).map_err(|error| error.message);
    let mut result = decompile(key);
    // Roblox client bytecode (from getscriptbytecode) encodes its opcodes;
    // without -e, a file the plain key cannot read is read once more with
    // the Roblox key before giving up.
    if !encoded
        && let Err(error) = &result
        && error.starts_with("deserialize:")
    {
        match decompile(203) {
            Ok(source) => result = Ok(source),
            // Read with the Roblox key, the file failed later on: that is the
            // error to see, not the plain key's misreading of an opcode.
            Err(later) if !later.starts_with("deserialize:") => result = Err(later),
            Err(_) => {}
        }
    }
    match result {
        Ok(source) => {
            if let Some(path) = out_path {
                if let Err(error) = std::fs::write(&path, source.as_bytes()) {
                    eprintln!("error: cannot write {}: {error}", path.display());
                    finish(2);
                }
            } else {
                println!("{source}");
            }
        }
        Err(err) => {
            eprintln!("{err}");
            finish(1);
        }
    }
    finish(0);
}

fn parse_call_frames(value: &str) -> luau_lifter::engine::CallFrames {
    use luau_lifter::engine::CallFrames;
    match value {
        "conservative" => CallFrames::Conservative,
        "preserve" => CallFrames::Preserve,
        "relaxed" => CallFrames::Relaxed,
        _ => usage_error("--call-frames requires conservative, preserve or relaxed"),
    }
}

fn parse_engine(value: &str) -> luau_lifter::engine::Engine {
    match value {
        "general" => luau_lifter::engine::Engine::General,
        "adaptive" => luau_lifter::engine::Engine::Adaptive,
        _ => usage_error("--engine requires general or adaptive"),
    }
}

fn finish(code: i32) -> ! {
    if let Err(error) = luau_lifter::profile::write_json() {
        eprintln!("write pass profile: {error}");
        std::process::exit(if code == 0 { 2 } else { code });
    }
    if let Err(error) = luau_lifter::stats::write_json() {
        eprintln!("write stats: {error}");
        std::process::exit(if code == 0 { 2 } else { code });
    }
    std::process::exit(code);
}
