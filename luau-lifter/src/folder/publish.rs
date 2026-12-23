//! Files under the folder of a run: written whole or not at all, never through
//! a link somebody put there, and by one run at a time.

#[cfg(test)]
mod tests;
#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub(super) use windows::HeldDirectories;

use super::work::{Work, validate_existing_output_chain};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::File;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static ATOMIC_WRITE_TEMP_ID: AtomicU64 = AtomicU64::new(0);

pub(super) fn prepare_analysis_root(out_root: &Path) -> Result<PathBuf, String> {
    let requested_root = out_root.join(".tovek-analysis");
    validate_existing_output_chain(out_root, &requested_root)?;
    #[cfg(windows)]
    windows::ensure_directory(out_root, &requested_root.join("scripts"))
        .map_err(|error| format!("create analysis directories: {error}"))?;
    #[cfg(not(windows))]
    std::fs::create_dir_all(requested_root.join("scripts"))
        .map_err(|error| format!("create analysis directories: {error}"))?;
    let analysis_root = std::fs::canonicalize(&requested_root)
        .map_err(|error| format!("resolve analysis directory: {error}"))?;
    if !analysis_root.starts_with(out_root) {
        return Err(format!(
            "Analysis directory {} resolves outside output root {}",
            requested_root.display(),
            out_root.display()
        ));
    }
    validate_analysis_scripts_root(&analysis_root)?;
    Ok(analysis_root)
}

pub(super) struct GenerationLock {
    // Goes first: the next run may begin when the file is unlocked.
    #[cfg(windows)]
    _held: HeldDirectories,
    _file: File,
    // On Windows this handle denies delete-sharing for the output root, so the
    // path cannot be renamed and recreated around the held lock file.
    _root_directory: Option<File>,
    output_root: PathBuf,
}

impl GenerationLock {
    pub(super) fn output_root(&self) -> &Path {
        &self.output_root
    }
}

pub(super) fn acquire_output_generation_lock(out_root: &Path) -> Result<GenerationLock, String> {
    std::fs::create_dir_all(out_root)
        .map_err(|error| format!("create output root before locking: {error}"))?;
    let canonical_root = std::fs::canonicalize(out_root)
        .map_err(|error| format!("resolve output root before locking: {error}"))?;
    #[cfg(not(windows))]
    let lock_path = canonical_root.join(".tovek-output.lock");
    #[cfg(windows)]
    let (file, root_directory) = windows::open_generation_lock(&canonical_root)
        .map_err(|error| format!("open output generation lock: {error}"))?;
    #[cfg(not(windows))]
    let (file, root_directory) = {
        validate_existing_output_chain(&canonical_root, &lock_path)?;
        if let Ok(metadata) = std::fs::symlink_metadata(&lock_path) {
            if metadata.file_type().is_symlink() || !metadata.is_file() {
                return Err(format!(
                    "Output generation lock {} is not a regular file",
                    lock_path.display()
                ));
            }
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .open(&lock_path)
            .map_err(|error| format!("open output generation lock: {error}"))?;
        let canonical_lock = std::fs::canonicalize(&lock_path)
            .map_err(|error| format!("resolve output generation lock: {error}"))?;
        if !canonical_lock.starts_with(&canonical_root) {
            return Err(format!(
                "Output generation lock {} resolves outside output root {}",
                lock_path.display(),
                canonical_root.display()
            ));
        }
        (file, None)
    };
    file.lock()
        .map_err(|error| format!("lock output generation: {error}"))?;
    #[cfg(not(windows))]
    validate_existing_output_chain(&canonical_root, &lock_path)?;
    Ok(GenerationLock {
        #[cfg(windows)]
        _held: HeldDirectories::new(&canonical_root),
        _file: file,
        _root_directory: root_directory,
        output_root: canonical_root,
    })
}

pub(super) fn invalidate_analysis_manifest(out_root: &Path) -> Result<(), String> {
    // Remove provenance first: if invalidation is interrupted, consumers may
    // still use the old manifest, but can never mistake old recovery data for
    // the generation that is about to start writing sources.
    for (name, description) in [
        ("source-write-provenance.json", "source-write provenance"),
        ("manifest.json", "analysis manifest"),
    ] {
        let path = out_root.join(".tovek-analysis").join(name);
        #[cfg(windows)]
        {
            match windows::remove_regular_file(out_root, &path) {
                Ok(()) => continue,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => {
                    return Err(format!(
                        "invalidate previous {description} {}: {error}",
                        path.display()
                    ));
                }
            }
        }
        #[cfg(not(windows))]
        validate_existing_output_chain(out_root, &path)?;
        #[cfg(not(windows))]
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => {
                return Err(format!(
                    "Existing {description} {} is not a regular file",
                    path.display()
                ));
            }
            Ok(_) => std::fs::remove_file(&path)
                .map_err(|error| format!("invalidate previous {description}: {error}"))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!(
                    "inspect previous {description} {}: {error}",
                    path.display()
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn validate_analysis_scripts_root(analysis_root: &Path) -> Result<PathBuf, String> {
    validate_analysis_root_for_write(analysis_root)?;
    let requested_scripts = analysis_root.join("scripts");
    let scripts_root = std::fs::canonicalize(&requested_scripts)
        .map_err(|error| format!("resolve analysis scripts directory: {error}"))?;
    if !scripts_root.starts_with(analysis_root) {
        return Err(format!(
            "Analysis scripts directory {} resolves outside analysis root {}",
            requested_scripts.display(),
            analysis_root.display()
        ));
    }
    Ok(scripts_root)
}

pub(super) fn validate_analysis_root_for_write(analysis_root: &Path) -> Result<(), String> {
    let canonical = std::fs::canonicalize(analysis_root)
        .map_err(|error| format!("resolve analysis root before write: {error}"))?;
    if canonical != analysis_root {
        return Err(format!(
            "Analysis root {} changed or now resolves to {}",
            analysis_root.display(),
            canonical.display()
        ));
    }
    Ok(())
}

/// Writes `bytes` to `path` without writing through a link: a symbolic or
/// hard link left in the output tree would carry the write into another file
/// (an input, or another output), so it is replaced by a new file. A plain
/// file only this path names is rewritten in place, and a new path costs one
/// call, as a plain write does. A file that already holds `bytes` is left as
/// it is: reading it back is some thirty times cheaper than writing it.
pub(super) fn write_fresh(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::{Read, Seek, Write};
    let holds = |file: &mut std::fs::File| -> std::io::Result<bool> {
        if file.metadata()?.len() != bytes.len() as u64 {
            return Ok(false);
        }
        let mut written = Vec::with_capacity(bytes.len());
        file.take(bytes.len() as u64 + 1).read_to_end(&mut written)?;
        Ok(written == bytes)
    };
    let create = || std::fs::OpenOptions::new().write(true).create_new(true).open(path);
    let mut file = match create() {
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => match open_unaliased(path) {
            Some(mut file) => {
                if holds(&mut file)? {
                    return Ok(());
                }
                file.set_len(0)?;
                file.rewind()?;
                file
            }
            None => {
                std::fs::remove_file(path)?;
                create()?
            }
        },
        result => result?,
    };
    file.write_all(bytes)
}

/// Threads writing the outputs of a folder run. Creating a file takes several
/// times as long as decompiling the script, and most of it is waiting, so more
/// than eight at once gain nothing.
pub(super) struct OutputWriter<'a> {
    jobs: std::sync::mpsc::Sender<(PathBuf, Vec<u8>)>,
    pending: &'a std::sync::atomic::AtomicUsize,
}

impl OutputWriter<'_> {
    /// Output bytes waiting to be written; past them a worker writes its own.
    const PENDING_LIMIT: usize = 64 << 20;

    /// Run `work` with writer threads, and return its result with the outputs
    /// that could not be written.
    pub(super) fn scope<R>(work: impl FnOnce(&OutputWriter) -> R) -> (R, rustc_hash::FxHashMap<PathBuf, std::io::Error>) {
        use std::sync::{Mutex, atomic::AtomicUsize, atomic::Ordering::Relaxed};
        let (jobs, queue) = std::sync::mpsc::channel::<(PathBuf, Vec<u8>)>();
        let (queue, pending, failed) = (Mutex::new(queue), AtomicUsize::new(0), Mutex::new(rustc_hash::FxHashMap::default()));
        let result = std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    loop {
                        let job = queue.lock().unwrap().recv();
                        let Ok((path, bytes)) = job else { break };
                        let written = write_fresh(&path, &bytes);
                        pending.fetch_sub(bytes.len(), Relaxed);
                        if let Err(error) = written {
                            failed.lock().unwrap().insert(path, error);
                        }
                    }
                });
            }
            // Dropped after `work`: the writers end with the last job.
            let writer = OutputWriter { jobs, pending: &pending };
            work(&writer)
        });
        (result, failed.into_inner().unwrap())
    }

    pub(super) fn write(&self, path: &Path, bytes: Vec<u8>) -> std::io::Result<()> {
        use std::sync::atomic::Ordering::Relaxed;
        if self.pending.fetch_add(bytes.len(), Relaxed) > Self::PENDING_LIMIT {
            self.pending.fetch_sub(bytes.len(), Relaxed);
            return write_fresh(path, &bytes);
        }
        self.jobs.send((path.to_path_buf(), bytes)).map_err(std::io::Error::other)
    }
}

/// The plain file at `path`, opened for writing without following a link,
/// when no other name shares its contents.
fn open_unaliased(path: &Path) -> Option<std::fs::File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        let file = std::fs::OpenOptions::new().read(true).write(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(path).ok()?;
        windows::is_unaliased_file(&file).then_some(file)
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = std::fs::symlink_metadata(path).ok()?;
        (metadata.is_file() && metadata.nlink() == 1).then(|| std::fs::OpenOptions::new().read(true).write(true).open(path).ok())?
    }
}

/// Makes `dir`, the output root or one below it, whose parent is there. None
/// below the root may be a symbolic link, as on Windows, where each is opened
/// without following a reparse point: a link could make two outputs one file
/// (`out/B -> out/A`) or lead out of the root.
#[cfg(not(windows))]
fn make_directory(root: &Path, dir: &Path) -> std::io::Result<()> {
    if dir == root {
        return std::fs::create_dir_all(dir);
    }
    match std::fs::create_dir(dir) {
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let found = std::fs::symlink_metadata(dir)?.file_type();
            if found.is_symlink() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("output directory {} is a symbolic link", dir.display()),
                ));
            }
            if found.is_dir() { Ok(()) } else { Err(error) }
        }
        result => result,
    }
}

/// Makes and checks every directory the outputs need, each once, before the
/// first output is written.
pub(super) fn precreate_dirs(work: &[Work]) -> Result<(), i32> {
    let mut made: HashSet<&Path> = HashSet::new();
    for w in work {
        let folders = w.output.parent().into_iter().flat_map(Path::ancestors);
        // Those that no earlier output had need of, the outermost last.
        let new: Vec<&Path> = folders.take_while(|&dir| dir.starts_with(&w.output_root) && made.insert(dir)).collect();
        for dir in new.into_iter().rev() {
            #[cfg(windows)]
            let result = windows::ensure_directory(&w.output_root, dir);
            #[cfg(not(windows))]
            let result = make_directory(&w.output_root, dir);
            if let Err(e) = result {
                eprintln!("error: create dir {}: {e}", dir.display());
                return Err(2);
            }
        }
    }
    Ok(())
}

pub(super) fn write_content_addressed_file(
    root: &Path,
    path: &Path,
    bytes: &[u8],
    expected_sha256: &str,
) -> Result<(), String> {
    match publish_contained(root, path, bytes, false) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let existing = std::fs::read(path).map_err(|read_error| {
                format!(
                    "read existing content-addressed artifact {} after {error}: {read_error}",
                    path.display()
                )
            })?;
            if verify_content_addressed_bytes(path, &existing, bytes, expected_sha256).is_ok() {
                return Ok(());
            }
            // The name pins the content: anything else there is a write an
            // earlier run did not finish (it was killed mid-file), replaced
            // whole so it cannot fail every later run.
            publish_contained(root, path, bytes, true).map_err(|error| {
                format!("replace torn content-addressed artifact {}: {error}", path.display())
            })
        }
        Err(error) => Err(format!(
            "publish contained content-addressed artifact {} without replacement: {error}",
            path.display()
        )),
    }
}

#[cfg(not(windows))]
fn publish_new_file(temp_path: &Path, destination: &Path) -> std::io::Result<()> {
    std::fs::hard_link(temp_path, destination)
}

fn verify_content_addressed_bytes(
    path: &Path,
    existing: &[u8],
    expected: &[u8],
    expected_sha256: &str,
) -> Result<(), String> {
    let existing_sha256 = sha256_hex(existing);
    if existing_sha256 != expected_sha256 || existing != expected {
        Err(format!(
            "existing content-addressed artifact {} does not match its expected SHA-256 {expected_sha256} (actual {existing_sha256})",
            path.display()
        ))
    } else {
        Ok(())
    }
}

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    hex_digest(Sha256::digest(bytes))
}

pub(super) fn hex_digest(bytes: impl AsRef<[u8]>) -> String {
    use std::fmt::Write as _;
    let bytes = bytes.as_ref();
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(output, "{byte:02x}").expect("writing to String cannot fail");
    }
    output
}

#[cfg(not(windows))]
fn atomic_write_with_guard<G>(path: &Path, bytes: &[u8], before_publish: impl FnOnce() -> std::io::Result<G>) -> std::io::Result<G> {
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "path has no parent")
    })?;
    std::fs::create_dir_all(parent)?;
    let canonical_parent = std::fs::canonicalize(parent)?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("artifact");
    let (temp_path, mut file) = create_atomic_temp_file(parent, file_name, &ATOMIC_WRITE_TEMP_ID)?;
    if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = std::fs::remove_file(&temp_path);
        return Err(error);
    }
    drop(file);

    let validation = (|| {
        let current_parent = std::fs::canonicalize(parent)?;
        let temp_metadata = std::fs::symlink_metadata(&temp_path)?;
        let canonical_temp = std::fs::canonicalize(&temp_path)?;
        if current_parent != canonical_parent
            || temp_metadata.file_type().is_symlink()
            || !temp_metadata.is_file()
            || canonical_temp.parent() != Some(canonical_parent.as_path())
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "atomic write temporary path escaped or changed parent directory",
            ));
        }
        Ok(())
    })();
    if let Err(error) = validation {
        let _ = std::fs::remove_file(&temp_path);
        return Err(error);
    }

    let guard = match before_publish() {
        Ok(guard) => guard,
        Err(error) => { let _ = std::fs::remove_file(&temp_path); return Err(error); }
    };
    let result = replace_file(&temp_path, path);
    if result.is_err() {
        let _ = std::fs::remove_file(&temp_path);
    }
    result?;
    sync_parent_directory(&canonical_parent)?;
    Ok(guard)
}

/// Atomically publishes a file below a trusted canonical root. Manifest-backed
/// source writes pass `replace_existing = false`: a leftover user or untracked
/// file is never silently replaced.
pub(super) fn atomic_write_contained(
    root: &Path,
    path: &Path,
    bytes: &[u8],
    replace_existing: bool,
) -> std::io::Result<()> {
    atomic_write_contained_guarded(root, path, bytes, replace_existing, || Ok(()))
}

/// [`atomic_write_contained`] without flushing the file to disk first: one
/// script's source or sidecar, which readers trust only through the run's
/// manifest of hashes, written durably last. A killed run or a power loss can
/// leave a file short; the manifest does not vouch for it. A flush per file
/// cost most of an analysis run.
pub(super) fn publish_contained(
    root: &Path,
    path: &Path,
    bytes: &[u8],
    replace_existing: bool,
) -> std::io::Result<()> {
    atomic_write_contained_flushing(root, path, bytes, replace_existing, false, || Ok(()))
}

/// Write/sync the temporary file before acquiring a publication guard. Cache
/// writers can prepare files concurrently while quota changes and the final
/// atomic rename remain serialized and protected by the same guard.
pub(super) fn atomic_write_contained_guarded<G>(
    root: &Path,
    path: &Path,
    bytes: &[u8],
    replace_existing: bool,
    before_publish: impl FnOnce() -> std::io::Result<G>,
) -> std::io::Result<G> {
    atomic_write_contained_flushing(root, path, bytes, replace_existing, true, before_publish)
}

/// [`atomic_write_contained_guarded`] without flushing the file to disk first,
/// for a cache entry: its reader checks its key and checksum, so one a power
/// loss left short is only computed again.
pub(super) fn publish_contained_guarded<G>(
    root: &Path,
    path: &Path,
    bytes: &[u8],
    before_publish: impl FnOnce() -> std::io::Result<G>,
) -> std::io::Result<G> {
    atomic_write_contained_flushing(root, path, bytes, true, false, before_publish)
}

fn atomic_write_contained_flushing<G>(
    root: &Path,
    path: &Path,
    bytes: &[u8],
    replace_existing: bool,
    flush: bool,
    before_publish: impl FnOnce() -> std::io::Result<G>,
) -> std::io::Result<G> {
    #[cfg(windows)]
    {
        windows::atomic_write(root, path, bytes, replace_existing, flush, before_publish)
    }
    #[cfg(not(windows))]
    {
        let relative = path.strip_prefix(root).map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "publication path {} is outside {}",
                    path.display(),
                    root.display()
                ),
            )
        })?;
        if relative
            .components()
            .any(|component| !matches!(component, std::path::Component::Normal(_)))
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "publication path contains a non-normal component",
            ));
        }
        let parent = path.parent().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "path has no parent")
        })?;
        std::fs::create_dir_all(parent)?;
        let canonical_root = std::fs::canonicalize(root)?;
        let canonical_parent = std::fs::canonicalize(parent)?;
        if !canonical_parent.starts_with(&canonical_root) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "publication parent escaped the output root",
            ));
        }
        if !replace_existing {
            let file_name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("artifact");
            let (temp_path, mut file) =
                create_atomic_temp_file(parent, file_name, &ATOMIC_WRITE_TEMP_ID)?;
            if let Err(error) = file.write_all(bytes).and_then(|()| if flush { file.sync_all() } else { Ok(()) }) {
                drop(file);
                let _ = std::fs::remove_file(&temp_path);
                return Err(error);
            }
            drop(file);
            let guard = match before_publish() {
                Ok(guard) => guard,
                Err(error) => { let _ = std::fs::remove_file(&temp_path); return Err(error); }
            };
            let result = publish_new_file(&temp_path, path);
            let _ = std::fs::remove_file(&temp_path);
            result?;
            if flush {
                sync_parent_directory(&canonical_parent)?;
            }
            return Ok(guard);
        }
        atomic_write_with_guard(path, bytes, before_publish)
    }
}

#[cfg(not(windows))]
fn create_atomic_temp_file(
    parent: &Path,
    file_name: &str,
    temp_id: &AtomicU64,
) -> std::io::Result<(PathBuf, File)> {
    loop {
        let candidate = parent.join(format!(
            ".{file_name}.{}.{}.tmp",
            std::process::id(),
            temp_id.fetch_add(1, Ordering::Relaxed)
        ));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
}

#[cfg(unix)]
fn sync_parent_directory(parent: &Path) -> std::io::Result<()> {
    File::open(parent)?.sync_all()
}

#[cfg(not(any(unix, windows)))]
fn sync_parent_directory(_parent: &Path) -> std::io::Result<()> {
    // MoveFileExW uses MOVEFILE_WRITE_THROUGH in replace_file on Windows.
    Ok(())
}

#[cfg(not(windows))]
fn replace_file(temp_path: &Path, destination: &Path) -> std::io::Result<()> {
    std::fs::rename(temp_path, destination)
}
