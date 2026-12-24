//! The same on Windows, where every step goes by an open handle: a directory
//! that is swapped for a link between two steps is never followed.

use super::*;
#[cfg(test)]
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, MutexGuard, Once, PoisonError, RwLock};

/// Of each root that is being written into, by its [`path_key`]: the
/// directories opened and checked so far. Opened without `FILE_SHARE_DELETE`,
/// none of them, nor any above it, can be renamed, deleted or swapped for a
/// link while it is held: whatever is written there lands in its folder without
/// opening the whole chain for each file again.
static HELD: Mutex<BTreeMap<String, HashMap<PathBuf, Arc<File>>>> = Mutex::new(BTreeMap::new());

fn held() -> MutexGuard<'static, BTreeMap<String, HashMap<PathBuf, Arc<File>>>> {
    HELD.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Holds the directories below a root that are written into, until it is
/// dropped.
pub(in crate::folder) struct HeldDirectories(String);

impl HeldDirectories {
    pub fn new(root: &Path) -> Self {
        let root = path_key(root);
        held().insert(root.clone(), HashMap::new());
        Self(root)
    }
}

impl Drop for HeldDirectories {
    fn drop(&mut self) {
        held().remove(&self.0);
    }
}

/// Shared by the threads that make a file.
static WRITING: RwLock<()> = RwLock::new(());

/// From now on a run that is ended from its console (Ctrl+C, a closed window)
/// ends between two files: those that are being made are finished first, which
/// takes a few milliseconds.
pub(super) fn end_between_files() {
    unsafe extern "system" fn ended(_event: u32) -> i32 {
        // Never given back, so no other file is begun.
        std::mem::forget(WRITING.write());
        0 // Not done with it: the next handler ends the process.
    }
    static ONCE: Once = Once::new();
    // SAFETY: `ended` is there as long as the program, and all it uses is static.
    // Windows calls it on a thread of its own, so it holds no lock when it waits.
    ONCE.call_once(|| unsafe { _ = SetConsoleCtrlHandler(Some(ended), 1) });
}

/// `directory`, which is `root` or below it: made, checked and held if nothing
/// was written there yet; `None` if nobody holds the directories of `root`.
fn held_directory(root: &Path, directory: &Path) -> io::Result<Option<Arc<File>>> {
    let key = path_key(root);
    // Not locked while one is opened. If two threads open the same, either will do.
    let hold = |at: &Path, handle: File| {
        let handle = Arc::new(handle);
        held().get_mut(&key).map(|directories| directories.insert(at.to_path_buf(), handle.clone()));
        handle
    };
    let mut missing = Vec::new();
    let mut at = directory;
    let mut current = loop {
        match held().get(&key).map(|directories| directories.get(at).cloned()) {
            None => return Ok(None),
            Some(Some(found)) => break found,
            Some(None) => {}
        }
        if at == root {
            let mut chain = open_directory_chain(root, &[], false)?;
            break hold(root, chain.handles.pop().expect("directory chain contains root"));
        }
        missing.push(at);
        at = at.parent().ok_or(io::ErrorKind::InvalidInput)?;
    };
    for at in missing.into_iter().rev() {
        let child = nt_open_relative_directory(&current, at.file_name().unwrap_or_default(), true)?;
        reject_reparse(&child)?;
        current = hold(at, child);
    }
    Ok(Some(current))
}
use std::ffi::{OsStr, c_void};
use std::io;
use std::mem::{offset_of, size_of};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, RawHandle};
use std::ptr::null_mut;

type Handle = *mut c_void;
type NtStatus = i32;

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const DELETE: u32 = 0x0001_0000;
const SYNCHRONIZE: u32 = 0x0010_0000;
const FILE_LIST_DIRECTORY: u32 = 0x0000_0001;
const FILE_ADD_FILE: u32 = 0x0000_0002;
const FILE_ADD_SUBDIRECTORY: u32 = 0x0000_0004;
const FILE_READ_ATTRIBUTES: u32 = 0x0000_0080;
const FILE_SHARE_READ: u32 = 0x1;
const FILE_SHARE_WRITE: u32 = 0x2;
const FILE_SHARE_DELETE: u32 = 0x4;
const OPEN_EXISTING: u32 = 3;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const FILE_OPEN: u32 = 1;
const FILE_CREATE: u32 = 2;
const FILE_OPEN_IF: u32 = 3;
const FILE_DIRECTORY_FILE: u32 = 0x1;
const FILE_NON_DIRECTORY_FILE: u32 = 0x40;
const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x20;
const FILE_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const OBJ_CASE_INSENSITIVE: u32 = 0x40;
const FILE_STANDARD_INFO_CLASS: i32 = 1;
const FILE_ATTRIBUTE_TAG_INFO_CLASS: i32 = 9;
const FILE_DISPOSITION_INFO_CLASS: i32 = 4;
const ERROR_ALREADY_EXISTS: i32 = 183;
const ERROR_FILE_EXISTS: i32 = 80;

#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *mut u16,
}

#[repr(C)]
struct ObjectAttributes {
    length: u32,
    root_directory: Handle,
    object_name: *mut UnicodeString,
    attributes: u32,
    security_descriptor: *mut c_void,
    security_quality_of_service: *mut c_void,
}

#[repr(C)]
struct IoStatusBlock {
    status: isize,
    information: usize,
}

#[repr(C)]
struct FileAttributeTagInfo {
    file_attributes: u32,
    reparse_tag: u32,
}

#[repr(C)]
#[derive(Default)]
struct FileStandardInfo {
    allocation_size: i64,
    end_of_file: i64,
    number_of_links: u32,
    delete_pending: u8,
    directory: u8,
}

#[repr(C)]
struct FileRenameInfoLayout {
    replace_if_exists: u8,
    root_directory: Handle,
    file_name_length: u32,
    file_name: [u16; 1],
}

#[repr(C)]
struct FileDispositionInfo {
    delete_file: u8,
}

unsafe extern "system" {
    fn CreateFileW(
        file_name: *const u16,
        desired_access: u32,
        share_mode: u32,
        security_attributes: *mut c_void,
        creation_disposition: u32,
        flags_and_attributes: u32,
        template_file: Handle,
    ) -> Handle;
    fn GetFinalPathNameByHandleW(
        file: Handle,
        path: *mut u16,
        path_length: u32,
        flags: u32,
    ) -> u32;
    fn GetFileInformationByHandleEx(
        file: Handle,
        info_class: i32,
        info: *mut c_void,
        size: u32,
    ) -> i32;
    fn SetFileInformationByHandle(
        file: Handle,
        info_class: i32,
        info: *const c_void,
        size: u32,
    ) -> i32;
    fn RtlNtStatusToDosError(status: NtStatus) -> u32;
    fn SetConsoleCtrlHandler(handler: Option<unsafe extern "system" fn(u32) -> i32>, add: i32) -> i32;
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtCreateFile(
        file_handle: *mut Handle,
        desired_access: u32,
        object_attributes: *mut ObjectAttributes,
        io_status_block: *mut IoStatusBlock,
        allocation_size: *mut i64,
        file_attributes: u32,
        share_access: u32,
        create_disposition: u32,
        create_options: u32,
        ea_buffer: *mut c_void,
        ea_length: u32,
    ) -> NtStatus;
    fn NtSetInformationFile(
        file_handle: Handle,
        io_status_block: *mut IoStatusBlock,
        file_information: *const c_void,
        length: u32,
        file_information_class: u32,
    ) -> NtStatus;
}

struct DirectoryChain {
    handles: Vec<File>,
}

#[cfg(test)]
thread_local! {
    static BEFORE_RENAME_HOOK: RefCell<Option<Box<dyn FnOnce()>>> = RefCell::new(None);
    static BEFORE_DELETE_HOOK: RefCell<Option<Box<dyn FnOnce()>>> = RefCell::new(None);
}

impl DirectoryChain {
    fn parent(&self) -> &File {
        self.handles.last().expect("directory chain contains root")
    }
}

pub(super) fn atomic_write<G>(
    root: &Path,
    path: &Path,
    bytes: &[u8],
    replace_existing: bool,
    flush: bool,
    before_publish: impl FnOnce() -> io::Result<G>,
) -> io::Result<G> {
    let _writing = WRITING.read();
    let (components, file_name) = split_contained_path(root, path)?;
    let held = held_directory(root, path.parent().unwrap_or(root))
        .map_err(|error| contextual("open contained parent", error))?;
    let chain;
    let parent = match &held {
        Some(directory) => directory.as_ref(),
        None => {
            chain = open_directory_chain(root, &components, true)
                .map_err(|error| contextual("open contained parent", error))?;
            chain.parent()
        }
    };
    // A new file needs no temporary: FILE_CREATE neither follows a link nor
    // opens what is there. An existing one is never written through.
    if !flush {
        // To make a file that is there takes as long to fail as to open it, and
        // the other way round. So what was right for the last one goes first.
        static THERE: AtomicBool = AtomicBool::new(false);
        let look = replace_existing && THERE.load(Ordering::Relaxed);
        let mut same = if look { holds(parent, file_name, bytes) } else { None };
        if same.is_none() {
            match create_whole(parent, file_name, bytes, false) {
                Ok(_) => {
                    THERE.store(false, Ordering::Relaxed);
                    return before_publish();
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists && replace_existing => {
                    THERE.store(true, Ordering::Relaxed);
                    same = holds(parent, file_name, bytes);
                }
                Err(error) => return Err(error),
            }
        }
        if same == Some(true) {
            return before_publish();
        }
    }
    let temp = create_temp(parent, bytes, flush)
        .map_err(|error| contextual("create contained temporary file", error))?;
    let publish = || {
        let guard = before_publish()?;
        #[cfg(test)]
        BEFORE_RENAME_HOOK.with(|hook| {
            if let Some(hook) = hook.borrow_mut().take() {
                hook();
            }
        });
        let rename = || rename_open_file(&temp, parent, file_name, replace_existing);
        rename()
            // One that is read-only has to go first.
            .or_else(|error| if replace_existing { std::fs::remove_file(path).and_then(|()| rename()) } else { Err(error) })
            .map_err(|error| contextual("rename contained temporary file", error))?;
        Ok(guard)
    };
    publish().inspect_err(|_| _ = delete_open_file(&temp))
}

#[cfg(test)]
pub(super) fn set_before_rename_hook(hook: impl FnOnce() + 'static) {
    BEFORE_RENAME_HOOK.with(|slot| {
        assert!(
            slot.borrow().is_none(),
            "publication hook already installed"
        );
        *slot.borrow_mut() = Some(Box::new(hook));
    });
}

fn contextual(context: &str, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{context}: {error}"))
}

pub(super) fn ensure_directory(root: &Path, directory: &Path) -> io::Result<()> {
    let relative = contained_components(root, directory)?;
    if held_directory(root, directory)?.is_none() {
        open_directory_chain(root, &relative, true)?;
    }
    Ok(())
}

pub(super) fn open_generation_lock(root: &Path) -> io::Result<(File, Option<File>)> {
    let mut chain = open_directory_chain(root, &[], false)?;
    let root_directory = chain.handles.pop().expect("directory chain contains root");
    let lock = nt_create_relative(
        &root_directory,
        OsStr::new(".tovek-output.lock"),
        GENERIC_READ | GENERIC_WRITE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        FILE_OPEN_IF,
        FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT,
    )?;
    reject_reparse(&lock)?;
    Ok((lock, Some(root_directory)))
}

pub(super) fn remove_regular_file(root: &Path, path: &Path) -> io::Result<()> {
    let (components, file_name) = split_contained_path(root, path)?;
    let chain = open_directory_chain(root, &components, false)
        .map_err(|error| contextual("open contained parent for deletion", error))?;
    #[cfg(test)]
    BEFORE_DELETE_HOOK.with(|hook| {
        if let Some(hook) = hook.borrow_mut().take() {
            hook();
        }
    });
    let file = nt_create_relative(
        chain.parent(),
        file_name,
        DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        FILE_OPEN,
        FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT,
    )?;
    reject_reparse(&file)?;
    delete_open_file(&file)?;
    drop(file);
    drop(chain);
    Ok(())
}

#[cfg(test)]
pub(super) fn set_before_delete_hook(hook: impl FnOnce() + 'static) {
    BEFORE_DELETE_HOOK.with(|slot| {
        assert!(slot.borrow().is_none(), "deletion hook already installed");
        *slot.borrow_mut() = Some(Box::new(hook));
    });
}

fn split_contained_path<'a>(
    root: &Path,
    path: &'a Path,
) -> io::Result<(Vec<&'a OsStr>, &'a OsStr)> {
    let mut components = contained_components(root, path)?;
    let file_name = components.pop().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "publication path has no file name",
        )
    })?;
    Ok((components, file_name))
}

fn contained_components<'a>(root: &Path, path: &'a Path) -> io::Result<Vec<&'a OsStr>> {
    let relative = path.strip_prefix(root).map_err(|_| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "publication path {} is outside {}",
                path.display(),
                root.display()
            ),
        )
    })?;
    let mut result = Vec::new();
    for component in relative.components() {
        match component {
            std::path::Component::Normal(name) if !name.as_encoded_bytes().contains(&b':') => {
                result.push(name)
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "publication path contains an unsafe component",
                ));
            }
        }
    }
    Ok(result)
}

fn open_directory_chain(
    root: &Path,
    components: &[&OsStr],
    create: bool,
) -> io::Result<DirectoryChain> {
    let canonical_root = std::fs::canonicalize(root)?;
    if path_key(&canonical_root) != path_key(root) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "trusted output root {} changed to {}",
                root.display(),
                canonical_root.display()
            ),
        ));
    }
    // Canonical: a plain path may not be longer than 260 characters here.
    let mut root_wide = canonical_root
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect::<Vec<_>>();
    let raw = unsafe {
        CreateFileW(
            root_wide.as_mut_ptr(),
            FILE_LIST_DIRECTORY
                | FILE_ADD_FILE
                | FILE_ADD_SUBDIRECTORY
                | FILE_READ_ATTRIBUTES
                | SYNCHRONIZE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null_mut(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            null_mut(),
        )
    };
    if raw as isize == -1 {
        return Err(io::Error::last_os_error());
    }
    let root_file = unsafe { File::from_raw_handle(raw as RawHandle) };
    let final_root = final_path(&root_file)?;
    if path_key(&final_root) != path_key(root) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "trusted output root handle resolved to {}",
                final_root.display()
            ),
        ));
    }
    reject_reparse(&root_file)?;

    let mut handles = vec![root_file];
    for component in components {
        let child = nt_open_relative_directory(
            handles.last().expect("root exists"),
            component,
            create,
        )?;
        reject_reparse(&child)?;
        handles.push(child);
    }
    Ok(DirectoryChain { handles })
}

fn nt_open_relative_directory(parent: &File, name: &OsStr, create: bool) -> io::Result<File> {
    nt_create_relative(
        parent,
        name,
        FILE_LIST_DIRECTORY
            | FILE_ADD_FILE
            | FILE_ADD_SUBDIRECTORY
            | FILE_READ_ATTRIBUTES
            | SYNCHRONIZE,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        if create { FILE_OPEN_IF } else { FILE_OPEN },
        FILE_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT,
    )
}

fn create_temp(parent: &File, bytes: &[u8], flush: bool) -> io::Result<File> {
    loop {
        // Without the name it is for, which may be as long as names can be.
        let name = format!(".{}.{}.tmp", std::process::id(), ATOMIC_WRITE_TEMP_ID.fetch_add(1, Ordering::Relaxed));
        match create_whole(parent, OsStr::new(&name), bytes, flush) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            result => return result,
        }
    }
}

/// A new file with `bytes`; a full disk leaves none. If the run is ended by
/// force while Windows makes the file, it stays empty. A file that vanishes
/// unless it was finished (`FILE_DELETE_ON_CLOSE`) would mend that, but Defender
/// then scans it only when somebody reads it: 0.4 s for the first search in
/// 1,500 sources.
fn create_whole(parent: &File, name: &OsStr, bytes: &[u8], flush: bool) -> io::Result<File> {
    let mut file = nt_create_relative(
        parent,
        name,
        GENERIC_WRITE | DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        FILE_CREATE,
        FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT,
    )?;
    let written = file.write_all(bytes).and_then(|()| if flush { file.sync_all() } else { Ok(()) });
    written.inspect_err(|_| _ = delete_open_file(&file))?;
    Ok(file)
}

/// Whether `name` is a plain file of its own, no link and no second name of
/// another, that has `bytes` in it; `None` if there is nothing.
fn holds(parent: &File, name: &OsStr, bytes: &[u8]) -> Option<bool> {
    let opened = nt_create_relative(
        parent,
        name,
        GENERIC_READ | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        FILE_OPEN,
        FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT,
    );
    match opened {
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        opened => Some(opened.is_ok_and(|file| is_unaliased_file(&file) && same_bytes(file, bytes))),
    }
}

fn nt_create_relative(
    parent: &File,
    name: &OsStr,
    desired_access: u32,
    share_access: u32,
    disposition: u32,
    options: u32,
) -> io::Result<File> {
    let mut wide = name.encode_wide().collect::<Vec<_>>();
    let byte_len = wide
        .len()
        .checked_mul(2)
        .and_then(|len| u16::try_from(len).ok())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "relative file name is too long",
            )
        })?;
    let mut unicode = UnicodeString {
        length: byte_len,
        maximum_length: byte_len,
        buffer: wide.as_mut_ptr(),
    };
    let mut attributes = ObjectAttributes {
        length: size_of::<ObjectAttributes>() as u32,
        root_directory: parent.as_raw_handle() as Handle,
        object_name: &mut unicode,
        attributes: OBJ_CASE_INSENSITIVE,
        security_descriptor: null_mut(),
        security_quality_of_service: null_mut(),
    };
    let mut io_status = IoStatusBlock {
        status: 0,
        information: 0,
    };
    let mut handle: Handle = null_mut();
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            desired_access,
            &mut attributes,
            &mut io_status,
            null_mut(),
            FILE_ATTRIBUTE_NORMAL,
            share_access,
            disposition,
            options,
            null_mut(),
            0,
        )
    };
    if status < 0 {
        let code = unsafe { RtlNtStatusToDosError(status) } as i32;
        let error = io::Error::from_raw_os_error(code);
        return if matches!(code, ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS) {
            Err(io::Error::new(io::ErrorKind::AlreadyExists, error))
        } else {
            Err(error)
        };
    }
    Ok(unsafe { File::from_raw_handle(handle as RawHandle) })
}

fn rename_open_file(
    file: &File,
    parent: &File,
    destination_name: &OsStr,
    replace_existing: bool,
) -> io::Result<()> {
    let wide = destination_name.encode_wide().collect::<Vec<_>>();
    let name_offset = offset_of!(FileRenameInfoLayout, file_name);
    // Windows validates the full trailing WCHAR member even though
    // FileNameLength excludes the terminator.
    let mut buffer = vec![0u8; name_offset + (wide.len() + 1) * 2];
    unsafe {
        let layout = buffer.as_mut_ptr() as *mut FileRenameInfoLayout;
        (*layout).replace_if_exists = u8::from(replace_existing);
        (*layout).root_directory = parent.as_raw_handle() as Handle;
        (*layout).file_name_length = (wide.len() * 2) as u32;
        std::ptr::copy_nonoverlapping(
            wide.as_ptr() as *const u8,
            buffer.as_mut_ptr().add(name_offset),
            wide.len() * 2,
        );
    }
    let mut io_status = IoStatusBlock {
        status: 0,
        information: 0,
    };
    let status = unsafe {
        NtSetInformationFile(
            file.as_raw_handle() as Handle,
            &mut io_status,
            buffer.as_ptr() as *const c_void,
            buffer.len() as u32,
            10, // FileRenameInformation
        )
    };
    if status < 0 {
        let code = unsafe { RtlNtStatusToDosError(status) } as i32;
        let error = io::Error::from_raw_os_error(code);
        if matches!(code, ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS) {
            Err(io::Error::new(io::ErrorKind::AlreadyExists, error))
        } else {
            Err(error)
        }
    } else {
        Ok(())
    }
}

fn delete_open_file(file: &File) -> io::Result<()> {
    let disposition = FileDispositionInfo { delete_file: 1 };
    let result = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle() as Handle,
            FILE_DISPOSITION_INFO_CLASS,
            &disposition as *const _ as *const c_void,
            size_of::<FileDispositionInfo>() as u32,
        )
    };
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Whether `file`, opened on a reparse point itself, is a plain file that
/// no other name shares: no reparse point, one link.
fn is_unaliased_file(file: &File) -> bool {
    let mut tag = FileAttributeTagInfo { file_attributes: 0, reparse_tag: 0 };
    let mut standard = FileStandardInfo::default();
    let queried = unsafe {
        GetFileInformationByHandleEx(file.as_raw_handle() as Handle, FILE_ATTRIBUTE_TAG_INFO_CLASS,
            &mut tag as *mut _ as *mut c_void, size_of::<FileAttributeTagInfo>() as u32) != 0
            && GetFileInformationByHandleEx(file.as_raw_handle() as Handle, FILE_STANDARD_INFO_CLASS,
                &mut standard as *mut _ as *mut c_void, size_of::<FileStandardInfo>() as u32) != 0
    };
    queried
        && tag.file_attributes & FILE_ATTRIBUTE_REPARSE_POINT == 0
        && standard.number_of_links == 1
        && standard.directory == 0
}

fn reject_reparse(file: &File) -> io::Result<()> {
    let mut info = FileAttributeTagInfo {
        file_attributes: 0,
        reparse_tag: 0,
    };
    let result = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle() as Handle,
            FILE_ATTRIBUTE_TAG_INFO_CLASS,
            &mut info as *mut _ as *mut c_void,
            size_of::<FileAttributeTagInfo>() as u32,
        )
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.file_attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "publication directory is a reparse point",
        ));
    }
    Ok(())
}

fn final_path(file: &File) -> io::Result<PathBuf> {
    let needed =
        unsafe { GetFinalPathNameByHandleW(file.as_raw_handle() as Handle, null_mut(), 0, 0) };
    if needed == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buffer = vec![0u16; needed as usize + 1];
    let written = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle() as Handle,
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            0,
        )
    };
    if written == 0 || written as usize >= buffer.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(PathBuf::from(String::from_utf16_lossy(
        &buffer[..written as usize],
    )))
}

fn path_key(path: &Path) -> String {
    let text = path.to_string_lossy().replace('/', "\\");
    let text = text
        .strip_prefix(r"\\?\UNC\")
        .map(|rest| format!(r"\\{rest}"))
        .or_else(|| text.strip_prefix(r"\\?\").map(str::to_owned))
        .unwrap_or(text);
    text.trim_end_matches('\\').to_lowercase()
}
