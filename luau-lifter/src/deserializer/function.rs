use std::borrow::Cow;

use super::{Read, Reader, bytecode::CLASSES, constant::Constant};
use crate::{instruction::Word, op_code::OpCode::LOP_CONSTRUCT};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebugLocal {
    /// One-based index into the chunk string table; zero means no name.
    pub name_index: usize,
    /// Inclusive bytecode PC where the local becomes visible.
    pub start_pc: usize,
    /// Exclusive bytecode PC where the local stops being visible.
    pub end_pc: usize,
    pub register: u8,
}

/// The main prototype of a module with the `--!native` hot comment.
pub(crate) const LPF_NATIVE_MODULE: u8 = 1 << 0;
/// A function with the `@native` attribute.
pub(crate) const LPF_NATIVE_FUNCTION: u8 = 1 << 2;
const LPF_INLINABLE: u8 = 1 << 3;
/// The script has `export` in it.
pub(crate) const LPF_USES_EXPORT: u8 = 1 << 4;

/// Bytecode type tags (`LuauBytecodeType` in Luau's `Bytecode.h`).
pub const LBC_TYPE_NIL: u8 = 0;
pub const LBC_TYPE_BOOLEAN: u8 = 1;
pub const LBC_TYPE_NUMBER: u8 = 2;
pub const LBC_TYPE_STRING: u8 = 3;
pub const LBC_TYPE_TABLE: u8 = 4;
pub const LBC_TYPE_FUNCTION: u8 = 5;
pub const LBC_TYPE_THREAD: u8 = 6;
pub const LBC_TYPE_VECTOR: u8 = 8;
pub const LBC_TYPE_BUFFER: u8 = 9;
pub const LBC_TYPE_ANY: u8 = 15;
pub const LBC_TYPE_TAGGED_USERDATA_BASE: u8 = 64;
pub const LBC_TYPE_TAGGED_USERDATA_END: u8 = 64 + 32;
pub const LBC_TYPE_OPTIONAL_BIT: u8 = 1 << 7;

/// A typed local register range recorded by the compiler (types version >= 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TypedLocal {
    pub type_tag: u8,
    pub register: u8,
    pub start_pc: usize,
    pub end_pc: usize,
}

/// Compiler-recorded type information for one prototype.
///
/// `parameter_types` is the function signature (`LBC_TYPE_FUNCTION`, count,
/// then one tag per parameter, `self` included); it is present only when the
/// source annotated at least one parameter with a non-`any` type, so every
/// entry here is source-recoverable.  Local and upvalue tags are inferred by
/// the compiler from annotations and literal/builtin expressions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FunctionTypeInfo {
    pub parameter_types: Vec<u8>,
    pub upvalue_types: Vec<u8>,
    pub local_types: Vec<TypedLocal>,
}

impl FunctionTypeInfo {
    fn parse(raw: &[u8]) -> Option<Self> {
        fn varint(input: &[u8], pos: &mut usize) -> Option<usize> {
            let mut result = 0usize;
            let mut shift = 0;
            loop {
                let byte = *input.get(*pos)?;
                *pos += 1;
                let part = usize::from(byte & 0x7f);
                if shift >= usize::BITS || part > (usize::MAX >> shift) { return None; }
                result |= part << shift;
                shift += 7;
                if byte & 0x80 == 0 {
                    return Some(result);
                }
            }
        }
        if raw.is_empty() {
            return None;
        }
        let mut pos = 0;
        let function_size = varint(raw, &mut pos)?;
        let upvalue_count = varint(raw, &mut pos)?;
        let local_count = varint(raw, &mut pos)?;
        let function = raw.get(pos..pos.checked_add(function_size)?)?;
        pos += function_size;
        let parameter_types = match function {
            [] => Vec::new(),
            [LBC_TYPE_FUNCTION, count, rest @ ..] if rest.len() == usize::from(*count) => {
                rest.to_vec()
            }
            _ => return None,
        };
        let upvalue_types = raw.get(pos..pos.checked_add(upvalue_count)?)?.to_vec();
        pos += upvalue_count;
        // A record takes at least four bytes (tag, register, two varints):
        // a count the blob cannot hold is corrupt, not an allocation size.
        if local_count > (raw.len() - pos) / 4 {
            return None;
        }
        let mut local_types = Vec::with_capacity(local_count);
        for _ in 0..local_count {
            let type_tag = *raw.get(pos)?;
            let register = *raw.get(pos + 1)?;
            pos += 2;
            let start_pc = varint(raw, &mut pos)?;
            let length = varint(raw, &mut pos)?;
            local_types.push(TypedLocal {
                type_tag,
                register,
                start_pc,
                end_pc: start_pc.checked_add(length)?,
            });
        }
        Some(Self {
            parameter_types,
            upvalue_types,
            local_types,
        })
    }
}

/// Where each word stands in the source, as the bytecode has it: the line of a
/// word is the sum of the steps up to its run of `1 << gap` words, and of the
/// offsets up to it, which wrap at a byte.
#[derive(Debug, Clone)]
pub struct Lines<'a> {
    pub gap: u8,
    /// By word.
    pub offsets: Cow<'a, [u8]>,
    /// By run; little endian.
    pub steps: Cow<'a, [[u8; 4]]>,
}

impl Lines<'_> {
    /// By word.
    pub fn each(&self) -> Vec<Option<u32>> {
        let (mut offset, mut base) = (0u8, 0i32);
        let runs = self.offsets.chunks(1 << self.gap).zip(&*self.steps);
        runs.flat_map(|(words, step)| {
            base = base.wrapping_add(i32::from_le_bytes(*step));
            let base = base;
            words.iter().map(move |&delta| (base, delta))
        })
        .map(|(base, delta)| {
            offset = offset.wrapping_add(delta);
            u32::try_from(base.checked_add(i32::from(offset))?).ok()
        })
        .collect()
    }

    /// The lines of some of the words; 0 for none.
    pub fn of(&self, words: &[u32]) -> Self {
        let all = self.each();
        let mut last = 0;
        let steps = words.iter().map(|&word| {
            let line = all[word as usize].map_or(0, |line| line as i32);
            line.wrapping_sub(std::mem::replace(&mut last, line)).to_le_bytes()
        });
        Self { gap: 0, steps: steps.collect(), offsets: vec![0; words.len()].into() }
    }
}

#[derive(Debug, Default)]
pub struct Function<'a> {
    pub max_stack_size: u8,
    pub num_parameters: u8,
    pub num_upvalues: u8,
    pub is_vararg: bool,
    /// `LuauProtoFlag` bits (`LPF_*`).
    pub flags: u8,
    /// The first byte of its code as it is stored, for the [key](super::key_of).
    pub first: u8,
    pub instructions: Vec<Word>,
    pub constants: Vec<Constant>,
    pub functions: Vec<usize>,
    pub line_defined: usize,
    pub function_name: usize,
    pub lines: Option<Lines<'a>>,
    pub has_debug_info: bool,
    pub debug_locals: Vec<DebugLocal>,
    /// Ordered one-based string-table indices, one entry per upvalue slot.
    pub debug_upvalue_name_indices: Vec<usize>,
    /// Compiler-recorded type information (bytecode version >= 4, types
    /// version 2/3), when the prototype carries any.
    pub type_info: Option<FunctionTypeInfo>,
    /// The words were put in the order of the compiler, and what is known by
    /// word is gone.
    pub moved: bool,
    /// What it would have done in code that never runs and was taken out, for a
    /// person to read.
    pub left_out: String,
}

/// Kinds of [slots](Function::parse) for what a running program learns.
const FEEDBACK_CALL: u8 = 0;
const FEEDBACK_CONSTRUCT: u8 = 1;

/// CONSTRUCT names a slot, and that the constant it is about.
fn name_templates(code: &mut [Word], templates: &[(usize, usize)]) -> Read<()> {
    for word in code.iter_mut().filter(|word| word.code == LOP_CONSTRUCT) {
        let at = templates.binary_search_by_key(&(word.aux as usize), |&(slot, _)| slot);
        let template = at.ok().and_then(|at| u32::try_from(templates[at].1).ok());
        word.aux = template.ok_or(&"an object without a template")?;
    }
    Ok(())
}

impl<'a> Function<'a> {
    pub(crate) fn parse(reader: &mut Reader<'a>, encode_key: u8, version: u8) -> Read<Self> {
        let [max_stack_size, num_parameters, num_upvalues, is_vararg] = reader.array()?;
        let (flags, type_info) =
            if version > 3 { (reader.byte()?, FunctionTypeInfo::parse(reader.string()?)) } else { (0, None) };
        let words = reader.number()?;
        if words == 0 {
            return Err(&"a function without code");
        }
        let code = reader.take(words.checked_mul(4).ok_or(&"a list is longer than the bytecode")?)?;
        let mut instructions = Word::read_all(code.as_chunks().0, encode_key)?;
        let constants = reader.list(|reader| Constant::parse(reader, version))?;
        let functions = reader.list(Reader::number)?;
        let line_defined = reader.number()?;
        let function_name = reader.number()?;
        let mut lines = None;
        if reader.byte()? != 0 {
            let gap = reader.byte()?;
            // The VM shifts 32 bits.
            if gap >= 32 {
                return Err(&"lines too far apart");
            }
            let offsets = reader.take(words)?;
            let steps = reader.take((((words - 1) >> gap) + 1) * 4)?.as_chunks().0;
            lines = Some(Lines { gap, offsets: offsets.into(), steps: steps.into() });
        }
        let has_debug_info = reader.byte()? != 0;
        let (mut debug_locals, mut debug_upvalue_name_indices) = (Vec::new(), Vec::new());
        if has_debug_info {
            debug_locals = reader.list(|reader| {
                let (name_index, start_pc) = (reader.number()?, reader.number()?);
                Ok(DebugLocal { name_index, start_pc, end_pc: reader.number()?, register: reader.byte()? })
            })?;
            debug_upvalue_name_indices = reader.list(Reader::number)?;
        }
        // v11+: what the running program learns, by slots. Only the template of an
        // object that is made says something of the source.
        if version >= 11 {
            let mut templates = Vec::new();
            for slot in 0..reader.count()? {
                match (reader.byte()?, reader.number()?) {
                    (FEEDBACK_CALL, _) => {}
                    (FEEDBACK_CONSTRUCT, template) if version == CLASSES => templates.push((slot, template)),
                    _ => return Err(&"feedback of an unknown kind"),
                }
            }
            if !templates.is_empty() {
                name_templates(&mut instructions, &templates)?;
            }
        }
        // v12+ stores a cost-model varint for inlinable prototypes. It has no
        // source-level meaning, but must be consumed before the next prototype.
        if version >= 12 && flags & LPF_INLINABLE != 0 {
            reader.wide()?;
        }
        // The two forms of classes have one number.
        if version == CLASSES && !reader.rest().is_empty() {
            return Err(&"a function that ends too early");
        }
        Ok(Self {
            max_stack_size,
            num_parameters,
            num_upvalues,
            is_vararg: is_vararg != 0,
            flags,
            first: code[0],
            instructions,
            constants,
            functions,
            line_defined,
            function_name,
            lines,
            has_debug_info,
            debug_locals,
            debug_upvalue_name_indices,
            type_info,
            moved: false,
            left_out: String::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Function, FunctionTypeInfo, Reader, TypedLocal, Word};

    #[test]
    fn parses_type_info_block() {
        // typeinfo: function sig size=5, 1 upvalue, 2 locals
        // sig: FUNCTION, 3 params: number, string?, tagged#2
        let raw = [
            5u8, 1, 2, // sizes
            super::LBC_TYPE_FUNCTION, 3, super::LBC_TYPE_NUMBER,
            super::LBC_TYPE_STRING | super::LBC_TYPE_OPTIONAL_BIT,
            super::LBC_TYPE_TAGGED_USERDATA_BASE + 2,
            super::LBC_TYPE_TABLE, // upvalue
            super::LBC_TYPE_VECTOR, 4, 10, 5, // local: vector in r4, pc 10..15
            super::LBC_TYPE_BUFFER, 7, 0x80, 0x01, 3, // local: buffer in r7, pc 128..131
        ];
        let info = FunctionTypeInfo::parse(&raw).expect("typeinfo");
        assert_eq!(
            info.parameter_types,
            vec![
                super::LBC_TYPE_NUMBER,
                super::LBC_TYPE_STRING | super::LBC_TYPE_OPTIONAL_BIT,
                super::LBC_TYPE_TAGGED_USERDATA_BASE + 2
            ]
        );
        assert_eq!(info.upvalue_types, vec![super::LBC_TYPE_TABLE]);
        assert_eq!(
            info.local_types,
            vec![
                TypedLocal { type_tag: super::LBC_TYPE_VECTOR, register: 4, start_pc: 10, end_pc: 15 },
                TypedLocal { type_tag: super::LBC_TYPE_BUFFER, register: 7, start_pc: 128, end_pc: 131 },
            ]
        );
        // Empty block and truncated block.
        assert!(FunctionTypeInfo::parse(&[]).is_none());
        assert!(FunctionTypeInfo::parse(&[5, 0, 0, super::LBC_TYPE_FUNCTION, 3]).is_none());
        // A local count no blob can hold is refused before anything is
        // allocated for it (2^55 records would abort the process).
        let mut huge = vec![0, 0];
        huge.extend(leb128(1 << 55));
        huge.extend([0; 8]);
        assert!(FunctionTypeInfo::parse(&huge).is_none());
        let mut sizes = vec![];
        sizes.extend(leb128(usize::MAX));
        sizes.extend([0, 0]);
        assert!(FunctionTypeInfo::parse(&sizes).is_none());
    }

    fn leb128(mut value: usize) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let mut byte = (value & 0x7f) as u8;
            value >>= 7;
            if value != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if value == 0 {
                return out;
            }
        }
    }

    #[test]
    fn parses_debug_locals_and_ordered_upvalue_names() {
        let mut bytes = vec![3, 0, 2, 0, 0];
        bytes.extend(leb128(0)); // type info
        bytes.extend(leb128(1)); // instruction count
        bytes.extend(0u32.to_le_bytes()); // NOP
        bytes.extend(leb128(0)); // constants
        bytes.extend(leb128(0)); // child protos
        bytes.extend(leb128(12)); // line defined
        bytes.extend(leb128(1)); // function debug name
        bytes.push(0); // no line info
        bytes.push(1); // has debug info
        bytes.extend(leb128(1)); // local count
        bytes.extend(leb128(2)); // local name
        bytes.extend(leb128(0)); // start pc
        bytes.extend(leb128(1)); // end pc
        bytes.push(2); // register
        bytes.extend(leb128(2)); // upvalue count
        bytes.extend(leb128(3));
        bytes.extend(leb128(4));

        let mut reader = Reader::new(&bytes);
        let function = Function::parse(&mut reader, 1, 9).expect("function must parse");
        assert!(reader.rest().is_empty());
        assert_eq!(function.debug_locals.len(), 1);
        let local = &function.debug_locals[0];
        assert_eq!(local.name_index, 2);
        assert_eq!(local.start_pc, 0);
        assert_eq!(local.end_pc, 1);
        assert_eq!(local.register, 2);
        assert_eq!(function.debug_upvalue_name_indices, vec![3, 4]);
    }

    #[test]
    fn rejects_empty_instruction_stream() {
        let mut bytes = vec![1, 0, 0, 0, 0];
        bytes.extend(leb128(0)); // type info
        bytes.extend(leb128(0)); // instruction count

        assert!(Function::parse(&mut Reader::new(&bytes), 1, 9).is_err());
    }

    #[test]
    fn rejects_truncated_aux_instruction() {
        // GETGLOBAL has a two-word encoding, but only its opcode word is present.
        assert!(Word::read_all(&[[7, 0, 0, 0]], 1).is_err());
    }

    #[test]
    fn rejects_invalid_opcode_without_panicking() {
        assert!(Word::read_all(&[[96, 0, 0, 0]], 1).is_err());
    }

    #[test]
    fn rejects_oversized_line_gap() {
        let mut bytes = vec![1, 0, 0, 0, 0];
        bytes.extend(leb128(0)); // type info
        bytes.extend(leb128(1)); // instruction count
        bytes.extend(0u32.to_le_bytes()); // NOP
        bytes.extend(leb128(0)); // constants
        bytes.extend(leb128(0)); // child protos
        bytes.extend(leb128(0)); // line defined
        bytes.extend(leb128(0)); // function name
        bytes.push(1); // has line info
        bytes.push(u8::MAX); // invalid shift amount

        assert!(Function::parse(&mut Reader::new(&bytes), 1, 9).is_err());
    }
}
