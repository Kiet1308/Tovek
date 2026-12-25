//! What there is to do in a folder: its scripts by their files, or by the
//! manifest of the Volt exporter, which is not trusted, and where each goes.

#[cfg(test)]
pub(super) mod tests;

use super::{publish::sha256_hex, threads::{FILES, everywhere}};
use crate::saved::ENDINGS;
use rayon::prelude::*;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const MAX_EXPORT_MANIFEST_BYTES: u64 = 64 * 1024 * 1024;

const MAX_EXPORT_MANIFEST_SCRIPTS: usize = 100_000;

/// One unit of work, fully resolved up front so the parallel closure never
/// touches `strip_prefix`/path math (and never allocates the output path twice).
pub(super) struct Work {
    pub input: PathBuf,
    pub output: PathBuf,
    /// Trusted output root used to keep every manifest-backed publication
    /// handle-relative and contained even if a parent path is attacked. Export
    /// manifest work always stores the canonical root.
    pub output_root: PathBuf,
    /// Path relative to SRC, forward-slashed, with its extension.
    pub rel: String,
    /// Path relative to OUT, using the selected output extension.
    pub source_rel: String,
    pub kind: WorkKind,
    /// In a box, since most scripts have none and there may be many.
    pub volt_export: Option<Box<VoltExportMetadata>>,
    /// The number of the game it is of: see [`super::games`].
    pub game: usize,
}

impl Work {
    /// What the script is called: a name is read off this path, and that knows
    /// the endings of sources only.
    pub fn script(&self) -> &str {
        match self.rel.rsplit_once('.') {
            Some((name, ending)) if self.volt_export.is_none() && !ending.eq_ignore_ascii_case("lua") => name,
            _ => &self.rel,
        }
    }
}

struct ManifestWorkCandidate {
    work: Work,
    canonical_output_key: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum WorkKind {
    RawBytecode,
    SourceFallback,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct VoltPathSegment {
    pub name: String,
    pub class_name: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct VoltExportMetadata {
    pub export_id: String,
    pub ordinal_one_based: usize,
    pub name: String,
    pub class_name: String,
    pub full_name: Option<String>,
    pub path_segments: Vec<VoltPathSegment>,
    pub dump_path: Option<String>,
    pub dump_relative_path: Option<String>,
    pub legacy_candidate_dump_relative_path: Option<String>,
    pub path_collision_resolved: bool,
    pub non_ascii_path_uniquified: bool,
    pub extraction_kind: String,
    pub is_bytecode: bool,
    pub bytecode_analysis_eligible: bool,
    pub payload_encoding: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_size_bytes: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_size_bytes: Option<usize>,
    #[serde(default)]
    pub diagnostics: Vec<serde_json::Value>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Clone, Debug)]
pub(super) struct ExportManifestDiagnostic {
    pub export_id: Option<String>,
    pub script_path: String,
    pub code: &'static str,
    pub message: String,
}

#[derive(Clone, Debug, Default)]
pub(super) struct ExportManifestInventory {
    pub total_scripts: usize,
    pub failed_scripts: usize,
    pub manifest_issue_count: usize,
    pub manifest_sha256: Option<String>,
    pub manifest_schema: Option<String>,
    pub manifest_schema_version: Option<u32>,
    pub manifest_status: Option<String>,
    pub declared_counts: Option<VoltExportCounts>,
    pub diagnostics: Vec<ExportManifestDiagnostic>,
}

/// An input the folder walk cannot turn into work: an entry it could not read,
/// whose subtree is then never searched, or one of several inputs that would
/// write the same output, where the last write would silently win. Each is a
/// failure, so a run that misses an input never reports success.
#[derive(Debug)]
pub(super) struct DiscoveryFailure {
    /// Path relative to SRC, forward-slashed.
    pub rel: String,
    pub code: &'static str,
    pub message: String,
}

fn source_root(src: &Path) -> Result<PathBuf, i32> {
    match std::fs::canonicalize(src) {
        Ok(path) if path.is_dir() => return Ok(path),
        Ok(_) => eprintln!("error: SRC {} is no folder", src.display()),
        Err(error) => eprintln!("error: cannot access SRC {}: {error}", src.display()),
    }
    Err(2)
}

/// `path` without links, mapped drives and short names, as far as it is there. The
/// user may name the output folder in any of these ways; what is written later
/// goes by the folder it was at the start.
fn resolved(path: &Path) -> std::io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    let there = path.ancestors().find_map(|at| Some((at, std::fs::canonicalize(at).ok()?)));
    Ok(match there {
        Some((at, found)) => path.strip_prefix(at).into_iter().flatten().fold(found, |at, name| at.join(name)),
        None => path,
    })
}

/// The first output that is one of the inputs: a run would destroy it. Only
/// folders inside each other can have one.
pub(super) fn overwritten<'a>(src_root: &Path, out_root: &Path, work: &'a [Work]) -> Option<&'a Path> {
    let out_root = std::fs::canonicalize(out_root).ok()?;
    if !out_root.starts_with(src_root) && !src_root.starts_with(&out_root) {
        return None;
    }
    let inputs: HashSet<&Path> = work.iter().map(|item| item.input.as_path()).collect();
    let destroys = |item: &&Work| std::fs::canonicalize(&item.output).is_ok_and(|output| inputs.contains(output.as_path()));
    work.iter().find(destroys).map(|item| item.output.as_path())
}

/// Discover every file under SRC that may be a script (recursive, sorted),
/// resolve the SRC/OUT roots, and build the fully-resolved [`Work`] list, with
/// the inputs it could not include. An error is the exit code of the process.
pub(super) fn build_work(src: &Path, out: &Path) -> Result<(PathBuf, PathBuf, Vec<Work>, Vec<DiscoveryFailure>), i32> {
    build_work_with_extension(src, out, "luau")
}

pub(super) fn build_work_with_extension(
    src: &Path,
    out: &Path,
    output_extension: &str,
) -> Result<(PathBuf, PathBuf, Vec<Work>, Vec<DiscoveryFailure>), i32> {
    let src_root = source_root(src)?;
    let out_root = match resolved(out) {
        Ok(p) if p.is_file() => {
            eprintln!("error: OUT {} is a file", out.display());
            return Err(2);
        }
        Ok(p) => p,
        Err(e) => {
            eprintln!("error: invalid OUT {}: {e}", out.display());
            return Err(2);
        }
    };

    let name = |path: &Path| path.to_string_lossy().replace('\\', "/");
    let (files, unread) = scripts_below(&src_root);
    let mut failures = unread
        .into_iter()
        .map(|(path, error)| DiscoveryFailure {
            rel: Some(name(&path)).filter(|rel| !rel.is_empty()).unwrap_or_else(|| ".".to_string()),
            code: "unreadable_source_path",
            message: format!("cannot read: {error}"),
        })
        .collect::<Vec<_>>();

    let work: Vec<Work> = FILES.install(|| files
        .into_par_iter()
        .map(|rel_path| {
            let source_rel_path = rel_path.with_extension(output_extension);
            Work {
                input: src_root.join(&rel_path),
                output: out_root.join(&source_rel_path),
                output_root: out_root.clone(),
                rel: name(&rel_path),
                source_rel: name(&source_rel_path),
                kind: WorkKind::RawBytecode,
                volt_export: None,
                game: 0,
            }
        })
        .collect());
    let work = reject_shared_outputs(work, &mut failures);
    failures.sort_by(|left, right| left.rel.cmp(&right.rel));

    Ok((src_root, out_root, work, failures))
}

/// The files below `root` that may be scripts, as paths from there and in their
/// order, and what could not be read. No link is followed.
fn scripts_below(root: &Path) -> (Vec<PathBuf>, Vec<(PathBuf, std::io::Error)>) {
    let found = Mutex::new((Vec::new(), Vec::new()));
    everywhere(PathBuf::new(), |folder| {
        let (mut files, mut folders, mut unread) = (Vec::new(), Vec::new(), Vec::new());
        let entries = std::fs::read_dir(root.join(&folder)).map_err(|error| unread.push((folder.clone(), error)));
        for entry in entries.into_iter().flatten() {
            match entry.and_then(|entry| Ok((entry.file_type()?, folder.join(entry.file_name())))) {
                Ok((kind, path)) if kind.is_dir() => folders.push(path),
                Ok((kind, path)) => {
                    if kind.is_file() && path.extension().is_some_and(|x| ENDINGS.iter().any(|ending| x.eq_ignore_ascii_case(ending))) {
                        files.push(path);
                    }
                }
                Err(error) => unread.push((folder.clone(), error)),
            }
        }
        let mut found = found.lock().unwrap();
        found.0.append(&mut files);
        found.1.append(&mut unread);
        folders
    });
    let (mut files, unread) = found.into_inner().unwrap();
    FILES.install(|| files.par_sort_unstable());
    (files, unread)
}

/// Take out every input whose output another input also writes: `A.lua` and
/// `A.luac` both become `A.luau`, and where the file system ignores case
/// (Windows, macOS) so do `Main.lua` and `main.lua`. Keeping either would make
/// the result depend on which write lands last, so all of them fail.
fn reject_shared_outputs(work: Vec<Work>, failures: &mut Vec<DiscoveryFailure>) -> Vec<Work> {
    let destination = |work: &Work| {
        if cfg!(any(windows, target_os = "macos")) { work.source_rel.to_lowercase() } else { work.source_rel.clone() }
    };
    let mut outputs: Vec<_> = work.par_iter().enumerate().map(|(index, item)| (destination(item), index)).collect();
    outputs.par_sort_unstable();
    let mut shared = HashSet::new();
    for same in outputs.chunk_by(|left, right| left.0 == right.0).filter(|same| same.len() > 1) {
        for &(_, index) in same {
            let others: Vec<_> = same.iter().filter(|other| other.1 != index).map(|other| work[other.1].rel.as_str()).collect();
            failures.push(DiscoveryFailure {
                rel: work[index].rel.clone(),
                code: "colliding_output_path",
                message: format!("output {} is also written by {}", work[index].source_rel, others.join(", ")),
            });
            shared.insert(index);
        }
    }
    if shared.is_empty() {
        return work;
    }
    work.into_iter().enumerate().filter(|(index, _)| !shared.contains(index)).map(|(_, item)| item).collect()
}

#[derive(Deserialize)]
struct VoltExportManifest {
    schema: String,
    schema_version: u32,
    status: String,
    payload_encoding: String,
    counts: VoltExportCounts,
    #[serde(deserialize_with = "deserialize_bounded_manifest_scripts")]
    scripts: Vec<serde_json::Value>,
}

fn deserialize_bounded_manifest_scripts<'de, D>(
    deserializer: D,
) -> Result<Vec<serde_json::Value>, D::Error>
where
    D: Deserializer<'de>,
{
    struct BoundedScriptsVisitor;

    impl<'de> serde::de::Visitor<'de> for BoundedScriptsVisitor {
        type Value = Vec<serde_json::Value>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(
                formatter,
                "at most {MAX_EXPORT_MANIFEST_SCRIPTS} exporter script entries"
            )
        }

        fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
        where
            A: serde::de::SeqAccess<'de>,
        {
            if sequence
                .size_hint()
                .is_some_and(|size| size > MAX_EXPORT_MANIFEST_SCRIPTS)
            {
                return Err(serde::de::Error::custom(format!(
                    "export manifest contains more than {MAX_EXPORT_MANIFEST_SCRIPTS} scripts"
                )));
            }
            let mut scripts = Vec::with_capacity(
                sequence
                    .size_hint()
                    .unwrap_or(0)
                    .min(MAX_EXPORT_MANIFEST_SCRIPTS),
            );
            while let Some(script) = sequence.next_element()? {
                if scripts.len() == MAX_EXPORT_MANIFEST_SCRIPTS {
                    return Err(serde::de::Error::custom(format!(
                        "export manifest contains more than {MAX_EXPORT_MANIFEST_SCRIPTS} scripts"
                    )));
                }
                scripts.push(script);
            }
            Ok(scripts)
        }
    }

    deserializer.deserialize_seq(BoundedScriptsVisitor)
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct VoltExportCounts {
    pub discovered: usize,
    pub saved: usize,
    pub failed: usize,
    pub raw_bytecode: usize,
    pub source_fallback: usize,
    pub extraction_failure: usize,
}

pub(super) fn build_work_from_export_manifest(
    src: &Path,
    out: &Path,
    output_extension: &str,
    manifest_path: &Path,
) -> Result<(PathBuf, PathBuf, Vec<Work>, ExportManifestInventory), i32> {
    let src_root = source_root(src)?;
    if let Err(error) = std::fs::create_dir_all(out) {
        eprintln!("error: cannot create OUT {}: {error}", out.display());
        return Err(2);
    }
    let out_root = match std::fs::canonicalize(out) {
        Ok(path) => path,
        Err(error) => {
            eprintln!("error: invalid OUT {}: {error}", out.display());
            return Err(2);
        }
    };
    let bytes = match read_bounded_export_manifest(manifest_path) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!(
                "error: read export manifest {}: {error}",
                manifest_path.display()
            );
            return Err(2);
        }
    };
    let manifest: VoltExportManifest = match serde_json::from_slice(&bytes) {
        Ok(manifest) => manifest,
        Err(error) => {
            eprintln!(
                "error: parse export manifest {}: {error}",
                manifest_path.display()
            );
            return Err(2);
        }
    };

    if manifest.schema != "volt-decompile-export-manifest" {
        eprintln!(
            "error: unsupported export manifest schema: {}",
            manifest.schema
        );
        return Err(2);
    }
    if manifest.schema_version != 1 {
        eprintln!(
            "error: unsupported export manifest schema version: {}",
            manifest.schema_version
        );
        return Err(2);
    }
    if manifest.payload_encoding != "base64" {
        eprintln!(
            "error: unsupported export manifest payload_encoding: {} (expected base64)",
            manifest.payload_encoding
        );
        return Err(2);
    }
    if !matches!(manifest.status.as_str(), "complete" | "partial" | "failed") {
        eprintln!(
            "error: unsupported export manifest status: {}",
            manifest.status
        );
        return Err(2);
    }
    if [
        manifest.counts.discovered,
        manifest.counts.saved,
        manifest.counts.failed,
        manifest.counts.raw_bytecode,
        manifest.counts.source_fallback,
        manifest.counts.extraction_failure,
    ]
    .into_iter()
    .any(|count| count > MAX_EXPORT_MANIFEST_SCRIPTS)
    {
        eprintln!(
            "error: export manifest declared count exceeds limit of {MAX_EXPORT_MANIFEST_SCRIPTS}"
        );
        return Err(2);
    }

    let mut inventory = ExportManifestInventory {
        total_scripts: manifest.scripts.len(),
        manifest_sha256: Some(sha256_hex(&bytes)),
        manifest_schema: Some(manifest.schema.clone()),
        manifest_schema_version: Some(manifest.schema_version),
        manifest_status: Some(manifest.status.clone()),
        declared_counts: Some(manifest.counts.clone()),
        ..ExportManifestInventory::default()
    };
    validate_declared_counts(&manifest, &mut inventory);

    // Duplicate IDs are a property of the raw exporter inventory, not only of
    // entries that survive schema/status/path validation. Reject every member
    // of a duplicate set so a failed or malformed entry cannot leave another
    // entry with an ambiguously queryable export_id.
    let mut raw_export_id_counts: HashMap<String, usize> = HashMap::new();
    for raw_script in &manifest.scripts {
        if let Some(export_id) = raw_script
            .get("export_id")
            .and_then(serde_json::Value::as_str)
        {
            *raw_export_id_counts
                .entry(export_id.to_string())
                .or_default() += 1;
        }
    }

    let mut candidates = Vec::new();
    for (index, raw_script) in manifest.scripts.into_iter().enumerate() {
        let fallback_id = raw_script
            .get("export_id")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("manifest-entry-{:06}", index + 1));
        if raw_export_id_counts.get(&fallback_id).copied().unwrap_or(0) > 1 {
            let diagnostic_path = raw_script
                .get("dump_relative_path")
                .and_then(serde_json::Value::as_str)
                .or_else(|| {
                    raw_script
                        .get("full_name")
                        .and_then(serde_json::Value::as_str)
                })
                .unwrap_or(&fallback_id)
                .to_string();
            inventory.failed_scripts += 1;
            inventory.diagnostics.push(ExportManifestDiagnostic {
                export_id: Some(fallback_id.clone()),
                script_path: diagnostic_path,
                code: "duplicate_export_id",
                message: format!("Duplicate Volt export_id {fallback_id:?}"),
            });
            continue;
        }
        let script: VoltExportMetadata = match serde_json::from_value(raw_script) {
            Ok(script) => script,
            Err(error) => {
                inventory.failed_scripts += 1;
                inventory.diagnostics.push(ExportManifestDiagnostic {
                    export_id: Some(fallback_id.clone()),
                    script_path: fallback_id,
                    code: "malformed_export_entry",
                    message: error.to_string(),
                });
                continue;
            }
        };
        let diagnostic_path = script.dump_relative_path.clone().unwrap_or_else(|| {
            script
                .full_name
                .clone()
                .unwrap_or_else(|| script.export_id.clone())
        });
        if !matches!(script.status.as_str(), "saved" | "failed") {
            reject_script(
                &mut inventory,
                &script,
                "invalid_export_entry_status",
                format!("Unsupported Volt export entry status {:?}", script.status),
            );
            continue;
        }
        if script.status == "failed" {
            inventory.failed_scripts += 1;
            inventory.diagnostics.push(ExportManifestDiagnostic {
                export_id: Some(script.export_id.clone()),
                script_path: diagnostic_path,
                code: "exporter_entry_not_saved",
                message: format!(
                    "Volt exporter reported status {:?} with extraction_kind {:?}",
                    script.status, script.extraction_kind
                ),
            });
            continue;
        }
        if script.payload_encoding != "base64" {
            reject_script(
                &mut inventory,
                &script,
                "unsupported_entry_payload_encoding",
                format!(
                    "Entry payload_encoding {:?} does not match the supported manifest encoding base64",
                    script.payload_encoding
                ),
            );
            continue;
        }
        let kind = match script.extraction_kind.as_str() {
            "raw_bytecode" if script.bytecode_analysis_eligible && script.is_bytecode => {
                WorkKind::RawBytecode
            }
            "source_fallback" if !script.bytecode_analysis_eligible && !script.is_bytecode => {
                WorkKind::SourceFallback
            }
            _ => {
                reject_script(
                    &mut inventory,
                    &script,
                    "inconsistent_extraction_metadata",
                    format!(
                        "Saved entry has inconsistent extraction_kind/is_bytecode/bytecode_analysis_eligible metadata ({:?}, {}, {})",
                        script.extraction_kind,
                        script.is_bytecode,
                        script.bytecode_analysis_eligible
                    ),
                );
                continue;
            }
        };
        if script.raw_size_bytes.is_none() || script.payload_size_bytes.is_none() {
            reject_script(
                &mut inventory,
                &script,
                "missing_export_size_metadata",
                "Saved export entry must declare raw_size_bytes and payload_size_bytes".to_string(),
            );
            continue;
        }
        let Some(relative) = script.dump_relative_path.clone() else {
            reject_script(
                &mut inventory,
                &script,
                "missing_dump_relative_path",
                "Saved export entry has no dump_relative_path".to_string(),
            );
            continue;
        };
        let relative_path = Path::new(&relative);
        if !is_safe_relative_path(relative_path) {
            reject_script(
                &mut inventory,
                &script,
                "unsafe_dump_relative_path",
                format!(
                    "dump_relative_path is absolute, empty, contains non-normal components, or uses colon/Windows alternate-stream syntax: {relative:?}"
                ),
            );
            continue;
        }
        let unresolved_input = src_root.join(relative_path);
        let input = match std::fs::canonicalize(&unresolved_input) {
            Ok(input) if input.starts_with(&src_root) && input.is_file() => input,
            Ok(input) => {
                reject_script(
                    &mut inventory,
                    &script,
                    "dump_path_escaped_source_root",
                    format!(
                        "Canonical dump path {} is not a file contained by source root {}",
                        input.display(),
                        src_root.display()
                    ),
                );
                continue;
            }
            Err(error) => {
                reject_script(
                    &mut inventory,
                    &script,
                    "missing_dump_file",
                    format!(
                        "Cannot resolve dump file {}: {error}",
                        unresolved_input.display()
                    ),
                );
                continue;
            }
        };
        let source_rel_path = relative_path.with_extension(output_extension);
        let output = out_root.join(&source_rel_path);
        if let Err(message) = validate_existing_output_chain(&out_root, &output) {
            reject_script(&mut inventory, &script, "unsafe_output_parent", message);
            continue;
        }
        match std::fs::symlink_metadata(&output) {
            Ok(_) => {
                reject_script(
                    &mut inventory,
                    &script,
                    "preexisting_output_destination",
                    format!(
                        "Refusing to replace pre-existing export destination {}. Volt must remove only a previously owned, unchanged source before invoking Tovek",
                        output.display()
                    ),
                );
                continue;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                reject_script(
                    &mut inventory,
                    &script,
                    "unsafe_output_parent",
                    format!(
                        "Cannot inspect output destination {}: {error}",
                        output.display()
                    ),
                );
                continue;
            }
        }
        let canonical_output_key = match canonical_output_identity_key(&out_root, &output) {
            Ok(key) => key,
            Err(message) => {
                reject_script(&mut inventory, &script, "unsafe_output_parent", message);
                continue;
            }
        };
        candidates.push(ManifestWorkCandidate {
            work: Work {
                input,
                output,
                output_root: out_root.clone(),
                rel: relative.replace('\\', "/"),
                source_rel: source_rel_path.to_string_lossy().replace('\\', "/"),
                kind,
                volt_export: Some(Box::new(script)),
                game: 0,
            },
            canonical_output_key,
        });
    }

    let mut output_paths: HashMap<String, usize> = HashMap::new();
    let mut canonical_output_paths: HashMap<String, usize> = HashMap::new();
    for candidate in &candidates {
        *output_paths
            .entry(candidate.work.source_rel.to_lowercase())
            .or_default() += 1;
        *canonical_output_paths
            .entry(candidate.canonical_output_key.clone())
            .or_default() += 1;
    }
    let mut work = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        let metadata = candidate
            .work
            .volt_export
            .as_ref()
            .expect("manifest work has metadata");
        let colliding_output = output_paths[&candidate.work.source_rel.to_lowercase()] > 1;
        if colliding_output {
            reject_script(
                &mut inventory,
                metadata,
                "case_colliding_output_path",
                format!(
                    "Output path {:?} collides case-insensitively",
                    candidate.work.source_rel
                ),
            );
        } else if canonical_output_paths[&candidate.canonical_output_key] > 1 {
            reject_script(
                &mut inventory,
                metadata,
                "canonical_output_path_alias",
                format!(
                    "Output path {:?} resolves to the same destination as another export entry",
                    candidate.work.source_rel
                ),
            );
        } else {
            work.push(candidate.work);
        }
    }
    work.sort_by(|left, right| left.rel.cmp(&right.rel));
    inventory.diagnostics.sort_by(|left, right| {
        left.script_path
            .cmp(&right.script_path)
            .then_with(|| left.code.cmp(right.code))
            .then_with(|| left.export_id.cmp(&right.export_id))
    });
    Ok((src_root, out_root, work, inventory))
}

fn read_bounded_export_manifest(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    let declared_len = file.metadata()?.len();
    if declared_len > MAX_EXPORT_MANIFEST_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "export manifest is {declared_len} bytes; limit is {MAX_EXPORT_MANIFEST_BYTES} bytes"
            ),
        ));
    }
    let capacity = usize::try_from(declared_len).unwrap_or(usize::MAX);
    let mut bytes = Vec::with_capacity(capacity);
    std::io::Read::by_ref(&mut file)
        .take(MAX_EXPORT_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_EXPORT_MANIFEST_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "export manifest grew beyond the {MAX_EXPORT_MANIFEST_BYTES}-byte limit while reading"
            ),
        ));
    }
    Ok(bytes)
}

fn reject_script(
    inventory: &mut ExportManifestInventory,
    script: &VoltExportMetadata,
    code: &'static str,
    message: String,
) {
    inventory.failed_scripts += 1;
    inventory.diagnostics.push(ExportManifestDiagnostic {
        export_id: Some(script.export_id.clone()),
        script_path: script.dump_relative_path.clone().unwrap_or_else(|| {
            script
                .full_name
                .clone()
                .unwrap_or_else(|| script.export_id.clone())
        }),
        code,
        message,
    });
}

fn validate_declared_counts(
    manifest: &VoltExportManifest,
    inventory: &mut ExportManifestInventory,
) {
    let actual_saved = manifest
        .scripts
        .iter()
        .filter(|entry| entry.get("status").and_then(serde_json::Value::as_str) == Some("saved"))
        .count();
    let actual_failed = manifest.scripts.len().saturating_sub(actual_saved);
    let actual_raw = manifest
        .scripts
        .iter()
        .filter(|entry| {
            entry
                .get("extraction_kind")
                .and_then(serde_json::Value::as_str)
                == Some("raw_bytecode")
        })
        .count();
    let actual_fallback = manifest
        .scripts
        .iter()
        .filter(|entry| {
            entry
                .get("extraction_kind")
                .and_then(serde_json::Value::as_str)
                == Some("source_fallback")
        })
        .count();
    let actual_extraction_failure = manifest.scripts.len() - actual_raw - actual_fallback;
    let actual = VoltExportCounts {
        discovered: manifest.scripts.len(),
        saved: actual_saved,
        failed: actual_failed,
        raw_bytecode: actual_raw,
        source_fallback: actual_fallback,
        extraction_failure: actual_extraction_failure,
    };
    if manifest.counts.discovered != actual.discovered
        || manifest.counts.saved != actual.saved
        || manifest.counts.failed != actual.failed
        || manifest.counts.raw_bytecode != actual.raw_bytecode
        || manifest.counts.source_fallback != actual.source_fallback
        || manifest.counts.extraction_failure != actual.extraction_failure
    {
        inventory.manifest_issue_count += 1;
        inventory.diagnostics.push(ExportManifestDiagnostic {
            export_id: None,
            script_path: "<export-manifest>".to_string(),
            code: "manifest_count_mismatch",
            message: format!(
                "Declared counts {:?} do not match actual counts {:?}",
                manifest.counts, actual
            ),
        });
    }
    let expected_status = if actual.failed == 0 {
        "complete"
    } else if actual.saved > 0 {
        "partial"
    } else {
        "failed"
    };
    if manifest.status != expected_status {
        inventory.manifest_issue_count += 1;
        inventory.diagnostics.push(ExportManifestDiagnostic {
            export_id: None,
            script_path: "<export-manifest>".to_string(),
            code: "manifest_status_mismatch",
            message: format!(
                "Declared status {:?} does not match entry status counts; expected {expected_status:?}",
                manifest.status
            ),
        });
    }
}

fn is_safe_relative_path(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && !path.is_absolute()
        && path.components().all(|component| match component {
            std::path::Component::Normal(part) => !part.as_encoded_bytes().contains(&b':'),
            _ => false,
        })
}

pub(super) fn validate_existing_output_chain(out_root: &Path, output: &Path) -> Result<(), String> {
    let relative = output.strip_prefix(out_root).map_err(|_| {
        format!(
            "Output {} is outside {}",
            output.display(),
            out_root.display()
        )
    })?;
    let mut current = out_root.to_path_buf();
    for component in relative.components() {
        current.push(component.as_os_str());
        match std::fs::symlink_metadata(&current) {
            Ok(_) => {
                let canonical = std::fs::canonicalize(&current).map_err(|error| {
                    format!(
                        "Cannot resolve existing output path {}: {error}",
                        current.display()
                    )
                })?;
                if !canonical.starts_with(out_root) {
                    return Err(format!(
                        "Existing output path {} resolves outside output root {}",
                        current.display(),
                        out_root.display()
                    ));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(error) => {
                return Err(format!(
                    "Cannot inspect output path {}: {error}",
                    current.display()
                ));
            }
        }
    }
    Ok(())
}

fn canonical_output_identity_key(out_root: &Path, output: &Path) -> Result<String, String> {
    let relative = output.strip_prefix(out_root).map_err(|_| {
        format!(
            "Output {} is outside {}",
            output.display(),
            out_root.display()
        )
    })?;
    let mut resolved = out_root.to_path_buf();
    let components = relative.components().collect::<Vec<_>>();
    for (index, component) in components.iter().enumerate() {
        let candidate = resolved.join(component.as_os_str());
        match std::fs::symlink_metadata(&candidate) {
            Ok(_) => {
                resolved = std::fs::canonicalize(&candidate).map_err(|error| {
                    format!(
                        "Cannot resolve existing output path {}: {error}",
                        candidate.display()
                    )
                })?;
                if !resolved.starts_with(out_root) {
                    return Err(format!(
                        "Existing output path {} resolves outside output root {}",
                        candidate.display(),
                        out_root.display()
                    ));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                for unresolved in &components[index..] {
                    resolved.push(unresolved.as_os_str());
                }
                break;
            }
            Err(error) => {
                return Err(format!(
                    "Cannot inspect output path {}: {error}",
                    candidate.display()
                ));
            }
        }
    }
    let key = resolved.to_string_lossy().into_owned();
    #[cfg(windows)]
    let key = key.to_lowercase();
    Ok(key)
}
