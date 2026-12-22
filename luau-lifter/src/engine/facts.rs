//! Per-chunk data. Compute before entering the retry loop. Nothing in this
//! module depends on presentation, the number of workers, or observer flags.

use super::recover::{calls::RetainedCalls, copies};
use std::{
    borrow::Cow,
    sync::{Arc, OnceLock},
};

use ast::{deinline::evidence, reconstruction_search};

use super::input::VerifiedChunk;
use crate::{
    DecompileFailure,
    capture_effects::CaptureEffects,
    chunk_globals, code_names_environment_function, debug_dump_types,
    deserializer::chunk::Chunk,
    reconstruction_candidates, unfold_returns,
    upvalue_analysis::{RawUpvalueAnalysis, decode_source_lines},
};

pub(super) struct Facts<'a> {
    pub chunk: Chunk<'a>,
    pub pc_count: usize,
    pub captures: CaptureEffects,
    /// Those of the input, before calls were put back in it: what a report of
    /// them is checked against.
    pub input_captures: Option<CaptureEffects>,
    pub globals: Arc<ast::ChunkGlobals>,
    pub inlined: Vec<bool>,
    pub contains_copies: Vec<bool>,
    retained_calls: OnceLock<RetainedCalls>,
    pub self_updates: Vec<bool>,
    pub lines_known: bool,
    pub copies: Option<Arc<evidence::Copies>>,
    /// The calls put back in place of inlined copies.
    pub restored: copies::Restored,
    // Absence here means a chunk larger than the whole-file search budget.
    // Its line tables are decoded one function at a time to bound peak memory.
    lines: Option<Arc<Vec<Vec<Option<u32>>>>>,
}

impl<'a> Facts<'a> {
    pub fn build(
        input: VerifiedChunk<'a>,
        analysis: bool,
        calls: Option<(copies::Assumed, &[usize])>,
    ) -> Result<(Self, Option<RawUpvalueAnalysis>), DecompileFailure> {
        let mut chunk = input.into_chunk();
        if ast::env_flag!("MEDAL_DUMP_TYPES") {
            debug_dump_types(&chunk);
        }
        // Observe the original VM instructions, before return normalization.
        let raw = analysis.then(|| RawUpvalueAnalysis::build(&chunk));
        let input_captures = analysis.then(|| CaptureEffects::build(&chunk));
        chunk.functions.iter_mut().for_each(unfold_returns::close_loops);
        let _timer = crate::prof::Timer::new(&crate::prof::SETUP);
        let n = chunk.functions.len();
        let pc_count = chunk
            .functions
            .iter()
            .map(|p| p.instructions.len())
            .sum::<usize>();
        let mut lines = (n <= 4096 && pc_count <= reconstruction_search::PC_LIMIT).then(|| {
            chunk
                .functions
                .iter()
                .map(decode_source_lines)
                .collect::<Vec<_>>()
        });
        let mut restored = match &mut lines {
            Some(lines) if let Some((assumed, kept)) = calls => copies::restore(&mut chunk, lines, assumed, kept),
            _ => copies::Restored::default(),
        };
        let lines = lines.map(Arc::new);

        let (mut inlined, inlined_lines, line_owners, copies) = if let Some(lines) = &lines
            && n > 1
        {
            let (inlined, inlined_lines, line_owners) =
                restored.prototypes.take().unwrap_or_else(|| {
                    reconstruction_candidates::inlined_prototypes(&chunk.functions, lines)
                });
            let _span = ast::telemetry::Span::new("DESER_INLINED_COPIES");
            let copies =
                reconstruction_candidates::inlined_copies(&chunk.functions, lines, chunk.main);
            (inlined, inlined_lines, line_owners, copies)
        } else {
            (vec![false; n], Vec::new(), Vec::new(), None)
        };
        let mut contains_copies = vec![false; n];
        if let Some(copies) = &copies {
            for &(_, helper) in copies.copies.keys() {
                if let Some(slot) = inlined.get_mut(helper as usize) {
                    *slot = true;
                }
            }
            for &(caller, _) in &copies.present {
                if let Some(slot) = contains_copies.get_mut(caller as usize) {
                    *slot = true;
                }
            }
            if ast::env_flag!("MEDAL_TRACE_COPIES") {
                let mut rows: Vec<_> = copies.copies.iter().collect();
                rows.sort();
                for ((caller, helper), count) in rows {
                    eprintln!("COPIES caller=p{caller} helper=p{helper} copies={count}");
                }
            }
        }
        let lines_known = copies.is_some() || n == 1;
        // Keep the helper and its copies comparable until calls are restored.
        let self_updates = (0..n)
            .map(|p| lines_known && !inlined[p] && !contains_copies[p])
            .collect();
        if lines_known {
            for (id, function) in chunk.functions.iter_mut().enumerate() {
                if inlined[id] {
                    continue;
                }
                if let Some(lines) = &lines {
                    unfold_returns::unfold(function, &lines[id], &inlined_lines);
                } else {
                    let lines = decode_source_lines(function);
                    unfold_returns::unfold(function, &lines, &inlined_lines);
                }
            }
        }
        let captures = CaptureEffects::build(&chunk);
        let globals = Arc::new(ast::ChunkGlobals {
            inlined_lines,
            line_owners,
            ..chunk_globals(&chunk)
        });
        if globals.unspellable && code_names_environment_function(&chunk) {
            return Err(DecompileFailure::message(
                "a global name no identifier spells, in a chunk that names getfenv or setfenv",
            ));
        }
        ast::telemetry::count(
            "capture_readonly_slots",
            captures
                .readonly
                .iter()
                .flatten()
                .filter(|&&readonly| readonly)
                .count() as u64,
        );
        ast::telemetry::count(
            "capture_readonly_refused",
            u64::from(captures.refusal.is_some()),
        );
        Ok((
            Self {
                retained_calls: OnceLock::new(),
                chunk,
                pc_count,
                captures,
                input_captures,
                globals,
                inlined,
                contains_copies,
                self_updates,
                lines_known,
                copies: copies.map(evidence::index),
                restored,
                lines,
            },
            raw,
        ))
    }

    /// Only adaptive call recovery asks for this index. Retry attempts
    /// reuse the same bytecode evidence without retaining any AST nodes.
    pub fn retained_calls(&self) -> &RetainedCalls {
        self.retained_calls.get_or_init(|| {
            if self.pc_count > reconstruction_search::PC_LIMIT || self.globals.dynamic_environment {
                RetainedCalls::default()
            } else {
                RetainedCalls::find(self)
            }
        })
    }

    pub fn search(&self) -> reconstruction_search::Scope {
        match &self.lines {
            None => reconstruction_search::enter_truncated(),
            Some(lines) if lines.len() == 1 => {
                reconstruction_search::enter_single_prototype(self.pc_count)
            }
            Some(lines) => reconstruction_search::enter_shared(Arc::clone(lines)),
        }
    }

    pub fn source_lines(&self, id: usize) -> Cow<'_, [Option<u32>]> {
        match &self.lines {
            Some(lines) => Cow::Borrowed(&lines[id]),
            None => Cow::Owned(decode_source_lines(&self.chunk.functions[id])),
        }
    }
}
