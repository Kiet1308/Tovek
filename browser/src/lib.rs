//! The calls `docs/assets/v3/tovek/worker.js` makes. Every answer is one block of memory: status, key, form and length as
//! little-endian `u32`, then the text. The page frees it with [`tovek_free`].

use base64::Engine as _;
use luau_lifter::{DecompileOptions, STRICT_NO_SYNTHETIC_CONTROL};

const CLIENT_KEY: u8 = 203;
const RAW: u32 = 1;
const TEXT: u32 = 2;
const DECOMPILE: u32 = 1;
const INPUT: u32 = 2;
const STRICT: u32 = 2;

fn layout(len: usize) -> std::alloc::Layout {
    std::alloc::Layout::from_size_align(len.max(1), 16).expect("a length wasm can hold")
}

#[unsafe(no_mangle)]
pub extern "C" fn tovek_alloc(len: usize) -> *mut u8 {
    // SAFETY: the layout is never empty.
    unsafe { std::alloc::alloc(layout(len)) }
}

/// # Safety
/// `pointer` and `len` are what [`tovek_alloc`] or an answer gave, and are not used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tovek_free(pointer: *mut u8, len: usize) {
    unsafe { std::alloc::dealloc(pointer, layout(len)) }
}

fn block(status: u32, key: u8, form: u32, text: &str) -> *mut u8 {
    let mut bytes = Vec::with_capacity(16 + text.len());
    for word in [status, key.into(), form, text.len() as u32] {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    bytes.extend_from_slice(text.as_bytes());
    let pointer = tovek_alloc(bytes.len());
    // SAFETY: a fresh allocation of exactly this length.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), pointer, bytes.len()) };
    pointer
}

#[unsafe(no_mangle)]
pub extern "C" fn tovek_version() -> *mut u8 {
    block(0, 0, 0, concat!(r#"{"version":""#, env!("TOVEK_VERSION"), r#"","commit":""#, env!("TOVEK_COMMIT"), r#"","abi":1}"#))
}

/// The bytecode in a saved script: base64 below `--` comment lines, as `decompile-folder` reads it.
fn saved(text: &[u8]) -> Result<Vec<u8>, String> {
    let mut payload = Vec::with_capacity(text.len());
    for line in text.split(|&b| b == b'\n').filter(|line| !line.starts_with(b"--")) {
        payload.extend(line.iter().filter(|b| !matches!(b, b' ' | b'\t' | b'\r')));
    }
    base64::prelude::BASE64_STANDARD.decode(payload).map_err(|error| format!("base64: {error}"))
}

fn decompile(input: &[u8], form: u32, key: u8, mut flags: u32, policy: u32, name: Option<&str>) -> (u32, u8, u32, String) {
    // A bytecode file starts with two version numbers, a text file with two characters. The first number alone does not
    // tell: 9, 10 and 13 are a tab and the ends of a line.
    let form = if form == 0 { if input.iter().take(2).any(|b| *b < 32 && !matches!(b, b'\t' | b'\n' | b'\r')) { RAW } else { TEXT } } else { form };
    // As in the command line: a folder of saved scripts is strict, a single bytecode file is not.
    if policy == STRICT || (policy == 0 && form == TEXT) {
        flags |= STRICT_NO_SYNTHETIC_CONTROL;
    }
    let decoded;
    let bytecode = if form == TEXT {
        match saved(input) {
            Ok(bytes) => decoded = bytes,
            Err(error) => return (INPUT, key, form, error),
        }
        &decoded[..]
    } else {
        input
    };
    if bytecode.is_empty() {
        return (INPUT, key, form, "the file is empty".into());
    }
    let Some(options) = DecompileOptions::from_flag_bits(flags) else {
        return (INPUT, key, form, format!("unknown option bits {flags:#x}"));
    };
    let run = |key| luau_lifter::try_decompile_bytecode_with_options(bytecode, key, name, options);
    // Saved scripts come from the Roblox client, whose opcodes are encoded. As in the command line, the other key is
    // tried only when the file cannot be read at all with the first.
    let (first, second) = match key {
        0 if form == TEXT => (CLIENT_KEY, Some(1)),
        0 => (1, Some(CLIENT_KEY)),
        key => (key, None),
    };
    let unread = |error: &String| error.starts_with("deserialize:");
    let (key, result) = match run(first) {
        Err(error) if unread(&error) && second.is_some() => match run(second.unwrap_or(first)) {
            Err(later) if unread(&later) => (first, Err(error)),
            other => (second.unwrap_or(first), other),
        },
        result => (first, result),
    };
    match result {
        Ok(source) => (0, key, form, source),
        Err(error) => (if unread(&error) { INPUT } else { DECOMPILE }, key, form, error),
    }
}

/// # Safety
/// `input` and `name` point at that many bytes the page wrote.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tovek_decompile(input: *const u8, len: usize, form: u32, key: u32, flags: u32, policy: u32, name: *const u8, name_len: usize) -> *mut u8 {
    let (input, name) = unsafe { (std::slice::from_raw_parts(input, len), std::slice::from_raw_parts(name, name_len)) };
    let name = std::str::from_utf8(name).ok().filter(|name| !name.is_empty());
    luau_lifter::install_quiet_panic_hook();
    let (status, key, form, text) = std::panic::catch_unwind(|| decompile(input, form, key as u8, flags, policy, name))
        .unwrap_or_else(|_| (DECOMPILE, key as u8, form, "the decompiler stopped on this file".into()));
    block(status, key, form, &text)
}

/// Decompile a small script once, so that the browser has compiled the common paths before the first real one.
#[unsafe(no_mangle)]
pub extern "C" fn tovek_warm() -> usize {
    decompile(include_bytes!("warm.luaubc"), RAW, 1, 0, 0, None).3.len()
}
