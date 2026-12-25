use super::*;
use crate::folder::tests::TestDir;
use serde_json::{Value, json};

pub(in crate::folder) fn entry(export_id: &str, relative: &str) -> Value {
    json!({
        "export_id": export_id,
        "ordinal_one_based": 1,
        "name": "Script",
        "class_name": "ModuleScript",
        "full_name": "Workspace.Script",
        "path_segments": [{"name": "Workspace", "class_name": "Workspace"}],
        "dump_path": format!("Dump/{relative}"),
        "dump_relative_path": relative,
        "legacy_candidate_dump_relative_path": relative,
        "path_collision_resolved": false,
        "non_ascii_path_uniquified": false,
        "extraction_kind": "source_fallback",
        "is_bytecode": false,
        "bytecode_analysis_eligible": false,
        "payload_encoding": "base64",
        "status": "saved",
        "raw_size_bytes": 0,
        "payload_size_bytes": 0,
        "diagnostics": []
    })
}

pub(in crate::folder) fn manifest(scripts: Vec<Value>) -> Value {
    json!({
        "schema": "volt-decompile-export-manifest",
        "schema_version": 1,
        "status": "complete",
        "payload_encoding": "base64",
        "counts": {
            "discovered": scripts.len(),
            "saved": scripts.len(),
            "failed": 0,
            "raw_bytecode": 0,
            "source_fallback": scripts.len(),
            "extraction_failure": 0
        },
        "scripts": scripts
    })
}

#[test]
fn malformed_and_case_colliding_saved_entries_are_rejected_deterministically() {
    let temp = TestDir::new("collisions");
    let src = temp.0.join("src");
    let out = temp.0.join("out");
    std::fs::create_dir_all(src.join("Folder")).unwrap();
    std::fs::write(src.join("Folder/A.lua"), b"").unwrap();
    std::fs::write(src.join("Folder/a.LUA"), b"").unwrap();
    let mut malformed = entry("volt-script-000003", "Folder/Missing.lua");
    malformed
        .as_object_mut()
        .unwrap()
        .remove("payload_encoding");
    let value = manifest(vec![
        entry("volt-script-000001", "Folder/A.lua"),
        entry("volt-script-000002", "Folder/a.LUA"),
        malformed,
    ]);
    let manifest_path = src.join(".volt-export-manifest.json");
    std::fs::write(&manifest_path, serde_json::to_vec(&value).unwrap()).unwrap();

    let (_, _, work, inventory) =
        build_work_from_export_manifest(&src, &out, "lua", &manifest_path).unwrap();
    assert!(work.is_empty());
    assert_eq!(inventory.total_scripts, 3);
    assert_eq!(inventory.failed_scripts, 3);
    assert_eq!(
        inventory
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.code)
            .collect::<Vec<_>>(),
        vec![
            "case_colliding_output_path",
            "case_colliding_output_path",
            "malformed_export_entry"
        ]
    );
}

#[test]
fn canonical_output_directory_aliases_are_rejected_before_parallel_writes() {
    let temp = TestDir::new("canonical-output-alias");
    let src = temp.0.join("src");
    let out = temp.0.join("out");
    let real_output_dir = out.join("Real");
    let alias_output_dir = out.join("Alias");
    std::fs::create_dir_all(src.join("Real")).unwrap();
    std::fs::create_dir_all(src.join("Alias")).unwrap();
    std::fs::create_dir_all(&real_output_dir).unwrap();
    std::fs::write(src.join("Real/A.lua"), b"").unwrap();
    std::fs::write(src.join("Alias/A.lua"), b"").unwrap();

    #[cfg(windows)]
    let linked = std::process::Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(&alias_output_dir)
        .arg(&real_output_dir)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&real_output_dir, &alias_output_dir).is_ok();
    if !linked {
        return;
    }

    let manifest_path = src.join(".volt-export-manifest.json");
    std::fs::write(
        &manifest_path,
        serde_json::to_vec(&manifest(vec![
            entry("volt-script-real", "Real/A.lua"),
            entry("volt-script-alias", "Alias/A.lua"),
        ]))
        .unwrap(),
    )
    .unwrap();

    let (_, _, work, inventory) =
        build_work_from_export_manifest(&src, &out, "lua", &manifest_path).unwrap();
    assert!(work.is_empty());
    assert_eq!(inventory.failed_scripts, 2);
    assert!(
        inventory
            .diagnostics
            .iter()
            .all(|diagnostic| { diagnostic.code == "canonical_output_path_alias" })
    );
    assert!(!real_output_dir.join("A.lua").exists());
}

#[test]
fn schema_version_and_payload_encoding_are_authoritative() {
    let temp = TestDir::new("schema-validation");
    let src = temp.0.join("src");
    let out = temp.0.join("out");
    std::fs::create_dir_all(&src).unwrap();
    let manifest_path = src.join(".volt-export-manifest.json");
    let mut value = manifest(vec![]);
    value["payload_encoding"] = json!("raw");
    std::fs::write(&manifest_path, serde_json::to_vec(&value).unwrap()).unwrap();
    assert!(build_work_from_export_manifest(&src, &out, "lua", &manifest_path).is_err());

    value["payload_encoding"] = json!("base64");
    value["schema_version"] = json!(2);
    std::fs::write(&manifest_path, serde_json::to_vec(&value).unwrap()).unwrap();
    assert!(build_work_from_export_manifest(&src, &out, "lua", &manifest_path).is_err());

    value["schema_version"] = json!(1);
    value["status"] = json!("unknown");
    std::fs::write(&manifest_path, serde_json::to_vec(&value).unwrap()).unwrap();
    assert!(build_work_from_export_manifest(&src, &out, "lua", &manifest_path).is_err());
}

#[test]
fn path_escape_and_duplicate_export_ids_are_rejected() {
    let temp = TestDir::new("escape-and-duplicate-id");
    let src = temp.0.join("src");
    let out = temp.0.join("out");
    std::fs::create_dir_all(src.join("Folder")).unwrap();
    std::fs::write(src.join("Folder/A.lua"), b"").unwrap();
    std::fs::write(src.join("Folder/B.lua"), b"").unwrap();
    let value = manifest(vec![
        entry("volt-script-duplicate", "Folder/A.lua"),
        entry("volt-script-duplicate", "Folder/B.lua"),
        entry("volt-script-escape", "../outside.lua"),
    ]);
    let manifest_path = src.join(".volt-export-manifest.json");
    std::fs::write(&manifest_path, serde_json::to_vec(&value).unwrap()).unwrap();

    let (_, _, work, inventory) =
        build_work_from_export_manifest(&src, &out, "lua", &manifest_path).unwrap();
    assert!(work.is_empty());
    assert_eq!(inventory.failed_scripts, 3);
    assert_eq!(
        inventory
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.code)
            .collect::<Vec<_>>(),
        vec![
            "unsafe_dump_relative_path",
            "duplicate_export_id",
            "duplicate_export_id"
        ]
    );
}

#[test]
fn manifest_relative_paths_reject_windows_alternate_stream_syntax() {
    assert!(is_safe_relative_path(Path::new("Folder/A.lua")));
    assert!(!is_safe_relative_path(Path::new("Folder/A.lua:payload")));
    assert!(!is_safe_relative_path(Path::new("Folder/A.lua::$DATA")));
    assert!(!is_safe_relative_path(Path::new("Folder:payload/A.lua")));
    assert!(!is_safe_relative_path(Path::new("C:relative.lua")));
}

#[test]
fn export_manifest_rejects_alternate_stream_path_before_filesystem_resolution() {
    let temp = TestDir::new("reject-ads-manifest-path");
    let src = temp.0.join("src");
    let out = temp.0.join("out");
    std::fs::create_dir_all(&src).unwrap();
    let manifest_path = src.join(".volt-export-manifest.json");
    std::fs::write(
        &manifest_path,
        serde_json::to_vec(&manifest(vec![entry(
            "volt-script-ads",
            "Folder/A.lua::$DATA",
        )]))
        .unwrap(),
    )
    .unwrap();

    let (_, _, work, inventory) =
        build_work_from_export_manifest(&src, &out, "lua", &manifest_path).unwrap();
    assert!(work.is_empty());
    assert_eq!(inventory.failed_scripts, 1);
    assert_eq!(inventory.diagnostics.len(), 1);
    assert_eq!(inventory.diagnostics[0].code, "unsafe_dump_relative_path");
}

#[cfg(windows)]
#[test]
fn existing_ntfs_alternate_stream_is_rejected_without_creating_output() {
    let temp = TestDir::new("reject-existing-ads");
    let src = temp.0.join("src");
    let out = temp.0.join("out");
    std::fs::create_dir_all(src.join("Folder")).unwrap();
    std::fs::write(src.join("Folder/A.lua"), b"ordinary file").unwrap();
    let stream = src.join("Folder/A.lua:tovek-test");
    if std::fs::write(&stream, b"alternate stream").is_err() {
        return;
    }
    assert_eq!(std::fs::read(&stream).unwrap(), b"alternate stream");
    let manifest_path = src.join(".volt-export-manifest.json");
    std::fs::write(
        &manifest_path,
        serde_json::to_vec(&manifest(vec![entry(
            "volt-script-existing-ads",
            "Folder/A.lua:tovek-test",
        )]))
        .unwrap(),
    )
    .unwrap();

    let (_, _, work, inventory) =
        build_work_from_export_manifest(&src, &out, "lua", &manifest_path).unwrap();
    assert!(work.is_empty());
    assert_eq!(inventory.failed_scripts, 1);
    assert_eq!(inventory.diagnostics[0].code, "unsafe_dump_relative_path");
    assert!(!out.join("Folder/A.lua").exists());
}

#[test]
fn duplicate_export_ids_include_failed_and_malformed_raw_entries() {
    let temp = TestDir::new("duplicate-id-before-filtering");
    let src = temp.0.join("src");
    let out = temp.0.join("out");
    std::fs::create_dir_all(src.join("Folder")).unwrap();
    std::fs::write(src.join("Folder/A.lua"), b"").unwrap();

    let mut failed = entry("volt-script-duplicate", "Folder/B.lua");
    failed["status"] = json!("failed");
    let mut malformed = entry("volt-script-duplicate", "Folder/C.lua");
    malformed.as_object_mut().unwrap().remove("class_name");
    let mut value = manifest(vec![
        entry("volt-script-duplicate", "Folder/A.lua"),
        failed,
        malformed,
    ]);
    value["status"] = json!("partial");
    value["counts"]["saved"] = json!(2);
    value["counts"]["failed"] = json!(1);
    let manifest_path = src.join(".volt-export-manifest.json");
    std::fs::write(&manifest_path, serde_json::to_vec(&value).unwrap()).unwrap();

    let (_, _, work, inventory) =
        build_work_from_export_manifest(&src, &out, "lua", &manifest_path).unwrap();
    assert!(work.is_empty());
    assert_eq!(inventory.failed_scripts, 3);
    assert_eq!(inventory.diagnostics.len(), 3);
    let duplicate_diagnostics = inventory
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code == "duplicate_export_id")
        .collect::<Vec<_>>();
    assert_eq!(duplicate_diagnostics.len(), 3);
    assert!(duplicate_diagnostics.iter().all(|diagnostic| {
        diagnostic.export_id.as_deref() == Some("volt-script-duplicate")
    }));
}

#[test]
fn declared_status_and_counts_are_checked() {
    let temp = TestDir::new("status-and-counts");
    let src = temp.0.join("src");
    let out = temp.0.join("out");
    std::fs::create_dir_all(&src).unwrap();
    let mut value = manifest(vec![]);
    value["status"] = json!("partial");
    value["counts"]["saved"] = json!(1);
    let manifest_path = src.join(".volt-export-manifest.json");
    std::fs::write(&manifest_path, serde_json::to_vec(&value).unwrap()).unwrap();

    let (_, _, work, inventory) =
        build_work_from_export_manifest(&src, &out, "lua", &manifest_path).unwrap();
    assert!(work.is_empty());
    assert_eq!(inventory.manifest_issue_count, 2);
    assert_eq!(
        inventory
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.code)
            .collect::<Vec<_>>(),
        vec!["manifest_count_mismatch", "manifest_status_mismatch"]
    );
}

#[test]
fn export_manifest_rejects_oversized_file_before_allocation() {
    let temp = TestDir::new("oversized-export-manifest");
    let src = temp.0.join("src");
    let out = temp.0.join("out");
    std::fs::create_dir_all(&src).unwrap();
    let manifest_path = src.join(".volt-export-manifest.json");
    let file = File::create(&manifest_path).unwrap();
    file.set_len(MAX_EXPORT_MANIFEST_BYTES + 1).unwrap();

    assert!(build_work_from_export_manifest(&src, &out, "lua", &manifest_path).is_err());
}

#[test]
fn export_manifest_rejects_excessive_script_count_during_parse() {
    let temp = TestDir::new("excessive-export-script-count");
    let src = temp.0.join("src");
    let out = temp.0.join("out");
    std::fs::create_dir_all(&src).unwrap();
    let manifest_path = src.join(".volt-export-manifest.json");
    let mut bytes = br#"{"schema":"volt-decompile-export-manifest","schema_version":1,"status":"complete","payload_encoding":"base64","counts":{"discovered":0,"saved":0,"failed":0,"raw_bytecode":0,"source_fallback":0,"extraction_failure":0},"scripts":["#.to_vec();
    for index in 0..=MAX_EXPORT_MANIFEST_SCRIPTS {
        if index != 0 {
            bytes.push(b',');
        }
        bytes.extend_from_slice(b"{}");
    }
    bytes.extend_from_slice(b"]}");
    assert!((bytes.len() as u64) < MAX_EXPORT_MANIFEST_BYTES);
    std::fs::write(&manifest_path, bytes).unwrap();

    assert!(build_work_from_export_manifest(&src, &out, "lua", &manifest_path).is_err());
}

#[test]
fn export_manifest_rejects_excessive_declared_counts() {
    let temp = TestDir::new("excessive-export-declared-count");
    let src = temp.0.join("src");
    let out = temp.0.join("out");
    std::fs::create_dir_all(&src).unwrap();
    let mut value = manifest(vec![]);
    value["counts"]["discovered"] = json!(MAX_EXPORT_MANIFEST_SCRIPTS + 1);
    let manifest_path = src.join(".volt-export-manifest.json");
    std::fs::write(&manifest_path, serde_json::to_vec(&value).unwrap()).unwrap();

    assert!(build_work_from_export_manifest(&src, &out, "lua", &manifest_path).is_err());
}

fn folder_work(rel: &str, source_rel: &str) -> Work {
    Work {
        input: PathBuf::from(rel),
        output: PathBuf::from(source_rel),
        output_root: PathBuf::new(),
        rel: rel.to_string(),
        source_rel: source_rel.to_string(),
        kind: WorkKind::RawBytecode,
        volt_export: None,
        game: 0,
    }
}

#[test]
fn inputs_writing_one_output_all_fail() {
    let mut failures = Vec::new();
    let work = reject_shared_outputs(vec![
        folder_work("A.LUA", "A.luau"),
        folder_work("A.lua", "A.luau"),
        folder_work("B.lua", "B.luau"),
        folder_work("Main.lua", "Main.luau"),
        folder_work("main.lua", "main.luau"),
    ], &mut failures);
    let kept = work.iter().map(|item| item.rel.as_str()).collect::<Vec<_>>();
    failures.sort_by(|left, right| left.rel.cmp(&right.rel));
    let failed = failures.iter().map(|failure| failure.rel.as_str()).collect::<Vec<_>>();
    if cfg!(any(windows, target_os = "macos")) {
        assert_eq!(kept, ["B.lua"]);
        assert_eq!(failed, ["A.LUA", "A.lua", "Main.lua", "main.lua"]);
    } else {
        assert_eq!(kept, ["B.lua", "Main.lua", "main.lua"]);
        assert_eq!(failed, ["A.LUA", "A.lua"]);
    }
    assert!(failures.iter().all(|failure| failure.code == "colliding_output_path"));
    assert_eq!(failures[0].message, "output A.luau is also written by A.lua");
    assert_eq!(failures[1].message, "output A.luau is also written by A.LUA");
}

#[test]
fn folder_inputs_differing_in_extension_case_are_reported() {
    let temp = TestDir::new("extension-case");
    let src = temp.0.join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("A.lua"), b"first").unwrap();
    std::fs::write(src.join("A.LUA"), b"second").unwrap();
    std::fs::write(src.join("B.lua"), b"third").unwrap();
    let (_, _, work, failures) = build_work(&src, &temp.0.join("out")).unwrap();
    let kept = work.iter().map(|item| item.rel.as_str()).collect::<Vec<_>>();
    // A case-insensitive file system keeps a single `A.lua` here.
    if std::fs::read_dir(&src).unwrap().count() == 3 {
        assert_eq!(kept, ["B.lua"]);
        assert_eq!(failures.len(), 2);
    } else {
        assert_eq!(kept, ["A.lua", "B.lua"]);
        assert!(failures.is_empty());
    }
}

#[cfg(unix)]
#[test]
fn unreadable_folder_is_a_failure_not_a_skip() {
    use std::os::unix::fs::PermissionsExt;
    let temp = TestDir::new("unreadable");
    let src = temp.0.join("src");
    let denied = src.join("denied");
    std::fs::create_dir_all(&denied).unwrap();
    std::fs::write(src.join("visible.lua"), b"x").unwrap();
    std::fs::write(denied.join("hidden.lua"), b"x").unwrap();
    std::fs::set_permissions(&denied, std::fs::Permissions::from_mode(0o000)).unwrap();
    let readable = std::fs::read_dir(&denied).is_ok();
    let result = build_work(&src, &temp.0.join("out"));
    std::fs::set_permissions(&denied, std::fs::Permissions::from_mode(0o755)).unwrap();
    if readable {
        return; // root ignores the permission bits
    }
    let (_, _, work, failures) = result.unwrap();
    assert_eq!(work.iter().map(|item| item.rel.as_str()).collect::<Vec<_>>(), ["visible.lua"]);
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].rel, "denied");
    assert_eq!(failures[0].code, "unreadable_source_path");
}
