//! The types of variables that the bytecode records, as annotations. The compiler
//! notes them for native code, what the source said and what it works out by
//! itself; only the first is something to read, and only that is always right.

use super::*;
use crate::{
    deserializer::function::{
        LBC_TYPE_ANY, LBC_TYPE_BOOLEAN, LBC_TYPE_NIL, LBC_TYPE_NUMBER, LBC_TYPE_OPTIONAL_BIT, LBC_TYPE_STRING, LBC_TYPE_TABLE,
        LBC_TYPE_TAGGED_USERDATA_BASE, LBC_TYPE_VECTOR,
    },
    engine::names,
};

/// So many operations are looked at for all the types of a function: at each
/// place there are no more variables than registers.
const MOST: usize = 1 << 22;

/// What the compiler knew of a value whose type it recorded or not.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Told {
    Nothing,
    /// The source describes its fields, so what they hold is right.
    Table,
    /// What such a field holds, or is made of that.
    Inside,
    Type,
}

impl Builder<'_, '_> {
    /// The types that are recorded of variables, where the declaration does not
    /// say as much. Those that are only a table or a function have none.
    pub(super) fn annotate(&mut self) {
        let chunk = self.program.chunk;
        let types = |proto: ProtoId| self.program.function(proto).type_info.as_ref();
        let own = types(self.ir.proto()).map_or(&[][..], |types| &types.local_types);
        // By value: what is recorded of it.
        let mut told: Vec<(usize, u8)> = Vec::new();
        let mut left = MOST;
        for typed in own {
            // It begins at its initializer, or right behind it.
            let from = self.ir.ops.partition_point(|op| op.end.index() < typed.start_pc);
            let end = self.ir.ops.partition_point(|op| op.pc.index() < typed.end_pc).max(from);
            let Some(rest) = left.checked_sub(end - from) else { return };
            left = rest;
            let made = self.ir.ops[from..end].iter().flat_map(|op| op.writes.range());
            told.extend(made.filter(|&value| self.ir.values[value].reg.0 == typed.register).map(|value| (value, typed.type_tag)));
        }
        for site in &self.ir.closures {
            let shared = types(site.child).map_or(&[][..], |types| &types.upvalue_types);
            for (&capture, &tag) in self.ir.captures[site.captures.range()].iter().zip(shared) {
                if let Capture::Value(value) | Capture::Shared(value) = capture {
                    told.push((value.index(), tag));
                }
            }
        }
        told.sort_unstable();
        told.dedup();
        let tagged = told.iter().map(|&(value, tag)| (self.plan.variable[value], tag));
        let mut tags: Vec<(VarId, u8)> = tagged.filter(|(var, _)| var.known()).collect();
        tags.sort_unstable();
        tags.dedup();
        if tags.is_empty() {
            return;
        }
        let known = |value: usize| (self.plan.variable[value], value);
        let is_told = |(var, _): &(VarId, usize)| tags.binary_search_by_key(var, |tag| tag.0).is_ok();
        let mut values: Vec<(VarId, usize)> = (0..self.ir.joins as usize).map(known).filter(is_told).collect();
        values.sort_unstable();
        for at in 0..tags.len() {
            let (var, tag) = tags[at];
            // One of two types is none.
            let one = |other: Option<&(VarId, u8)>| other.is_none_or(|other| other.0 != var);
            if !one(tags.get(at + 1)) || at > 0 && !one(tags.get(at - 1)) {
                continue;
            }
            let Some((name, optional)) = names::recorded(tag, chunk, self.program.is_game()) else { continue };
            // Every value of it has to be one of those.
            let of = |tag: u8| match tag {
                LBC_TYPE_BOOLEAN => Kind::Boolean,
                LBC_TYPE_NUMBER => Kind::Number,
                LBC_TYPE_STRING => Kind::String,
                _ => Kind::Table,
            };
            let from = values.partition_point(|&(other, _)| other < var);
            let mut values = values[from..].iter().take_while(|&&(other, _)| other == var).map(|&(_, value)| value).peekable();
            let asks = tag != LBC_TYPE_NIL && values.peek().is_some_and(|&first| self.is_untold(first, tag, &told));
            let whole = values.all(|value| told.binary_search(&(value, tag)).is_ok() || self.ir.values[value].kind == of(tag));
            let local = self.local_of(var);
            if asks && whole && !self.tree.locals[local.index()].parameter {
                let text = (chunk.string_table.len() + self.tree.texts.len()) as u32 + 1;
                self.tree.texts.push(&format!("{name}{}", if optional { "?" } else { "" }));
                self.tree.locals[local.index()].annotation = text;
            }
        }
    }

    /// Whether only the source can have said the type of a value. The compiler
    /// works some out by itself, from a library or from the object a field is of:
    /// to it `(a - b).Magnitude` is a vector as well. `told`: what is recorded.
    fn is_untold(&self, value: usize, tag: u8, told: &[(usize, u8)]) -> bool {
        let Definition::Result(op) = self.ir.values[value].definition else { return false };
        match self.ir.op(op).code {
            LOP_CALL => !self.is_library_call(op),
            LOP_GETTABLE | LOP_GETTABLEKS | LOP_GETTABLEN | LOP_GETUDATAKS | LOP_NAMECALL => {
                match self.known_type(self.ir.operands(op)[0], told, 0) {
                    Told::Nothing | Told::Table => true,
                    // `:match` gives a text to it, though it may find none.
                    Told::Inside if self.ir.op(op).code == LOP_NAMECALL => false,
                    Told::Inside => !matches!(tag & !LBC_TYPE_OPTIONAL_BIT, LBC_TYPE_VECTOR | LBC_TYPE_TAGGED_USERDATA_BASE..),
                    Told::Type => false,
                }
            }
            LOP_GETGLOBAL | LOP_GETVARARGS | LOP_LOADNIL => true,
            _ => false,
        }
    }

    /// Whether a call is of a function that the compiler knows by its name.
    fn is_library_call(&self, call: OpId) -> bool {
        // One that is put back names no value.
        let Some(callee) = self.ir.operands(call).first().and_then(|&callee| self.ir.maker(callee)) else { return false };
        self.ir.op(callee).code == LOP_GETIMPORT
            && self.program.fixed_import(self.program.function(self.ir.proto()), self.ir.word(callee).aux)
    }

    /// What the compiler knew of a value.
    fn known_type(&self, value: ValueId, told: &[(usize, u8)], depth: u32) -> Told {
        let of = |tag: Option<&u8>| match tag.map(|tag| tag & !LBC_TYPE_OPTIONAL_BIT) {
            None | Some(LBC_TYPE_ANY) => Told::Nothing,
            Some(LBC_TYPE_TABLE) => Told::Table,
            Some(_) => Told::Type,
        };
        let recorded = told.partition_point(|other| other.0 < value.index());
        if let Some((_, tag)) = told.get(recorded).filter(|other| other.0 == value.index()) {
            return of(Some(tag));
        }
        if depth == 16 {
            return Told::Type;
        }
        let own = self.program.function(self.ir.proto()).type_info.as_ref();
        let op = match self.ir.value(value).definition {
            Definition::Parameter => return of(own.and_then(|own| own.parameter_types.get(usize::from(self.ir.value(value).reg.0)))),
            Definition::Join { .. } => return Told::Inside,
            Definition::Result(op) => op,
        };
        let operand = |at: usize| self.known_type(self.ir.operands(op)[at], told, depth + 1);
        match self.ir.op(op).code {
            LOP_GETUPVAL => of(own.and_then(|own| own.upvalue_types.get(usize::from(self.ir.word(op).b)))),
            LOP_CALL if self.is_library_call(op) => Told::Type,
            LOP_CALL | LOP_NEWTABLE | LOP_DUPTABLE | LOP_GETIMPORT | LOP_GETGLOBAL | LOP_GETVARARGS => Told::Nothing,
            LOP_MOVE => operand(0),
            LOP_GETTABLE | LOP_GETTABLEKS | LOP_GETTABLEN | LOP_GETUDATAKS | LOP_NAMECALL => match operand(0) {
                Told::Table => Told::Inside,
                other => other,
            },
            _ => Told::Type,
        }
    }
}
