//! `validate-folder`: decompile a folder, then let Luau's own parser and
//! linter read every output. All outputs go to as few runs of `luau-analyze`
//! as the length of a command line permits, and each line it prints is counted
//! for its file: an error of syntax, or a name the decompiler made up that
//! means another variable than it should. The exit code says whether every file
//! was decompiled and read without one.

use super::{
    FILES, Scripts, games,
    process::{Outcome, Run, capture, print, size_pool},
    publish::{acquire_output_generation_lock, check_folders, invalidate_analysis_manifest},
    work::build_work,
};
use crate::saved;
use luau_lifter::EngineOptions;
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

#[derive(PartialEq, Clone, Copy)]
enum Status {
    Ok,
    Skipped,
    DecodeFail,
    DecompileFail,
}

/// Which type checker luau-analyze uses. The old one is about eight times
/// faster, and may say other things of files that are not clean.
#[derive(Clone, Copy)]
enum Solver {
    New,
    Old,
}

struct FileRecord {
    /// Relative path including its ending.
    rel: String,
    /// Absolute `.luau` output path, as luau-analyze gets it.
    output: PathBuf,
    status: Status,
    /// First line of the decode/decompile error.
    fail_detail: String,
    line_count: usize,
    // What luau-analyze says of an output that is there:
    parse_error: bool,
    parse_lines: Vec<String>,
    scope_lines: Vec<String>,
}

/// Run the native validator. `analyze_arg`/`tool_dir` come from CLI flags.
pub fn run(
    src: &Path,
    out: &Path,
    key: u8,
    threads: usize,
    verbose: bool,
    options: EngineOptions,
    analyze_arg: Option<&Path>,
    tool_dir: Option<&Path>,
    old_solver: bool,
    game: bool,
) -> i32 {
    let start = Instant::now();
    let solver = if old_solver { Solver::Old } else { Solver::New };

    let analyze = resolve_analyze(analyze_arg, tool_dir);
    if !analyze.is_file() {
        eprintln!(
            "luau-analyze executable not found: {} (set LUAU_ANALYZE or pass --analyze/--tool-dir)",
            analyze.display()
        );
        return 2;
    }

    size_pool(threads);
    let (_src_root, out_root, mut work, discovery_failures) = match build_work(src, out) {
        Ok(t) => t,
        Err(code) => return code,
    };
    for failure in &discovery_failures {
        eprintln!("FAIL {}\n      {}", failure.rel, failure.message);
    }
    // The order of what is printed.
    work.sort_by(|a, b| a.rel.as_bytes().cmp(b.rel.as_bytes()));

    if work.is_empty() && discovery_failures.is_empty() {
        return super::nothing_found(src);
    }

    let generation_lock = match acquire_output_generation_lock(&out_root) {
        Ok(lock) => lock,
        Err(error) => {
            eprintln!("error: acquire output generation lock: {error}");
            return 2;
        }
    };
    if game {
        FILES.install(|| games::tell_apart(&mut work));
    }
    // The output directories come first: a run they refuse leaves the
    // previous generation's manifest intact.
    let (made, scripts) = FILES.join(|| check_folders(&work), || Scripts::read(&work, key, game, false));
    if let Err(code) = made {
        return code;
    }
    if !work.is_empty() {
        if let Err(error) = invalidate_analysis_manifest(generation_lock.output_root()) {
            eprintln!("error: invalidate previous analysis manifest: {error}");
            return 2;
        }
    }
    let settings = Run { key, keys: Default::default(), options, verbose: None, analysis: None, cache: None,
        games: scripts.games.as_deref(), helped: Default::default() };
    let mut records: Vec<FileRecord> = work
        .par_iter()
        .enumerate()
        .map(|(index, w)| {
            let (outcome, source) = capture(&settings, w, scripts.take(&work, index));
            let mut rec = FileRecord {
                rel: w.rel.clone(),
                output: w.output.clone(),
                status: Status::Ok,
                fail_detail: String::new(),
                line_count: 0,
                parse_error: false,
                parse_lines: Vec::new(),
                scope_lines: Vec::new(),
            };
            match outcome {
                Outcome::Ok => {
                    rec.line_count = source.bytes().filter(|&byte| byte == b'\n').count();
                }
                Outcome::Skipped => rec.status = Status::Skipped,
                Outcome::Fail(reason) => {
                    let undecoded = reason.starts_with("base64:") || reason == saved::SOURCE;
                    rec.status = if undecoded { Status::DecodeFail } else { Status::DecompileFail };
                    rec.fail_detail = reason.lines().next().unwrap_or("").to_string();
                }
            }
            rec
        })
        .collect();
    print(&(settings.other_keys() + &settings.helped()));

    // The largest output alone and all others in one run beside it. A checker
    // that did not run has checked nothing: that is an error, not a success.
    let ok: Vec<(&Path, usize)> = records
        .iter()
        .filter(|r| r.status == Status::Ok)
        .map(|r| (r.output.as_path(), r.line_count))
        .collect();
    let analyze_lines = match run_analyze_phase(&analyze, &ok, solver) {
        Ok(lines) => lines,
        Err(e) => {
            eprintln!("error: {e}");
            return 2;
        }
    };
    drop(ok);

    // It prints the paths it was given, with other slashes.
    let mut path_map: FxHashMap<String, usize> = FxHashMap::default();
    for (i, r) in records.iter().enumerate() {
        if r.status == Status::Ok {
            path_map.insert(r.output.to_string_lossy().replace('\\', "/"), i);
        }
    }

    for line in &analyze_lines {
        let Some(path) = attribute_path(line) else {
            continue;
        };
        let Some(&idx) = path_map.get(path) else {
            continue;
        };
        let rec = &mut records[idx];
        if line.contains("SyntaxError") {
            rec.parse_error = true;
            if rec.parse_lines.len() < 6 {
                rec.parse_lines.push(line.clone());
            }
        }
        if scope_matches(line) {
            rec.scope_lines.push(line.clone());
        }
    }

    let mut valid = 0usize;
    let mut invalid = 0usize;
    let mut skipped_no_bytecode = 0usize;
    let mut decode_fail = 0usize;
    let mut decompile_fail = 0usize;
    let mut scope_files = 0usize;
    let mut total_lines = 0usize;

    for r in &records {
        match r.status {
            Status::Skipped => skipped_no_bytecode += 1,
            Status::DecodeFail => decode_fail += 1,
            Status::DecompileFail => decompile_fail += 1,
            Status::Ok => {
                total_lines += r.line_count;
                if r.parse_error {
                    invalid += 1;
                } else {
                    valid += 1;
                }
                if !r.scope_lines.is_empty() {
                    scope_files += 1;
                }
            }
        }
    }

    let mut problem_lines: Vec<String> = Vec::new();
    let mut scope_report: Vec<String> = Vec::new();
    for r in &records {
        match r.status {
            Status::DecodeFail => problem_lines.push(format!("DECODE-FAIL {} {}", r.rel, r.fail_detail)),
            Status::DecompileFail => {
                problem_lines.push(format!("DECOMPILE-FAIL {} {}", r.rel, r.fail_detail));
            }
            Status::Ok => {
                if r.parse_error {
                    problem_lines.push(format!("INVALID {}", r.rel));
                    for l in r.parse_lines.iter().take(6) {
                        problem_lines.push(format!("  {l}"));
                    }
                }
                if !r.scope_lines.is_empty() {
                    scope_report.push(r.rel.clone());
                    for l in r.scope_lines.iter().take(5) {
                        scope_report.push(format!("  {l}"));
                    }
                }
            }
            Status::Skipped => {}
        }
    }

    println!(
        "VALID={valid} INVALID={invalid} SKIP_NO_BYTECODE={skipped_no_bytecode} \
DECODE_FAIL={decode_fail} DECOMPILE_FAIL={decompile_fail} scope-files={scope_files} \
total-output-lines={total_lines}"
    );

    if !problem_lines.is_empty() {
        println!("--- parse/decompile problems ---");
        for l in problem_lines.iter().take(80) {
            println!("{l}");
        }
    }
    if !scope_report.is_empty() {
        println!("--- generic local scope warnings ---");
        for l in scope_report.iter().take(120) {
            println!("{l}");
        }
    }

    if verbose {
        let secs = start.elapsed().as_secs_f64();
        eprintln!(
            "validate-folder: {} files in {secs:.2}s ({} threads)",
            records.len(),
            rayon::current_num_threads()
        );
    }

    let empty = discovery_failures.is_empty() && skipped_no_bytecode == records.len();
    if empty {
        print(&super::no_bytecode(src));
    }
    if empty
        || !discovery_failures.is_empty()
        || invalid != 0
        || decode_fail != 0
        || decompile_fail != 0
        || scope_files != 0
    {
        1
    } else {
        0
    }
}

/// Where luau-analyze is: the flag, `LUAU_ANALYZE`, `--tool-dir`, or
/// `luau-tools` in `MEDAL_ROOT` or here.
fn resolve_analyze(analyze_arg: Option<&Path>, tool_dir: Option<&Path>) -> PathBuf {
    if let Some(path) = analyze_arg {
        return path.to_path_buf();
    }
    let variable = |name| std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from);
    if let Some(path) = variable("LUAU_ANALYZE") {
        return path;
    }
    let folder = tool_dir.map(Path::to_path_buf);
    let folder = folder.unwrap_or_else(|| variable("MEDAL_ROOT").unwrap_or_default().join("luau-tools"));
    folder.join("luau-analyze").with_extension(std::env::consts::EXE_EXTENSION)
}

/// Analyze every OK output. Splits the single heaviest file into its own process
/// and runs it concurrently with one batch of all the rest, so the wall time is
/// bounded by the heavy file's analyze rather than the serial sum. Returns `Err`
/// (fatal) if any analyze process fails to spawn.
fn run_analyze_phase(
    analyze: &Path,
    ok: &[(&Path, usize)],
    solver: Solver,
) -> Result<Vec<String>, String> {
    if ok.is_empty() {
        return Ok(Vec::new());
    }
    if ok.len() < 2 {
        let paths: Vec<&Path> = ok.iter().map(|&(p, _)| p).collect();
        return run_analyze_chunked(analyze, &paths, solver);
    }

    // Heaviest by line count (ties broken arbitrarily — the choice only affects
    // the split, which is output-neutral). One process for it, one for
    // everything else, run concurrently.
    let heavy_idx = ok
        .iter()
        .enumerate()
        .max_by_key(|entry| entry.1.1)
        .map(|(i, _)| i)
        .unwrap();
    let heavy: [&Path; 1] = [ok[heavy_idx].0];
    let rest: Vec<&Path> = ok
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != heavy_idx)
        .map(|(_, &(p, _))| p)
        .collect();

    let (r_heavy, r_rest) = rayon::join(
        || run_analyze_chunked(analyze, &heavy, solver),
        || run_analyze_chunked(analyze, &rest, solver),
    );
    let mut lines = r_heavy?;
    lines.extend(r_rest?);
    Ok(lines)
}

/// Run `luau-analyze --formatter=plain` over `files`, splitting into chunks only
/// if a single command line would approach the Windows 32767-char limit.
/// Diagnostics are independent per file, so chunk boundaries don't affect output.
fn run_analyze_chunked(
    analyze: &Path,
    files: &[&Path],
    solver: Solver,
) -> Result<Vec<String>, String> {
    const LIMIT: usize = 30_000;
    // Budget the heaviest fixed prefix (exe + both flags + separators).
    let base = analyze.as_os_str().len() + "--formatter=plain --solver=old".len() + 8;

    let mut lines = Vec::new();
    let mut chunk: Vec<&Path> = Vec::new();
    let mut len = base;
    for &f in files {
        // +3 ≈ surrounding quotes + separating space added by the OS quoting.
        let flen = f.as_os_str().len() + 3;
        if !chunk.is_empty() && len + flen > LIMIT {
            invoke_analyze(analyze, &chunk, solver, &mut lines)?;
            chunk.clear();
            len = base;
        }
        chunk.push(f);
        len += flen;
    }
    if !chunk.is_empty() {
        invoke_analyze(analyze, &chunk, solver, &mut lines)?;
    }
    Ok(lines)
}

fn invoke_analyze(
    analyze: &Path,
    files: &[&Path],
    solver: Solver,
    out: &mut Vec<String>,
) -> Result<(), String> {
    let mut cmd = Command::new(analyze);
    cmd.arg("--formatter=plain");
    if let Solver::Old = solver {
        cmd.arg("--solver=old");
    }
    let result = cmd
        .args(files.iter().map(|p| p.as_os_str()))
        .stdin(Stdio::null())
        .output();
    match result {
        Ok(o) => collect_analyze_output(analyze, &o, out),
        Err(e) => Err(format!(
            "failed to run luau-analyze {}: {e}",
            analyze.display()
        )),
    }
}

/// The diagnostic lines of one finished analyze run. Under --formatter=plain
/// analyze exits 0 whatever it reports; any other status (a crash, a usage or
/// internal error) means it did not check every file, and a file it never
/// reported on is not valid.
fn collect_analyze_output(analyze: &Path, o: &std::process::Output, out: &mut Vec<String>) -> Result<(), String> {
    if !o.status.success() {
        let stderr = String::from_utf8_lossy(&o.stderr);
        let excerpt: Vec<&str> = stderr.lines().take(3).collect();
        return Err(format!(
            "luau-analyze {} did not complete ({}): {}",
            analyze.display(),
            o.status,
            excerpt.join(" | ")
        ));
    }
    for buf in [&o.stdout, &o.stderr] {
        for l in String::from_utf8_lossy(buf).lines() {
            out.push(l.to_string());
        }
    }
    Ok(())
}

/// Return the `<...>.luau` path prefix of an analyze diagnostic line, or `None`
/// if the line isn't a file-tied diagnostic. The path always ends in `.luau`,
/// so the first `.luau:` disambiguates it from the drive colon / location colons.
fn attribute_path(line: &str) -> Option<&str> {
    let idx = line.find(".luau:")?;
    Some(&line[..idx + ".luau".len()])
}

/// `Unknown global '(v[0-9]*|p[0-9]*|_)'|LocalShadow: Variable '(v[0-9]*|p[0-9]*)'`
fn scope_matches(line: &str) -> bool {
    contains_temp(line, "Unknown global '", true)
        || contains_temp(line, "LocalShadow: Variable '", false)
}

/// True if `line` contains `needle` immediately followed by a decompiler temp
/// name `v<digits>` / `p<digits>` (zero-or-more digits, so bare `v`/`p` count),
/// or — when `allow_underscore` — exactly `_`, then a closing `'`.
fn contains_temp(line: &str, needle: &str, allow_underscore: bool) -> bool {
    let mut start = 0;
    while let Some(rel) = line[start..].find(needle) {
        let after = line[start + rel + needle.len()..].as_bytes();
        if temp_name_then_quote(after, allow_underscore) {
            return true;
        }
        start += rel + needle.len();
    }
    false
}

fn temp_name_then_quote(b: &[u8], allow_underscore: bool) -> bool {
    if b.is_empty() {
        return false;
    }
    if allow_underscore && b[0] == b'_' {
        return b.len() >= 2 && b[1] == b'\'';
    }
    if b[0] == b'v' || b[0] == b'p' {
        let mut i = 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        return i < b.len() && b[i] == b'\'';
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(code: i32, stderr: &str) -> std::process::Output {
        #[cfg(windows)]
        let status = std::os::windows::process::ExitStatusExt::from_raw(code as u32);
        #[cfg(unix)]
        let status = std::os::unix::process::ExitStatusExt::from_raw(code << 8);
        std::process::Output { status, stdout: b"a.luau:1:1: SyntaxError: x".to_vec(), stderr: stderr.as_bytes().to_vec() }
    }

    /// A checker that crashed or refused its arguments validated nothing.
    #[test]
    fn an_analyzer_that_did_not_complete_is_an_error() {
        let analyze = Path::new("luau-analyze");
        let mut lines = Vec::new();
        assert!(collect_analyze_output(analyze, &output(0, ""), &mut lines).is_ok());
        assert_eq!(lines, ["a.luau:1:1: SyntaxError: x"]);
        for code in [1, 2, 134] {
            let mut lines = Vec::new();
            let error = collect_analyze_output(analyze, &output(code, "Error: bad config"), &mut lines).unwrap_err();
            assert!(error.contains("did not complete") && error.contains("bad config"), "{error}");
            assert!(lines.is_empty());
        }
    }
}
