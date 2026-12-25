mod folder;
mod saved;

use clap::{Parser, Subcommand};
use std::ffi::{c_int, c_long};
use std::path::PathBuf;

// Most of the time goes into small allocations, which the system's allocator
// is slow at on Windows. Here and not in the library: each program chooses.
#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

unsafe extern "C" {
    /// Of mimalloc, from here to [`COMMIT_ON_DEMAND`]: the crate has no name for it.
    fn mi_option_set(option: c_int, value: c_long);
}

/// `mi_option_page_commit_on_demand`. Otherwise it commits up to 4 MB at once for
/// every size of block and every thread, most of which nobody ever touches: 1 of
/// the 2.1 GB that a folder run on 24 threads had. It costs no time.
const COMMIT_ON_DEMAND: c_int = 40;

#[derive(Parser, Debug)]
#[command(about = "Luau bytecode back to Luau source.", version = "V3", after_help = SINGLE_FILE_USAGE)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Decompile every saved script of a folder, in parallel.
    ///
    /// A script is a `.lua`, `.luac`, `.luauc` or `.bin` file with the bytecode as
    /// it is, or in base64 below comment lines that start with `--`, as
    /// UniversalSynSaveInstance writes it. The sources go to the same places under
    /// OUT, as `.luau`.
    DecompileFolder(FolderArgs),
    /// Decompile a folder, then have Luau's own `luau-analyze` read every
    /// output.
    ValidateFolder(ValidateArgs),
    /// Make the table of public libraries (see `scripts/library_table.py`).
    #[command(hide = true)]
    LibraryTable(LibraryArgs),
}

/// The same source contract for folder generation and validation.
#[derive(clap::Args, Debug)]
struct FolderSettings {
    /// Give no name to two variables of a file, but for those of loop headers.
    #[arg(long)]
    dont_reuse_var: bool,
    /// Accepted without effect.
    #[arg(long, hide = true)]
    no_synth_helpers: bool,
    /// Take every number for a number: `not (a < b)` may become `a >= b`, which
    /// is something else where one of them is NaN.
    #[arg(long)]
    assume_no_nan: bool,
    /// Accepted without effect.
    #[arg(long, hide = true)]
    synthesize_arithmetic_loops: bool,
    /// Accepted without effect: control flow that Luau has no words for is refused.
    #[arg(long, hide = true)]
    strict_no_synthetic_control: bool,
    /// Accepted without effect.
    #[arg(long, hide = true, conflicts_with = "strict_no_synthetic_control")]
    allow_certified_dispatcher: bool,
    /// `compact` writes values that tests choose as `if c then a else b` where
    /// `default` writes statements.
    #[arg(long, default_value = "default", value_parser = ["default", "compact"])]
    style: String,
    /// The libraries are those of Luau, which is assumed anyway.
    #[arg(long, hide = true)]
    assume_standard_libraries: bool,
    /// Any function of a library may be another one, also in how many results
    /// it gives.
    #[arg(long, conflicts_with = "assume_standard_libraries")]
    preserve_builtin_arity: bool,
    /// Leave the code of functions that Luau copied to their calls where it is.
    #[arg(long)]
    no_deinline: bool,
    /// Accepted without effect.
    #[arg(long, hide = true, value_parser = ["general", "adaptive"])]
    engine: Option<String>,
    /// Who may notice that a call put back has a frame of its own: nobody
    /// (`conservative`), or functions that look at the frames around them
    /// (`relaxed`). `preserve` puts no call back.
    #[arg(long, default_value = "conservative", value_parser = ["conservative", "preserve", "relaxed"])]
    call_frames: String,
    /// Take no names from public libraries where a function is one of theirs,
    /// and do not say so at the top.
    #[arg(long)]
    no_library_names: bool,
    /// Name every script as if it were alone. Otherwise the scripts of a game help
    /// each other: an object that only one of them has the methods of is called
    /// after that script. A folder with folders of services in it, like
    /// `ReplicatedStorage` or `Workspace`, is a game of its own.
    #[arg(long)]
    no_game_names: bool,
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
        settings.no_library_names = self.no_library_names;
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
    /// The folder with the scripts: .lua, .luac, .luauc or .bin files.
    src: PathBuf,
    /// Where the sources go, each to the place its script has in SRC.
    out: PathBuf,
    /// The key of the Roblox client (203), which is the default here.
    #[arg(short = 'e', long)]
    encoded: bool,
    /// What every opcode was multiplied by: 203 for bytecode of a Roblox
    /// client, 1 for bytecode as Luau makes it. A script it does not fit is read
    /// with the key the script itself tells.
    #[arg(short, long, default_value_t = 203)]
    key: u8,
    /// Threads that decompile (0 = all logical CPUs). Files have their own.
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
    /// Tell in the analysis where every variable comes from, which makes it
    /// large. Implies --emit-upvalue-analysis.
    #[arg(long)]
    emit_binding_provenance: bool,
    /// Shorter comments in the source; the analysis has the whole text.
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
    /// Write what was put back in every script to this JSON file. Every input
    /// is decompiled, so no cache may stand in for one.
    #[arg(long, conflicts_with = "cache_dir")]
    stats_json: Option<PathBuf>,
}

#[derive(clap::Args, Debug)]
struct ValidateArgs {
    /// The folder with the scripts: .lua, .luac, .luauc or .bin files.
    src: PathBuf,
    /// Where the sources go, each to the place its script has in SRC.
    out: PathBuf,
    /// The key of the Roblox client (203), which is the default here.
    #[arg(short = 'e', long)]
    encoded: bool,
    /// What every opcode was multiplied by: 203 for bytecode of a Roblox
    /// client, 1 for bytecode as Luau makes it. A script it does not fit is read
    /// with the key the script itself tells.
    #[arg(short, long, default_value_t = 203)]
    key: u8,
    /// Threads that decompile (0 = all logical CPUs). Files have their own.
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
    /// luau-analyze type checker: `new`, or `old`, which is about eight times
    /// faster and may say other things.
    #[arg(long, default_value = "new")]
    solver: String,
}

#[derive(clap::Args, Debug)]
struct LibraryArgs {
    /// A line for each source: the library it is from, a tab, its bytecode.
    list: PathBuf,
    /// Where the table goes. Without it that of this program has to have them all.
    out: Option<PathBuf>,
}

fn library_table(args: &LibraryArgs) -> Result<(), String> {
    use luau_lifter::engine::library::table::{Source, make, missing};
    let read = |path: &std::path::Path| std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()));
    let list = String::from_utf8(read(&args.list)?).map_err(|error| error.to_string())?;
    let source = |line: &str| {
        let (library, path) = line.split_once('\t').ok_or("a line without a tab")?;
        Ok::<_, String>(Source { library: library.into(), bytecode: read(path.as_ref())? })
    };
    let sources = list.lines().map(source).collect::<Result<Vec<_>, _>>()?;
    if let Some(out) = &args.out {
        return std::fs::write(out, make(&sources)?).map_err(|error| format!("{}: {error}", out.display()));
    }
    let (missing, all) = missing(&sources)?;
    if missing.is_empty() {
        println!("{all} functions of {} sources, all in the table", sources.len());
        return Ok(());
    }
    Err(format!("{}\n{} of {all} functions are not in the table", missing.join("\n"), missing.len()))
}

fn main() {
    // SAFETY: as in `mimalloc.h`, and an option may be set at any time. 2: where
    // memory counts when it is committed, not when it is used.
    unsafe { mi_option_set(COMMIT_ON_DEMAND, 2) };
    luau_lifter::install_quiet_panic_hook();

    // The first word is a command or a file.
    match std::env::args().nth(1).as_deref() {
        Some("decompile-folder") => match Cli::parse().command {
            Command::DecompileFolder(a) => {
                let key = if a.encoded { 203 } else { a.key };
                if let Some(path) = a.stats_json.clone() {
                    luau_lifter::stats::enable(path, String::new());
                }
                let options = a.settings.build(a.emit_binding_provenance, a.compact_annotations);
                let code = folder::run_with_cache(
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
                    !a.settings.no_game_names,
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
                let code = folder::validate::run(
                    &a.src,
                    &a.out,
                    key,
                    a.threads,
                    a.verbose,
                    a.settings.build(false, false),
                    a.analyze.as_deref(),
                    a.tool_dir.as_deref(),
                    old_solver,
                    !a.settings.no_game_names,
                );
                finish(code);
            }
            _ => unreachable!("argv[1] dispatch guarantees the ValidateFolder variant"),
        },
        Some("library-table") => match Cli::parse().command {
            Command::LibraryTable(args) => {
                if let Err(error) = library_table(&args) {
                    eprintln!("{error}");
                    finish(1);
                }
            }
            _ => unreachable!("argv[1] dispatch guarantees the LibraryTable variant"),
        },
        // Route help/version through clap (prints and exits).
        Some("--help") | Some("-h") | Some("--version") | Some("-V") => {
            Cli::parse();
        }
        _ => {
            // It makes the pool, when it has read how many threads there may be.
            if cfg!(target_env = "msvc") {
                run_single_file(); // `build.rs` gave this thread the stack
            } else {
                luau_lifter::with_decompile_stack(run_single_file);
            }
        }
    }
}

/// Without effect on any source, but one of the bits that a manifest and the
/// key of a cache hold.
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
mod allocator_tests {
    use super::{COMMIT_ON_DEMAND, c_int, c_long};

    unsafe extern "C" {
        fn mi_option_get(option: c_int) -> c_long;
    }

    /// The number of the option is that of the version that is built: mimalloc
    /// reads its options by their names from the environment.
    #[test]
    fn the_option_is_the_one_it_should_be() {
        const NAME: &str = "MIMALLOC_PAGE_COMMIT_ON_DEMAND";
        if std::env::var_os(NAME).is_some() {
            assert_eq!(unsafe { mi_option_get(COMMIT_ON_DEMAND) }, 7);
            return;
        }
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child.args(["--exact", "allocator_tests::the_option_is_the_one_it_should_be"]).env(NAME, "7");
        assert!(child.output().unwrap().status.success());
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
                "--no-library-names"];
            let parsed = Cli::try_parse_from(args).unwrap();
            let settings = match parsed.command {
                Command::DecompileFolder(args) => args.settings,
                Command::ValidateFolder(args) => args.settings,
                Command::LibraryTable(_) => unreachable!(),
            };
            let flags = "FORCE_GENERAL_CFG|PRESERVE_BUILTIN_ARITY|PRESERVE_CALL_FRAMES|COMPACT_STYLE|NO_DEINLINE|NO_LIBRARY_NAMES|STRICT_NO_SYNTHETIC_CONTROL";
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
                    Command::LibraryTable(_) => unreachable!(),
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

/// How to decompile one file. What is taken without effect is not told.
const SINGLE_FILE_USAGE: &str = "usage: luau-lifter <bytecode file> [-e] [-o PATH] [--threads N] [--script-name NAME] \
[--stats-json PATH] [--style default|compact] [--dont-reuse-var] [--no-deinline] [--assume-no-nan] \
[--preserve-builtin-arity] [--call-frames conservative|preserve|relaxed] [--no-library-names]\n       luau-lifter --help";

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

/// One file: `luau-lifter <file> [-e] [--script-name NAME]`.
fn run_single_file() {
    let mut args = std::env::args().skip(1);
    let Some(file_name) = args.next() else { usage_error("expected a bytecode file") };
    if file_name.starts_with('-') {
        usage_error(&format!("the bytecode file comes first, in front of {file_name}"));
    }
    let mut key = 1;
    let mut encoded = false;
    let mut out_path: Option<PathBuf> = None;
    let mut threads: usize = 0;
    let mut script_name: Option<String> = None;
    let mut stats_json = None;
    let mut options = luau_lifter::DecompileOptions::default();
    let mut preserve_builtin_arity = false;
    let mut engine = luau_lifter::engine::Engine::default();
    let mut frames = luau_lifter::engine::CallFrames::default();
    let mut no_library_names = false;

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
            "--no-library-names" => no_library_names = true,
            "--synthesize-arithmetic-loops" => options.synthesize_arithmetic_loops = true,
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
    settings.no_library_names = no_library_names;
    if preserve_builtin_arity {
        if options.assume_standard_libraries {
            usage_error("--preserve-builtin-arity conflicts with --assume-standard-libraries");
        }
        settings = settings.with_libraries(luau_lifter::Libraries::Replaceable);
    }
    let file = std::fs::read(&file_name).unwrap_or_else(|error| {
        eprintln!("error: cannot read {file_name}: {error}");
        std::process::exit(2);
    });
    let mut scratch = Vec::new();
    let bytecode = match saved::bytecode(&file, saved::payload(&file, &mut scratch)) {
        Ok(bytes) if !bytes.is_empty() => bytes,
        other => {
            eprintln!("error: {file_name}: {}", other.err().as_deref().unwrap_or("no bytecode in it"));
            std::process::exit(1);
        }
    };
    let pool_threads = if threads > 0 {
        threads
    } else {
        // Below that a script is done before the threads have started.
        if bytecode.len() < 256 << 10 { 1 } else { std::thread::available_parallelism().map_or(8, |n| n.get().min(8)) }
    };
    if pool_threads == 1 {
        luau_lifter::stay_on_one_thread();
    } else {
        let _ = luau_lifter::configure_thread_pool(pool_threads);
    }
    if let Some(path) = stats_json {
        luau_lifter::stats::enable(path, file_name.clone());
    }
    let script_name = script_name.or_else(|| script_name_of(&file_name));
    let decompile = |encode_key| luau_lifter::Request {
        bytecode: &bytecode,
        encode_key,
        script_name: script_name.as_deref(),
        settings,
        analysis: false,
        game: None,
    }.execute().map_err(|error| error.message);
    // Without -e nobody said anything of a key.
    let (own, result) = saved::by_key(&bytecode, key, decompile);
    if encoded && own != key {
        eprintln!("{}", saved::another_key(own, key));
    }
    match result {
        Ok(luau_lifter::DecompileArtifact { source, second_script, .. }) => {
            if second_script {
                eprintln!("{}", saved::SECOND);
            }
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
    if let Err(error) = luau_lifter::stats::write_json() {
        eprintln!("write stats: {error}");
        std::process::exit(if code == 0 { 2 } else { code });
    }
    std::process::exit(code);
}
