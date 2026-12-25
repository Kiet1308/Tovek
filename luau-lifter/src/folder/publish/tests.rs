use super::*;
use crate::folder::{
    process::{Done, Outcome},
    tests::{TestDir, process_one},
    work::WorkKind,
};
use base64::prelude::*;

#[test]
fn outputs_are_written_only_where_they_differ() {
    let temp = TestDir::new("write-fresh");
    let path = temp.0.join("out.luau");
    for bytes in [b"return 1\n".as_slice(), b"return 22\n", b"r\n"] {
        write_fresh(&temp.0, &path, bytes).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }
    let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    std::fs::File::options().write(true).open(&path).unwrap().set_modified(old).unwrap();
    write_fresh(&temp.0, &path, b"r\n").unwrap();
    assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), old);
    write_fresh(&temp.0, &path, b"s\n").unwrap();
    assert_ne!(std::fs::metadata(&path).unwrap().modified().unwrap(), old);

    // What cannot be written is told, and leaves nothing beside it.
    let folder = temp.0.join("folder.luau");
    std::fs::create_dir(&folder).unwrap();
    let (done, failed) = OutputWriter::scope(&temp.0, |writer| {
        writer.write(&path, b"t\n".to_vec());
        writer.write(&folder, b"t\n".to_vec());
        7
    });
    let failed: Vec<_> = failed.iter().map(|(path, error)| (path, error.to_string())).collect();
    assert_eq!((done, failed), (7, vec![(&folder, "a folder is in its place".to_string())]));
    assert_eq!(std::fs::read(&path).unwrap(), b"t\n");
    assert_eq!(std::fs::read_dir(&temp.0).unwrap().count(), 2);
}

#[test]
fn every_output_is_written_whoever_sends_it() {
    let temp = TestDir::new("many-outputs");
    let root = std::fs::canonicalize(&temp.0).unwrap();
    let path = |at: usize| root.join(format!("{}/{}/{at}.luau", at % 7, at % 3));
    // None is there, all are, and half of them are others.
    for round in 0..3 {
        let text = |at: usize| format!("return {}\n", if round == 2 { at / 2 * 2 } else { at }).repeat(at % 40).into_bytes();
        let ((), failed) = OutputWriter::scope(&root, |writer| {
            std::thread::scope(|scope| {
                for first in 0..4 {
                    scope.spawn(move || (first..800).step_by(4).for_each(|at| writer.write(&path(at), text(at))));
                }
            });
        });
        assert!(failed.is_empty(), "{failed:?}");
        for at in 0..800 {
            assert_eq!(std::fs::read(path(at)).unwrap(), text(at), "round {round}, {at}");
        }
    }
}

#[test]
fn concurrent_atomic_writes_prepare_before_serialized_publication() {
    let directory = TestDir::new("parallel-publication");
    let root = std::fs::canonicalize(&directory.0).unwrap();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let mut releases = Vec::new();
    std::thread::scope(|scope| {
        for index in 0..4 {
            let root = &root;
            let ready_tx = ready_tx.clone();
            let (release_tx, release_rx) = std::sync::mpsc::channel();
            releases.push(release_tx);
            scope.spawn(move || {
                let path = root.join(format!("{index}.txt"));
                atomic_write_contained_guarded(root, &path, b"prepared", true, || {
                    assert!(!path.exists(), "published before obtaining guard");
                    ready_tx.send(()).unwrap();
                    release_rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
                    Ok(())
                }).unwrap();
                assert_eq!(std::fs::read(path).unwrap(), b"prepared");
            });
        }
        // All four writers must reach the guard without waiting for any
        // earlier writer to publish. No global lock covers file writes.
        for _ in 0..4 {
            ready_rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        }
        for release in releases { release.send(()).unwrap(); }
    });
}

#[cfg(windows)]
#[test]
fn parent_junction_swap_cannot_redirect_raw_fallback_or_empty_publication() {
    use crate::folder::work::{
        build_work_from_export_manifest,
        tests::{entry, manifest},
    };
    use serde_json::json;
    let temp = TestDir::new("source-parent-junction-swap");
    let src = temp.0.join("src");
    let out = temp.0.join("out");
    let output_parent = out.join("Workspace");
    let outside = temp.0.join("outside");
    std::fs::create_dir_all(src.join("Workspace")).unwrap();
    std::fs::create_dir_all(&output_parent).unwrap();
    std::fs::create_dir_all(&outside).unwrap();

    let bytecode = include_bytes!("../../../tests/fixtures/upvalue_analysis_nested_g0.luaubc");
    let raw_payload = BASE64_STANDARD.encode(bytecode);
    let fallback_source = b"return 'fallback'";
    let fallback_payload = BASE64_STANDARD.encode(fallback_source);
    std::fs::write(src.join("Workspace/Raw.lua"), &raw_payload).unwrap();
    std::fs::write(src.join("Workspace/Empty.lua"), b"").unwrap();
    std::fs::write(src.join("Workspace/Fallback.lua"), &fallback_payload).unwrap();

    let mut raw = entry("volt-script-raw", "Workspace/Raw.lua");
    raw["extraction_kind"] = json!("raw_bytecode");
    raw["is_bytecode"] = json!(true);
    raw["bytecode_analysis_eligible"] = json!(true);
    raw["raw_size_bytes"] = json!(bytecode.len());
    raw["payload_size_bytes"] = json!(raw_payload.len());
    let mut empty = entry("volt-script-empty", "Workspace/Empty.lua");
    empty["extraction_kind"] = json!("raw_bytecode");
    empty["is_bytecode"] = json!(true);
    empty["bytecode_analysis_eligible"] = json!(true);
    let mut fallback = entry("volt-script-fallback", "Workspace/Fallback.lua");
    fallback["raw_size_bytes"] = json!(fallback_source.len());
    fallback["payload_size_bytes"] = json!(fallback_payload.len());
    let mut value = manifest(vec![raw, empty, fallback]);
    value["counts"]["raw_bytecode"] = json!(2);
    value["counts"]["source_fallback"] = json!(1);
    let manifest_path = src.join(".volt-export-manifest.json");
    std::fs::write(&manifest_path, serde_json::to_vec(&value).unwrap()).unwrap();

    // Manifest parsing validates this genuine parent. Swap it only after
    // work construction to exercise the publication boundary itself.
    let (_, _, work, inventory) =
        build_work_from_export_manifest(&src, &out, "lua", &manifest_path).unwrap();
    assert_eq!(inventory.failed_scripts, 0);
    assert_eq!(work.len(), 3);
    let parked = out.join("Workspace-parked");
    std::fs::rename(&output_parent, &parked).unwrap();
    let linked = std::process::Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(&output_parent)
        .arg(&outside)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if !linked {
        std::fs::rename(&parked, &output_parent).unwrap();
        return;
    }

    for work in &work {
        let outcome = process_one(work, None).outcome;
        assert!(
            matches!(outcome, Outcome::Fail(_)),
            "{} unexpectedly published through swapped parent",
            work.rel
        );
    }
    assert!(std::fs::read_dir(&outside).unwrap().next().is_none());
    std::fs::remove_dir(&output_parent).unwrap();
    std::fs::rename(&parked, &output_parent).unwrap();
}

#[cfg(windows)]
#[test]
fn held_parent_handles_block_a_swap_between_temp_creation_and_rename() {
    use std::sync::{Arc, Mutex};

    let temp = TestDir::new("mid-publication-parent-swap");
    let root = std::fs::canonicalize(&temp.0).unwrap();
    let parent = root.join("Workspace");
    let parked = root.join("Workspace-parked");
    std::fs::create_dir(&parent).unwrap();
    let swap_result = Arc::new(Mutex::new(None));
    let captured_result = Arc::clone(&swap_result);
    let captured_parent = parent.clone();
    let captured_parked = parked.clone();
    windows::set_before_rename_hook(move || {
        *captured_result.lock().unwrap() =
            Some(std::fs::rename(&captured_parent, &captured_parked));
    });

    let destination = parent.join("Result.lua");
    atomic_write_contained(&root, &destination, b"return 42\n", false).unwrap();
    let attempted_swap = swap_result.lock().unwrap().take().unwrap();
    assert!(
        attempted_swap.is_err(),
        "an output parent was renamed while its publication handle was held"
    );
    assert_eq!(std::fs::read(destination).unwrap(), b"return 42\n");
    assert!(!parked.exists());
}

#[cfg(windows)]
#[test]
fn contained_no_replace_rejects_a_destination_created_after_temp_write() {
    let temp = TestDir::new("contained-late-destination");
    let root = std::fs::canonicalize(&temp.0).unwrap();
    let parent = root.join("Workspace");
    std::fs::create_dir(&parent).unwrap();
    let destination = parent.join("Result.lua");
    let hook_destination = destination.clone();
    windows::set_before_rename_hook(move || {
        std::fs::write(hook_destination, b"late user file").unwrap();
    });

    let error = atomic_write_contained(&root, &destination, b"generated", false).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(std::fs::read(&destination).unwrap(), b"late user file");
    assert!(std::fs::read_dir(&parent).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".tmp")
    }));
}

#[test]
fn torn_contained_content_addressed_file_is_replaced_whole() {
    let temp = TestDir::new("content-addressed-torn");
    let root = std::fs::canonicalize(&temp.0).unwrap();
    let path = root.join("sidecar.json");
    let bytes = b"{\"schema_version\":2}
";
    let digest = sha256_hex(bytes);
    std::fs::write(&path, &bytes[..7]).unwrap();
    write_content_addressed_file(&root, &path, bytes, &digest).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    write_content_addressed_file(&root, &path, bytes, &digest).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
}

#[test]
fn a_temporary_file_is_never_one_that_somebody_planted() {
    let temp = TestDir::new("atomic-temp-planted");
    let root = std::fs::canonicalize(&temp.0).unwrap();
    let target = root.join("attacker-target");
    std::fs::write(&target, b"attacker").unwrap();
    let planted = [0, 1].map(|id| root.join(format!(".{}.{id}.tmp", std::process::id())));
    std::fs::hard_link(&target, &planted[0]).unwrap();
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_file(&target, &planted[1]);
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&target, &planted[1]);

    let parent = open_folder(&root, &root, false).unwrap();
    let (file, name) = create_temp(&parent, b"ours", true, &AtomicU64::new(0)).unwrap();
    drop(file);

    assert_eq!(name, format!(".{}.{}.tmp", std::process::id(), if linked.is_ok() { 2 } else { 1 }));
    assert_eq!(std::fs::read(root.join(name)).unwrap(), b"ours");
    assert_eq!(std::fs::read(&target).unwrap(), b"attacker");
    assert_eq!(std::fs::read(&planted[0]).unwrap(), b"attacker");
}

#[test]
fn analysis_empty_raw_output_replaces_a_hardlink_without_truncating_its_target() {
    let temp = TestDir::new("analysis-empty-raw-hardlink");
    let input = temp.0.join("empty-bytecode.lua");
    let output = temp.0.join("out/empty.lua");
    let target = temp.0.join("hardlink-target.lua");
    std::fs::write(&input, b"").unwrap();
    std::fs::write(&target, b"attacker-owned content").unwrap();
    std::fs::create_dir_all(output.parent().unwrap()).unwrap();
    std::fs::hard_link(&target, &output).unwrap();
    let mut original_target = File::open(&target).unwrap();
    let work = Work {
        input,
        output: output.clone(),
        output_root: temp.0.join("out"),
        rel: "empty-bytecode.lua".to_string(),
        source_rel: "empty.lua".to_string(),
        kind: WorkKind::RawBytecode,
        volt_export: None,
        game: 0,
    };

    let Done { outcome, entry, unavailable, record } = process_one(&work, Some(&temp.0.join("out/.tovek-analysis")));

    assert!(
        matches!(outcome, Outcome::Skipped),
        "unexpected outcome: {}",
        match &outcome {
            Outcome::Ok => "ok".to_string(),
            Outcome::Skipped => "skipped".to_string(),
            Outcome::Fail(error) => format!("fail: {error}"),
        }
    );
    assert!(entry.is_none());
    assert!(unavailable.is_none());
    assert!(record.is_some());
    assert_eq!(std::fs::read(&output).unwrap(), b"");
    assert_eq!(std::fs::read(&target).unwrap(), b"attacker-owned content");
    let mut original_content = String::new();
    std::io::Read::read_to_string(&mut original_target, &mut original_content).unwrap();
    assert_eq!(original_content, "attacker-owned content");
}

#[test]
fn analysis_empty_raw_output_replaces_a_symlink_without_truncating_its_target() {
    let temp = TestDir::new("analysis-empty-raw-symlink");
    let input = temp.0.join("empty-bytecode.lua");
    let output = temp.0.join("out/empty.lua");
    let target = temp.0.join("symlink-target.lua");
    std::fs::write(&input, b"").unwrap();
    std::fs::write(&target, b"attacker-owned content").unwrap();
    std::fs::create_dir_all(output.parent().unwrap()).unwrap();
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_file(&target, &output).is_ok();
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&target, &output).is_ok();
    if !linked {
        return;
    }
    let mut original_target = File::open(&target).unwrap();
    let work = Work {
        input,
        output: output.clone(),
        output_root: temp.0.join("out"),
        rel: "empty-bytecode.lua".to_string(),
        source_rel: "empty.lua".to_string(),
        kind: WorkKind::RawBytecode,
        volt_export: None,
        game: 0,
    };

    let Done { outcome, entry, unavailable, record } = process_one(&work, Some(&temp.0.join("out/.tovek-analysis")));

    assert!(matches!(outcome, Outcome::Skipped));
    assert!(entry.is_none());
    assert!(unavailable.is_none());
    assert!(record.is_some());
    assert!(
        !std::fs::symlink_metadata(&output)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(std::fs::read(&output).unwrap(), b"");
    assert_eq!(std::fs::read(&target).unwrap(), b"attacker-owned content");
    let mut original_content = String::new();
    std::io::Read::read_to_string(&mut original_target, &mut original_content).unwrap();
    assert_eq!(original_content, "attacker-owned content");
}

#[test]
fn content_addressed_publication_is_concurrently_no_clobber() {
    let temp = TestDir::new("content-addressed-concurrent-publish");
    let root = std::fs::canonicalize(&temp.0).unwrap();
    let destination = root.join("winner.json");
    let barrier = std::sync::Barrier::new(2);
    let publish = |bytes: &[u8]| {
        barrier.wait();
        atomic_write_contained(&root, &destination, bytes, false)
    };
    let (first, second) = std::thread::scope(|scope| {
        let first = scope.spawn(|| publish(b"first"));
        (publish(b"second"), first.join().unwrap())
    });
    let mut results = [first, second];
    results.sort_by_key(Result::is_err);
    assert!(results[0].is_ok(), "{results:?}");
    assert!(results[1].as_ref().is_err_and(|error| error.kind() == std::io::ErrorKind::AlreadyExists), "{results:?}");
    assert!(matches!(&std::fs::read(destination).unwrap()[..], b"first" | b"second"));
}

#[test]
fn generation_lock_child_process() {
    let (Ok(root), Ok(started), Ok(acquired)) = (
        std::env::var("TOVEK_TEST_GENERATION_LOCK_ROOT"),
        std::env::var("TOVEK_TEST_GENERATION_LOCK_STARTED"),
        std::env::var("TOVEK_TEST_GENERATION_LOCK_ACQUIRED"),
    ) else {
        return;
    };
    std::fs::write(started, b"started").unwrap();
    let _lock = acquire_output_generation_lock(Path::new(&root)).unwrap();
    std::fs::write(acquired, b"acquired").unwrap();
}

#[test]
fn generation_lock_serializes_independent_processes() {
    let temp = TestDir::new("generation-cross-process-lock");
    let out = temp.0.join("out");
    let started = temp.0.join("child-started");
    let acquired = temp.0.join("child-acquired");
    std::fs::create_dir_all(&out).unwrap();
    let out_root = std::fs::canonicalize(&out).unwrap();
    let first_lock = acquire_output_generation_lock(&out_root).unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "folder::publish::tests::generation_lock_child_process",
            "--nocapture",
        ])
        .env("TOVEK_TEST_GENERATION_LOCK_ROOT", &out_root)
        .env("TOVEK_TEST_GENERATION_LOCK_STARTED", &started)
        .env("TOVEK_TEST_GENERATION_LOCK_ACQUIRED", &acquired)
        .spawn()
        .unwrap();
    for _ in 0..200 {
        if started.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        started.exists(),
        "child process did not reach lock acquisition"
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(
        !acquired.exists(),
        "child bypassed the held generation lock"
    );
    drop(first_lock);
    assert!(child.wait().unwrap().success());
    assert!(acquired.exists());
}

#[test]
fn generation_lock_creates_a_fresh_output_root() {
    let temp = TestDir::new("generation-lock-fresh-output");
    let out = temp.0.join("new-output");
    assert!(!out.exists());

    let _lock = acquire_output_generation_lock(&out).unwrap();

    assert!(out.is_dir());
    assert!(out.join(".tovek-output.lock").is_file());
}

#[cfg(windows)]
#[test]
fn generation_lock_file_and_root_cannot_be_replaced_while_held() {
    let temp = TestDir::new("generation-lock-replacement");
    let out = temp.0.join("out");
    let parked_lock = temp.0.join("parked.lock");
    let parked_root = temp.0.join("parked-root");
    let lock = acquire_output_generation_lock(&out).unwrap();

    assert!(
        std::fs::rename(out.join(".tovek-output.lock"), &parked_lock).is_err(),
        "held lock file must deny rename/recreate bypasses"
    );
    assert!(
        std::fs::rename(&out, &parked_root).is_err(),
        "held output-root handle must deny path replacement"
    );
    assert!(!parked_lock.exists());
    assert!(!parked_root.exists());
    drop(lock);
}

#[test]
fn non_analysis_writer_can_invalidate_manifest_without_deleting_sidecars() {
    let temp = TestDir::new("invalidate-analysis-manifest");
    let out = temp.0.join("out");
    let analysis = out.join(".tovek-analysis");
    let sidecar = analysis.join("scripts/sidecar.json");
    std::fs::create_dir_all(sidecar.parent().unwrap()).unwrap();
    std::fs::write(analysis.join("manifest.json"), b"manifest").unwrap();
    std::fs::write(analysis.join("source-write-provenance.json"), b"provenance").unwrap();
    std::fs::write(&sidecar, b"sidecar").unwrap();
    let out_root = std::fs::canonicalize(&out).unwrap();
    let _lock = acquire_output_generation_lock(&out_root).unwrap();

    invalidate_analysis_manifest(&out_root).unwrap();

    assert!(!analysis.join("manifest.json").exists());
    assert!(!analysis.join("source-write-provenance.json").exists());
    assert_eq!(std::fs::read(sidecar).unwrap(), b"sidecar");
}

#[cfg(windows)]
#[test]
fn invalidation_holds_parent_handles_across_deletion() {
    use std::sync::{Arc, Mutex};

    let temp = TestDir::new("invalidation-parent-swap");
    let out = temp.0.join("out");
    let analysis = out.join(".tovek-analysis");
    let parked = out.join("analysis-parked");
    std::fs::create_dir_all(&analysis).unwrap();
    std::fs::write(analysis.join("source-write-provenance.json"), b"old").unwrap();
    std::fs::write(analysis.join("manifest.json"), b"old").unwrap();
    let out_root = std::fs::canonicalize(&out).unwrap();
    let result = Arc::new(Mutex::new(None));
    let captured_result = Arc::clone(&result);
    let captured_analysis = analysis.clone();
    let captured_parked = parked.clone();
    windows::set_before_delete_hook(move || {
        *captured_result.lock().unwrap() =
            Some(std::fs::rename(&captured_analysis, &captured_parked));
    });

    invalidate_analysis_manifest(&out_root).unwrap();

    assert!(result.lock().unwrap().take().unwrap().is_err());
    assert!(!analysis.join("source-write-provenance.json").exists());
    assert!(!analysis.join("manifest.json").exists());
    assert!(!parked.exists());
}

#[cfg(windows)]
#[test]
fn invalidation_does_not_follow_a_reparse_file() {
    let temp = TestDir::new("invalidation-reparse-file");
    let out = temp.0.join("out");
    let analysis = out.join(".tovek-analysis");
    let outside = temp.0.join("outside.json");
    std::fs::create_dir_all(&analysis).unwrap();
    std::fs::write(&outside, b"outside").unwrap();
    if std::os::windows::fs::symlink_file(
        &outside,
        analysis.join("source-write-provenance.json"),
    )
    .is_err()
    {
        return;
    }
    let out_root = std::fs::canonicalize(&out).unwrap();

    assert!(invalidate_analysis_manifest(&out_root).is_err());
    assert_eq!(std::fs::read(outside).unwrap(), b"outside");
}

/// `out/Alias -> out/Real` would make `Real/Item` and `Alias/Item` one
/// file: a directory link under the output root refuses the run.
#[cfg(unix)]
#[test]
fn directory_links_under_the_output_root_are_refused() {
    let temp = TestDir::new("directory-link");
    let real = temp.0.join("Real");
    std::fs::create_dir_all(&real).unwrap();
    std::os::unix::fs::symlink(&real, temp.0.join("Alias")).unwrap();
    let work = |directory: &str| Work {
        input: temp.0.join("input.lua"),
        output: temp.0.join(directory).join("Item.luau"),
        output_root: temp.0.clone(),
        rel: format!("{directory}/Item.lua"),
        source_rel: format!("{directory}/Item.luau"),
        kind: WorkKind::SourceFallback,
        volt_export: None,
        game: 0,
    };
    assert!(check_folders(&[work("Real")]).is_ok());
    assert!(check_folders(&[work("Real"), work("Alias")]).is_err());
}

/// Windows lets nobody rename a folder that is open. Elsewhere what is written
/// stays in the folder that was opened.
#[cfg(unix)]
#[test]
fn a_folder_that_is_swapped_for_a_link_is_never_followed() {
    let temp = TestDir::new("swapped-folder");
    let root = std::fs::canonicalize(&temp.0).unwrap().join("out");
    let [folder, parked, outside] = [root.join("Workspace"), root.join("Parked"), temp.0.join("outside")];
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&outside).unwrap();
    let open = open_folder(&root, &folder, true).unwrap();
    std::fs::rename(&folder, &parked).unwrap();
    std::os::unix::fs::symlink(&outside, &folder).unwrap();

    write_into(&open, &folder.join("A.luau"), b"a", true, false, || Ok(())).unwrap();
    assert_eq!(std::fs::read(parked.join("A.luau")).unwrap(), b"a");
    for name in ["B.luau", "Below/C.luau"] {
        assert!(write_fresh(&root, &folder.join(name), b"b").is_err(), "{name}");
    }
    // Nor is a file that is one, whether it leads somewhere or not.
    std::fs::write(outside.join("D.luau"), b"d").unwrap();
    for name in ["D.luau", "E.luau"] {
        std::os::unix::fs::symlink(outside.join(name), parked.join(name)).unwrap();
        write_fresh(&root, &parked.join(name), b"ours").unwrap();
        assert_eq!(std::fs::read(parked.join(name)).unwrap(), b"ours");
    }
    let left: Vec<_> = std::fs::read_dir(&outside).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!((left, std::fs::read(outside.join("D.luau")).unwrap()), (vec!["D.luau".into()], b"d".to_vec()));
}

/// Plain mode writes the output directly, as a new file: a hard link left
/// at the output path keeps its old contents instead of taking the write.
#[test]
fn source_fallback_without_analysis_writes_a_fresh_file() {
    let temp = TestDir::new("fallback-direct-write");
    let input = temp.0.join("input.lua");
    let output = temp.0.join("output.lua");
    let hard_link = temp.0.join("output-hard-link.lua");
    let source = b"return 42";
    std::fs::write(&input, BASE64_STANDARD.encode(source)).unwrap();
    std::fs::write(&output, b"old").unwrap();
    std::fs::hard_link(&output, &hard_link).unwrap();
    let work = Work {
        input,
        output,
        output_root: temp.0.clone(),
        rel: "input.lua".to_string(),
        source_rel: "output.lua".to_string(),
        kind: WorkKind::SourceFallback,
        volt_export: None,
        game: 0,
    };

    assert!(matches!(
        process_one(&work, None).outcome,
        Outcome::Ok
    ));
    assert_eq!(std::fs::read(&work.output).unwrap(), source);
    assert_eq!(std::fs::read(hard_link).unwrap(), b"old");
}

#[test]
fn analysis_directory_symlink_escape_is_rejected_when_supported() {
    let temp = TestDir::new("analysis-symlink-escape");
    let out = temp.0.join("out");
    let outside = temp.0.join("outside");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let link = out.join(".tovek-analysis");
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_dir(&outside, &link).is_ok();
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&outside, &link).is_ok();
    if !linked {
        return;
    }
    let out_root = std::fs::canonicalize(&out).unwrap();
    assert!(prepare_analysis_root(&out_root).is_err());

    // Unix exposes directory symlinks as symlink files, so `remove_dir`
    // returns ENOTDIR even though the link itself is valid.  Windows
    // requires the directory-specific removal API for the same fixture.
    #[cfg(windows)]
    std::fs::remove_dir(&link).unwrap();
    #[cfg(unix)]
    std::fs::remove_file(&link).unwrap();
    std::fs::create_dir_all(&link).unwrap();
    let scripts_link = link.join("scripts");
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(&outside, &scripts_link).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &scripts_link).unwrap();
    assert!(prepare_analysis_root(&out_root).is_err());
}
