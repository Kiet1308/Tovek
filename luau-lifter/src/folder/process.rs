//! One saved script: it is read, decoded, decompiled and written.

use super::{
    cache::Cache,
    publish::{OutputWriter, hex_digest, publish_contained, sha256_hex, write_content_addressed_file, write_fresh},
    work::{VoltExportMetadata, Work, WorkKind},
};
use crate::saved;
use base64::prelude::*;
use luau_lifter::{
    DecompileArtifact, EngineOptions, Request,
    engine::{Game, Told},
    upvalue_analysis::ScriptUpvalueAnalysis,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::{Mutex, atomic::{AtomicUsize, Ordering}};

/// What is the same for every script of a run.
pub(super) struct Run<'a> {
    pub key: u8,
    /// How many scripts were read with another one.
    pub keys: Mutex<BTreeMap<u8, usize>>,
    pub options: EngineOptions,
    /// The lines for stderr of the scripts that went well, if they are wanted.
    pub verbose: Option<Mutex<String>>,
    /// Where the analysis of each script goes, if it is asked for.
    pub analysis: Option<&'a Path>,
    pub cache: Option<&'a Cache>,
    /// What the scripts of each game tell each other, if they do.
    pub games: Option<&'a [Among]>,
    /// How many scripts others of the game gave names to.
    pub helped: AtomicUsize,
}

/// The scripts of one game.
pub(super) struct Among {
    pub game: Game,
    /// What they tell, as a hash, if a cache asks.
    pub hash: Option<String>,
}

impl Run<'_> {
    /// Tells of a script that went well, a page at a time: a console takes a
    /// third of a millisecond to print, however little.
    fn tell(&self, line: std::fmt::Arguments<'_>) {
        if let Some(lines) = &self.verbose {
            let mut lines = lines.lock().unwrap();
            lines.write_fmt(line).expect("a String takes everything");
            if lines.len() > 4096 {
                print(&std::mem::take(&mut *lines));
            }
        }
    }

    /// The scripts that needed another key than the one given, for the end.
    pub fn other_keys(&self) -> String {
        let keys = self.keys.lock().unwrap();
        keys.iter().map(|(&key, count)| format!("Scripts {}: {count}\n", saved::another_key(key, self.key))).collect()
    }

    /// The same of the games, if there are several, and of the scripts with names
    /// from others.
    pub fn helped(&self) -> String {
        let games = self.games.map_or(0, <[_]>::len);
        let mut told = if games > 1 { format!("Games, told apart by their folders: {games}\n") } else { String::new() };
        if let count @ 1.. = self.helped.load(Ordering::Relaxed) {
            told += &format!("Scripts with objects named after other scripts: {count}\n");
        }
        told
    }
}

/// A script as it was read.
pub(super) struct Script {
    /// The size and hash of the file, if they are asked for.
    pub digest: Option<(u64, String)>,
    pub bytecode: Result<Vec<u8>, String>,
}

/// The text of a script and what [`saved::payload`] needs, kept for the next one.
#[derive(Default)]
pub(super) struct Buffers(Vec<u8>, Vec<u8>);

impl Script {
    pub fn read(work: &Work, hashed: bool, Buffers(text, scratch): &mut Buffers) -> Self {
        match read_file(&work.input, text) {
            Ok(text) => Self {
                digest: hashed.then(|| (text.len() as u64, sha256_hex(text))),
                bytecode: decode(work, text, scratch).map(Cow::into_owned),
            },
            Err(error) => Self { digest: None, bytecode: Err(format!("read: {error}")) },
        }
    }
}

/// What is in a file, in `buffer`. `std::fs::read` asks for the size first: a sixth
/// of the time that a small script takes.
fn read_file<'a>(path: &Path, buffer: &'a mut Vec<u8>) -> std::io::Result<&'a [u8]> {
    let mut file = std::fs::File::open(path)?;
    let mut end = 0;
    loop {
        if end == buffer.len() {
            buffer.resize((2 * end).max(1 << 16), 0);
        }
        match file.read(&mut buffer[end..]) {
            Ok(0) => return Ok(&buffer[..end]),
            Ok(more) => end += more,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

/// What a script tells the others of its game, if it can be read.
pub(super) fn told(work: &Work, key: u8, bytecode: &[u8]) -> Option<Told> {
    let read = |key| Told::read(bytecode, key, work.script()).map_err(|error| error.message);
    (work.kind == WorkKind::RawBytecode).then(|| saved::by_key(bytecode, key, read).1.ok()).flatten()
}

/// `text` to stderr. Nobody may be there to read it: the run goes on.
pub(super) fn print(text: &str) {
    let _ = std::io::stderr().write_all(text.as_bytes());
}

/// How a script went, and what was written of it.
pub(super) struct Done {
    pub outcome: Outcome,
    /// Its analysis, or why one that went well has none.
    pub entry: Option<Box<AnalysisManifestEntry>>,
    pub unavailable: Option<AnalysisUnavailable>,
    /// Its source, in a run with analysis.
    pub record: Option<GeneratedSourceRecord>,
}

impl Done {
    pub fn failed(reason: String) -> Self {
        Self { outcome: Outcome::Fail(reason), entry: None, unavailable: None, record: None }
    }
}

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
    pub volt_export: Option<Box<VoltExportMetadata>>,
}

/// Size the global rayon pool once, before the first parallel call, with the
/// decompile stack ([`luau_lifter::DECOMPILE_STACK_BYTES`]). `threads == 0` keeps
/// rayon's default count (= logical CPU count).
pub(super) fn size_pool(threads: usize) {
    if let Err(e) = luau_lifter::configure_thread_pool(threads) {
        eprintln!("warning: could not configure the thread pool ({e}); using the existing pool");
    }
}

/// One script of `validate-folder`: how it went, and its source. One without
/// bytecode leaves no file.
pub(super) fn capture(run: &Run<'_>, work: &Work, script: Script) -> (Outcome, String) {
    let done = script.bytecode.and_then(|bytecode| {
        if bytecode.is_empty() {
            return Ok(None);
        }
        let source = decompile(run, work, &bytecode, None)?.1.source + "\n";
        write_fresh(&work.output_root, &work.output, source.as_bytes()).map_err(|error| format!("write: {error}"))?;
        Ok(Some(source))
    });
    match done {
        Ok(Some(source)) => (Outcome::Ok, source),
        Ok(None) => (Outcome::Skipped, String::new()),
        Err(reason) => (Outcome::Fail(reason), String::new()),
    }
}

/// A source, and the key its script was read with.
type Read = (u8, DecompileArtifact);

/// The artifact of the previous input of a duplicate group. Identical bytecode
/// with the same module hint, options and decode key decompiles to the same
/// artifact (the invariant the artifact cache key relies on), so later members
/// reuse it instead of decompiling again. Failures are never shared.
#[derive(Default)]
pub(super) struct DuplicateMemo(std::cell::RefCell<Option<(Vec<u8>, Read)>>);

impl DuplicateMemo {
    pub(super) fn get_or_compute(
        &self,
        bytecode: &[u8],
        on_hit: impl FnOnce(),
        compute: impl FnOnce() -> Result<Read, String>,
    ) -> Result<Read, String> {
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

/// One script of `decompile-folder`. `memo`: shared by scripts that look the
/// same; `writer`: takes sources that need no record.
pub(super) fn script(
    run: &Run<'_>,
    work: &Work,
    bytecode: &[u8],
    memo: Option<&DuplicateMemo>,
    writer: &OutputWriter,
) -> Done {
    // Only an analysis lists its sources.
    let record = |bytes: &[u8]| {
        run.analysis.map(|_| GeneratedSourceRecord {
            path: work.source_rel.clone(),
            byte_len: bytes.len() as u64,
            sha256: sha256_hex(bytes),
        })
    };
    // Nothing may lead an output that others rely on out of its folder, and what
    // comes of it is known at once. The writer tells of the others at the end.
    let write = |bytes: &mut Vec<u8>| {
        if run.analysis.is_some() || work.volt_export.is_some() {
            return publish_contained(&work.output_root, &work.output, bytes, work.volt_export.is_none());
        }
        writer.write(&work.output, std::mem::take(bytes));
        Ok(())
    };
    if bytecode.is_empty() && work.kind == WorkKind::RawBytecode {
        return match write(&mut Vec::new()) {
            Ok(()) => Done { outcome: Outcome::Skipped, entry: None, unavailable: None, record: record(b"") },
            Err(error) => Done::failed(format!("write: {error}")),
        };
    }
    if work.kind == WorkKind::SourceFallback {
        if let Err(error) = write(&mut bytecode.to_vec()) {
            return Done::failed(format!("write source fallback: {error}"));
        }
        run.tell(format_args!("ok {} (source fallback)\n", work.rel));
        let unavailable = run.analysis.map(|_| AnalysisUnavailable {
            code: "source_fallback",
            message: "Source fallback was copied cleanly and was not interpreted as bytecode".to_string(),
        });
        return Done { outcome: Outcome::Ok, entry: None, unavailable, record: record(bytecode) };
    }
    let (key, DecompileArtifact { source, upvalue_analysis, .. }) = match decompile(run, work, bytecode, memo) {
        Ok(artifact) => artifact,
        Err(reason) => return Done::failed(reason),
    };
    // The file ends with a newline, as what the mode for one file prints.
    let mut source = source.into_bytes();
    source.push(b'\n');
    let record = record(&source);
    if let Err(error) = write(&mut source) {
        return Done::failed(format!("write: {error}"));
    }
    let (mut entry, mut unavailable) = (None, None);
    if let Some(root) = run.analysis {
        match upvalue_analysis.map(|analysis| write_analysis_sidecar(root, work, run, key, bytecode, &source, &analysis)) {
            Some(Ok(written)) => entry = Some(Box::new(written)),
            Some(Err(error)) => return Done { record, ..Done::failed(format!("analysis sidecar: {error}")) },
            None => {
                unavailable = Some(AnalysisUnavailable {
                    code: "bytecode_error",
                    message: "Decompiler produced source from a bytecode error payload, but no static upvalue analysis was available".to_string(),
                });
            }
        }
    }
    run.tell(format_args!("ok {}\n", work.rel));
    Done { outcome: Outcome::Ok, entry, unavailable, record }
}

/// The bytecode of a saved script, or the source an exporter put there instead.
/// The sizes that a manifest declares have to be right.
fn decode<'a>(work: &Work, text: &'a [u8], scratch: &'a mut Vec<u8>) -> Result<Cow<'a, [u8]>, String> {
    let payload = saved::payload(text, scratch);
    if let Some(metadata) = &work.volt_export {
        let declared = metadata.payload_size_bytes.expect("saved manifest work has payload_size_bytes");
        if declared != payload.len() {
            return Err(format!(
                "export payload_size_bytes mismatch: declared {declared}, compact wrapper payload is {} bytes",
                payload.len()
            ));
        }
    }
    let bytecode = match work.kind {
        WorkKind::RawBytecode => saved::bytecode(text, payload)?,
        WorkKind::SourceFallback => BASE64_STANDARD.decode(payload).map_err(|error| format!("base64: {error}"))?.into(),
    };
    if let Some(metadata) = &work.volt_export {
        let declared = metadata.raw_size_bytes.expect("saved manifest work has raw_size_bytes");
        if declared != bytecode.len() {
            return Err(format!(
                "export raw_size_bytes mismatch: declared {declared}, decoded payload is {} bytes",
                bytecode.len()
            ));
        }
    }
    Ok(bytecode)
}

fn decompile(run: &Run<'_>, work: &Work, bytecode: &[u8], memo: Option<&DuplicateMemo>) -> Result<Read, String> {
    let analysis = run.analysis.is_some();
    let script = work.script();
    let among = run.games.map(|games| &games[work.game]);
    let compute = |encode_key| {
        let game = among.map(|among| &among.game);
        let request = Request { bytecode, encode_key, script_name: Some(script), settings: run.options, analysis, game };
        request.execute().map_err(|error| if analysis { error.to_string() } else { error.message })
    };
    let cached = |key| match run.cache {
        Some(cache) => {
            let among = among.and_then(|among| among.hash.as_deref());
            cache.get_or_compute(bytecode, key, script, run.options, analysis, among, || compute(key))
        }
        None => compute(key),
    };
    let read = || match saved::by_key(bytecode, run.key, cached) {
        (key, Err(error)) if key != run.key => Err(format!("{}: {error}", saved::another_key(key, run.key))),
        (key, done) => done.map(|artifact| (key, artifact)),
    };
    let hit = || run.cache.into_iter().for_each(Cache::record_memory_hit);
    // A request that panics fails by itself. This is for what is around it.
    let done = catch_unwind(AssertUnwindSafe(|| match memo {
        Some(memo) => memo.get_or_compute(bytecode, hit, read),
        None => read(),
    }));
    let (key, artifact) = done.unwrap_or_else(|payload| {
        let text = payload.downcast_ref::<String>().map(String::as_str);
        let text = text.or_else(|| payload.downcast_ref::<&str>().copied()).unwrap_or("<non-string payload>");
        Err(format!("panicked: {text}"))
    })?;
    if key != run.key {
        *run.keys.lock().unwrap().entry(key).or_default() += 1;
    }
    if artifact.helped {
        run.helped.fetch_add(1, Ordering::Relaxed);
    }
    if artifact.second_script {
        print(&format!("{}: {}\n", work.rel, saved::SECOND));
    }
    Ok((key, artifact))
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
    /// Where it is not that of the run.
    #[serde(skip_serializing_if = "Option::is_none")]
    encode_key: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    volt_export: Option<&'a VoltExportMetadata>,
    #[serde(flatten)]
    analysis: &'a ScriptUpvalueAnalysis,
}

fn write_analysis_sidecar(
    analysis_root: &Path,
    work: &Work,
    run: &Run<'_>,
    key: u8,
    bytecode: &[u8],
    source_bytes: &[u8],
    analysis: &ScriptUpvalueAnalysis,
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
    analysis_hasher.update(run.options.bits().to_le_bytes());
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
        decompile_option_bits: run.options.bits(),
        encode_key: (key != run.key).then_some(key),
        volt_export: work.volt_export.as_deref(),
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
