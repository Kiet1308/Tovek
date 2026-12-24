//! A script as somebody saved it: its bytecode as it is, or a text with the
//! bytecode in base64 below comment lines that start with `--`. What is in the
//! file decides, not what it is called.

use base64::prelude::*;
use std::borrow::Cow;

/// How a file is called that may be a script. `.luau` is what we write.
pub const ENDINGS: [&str; 4] = ["lua", "luac", "luauc", "bin"];

const BYTE_ORDER_MARK: &[u8] = b"\xef\xbb\xbf";

pub const SOURCE: &str = "this is source text, not bytecode";

/// Said of a script with something behind it that is one too.
pub const SECOND: &str = "a second script stands behind this one and was left out";

/// A byte that is in no text.
fn is_control(byte: &u8) -> bool {
    *byte < b' ' && !matches!(byte, b'\t' | b'\n' | b'\r')
}

/// Bytecode begins with the numbers of two versions, a text with two characters.
/// The first number alone does not tell: 9, 10 and 13 are a tab and the ends of
/// a line, 100 is a letter.
fn is_bytecode(file: &[u8]) -> bool {
    file.iter().take(2).any(is_control)
}

/// A text in UTF-16, as PowerShell saves what a program prints, with one byte
/// for each character. Base64 has none that needs two.
fn narrow(file: &[u8]) -> Cow<'_, [u8]> {
    let Some(wide) = file.strip_prefix(b"\xff\xfe") else { return file.into() };
    wide.chunks(2).map(|pair| if let [byte, 0] = pair { *byte } else { b'?' }).collect()
}

/// A line is a comment only if it starts with the dashes.
fn lines(file: &[u8]) -> impl Iterator<Item = &[u8]> {
    let text = file.strip_prefix(BYTE_ORDER_MARK).unwrap_or(file);
    text.split(|&byte| byte == b'\n').filter(|line| !line.starts_with(b"--"))
}

/// A file without the comment lines it starts with.
fn below_comments(file: &[u8]) -> &[u8] {
    let mut rest = file.strip_prefix(BYTE_ORDER_MARK).unwrap_or(file);
    while rest.starts_with(b"--")
        && let Some(end) = rest.iter().position(|&byte| byte == b'\n')
    {
        rest = &rest[end + 1..];
    }
    rest
}

/// What there is to decode in a file: the bytecode, or its base64 without the
/// comment lines and any space. `scratch` takes what is not in one piece.
pub fn payload<'a>(file: &'a [u8], scratch: &'a mut Vec<u8>) -> &'a [u8] {
    if let Cow::Owned(text) = narrow(file) {
        *scratch = payload(&text, &mut Vec::new()).to_vec();
        return scratch;
    }
    for raw in [file, below_comments(file)] {
        if is_bytecode(raw) {
            return raw;
        }
    }
    let is_space = |byte: &u8| matches!(byte, b' ' | b'\t' | b'\r');
    // Most exporters write one line, and nothing has to go from it.
    let line = file.strip_suffix(b"\r\n").or_else(|| file.strip_suffix(b"\n")).unwrap_or(file);
    let begins_otherwise = line.starts_with(b"--") || line.starts_with(BYTE_ORDER_MARK);
    if !begins_otherwise && !line.iter().any(|byte| is_space(byte) || *byte == b'\n') {
        return line;
    }
    scratch.clear();
    for line in lines(file) {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.iter().any(is_space) {
            scratch.extend(line.iter().filter(|byte| !is_space(byte)));
        } else {
            scratch.extend_from_slice(line);
        }
    }
    scratch
}

/// The bytecode of a file with that [`payload`].
pub fn bytecode<'a>(file: &[u8], payload: &'a [u8]) -> Result<Cow<'a, [u8]>, String> {
    // Not what is left of some without its spaces.
    if is_bytecode(payload) && file.ends_with(payload) {
        return Ok(payload.into());
    }
    match BASE64_STANDARD.decode(payload) {
        Ok(bytes) if bytes.is_empty() || is_bytecode(&bytes) => Ok(bytes.into()),
        _ if is_source(file, payload) => Err(SOURCE.into()),
        // A source that was saved as if it were bytecode.
        Ok(bytes) if !bytes.iter().any(is_control) && std::str::from_utf8(&bytes).is_ok() => Err(SOURCE.into()),
        // Whoever reads it says that it is of no version.
        Ok(bytes) => Ok(bytes.into()),
        Err(error) => Err(format!("base64: {error}")),
    }
}

/// Base64 that was damaged has a strange character here and there, a program has
/// them all over, but for one that is a single word.
fn is_source(file: &[u8], payload: &[u8]) -> bool {
    let file = &*narrow(file);
    let (mut strange, mut all) = (0, 0);
    for byte in lines(file).flatten() {
        all += 1;
        strange += usize::from(!byte.is_ascii_alphanumeric() && !matches!(byte, b'+' | b'/' | b'=' | b'\r'));
    }
    (strange * 16 > all || payload == b"return") && !file.iter().any(is_control)
}

/// `read` bytecode with the key that was given, and if that fails with the one
/// that the script itself tells. With the answer comes the key it is for.
pub fn by_key<T>(bytecode: &[u8], given: u8, read: impl Fn(u8) -> Result<T, String>) -> (u8, Result<T, String>) {
    let first = read(given);
    let Err(error) = &first else { return (given, first) };
    let Some(own) = luau_lifter::key_of(bytecode).filter(|&own| own != given) else { return (given, first) };
    let unread = |error: &str| error.starts_with("deserialize:");
    match read(own) {
        // The error to see is that of the key the script could be read with.
        Err(later) if unread(&later) || !unread(error) => (given, first),
        second => (own, second),
    }
}

pub fn another_key(key: u8, given: u8) -> String {
    format!("read with key {key} instead of {given}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(file: &[u8]) -> Result<Vec<u8>, String> {
        bytecode(file, payload(file, &mut Vec::new())).map(Cow::into_owned)
    }

    fn utf16(text: &str) -> Vec<u8> {
        [0xfeff].into_iter().chain(text.trim_start_matches('\u{feff}').encode_utf16()).flat_map(u16::to_le_bytes).collect()
    }

    #[test]
    fn the_content_of_a_file_decides_what_it_is() {
        for version in [0, 3, 9, 10, 13, 14, 100] {
            let bytes = [&[version, 3, 1, 25][..], b"A name of twenty-five bytes"].concat();
            let base64 = BASE64_STANDARD.encode(&bytes);
            let (start, end) = base64.split_at(4);
            let texts = [
                base64.clone(),
                format!("\n\t{base64}\r\n"),
                format!("-- Script Path: a.b\r\n{start}\r\n{end}\r\n"),
                format!("\u{feff}{base64}"),
                format!("\u{feff}-- Script Path: a.b\n{start} {end}"),
            ];
            assert_eq!(read(&bytes).as_ref(), Ok(&bytes));
            for text in texts {
                assert_eq!(read(text.as_bytes()).as_ref(), Ok(&bytes), "{text:?}");
                assert_eq!(read(&utf16(&text)).as_ref(), Ok(&bytes), "{text:?} in UTF-16");
            }
            // A version that is not known yet says so later.
            let later = [[15].as_slice(), &bytes].concat();
            assert_eq!(read(BASE64_STANDARD.encode(&later).as_bytes()), Ok(later));
            // Damaged, whatever the comments say.
            for damaged in [base64.replacen('B', "?", 1), format!("-- a (long) comment: {{}}, .. ''\n{}", &base64[1..])] {
                assert!(read(damaged.as_bytes()).unwrap_err().starts_with("base64: "), "{damaged:?}");
            }
        }
        // Bytecode below comments stays as it is, spaces and all.
        let raw = b"\x06\x03\x01\x05a b\n-- \tc";
        for head in ["", "\u{feff}", "-- Script Path: a.b\r\n", "\u{feff}-- a\n--b\n"] {
            assert_eq!(read(&[head.as_bytes(), raw].concat()).as_deref(), Ok(&raw[..]), "{head:?}");
        }
        assert!(read(b"QUJD\n  \x06\x03\x01").is_err());
        // No version that is known, and no text either.
        assert_eq!(read(BASE64_STANDARD.encode(b"\xffinvalid").as_bytes()), Ok(b"\xffinvalid".into()));
        for nothing in ["", "\r\n", "-- Failed to get bytecode\n"] {
            assert_eq!(read(nothing.as_bytes()), Ok(Vec::new()));
        }
    }

    #[test]
    fn a_source_is_told_from_damaged_base64() {
        let program = "local Bag = {}\n\nfunction Bag.new()\n\treturn Bag\nend\n\nreturn Bag\n";
        for source in [program, "do\n\tprint(1)\nend", "\n\nprint(1)", "\tf()", "return", "return 42", "return nil", "-- Empty\nreturn\n"] {
            assert_eq!(read(source.as_bytes()), Err(SOURCE.into()), "{source:?}");
            assert_eq!(read(&utf16(source)), Err(SOURCE.into()), "{source:?} in UTF-16");
        }
        assert_eq!(read(BASE64_STANDARD.encode(program).as_bytes()), Err(SOURCE.into()));
    }

    #[test]
    fn a_script_tells_the_key_that_the_given_one_is_not() {
        let program = |first: u8, last: u8| {
            let code = [first, 0, 0, 0, last, 0, 1, 0];
            [&[3, 0, 1, 1, 0, 0, 1, 2][..], &code, &[0; 7]].concat()
        };
        // PREPVARARGS and RETURN, for somebody who multiplies with the key.
        let stored = |operation: u8, key: u8| (0..=255).find(|&byte: &u8| byte.wrapping_mul(key) == operation).unwrap();
        let read = |bytes: &[u8], given| {
            by_key(bytes, given, |key| luau_lifter::Request::new(bytes, key).source().map_err(|error| error.message))
        };
        for key in [1, 203, 77] {
            let bytes = program(stored(65, key), stored(22, key));
            assert_eq!(luau_lifter::key_of(&bytes), Some(key));
            for given in [1, 203, 77, 0] {
                assert_eq!(read(&bytes, given), (key, Ok(String::new())));
            }
        }
        // No key makes that byte the first operation.
        let (key, done) = read(&program(66, 22), 203);
        assert_eq!((key, done.is_err(), luau_lifter::key_of(&program(66, 22))), (203, true, None));
        // The key it tells does not fit the rest: the error is of the one given.
        let bytes = program(stored(65, 77), 0xfe);
        assert_eq!(read(&bytes, 1), (1, Err("deserialize: an unknown operation".into())));
    }
}
