//! `decompile-folder`: every saved script of a folder into the same place of
//! another one, and what a run says of itself there.

mod cache;
mod games;
mod process;
mod publish;
#[cfg(test)]
mod tests;
mod threads;
pub mod validate;
mod work;

use process::{AnalysisManifestEntry, Among, Buffers, Done, DuplicateMemo, GeneratedSourceRecord, Outcome, Script, size_pool};
use publish::{
    OutputWriter, acquire_output_generation_lock, atomic_write_contained, check_folders,
    invalidate_analysis_manifest, prepare_analysis_root, sha256_hex, validate_analysis_root_for_write,
};
use threads::FILES;
use work::{
    ExportManifestInventory, VoltExportCounts, Work, WorkKind, build_work_from_export_manifest,
    build_work_with_extension, overwritten,
};
use crate::saved;
use luau_lifter::{DecompileDiagnostic, EngineOptions, engine::Game};
use rayon::prelude::*;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// A run with nothing to do was started on the wrong folder: no success.
fn nothing_found(src: &Path) -> i32 {
    eprintln!("error: no scripts found: no .{} files under {}", saved::ENDINGS.join(", ."), src.display());
    1
}

/// Savers write a comment where they could not read a script. Nor is it a success
/// if they could read none.
fn no_bytecode(src: &Path) -> String {
    format!("error: no file under {} has bytecode in it, only comment lines: what saved the scripts could not read them\n", src.display())
}

/// Runs the whole folder; the exit code. `game`: the scripts of a game tell each
/// other what their objects are called.
pub fn run_with_cache(
    src: &Path,
    out: &Path,
    key: u8,
    threads: usize,
    verbose: bool,
    options: impl Into<EngineOptions>,
    emit_upvalue_analysis: bool,
    output_extension: &str,
    export_manifest: Option<&Path>,
    cache_dir: Option<&Path>,
    cache_max_mib: u64,
    game: bool,
) -> i32 {
    let start = Instant::now();
    let options = options.into();
    size_pool(threads);

    let (src_root, out_root, mut work, inventory, discovery_failures) = match export_manifest {
        Some(manifest) => {
            match build_work_from_export_manifest(src, out, output_extension, manifest) {
                Ok((src_root, out_root, work, inventory)) => (src_root, out_root, work, inventory, Vec::new()),
                Err(code) => return code,
            }
        }
        None => match build_work_with_extension(src, out, output_extension) {
            Ok((src_root, out_root, work, failures)) => {
                let total_scripts = work.len() + failures.len();
                (
                    src_root,
                    out_root,
                    work,
                    ExportManifestInventory {
                        total_scripts,
                        ..ExportManifestInventory::default()
                    },
                    failures,
                )
            }
            Err(code) => return code,
        },
    };

    if work.is_empty() && inventory.total_scripts == 0 {
        if export_manifest.is_none() {
            return nothing_found(src);
        }
        eprintln!("the export manifest lists no scripts");
    }

    if let Some(output) = overwritten(&src_root, &out_root, &work) {
        let output = output.strip_prefix(&out_root).unwrap_or(output);
        eprintln!("error: output {} is a script of SRC and would be written over", output.display());
        return 2;
    }

    if game {
        FILES.install(|| games::tell_apart(&mut work));
    }
    let generation_lock = match acquire_output_generation_lock(&out_root) {
        Ok(lock) => lock,
        Err(error) => {
            eprintln!("error: acquire output generation lock: {error}");
            return 2;
        }
    };
    let locked_out_root = generation_lock.output_root();
    // Every check that can refuse the run (the cache, the output directories)
    // comes before the previous generation's manifest is invalidated: a
    // refused run leaves it intact.
    let cache = match cache_dir {
        Some(_) if luau_lifter::requires_fresh_decompilation() => {
            eprintln!("cache bypassed: diagnostic environment requires fresh execution");
            None
        }
        Some(path) => {
            let Some(max_bytes) = cache_max_mib.checked_mul(1024 * 1024).filter(|&n| n > 0) else {
                eprintln!("error: invalid cache byte limit");
                return 2;
            };
            match cache::Cache::open(path, max_bytes, &src_root, &out_root) {
                Ok(cache) => Some(cache),
                Err(error) => { eprintln!("error: cache: {error}"); return 2; }
            }
        }
        None => None,
    };

    let (made, mut scripts) = FILES.join(|| check_folders(&work), || Scripts::read(&work, key, game, emit_upvalue_analysis));
    if let Err(code) = made {
        return code;
    }
    if cache.is_some() {
        for among in scripts.games.iter_mut().flatten() {
            among.hash = Some(sha256_hex(&serde_json::to_vec(&among.game).expect("a list")));
        }
    }
    if emit_upvalue_analysis || !work.is_empty() {
        if let Err(error) = invalidate_analysis_manifest(locked_out_root) {
            eprintln!("error: invalidate previous analysis manifest: {error}");
            return 2;
        }
    }
    let analysis_root = if emit_upvalue_analysis {
        match prepare_analysis_root(locked_out_root) {
            Ok(path) => path,
            Err(error) => {
                eprintln!("error: prepare analysis directory: {error}");
                return 2;
            }
        }
    } else {
        locked_out_root.join(".tovek-analysis")
    };

    let tool = emit_upvalue_analysis.then(|| std::thread::spawn(Tool::here));
    let run = process::Run {
        key,
        keys: Default::default(),
        options,
        verbose: verbose.then(Default::default),
        analysis: emit_upvalue_analysis.then_some(analysis_root.as_path()),
        cache: cache.as_ref(),
        games: scripts.games.as_deref(),
        helped: Default::default(),
    };
    // The size and hash of what was read of it, and how it went.
    type Row = (Option<(u64, String)>, Done);
    // Stats count every script, and `MEDAL_*` has something told of each.
    let shared = !luau_lifter::stats::enabled() && !luau_lifter::requires_fresh_decompilation();
    let all = |writer: &OutputWriter| -> Vec<Row> {
        let (groups, sizes) = &scripts.groups;
        let grouped = luau_lifter::par_by_size(sizes, |at| {
            let memo = DuplicateMemo::default();
            let memo = (groups[at].len() > 1 && shared).then_some(&memo);
            groups[at].iter().map(|&index| {
                let Script { digest, bytecode } = scripts.take(&work, index);
                let done = bytecode.map_or_else(Done::failed, |bytecode| process::script(&run, &work[index], &bytecode, memo, writer));
                (index, (digest, done))
            }).collect::<Vec<_>>()
        });
        let mut ordered = (0..work.len()).map(|_| None).collect::<Vec<_>>();
        for (index, outcome) in grouped.into_iter().flatten() { ordered[index] = Some(outcome); }
        ordered.into_iter().map(Option::unwrap).collect()
    };
    let (mut outcomes, mut unwritten) = OutputWriter::scope(&out_root, all);
    for (item, row) in work.iter().zip(&mut outcomes) {
        if !unwritten.is_empty() && let Some(error) = unwritten.remove(&item.output) {
            row.1.outcome = Outcome::Fail(format!("write: {error}"));
        }
    }

    // Hash the bytes actually consumed by each worker, without a second read
    // or a race between hashing an input and later decompiling a changed file.
    let corpus_sha256 = tool.as_ref().map(|_| hash_corpus_inputs(&work, outcomes.iter().map(|row| row.0.as_ref())));

    // All that is left to tell, at once.
    let (other_keys, helped) = (run.other_keys(), run.helped());
    let mut told = run.verbose.map_or_else(String::new, |lines| lines.into_inner().unwrap());
    if let Some(cache) = &cache {
        told += &format!("TOVEK_CACHE {}\n", cache.report());
    }

    // Tally on the main thread (collect() preserves input order, so the FAIL
    // list is deterministic).
    let (mut ok, mut skipped, mut fail) = (0usize, 0usize, inventory.failed_scripts + discovery_failures.len());
    let mut entries = Vec::new();
    let mut diagnostics: Vec<FolderDiagnostic> = inventory
        .diagnostics
        .iter()
        .map(|diagnostic| FolderDiagnostic {
            export_id: diagnostic.export_id.clone(),
            script_path: diagnostic.script_path.clone(),
            status: if diagnostic.export_id.is_some() {
                "failed"
            } else {
                "manifest_issue"
            },
            code: diagnostic.code,
            message: diagnostic.message.clone(),
            evidence: None,
        })
        .collect();
    for failure in discovery_failures {
        told += &format!("FAIL {}\n      {}\n", failure.rel, failure.message);
        diagnostics.push(FolderDiagnostic {
            export_id: None,
            script_path: failure.rel,
            status: "failed",
            code: failure.code,
            message: failure.message,
            evidence: None,
        });
    }
    let mut unavailable = 0usize;
    let mut generated_sources = Vec::new();
    for (w, (_, done)) in work.iter().zip(outcomes) {
        if let Some(source_record) = done.record {
            generated_sources.push(source_record);
        }
        entries.extend(done.entry.map(|entry| *entry));
        if let Some(analysis_unavailable) = done.unavailable {
            unavailable += 1;
            diagnostics.push(FolderDiagnostic {
                export_id: w
                    .volt_export
                    .as_ref()
                    .map(|metadata| metadata.export_id.clone()),
                script_path: w.rel.clone(),
                status: "analysis_unavailable",
                code: analysis_unavailable.code,
                message: analysis_unavailable.message,
                evidence: None,
            });
        }
        match done.outcome {
            Outcome::Ok => ok += 1,
            Outcome::Skipped => {
                skipped += 1;
                diagnostics.push(FolderDiagnostic {
                    export_id: w
                        .volt_export
                        .as_ref()
                        .map(|metadata| metadata.export_id.clone()),
                    script_path: w.rel.clone(),
                    status: "skipped",
                    code: "empty_bytecode_payload",
                    message: "Raw bytecode entry had no decoded payload".to_string(),
                    evidence: None,
                });
            }
            Outcome::Fail(reason) => {
                fail += 1;
                let (code, evidence) = classify_failure(&reason);
                diagnostics.push(FolderDiagnostic {
                    export_id: w
                        .volt_export
                        .as_ref()
                        .map(|metadata| metadata.export_id.clone()),
                    script_path: w.rel.clone(),
                    status: "failed",
                    code,
                    message: reason.clone(),
                    evidence,
                });
                told += &format!("FAIL {}\n      {reason}\n", w.rel);
            }
        }
    }

    if let (Some(tool), Some(corpus_sha256)) = (tool, corpus_sha256) {
        if let Err(error) = write_analysis_manifest(
            &analysis_root,
            output_extension,
            options,
            &inventory,
            unavailable,
            skipped,
            fail,
            key,
            rayon::current_num_threads(),
            tool.join().expect("describe this program"),
            corpus_sha256,
            generated_sources,
            entries,
            diagnostics,
        ) {
            fail += 1;
            told += &format!("FAIL analysis manifest\n      {error}\n");
        }
    }

    let total = inventory.total_scripts;
    let elapsed = start.elapsed();
    let secs = elapsed.as_secs_f64();
    let per_ms = if total > 0 {
        secs * 1000.0 / total as f64
    } else {
        0.0
    };
    let fps = if secs > 0.0 { total as f64 / secs } else { 0.0 };

    told += "----------------------------------------\n";
    told += &format!("Done: {ok} decompiled, {skipped} skipped (no bytecode), {fail} failed.\n");
    told += &other_keys;
    told += &helped;
    if inventory.manifest_issue_count > 0 {
        told += &format!("Export manifest: {} consistency issue(s).\n", inventory.manifest_issue_count);
    }
    told += &format!("Output: {}\n", std::path::absolute(out).as_deref().unwrap_or(out).display());
    let threads = rayon::current_num_threads();
    told += &format!("Time: {secs:.2}s  ({total} files, {per_ms:.1} ms/file, {fps:.0} files/s, {threads} threads)\n");
    let empty = export_manifest.is_none() && skipped > 0 && ok + fail == 0;
    if empty {
        told += &no_bytecode(src);
    }
    process::print(&told);

    i32::from(fail > 0 || empty || inventory.manifest_issue_count > 0)
}

#[derive(Serialize)]
struct FolderDiagnostic {
    #[serde(skip_serializing_if = "Option::is_none")]
    export_id: Option<String>,
    script_path: String,
    status: &'static str,
    code: &'static str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    evidence: Option<Vec<DecompileDiagnostic>>,
}

/// The scripts of a run, read once, and those that look the same put together:
/// they are decompiled one behind the other, and all but the first take what is
/// there already, if they are the same byte for byte. The options are the same
/// for a run; the game, the kind and the module hint are the rest of what a source
/// depends on. No lock is held while something is decompiled.
struct Scripts {
    /// Only within [`KEPT_BYTES`]: the rest is read again where it is
    /// decompiled, so memory does not grow with the folder.
    kept: Vec<std::sync::Mutex<Option<Script>>>,
    /// The scripts of each group, and how long the first of them is.
    groups: (Vec<Vec<usize>>, Vec<usize>),
    /// The games they are of, if they help each other.
    games: Option<Vec<Among>>,
    hashed: bool,
}

impl Scripts {
    fn read(work: &[Work], key: u8, game: bool, hashed: bool) -> Self {
        let bytes = std::sync::atomic::AtomicUsize::new(0);
        let (kept, (prints, told)): (Vec<_>, (Vec<_>, Vec<_>)) = work.par_iter().map_init(Buffers::default, |buffers, item| {
            let script = Script::read(item, hashed, buffers);
            let bytecode = script.bytecode.as_ref().ok();
            let print = bytecode.map(|bytecode| fingerprint(item, bytecode));
            let told = bytecode.filter(|_| game).and_then(|bytecode| process::told(item, key, bytecode));
            let length = bytecode.map_or(0, Vec::len);
            let keep = bytes.fetch_add(length, std::sync::atomic::Ordering::Relaxed) + length <= KEPT_BYTES;
            (std::sync::Mutex::new(keep.then_some(script)), (print, told))
        }).unzip();
        let groups = duplicate_groups(work, &prints);
        let sizes = groups.iter().map(|group| prints[group[0]].map_or(0, |(_, length)| length)).collect();
        let games = game.then(|| {
            let mut of = Vec::new();
            for (item, told) in work.iter().zip(told) {
                of.resize_with(of.len().max(item.game + 1), Vec::new);
                of[item.game].extend(told);
            }
            of.into_par_iter().map(|told| Among { game: Game::new(told), hash: None }).collect()
        });
        Self { kept, groups: (groups, sizes), games, hashed }
    }

    /// One of them, for whoever needs it, and only one does.
    fn take(&self, work: &[Work], index: usize) -> Script {
        let kept = self.kept[index].lock().unwrap().take();
        kept.unwrap_or_else(|| Script::read(&work[index], self.hashed, &mut Buffers::default()))
    }
}

/// So much bytecode is kept from the first look at the scripts to the second.
const KEPT_BYTES: usize = 512 << 20;

/// What a source depends on beside the bytecode.
fn context(item: &Work) -> (usize, bool, Option<String>) {
    (item.game, item.kind == WorkKind::RawBytecode, luau_lifter::engine::script_module_hint(item.script()))
}

/// Only to put scripts together that may be the same.
fn fingerprint(item: &Work, bytecode: &[u8]) -> (u64, usize) {
    use std::hash::{Hash, Hasher};
    let mut hasher = rustc_hash::FxHasher::default();
    hasher.write(bytecode);
    context(item).hash(&mut hasher);
    (hasher.finish(), bytecode.len())
}

/// Work indices grouped by fingerprint and context, in input order. Unreadable
/// inputs stay alone and fail in their own slot.
fn duplicate_groups(work: &[Work], prints: &[Option<(u64, usize)>]) -> Vec<Vec<usize>> {
    let mut known = rustc_hash::FxHashMap::with_capacity_and_hasher(work.len(), Default::default());
    let mut groups: Vec<Vec<usize>> = Vec::with_capacity(work.len());
    for (index, print) in prints.iter().enumerate() {
        let group = print.map_or(groups.len(), |print| *known.entry(print).or_insert(groups.len()));
        match groups.get_mut(group) {
            Some(same) if context(&work[same[0]]) == context(&work[index]) => same.push(index),
            _ => groups.push(vec![index]),
        }
    }
    groups
}

/// The kind of a failure in the manifest, and what the decompiler said of it.
fn classify_failure(reason: &str) -> (&'static str, Option<Vec<DecompileDiagnostic>>) {
    let evidence = reason.split_once(" | diagnostics=").and_then(|(_, json)| serde_json::from_str(json).ok());
    let kinds = [("deserialize:", "deserialize"), ("base64:", "base64"), (saved::SOURCE, "source_text"), ("panicked:", "panic")];
    let kind = kinds.iter().find(|(start, _)| reason.starts_with(start));
    (kind.map_or("processing_failed", |&(_, kind)| kind), evidence)
}

#[derive(Serialize)]
struct FolderAnalysisManifest {
    schema_name: &'static str,
    schema_version: u32,
    generation_id: String,
    status: &'static str,
    tovek_version: &'static str,
    output_extension: String,
    decompile_option_bits: u32,
    total_scripts: usize,
    processed_scripts: usize,
    analyzed_scripts: usize,
    partial_analysis_scripts: usize,
    analysis_unavailable_scripts: usize,
    skipped_scripts: usize,
    failed_scripts: usize,
    manifest_issue_count: usize,
    generated_source_paths: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    volt_export_manifest_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    volt_export_schema: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    volt_export_schema_version: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    volt_export_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    volt_export_declared_counts: Option<VoltExportCounts>,
    scripts: Vec<AnalysisManifestEntry>,
    diagnostics: Vec<FolderDiagnostic>,
    #[serde(flatten)]
    corpus_audit: CorpusAuditMetadata,
}

#[derive(Serialize)]
struct CorpusAuditMetadata {
    audit_schema: &'static str,
    repo_head: String,
    corpus_sha256: String,
    corpus_hash_algorithm: &'static str,
    input_count: usize,
    command: Vec<String>,
    encode_key: u8,
    threads: usize,
    control_flow_policy: &'static str,
    tool_path: String,
    tool_version: &'static str,
    tool_sha256: String,
    results_sha256: String,
    parser_status: &'static str,
    parser_failures: Vec<String>,
}

/// A SHA-256 of what is written to it.
#[derive(Default)]
struct HashWriter(sha2::Sha256);

impl HashWriter {
    fn hex(&self) -> String {
        use sha2::Digest;
        format!("{:x}", self.0.clone().finalize())
    }
}

impl std::io::Write for HashWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        sha2::Digest::update(&mut self.0, bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn hash_corpus_inputs<'a>(
    work: &[Work],
    records: impl Iterator<Item = Option<&'a (u64, String)>>,
) -> String {
    use sha2::{Digest, Sha256};

    let mut digest = Sha256::new();
    digest.update(b"Tovek corpus: ordered SHA256 content digests v2\0");
    for (item, record) in work.iter().zip(records) {
        let path = item.rel.as_bytes();
        digest.update((path.len() as u64).to_le_bytes());
        digest.update(path);
        if let Some((size, hash)) = record {
            digest.update([1]);
            digest.update(size.to_le_bytes());
            digest.update(hash.as_bytes());
        } else {
            digest.update([0]);
        }
    }
    format!("sha256:{:x}", digest.finalize())
}

#[derive(Serialize)]
struct SourceWriteProvenance<'a> {
    schema_name: &'static str,
    schema_version: u32,
    generation_id: &'a str,
    publication_state: &'static str,
    tovek_version: &'static str,
    output_extension: &'a str,
    source_count: usize,
    generated_source_paths: &'a [String],
    sources: &'a [GeneratedSourceRecord],
    #[serde(skip_serializing_if = "Option::is_none")]
    volt_export_manifest_sha256: Option<&'a str>,
}

/// Which program made a manifest. To ask git takes longer than most scripts,
/// so that is done beside them.
struct Tool {
    path: String,
    sha256: String,
    repo_head: String,
}

impl Tool {
    fn here() -> Self {
        let tool_path = std::env::current_exe()
            .ok()
            .and_then(|path| std::fs::canonicalize(path).ok())
            .unwrap_or_else(|| PathBuf::from("unknown"));
        let mut tool = HashWriter::default();
        let tool_sha256 = std::fs::File::open(&tool_path)
            .and_then(|mut file| std::io::copy(&mut file, &mut tool))
            .map(|_| tool.hex())
            .unwrap_or_else(|_| "unknown".to_string());
        let repo_head = std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
            .filter(|head| !head.is_empty())
            .unwrap_or_else(|| "unknown".to_string());
        Self { path: tool_path.to_string_lossy().replace('\\', "/"), sha256: tool_sha256, repo_head }
    }
}

#[allow(clippy::too_many_arguments)]
fn write_analysis_manifest(
    analysis_root: &Path,
    output_extension: &str,
    options: EngineOptions,
    inventory: &ExportManifestInventory,
    analysis_unavailable_scripts: usize,
    skipped_scripts: usize,
    failed_scripts: usize,
    encode_key: u8,
    threads: usize,
    tool: Tool,
    corpus_sha256: String,
    mut generated_sources: Vec<GeneratedSourceRecord>,
    mut scripts: Vec<AnalysisManifestEntry>,
    diagnostics: Vec<FolderDiagnostic>,
) -> Result<(), String> {
    validate_analysis_root_for_write(analysis_root)?;
    scripts.sort_by(|left, right| left.script_path.cmp(&right.script_path));
    generated_sources.sort_by(|left, right| left.path.cmp(&right.path));
    generated_sources.dedup_by(|left, right| left.path == right.path);
    let generated_source_paths = generated_sources
        .iter()
        .map(|source| source.path.clone())
        .collect();
    let mut diagnostics = diagnostics;
    diagnostics.sort_by(|left, right| {
        left.script_path
            .cmp(&right.script_path)
            .then_with(|| left.code.cmp(right.code))
            .then_with(|| left.export_id.cmp(&right.export_id))
            .then_with(|| left.message.cmp(&right.message))
    });
    let partial_analysis_scripts = scripts
        .iter()
        .filter(|script| script.status == luau_lifter::upvalue_analysis::AnalysisStatus::Partial)
        .count();
    // Hashed as they serialize: the results of a large dump, or the binary,
    // never sit whole in memory.
    let mut results = HashWriter::default();
    serde_json::to_writer(std::io::BufWriter::with_capacity(1 << 16, &mut results), &(&generated_sources, &scripts, &diagnostics))
        .map_err(|error| error.to_string())?;
    let results_sha256 = results.hex();
    let control_flow_policy = if options.options().control_flow_policy
        == luau_lifter::ControlFlowOutputPolicy::StrictNoSyntheticControl
    {
        "StrictNoSyntheticControl"
    } else {
        "AllowCertifiedDispatcher"
    };
    let total_scripts = inventory.total_scripts;
    let export_status = inventory.manifest_status.as_deref();
    let status = if total_scripts == 0
        && inventory.manifest_issue_count == 0
        && export_status.map_or(true, |status| status == "complete")
    {
        "complete"
    } else if scripts.is_empty()
        && analysis_unavailable_scripts == 0
        && (failed_scripts > 0 || export_status == Some("failed"))
    {
        "failed"
    } else if skipped_scripts > 0
        || failed_scripts > 0
        || analysis_unavailable_scripts > 0
        || partial_analysis_scripts > 0
        || inventory.manifest_issue_count > 0
        || export_status.is_some_and(|status| status != "complete")
        || scripts.len() != total_scripts
    {
        "partial"
    } else {
        "complete"
    };
    let mut manifest = FolderAnalysisManifest {
        schema_name: "tovek-upvalue-analysis-manifest",
        schema_version: 1,
        generation_id: String::new(),
        status,
        tovek_version: env!("CARGO_PKG_VERSION"),
        output_extension: output_extension.to_string(),
        decompile_option_bits: options.bits(),
        total_scripts,
        processed_scripts: scripts.len() + analysis_unavailable_scripts + skipped_scripts,
        analyzed_scripts: scripts.len(),
        partial_analysis_scripts,
        analysis_unavailable_scripts,
        skipped_scripts,
        failed_scripts,
        manifest_issue_count: inventory.manifest_issue_count,
        generated_source_paths,
        volt_export_manifest_sha256: inventory.manifest_sha256.clone(),
        volt_export_schema: inventory.manifest_schema.clone(),
        volt_export_schema_version: inventory.manifest_schema_version,
        volt_export_status: inventory.manifest_status.clone(),
        volt_export_declared_counts: inventory.declared_counts.clone(),
        scripts,
        diagnostics,
        corpus_audit: CorpusAuditMetadata {
            audit_schema: "tovek-corpus-audit/v1",
            repo_head: tool.repo_head,
            corpus_sha256,
            corpus_hash_algorithm: "ordered-content-sha256-v2",
            input_count: total_scripts,
            command: std::env::args().collect(),
            encode_key,
            threads,
            control_flow_policy,
            tool_path: tool.path,
            tool_version: env!("CARGO_PKG_VERSION"),
            tool_sha256: tool.sha256,
            results_sha256: format!("sha256:{results_sha256}"),
            // The batch binary does not bundle the external official Luau
            // compiler. Keep an explicit status so an empty failure list is
            // never mistaken for a parser audit having run.
            parser_status: "not_run",
            parser_failures: Vec::new(),
        },
    };
    // Keep the publication identity stable across worker counts and invocation
    // metadata.  The audit envelope intentionally records command/thread/tool
    // provenance, but those fields must not perturb source sidecars or the
    // generation id used to bind them.  Results and output-affecting options
    // are the canonical identity inputs instead.
    let generation_material = serde_json::to_vec(&(
        &results_sha256,
        output_extension,
        options.bits(),
        &inventory.manifest_sha256,
        &inventory.manifest_schema,
        &inventory.manifest_schema_version,
        &inventory.manifest_status,
    ))
    .map_err(|error| error.to_string())?;
    manifest.generation_id = format!("sha256:{}", sha256_hex(&generation_material));
    let provenance = SourceWriteProvenance {
        schema_name: "tovek-source-write-provenance",
        schema_version: 2,
        generation_id: &manifest.generation_id,
        publication_state: "source_writes_committed",
        tovek_version: env!("CARGO_PKG_VERSION"),
        output_extension,
        source_count: manifest.generated_source_paths.len(),
        generated_source_paths: &manifest.generated_source_paths,
        sources: &generated_sources,
        volt_export_manifest_sha256: inventory.manifest_sha256.as_deref(),
    };
    let mut provenance_bytes =
        serde_json::to_vec(&provenance).map_err(|error| error.to_string())?;
    provenance_bytes.push(b'\n');
    let output_root = analysis_root.parent().ok_or_else(|| {
        format!(
            "analysis root {} has no output-root parent",
            analysis_root.display()
        )
    })?;
    atomic_write_contained(
        output_root,
        &analysis_root.join("source-write-provenance.json"),
        &provenance_bytes,
        true,
    )
    .map_err(|error| format!("publish source-write provenance: {error}"))?;

    let mut bytes = serde_json::to_vec(&manifest).map_err(|error| error.to_string())?;
    bytes.push(b'\n');
    atomic_write_contained(
        output_root,
        &analysis_root.join("manifest.json"),
        &bytes,
        true,
    )
    .map_err(|error| format!("publish analysis manifest: {error}"))
}
