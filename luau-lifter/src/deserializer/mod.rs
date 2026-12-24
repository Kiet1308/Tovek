//! Bytes to a [`chunk::Chunk`]. Strings stay where they are in the bytes.

pub mod bytecode;
pub mod chunk;
pub mod constant;
pub mod function;

use crate::op_code::OpCode::LOP_PREPVARARGS;

/// What was read, or why there is none: by one pointer, so that an answer fits
/// the registers.
type Read<T> = Result<T, &'static &'static str>;

/// The bytes not read yet.
#[derive(Clone)]
pub(crate) struct Reader<'a>(&'a [u8]);

const CUT: &str = "the bytecode is cut off";

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    pub fn rest(&self) -> &'a [u8] {
        self.0
    }

    #[inline]
    pub fn byte(&mut self) -> Read<u8> {
        let (&first, rest) = self.0.split_first().ok_or(&CUT)?;
        self.0 = rest;
        Ok(first)
    }

    pub fn take(&mut self, count: usize) -> Read<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(count).ok_or(&CUT)?;
        self.0 = rest;
        Ok(taken)
    }

    #[inline]
    pub fn array<const N: usize>(&mut self) -> Read<[u8; N]> {
        let (&taken, rest) = self.0.split_first_chunk().ok_or(&CUT)?;
        self.0 = rest;
        Ok(taken)
    }

    /// A number written seven bits a byte, the lowest first.
    #[inline]
    pub fn wide(&mut self) -> Read<u64> {
        let first = self.byte()?;
        if first < 0x80 {
            return Ok(u64::from(first));
        }
        let mut number = u64::from(first & 0x7f);
        for shift in (7..64).step_by(7) {
            let byte = self.byte()?;
            let bits = u64::from(byte & 0x7f);
            if bits << shift >> shift != bits {
                break;
            }
            number |= bits << shift;
            if byte < 0x80 {
                return Ok(number);
            }
        }
        Err(&"a number does not fit its width")
    }

    #[inline]
    pub fn number(&mut self) -> Read<usize> {
        usize::try_from(self.wide()?).map_err(|_| &"a number does not fit its width")
    }

    /// How many things follow, each of at least a byte: a count the bytes cannot
    /// hold is no size to allocate.
    pub fn count(&mut self) -> Read<usize> {
        let count = self.number()?;
        if count <= self.0.len() { Ok(count) } else { Err(&"a list is longer than the bytecode") }
    }

    pub fn list<T>(&mut self, mut item: impl FnMut(&mut Self) -> Read<T>) -> Read<Vec<T>> {
        let count = self.count()?;
        let mut list = Vec::with_capacity(count);
        for _ in 0..count {
            list.push(item(self)?);
        }
        Ok(list)
    }

    pub fn string(&mut self) -> Read<&'a [u8]> {
        let length = self.number()?;
        self.take(length)
    }
}

/// What the opcodes of a script were multiplied with, as the script itself tells:
/// the code of each begins with PREPVARARGS. `None` if the bytes are no script.
pub fn key_of(bytecode: &[u8]) -> Option<u8> {
    // By 0 all words are the same operation, whatever was stored.
    let Ok(bytecode::Bytecode::Chunk(chunk)) = bytecode::Bytecode::parse(bytecode, 0) else { return None };
    let first = chunk.functions.get(chunk.main)?.first;
    (1..=u8::MAX).find(|&key| first.wrapping_mul(key) == LOP_PREPVARARGS as u8)
}

pub fn deserialize(bytecode: &[u8], encode_key: u8) -> Result<bytecode::Bytecode<'_>, String> {
    bytecode::Bytecode::parse(bytecode, encode_key).map_err(|reason| reason.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn length(output: &mut Vec<u8>, mut value: usize) {
        loop {
            let byte = (value & 0x7f) as u8;
            value >>= 7;
            output.push(byte | if value == 0 { 0 } else { 0x80 });
            if value == 0 { break; }
        }
    }

    #[test]
    fn strings_are_what_the_length_says_or_refused() {
        for size in [0, 1, 2, 127, 128, 255, 256, 1024] {
            let mut encoded = Vec::new();
            length(&mut encoded, size);
            encoded.extend((0..size).map(|i| i as u8));
            for end in 0..encoded.len() {
                assert!(Reader::new(&encoded[..end]).string().is_err());
            }
            let string = encoded[encoded.len() - size..].to_vec();
            encoded.extend_from_slice(b"trailing");
            let mut reader = Reader::new(&encoded);
            assert_eq!(reader.string(), Ok(&string[..]));
            assert_eq!(reader.rest(), b"trailing");
        }
    }

    #[test]
    fn numbers_past_their_width_are_refused() {
        assert_eq!(Reader::new(&[0x80, 0]).number(), Ok(0));
        assert_eq!(Reader::new(&[0xff, 0x7f]).number(), Ok(0x3fff));
        assert!(Reader::new(&[0xff; 32]).number().is_err());
        assert!(Reader::new(&[0x80; 32]).number().is_err());
        // The tenth byte has room for one bit.
        let mut widest = [0xff; 10];
        widest[9] = 1;
        assert_eq!(Reader::new(&widest).wide(), Ok(u64::MAX));
        widest[9] = 2;
        assert!(Reader::new(&widest).wide().is_err());
    }

    #[test]
    fn chunk_strings_and_userdata_names_borrow_the_encoded_payload() {
        let strings: [&[u8]; 3] = [b"", b"CFrame", b"\0\xff\x80name"];
        let mut encoded = vec![4, 3, strings.len() as u8];
        let mut offsets = Vec::new();
        for bytes in strings {
            length(&mut encoded, bytes.len());
            offsets.push(encoded.len());
            encoded.extend_from_slice(bytes);
        }
        // Preserve duplicate tag order and skip invalid string indices exactly
        // as before; consumers intentionally select the first matching tag.
        encoded.extend_from_slice(&[1, 2, 1, 3, 2, 0, 3, 9, 0, 0, 0]);
        let bytecode::Bytecode::Chunk(chunk) = deserialize(&encoded, 1).unwrap() else { panic!() };
        assert_eq!(chunk.string_table, strings);
        for (string, offset) in chunk.string_table.iter().zip(offsets) {
            assert_eq!(string.as_ptr(), encoded[offset..].as_ptr());
        }
        assert_eq!(chunk.userdata_type_names, vec![(0, strings[1]), (0, strings[2])]);
        for (tag, name) in &chunk.userdata_type_names {
            assert_eq!(*tag, 0);
            assert!(chunk.string_table.iter().any(|string| std::ptr::eq(*name, *string)));
        }
    }

    #[test]
    fn compiler_error_messages_remain_owned_and_lossy() {
        let message = {
            let input = vec![0, b'e', 0xff, 0];
            let bytecode::Bytecode::Error(message) = deserialize(&input, 1).unwrap() else { panic!() };
            message
        };
        assert_eq!(message, "e\u{fffd}\0");
    }
}
