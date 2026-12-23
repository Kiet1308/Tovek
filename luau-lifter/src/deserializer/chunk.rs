use super::{Read, Reader, function::Function};

#[derive(Debug)]
pub struct Chunk<'a> {
    pub version: u8,
    // String bytes stay in the caller's bytecode until lifting finishes. AST
    // literals and public reports still take ownership of the bytes they need.
    pub string_table: Vec<&'a [u8]>,
    pub functions: Vec<Function<'a>>,
    pub main: usize,
    /// Types version 3: names of the host userdata types referenced by tagged
    /// type tags (`LBC_TYPE_TAGGED_USERDATA_BASE + index`), keyed by that
    /// zero-based index.
    pub userdata_type_names: Vec<(u8, &'a [u8])>,
}

impl<'a> Chunk<'a> {
    pub(crate) fn parse(reader: &mut Reader<'a>, encode_key: u8, version: u8) -> Read<Self> {
        let types_version = reader.byte()?;
        if types_version > 3 {
            return Err(&"no version of type information that is known");
        }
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
        Ok(Self { version, string_table, functions, main, userdata_type_names })
    }
}
