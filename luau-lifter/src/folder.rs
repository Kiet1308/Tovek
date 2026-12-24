//! `decompile-folder`: every saved script of a folder into the same place of
//! another one, and what a run says of itself there.

mod cache;
mod process;
mod publish;
#[cfg(test)]
mod tests;
mod threads;
pub mod validate;
mod work;

use process::{
    AnalysisManifestEntry, Done, DuplicateMemo, GeneratedSourceRecord, Outcome, compact_wrapper_payload, size_pool,
};
use publish::{
    OutputWriter, acquire_output_generation_lock, atomic_write_contained,
    invalidate_analysis_manifest, precreate_dirs, prepare_analysis_root, sha256_hex, validate_analysis_root_for_write,
};
use threads::FILES;
use work::{
    ExportManifestInventory, VoltExportCounts, Work, WorkKind, build_work_from_export_manifest,
    build_work_with_extension, overwritten,
};
use luau_lifter::{DecompileDiagnostic, EngineOptions};
use rayon::prelude::*;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Runs the whole folder; the exit code.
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
) -> i32 {
    let start = Instant::now();
    let options = options.into();
    size_pool(threads);

    let (src_root, out_root, work, inventory, discovery_failures) = match export_manifest {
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
        eprintln!("no .lua files found under {}", src.display());
    }

    if let Some(output) = overwritten(&src_root, &out_root, &work) {
        eprintln!("error: {} is a script of SRC and would be written over", output.display());
        return 2;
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

    // A cache that already holds artifacts mostly answers by file: keep that
    // I/O parallel per file, without a grouping pass reading and hashing
    // every input first (measured ~3% slower on a warm corpus).
    let grouped = !luau_lifter::requires_fresh_decompilation() && cache.as_ref().is_none_or(|cache| cache.is_empty());
    let (made, groups) = FILES.join(|| precreate_dirs(&work), || grouped.then(|| Groups::read(&work)));
    if let Err(code) = made {
        return code;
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
        options,
        verbose: verbose.then(Default::default),
        analysis: emit_upvalue_analysis.then_some(analysis_root.as_path()),
        cache: cache.as_ref(),
    };
    // The size and hash of what was read of it, and how it went.
    type Row = (Option<(u64, String)>, Done);
    let process = |item: &Work, text: std::io::Result<Vec<u8>>, scratch: &mut Vec<u8>, memo: Option<&DuplicateMemo>,
                   writer: &OutputWriter| {
        match text {
            Ok(text) => {
                let digest = emit_upvalue_analysis.then(|| (text.len() as u64, sha256_hex(&text)));
                (digest, process::script(&run, item, &text, scratch, memo, writer))
            }
            Err(error) => (None, Done::failed(format!("read: {error}"))),
        }
    };
    let all = |writer: &OutputWriter| -> Vec<Row> { if let Some(Groups { texts, groups, sizes }) = &groups {
        let grouped = luau_lifter::par_by_size(sizes, |at| {
            let group = &groups[at];
            let mut b64 = Vec::new();
            let memo = DuplicateMemo::default();
            // Stats count each input: a shared artifact would carry none.
            let memo = (group.len() > 1 && !luau_lifter::stats::enabled()).then_some(&memo);
            group.iter().map(|&index| {
                let text = texts[index].lock().unwrap().take()
                    .unwrap_or_else(|| std::fs::read(&work[index].input));
                (index, process(&work[index], text, &mut b64, memo, writer))
            }).collect::<Vec<_>>()
        });
        let mut ordered = (0..work.len()).map(|_| None).collect::<Vec<_>>();
        for (index, outcome) in grouped.into_iter().flatten() { ordered[index] = Some(outcome); }
        ordered.into_iter().map(Option::unwrap).collect()
    } else {
        work.par_iter().map_init(Vec::new, |b64, item| process(item, std::fs::read(&item.input), b64, None, writer)).collect()
    } };
    let (mut outcomes, mut unwritten) = OutputWriter::scope(&out_root, all);
    for (item, row) in work.iter().zip(&mut outcomes) {
        if !unwritten.is_empty() && let Some(error) = unwritten.remove(&item.output) {
            row.1.outcome = Outcome::Fail(format!("write: {error}"));
        }
    }

    // Hash the bytes actually consumed by each worker, without a second read
    // or a race between hashing an input and later decompiling a changed file.
    let corpus_sha256 = hash_corpus_inputs(&work, outcomes.iter().map(|row| row.0.as_ref()));

    // All that is left to tell, at once.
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
        if let Some(entry) = done.entry {
            entries.push(entry);
        }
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

    if let Some(tool) = tool {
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
    if inventory.manifest_issue_count > 0 {
        told += &format!("Export manifest: {} consistency issue(s).\n", inventory.manifest_issue_count);
    }
    told += &format!("Output: {}\n", out_root.display());
    let threads = rayon::current_num_threads();
    told += &format!("Time: {secs:.2}s  ({total} files, {per_ms:.1} ms/file, {fps:.0} files/s, {threads} threads)\n");
    process::print(&told);

    i32::from(fail > 0 || inventory.manifest_issue_count > 0)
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

/// The inputs read once, and those that look the same put together. Each
/// distinct payload and naming context is scheduled independently, with no
/// cache or a cold one: grouping by module hint alone would serialize an entire
/// dump of unrelated ModuleScript.lua files. The memo of a group verifies exact
/// decoded bytes before reusing an artifact, including when an input changes
/// between two reads. Options, decode key, analysis mode and executable are
/// fixed for a run; kind and module hint supply the remaining context. No lock
/// is held during computation, which can itself enter Rayon.
struct Groups {
    /// Only within [`PRELOAD_BUDGET`]: the rest is read again where its group
    /// runs, so memory does not grow with the folder.
    texts: Vec<std::sync::Mutex<Option<std::io::Result<Vec<u8>>>>>,
    groups: Vec<Vec<usize>>,
    /// How long the payload of each group is.
    sizes: Vec<usize>,
}

impl Groups {
    fn read(work: &[Work]) -> Self {
        let preloaded = std::sync::atomic::AtomicUsize::new(0);
        let (texts, payloads): (Vec<_>, Vec<_>) = work.par_iter().map_init(Vec::new, |scratch, item| {
            let text = std::fs::read(&item.input);
            let payload = text.as_ref().ok().map(|text| payload_key(text, scratch));
            let keep = text.as_ref().map_or(true, |bytes| {
                let before = preloaded.fetch_add(bytes.len(), std::sync::atomic::Ordering::Relaxed);
                before + bytes.len() <= PRELOAD_BUDGET
            });
            (std::sync::Mutex::new(keep.then_some(text)), payload)
        }).unzip();
        let groups = duplicate_groups(work, &payloads);
        let sizes = groups.iter().map(|group| payloads[group[0]].map_or(0, |(_, len)| len)).collect();
        Self { texts, groups, sizes }
    }
}

/// Input bytes kept from the grouping read for the decompile pass.
const PRELOAD_BUDGET: usize = 64 << 20;

/// A scheduling fingerprint, never an equality proof. Hash the compact wrapper
/// in one write so comments, whitespace and line boundaries do not split equal
/// computations. STANDARD accepts only canonical base64, so equal decoded bytes
/// have equal compact encodings. Every member still validates/decodes separately
/// before exact-byte memo lookup; invalid wrappers never reuse an artifact.
fn payload_key(text: &[u8], compact: &mut Vec<u8>) -> (u64, usize) {
    use std::hash::Hasher;
    // Most exporters write one already compact line. Borrow it rather than
    // allocating/copying the complete payload merely to hash its bytes.
    let line = text.strip_suffix(b"\r\n")
        .or_else(|| text.strip_suffix(b"\n")).unwrap_or(text);
    let payload = if !line.starts_with(b"--")
        && !line.iter().any(|&byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
    {
        line
    } else {
        compact_wrapper_payload(text, compact);
        compact.as_slice()
    };
    let mut hasher = rustc_hash::FxHasher::default();
    hasher.write(payload);
    (hasher.finish(), payload.len())
}

/// Work indices grouped by identical payload key and module hint, in input
/// order. Unreadable inputs stay alone and fail in their own slot.
fn duplicate_groups(work: &[Work], payloads: &[Option<(u64, usize)>]) -> Vec<Vec<usize>> {
    let mut contexts = rustc_hash::FxHashMap::default();
    let mut groups: Vec<Vec<usize>> = Vec::with_capacity(work.len());
    for (index, (item, payload)) in work.iter().zip(payloads).enumerate() {
        let Some(payload) = payload else {
            groups.push(vec![index]);
            continue;
        };
        let context = (*payload, item.kind == WorkKind::RawBytecode,
            luau_lifter::engine::script_module_hint(&item.rel));
        let group = *contexts.entry(context).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[group].push(index);
    }
    groups
}

/// The kind of a failure in the manifest, and what the decompiler said of it.
fn classify_failure(reason: &str) -> (&'static str, Option<Vec<DecompileDiagnostic>>) {
    let evidence = reason.split_once(" | diagnostics=").and_then(|(_, json)| serde_json::from_str(json).ok());
    let kinds = [("deserialize:", "deserialize"), ("base64:", "base64"), ("panicked:", "panic")];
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
