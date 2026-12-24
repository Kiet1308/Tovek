use super::{
    Read, Reader,
    bytecode::{CLASSES, FIRST_CLASSES},
    function::Function,
};

#[derive(Debug)]
pub struct Chunk<'a> {
    pub version: u8,
    /// All from the strings on.
    pub bytes: &'a [u8],
    /// What stands behind its end.
    pub rest: &'a [u8],
    /// The bytes themselves stay in there.
    pub string_table: Vec<&'a [u8]>,
    pub functions: Vec<Function<'a>>,
    pub main: usize,
    /// Types version 3: names of the host userdata types referenced by tagged
    /// type tags (`LBC_TYPE_TAGGED_USERDATA_BASE + index`), keyed by that
    /// zero-based index.
    pub userdata_type_names: Vec<(u8, &'a [u8])>,
    /// The classes of the source, once the input was looked at.
    pub classes: Vec<Class>,
    /// They are of the first kind: `class A` is a constant that all of the script
    /// sees, and `A.new` makes an object.
    pub first_classes: bool,
    /// Its tests were looked at that the code itself answers, or need not be.
    pub settled: bool,
}

/// A class of the source. Copies of the code around it make it again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Class {
    /// The class a method of which it is written in.
    pub around: Option<usize>,
    /// The first of its private fields among all private members of the chunk;
    /// its private methods follow. Their names stand behind the string table.
    pub private: usize,
    pub private_fields: u8,
    pub private_methods: u8,
}

impl<'a> Chunk<'a> {
    /// How many private members its classes have. Their names stand behind the
    /// string table.
    pub(crate) fn private_count(&self) -> usize {
        self.classes.iter().map(|class| usize::from(class.private_fields) + usize::from(class.private_methods)).sum()
    }

    pub(crate) fn parse(reader: &mut Reader<'a>, encode_key: u8, version: u8) -> Read<Self> {
        let types_version = if version > 3 { reader.byte()? } else { 0 };
        if types_version > 3 {
            return Err(&"no version of type information that is known");
        }
        let bytes = reader.rest();
        let string_table = reader.list(Reader::string)?;
        let mut userdata_type_names = Vec::new();
        while types_version == 3 {
            let index = reader.byte()?;
            if index == 0 {
                break;
            }
            let name = reader.number()?.checked_sub(1).and_then(|name| string_table.get(name));
            userdata_type_names.extend(name.map(|&name| (index - 1, name)));
        }
        let functions = reader.list(|reader| {
            if version < 12 {
                return Function::parse(reader, encode_key, version);
            }
            // v12+ prefixes every prototype with its exact encoded size. Parse
            // only within that slice, then resume at the declared boundary so
            // unknown trailing fields remain forward-compatible.
            let size = reader.number()?;
            Function::parse(&mut Reader::new(reader.take(size)?), encode_key, version)
        })?;
        let main = reader.number()?;
        let first_classes = version == FIRST_CLASSES;
        let version = if first_classes { CLASSES } else { version };
        let rest = reader.rest();
        Ok(Self { version, bytes, rest, string_table, functions, main, userdata_type_names, classes: Vec::new(), first_classes, settled: false })
    }
}
