//! VM constructors shared by the general lifter and the checked emitter.
//! Creation identity belongs to a site. Sharing belongs to a constant in
//! its parent prototype and must survive either choice of implementation.

use super::{BytecodeConstant, BytecodeFunction, scalar_literal};
use by_address::ByAddress;
use parking_lot::Mutex;
use triomphe::Arc;

pub(crate) type Child = (ByAddress<Arc<Mutex<ast::Function>>>, usize, Option<String>);

pub(crate) struct Site {
    pub parent: usize,
    pub pc: usize,
    pub child: usize,
    pub constant: Option<usize>,
}

impl Site {
    pub fn instantiate(
        &self,
        proto: &BytecodeFunction,
        strings: &[&[u8]],
        parent: Option<&str>,
    ) -> Child {
        let identity =
            parent.map(|id| format!("{id}/p{}@pc{}:p{}", self.parent, self.pc, self.child));
        let name = proto
            .function_name
            .checked_sub(1)
            .map(|index| String::from_utf8_lossy(strings[index]).into_owned());
        let function = ast::Function {
            bytecode_proto_id: Some(self.child),
            closure_constant: self.constant,
            bytecode_function_id: identity.clone(),
            retain_for_reconstruction: crate::reconstruction_candidates::retain(
                proto,
                name.as_deref(),
            ),
            native: proto.flags & crate::deserializer::function::LPF_NATIVE_FUNCTION != 0,
            name,
            ..Default::default()
        };
        (
            ByAddress(Arc::new(Mutex::new(function))),
            self.child,
            identity,
        )
    }
}

/// Preserve the initial allocation. Among other things, the hash capacity
/// can affect the observable order of iteration.
pub(crate) fn empty_table(encoded_hash: u8, array: u32) -> ast::Table {
    let hash = if encoded_hash == 0 {
        0
    } else {
        1u32 << (u32::from(encoded_hash) - 1).min(30)
    };
    ast::Table(
        Vec::new(),
        Default::default(),
        ast::TableShape::NewTable { hash, array },
    )
}

/// The loader builds constants in order. Later values read as nil. Keys
/// must precede the template. A nested table or closure would be shared
/// by every copy, which cannot be spelled by a fresh constructor.
pub(crate) fn template(
    constants: &[BytecodeConstant],
    strings: &[&[u8]],
    index: usize,
) -> Option<ast::Table> {
    let key = |at: usize| {
        if at >= index || matches!(constants[at], BytecodeConstant::Nil) {
            return None;
        }
        scalar_literal(&constants[at], strings).map(ast::RValue::from)
    };
    let mut waiting = 0u32;
    let entries: Vec<_> = match constants.get(index)? {
        BytecodeConstant::TableWithConstants(pairs) => pairs
            .iter()
            .enumerate()
            .map(|(slot, &(at, value))| {
                let value = match usize::try_from(value) {
                    Err(_) => {
                        waiting |= 1u32.checked_shl(slot as u32).unwrap_or(0);
                        ast::Literal::Number(0.0)
                    }
                    Ok(i) if i >= index => ast::Literal::Nil,
                    Ok(i) => scalar_literal(&constants[i], strings)?,
                };
                Some((Some(key(at)?), value.into()))
            })
            .collect::<Option<_>>()?,
        BytecodeConstant::Table(keys) => {
            waiting = u32::MAX;
            keys.iter()
                .map(|&at| Some((Some(key(at)?), ast::Literal::Number(0.0).into())))
                .collect::<Option<_>>()?
        }
        _ => return None,
    };
    let keys = u32::try_from(entries.len()).ok()?;
    Some(ast::Table(
        entries,
        Default::default(),
        ast::TableShape::Template { keys, waiting },
    ))
}
