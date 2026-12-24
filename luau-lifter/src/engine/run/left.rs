//! What a try leaves for the next one. A script with a test that it answers
//! itself is written once more without the test, and only a few of its functions
//! change by that. The values and the plans of all others are the same again, as
//! long as what they ask of the rest of the script has the same answer.

use super::{Calls, Planned};
use crate::{
    deserializer::chunk::Chunk,
    engine::{
        decide,
        input::{self, Before, Kept, Settled},
        program::{Program, Rules, Slot},
        ssa::{self, Built, Named, Pc, ProtoId, Restored},
    },
};

/// Why a script is written once more: [`super::Stop::Asks`].
pub(in crate::engine) struct Asked {
    /// These words are calls.
    kept: Vec<Kept>,
    /// The function that asks, if its own code told the answer.
    settled: Option<Settled>,
    left: Left,
}

#[derive(Default)]
pub(in crate::engine) struct Left {
    rules: Rules,
    texts: Vec<Box<str>>,
    functions: Vec<Function>,
}

struct Function {
    around: Around,
    built: Option<Built>,
    /// Made for what was built.
    plan: Option<Box<decide::Plan>>,
}

/// What the values of a function and its plan depend on beside its own code and
/// the rules.
#[derive(PartialEq)]
struct Around {
    /// Whether its upvalues change, and those of the functions made in it.
    slots: Vec<(bool, bool)>,
    shares_lines: bool,
    calls: Vec<Restored>,
    called: Vec<Named>,
    asked: Vec<(ProtoId, Pc)>,
    held: Vec<(ProtoId, u8)>,
    copied: bool,
}

fn slots(program: &Program, id: ProtoId) -> Vec<(bool, bool)> {
    let made = input::children(program.function(id)).map(|child| ProtoId(child as u32));
    let all = [id].into_iter().chain(made).flat_map(|id| program.slots(id));
    all.map(|slot: &Slot| (slot.readonly, slot.written)).collect()
}

impl Around {
    fn of(program: &Program, calls: &Calls, id: ProtoId) -> Self {
        Self {
            slots: slots(program, id),
            shares_lines: program.proto(id).shares_lines,
            calls: calls.recovered.calls(id).to_vec(),
            called: calls.made_in(id).to_vec(),
            asked: calls.asked_in(id).to_vec(),
            held: calls.held_by(id).to_vec(),
            copied: calls.copied.binary_search(&id).is_ok(),
        }
    }
}

impl Asked {
    /// Takes the tests out of the functions that answer them. What these were, and
    /// what is left of the try for the next one.
    pub fn settled<'a>(self, chunk: &mut Chunk<'a>) -> (Vec<Before<'a>>, Left) {
        let changed = input::settle(chunk, &self.kept, self.settled);
        chunk.settled = true;
        let mut left = self.left;
        for function in &changed {
            let changed = &mut left.functions[function.id];
            (changed.built, changed.plan) = (None, None);
        }
        (changed, left)
    }

    /// `ahead`: the functions that are planned, and `built` those that are not.
    #[cold]
    pub(super) fn new(
        program: &Program,
        calls: &Calls,
        ahead: Vec<Option<Planned>>,
        built: Vec<Option<Built>>,
        settled: Option<Settled>,
    ) -> Box<Self> {
        let mut this = Box::new(Self {
            kept: super::kept(program, calls),
            settled,
            left: Left { rules: Rules::of(program), texts: calls.recovered.texts.clone(), functions: Vec::with_capacity(built.len()) },
        });
        let ahead = ahead.into_iter().chain(std::iter::repeat_with(|| None));
        for ((id, built), planned) in (0..).map(ProtoId).zip(built).zip(ahead) {
            let restored = calls.recovered.calls(id);
            // One that was planned another way at last is planned again.
            let whole = |ir: &ssa::Ir| ir.restored.len() == restored.len() && ir.ranges.len() == program.ranges(id).len();
            let (built, plan) = match planned {
                Some(Ok((ir, plan))) if whole(&ir) => (Some(ir.kept()), Some(plan)),
                _ => (built, None),
            };
            this.left.functions.push(Function { around: Around::of(program, calls, id), built, plan });
        }
        this
    }
}

impl Left {
    /// The functions without a call put back, for who looks for calls.
    pub fn built(&mut self, program: &Program) -> Vec<Option<Built>> {
        if !self.rules.hold_in(program) {
            *self = Self::default();
        }
        self.functions.iter_mut().zip(0..).map(|(function, id)| {
            function.built.take_if(|_| function.around.calls.is_empty() && function.around.slots == slots(program, ProtoId(id)))
        }).collect()
    }

    /// The functions whose plans are as good as new; of those without calls `built`
    /// has them back.
    pub fn planned<'a>(self, program: &'a Program<'a>, calls: &'a Calls, built: &mut [Option<Built>]) -> Vec<Option<Planned<'a>>> {
        let same_texts = self.texts == calls.recovered.texts;
        self.functions.into_iter().zip(built).zip((0..).map(ProtoId)).map(|((function, built), id)| {
            let plan = function.plan?;
            let bare = function.around.calls.is_empty();
            if !(bare || same_texts) || function.around != Around::of(program, calls, id) {
                return None;
            }
            let built = if bare { built.take() } else { function.built };
            let mut ir = built?.with(program, id, calls.recovered.calls(id));
            calls.around(&mut ir);
            Some(Ok((ir, plan)))
        }).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Settings, Workspace, in_order, source};
    use super::Left;
    use crate::engine::input::{Input, VerifiedChunk};

    /// The text does not tell whether anything was left of the first try.
    #[test]
    fn nothing_changes_by_what_is_left() {
        let settings = Settings {
            key: 1, script: None, calls: true, frames: Default::default(), replaceable: false, no_nan: false, unique: false, compact: false,
            longest: usize::MAX, library: None, game: None,
        };
        let mut again = 0;
        for file in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures")).unwrap() {
            let path = file.unwrap().path();
            if path.extension().is_none_or(|end| end != "luaubc") {
                continue;
            }
            let bytes = std::fs::read(&path).unwrap();
            let mut text = |keeps: bool| {
                let Ok(Input::Program(VerifiedChunk { mut chunk, facts })) = Input::read(&bytes, 1, Default::default()) else { return None };
                in_order(&mut chunk, facts, |chunk, facts, left| {
                    again += usize::from(!left.functions.is_empty());
                    let left = if keeps { left } else { Left::default() };
                    source(chunk, facts, left, &settings, &mut Workspace::default())
                }).ok()
            };
            assert!(text(true) == text(false), "{}", path.display());
        }
        assert!(again > 20, "{again}");
    }
}
