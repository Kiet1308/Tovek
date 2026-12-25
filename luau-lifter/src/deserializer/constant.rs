use super::{Read, Reader, bytecode::CLASSES};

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

/// Sixteen bytes, which two registers hold: there are many, and one that is put
/// together in memory is waited for when it is moved into its list. So what is
/// larger, and seldom, lies elsewhere.
#[derive(Debug)]
pub enum Constant {
    Nil,
    Boolean(bool),
    Number(f64),
    String(usize),
    Import(usize),
    Table(Box<Vec<usize>>),
    Closure(usize),
    Vector(Box<[f32; 4]>),
    // A DUPTABLE template that also carries constant values: (key index, constant index).
    TableWithConstants(Box<Vec<(usize, i32)>>),
    Integer(i64),
    ClassShape(Box<ClassShape>),
    VectorD(Box<[f64; 4]>),
}

const _: () = assert!(size_of::<Constant>() <= 16);

/// What a class has; its methods are given to it by the code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassShape {
    /// The constant with the name.
    pub name: usize,
    /// Constants with the names of the public fields and methods.
    pub fields: Vec<usize>,
    pub methods: Vec<usize>,
    /// How many are private. They have no names.
    pub private_fields: u8,
    pub private_methods: u8,
    /// The class it is one of in `Chunk::classes`.
    pub class: usize,
}

impl ClassShape {
    fn parse(reader: &mut Reader<'_>, version: u8) -> Read<Self> {
        let name = reader.number()?;
        let [private_fields, private_methods] = if version == CLASSES { reader.array()? } else { [0; 2] };
        let (fields, methods) = (reader.number()?, reader.number()?);
        let public = |all: usize, private: u8| all.checked_sub(private.into()).ok_or(&"a class with too few members");
        let (fields, methods) = (public(fields, private_fields)?, public(methods, private_methods)?);
        if fields.checked_add(methods).is_none_or(|members| members > reader.rest().len()) {
            return Err(&"a list is longer than the bytecode");
        }
        let mut names = |count| (0..count).map(|_| reader.number()).collect::<Read<Vec<_>>>();
        Ok(Self { name, fields: names(fields)?, methods: names(methods)?, private_fields, private_methods, class: 0 })
    }
}

impl Constant {
    /// Whether a table can have it for a key: a store to any other raises.
    pub(crate) fn is_key(&self) -> bool {
        match *self {
            Self::Nil => false,
            Self::Number(number) => !number.is_nan(),
            Self::Vector(ref parts) => !parts.iter().any(|part| part.is_nan()),
            Self::VectorD(ref parts) => !parts.iter().any(|part| part.is_nan()),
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
            CONSTANT_TABLE => Self::Table(Box::new(reader.list(Reader::number)?)),
            CONSTANT_CLOSURE => Self::Closure(reader.number()?),
            CONSTANT_VECTOR => Self::Vector(Box::new([single(reader)?, single(reader)?, single(reader)?, single(reader)?])),
            CONSTANT_VECTORD if version >= 13 => {
                Self::VectorD(Box::new([double(reader)?, double(reader)?, double(reader)?, double(reader)?]))
            }
            // count, then per key: varint key index + int32 constant index
            CONSTANT_TABLE_WITH_CONSTANTS => {
                let pair = |reader: &mut Reader<'_>| Ok((reader.number()?, i32::from_le_bytes(reader.array()?)));
                Self::TableWithConstants(Box::new(reader.list(pair)?))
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
            CONSTANT_CLASS_SHAPE => Self::ClassShape(Box::new(ClassShape::parse(reader, version)?)),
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
