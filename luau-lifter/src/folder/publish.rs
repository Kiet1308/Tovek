//! Files under the folder of a run: written whole or not at all, never through
//! a link somebody put there, and by one run at a time. Only a run that is ended
//! by force may leave a few that are not whole, all of them new. The next run
//! fills them.

#[cfg(test)]
mod tests;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix as system;
#[cfg(windows)]
use windows as system;

use super::threads::{FILES, everywhere};
use super::work::{Work, validate_existing_output_chain};
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

static ATOMIC_WRITE_TEMP_ID: AtomicU64 = AtomicU64::new(0);

/// Whether the last file that was to be written was there. To make one that is
/// there takes as long to fail as to open it, and the other way round. So what was
/// right for the last one goes first.
static THERE: AtomicBool = AtomicBool::new(false);

/// Of each root that is being written into: the folders opened and checked so
/// far. What is written goes by these and not by its path, so it lands there
/// whatever somebody puts in the place of a folder meanwhile, and the way from the
/// root is not opened again for each file.
static HELD: Mutex<Held> = Mutex::new(BTreeMap::new());

type Held = BTreeMap<PathBuf, HashMap<PathBuf, Arc<File>>>;

/// So many are held at once. A process may have 256 files open on macOS.
const MOST_HELD: usize = if cfg!(windows) { usize::MAX } else { 100 };

fn held() -> MutexGuard<'static, Held> {
    HELD.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Holds the folders below a root that are written into, until it is dropped.
pub(super) struct HeldFolders(PathBuf);

impl HeldFolders {
    pub fn new(root: &Path) -> Self {
        held().insert(root.to_path_buf(), HashMap::new());
        Self(root.to_path_buf())
    }
}

impl Drop for HeldFolders {
    fn drop(&mut self) {
        let folders = held().remove(&self.0);
        FILES.install(|| folders.into_par_iter().flatten().for_each(drop));
    }
}

/// The folder `path`, which is `root` or below it, opened step by step from there;
/// `make`: those that are missing are made.
fn open_folder(root: &Path, path: &Path, make: bool) -> std::io::Result<Arc<File>> {
    system::contained_components(root, path)?;
    let find = |at: &Path| held().get(root).and_then(|folders| folders.get(at).cloned());
    // Not locked while one is opened. If two threads open the same, either will do.
    let hold = |at: &Path, folder: File| {
        let folder = Arc::new(folder);
        if let Some(folders) = held().get_mut(root) {
            if folders.len() >= MOST_HELD {
                folders.clear();
            }
            folders.insert(at.to_path_buf(), folder.clone());
        }
        folder
    };
    let mut missing = Vec::new();
    let mut at = path;
    let mut folder = loop {
        if let Some(found) = find(at) {
            break found;
        }
        if at == root {
            break hold(root, system::open_root(root)?);
        }
        missing.push(at);
        at = at.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    };
    for at in missing.into_iter().rev() {
        folder = hold(at, system::open_child(&folder, at.file_name().unwrap_or_default(), make)?);
    }
    Ok(folder)
}

pub(super) fn prepare_analysis_root(out_root: &Path) -> Result<PathBuf, String> {
    let requested_root = out_root.join(".tovek-analysis");
    validate_existing_output_chain(out_root, &requested_root)?;
    open_folder(out_root, &requested_root.join("scripts"), true)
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
    _held: HeldFolders,
    _file: File,
    // On Windows this handle denies delete-sharing for the output root, so the
    // path cannot be renamed and recreated around the held lock file.
    _root_directory: File,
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
    let (file, root_directory) = system::open_generation_lock(&canonical_root)
        .map_err(|error| format!("open output generation lock: {error}"))?;
    file.lock()
        .map_err(|error| format!("lock output generation: {error}"))?;
    system::end_between_files();
    Ok(GenerationLock {
        _held: HeldFolders::new(&canonical_root),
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
        let removed = open_folder(out_root, path.parent().unwrap_or(out_root), false)
            .and_then(|parent| system::remove_regular_file(&parent, name.as_ref()));
        if let Err(error) = removed
            && error.kind() != std::io::ErrorKind::NotFound
        {
            return Err(format!("invalidate previous {description} {}: {error}", path.display()));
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

/// Writes `bytes` to `path`. A file that was there stays until the new one is
/// whole, on a full disk too. It never writes through a link: a symbolic or hard
/// link left in the output tree would carry the write into another file (an
/// input, or another output), so it is replaced by a new file. A plain file that
/// already holds `bytes` is left as it is: reading it back is some thirty times
/// cheaper than writing it.
pub(super) fn write_fresh(root: &Path, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    publish_contained(root, path, bytes, true)
}

/// Whether `file`, which is as long as `bytes`, has them in it.
fn same_bytes(mut file: &File, mut bytes: &[u8]) -> bool {
    let mut read = vec![0; bytes.len().min(1 << 16)];
    while !bytes.is_empty() {
        let part = read.len().min(bytes.len());
        match file.read(&mut read[..part]) {
            Ok(got) if got > 0 && read[..got] == bytes[..got] => bytes = &bytes[got..],
            _ => return false,
        }
    }
    true
}

/// Has the outputs of a folder run written by the threads for files. One of them
/// at a time is at a folder and writes all that waits for it: two that open or
/// make neighbours wait for each other, and take up to four times as long.
pub(super) struct OutputWriter<'a> {
    root: &'a Path,
    queue: Mutex<Queue>,
    /// Another folder waits, or none will.
    news: Condvar,
    /// Less waits than [`OutputWriter::PENDING_LIMIT`].
    room: Condvar,
    failed: Mutex<FxHashMap<PathBuf, std::io::Error>>,
}

#[derive(Default)]
struct Queue {
    /// What waits, by its folder. A folder that is here waits or somebody is at it.
    files: FxHashMap<PathBuf, Vec<(PathBuf, Vec<u8>)>>,
    folders: VecDeque<PathBuf>,
    /// How many writers are at work.
    busy: usize,
    bytes: usize,
    closed: bool,
}

/// So many writers are of use: for making files eight, more only are more work for
/// the system. To compare is a third of all there is to do in a run that finds the
/// sources as they should be.
fn writers() -> usize {
    if THERE.load(Ordering::Relaxed) { (FILES.current_num_threads() * 2 / 3).max(8) } else { 8 }
}

impl OutputWriter<'_> {
    /// Output bytes that may wait. Who has more waits as well, in tests at once.
    const PENDING_LIMIT: usize = if cfg!(test) { 1 << 10 } else { 64 << 20 };

    /// Run `work` and return its result, and the outputs below `root` that
    /// could not be written.
    pub(super) fn scope<R>(root: &Path, work: impl FnOnce(&OutputWriter) -> R) -> (R, FxHashMap<PathBuf, std::io::Error>) {
        /// The writers end, even if `work` does not.
        struct Close<'a>(&'a OutputWriter<'a>);
        impl Drop for Close<'_> {
            fn drop(&mut self) {
                self.0.queue.lock().unwrap().closed = true;
                self.0.news.notify_all();
            }
        }
        let writer = OutputWriter {
            root,
            queue: Default::default(),
            news: Default::default(),
            room: Default::default(),
            failed: Default::default(),
        };
        let result = FILES.in_place_scope(|scope| {
            // They wait for the queue, not for tasks of the pool: that would look
            // around for a while before it sleeps, after each output.
            for _ in 0..FILES.current_num_threads() {
                scope.spawn(|_| writer.write_folders());
            }
            let _close = Close(&writer);
            work(&writer)
        });
        (result, writer.failed.into_inner().unwrap())
    }

    /// Hands over an output. What could not be written is told at the end of
    /// [`OutputWriter::scope`].
    pub(super) fn write(&self, path: &Path, bytes: Vec<u8>) {
        let folder = path.parent().unwrap_or(self.root);
        let mut queue = self.room.wait_while(self.queue.lock().unwrap(), |queue| queue.bytes > Self::PENDING_LIMIT).unwrap();
        queue.bytes += bytes.len();
        let file = (path.to_path_buf(), bytes);
        if let Some(files) = queue.files.get_mut(folder) {
            files.push(file);
            return;
        }
        queue.files.insert(folder.to_path_buf(), vec![file]);
        queue.folders.push_back(folder.to_path_buf());
        let more = queue.busy < writers();
        // Whoever wakes up needs the queue.
        drop(queue);
        if more {
            self.news.notify_one();
        }
    }

    fn write_folders(&self) {
        let mut queue = self.queue.lock().unwrap();
        loop {
            let waits = |queue: &mut Queue| if queue.folders.is_empty() { !queue.closed } else { queue.busy >= writers() };
            queue = self.news.wait_while(queue, waits).unwrap();
            let Some(folder) = queue.folders.pop_front() else {
                // Those that were too many wait until somebody tells them.
                self.news.notify_all();
                return;
            };
            queue.busy += 1;
            loop {
                let files = std::mem::take(queue.files.get_mut(&folder).expect("nobody else is at it"));
                if files.is_empty() {
                    break;
                }
                drop(queue);
                let bytes: usize = files.iter().map(|file| file.1.len()).sum();
                self.write_files(&folder, files);
                queue = self.queue.lock().unwrap();
                let full = queue.bytes > Self::PENDING_LIMIT;
                queue.bytes -= bytes;
                if full && queue.bytes <= Self::PENDING_LIMIT {
                    self.room.notify_all();
                }
            }
            queue.files.remove(&folder);
            queue.busy -= 1;
        }
    }

    fn write_files(&self, folder: &Path, files: Vec<(PathBuf, Vec<u8>)>) {
        let parent = open_folder(self.root, folder, true);
        for (path, bytes) in files {
            let written = match &parent {
                Ok(parent) => write_into(parent, &path, &bytes, true, false, || Ok(())),
                Err(error) => Err(std::io::Error::new(error.kind(), format!("open its folder: {error}"))),
            };
            if let Err(error) = written {
                // What the system says of it depends on what was tried first.
                let error = if path.is_dir() { std::io::Error::other("a folder is in its place") } else { error };
                self.failed.lock().unwrap().insert(path, error);
            }
        }
    }
}

/// Checks the directories that the outputs need and that are there, before
/// anything is written: none below the root may be a link, which could make two
/// outputs one file (`out/B -> out/A`) or lead out of the root. The others are
/// made when the first output in them is written.
pub(super) fn check_folders(work: &[Work]) -> Result<(), i32> {
    let Some(root) = work.first().map(|item| item.output_root.as_path()) else { return Ok(()) };
    let mut known: HashSet<&Path> = HashSet::from([root]);
    let mut below: HashMap<&Path, Vec<&Path>> = HashMap::new();
    for item in work {
        let folders = item.output.parent().into_iter().flat_map(Path::ancestors);
        for dir in folders.take_while(|&dir| dir.starts_with(root) && known.insert(dir)) {
            below.entry(dir.parent().unwrap_or(root)).or_default().push(dir);
        }
    }
    let refused = AtomicBool::new(false);
    let there = |dir: &Path| {
        let found = open_folder(root, dir, false);
        if let Err(error) = &found
            && error.kind() != std::io::ErrorKind::NotFound
        {
            let link = std::fs::symlink_metadata(dir).is_ok_and(|found| found.is_symlink());
            let why = if link { "it is a link".to_string() } else { error.to_string() };
            let dir = dir.strip_prefix(root).ok().filter(|below| *below != Path::new("")).unwrap_or(dir);
            eprintln!("error: output folder {}: {why}", dir.display());
            refused.store(true, Ordering::Relaxed);
        }
        found.is_ok()
    };
    // What is in one folder, one after the other: there they wait for each other.
    // Below one that is missing nothing is there either.
    if there(root) {
        everywhere(root, |parent| {
            let mut next = below.get(parent).cloned().unwrap_or_default();
            next.retain(|dir| !refused.load(Ordering::Relaxed) && there(dir));
            next
        });
    }
    if refused.into_inner() { Err(2) } else { Ok(()) }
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
    system::contained_components(root, path)?;
    let parent = open_folder(root, path.parent().unwrap_or(root), true)
        .map_err(|error| contextual("open contained parent", error))?;
    write_into(&parent, path, bytes, replace_existing, flush, before_publish)
}

fn contextual(context: &str, error: std::io::Error) -> std::io::Error {
    std::io::Error::new(error.kind(), format!("{context}: {error}"))
}

/// Writes `bytes` to `path`, which is in the open folder `parent`.
fn write_into<G>(
    parent: &File,
    path: &Path,
    bytes: &[u8],
    replace_existing: bool,
    flush: bool,
    before_publish: impl FnOnce() -> std::io::Result<G>,
) -> std::io::Result<G> {
    let name = path.file_name().ok_or(std::io::ErrorKind::InvalidInput)?;
    let look = !flush && replace_existing && THERE.load(Ordering::Relaxed);
    let mut same = if look { system::holds(parent, name, bytes) } else { None };
    if same == Some(true) {
        return before_publish();
    }
    let _whole = system::begin_file();
    // A new file needs no temporary when the manifest of the run, written last,
    // vouches for it. None is made through a link, and none is written through.
    if !flush && same.is_none() {
        match system::create_whole(parent, name, bytes, false) {
            Ok(_) => {
                THERE.store(false, Ordering::Relaxed);
                return before_publish();
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && replace_existing => {
                THERE.store(true, Ordering::Relaxed);
                same = system::holds(parent, name, bytes);
            }
            Err(error) => return Err(error),
        }
        if same == Some(true) {
            return before_publish();
        }
    }
    let temp = create_temp(parent, bytes, flush, &ATOMIC_WRITE_TEMP_ID)
        .map_err(|error| contextual("create contained temporary file", error))?;
    let publish = || -> std::io::Result<G> {
        let guard = before_publish()?;
        system::publish(&temp, parent, path, replace_existing).map_err(|error| contextual("rename contained temporary file", error))?;
        Ok(guard)
    };
    let guard = publish().inspect_err(|_| system::discard(&temp, parent))?;
    #[cfg(unix)]
    if flush {
        parent.sync_all()?;
    }
    Ok(guard)
}

/// A file with `bytes` that is not there for anybody yet, and its name. That does
/// not hold the name it will get, which may be as long as names can be.
fn create_temp(parent: &File, bytes: &[u8], flush: bool, id: &AtomicU64) -> std::io::Result<(File, String)> {
    loop {
        let name = format!(".{}.{}.tmp", std::process::id(), id.fetch_add(1, Ordering::Relaxed));
        match system::create_whole(parent, name.as_ref(), bytes, flush) {
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            made => return made.map(|file| (file, name)),
        }
    }
}
