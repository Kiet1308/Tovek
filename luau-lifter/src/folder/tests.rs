use super::*;
use luau_lifter::DecompileOptions;
use base64::prelude::*;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// A run without a cache.
fn run(
    src: &Path,
    out: &Path,
    key: u8,
    threads: usize,
    verbose: bool,
    options: DecompileOptions,
    emit_upvalue_analysis: bool,
    output_extension: &str,
    export_manifest: Option<&Path>,
) -> i32 {
    run_with_cache(src, out, key, threads, verbose, options, emit_upvalue_analysis,
                   output_extension, export_manifest, None, 512)
}

#[allow(clippy::too_many_arguments)]
fn write_manifest_of(
    analysis_root: &Path,
    output_extension: &str,
    options: DecompileOptions,
    inventory: &ExportManifestInventory,
    analysis_unavailable_scripts: usize,
    skipped_scripts: usize,
    failed_scripts: usize,
    generated_sources: Vec<GeneratedSourceRecord>,
    scripts: Vec<AnalysisManifestEntry>,
    diagnostics: Vec<FolderDiagnostic>,
) -> Result<(), String> {
    super::write_analysis_manifest(
        analysis_root,
        output_extension,
        options.into(),
        inventory,
        analysis_unavailable_scripts,
        skipped_scripts,
        failed_scripts,
        1,
        rayon::current_num_threads(),
        "unknown".to_string(),
        generated_sources,
        scripts,
        diagnostics,
    )
}

type Done = (Outcome, Option<AnalysisManifestEntry>, Option<AnalysisUnavailable>, Option<GeneratedSourceRecord>);

pub(super) fn process_one(work: &Work, key: u8, scratch: &mut Vec<u8>, verbose: bool, options: DecompileOptions) -> Outcome {
    let text = std::fs::read(&work.input).unwrap();
    process_one_preloaded(work, &text, key, scratch, verbose, options, None, None, None, None).0
}

pub(super) fn process_one_with_analysis(
    work: &Work,
    key: u8,
    scratch: &mut Vec<u8>,
    verbose: bool,
    options: DecompileOptions,
    analysis_root: &Path,
) -> Done {
    let text = std::fs::read(&work.input).unwrap();
    process_one_preloaded(work, &text, key, scratch, verbose, options, Some(analysis_root), None, None, None)
}

#[test]
fn payload_fingerprint_preserves_wrapper_normalization() {
    let mut scratch = Vec::new();
    let canonical = payload_key(b"YWJj", &mut scratch);
    for wrapper in [b"YWJj\n".as_slice(), b"YWJj\r\n", b"YW\nJj", b"-- header\nYWJj\n", b"-- header\r\nYWJj\r\n", b" Y\tW\rJj \n"] {
        assert_eq!(payload_key(wrapper, &mut scratch), canonical);
    }
    assert_ne!(payload_key(b" -- header\nYWJj", &mut scratch), canonical);
    assert_eq!(payload_key(b"-- only a comment\r\n", &mut scratch), payload_key(b"", &mut scratch));
    // Vertical/form-feed whitespace is intentionally not stripped by the
    // wrapper protocol, and must still reach the decoder as invalid input.
    assert_ne!(payload_key(b"YW\x0bJj", &mut scratch), canonical);
    assert_ne!(payload_key(b"YW\x0cJj", &mut scratch), canonical);
}

#[test]
fn duplicate_schedule_separates_distinct_payloads_and_naming_contexts() {
    let names = ["A/Widget/init.lua", "B/Widget.lua", "C/Widget.lua", "D/Gadget.lua", "E/Widget.lua", "F/Widget.lua"];
    let mut work = names.iter().map(|name| Work {
        input: PathBuf::from(name), output: PathBuf::new(), output_root: PathBuf::new(),
        rel: name.to_string(), source_rel: String::new(),
        kind: WorkKind::RawBytecode, volt_export: None,
    }).collect::<Vec<_>>();
    work[4].kind = WorkKind::SourceFallback;
    let texts: [&[u8]; 6] = [b"YWJj", b"ZGVm", b"-- comment\nY W\tJ\rj\n", b"YWJj", b"YWJj", b"bad!"];
    let mut scratch = Vec::new();
    let payloads = texts.iter().map(|text| Some(payload_key(text, &mut scratch))).collect::<Vec<_>>();
    assert_eq!(duplicate_groups(&work, &payloads), vec![vec![0, 2], vec![1], vec![3], vec![4], vec![5]]);
}

static TEST_ID: AtomicU64 = AtomicU64::new(0);

pub(super) struct TestDir(pub PathBuf);

impl TestDir {
    pub fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "tovek-{name}-{}-{}",
            std::process::id(),
            TEST_ID.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn cached_duplicate_schedule_preserves_sources_and_path_specific_analysis() {
    let temp = TestDir::new("cache-representatives");
    let src = temp.0.join("dump");
    let cache = temp.0.join("cache");
    let first = BASE64_STANDARD.encode(include_bytes!("../../tests/fixtures/upvalue_analysis_nested_g0.luaubc"));
    let second = BASE64_STANDARD.encode(include_bytes!("../../tests/fixtures/upvalue_analysis_nested.luaubc"));
    for (directory, text) in [("A", first.clone()), ("B", second), ("C", format!("-- another wrapper\n{first}\n"))] {
        std::fs::create_dir_all(src.join(directory)).unwrap();
        std::fs::write(src.join(directory).join("ModuleScript.lua"), text).unwrap();
    }
    let pool = rayon::ThreadPoolBuilder::new().num_threads(4).build().unwrap();
    let mut baseline = None;
    for (label, cached) in [("uncached", false), ("cold", true), ("warm", true)] {
        let out = temp.0.join(label);
        assert_eq!(pool.install(|| run_with_cache(
            &src, &out, 1, 0, false, DecompileOptions::default(), true, "luau", None,
            cached.then_some(cache.as_path()), 512,
        )), 0);
        let manifest: Value = serde_json::from_slice(&std::fs::read(out.join(".tovek-analysis/manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest["scripts"].as_array().unwrap().len(), 3);
        let mut artifacts = Vec::new();
        for item in manifest["scripts"].as_array().unwrap() {
            let source = item["source_path"].as_str().unwrap();
            let sidecar = item["sidecar_path"].as_str().unwrap();
            let sidecar_bytes = std::fs::read(out.join(sidecar)).unwrap();
            let parsed: Value = serde_json::from_slice(&sidecar_bytes).unwrap();
            assert_eq!(parsed["source_path"], source);
            assert_eq!(parsed["script_path"], item["script_path"]);
            artifacts.push((source.to_string(), std::fs::read(out.join(source)).unwrap(), sidecar_bytes));
        }
        if let Some(expected) = &baseline { assert_eq!(&artifacts, expected); }
        else { baseline = Some(artifacts); }
    }
    assert_eq!(std::fs::read_dir(cache).unwrap().filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|extension| extension == "json")).count(), 2);
}

fn entry(
    export_id: &str,
    name: &str,
    path: Option<&str>,
    extraction_kind: &str,
    status: &str,
) -> Value {
    let raw = extraction_kind == "raw_bytecode";
    json!({
        "export_id": export_id,
        "ordinal_one_based": 1,
        "name": name,
        "class_name": "ModuleScript",
        "full_name": format!("Workspace.{name}"),
        "path_segments": [
            {"name": "Workspace", "class_name": "Workspace"},
            {"name": name, "class_name": "ModuleScript"}
        ],
        "dump_path": path.map(|path| format!("Dump/{path}")),
        "dump_relative_path": path,
        "legacy_candidate_dump_relative_path": path,
        "path_collision_resolved": false,
        "non_ascii_path_uniquified": false,
        "extraction_kind": extraction_kind,
        "is_bytecode": raw,
        "bytecode_analysis_eligible": raw,
        "payload_encoding": "base64",
        "status": status,
        "raw_size_bytes": 0,
        "payload_size_bytes": 0,
        "diagnostics": []
    })
}

fn write_manifest(path: &Path, scripts: Vec<Value>, counts: Value) {
    let saved = scripts
        .iter()
        .filter(|entry| entry["status"] == "saved")
        .count();
    let failed = scripts.len() - saved;
    let status = if failed == 0 {
        "complete"
    } else if saved > 0 {
        "partial"
    } else {
        "failed"
    };
    let manifest = json!({
        "schema": "volt-decompile-export-manifest",
        "schema_version": 1,
        "status": status,
        "root": "Dump",
        "manifest_path": "Dump/.volt-export-manifest.json",
        "payload_encoding": "base64",
        "counts": counts,
        "scripts": scripts
    });
    std::fs::write(path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
}

#[test]
fn mixed_export_manifest_is_partial_clean_and_deterministic() {
    let temp = TestDir::new("mixed-export-manifest");
    let src = temp.0.join("dump");
    let out = temp.0.join("out");
    std::fs::create_dir_all(src.join("Workspace")).unwrap();

    let bytecode = include_bytes!("../../tests/fixtures/upvalue_analysis_nested_g0.luaubc");
    let encoded_bytecode = BASE64_STANDARD.encode(bytecode);
    std::fs::write(src.join("Workspace/Raw.lua"), &encoded_bytecode).unwrap();
    // Empty source is valid and must remain a clean zero-byte output.
    std::fs::write(src.join("Workspace/Fallback.lua"), b"").unwrap();

    let manifest_path = src.join(".volt-export-manifest.json");
    let mut raw_entry = entry(
        "volt-script-000001",
        "Raw",
        Some("Workspace/Raw.lua"),
        "raw_bytecode",
        "saved",
    );
    raw_entry["raw_size_bytes"] = json!(bytecode.len());
    raw_entry["payload_size_bytes"] = json!(encoded_bytecode.len());
    write_manifest(
        &manifest_path,
        vec![
            raw_entry,
            entry(
                "volt-script-000002",
                "Fallback",
                Some("Workspace/Fallback.lua"),
                "source_fallback",
                "saved",
            ),
            entry("volt-script-000003", "Failure", None, "failure", "failed"),
        ],
        json!({
            "discovered": 3,
            "saved": 2,
            "failed": 1,
            "raw_bytecode": 1,
            "source_fallback": 1,
            "extraction_failure": 1
        }),
    );

    let invoke = || {
        run(
            &src,
            &out,
            1,
            0,
            false,
            DecompileOptions::default(),
            true,
            "lua",
            Some(&manifest_path),
        )
    };
    assert_eq!(invoke(), 1);
    assert_eq!(
        std::fs::read(out.join("Workspace/Fallback.lua")).unwrap(),
        b""
    );
    let first = std::fs::read(out.join(".tovek-analysis/manifest.json")).unwrap();
    let parsed: Value = serde_json::from_slice(&first).unwrap();
    assert_eq!(parsed["status"], "partial");
    assert_eq!(parsed["total_scripts"], 3);
    assert_eq!(parsed["analyzed_scripts"], 1);
    assert_eq!(parsed["analysis_unavailable_scripts"], 1);
    assert_eq!(parsed["failed_scripts"], 1);
    assert_eq!(
        parsed["generated_source_paths"],
        json!(["Workspace/Fallback.lua", "Workspace/Raw.lua"])
    );
    let provenance: Value = serde_json::from_slice(
        &std::fs::read(out.join(".tovek-analysis/source-write-provenance.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(provenance["schema_name"], "tovek-source-write-provenance");
    assert_eq!(provenance["schema_version"], 2);
    assert_eq!(provenance["publication_state"], "source_writes_committed");
    assert_eq!(provenance["generation_id"], parsed["generation_id"]);
    assert_eq!(
        provenance["generated_source_paths"],
        parsed["generated_source_paths"]
    );
    assert_eq!(provenance["source_count"], 2);
    assert_eq!(provenance["sources"].as_array().unwrap().len(), 2);
    assert_eq!(
        provenance["volt_export_manifest_sha256"],
        parsed["volt_export_manifest_sha256"]
    );
    assert_eq!(parsed["scripts"][0]["export_id"], "volt-script-000001");
    assert_eq!(parsed["scripts"][0]["script_path"], "Workspace.Raw");
    assert_eq!(parsed["scripts"][0]["dump_path"], "Workspace/Raw.lua");
    assert_eq!(
        parsed["scripts"][0]["volt_export"]["full_name"],
        "Workspace.Raw"
    );
    let first_sidecar_rel = parsed["scripts"][0]["sidecar_path"]
        .as_str()
        .unwrap()
        .to_string();
    let first_sidecar = out.join(first_sidecar_rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    let first_sidecar_bytes = std::fs::read(&first_sidecar).unwrap();
    assert_eq!(
        sha256_hex(&first_sidecar_bytes),
        parsed["scripts"][0]["sidecar_sha256"]
    );
    let first_sidecar_json: Value = serde_json::from_slice(&first_sidecar_bytes).unwrap();
    assert_eq!(first_sidecar_json["script_path"], "Workspace.Raw");
    assert_eq!(first_sidecar_json["dump_path"], "Workspace/Raw.lua");
    let raw_source = out.join("Workspace/Raw.lua");
    let raw_source_bytes = std::fs::read(&raw_source).unwrap();
    let raw_record = provenance["sources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|record| record["path"] == "Workspace/Raw.lua")
        .unwrap();
    assert_eq!(raw_record["byte_len"], raw_source_bytes.len());
    assert_eq!(raw_record["sha256"], sha256_hex(&raw_source_bytes));
    std::fs::write(&raw_source, b"-- user edit after interrupted generation\n").unwrap();
    let edited = std::fs::read(&raw_source).unwrap();
    assert!(
        raw_record["byte_len"] != edited.len() || raw_record["sha256"] != sha256_hex(&edited),
        "post-publication user edits must be distinguishable from committed bytes"
    );
    // Volt owns these exact prior-generation outputs and removes them
    // before asking Tovek to publish the next manifest generation.
    std::fs::remove_file(out.join("Workspace/Fallback.lua")).unwrap();
    std::fs::remove_file(out.join("Workspace/Raw.lua")).unwrap();
    assert_eq!(invoke(), 1);
    let second = std::fs::read(out.join(".tovek-analysis/manifest.json")).unwrap();
    assert_eq!(first, second);

    std::fs::remove_file(out.join("Workspace/Fallback.lua")).unwrap();
    std::fs::remove_file(out.join("Workspace/Raw.lua")).unwrap();
    assert_eq!(
        run(
            &src,
            &out,
            1,
            0,
            false,
            DecompileOptions {
                dont_reuse_var: true,
                ..DecompileOptions::default()
            },
            true,
            "lua",
            Some(&manifest_path),
        ),
        1
    );
    let changed: Value = serde_json::from_slice(
        &std::fs::read(out.join(".tovek-analysis/manifest.json")).unwrap(),
    )
    .unwrap();
    assert_ne!(changed["scripts"][0]["sidecar_path"], first_sidecar_rel);
    assert_eq!(std::fs::read(first_sidecar).unwrap(), first_sidecar_bytes);
}

#[test]
fn bytecode_error_source_is_reported_as_analysis_unavailable() {
    let temp = TestDir::new("bytecode-error-analysis-unavailable");
    let src = temp.0.join("dump");
    let out = temp.0.join("out");
    std::fs::create_dir_all(src.join("Workspace")).unwrap();

    let mut bytecode = vec![0];
    bytecode.extend_from_slice(b"compile error: expected expression");
    let encoded = BASE64_STANDARD.encode(&bytecode);
    std::fs::write(src.join("Workspace/Error.lua"), &encoded).unwrap();
    let mut raw_entry = entry(
        "volt-script-error",
        "Error",
        Some("Workspace/Error.lua"),
        "raw_bytecode",
        "saved",
    );
    raw_entry["raw_size_bytes"] = json!(bytecode.len());
    raw_entry["payload_size_bytes"] = json!(encoded.len());
    let manifest_path = src.join(".volt-export-manifest.json");
    write_manifest(
        &manifest_path,
        vec![raw_entry],
        json!({
            "discovered": 1,
            "saved": 1,
            "failed": 0,
            "raw_bytecode": 1,
            "source_fallback": 0,
            "extraction_failure": 0
        }),
    );

    assert_eq!(
        run(
            &src,
            &out,
            1,
            0,
            false,
            DecompileOptions::default(),
            true,
            "lua",
            Some(&manifest_path),
        ),
        0
    );
    assert_eq!(
        std::fs::read(out.join("Workspace/Error.lua")).unwrap(),
        b"-- Roblox could not compile this script:\n-- compile error: expected expression\n"
    );
    let parsed: Value = serde_json::from_slice(
        &std::fs::read(out.join(".tovek-analysis/manifest.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(parsed["status"], "partial");
    assert_eq!(parsed["processed_scripts"], 1);
    assert_eq!(parsed["analyzed_scripts"], 0);
    assert_eq!(parsed["analysis_unavailable_scripts"], 1);
    assert_eq!(parsed["failed_scripts"], 0);
    assert_eq!(
        parsed["generated_source_paths"],
        json!(["Workspace/Error.lua"])
    );
    assert!(parsed["scripts"].as_array().unwrap().is_empty());
    assert_eq!(parsed["diagnostics"][0]["export_id"], "volt-script-error");
    assert_eq!(parsed["diagnostics"][0]["status"], "analysis_unavailable");
    assert_eq!(parsed["diagnostics"][0]["code"], "bytecode_error");

    std::fs::remove_file(out.join("Workspace/Error.lua")).unwrap();
    assert_eq!(
        run(
            &src,
            &out,
            1,
            0,
            false,
            DecompileOptions::default(),
            false,
            "lua",
            Some(&manifest_path),
        ),
        0
    );
    assert!(!out.join(".tovek-analysis/manifest.json").exists());
}

#[test]
fn export_manifest_refuses_preexisting_raw_fallback_and_empty_destinations() {
    let temp = TestDir::new("manifest-preexisting-destinations");
    let src = temp.0.join("dump");
    let out = temp.0.join("out");
    std::fs::create_dir_all(src.join("Workspace")).unwrap();
    std::fs::create_dir_all(out.join("Workspace")).unwrap();

    let bytecode = include_bytes!("../../tests/fixtures/upvalue_analysis_nested_g0.luaubc");
    let encoded = BASE64_STANDARD.encode(bytecode);
    std::fs::write(src.join("Workspace/Raw.lua"), &encoded).unwrap();
    std::fs::write(src.join("Workspace/Empty.lua"), b"").unwrap();
    let fallback_source = b"return 'fallback'";
    let fallback_encoded = BASE64_STANDARD.encode(fallback_source);
    std::fs::write(src.join("Workspace/Fallback.lua"), &fallback_encoded).unwrap();

    let sentinel = b"user-owned destination";
    for name in ["Raw.lua", "Empty.lua", "Fallback.lua"] {
        std::fs::write(out.join("Workspace").join(name), sentinel).unwrap();
    }

    let mut raw = entry(
        "volt-script-raw",
        "Raw",
        Some("Workspace/Raw.lua"),
        "raw_bytecode",
        "saved",
    );
    raw["raw_size_bytes"] = json!(bytecode.len());
    raw["payload_size_bytes"] = json!(encoded.len());
    let mut empty = entry(
        "volt-script-empty",
        "Empty",
        Some("Workspace/Empty.lua"),
        "raw_bytecode",
        "saved",
    );
    empty["raw_size_bytes"] = json!(0);
    empty["payload_size_bytes"] = json!(0);
    let mut fallback = entry(
        "volt-script-fallback",
        "Fallback",
        Some("Workspace/Fallback.lua"),
        "source_fallback",
        "saved",
    );
    fallback["raw_size_bytes"] = json!(fallback_source.len());
    fallback["payload_size_bytes"] = json!(fallback_encoded.len());
    let manifest_path = src.join(".volt-export-manifest.json");
    write_manifest(
        &manifest_path,
        vec![raw, empty, fallback],
        json!({
            "discovered": 3,
            "saved": 3,
            "failed": 0,
            "raw_bytecode": 2,
            "source_fallback": 1,
            "extraction_failure": 0
        }),
    );

    assert_eq!(
        run(
            &src,
            &out,
            1,
            0,
            false,
            DecompileOptions::default(),
            true,
            "lua",
            Some(&manifest_path),
        ),
        1
    );
    for name in ["Raw.lua", "Empty.lua", "Fallback.lua"] {
        assert_eq!(
            std::fs::read(out.join("Workspace").join(name)).unwrap(),
            sentinel
        );
    }
    let parsed: Value = serde_json::from_slice(
        &std::fs::read(out.join(".tovek-analysis/manifest.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(parsed["failed_scripts"], 3);
    assert_eq!(parsed["generated_source_paths"], json!([]));
    let diagnostics = parsed["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 3);
    assert!(
        diagnostics
            .iter()
            .all(|item| item["code"] == "preexisting_output_destination")
    );
}

#[cfg(windows)]
#[test]
fn swapped_analysis_junction_cannot_redirect_manifest_or_provenance() {
    let temp = TestDir::new("analysis-parent-junction-swap");
    let out = std::fs::canonicalize(&temp.0).unwrap().join("out");
    std::fs::create_dir_all(&out).unwrap();
    let out = std::fs::canonicalize(&out).unwrap();
    let analysis = prepare_analysis_root(&out).unwrap();
    let parked = out.join(".tovek-analysis-parked");
    let outside = temp.0.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::rename(&analysis, &parked).unwrap();
    let linked = std::process::Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(&analysis)
        .arg(&outside)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !linked {
        std::fs::rename(&parked, &analysis).unwrap();
        return;
    }

    let error = write_manifest_of(
        &analysis,
        "lua",
        DecompileOptions::default(),
        &ExportManifestInventory::default(),
        0,
        0,
        0,
        Vec::new(),
        Vec::new(),
        Vec::new(),
    )
    .unwrap_err();
    assert!(error.contains("changed or now resolves") || error.contains("reparse point"));
    assert!(!outside.join("manifest.json").exists());
    assert!(!outside.join("source-write-provenance.json").exists());
    std::fs::remove_dir(&analysis).unwrap();
    std::fs::rename(&parked, &analysis).unwrap();
}

#[test]
fn source_provenance_survives_final_manifest_publication_failure() {
    let temp = TestDir::new("provenance-survives-manifest-failure");
    let out = temp.0.join("out");
    let source = out.join("Workspace/Committed.lua");
    let analysis = out.join(".tovek-analysis");
    std::fs::create_dir_all(&analysis).unwrap();
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    std::fs::write(&source, b"return 42\n").unwrap();
    // A directory at the final destination forces only manifest publication
    // to fail; the provenance snapshot must already be durable at that point.
    std::fs::create_dir(analysis.join("manifest.json")).unwrap();
    let analysis_root = std::fs::canonicalize(&analysis).unwrap();
    let inventory = ExportManifestInventory {
        total_scripts: 1,
        manifest_sha256: Some("export-manifest-sha256".to_string()),
        ..ExportManifestInventory::default()
    };

    let error = write_manifest_of(
        &analysis_root,
        "lua",
        DecompileOptions::default(),
        &inventory,
        0,
        0,
        0,
        vec![GeneratedSourceRecord {
            path: "Workspace/Committed.lua".to_string(),
            byte_len: 10,
            sha256: sha256_hex(b"return 42\n"),
        }],
        Vec::new(),
        Vec::new(),
    )
    .unwrap_err();

    assert!(error.contains("publish analysis manifest"));
    assert_eq!(std::fs::read(source).unwrap(), b"return 42\n");
    let provenance: Value = serde_json::from_slice(
        &std::fs::read(analysis.join("source-write-provenance.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(provenance["schema_name"], "tovek-source-write-provenance");
    assert_eq!(provenance["schema_version"], 2);
    assert_eq!(provenance["publication_state"], "source_writes_committed");
    assert_eq!(provenance["source_count"], 1);
    assert_eq!(
        provenance["generated_source_paths"],
        json!(["Workspace/Committed.lua"])
    );
    assert_eq!(provenance["sources"][0]["path"], "Workspace/Committed.lua");
    assert_eq!(provenance["sources"][0]["byte_len"], 10);
    assert_eq!(
        provenance["sources"][0]["sha256"],
        sha256_hex(b"return 42\n")
    );
    assert_eq!(
        provenance["volt_export_manifest_sha256"],
        "export-manifest-sha256"
    );
    assert!(
        provenance["generation_id"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
}

#[test]
fn provenance_generation_id_binds_exact_committed_source_bytes() {
    let temp = TestDir::new("provenance-binds-source-bytes");
    let out = temp.0.join("out");
    let analysis = out.join(".tovek-analysis");
    std::fs::create_dir_all(&analysis).unwrap();
    let analysis_root = std::fs::canonicalize(&analysis).unwrap();
    let publish = |bytes: &[u8]| {
        write_manifest_of(
            &analysis_root,
            "lua",
            DecompileOptions::default(),
            &ExportManifestInventory::default(),
            0,
            0,
            0,
            vec![GeneratedSourceRecord {
                path: "Workspace/Committed.lua".to_string(),
                byte_len: bytes.len() as u64,
                sha256: sha256_hex(bytes),
            }],
            Vec::new(),
            Vec::new(),
        )
        .unwrap();
        serde_json::from_slice::<Value>(
            &std::fs::read(analysis.join("source-write-provenance.json")).unwrap(),
        )
        .unwrap()
    };

    let first = publish(b"return 1\n");
    let second = publish(b"return 2\n");

    assert_ne!(first["generation_id"], second["generation_id"]);
    assert_ne!(
        first["sources"][0]["sha256"],
        second["sources"][0]["sha256"]
    );
    assert_eq!(
        first["sources"][0]["byte_len"],
        second["sources"][0]["byte_len"]
    );
}

#[test]
fn analysis_request_publishes_fresh_manifest_for_empty_export() {
    let temp = TestDir::new("empty-export-manifest");
    let src = temp.0.join("dump");
    let out = temp.0.join("out");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(out.join(".tovek-analysis")).unwrap();
    std::fs::write(out.join(".tovek-analysis/manifest.json"), b"stale").unwrap();
    let manifest_path = src.join(".volt-export-manifest.json");
    write_manifest(
        &manifest_path,
        vec![],
        json!({
            "discovered": 0,
            "saved": 0,
            "failed": 0,
            "raw_bytecode": 0,
            "source_fallback": 0,
            "extraction_failure": 0
        }),
    );

    assert_eq!(
        run(
            &src,
            &out,
            1,
            0,
            false,
            DecompileOptions::default(),
            true,
            "lua",
            Some(&manifest_path),
        ),
        0
    );
    let parsed: Value = serde_json::from_slice(
        &std::fs::read(out.join(".tovek-analysis/manifest.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(parsed["status"], "complete");
    assert_eq!(parsed["total_scripts"], 0);
    assert!(
        parsed["generation_id"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
    assert_eq!(parsed["audit_schema"], "tovek-corpus-audit/v1");
    assert_eq!(parsed["input_count"], 0);
    assert_eq!(parsed["encode_key"], 1);
    assert!(
        parsed["corpus_sha256"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
    assert!(
        parsed["results_sha256"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
    assert_eq!(parsed["parser_status"], "not_run");
    assert!(parsed["parser_failures"].as_array().unwrap().is_empty());
}

/// A run its output directories refuse (`out/sub` is a file) leaves the
/// previous generation's manifest in place.
#[test]
fn refused_output_directories_keep_the_previous_manifest() {
    let temp = TestDir::new("refused-directories");
    let src = temp.0.join("src");
    let out = temp.0.join("out");
    std::fs::create_dir_all(src.join("sub")).unwrap();
    std::fs::write(src.join("sub/x.lua"), b"").unwrap();
    std::fs::create_dir_all(out.join(".tovek-analysis")).unwrap();
    std::fs::write(out.join(".tovek-analysis/manifest.json"), b"previous").unwrap();
    std::fs::write(out.join("sub"), b"not a directory").unwrap();

    assert_eq!(run(&src, &out, 1, 1, false, DecompileOptions::default(), true, "lua", None), 2);
    assert_eq!(std::fs::read(out.join(".tovek-analysis/manifest.json")).unwrap(), b"previous");
}

#[test]
fn standard_decompile_creates_and_locks_a_fresh_output_root() {
    let temp = TestDir::new("standard-fresh-output-root");
    let src = temp.0.join("dump");
    let out = temp.0.join("new-output");
    std::fs::create_dir_all(&src).unwrap();
    let bytecode = include_bytes!("../../tests/fixtures/upvalue_analysis_nested_g0.luaubc");
    std::fs::write(src.join("Script.lua"), BASE64_STANDARD.encode(bytecode)).unwrap();
    assert!(!out.exists());

    assert_eq!(
        run(
            &src,
            &out,
            1,
            0,
            false,
            DecompileOptions::default(),
            false,
            "luau",
            None,
        ),
        0
    );
    assert!(out.join("Script.luau").is_file());
    assert!(out.join(".tovek-output.lock").is_file());

    std::fs::create_dir_all(out.join(".tovek-analysis")).unwrap();
    std::fs::write(out.join(".tovek-analysis/manifest.json"), b"stale").unwrap();
    assert_eq!(
        run(
            &src,
            &out,
            1,
            0,
            false,
            DecompileOptions::default(),
            false,
            "luau",
            None,
        ),
        0
    );
    assert!(!out.join(".tovek-analysis/manifest.json").exists());
}

#[test]
fn exporter_failure_with_zero_work_publishes_failed_manifest() {
    let temp = TestDir::new("failed-export-manifest");
    let src = temp.0.join("dump");
    let out = temp.0.join("out");
    std::fs::create_dir_all(&src).unwrap();
    let manifest_path = src.join(".volt-export-manifest.json");
    write_manifest(
        &manifest_path,
        vec![entry(
            "volt-script-000001",
            "Failure",
            None,
            "failure",
            "failed",
        )],
        json!({
            "discovered": 1,
            "saved": 0,
            "failed": 1,
            "raw_bytecode": 0,
            "source_fallback": 0,
            "extraction_failure": 1
        }),
    );

    assert_eq!(
        run(
            &src,
            &out,
            1,
            0,
            false,
            DecompileOptions::default(),
            true,
            "lua",
            Some(&manifest_path),
        ),
        1
    );
    let parsed: Value = serde_json::from_slice(
        &std::fs::read(out.join(".tovek-analysis/manifest.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(parsed["status"], "failed");
    assert_eq!(parsed["total_scripts"], 1);
    assert_eq!(parsed["failed_scripts"], 1);
    assert_eq!(parsed["diagnostics"][0]["code"], "exporter_entry_not_saved");
}

#[test]
fn exporter_payload_sizes_are_checked_against_wrapper_and_decoded_bytes() {
    let temp = TestDir::new("payload-size-mismatch");
    let src = temp.0.join("dump");
    let out = temp.0.join("out");
    std::fs::create_dir_all(src.join("Workspace")).unwrap();
    let encoded = BASE64_STANDARD.encode(b"return 1");
    std::fs::write(src.join("Workspace/Fallback.lua"), &encoded).unwrap();
    let manifest_path = src.join(".volt-export-manifest.json");
    let mut fallback = entry(
        "volt-script-000001",
        "Fallback",
        Some("Workspace/Fallback.lua"),
        "source_fallback",
        "saved",
    );
    fallback["raw_size_bytes"] = json!(8);
    fallback["payload_size_bytes"] = json!(encoded.len() + 1);
    write_manifest(
        &manifest_path,
        vec![fallback],
        json!({
            "discovered": 1,
            "saved": 1,
            "failed": 0,
            "raw_bytecode": 0,
            "source_fallback": 1,
            "extraction_failure": 0
        }),
    );

    assert_eq!(
        run(
            &src,
            &out,
            1,
            0,
            false,
            DecompileOptions::default(),
            true,
            "lua",
            Some(&manifest_path),
        ),
        1
    );
    let parsed: Value = serde_json::from_slice(
        &std::fs::read(out.join(".tovek-analysis/manifest.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(parsed["status"], "failed");
    assert!(
        parsed["generated_source_paths"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(!out.join("Workspace/Fallback.lua").exists());
    assert_eq!(parsed["diagnostics"][0]["code"], "processing_failed");
    assert!(
        parsed["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("payload_size_bytes mismatch")
    );

    let mut fallback = entry(
        "volt-script-000001",
        "Fallback",
        Some("Workspace/Fallback.lua"),
        "source_fallback",
        "saved",
    );
    fallback["raw_size_bytes"] = json!(9);
    fallback["payload_size_bytes"] = json!(encoded.len());
    write_manifest(
        &manifest_path,
        vec![fallback],
        json!({
            "discovered": 1,
            "saved": 1,
            "failed": 0,
            "raw_bytecode": 0,
            "source_fallback": 1,
            "extraction_failure": 0
        }),
    );
    assert_eq!(
        run(
            &src,
            &out,
            1,
            0,
            false,
            DecompileOptions::default(),
            true,
            "lua",
            Some(&manifest_path),
        ),
        1
    );
    let parsed: Value = serde_json::from_slice(
        &std::fs::read(out.join(".tovek-analysis/manifest.json")).unwrap(),
    )
    .unwrap();
    assert!(
        parsed["generated_source_paths"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(!out.join("Workspace/Fallback.lua").exists());
    assert!(
        parsed["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("raw_size_bytes mismatch")
    );
}

#[test]
fn manifest_consistency_issues_return_failure_but_preserve_partial_artifacts() {
    let temp = TestDir::new("manifest-consistency-exit-status");
    let src = temp.0.join("dump");
    let out = temp.0.join("out");
    std::fs::create_dir_all(src.join("Workspace")).unwrap();
    let bytecode = include_bytes!("../../tests/fixtures/upvalue_analysis_nested_g0.luaubc");
    let encoded = BASE64_STANDARD.encode(bytecode);
    std::fs::write(src.join("Workspace/Raw.lua"), &encoded).unwrap();
    let mut raw_entry = entry(
        "volt-script-000001",
        "Raw",
        Some("Workspace/Raw.lua"),
        "raw_bytecode",
        "saved",
    );
    raw_entry["raw_size_bytes"] = json!(bytecode.len());
    raw_entry["payload_size_bytes"] = json!(encoded.len());
    let manifest_path = src.join(".volt-export-manifest.json");
    write_manifest(
        &manifest_path,
        vec![raw_entry],
        json!({
            "discovered": 1,
            "saved": 1,
            "failed": 0,
            "raw_bytecode": 1,
            "source_fallback": 0,
            "extraction_failure": 0
        }),
    );
    let mut exporter_manifest: Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    exporter_manifest["status"] = json!("partial");
    exporter_manifest["counts"]["saved"] = json!(2);
    std::fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&exporter_manifest).unwrap(),
    )
    .unwrap();

    assert_eq!(
        run(
            &src,
            &out,
            1,
            0,
            false,
            DecompileOptions::default(),
            true,
            "lua",
            Some(&manifest_path),
        ),
        1
    );
    assert!(out.join("Workspace/Raw.lua").is_file());
    let parsed: Value = serde_json::from_slice(
        &std::fs::read(out.join(".tovek-analysis/manifest.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(parsed["status"], "partial");
    assert_eq!(parsed["analyzed_scripts"], 1);
    assert_eq!(parsed["failed_scripts"], 0);
    assert_eq!(parsed["manifest_issue_count"], 2);
    assert_eq!(
        parsed["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|diagnostic| diagnostic["status"] == "manifest_issue")
            .count(),
        2
    );
}

#[test]
fn a_failure_has_a_kind_and_what_was_said_of_it() {
    let evidence = vec![DecompileDiagnostic {
        stage: "core".into(),
        code: "a jump into another loop".into(),
        function: "p3".into(),
        message: "prototype 3, pc 7: a jump into another loop".into(),
    }];
    let refused = luau_lifter::DecompileFailure { message: evidence[0].message.clone(), diagnostics: evidence.clone() };
    assert_eq!(classify_failure(&refused.to_string()), ("processing_failed", Some(evidence)));
    let unread = luau_lifter::Request::new(&[99, 0], 1).execute().unwrap_err().to_string();
    assert!(matches!(classify_failure(&unread), ("deserialize", Some(_))), "{unread}");
    assert_eq!(classify_failure("base64: Invalid padding"), ("base64", None));
    assert_eq!(classify_failure("panicked: index out of bounds"), ("panic", None));
}

#[test]
fn duplicate_memo_checks_exact_bytes_and_does_not_reuse_failures() {
    use std::cell::Cell;
    let memo = DuplicateMemo::default();
    let computes = Cell::new(0);
    let hits = Cell::new(0);
    let compute = |bytes: &[u8]| {
        memo.get_or_compute(bytes, || hits.set(hits.get() + 1), || {
            computes.set(computes.get() + 1);
            if bytes == b"bad" { return Err("invalid bytecode".into()); }
            Ok(luau_lifter::DecompileArtifact {
                source: String::from_utf8(bytes.to_vec()).unwrap(), upvalue_analysis: None,
            })
        })
    };
    assert_eq!(compute(b"one").unwrap().source, "one");
    assert_eq!(compute(b"one").unwrap().source, "one");
    // Simulate a fingerprint collision or a changed, reread input.
    assert_eq!(compute(b"two").unwrap().source, "two");
    assert!(compute(b"bad").is_err());
    assert!(compute(b"bad").is_err());
    assert_eq!(compute(b"two").unwrap().source, "two");
    assert_eq!(computes.get(), 4);
    assert_eq!(hits.get(), 2);
}

#[test]
fn invalid_duplicate_wrappers_fail_before_reusing_a_valid_memo() {
    let temp = TestDir::new("invalid-duplicate-memo");
    let work = Work {
        input: temp.0.join("Module.lua"), output: temp.0.join("Module.luau"),
        output_root: temp.0.clone(), rel: "Module.lua".into(), source_rel: "Module.luau".into(),
        kind: WorkKind::RawBytecode, volt_export: None,
    };
    let memo = DuplicateMemo::default();
    memo.get_or_compute(b"a", || panic!("empty memo cannot hit"), || {
        Ok(luau_lifter::DecompileArtifact { source: "return 1".into(), upvalue_analysis: None })
    }).unwrap();
    let mut scratch = Vec::new();
    // YQ== is canonical for b"a". YR== has nonzero trailing bits; YQ lacks
    // required padding. All wrappers must fail even with a matching decoded
    // artifact already in the memo, and repeated failures remain isolated.
    for text in [b"YR==".as_slice(), b"-- duplicate\nY R==\n", b"YQ", b"bad!"] {
        let (outcome, entry, unavailable, source) = process_one_preloaded(
            &work, text, 1, &mut scratch, false, DecompileOptions::default(), None, None, Some(&memo), None,
        );
        assert!(matches!(outcome, Outcome::Fail(reason) if reason.starts_with("base64:")));
        assert!(entry.is_none() && unavailable.is_none() && source.is_none());
        assert!(!work.output.exists());
    }
}
