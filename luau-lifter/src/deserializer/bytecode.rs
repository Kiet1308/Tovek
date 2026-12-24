use super::{Read, Reader, chunk::Chunk};
use crate::classes;

#[derive(Debug)]
pub enum Bytecode<'a> {
    Error(String),
    Chunk(Chunk<'a>),
}

/// Bytecode of Luau with classes, whatever else is new in it.
pub(crate) const CLASSES: u8 = 100;
/// The same number, before classes had private members.
pub(crate) const FIRST_CLASSES: u8 = 99;

impl<'a> Bytecode<'a> {
    pub(crate) fn parse(input: &'a [u8], encode_key: u8) -> Read<Self> {
        let mut reader = Reader::new(input);
        match reader.byte()? {
            0 if is_message(reader.rest()) => Ok(Self::Error(String::from_utf8_lossy(reader.rest()).into_owned())),
            // 3..=14: bytecode versions 3 through 14, as the VM runs them. v4
            // adds the flags and types of functions; v10 adds
            // LBC_CONSTANT_CLASS_SHAPE + NEWCLASSMEMBER; v11 adds CALLFB/CMPPROTO
            // and a per-proto feedback-vector section; v12 adds size-prefixed
            // prototypes, v13 adds double-precision vector constants and v14
            // adds FASTPCALL (no serialization change beyond v12/v13).
            version @ 3..=14 => Chunk::parse(&mut reader, encode_key, version).map(Self::Chunk),
            CLASSES => {
                // A small class of the first form may read as one of the other,
                // but not as one its methods fit.
                let read = |version| Chunk::parse(&mut reader.clone(), encode_key, version);
                match read(CLASSES) {
                    Ok(chunk) if classes::are_declared(&chunk) => Ok(chunk),
                    other => read(FIRST_CLASSES).or(other),
                }
                .map(Self::Chunk)
            }
            _ => Err(&"no version of Luau bytecode that is known"),
        }
    }
}

/// Whether a compiler wrote this behind the zero: `:LINE: message`, or any text.
/// Many files that have nothing to do with Luau start with a zero too.
fn is_message(text: &[u8]) -> bool {
    text.starts_with(b":") || !text.iter().any(|byte| byte.is_ascii_control() && !byte.is_ascii_whitespace())
}
