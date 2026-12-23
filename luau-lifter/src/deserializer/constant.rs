use super::{Read, Reader};

const CONSTANT_NIL: u8 = 0;
const CONSTANT_BOOLEAN: u8 = 1;
const CONSTANT_NUMBER: u8 = 2;
const CONSTANT_STRING: u8 = 3;
const CONSTANT_IMPORT: u8 = 4;
const CONSTANT_TABLE: u8 = 5;
const CONSTANT_CLOSURE: u8 = 6;
const CONSTANT_VECTOR: u8 = 7;
// Added in Luau bytecode version 7+.
const CONSTANT_TABLE_WITH_CONSTANTS: u8 = 8;
const CONSTANT_INTEGER: u8 = 9;
const CONSTANT_CLASS_SHAPE: u8 = 10;
const CONSTANT_VECTORD: u8 = 11;

#[derive(Debug)]
pub enum Constant {
    Nil,
    Boolean(bool),
    Number(f64),
    String(usize),
    Import(usize),
    Table(Vec<usize>),
    Closure(usize),
    Vector(f32, f32, f32, f32),
    // A DUPTABLE template that also carries constant values: (key index, constant index).
    TableWithConstants(Vec<(usize, i32)>),
    Integer(i64),
    ClassShape,
    VectorD(f64, f64, f64, f64),
}

impl Constant {
    /// Whether a table can have it for a key: a store to any other raises.
    pub(crate) fn is_key(&self) -> bool {
        match *self {
            Self::Nil => false,
            Self::Number(number) => !number.is_nan(),
            Self::Vector(x, y, z, w) => ![x, y, z, w].iter().any(|part| part.is_nan()),
            Self::VectorD(x, y, z, w) => ![x, y, z, w].iter().any(|part| part.is_nan()),
            _ => true,
        }
    }

    pub(crate) fn parse(reader: &mut Reader<'_>, version: u8) -> Read<Self> {
        let double = |reader: &mut Reader<'_>| reader.array().map(f64::from_le_bytes);
        let single = |reader: &mut Reader<'_>| reader.array().map(f32::from_le_bytes);
        Ok(match reader.byte()? {
            CONSTANT_NIL => Self::Nil,
            CONSTANT_BOOLEAN => Self::Boolean(reader.byte()? != 0),
            CONSTANT_NUMBER => Self::Number(double(reader)?),
            CONSTANT_STRING => Self::String(reader.number()?),
            CONSTANT_IMPORT => Self::Import(u32::from_le_bytes(reader.array()?) as usize),
            CONSTANT_TABLE => Self::Table(reader.list(Reader::number)?),
            CONSTANT_CLOSURE => Self::Closure(reader.number()?),
            CONSTANT_VECTOR => Self::Vector(single(reader)?, single(reader)?, single(reader)?, single(reader)?),
            CONSTANT_VECTORD if version >= 13 => {
                Self::VectorD(double(reader)?, double(reader)?, double(reader)?, double(reader)?)
            }
            // count, then per key: varint key index + int32 constant index
            CONSTANT_TABLE_WITH_CONSTANTS => {
                Self::TableWithConstants(reader.list(|reader| Ok((reader.number()?, i32::from_le_bytes(reader.array()?))))?)
            }
            // isNegative byte, then varint magnitude
            CONSTANT_INTEGER => {
                let negative = reader.byte()? != 0;
                let magnitude = reader.wide()?;
                if magnitude > (i64::MAX as u64) + u64::from(negative) {
                    return Err(&"an integer does not fit 64 bits");
                }
                Self::Integer(if negative { (magnitude as i64).wrapping_neg() } else { magnitude as i64 })
            }
            // class name id, property count, method count, then one varint per member
            CONSTANT_CLASS_SHAPE => {
                reader.number()?;
                let (properties, methods) = (reader.number()?, reader.number()?);
                let members = properties.checked_add(methods).filter(|&members| members <= reader.rest().len());
                for _ in 0..members.ok_or(&"a list is longer than the bytecode")? {
                    reader.number()?;
                }
                Self::ClassShape
            }
            _ => return Err(&"a constant of an unknown kind"),
        })
    }
}

#[cfg(test)]
mod integer_tests {
    use super::*;

    fn parse(bytes: &[u8]) -> Read<Constant> {
        let mut reader = Reader::new(bytes);
        let constant = Constant::parse(&mut reader, 9)?;
        assert!(reader.rest().is_empty());
        Ok(constant)
    }

    fn encoded(negative: u8, mut magnitude: u64) -> Vec<u8> {
        let mut bytes = vec![9, negative];
        loop {
            let low = (magnitude & 127) as u8;
            magnitude >>= 7;
            bytes.push(low | if magnitude == 0 { 0 } else { 128 });
            if magnitude == 0 { return bytes; }
        }
    }

    #[test]
    fn integer_width_and_signed_limits_do_not_depend_on_usize() {
        for value in [0, 127, 128, 1 << 32, (1 << 32) + 1, i64::MAX as u64] {
            assert!(matches!(parse(&encoded(0, value)), Ok(Constant::Integer(parsed)) if parsed == value as i64));
        }
        assert!(matches!(parse(&encoded(1, 1 << 63)), Ok(Constant::Integer(i64::MIN))));
        assert!(parse(&encoded(0, 1 << 63)).is_err());
        let mut overflow = vec![9, 0];
        overflow.extend([0x80; 9]); overflow.push(2);
        assert!(parse(&overflow).is_err());
    }
}
