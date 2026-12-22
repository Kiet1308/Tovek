//! What is told of a decompilation beside its text: how each function went,
//! which calls were put back, what every upvalue is called, and where each
//! variable comes from. All of it is read off the finished tree and the places
//! the printer noted. Nothing here can change the text.

mod provenance;

use super::{
    names::Names,
    print::{Event, Kind, What},
    program::Range,
    ssa::{Pc, ProtoId},
    tree::*,
};
use crate::{
    capture_effects::CaptureEffects,
    deserializer::chunk::Chunk,
    upvalue_analysis::{
        self, BindingReference, DecompiledPosition, DecompiledSpan, Emitted, EmittedPlace, EmittedSyntaxKind,
        RawUpvalueAnalysis, ScriptUpvalueAnalysis,
    },
};
use serde::Serialize;
use std::collections::BTreeMap;

/// How a request went.
#[derive(Debug, Default, Clone, Serialize)]
pub struct EngineReport {
    pub attempts: usize,
    /// Every function of the program, in the order they are taken up; of a
    /// refused program the function it was refused for.
    pub functions: Vec<Route>,
    /// The calls that were put back.
    #[serde(skip)]
    pub calls: RestoredCalls,
}

#[derive(Debug, Clone, Serialize)]
pub struct Route {
    pub attempt: usize,
    pub occurrence: usize,
    pub prototype: usize,
    pub words: usize,
    pub path: &'static str,
    pub pc: Option<u32>,
    pub verdict: &'static str,
    pub reason: &'static str,
}

impl Route {
    fn new(occurrence: usize, prototype: usize, words: usize) -> Self {
        Self { attempt: 1, occurrence, prototype, words, path: "region", pc: None, verdict: "accepted", reason: "checked" }
    }

    pub(in crate::engine) fn refused(chunk: &Chunk, proto: ProtoId, pc: Pc, reason: &'static str) -> Self {
        let words = chunk.functions[proto.index()].instructions.len();
        Self { pc: Some(pc.0), verdict: "unsupported", reason, ..Self::new(0, proto.index(), words) }
    }
}

/// The calls put back where the compiler had copied the function, as printed.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RestoredCalls {
    /// The line info shows which code is a copy. Without it the code alone does.
    pub by_lines: bool,
    pub by_helper: Vec<HelperCalls>,
    pub by_owner: Vec<OwnedCalls>,
}

impl RestoredCalls {
    pub fn total(&self) -> usize {
        self.by_helper.iter().map(|row| row.calls).sum()
    }
}

/// The calls of one function: two that print alike have two rows.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct HelperCalls {
    pub proto: usize,
    /// Its printed name.
    pub helper: String,
    pub calls: usize,
}

/// The same calls by the function they stand in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OwnedCalls {
    pub owner: usize,
    pub helper: usize,
    /// How many arguments are written.
    pub arguments: usize,
    pub calls: usize,
}

/// A printed program and what is known of it.
pub(in crate::engine) struct Seen {
    pub tree: Tree,
    pub names: Names,
    pub text: String,
    /// In the order they start.
    pub events: Vec<Event>,
    pub origins: Origins,
    pub by_lines: bool,
}

/// Where the variables of a program are in its bytecode.
#[derive(Default)]
pub(in crate::engine) struct Origins {
    /// Beside [`Tree::functions`]: the first variable of each and the one behind
    /// its last. What is in none of them belongs to the script.
    pub functions: Vec<(Local, Local)>,
    /// The words that store into a variable, in no order.
    pub stores: Vec<(Local, Pc)>,
    /// The recorded range of a variable that has one, in the order of these.
    pub ranges: Vec<(Local, Range)>,
}

impl Seen {
    pub fn routes(&self, chunk: &Chunk) -> Vec<Route> {
        let functions = self.tree.functions.iter().enumerate();
        functions
            .map(|(at, function)| {
                let proto = function.proto as usize;
                Route::new(at, proto, chunk.functions[proto].instructions.len())
            })
            .collect()
    }

    pub fn calls(&self, strings: &[&[u8]]) -> RestoredCalls {
        let holds = self.holds();
        let (mut helpers, mut owners) = (BTreeMap::new(), BTreeMap::new());
        // The functions around the place, and where they end.
        let mut around = vec![(usize::MAX, FnId(0))];
        for event in &self.events {
            while around.last().is_some_and(|&(end, _)| end <= event.start.byte) {
                around.pop();
            }
            match event.what {
                What::Function { function, .. } => around.push((event.end.byte, function)),
                What::Call(call) => {
                    let Expr::Call { callee, count, .. } = self.tree.expr(call) else { continue };
                    let Expr::Local(local) = self.tree.expr(callee) else { continue };
                    let Some(&helper) = holds.get(&local) else { continue };
                    let proto = |function: FnId| self.tree.functions[function.index()].proto as usize;
                    *helpers.entry((proto(helper), local)).or_default() += 1;
                    let owner = around.last().map_or(FnId(0), |&(_, function)| function);
                    *owners.entry((proto(owner), proto(helper), usize::from(count))).or_default() += 1;
                }
                _ => {}
            }
        }
        let mut by_helper: Vec<_> = helpers
            .into_iter()
            .map(|((proto, local), calls)| HelperCalls { proto, helper: self.name(strings, local), calls })
            .collect();
        by_helper.sort_unstable();
        let by_owner = owners.into_iter();
        let by_owner = by_owner.map(|((owner, helper, arguments), calls)| OwnedCalls { owner, helper, arguments, calls });
        RestoredCalls { by_lines: self.by_lines, by_helper, by_owner: by_owner.collect() }
    }

    /// The function each variable is given where one is.
    fn holds(&self) -> BTreeMap<Local, FnId> {
        let mut holds = BTreeMap::new();
        for stmt in &self.tree.stmts {
            let mut hold = |local: Local, value: Id| {
                if let Expr::Function(function) = self.tree.expr(value) {
                    holds.insert(local, function);
                }
            };
            match *stmt {
                Stmt::Declare { names, values } => {
                    let names = &self.tree.bindings[names.range()];
                    names.iter().zip(self.tree.list(values)).for_each(|(&name, &value)| hold(name, value));
                }
                Stmt::Assign { targets, values } => {
                    for (&target, &value) in self.tree.list(targets).iter().zip(self.tree.list(values)) {
                        if let Expr::Local(local) = self.tree.expr(target) {
                            hold(local, value);
                        }
                    }
                }
                _ => {}
            }
        }
        holds
    }

    fn name(&self, strings: &[&[u8]], local: Local) -> String {
        String::from_utf8_lossy(self.tree.text(strings, self.names.of[local.index()])).into_owned()
    }

    /// The upvalues of every function by the names they print with; with
    /// `detailed` also where every variable comes from.
    pub fn analysis(&self, chunk: &Chunk, raw: RawUpvalueAnalysis, detailed: bool) -> ScriptUpvalueAnalysis {
        let strings = &chunk.string_table[..];
        let places = self.places(&raw);
        let mut emitted: Vec<Option<Emitted>> = raw.functions.iter().map(|_| None).collect();
        for (function, place) in self.tree.functions.iter().zip(&places) {
            let Some(place) = place.index else { continue };
            let bindings = self.tree.bindings[function.captures.range()].iter().map(|&local| BindingReference {
                binding_id: format!("local:{:016x}", local.0),
                display_name: Some(self.name(strings, local)),
            });
            emitted[place] = Some(Emitted { bindings: bindings.collect(), places: Vec::new() });
        }
        for event in &self.events {
            let What::Function { function, kind, name } = &event.what else { continue };
            let Some(place) = places[function.index()].index else { continue };
            emitted[place].as_mut().expect("a function of the tree").places.push(EmittedPlace {
                kind: match kind {
                    Kind::Anonymous => EmittedSyntaxKind::Anonymous,
                    Kind::Assigned => EmittedSyntaxKind::AssignedClosure,
                    Kind::Local => EmittedSyntaxKind::LocalFunction,
                    Kind::Named => EmittedSyntaxKind::NamedFunction,
                    Kind::Method => EmittedSyntaxKind::MethodFunction,
                },
                name: (!name.is_empty()).then(|| self.text[name.clone()].to_owned()),
                span: span(event),
            });
        }
        let mut analysis = upvalue_analysis::reconcile_bindings(raw, &self.text, emitted);
        analysis.capture_effects = Some(CaptureEffects::build(chunk).report());
        if detailed {
            self.trace(chunk, &places, &mut analysis);
        }
        analysis
    }

    /// Beside [`Tree::functions`]: what each is in the bytecode.
    fn places(&self, raw: &RawUpvalueAnalysis) -> Vec<FunctionPlace> {
        let index: std::collections::HashMap<_, _> =
            raw.functions.iter().enumerate().map(|(at, function)| (function.function_id.as_str(), at)).collect();
        let mut places: Vec<FunctionPlace> = Vec::with_capacity(self.tree.functions.len());
        for (at, function) in self.tree.functions.iter().enumerate() {
            // The one around it stands before it.
            let id = match places.get(function.parent.index()) {
                None => format!("root:p{}", function.proto),
                Some(around) => {
                    let proto = self.tree.functions[function.parent.index()].proto;
                    let sites = &raw.prototypes[proto as usize].closure_sites;
                    let made = |site: &upvalue_analysis::ClosureSiteAnalysis| {
                        (site.constructor_pc_zero_based, site.child_proto_id)
                    };
                    match sites.binary_search_by_key(&(function.pc as usize, Some(function.proto as usize)), made) {
                        Ok(site) => format!("{}/{}:p{}", around.id, sites[site].site_id, function.proto),
                        // Nothing makes it: it is printed for its own sake.
                        Err(_) => format!("unused:p{}", function.proto),
                    }
                }
            };
            debug_assert_eq!(at, places.len());
            places.push(FunctionPlace { index: index.get(id.as_str()).copied(), id });
        }
        places
    }
}

/// What a printed function is in the bytecode.
struct FunctionPlace {
    id: String,
    /// In [`RawUpvalueAnalysis::functions`], which has those the script reaches.
    index: Option<usize>,
}

fn span(event: &Event) -> DecompiledSpan {
    let position = |at: super::print::Position| DecompiledPosition {
        byte_offset: at.byte,
        line_one_based: at.line,
        column_one_based: at.column,
    };
    DecompiledSpan { start: position(event.start), end: position(event.end) }
}
