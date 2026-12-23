//! What code would have done that never runs, in a few words: its calls and
//! stores. Who looks for one of them has to find it.

use super::*;

/// So many of them are named, and texts so long shown.
const SHOWN: usize = 6;
const LONG: usize = 40;

/// What a register holds, if that can be said shortly.
enum Held {
    Name(String),
    Method(String),
    Constant(String),
}

impl Body<'_, '_> {
    /// What is said in the function and not in the code that is made of its words
    /// `from`, as `name("text", ..)` and `name.field = ..`. Empty for nothing.
    pub fn left_out(&self, from: &[u32]) -> String {
        let code = &self.function.instructions;
        let Some(blocks) = Blocks::split(code) else { return String::new() };
        let mut stays = vec![false; code.len()];
        from.iter().for_each(|&pc| stays[pc as usize] = true);
        let mut said: Vec<String> = Vec::new();
        for Block { start, end, .. } in blocks.all {
            let mut held: FxHashMap<u8, Held> = FxHashMap::default();
            for (word, &stays) in code[start as usize..end as usize].iter().zip(&stays[start as usize..end as usize]) {
                let Some(act) = self.says(*word, &mut held).filter(|act| !stays && !said.contains(act)) else { continue };
                said.push(act);
            }
        }
        match said.len().checked_sub(SHOWN + 1) {
            None => said.join(", "),
            Some(more) => format!("{} and {} more", said[..SHOWN].join(", "), more + 1),
        }
    }

    /// What an operation does, if that is more than to leave something in a
    /// register.
    fn says(&self, word: Word, held: &mut FxHashMap<u8, Held>) -> Option<String> {
        let Word { code, a, b, aux, .. } = word;
        let name = |held: Option<&Held>| match held {
            Some(Held::Name(name)) => Some(name.clone()),
            _ => None,
        };
        let field = |base: u8, held: &FxHashMap<u8, Held>| {
            let base = name(held.get(&base)).unwrap_or_default();
            self.name(aux as usize).map(|field| format!("{base}.{field}"))
        };
        let new = match code {
            LOP_SETTABLEKS => return field(b, held).map(|field| format!("{field} = ..")),
            LOP_SETGLOBAL => return self.name(aux as usize).map(|name| format!("{name} = ..")),
            LOP_CALL | LOP_CALLFB => {
                let (callee, first) = match held.get(&a) {
                    Some(Held::Name(name)) => (name.as_str(), 1),
                    Some(Held::Method(name)) => (name.as_str(), 2),
                    _ => {
                        held.retain(|&reg, _| reg < a);
                        return None;
                    }
                };
                let mut list: Vec<&str> = (a.saturating_add(first)..a.saturating_add(b)).map(|reg| match held.get(&reg) {
                    Some(Held::Constant(text)) => text,
                    _ => "..",
                }).collect();
                if b == 0 {
                    list.push("..");
                }
                list.dedup();
                let call = format!("{callee}({})", list.join(", "));
                held.retain(|&reg, _| reg < a);
                return Some(call);
            }
            LOP_GETIMPORT => {
                let part = |at: u32| self.name((aux >> (20 - 10 * at)) as usize & 1023);
                (0..aux >> 30).map(part).collect::<Option<Vec<_>>>().map(|parts| Held::Name(parts.join(".")))
            }
            LOP_GETGLOBAL => self.name(aux as usize).map(|name| Held::Name(name.into())),
            LOP_GETTABLEKS => field(b, held).map(Held::Name),
            LOP_NAMECALL => {
                let object = name(held.get(&b)).unwrap_or_default();
                self.name(aux as usize).map(|name| Held::Method(format!("{object}:{name}")))
            }
            LOP_LOADK => match self.function.constants.get(word.d() as usize) {
                Some(&Constant::Number(number)) => Some(Held::Constant(number.to_string())),
                _ => self.text(word.d() as usize).map(|text| Held::Constant(format!("\"{text}\""))),
            },
            LOP_LOADN => Some(Held::Constant(word.d().to_string())),
            _ => None,
        };
        match new {
            Some(new) => drop(held.insert(a, new)),
            None => drop(held.remove(&a)),
        }
        None
    }

    fn text(&self, constant: usize) -> Option<&str> {
        let &Constant::String(name) = self.function.constants.get(constant)? else { return None };
        let text = std::str::from_utf8(self.chunk.string_table.get(name.checked_sub(1)?)?).ok()?;
        (text.len() <= LONG && !text.contains(|c: char| c.is_control() || matches!(c, '"' | '\\'))).then_some(text)
    }

    fn name(&self, constant: usize) -> Option<&str> {
        self.text(constant).filter(|name| !name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'))
    }
}
