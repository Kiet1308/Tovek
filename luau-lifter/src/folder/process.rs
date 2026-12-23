//! One saved script: a text file of comment lines that start with `--` and then
//! the bytecode in base64. It is read, decoded, decompiled and written.

use super::{
    cache::Cache,
    publish::{OutputWriter, hex_digest, publish_contained, sha256_hex, write_content_addressed_file, write_fresh},
    work::{VoltExportMetadata, Work, WorkKind},
};
use base64::prelude::*;
use luau_lifter::EngineOptions;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

pub(super) enum Outcome {
    Ok,
    /// Input had no base64 payload (the "Failed to get bytecode" files).
    Skipped,
    Fail(String),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(super) struct GeneratedSourceRecord {
    pub path: String,
    pub byte_len: u64,
    pub sha256: String,
}

#[derive(Clone, Debug)]
pub(super) struct AnalysisUnavailable {
    pub code: &'static str,
    pub message: String,
}

#[derive(Clone, Debug, Serialize)]
pub(super) struct AnalysisManifestEntry {
    pub export_id: String,
    pub script_path: String,
    pub dump_path: String,
    pub source_path: String,
    pub sidecar_path: String,
    pub sidecar_sha256: String,
    pub extraction_kind: &'static str,
    pub bytecode_sha256: String,
    pub source_sha256: String,
    pub bytecode_artifact_id: String,
    pub analysis_id: String,
    pub status: luau_lifter::upvalue_analysis::AnalysisStatus,
    pub function_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volt_export: Option<VoltExportMetadata>,
}

/// Size the global rayon pool once, before the first parallel call, with the
/// decompile stack ([`luau_lifter::DECOMPILE_STACK_BYTES`]). `threads == 0` keeps
/// rayon's default count (= logical CPU count).
pub(super) fn size_pool(threads: usize) {
    if let Err(e) = luau_lifter::configure_thread_pool(threads) {
        eprintln!("warning: could not configure the thread pool ({e}); using the existing pool");
    }
}

fn finish_analysis(
    w: &Work,
    outcome: Outcome,
    entry: Option<AnalysisManifestEntry>,
    source_record: Option<GeneratedSourceRecord>,
) -> (Outcome, Option<AnalysisManifestEntry>, Option<AnalysisUnavailable>, Option<GeneratedSourceRecord>) {
    let unavailable = if matches!(outcome, Outcome::Ok) && entry.is_none() {
        Some(match w.kind {
            WorkKind::SourceFallback => AnalysisUnavailable {
                code: "source_fallback",
                message:
                    "Source fallback was copied cleanly and was not interpreted as bytecode"
                        .to_string(),
            },
            WorkKind::RawBytecode => AnalysisUnavailable {
                code: "bytecode_error",
                message: "Decompiler produced source from a bytecode error payload, but no static upvalue analysis was available".to_string(),
            },
        })
    } else {
        None
    };
    (outcome, entry, unavailable, source_record)
}

/// One script of `validate-folder`: how it went, and its source. One without
/// bytecode leaves no file.
pub(super) fn process_one_capture(
    w: &Work,
    key: u8,
    b64: &mut Vec<u8>,
    options: EngineOptions,
) -> (Outcome, Option<String>) {
    let text = match std::fs::read(&w.input) {
        Ok(text) => text,
        Err(error) => return (Outcome::Fail(format!("read: {error}")), None),
    };
    let (outcome, source, _, _) = decode_preloaded(w, &text, key, b64, false, true, false, options, None, None, None, None);
    (outcome, source)
}

/// The artifact of the previous input of a duplicate group. Identical bytecode
/// with the same module hint, options and decode key decompiles to the same
/// artifact (the invariant the artifact cache key relies on), so later members
/// reuse it instead of decompiling again. Failures are never shared.
#[derive(Default)]
pub(super) struct DuplicateMemo(std::cell::RefCell<Option<(Vec<u8>, luau_lifter::DecompileArtifact)>>);

impl DuplicateMemo {
    pub(super) fn get_or_compute(
        &self,
        bytecode: &[u8],
        on_hit: impl FnOnce(),
        compute: impl FnOnce() -> Result<luau_lifter::DecompileArtifact, String>,
    ) -> Result<luau_lifter::DecompileArtifact, String> {
        if let Some((previous, artifact)) = &*self.0.borrow()
            && previous.as_slice() == bytecode
        {
            on_hit();
            return Ok(artifact.clone());
        }
        let artifact = compute()?;
        *self.0.borrow_mut() = Some((bytecode.to_vec(), artifact.clone()));
        Ok(artifact)
    }
}

/// One script of `decompile-folder`, whose `text` a worker has read.
pub(super) fn process_one_preloaded(
    w: &Work, text: &[u8], key: u8, b64: &mut Vec<u8>, verbose: bool,
    options: impl Into<EngineOptions>, analysis_root: Option<&Path>,
    cache: Option<&Cache>, memo: Option<&DuplicateMemo>,
    writer: Option<&OutputWriter>,
) -> (Outcome, Option<AnalysisManifestEntry>, Option<AnalysisUnavailable>, Option<GeneratedSourceRecord>) {
    let (outcome, _, entry, source_record) = decode_preloaded(
        w, text, key, b64, true, false, verbose, options.into(), analysis_root, cache, memo, writer,
    );
    if analysis_root.is_some() { finish_analysis(w, outcome, entry, source_record) }
    else { (outcome, None, None, None) }
}

/// The base64 of a saved script: all but its comment lines, without any space.
/// A line is a comment only if it starts with the dashes.
pub(super) fn compact_wrapper_payload(text: &[u8], b64: &mut Vec<u8>) {
    b64.clear();
    for line in text.split(|&b| b == b'\n') {
        if !line.starts_with(b"--") {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if line.iter().any(|&b| matches!(b, b' ' | b'\t' | b'\r')) {
                b64.extend(line.iter().copied().filter(|&b| b != b' ' && b != b'\t' && b != b'\r'));
            } else {
                b64.extend_from_slice(line);
            }
        }
    }
}

/// * `write_skipped`: write an empty file for a script without bytecode;
/// * `capture`: give the source back;
/// * `verbose`: tell on stderr of each that went well.
fn decode_preloaded(
    w: &Work,
    text: &[u8],
    key: u8,
    b64: &mut Vec<u8>,
    write_skipped: bool,
    capture: bool,
    verbose: bool,
    options: EngineOptions,
    analysis_root: Option<&Path>,
    cache: Option<&Cache>,
    memo: Option<&DuplicateMemo>,
    writer: Option<&OutputWriter>,
) -> (Outcome, Option<String>, Option<AnalysisManifestEntry>, Option<GeneratedSourceRecord>) {
    // Only an analysis run lists its sources.
    let source_record = |bytes: &[u8]| analysis_root.map(|_| generated_source_record(w, bytes));
    compact_wrapper_payload(text, b64);

    if let Some(metadata) = w.volt_export.as_ref() {
        let declared = metadata
            .payload_size_bytes
            .expect("saved manifest work has payload_size_bytes");
        if declared != b64.len() {
            return (
                Outcome::Fail(format!(
                    "export payload_size_bytes mismatch: declared {declared}, compact wrapper payload is {} bytes",
                    b64.len()
                )),
                None,
                None,
                None,
            );
        }
    }

    let bytecode = match BASE64_STANDARD.decode(b64.as_slice()) {
        Ok(b) => b,
        Err(e) => return (Outcome::Fail(format!("base64: {e}")), None, None, None),
    };
    if let Some(metadata) = w.volt_export.as_ref() {
        let declared = metadata
            .raw_size_bytes
            .expect("saved manifest work has raw_size_bytes");
        if declared != bytecode.len() {
            return (
                Outcome::Fail(format!(
                    "export raw_size_bytes mismatch: declared {declared}, decoded payload is {} bytes",
                    bytecode.len()
                )),
                None,
                None,
                None,
            );
        }
    }
    if bytecode.is_empty() && w.kind == WorkKind::RawBytecode {
        if write_skipped {
            let write_result = if analysis_root.is_some() || w.volt_export.is_some() {
                publish_contained(&w.output_root, &w.output, b"", w.volt_export.is_none())
            } else {
                write_fresh(&w.output, b"")
            };
            if let Err(e) = write_result {
                return (Outcome::Fail(format!("write: {e}")), None, None, None);
            }
        }
        return (
            Outcome::Skipped,
            None,
            None,
            write_skipped.then(|| source_record(b"")).flatten(),
        );
    }

    if w.kind == WorkKind::SourceFallback {
        let write_result = if analysis_root.is_some() || w.volt_export.is_some() {
            publish_contained(
                &w.output_root,
                &w.output,
                &bytecode,
                w.volt_export.is_none(),
            )
        } else {
            write_fresh(&w.output, &bytecode)
        };
        if let Err(error) = write_result {
            return (
                Outcome::Fail(format!("write source fallback: {error}")),
                None,
                None,
                None,
            );
        }
        let captured = capture.then(|| String::from_utf8_lossy(&bytecode).into_owned());
        if verbose {
            eprintln!("ok {} (source fallback)", w.rel);
        }
        return (
            Outcome::Ok,
            captured,
            None,
            source_record(&bytecode),
        );
    }

    let compute = || -> Result<luau_lifter::DecompileArtifact, String> {
        luau_lifter::Request {
            bytecode: &bytecode,
            encode_key: key,
            script_name: Some(&w.rel),
            settings: options,
            analysis: analysis_root.is_some(),
        }.execute().map_err(|error| {
            if analysis_root.is_some() { error.to_string() } else { error.message }
        })
    };
    let cached_compute = || match cache {
        Some(cache) => cache.get_or_compute(&bytecode, key, &w.rel, options, analysis_root.is_some(), compute),
        None => compute(),
    };
    let result = catch_unwind(AssertUnwindSafe(|| match memo {
        Some(memo) => memo.get_or_compute(&bytecode, || {
            if let Some(cache) = cache { cache.record_memory_hit(); }
        }, cached_compute),
        None => cached_compute(),
    }));
    let artifact = match result {
        Ok(Ok(artifact)) => artifact,
        Ok(Err(reason)) => return (Outcome::Fail(reason), None, None, None),
        Err(payload) => return (Outcome::Fail(panic_message(payload)), None, None, None),
    };
    let luau_lifter::DecompileArtifact { source, upvalue_analysis } = artifact;

    // The file ends with a newline, as what the mode for one file prints.
    let (mut source_bytes, captured) = if capture {
        (source.as_bytes().to_vec(), Some(source))
    } else {
        (source.into_bytes(), None)
    };
    source_bytes.push(b'\n');
    let record = source_record(&source_bytes);
    let write_result = if analysis_root.is_some() || w.volt_export.is_some() {
        publish_contained(
            &w.output_root,
            &w.output,
            &source_bytes,
            w.volt_export.is_none(),
        )
    } else if let Some(writer) = writer {
        writer.write(&w.output, std::mem::take(&mut source_bytes))
    } else {
        write_fresh(&w.output, &source_bytes)
    };
    if let Err(e) = write_result {
        return (Outcome::Fail(format!("write: {e}")), None, None, None);
    }

    let analysis_entry = match (analysis_root, upvalue_analysis) {
        (Some(analysis_root), Some(analysis)) => {
            match write_analysis_sidecar(
                analysis_root,
                w,
                key,
                options,
                &bytecode,
                &source_bytes,
                &analysis,
            ) {
                Ok(entry) => Some(entry),
                Err(error) => {
                    return (
                        Outcome::Fail(format!("analysis sidecar: {error}")),
                        None,
                        None,
                        record,
                    );
                }
            }
        }
        _ => None,
    };
    if verbose {
        eprintln!("ok {}", w.rel);
    }
    (
        Outcome::Ok,
        captured,
        analysis_entry,
        record,
    )
}

fn generated_source_record(work: &Work, bytes: &[u8]) -> GeneratedSourceRecord {
    GeneratedSourceRecord {
        path: work.source_rel.clone(),
        byte_len: bytes.len() as u64,
        sha256: sha256_hex(bytes),
    }
}

#[derive(Serialize)]
struct ScriptSidecar<'a> {
    export_id: &'a str,
    bytecode_artifact_id: &'a str,
    analysis_id: &'a str,
    script_path: &'a str,
    dump_path: &'a str,
    source_path: &'a str,
    extraction_kind: &'static str,
    bytecode_sha256: &'a str,
    source_sha256: &'a str,
    tovek_version: &'static str,
    decompile_option_bits: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    volt_export: Option<&'a VoltExportMetadata>,
    #[serde(flatten)]
    analysis: &'a luau_lifter::upvalue_analysis::ScriptUpvalueAnalysis,
}

fn write_analysis_sidecar(
    analysis_root: &Path,
    work: &Work,
    key: u8,
    options: EngineOptions,
    bytecode: &[u8],
    source_bytes: &[u8],
    analysis: &luau_lifter::upvalue_analysis::ScriptUpvalueAnalysis,
) -> Result<AnalysisManifestEntry, String> {
    // The contained writer keeps the sidecar inside the root; the run checked
    // the root itself once.
    let scripts_root = analysis_root.join("scripts");
    let export_id = work
        .volt_export
        .as_ref()
        .map(|metadata| metadata.export_id.clone())
        .unwrap_or_else(|| sha256_hex(work.rel.as_bytes()));
    let bytecode_sha256 = sha256_hex(bytecode);
    let source_sha256 = sha256_hex(source_bytes);
    let mut artifact_hasher = Sha256::new();
    artifact_hasher.update(bytecode);
    artifact_hasher.update([key, analysis.bytecode_version]);
    let bytecode_artifact_id = format!("sha256:{}", hex_digest(artifact_hasher.finalize()));
    let mut analysis_hasher = Sha256::new();
    analysis_hasher.update(bytecode_artifact_id.as_bytes());
    analysis_hasher.update(env!("CARGO_PKG_VERSION").as_bytes());
    analysis_hasher.update(analysis.schema_version.to_le_bytes());
    analysis_hasher.update(options.bits().to_le_bytes());
    let analysis_id = format!("sha256:{}", hex_digest(analysis_hasher.finalize()));
    let sidecar = ScriptSidecar {
        export_id: &export_id,
        bytecode_artifact_id: &bytecode_artifact_id,
        analysis_id: &analysis_id,
        script_path: work
            .volt_export
            .as_ref()
            .and_then(|metadata| metadata.full_name.as_deref())
            .unwrap_or(&work.rel),
        dump_path: &work.rel,
        source_path: &work.source_rel,
        extraction_kind: "raw_bytecode",
        bytecode_sha256: &bytecode_sha256,
        source_sha256: &source_sha256,
        tovek_version: env!("CARGO_PKG_VERSION"),
        decompile_option_bits: options.bits(),
        volt_export: work.volt_export.as_ref(),
        analysis,
    };
    let mut json = serde_json::to_vec(&sidecar).map_err(|error| error.to_string())?;
    json.push(b'\n');
    let sidecar_sha256 = sha256_hex(&json);
    let sidecar_rel = format!(".tovek-analysis/scripts/{sidecar_sha256}.json");
    let sidecar_path = scripts_root.join(format!("{sidecar_sha256}.json"));
    let output_root = analysis_root.parent().ok_or_else(|| {
        format!(
            "analysis root {} has no output-root parent",
            analysis_root.display()
        )
    })?;
    write_content_addressed_file(output_root, &sidecar_path, &json, &sidecar_sha256)?;

    Ok(AnalysisManifestEntry {
        export_id,
        script_path: work
            .volt_export
            .as_ref()
            .and_then(|metadata| metadata.full_name.clone())
            .unwrap_or_else(|| work.rel.clone()),
        dump_path: work.rel.clone(),
        source_path: work.source_rel.clone(),
        sidecar_path: sidecar_rel,
        sidecar_sha256,
        extraction_kind: "raw_bytecode",
        bytecode_sha256,
        source_sha256,
        bytecode_artifact_id,
        analysis_id,
        status: analysis.status,
        function_count: analysis.functions.len(),
        volt_export: work.volt_export.clone(),
    })
}

/// Extract a human-readable message from a caught panic payload.
pub(super) fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    match payload.downcast::<String>() {
        Ok(s) => format!("panicked: {s}"),
        Err(p) => match p.downcast::<&'static str>() {
            Ok(s) => format!("panicked: {s}"),
            Err(_) => "panicked: <non-string payload>".to_string(),
        },
    }
}
