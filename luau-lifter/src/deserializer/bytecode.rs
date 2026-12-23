use super::{Read, Reader, chunk::Chunk};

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
            0 => Ok(Self::Error(String::from_utf8_lossy(reader.rest()).into_owned())),
            // 4..=14: bytecode versions 4 through 14. v10 adds
            // LBC_CONSTANT_CLASS_SHAPE + NEWCLASSMEMBER; v11 adds CALLFB/CMPPROTO
            // and a per-proto feedback-vector section; v12 adds size-prefixed
            // prototypes, v13 adds double-precision vector constants and v14
            // adds FASTPCALL (no serialization change beyond v12/v13).
            version @ 4..=14 => Chunk::parse(&mut reader, encode_key, version).map(Self::Chunk),
            CLASSES => {
                let first = reader.clone();
                Chunk::parse(&mut reader, encode_key, CLASSES)
                    .or_else(|err| Chunk::parse(&mut first.clone(), encode_key, FIRST_CLASSES).map_err(|_| err))
                    .map(Self::Chunk)
            }
            _ => Err(&"no version of Luau bytecode that is known"),
        }
    }
}
