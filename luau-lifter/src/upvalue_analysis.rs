//! Immutable upvalue provenance extracted directly from Luau bytecode.
//!
//! This module deliberately runs before lifting/SSA. Later passes may rename,
//! merge, materialize, or synthesize locals and closures, but they must never be
//! asked to reconstruct the ordered VM slots or raw VAL/REF/UPVAL capture chain.

use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::HashSet;

use crate::{
    classes::HIDDEN,
    deserializer::{chunk::Chunk, constant::Constant, function::Function},
    instruction::Instruction,
    op_code::OpCode,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalysisStatus {
    Complete,
    Partial,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AnalysisDiagnostic {
    pub code: Cow<'static, str>,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proto_id: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pc: Option<usize>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpvalueAccessKind {
    Read,
    Write,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct UpvalueAccess {
    pub slot_zero_based: usize,
    pub pc_zero_based: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytecode_source_line: Option<u32>,
    pub kind: UpvalueAccessKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum ClosureConstructor {
    #[serde(rename = "NEWCLOSURE")]
    NewClosure,
    #[serde(rename = "DUPCLOSURE")]
    DupClosure,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum CaptureKind {
    #[serde(rename = "VAL")]
    Value,
    #[serde(rename = "REF")]
    Reference,
    #[serde(rename = "UPVAL")]
    ParentUpvalue,
    #[serde(rename = "UNKNOWN")]
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RawCapture {
    pub target_slot_zero_based: usize,
    pub ordinal_one_based: usize,
    pub capture_pc_zero_based: usize,
    pub kind: CaptureKind,
    /// Register for VAL/REF, parent upvalue slot for UPVAL.
    pub source_index_zero_based: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_debug_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_local_lifetime: Option<PcRange>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PcRange {
    pub start_pc_inclusive: usize,
    pub end_pc_exclusive: usize,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ClosureSiteAnalysis {
    pub site_id: String,
    pub parent_proto_id: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub child_proto_id: Option<usize>,
    pub constructor_pc_zero_based: usize,
    pub constructor: ClosureConstructor,
    pub captures: Vec<RawCapture>,
    pub status: AnalysisStatus,
    pub diagnostics: Vec<AnalysisDiagnostic>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PrototypeAnalysis {
    pub proto_id: usize,
    pub line_defined: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub debug_name: Option<String>,
    pub upvalue_count: usize,
    pub debug_upvalue_names: Vec<Option<String>>,
    pub accesses: Vec<UpvalueAccess>,
    pub closure_sites: Vec<ClosureSiteAnalysis>,
    pub status: AnalysisStatus,
    pub diagnostics: Vec<AnalysisDiagnostic>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RawUpvalueAnalysis {
    pub bytecode_version: u8,
    pub main_proto_id: usize,
    pub status: AnalysisStatus,
    pub prototypes: Vec<PrototypeAnalysis>,
    pub functions: Vec<StaticFunctionOccurrence>,
    pub diagnostics: Vec<AnalysisDiagnostic>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct StaticFunctionOccurrence {
    pub function_id: String,
    pub proto_id: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_function_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closure_site_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prototype_closure_site_id: Option<String>,
    pub lexical_depth: usize,
    pub child_function_ids: Vec<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NameProvenance {
    DebugUpvalue,
    DebugCaptureSource,
    DecompilerBinding,
    Fallback,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NameConfidence {
    Exact,
    High,
    Medium,
    Low,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ResolvedName {
    pub text: String,
    pub provenance: NameProvenance,
    pub confidence: NameConfidence,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct UpvalueSlotAnalysis {
    pub slot_binding_id: String,
    pub slot_zero_based: usize,
    pub ordinal_one_based: usize,
    pub name: ResolvedName,
    pub name_varies_by_occurrence: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub debug_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture_source_binding: Option<BindingReference>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture_source_semantic_id: Option<String>,
    pub emitted_bindings: Vec<EmittedBindingReference>,
    pub capture_chain: Vec<CaptureChainStep>,
    pub read_count: usize,
    pub write_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture: Option<RawCapture>,
    pub explanation: String,
    pub status: AnalysisStatus,
    pub diagnostics: Vec<AnalysisDiagnostic>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BindingReference {
    pub binding_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EmittedBindingReference {
    pub occurrence_id: String,
    pub binding: BindingReference,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CaptureChainStep {
    pub function_id: String,
    pub slot_zero_based: usize,
    pub kind: CaptureKind,
    pub source_index_zero_based: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_function_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_binding: Option<BindingReference>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FunctionUpvalueAnalysis {
    pub function_id: String,
    pub proto_id: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_function_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closure_site_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prototype_closure_site_id: Option<String>,
    pub lexical_depth: usize,
    pub child_function_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub debug_name: Option<String>,
    pub bytecode_source_line: usize,
    pub upvalues: Vec<UpvalueSlotAnalysis>,
    pub emitted: bool,
    pub occurrences: Vec<EmittedOccurrence>,
    pub status: AnalysisStatus,
    pub diagnostics: Vec<AnalysisDiagnostic>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DecompiledPosition {
    pub byte_offset: usize,
    pub line_one_based: usize,
    pub column_one_based: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DecompiledSpan {
    pub start: DecompiledPosition,
    pub end: DecompiledPosition,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EmittedOccurrence {
    pub occurrence_id: String,
    pub syntax_kind: EmittedSyntaxKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    pub human_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_occurrence_id: Option<String>,
    pub span: DecompiledSpan,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmittedSyntaxKind {
    ScriptRoot,
    Anonymous,
    AssignedClosure,
    LocalFunction,
    NamedFunction,
    MethodFunction,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ScriptUpvalueAnalysis {
    pub schema_version: u32,
    pub bytecode_version: u8,
    pub main_proto_id: usize,
    pub status: AnalysisStatus,
    pub prototypes: Vec<PrototypeAnalysis>,
    pub functions: Vec<FunctionUpvalueAnalysis>,
    pub diagnostics: Vec<AnalysisDiagnostic>,
    /// Additive V2 audit. Names are associated with binding IDs and exact input
    /// origins; unmatched/ambiguous records remain in the denominator.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_recovery: Option<serde_json::Value>,
    /// Inferred local names and their evidence on the final binding graph.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name_inference: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binding_provenance: Option<serde_json::Value>,
    /// Bounded input-slot immutability proof, separate from name/ownership facts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_effects: Option<serde_json::Value>,
    /// Variables that hold nothing the bytecode kept in a register.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub introduced_locals: Option<serde_json::Value>,
}

/// What the printed program has of one of [`RawUpvalueAnalysis::functions`].
pub(crate) struct Emitted {
    /// The variable behind each upvalue.
    pub bindings: Vec<BindingReference>,
    /// Where it is written, in the order of the text: more than one if the
    /// code around it is.
    pub places: Vec<EmittedPlace>,
}

pub(crate) struct EmittedPlace {
    pub kind: EmittedSyntaxKind,
    pub name: Option<String>,
    pub span: DecompiledSpan,
}

/// `emitted`: beside the functions of `raw`; none for one the program has not.
pub(crate) fn reconcile_bindings(
    raw: RawUpvalueAnalysis,
    source: &str,
    emitted: Vec<Option<Emitted>>,
) -> ScriptUpvalueAnalysis {
    debug_assert_eq!(raw.functions.len(), emitted.len());
    let origins = origins(&raw);
    let mut bindings = Vec::with_capacity(emitted.len());
    let mut occurrences = Vec::with_capacity(emitted.len());
    for (function, emitted) in raw.functions.iter().zip(emitted) {
        let Emitted { bindings: own, mut places } =
            emitted.unwrap_or(Emitted { bindings: Vec::new(), places: Vec::new() });
        if function.parent_function_id.is_none() {
            let start = DecompiledPosition { byte_offset: 0, line_one_based: 1, column_one_based: 1 };
            let span = DecompiledSpan { start, end: end_position(source) };
            places = vec![EmittedPlace { kind: EmittedSyntaxKind::ScriptRoot, name: None, span }];
        }
        bindings.push(own);
        occurrences.push(
            places
                .into_iter()
                .enumerate()
                .map(|(index, place)| EmittedOccurrence {
                    occurrence_id: format!("{}#o{}", function.function_id, index + 1),
                    syntax_kind: place.kind,
                    display_name: place.name,
                    human_path: String::new(),
                    parent_occurrence_id: None,
                    span: place.span,
                })
                .collect::<Vec<_>>(),
        );
    }
    assign_occurrence_paths(&mut occurrences);

    let functions: Vec<FunctionUpvalueAnalysis> = raw
        .functions
        .iter()
        .enumerate()
        .zip(occurrences)
        .map(|((index, function), occurrences)| {
            let prototype = &raw.prototypes[function.proto_id];
            let closure_site = origins[index].map(|(_, site)| site);
            let mut access_counts = vec![(0usize, 0usize); prototype.upvalue_count];
            for access in &prototype.accesses {
                if let Some((reads, writes)) = access_counts.get_mut(access.slot_zero_based) {
                    match access.kind {
                        UpvalueAccessKind::Read => *reads += 1,
                        UpvalueAccessKind::Write => *writes += 1,
                    }
                }
            }
            let mut function_diagnostics = prototype.diagnostics.clone();
            for site in prototype.closure_sites.iter().chain(closure_site) {
                for diagnostic in &site.diagnostics {
                    if !function_diagnostics.contains(diagnostic) {
                        function_diagnostics.push(diagnostic.clone());
                    }
                }
            }
            let upvalues = (0..prototype.upvalue_count)
                .map(|slot| {
                    let capture = closure_site.and_then(|site| site.captures.get(slot)).cloned();
                    let capture_source_binding = bindings[index].get(slot).cloned();
                    let capture_source_semantic_id = capture.as_ref().map(|capture| {
                        capture_source_semantic_id(function, capture)
                    });
                    let emitted_bindings = capture_source_binding
                        .iter()
                        .flat_map(|binding| {
                            occurrences.iter().map(|occurrence| EmittedBindingReference {
                                occurrence_id: occurrence.occurrence_id.clone(),
                                binding: binding.clone(),
                            })
                        })
                        .collect::<Vec<_>>();
                    let debug_name = prototype
                        .debug_upvalue_names
                        .get(slot)
                        .and_then(Clone::clone);
                    let name = resolve_slot_name(
                        debug_name.as_ref(),
                        capture.as_ref(),
                        capture_source_binding.as_ref(),
                        !occurrences.is_empty(),
                        slot,
                    );
                    let capture_chain = resolve_capture_chain(&raw, &origins, &bindings, index, slot);
                    let (read_count, write_count) = access_counts[slot];
                    let explanation = capture
                        .as_ref()
                        .map(|capture| {
                            capture_explanation(capture, &name.text, &capture_chain)
                        })
                        .unwrap_or_else(|| {
                            format!(
                                "upvalue ordinal {} (bytecode slot {slot}) maps to `{}`",
                                slot + 1,
                                name.text
                            )
                        });
                    let mut diagnostics = Vec::new();
                    if let (Some(site), Some(capture)) = (closure_site, capture.as_ref()) {
                        diagnostics.extend(
                            site.diagnostics
                                .iter()
                                .filter(|diagnostic| {
                                    diagnostic.pc == Some(capture.capture_pc_zero_based)
                                })
                                .cloned(),
                        );
                    }
                    if function.parent_function_id.is_some() && capture.is_none() {
                        diagnostics.push(AnalysisDiagnostic {
                            code: "missing_capture_for_slot".into(),
                            message: format!(
                                "no valid capture maps child upvalue slot {slot} at this closure site"
                            ),
                            proto_id: Some(function.proto_id),
                            pc: closure_site.map(|site| site.constructor_pc_zero_based),
                        });
                    }
                    let status = if diagnostics.is_empty() {
                        AnalysisStatus::Complete
                    } else {
                        AnalysisStatus::Partial
                    };
                    UpvalueSlotAnalysis {
                        slot_binding_id: format!("{}:u{slot}", function.function_id),
                        slot_zero_based: slot,
                        ordinal_one_based: slot + 1,
                        name,
                        name_varies_by_occurrence: false,
                        debug_name,
                        capture_source_binding,
                        capture_source_semantic_id,
                        emitted_bindings,
                        capture_chain,
                        read_count,
                        write_count,
                        capture,
                        explanation,
                        status,
                        diagnostics,
                    }
                })
                .collect::<Vec<_>>();
            for slot in &upvalues {
                for diagnostic in &slot.diagnostics {
                    if !function_diagnostics.contains(diagnostic) {
                        function_diagnostics.push(diagnostic.clone());
                    }
                }
            }
            let status = if prototype.status == AnalysisStatus::Partial
                || closure_site.is_some_and(|site| site.status == AnalysisStatus::Partial)
                || !function_diagnostics.is_empty()
            {
                AnalysisStatus::Partial
            } else {
                AnalysisStatus::Complete
            };

            FunctionUpvalueAnalysis {
                function_id: function.function_id.clone(),
                proto_id: function.proto_id,
                parent_function_id: function.parent_function_id.clone(),
                closure_site_id: function.closure_site_id.clone(),
                prototype_closure_site_id: function.prototype_closure_site_id.clone(),
                lexical_depth: function.lexical_depth,
                child_function_ids: function.child_function_ids.clone(),
                debug_name: prototype.debug_name.clone(),
                bytecode_source_line: prototype.line_defined,
                upvalues,
                emitted: !occurrences.is_empty(),
                occurrences,
                status,
                diagnostics: function_diagnostics,
            }
        })
        .collect();

    let status = if raw.status == AnalysisStatus::Partial
        || functions
            .iter()
            .any(|function| function.status == AnalysisStatus::Partial)
    {
        AnalysisStatus::Partial
    } else {
        AnalysisStatus::Complete
    };

    ScriptUpvalueAnalysis {
        schema_version: 2,
        bytecode_version: raw.bytecode_version,
        main_proto_id: raw.main_proto_id,
        status,
        prototypes: raw.prototypes,
        functions,
        diagnostics: raw.diagnostics,
        source_recovery: None,
        name_inference: None,
        binding_provenance: None,
        capture_effects: None,
        introduced_locals: None,
    }
}

fn end_position(source: &str) -> DecompiledPosition {
    let mut line = 1;
    let mut column = 1;
    for character in source.chars() {
        if character == '\n' {
            line += 1;
            column = 1;
        } else {
            column += 1;
        }
    }
    DecompiledPosition {
        byte_offset: source.len(),
        line_one_based: line,
        column_one_based: column,
    }
}

fn resolve_slot_name(
    debug_name: Option<&String>,
    capture: Option<&RawCapture>,
    binding: Option<&BindingReference>,
    emitted: bool,
    slot: usize,
) -> ResolvedName {
    if let Some(name) = binding.and_then(|binding| binding.display_name.as_ref()) {
        return ResolvedName {
            text: name.clone(),
            provenance: NameProvenance::DecompilerBinding,
            confidence: if emitted { NameConfidence::Exact } else { NameConfidence::High },
        };
    }
    if let Some(name) = debug_name {
        return ResolvedName {
            text: name.clone(),
            provenance: NameProvenance::DebugUpvalue,
            confidence: NameConfidence::High,
        };
    }
    if let Some(name) = capture.and_then(|capture| capture.source_debug_name.as_ref()) {
        return ResolvedName {
            text: name.clone(),
            provenance: NameProvenance::DebugCaptureSource,
            confidence: NameConfidence::High,
        };
    }
    ResolvedName {
        text: format!("upvalue_{}", slot + 1),
        provenance: NameProvenance::Fallback,
        confidence: NameConfidence::Low,
    }
}

fn capture_explanation(
    capture: &RawCapture,
    name: &str,
    capture_chain: &[CaptureChainStep],
) -> String {
    let source = capture
        .source_debug_name
        .as_deref()
        .map(|source| format!("`{source}`"))
        .unwrap_or_else(|| match capture.kind {
            CaptureKind::ParentUpvalue => {
                format!("parent upvalue slot {}", capture.source_index_zero_based)
            }
            _ => format!("parent register {}", capture.source_index_zero_based),
        });
    let semantics = match capture.kind {
        CaptureKind::Value => "captures a value snapshot from",
        CaptureKind::Reference => "shares a mutable reference with",
        CaptureKind::ParentUpvalue => "forwards",
        CaptureKind::Unknown => "has an unknown capture from",
    };
    let forwarding = (capture_chain.len() > 1)
        .then(|| format!(" through {} ordered capture steps", capture_chain.len()))
        .unwrap_or_default();
    format!(
        "upvalue ordinal {} (bytecode slot {}) maps to `{name}` and {semantics} {source}{forwarding}",
        capture.ordinal_one_based, capture.target_slot_zero_based,
    )
}

fn capture_source_semantic_id(function: &StaticFunctionOccurrence, capture: &RawCapture) -> String {
    let parent = function.parent_function_id.as_deref().unwrap_or("<root>");
    match capture.kind {
        CaptureKind::Value | CaptureKind::Reference => {
            let lifetime = capture
                .source_local_lifetime
                .map(|range| format!("@pc{}-{}", range.start_pc_inclusive, range.end_pc_exclusive))
                .unwrap_or_else(|| format!("@capture-pc{}", capture.capture_pc_zero_based));
            format!("{parent}:r{}{lifetime}", capture.source_index_zero_based)
        }
        CaptureKind::ParentUpvalue => {
            format!("{parent}:u{}", capture.source_index_zero_based)
        }
        CaptureKind::Unknown => format!(
            "{parent}:unknown{}@pc{}",
            capture.source_index_zero_based, capture.capture_pc_zero_based
        ),
    }
}

fn assign_occurrence_paths(occurrences: &mut [Vec<EmittedOccurrence>]) {
    let mut order = occurrences
        .iter()
        .enumerate()
        .flat_map(|(function, places)| (0..places.len()).map(move |index| (function, index)))
        .collect::<Vec<_>>();
    order.sort_by_key(|&(function, index)| {
        let occurrence = &occurrences[function][index];
        (
            occurrence.span.start.byte_offset,
            std::cmp::Reverse(occurrence.span.end.byte_offset),
            occurrence.occurrence_id.clone(),
        )
    });

    let mut stack: Vec<(String, DecompiledSpan, String)> = Vec::new();
    for (function, index) in order {
        let occurrence = &mut occurrences[function][index];
        while stack
            .last()
            .is_some_and(|(_, parent_span, _)| !strictly_contains(parent_span, &occurrence.span))
        {
            stack.pop();
        }
        occurrence.parent_occurrence_id = stack.last().map(|(id, _, _)| id.clone());
        occurrence.human_path = if occurrence.syntax_kind == EmittedSyntaxKind::ScriptRoot {
            "<script>".to_string()
        } else {
            let parent_path = stack
                .last()
                .map(|(_, _, path)| path.as_str())
                .unwrap_or("<script>");
            let segment = occurrence.display_name.as_deref().unwrap_or("<anonymous>");
            format!(
                "{parent_path}/{segment}@{}:{}",
                occurrence.span.start.line_one_based, occurrence.span.start.column_one_based
            )
        };
        stack.push((occurrence.occurrence_id.clone(), occurrence.span, occurrence.human_path.clone()));
    }
}

fn strictly_contains(parent: &DecompiledSpan, child: &DecompiledSpan) -> bool {
    parent.start.byte_offset <= child.start.byte_offset
        && child.end.byte_offset <= parent.end.byte_offset
        && (parent.start.byte_offset < child.start.byte_offset
            || child.end.byte_offset < parent.end.byte_offset)
}

/// Beside the functions: the one around each, and the site that makes it there.
type Origins<'a> = Vec<Option<(usize, &'a ClosureSiteAnalysis)>>;

fn origins(raw: &RawUpvalueAnalysis) -> Origins<'_> {
    let index: std::collections::HashMap<_, _> = raw
        .functions
        .iter()
        .enumerate()
        .map(|(index, function)| (function.function_id.as_str(), index))
        .collect();
    let mut origins = vec![None; raw.functions.len()];
    for (parent, function) in raw.functions.iter().enumerate() {
        // Those whose function there is, in the order of the children.
        let sites = raw.prototypes[function.proto_id].closure_sites.iter();
        let sites = sites.filter(|site| site.child_proto_id.is_some_and(|child| child < raw.prototypes.len()));
        for (site, child) in sites.zip(&function.child_function_ids) {
            if let Some(&child) = index.get(child.as_str()) {
                origins[child] = Some((parent, site));
            }
        }
    }
    origins
}

fn resolve_capture_chain(
    raw: &RawUpvalueAnalysis,
    origins: &Origins<'_>,
    bindings: &[Vec<BindingReference>],
    mut function: usize,
    mut slot: usize,
) -> Vec<CaptureChainStep> {
    let mut chain = Vec::new();
    // Every step goes one function out.
    while let Some((parent, site)) = origins[function]
        && let Some(capture) = site.captures.get(slot)
    {
        chain.push(CaptureChainStep {
            function_id: raw.functions[function].function_id.clone(),
            slot_zero_based: slot,
            kind: capture.kind,
            source_index_zero_based: capture.source_index_zero_based,
            parent_function_id: Some(raw.functions[parent].function_id.clone()),
            source_binding: bindings[function].get(slot).cloned(),
        });
        if capture.kind != CaptureKind::ParentUpvalue {
            break;
        }
        function = parent;
        slot = capture.source_index_zero_based;
    }
    chain
}

impl RawUpvalueAnalysis {
    pub(crate) fn build(chunk: &Chunk) -> Self {
        let mut prototypes = Vec::with_capacity(chunk.functions.len());
        let mut diagnostics = Vec::new();

        for (proto_id, function) in chunk.functions.iter().enumerate() {
            prototypes.push(analyze_prototype(chunk, proto_id, function));
        }

        if chunk.main >= chunk.functions.len() {
            diagnostics.push(AnalysisDiagnostic {
                code: "invalid_main_proto".into(),
                message: format!(
                    "main prototype {} is outside the {}-prototype chunk",
                    chunk.main,
                    chunk.functions.len()
                ),
                proto_id: None,
                pc: None,
            });
        }

        let mut functions = Vec::new();
        if chunk.main < prototypes.len() {
            build_occurrences(&prototypes, chunk.main, &mut functions, &mut diagnostics);
        }

        let partial = !diagnostics.is_empty()
            || prototypes
                .iter()
                .any(|prototype| prototype.status == AnalysisStatus::Partial);
        Self {
            bytecode_version: chunk.version,
            main_proto_id: chunk.main,
            status: if partial {
                AnalysisStatus::Partial
            } else {
                AnalysisStatus::Complete
            },
            prototypes,
            functions,
            diagnostics,
        }
    }
}

fn analyze_prototype(chunk: &Chunk, proto_id: usize, function: &Function) -> PrototypeAnalysis {
    let source_lines = decode_source_lines(function);
    let debug_name = resolve_string(&chunk.string_table, function.function_name);
    let debug_upvalue_names = (0..function.num_upvalues as usize)
        .map(|slot| {
            function
                .debug_upvalue_name_indices
                .get(slot)
                .and_then(|&index| resolve_string(&chunk.string_table, index))
        })
        .collect();
    let mut accesses = Vec::new();
    let mut closure_sites = Vec::new();
    let mut diagnostics = Vec::new();
    let mut claimed_captures = vec![false; function.instructions.len()];

    validate_debug_metadata(chunk, proto_id, function, &mut diagnostics);

    for (pc, instruction) in function.instructions.iter().enumerate() {
        match *instruction {
            Instruction::BC {
                op_code: OpCode::LOP_GETUPVAL,
                b,
                ..
            } => record_access(
                function,
                proto_id,
                pc,
                b as usize,
                UpvalueAccessKind::Read,
                &source_lines,
                &mut accesses,
                &mut diagnostics,
            ),
            Instruction::BC {
                op_code: OpCode::LOP_SETUPVAL,
                b,
                ..
            } => record_access(
                function,
                proto_id,
                pc,
                b as usize,
                UpvalueAccessKind::Write,
                &source_lines,
                &mut accesses,
                &mut diagnostics,
            ),
            // A private member is looked for with the class in an upvalue.
            Instruction::BC {
                op_code: OpCode::LOP_GETTABLEKS | OpCode::LOP_SETTABLEKS | OpCode::LOP_NAMECALL,
                c,
                aux,
                ..
            } if is_private(chunk, function, aux) => record_access(
                function,
                proto_id,
                pc,
                c as usize,
                UpvalueAccessKind::Read,
                &source_lines,
                &mut accesses,
                &mut diagnostics,
            ),
            Instruction::AD {
                op_code: OpCode::LOP_NEWCLOSURE,
                d,
                ..
            } => closure_sites.push(analyze_closure_site(
                chunk,
                function,
                proto_id,
                pc,
                d,
                ClosureConstructor::NewClosure,
                &mut claimed_captures,
            )),
            Instruction::AD {
                op_code: OpCode::LOP_DUPCLOSURE,
                d,
                ..
            } => closure_sites.push(analyze_closure_site(
                chunk,
                function,
                proto_id,
                pc,
                d,
                ClosureConstructor::DupClosure,
                &mut claimed_captures,
            )),
            _ => {}
        }
    }

    for (pc, instruction) in function.instructions.iter().enumerate() {
        if matches!(
            instruction,
            Instruction::BC {
                op_code: OpCode::LOP_CAPTURE,
                ..
            }
        ) && !claimed_captures[pc]
        {
            diagnostics.push(AnalysisDiagnostic {
                code: "orphan_capture".into(),
                message: "CAPTURE is not claimed by a preceding closure constructor".to_string(),
                proto_id: Some(proto_id),
                pc: Some(pc),
            });
        }
    }

    let partial = !diagnostics.is_empty()
        || closure_sites
            .iter()
            .any(|site| site.status == AnalysisStatus::Partial);
    PrototypeAnalysis {
        proto_id,
        line_defined: function.line_defined,
        debug_name,
        upvalue_count: function.num_upvalues as usize,
        debug_upvalue_names,
        accesses,
        closure_sites,
        status: if partial {
            AnalysisStatus::Partial
        } else {
            AnalysisStatus::Complete
        },
        diagnostics,
    }
}

/// Whether a key is that of a private member, whose names stand behind the strings.
fn is_private(chunk: &Chunk, function: &Function, key: u32) -> bool {
    !chunk.classes.is_empty()
        && matches!(function.constants.get(key as usize), Some(&Constant::String(name)) if name > chunk.string_table.len())
}

#[allow(clippy::too_many_arguments)]
fn record_access(
    function: &Function,
    proto_id: usize,
    pc: usize,
    slot: usize,
    kind: UpvalueAccessKind,
    source_lines: &[Option<u32>],
    accesses: &mut Vec<UpvalueAccess>,
    diagnostics: &mut Vec<AnalysisDiagnostic>,
) {
    if slot >= function.num_upvalues as usize {
        diagnostics.push(AnalysisDiagnostic {
            code: "invalid_upvalue_slot".into(),
            message: format!(
                "{kind:?} references upvalue slot {slot}, but the prototype has {} slots",
                function.num_upvalues
            ),
            proto_id: Some(proto_id),
            pc: Some(pc),
        });
        return;
    }

    accesses.push(UpvalueAccess {
        slot_zero_based: slot,
        pc_zero_based: pc,
        bytecode_source_line: source_lines.get(pc).copied().flatten(),
        kind,
    });
}

fn analyze_closure_site(
    chunk: &Chunk,
    parent: &Function,
    parent_proto_id: usize,
    pc: usize,
    operand: i16,
    constructor: ClosureConstructor,
    claimed_captures: &mut [bool],
) -> ClosureSiteAnalysis {
    let mut diagnostics = Vec::new();
    let child_proto_id = match resolve_child_proto(parent, operand, constructor) {
        Some(child_proto_id) if child_proto_id < chunk.functions.len() => Some(child_proto_id),
        _ => {
            diagnostics.push(AnalysisDiagnostic {
                code: "invalid_child_proto".into(),
                message: format!(
                    "{constructor:?} operand {operand} does not resolve to a valid child prototype"
                ),
                proto_id: Some(parent_proto_id),
                pc: Some(pc),
            });
            None
        }
    };
    let expected = chunk
        .functions
        .get(child_proto_id.unwrap_or(usize::MAX))
        .map_or(0, |child| child.num_upvalues as usize);
    let mut captures = Vec::with_capacity(expected);

    for target_slot in 0..expected {
        let capture_pc = pc + 1 + target_slot;
        let Some(instruction) = parent.instructions.get(capture_pc) else {
            diagnostics.push(AnalysisDiagnostic {
                code: "missing_capture".into(),
                message: format!(
                    "closure for proto {:?} expects {expected} captures, but slot {target_slot} is missing",
                    child_proto_id
                ),
                proto_id: Some(parent_proto_id),
                pc: Some(pc),
            });
            break;
        };
        let Instruction::BC {
            op_code: OpCode::LOP_CAPTURE,
            a,
            b,
            ..
        } = *instruction
        else {
            diagnostics.push(AnalysisDiagnostic {
                code: "missing_capture".into(),
                message: format!(
                    "closure for proto {:?} expected CAPTURE for slot {target_slot}, found {instruction:?}",
                    child_proto_id
                ),
                proto_id: Some(parent_proto_id),
                pc: Some(capture_pc),
            });
            break;
        };
        claimed_captures[capture_pc] = true;

        let kind = match a & !HIDDEN {
            0 => CaptureKind::Value,
            1 => CaptureKind::Reference,
            2 => CaptureKind::ParentUpvalue,
            _ => {
                diagnostics.push(AnalysisDiagnostic {
                    code: "unknown_capture_kind".into(),
                    message: format!("CAPTURE kind {a} is not supported"),
                    proto_id: Some(parent_proto_id),
                    pc: Some(capture_pc),
                });
                CaptureKind::Unknown
            }
        };
        if constructor == ClosureConstructor::DupClosure && kind == CaptureKind::Reference {
            diagnostics.push(AnalysisDiagnostic {
                code: "invalid_dupclosure_ref_capture".into(),
                message: "DUPCLOSURE cannot use a REF capture; only VAL and UPVAL are valid"
                    .to_string(),
                proto_id: Some(parent_proto_id),
                pc: Some(capture_pc),
            });
        }
        let source = b as usize;
        match kind {
            CaptureKind::Value | CaptureKind::Reference
                if source >= parent.max_stack_size as usize =>
            {
                diagnostics.push(AnalysisDiagnostic {
                    code: "invalid_capture_register".into(),
                    message: format!(
                        "CAPTURE {kind:?} uses register {source}, but max stack size is {}",
                        parent.max_stack_size
                    ),
                    proto_id: Some(parent_proto_id),
                    pc: Some(capture_pc),
                });
            }
            CaptureKind::ParentUpvalue if source >= parent.num_upvalues as usize => {
                diagnostics.push(AnalysisDiagnostic {
                    code: "invalid_parent_upvalue_slot".into(),
                    message: format!(
                        "CAPTURE UPVAL forwards parent slot {source}, but the parent has {} slots",
                        parent.num_upvalues
                    ),
                    proto_id: Some(parent_proto_id),
                    pc: Some(capture_pc),
                });
            }
            _ => {}
        }

        let (source_debug_name, source_local_lifetime) =
            capture_source_debug_info(chunk, parent, pc, kind, source);
        captures.push(RawCapture {
            target_slot_zero_based: target_slot,
            ordinal_one_based: target_slot + 1,
            capture_pc_zero_based: capture_pc,
            kind,
            source_index_zero_based: source,
            source_debug_name,
            source_local_lifetime,
        });
    }

    let mut extra_pc = pc + 1 + expected;
    while matches!(
        parent.instructions.get(extra_pc),
        Some(Instruction::BC {
            op_code: OpCode::LOP_CAPTURE,
            ..
        })
    ) {
        claimed_captures[extra_pc] = true;
        diagnostics.push(AnalysisDiagnostic {
            code: "extra_capture".into(),
            message: format!(
                "closure for proto {:?} has an unexpected CAPTURE after its {expected} slots",
                child_proto_id
            ),
            proto_id: Some(parent_proto_id),
            pc: Some(extra_pc),
        });
        extra_pc += 1;
    }

    ClosureSiteAnalysis {
        site_id: format!("p{parent_proto_id}@pc{pc}"),
        parent_proto_id,
        child_proto_id,
        constructor_pc_zero_based: pc,
        constructor,
        captures,
        status: if diagnostics.is_empty() {
            AnalysisStatus::Complete
        } else {
            AnalysisStatus::Partial
        },
        diagnostics,
    }
}

fn validate_debug_metadata(
    chunk: &Chunk,
    proto_id: usize,
    function: &Function,
    diagnostics: &mut Vec<AnalysisDiagnostic>,
) {
    if function.has_debug_info
        && function.debug_upvalue_name_indices.len() != function.num_upvalues as usize
    {
        diagnostics.push(AnalysisDiagnostic {
            code: "debug_upvalue_count_mismatch".into(),
            message: format!(
                "debug metadata has {} upvalue names, but the prototype has {} slots",
                function.debug_upvalue_name_indices.len(),
                function.num_upvalues
            ),
            proto_id: Some(proto_id),
            pc: None,
        });
    }

    let valid_name_index = |index: usize| index == 0 || index <= chunk.string_table.len();
    if !valid_name_index(function.function_name) {
        diagnostics.push(AnalysisDiagnostic {
            code: "invalid_debug_function_name".into(),
            message: format!(
                "function name index {} is outside the {}-entry string table",
                function.function_name,
                chunk.string_table.len()
            ),
            proto_id: Some(proto_id),
            pc: None,
        });
    }

    for (slot, &name_index) in function.debug_upvalue_name_indices.iter().enumerate() {
        if !valid_name_index(name_index) {
            diagnostics.push(AnalysisDiagnostic {
                code: "invalid_debug_upvalue_name".into(),
                message: format!(
                    "debug name index {name_index} for upvalue slot {slot} is outside the {}-entry string table",
                    chunk.string_table.len()
                ),
                proto_id: Some(proto_id),
                pc: None,
            });
        }
    }

    for local in &function.debug_locals {
        if !valid_name_index(local.name_index) {
            diagnostics.push(AnalysisDiagnostic {
                code: "invalid_debug_local_name".into(),
                message: format!(
                    "debug local name index {} is outside the {}-entry string table",
                    local.name_index,
                    chunk.string_table.len()
                ),
                proto_id: Some(proto_id),
                pc: Some(local.start_pc),
            });
        }
        if local.register >= function.max_stack_size {
            diagnostics.push(AnalysisDiagnostic {
                code: "invalid_debug_local_register".into(),
                message: format!(
                    "debug local uses register {}, but max stack size is {}",
                    local.register, function.max_stack_size
                ),
                proto_id: Some(proto_id),
                pc: Some(local.start_pc),
            });
        }
        if local.start_pc > local.end_pc
            || local.end_pc > function.instructions.len()
            || (local.start_pc == local.end_pc && local.start_pc >= function.instructions.len())
        {
            diagnostics.push(AnalysisDiagnostic {
                code: "invalid_debug_local_lifetime".into(),
                message: format!(
                    "debug local lifetime {}..{} is outside the {}-word prototype",
                    local.start_pc,
                    local.end_pc,
                    function.instructions.len()
                ),
                proto_id: Some(proto_id),
                pc: Some(local.start_pc),
            });
        }
    }
}

fn capture_source_debug_info(
    chunk: &Chunk,
    parent: &Function,
    constructor_pc: usize,
    kind: CaptureKind,
    source: usize,
) -> (Option<String>, Option<PcRange>) {
    match kind {
        CaptureKind::Value | CaptureKind::Reference => {
            let local = parent
                .debug_locals
                .iter()
                .filter(|local| {
                    local.register as usize == source
                        && local.start_pc <= constructor_pc
                        && constructor_pc < local.end_pc
                })
                .max_by_key(|local| local.start_pc);
            match local {
                Some(local) => (
                    resolve_string(&chunk.string_table, local.name_index),
                    Some(PcRange {
                        start_pc_inclusive: local.start_pc,
                        end_pc_exclusive: local.end_pc,
                    }),
                ),
                None => (None, None),
            }
        }
        CaptureKind::ParentUpvalue => (
            parent
                .debug_upvalue_name_indices
                .get(source)
                .and_then(|&index| resolve_string(&chunk.string_table, index)),
            None,
        ),
        CaptureKind::Unknown => (None, None),
    }
}

fn build_occurrences(
    prototypes: &[PrototypeAnalysis],
    main_proto_id: usize,
    out: &mut Vec<StaticFunctionOccurrence>,
    diagnostics: &mut Vec<AnalysisDiagnostic>,
) {
    enum Work {
        Enter {
            proto_id: usize,
            function_id: String,
            parent_function_id: Option<String>,
            closure_site_id: Option<String>,
            prototype_closure_site_id: Option<String>,
            lexical_depth: usize,
        },
        Exit(usize),
    }

    let mut ancestry = HashSet::new();
    let mut stack = vec![Work::Enter {
        proto_id: main_proto_id,
        function_id: format!("root:p{main_proto_id}"),
        parent_function_id: None,
        closure_site_id: None,
        prototype_closure_site_id: None,
        lexical_depth: 0,
    }];

    while let Some(work) = stack.pop() {
        match work {
            Work::Exit(proto_id) => {
                ancestry.remove(&proto_id);
            }
            Work::Enter {
                proto_id,
                function_id,
                parent_function_id,
                closure_site_id,
                prototype_closure_site_id,
                lexical_depth,
            } => {
                let cyclic = !ancestry.insert(proto_id);
                let children = prototypes
                    .get(proto_id)
                    .map(|prototype| {
                        prototype
                            .closure_sites
                            .iter()
                            .filter_map(|site| {
                                let child_proto_id = site.child_proto_id?;
                                (child_proto_id < prototypes.len()).then(|| {
                                    let closure_site_id = format!("{function_id}/{}", site.site_id);
                                    let child_function_id =
                                        format!("{closure_site_id}:p{child_proto_id}");
                                    (site, child_proto_id, closure_site_id, child_function_id)
                                })
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();

                out.push(StaticFunctionOccurrence {
                    function_id: function_id.clone(),
                    proto_id,
                    parent_function_id,
                    closure_site_id,
                    prototype_closure_site_id,
                    lexical_depth,
                    child_function_ids: children
                        .iter()
                        .map(|(_, _, _, child_function_id)| child_function_id.clone())
                        .collect(),
                });

                if cyclic {
                    diagnostics.push(AnalysisDiagnostic {
                        code: "cyclic_proto_graph".into(),
                        message: format!("prototype {proto_id} recursively reaches itself"),
                        proto_id: Some(proto_id),
                        pc: None,
                    });
                    continue;
                }

                stack.push(Work::Exit(proto_id));
                for (site, child_proto_id, closure_site_id, child_function_id) in
                    children.into_iter().rev()
                {
                    stack.push(Work::Enter {
                        proto_id: child_proto_id,
                        function_id: child_function_id,
                        parent_function_id: Some(function_id.clone()),
                        closure_site_id: Some(closure_site_id),
                        prototype_closure_site_id: Some(site.site_id.clone()),
                        lexical_depth: lexical_depth + 1,
                    });
                }
            }
        }
    }
}

fn resolve_child_proto(
    parent: &Function,
    operand: i16,
    constructor: ClosureConstructor,
) -> Option<usize> {
    let index = usize::try_from(operand).ok()?;
    match constructor {
        ClosureConstructor::NewClosure => parent.functions.get(index).copied(),
        ClosureConstructor::DupClosure => match parent.constants.get(index)? {
            Constant::Closure(proto_id) => Some(*proto_id),
            _ => None,
        },
    }
}

fn resolve_string(string_table: &[&[u8]], index: usize) -> Option<String> {
    let bytes = string_table.get(index.checked_sub(1)?)?;
    Some(String::from_utf8_lossy(bytes).into_owned())
}

pub(crate) fn decode_source_lines(function: &Function) -> Vec<Option<u32>> {
    let Some(gap_log2) = function.line_gap_log2 else {
        return Vec::new();
    };
    let (Some(line_deltas), Some(abs_deltas)) = (
        function.line_info_delta.as_ref(),
        function.abs_line_info_delta.as_ref(),
    ) else {
        return Vec::new();
    };

    // PCs and their absolute-line intervals are both visited in order. Keep
    // their wrapping prefix sums directly instead of allocating two temporary
    // arrays before producing the same optional line for each instruction.
    let mut last_offset = 0u8;
    let mut last_line = 0i32;
    let mut last_interval = usize::MAX;
    let mut absolute_line = None;

    (0..function.instructions.len())
        .map(|pc| {
            let interval = pc >> gap_log2;
            if interval != last_interval {
                // Consecutive PCs can advance by at most one interval, even
                // when gap_log2 is zero. Missing metadata stays unknown.
                last_interval = interval;
                absolute_line = abs_deltas.get(interval).map(|&delta| {
                    last_line = last_line.wrapping_add(delta as i32);
                    last_line
                });
            }
            last_offset = last_offset.wrapping_add(*line_deltas.get(pc)?);
            let line = absolute_line?.checked_add(i32::from(last_offset))?;
            u32::try_from(line).ok()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deserializer::function::DebugLocal;

    #[test]
    fn streaming_source_lines_match_prefix_arrays_with_wrapping_and_missing_metadata() {
        fn reference(function: &Function) -> Vec<Option<u32>> {
            let Some(gap) = function.line_gap_log2 else { return Vec::new(); };
            let (Some(deltas), Some(absolute)) = (&function.line_info_delta, &function.abs_line_info_delta)
                else { return Vec::new(); };
            let mut last = 0u8;
            let offsets: Vec<_> = deltas.iter().map(|&delta| {
                last = last.wrapping_add(delta);
                last
            }).collect();
            let mut last = 0i32;
            let absolute: Vec<_> = absolute.iter().map(|&delta| {
                last = last.wrapping_add(delta as i32);
                last
            }).collect();
            (0..function.instructions.len()).map(|pc| {
                let line = absolute.get(pc >> gap)?.checked_add(i32::from(*offsets.get(pc)?))?;
                u32::try_from(line).ok()
            }).collect()
        }
        for seed in 0..64usize {
            for gap in [0, 1, 2, 3, 6, (usize::BITS - 1) as u8] {
                let count = seed;
                let instructions = vec![Instruction::BC { op_code: OpCode::LOP_NOP,
                    a: 0, b: 0, c: 0, aux: 0 }; count];
                let mut proto = function(0, 1, instructions);
                proto.line_gap_log2 = Some(gap);
                proto.line_info_delta = Some((0..(seed * 17) % 71)
                    .map(|index| (index * 113 + seed * 97) as u8).collect());
                proto.abs_line_info_delta = Some((0..seed % 13).map(|index|
                    [0, 1, i32::MAX as u32, 1, u32::MAX, 0x8000_0000, 100][(index + seed) % 7]
                ).collect());
                for missing in 0..4 {
                    let gap = proto.line_gap_log2;
                    let deltas = proto.line_info_delta.take();
                    let absolute = proto.abs_line_info_delta.take();
                    if missing != 1 { proto.line_info_delta = deltas.clone(); }
                    if missing != 2 { proto.abs_line_info_delta = absolute.clone(); }
                    if missing == 3 { proto.line_gap_log2 = None; }
                    assert_eq!(decode_source_lines(&proto), reference(&proto), "seed={seed}, gap={gap:?}, missing={missing}");
                    proto.line_gap_log2 = gap;
                    proto.line_info_delta = deltas;
                    proto.abs_line_info_delta = absolute;
                }
            }
        }
    }

    fn function(num_upvalues: u8, max_stack_size: u8, instructions: Vec<Instruction>) -> Function {
        Function {
            max_stack_size,
            num_parameters: 0,
            num_upvalues,
            is_vararg: false,
            flags: 0,
            instructions,
            constants: Vec::new(),
            functions: Vec::new(),
            line_defined: 0,
            function_name: 0,
            line_gap_log2: None,
            line_info_delta: None,
            abs_line_info_delta: None,
            has_debug_info: false,
            debug_locals: Vec::<DebugLocal>::new(),
            debug_upvalue_name_indices: Vec::new(),
            type_info: None,
        }
    }

    #[test]
    fn records_ordered_capture_kinds_and_child_accesses() {
        let mut root = function(
            1,
            4,
            vec![
                Instruction::AD {
                    op_code: OpCode::LOP_NEWCLOSURE,
                    a: 0,
                    d: 0,
                    aux: 0,
                },
                Instruction::BC {
                    op_code: OpCode::LOP_CAPTURE,
                    a: 0,
                    b: 2,
                    c: 0,
                    aux: 0,
                },
                Instruction::BC {
                    op_code: OpCode::LOP_CAPTURE,
                    a: 2,
                    b: 0,
                    c: 0,
                    aux: 0,
                },
            ],
        );
        root.functions.push(1);
        let child = function(
            2,
            1,
            vec![
                Instruction::BC {
                    op_code: OpCode::LOP_GETUPVAL,
                    a: 0,
                    b: 0,
                    c: 0,
                    aux: 0,
                },
                Instruction::BC {
                    op_code: OpCode::LOP_SETUPVAL,
                    a: 0,
                    b: 1,
                    c: 0,
                    aux: 0,
                },
            ],
        );
        let chunk = Chunk {
            version: 9,
            string_table: Vec::new(),
            functions: vec![root, child],
            main: 0,
            userdata_type_names: Vec::new(),
            classes: Vec::new(),
            first_classes: false,
        };

        let analysis = RawUpvalueAnalysis::build(&chunk);
        assert_eq!(analysis.status, AnalysisStatus::Complete);
        let site = &analysis.prototypes[0].closure_sites[0];
        assert_eq!(site.child_proto_id, Some(1));
        assert_eq!(site.captures.len(), 2);
        assert_eq!(site.captures[0].kind, CaptureKind::Value);
        assert_eq!(site.captures[0].source_index_zero_based, 2);
        assert_eq!(site.captures[1].kind, CaptureKind::ParentUpvalue);
        assert_eq!(site.captures[1].source_index_zero_based, 0);
        assert_eq!(analysis.prototypes[1].accesses.len(), 2);
        assert_eq!(
            analysis.prototypes[1].accesses[0].kind,
            UpvalueAccessKind::Read
        );
        assert_eq!(
            analysis.prototypes[1].accesses[1].kind,
            UpvalueAccessKind::Write
        );
        assert_eq!(analysis.functions.len(), 2);
        assert_eq!(
            analysis.functions[1].parent_function_id.as_deref(),
            Some("root:p0")
        );
    }

    #[test]
    fn invalid_capture_chain_is_partial_not_a_panic() {
        let mut root = function(
            0,
            1,
            vec![Instruction::AD {
                op_code: OpCode::LOP_NEWCLOSURE,
                a: 0,
                d: 0,
                aux: 0,
            }],
        );
        root.functions.push(1);
        let child = function(1, 1, Vec::new());
        let chunk = Chunk {
            version: 9,
            string_table: Vec::new(),
            functions: vec![root, child],
            main: 0,
            userdata_type_names: Vec::new(),
            classes: Vec::new(),
            first_classes: false,
        };

        let analysis = RawUpvalueAnalysis::build(&chunk);
        assert_eq!(analysis.status, AnalysisStatus::Partial);
        assert_eq!(
            analysis.prototypes[0].closure_sites[0].status,
            AnalysisStatus::Partial
        );
        assert_eq!(
            analysis.prototypes[0].closure_sites[0].diagnostics[0].code,
            "missing_capture"
        );

        let reconciled = reconcile_bindings(analysis, "", vec![None, None]);
        let root = &reconciled.functions[0];
        assert_eq!(root.status, AnalysisStatus::Partial);
        assert!(root
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "missing_capture"));
    }

    #[test]
    fn dupclosure_ref_capture_is_partial() {
        let mut root = function(
            0,
            1,
            vec![
                Instruction::AD {
                    op_code: OpCode::LOP_DUPCLOSURE,
                    a: 0,
                    d: 0,
                    aux: 0,
                },
                Instruction::BC {
                    op_code: OpCode::LOP_CAPTURE,
                    a: 1,
                    b: 0,
                    c: 0,
                    aux: 0,
                },
            ],
        );
        root.constants.push(Constant::Closure(1));
        let child = function(
            1,
            1,
            vec![Instruction::BC {
                op_code: OpCode::LOP_RETURN,
                a: 0,
                b: 1,
                c: 0,
                aux: 0,
            }],
        );
        let chunk = Chunk {
            version: 9,
            string_table: Vec::new(),
            functions: vec![root, child],
            main: 0,
            userdata_type_names: Vec::new(),
            classes: Vec::new(),
            first_classes: false,
        };

        let raw = RawUpvalueAnalysis::build(&chunk);
        let site = &raw.prototypes[0].closure_sites[0];
        assert_eq!(site.status, AnalysisStatus::Partial);
        assert_eq!(site.diagnostics[0].code, "invalid_dupclosure_ref_capture");

        let reconciled = reconcile_bindings(raw, "", vec![None, None]);
        let slot = &reconciled.functions[1].upvalues[0];
        assert_eq!(slot.status, AnalysisStatus::Partial);
        assert!(slot
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "invalid_dupclosure_ref_capture"));
    }

    #[test]
    fn a_function_written_twice_has_two_occurrences_of_its_bindings() {
        let mut root = function(
            0,
            1,
            vec![
                Instruction::AD {
                    op_code: OpCode::LOP_NEWCLOSURE,
                    a: 0,
                    d: 0,
                    aux: 0,
                },
                Instruction::BC {
                    op_code: OpCode::LOP_CAPTURE,
                    a: 1,
                    b: 0,
                    c: 0,
                    aux: 0,
                },
            ],
        );
        root.functions.push(1);
        let child = function(1, 1, Vec::new());
        let chunk = Chunk {
            version: 9,
            string_table: Vec::new(),
            functions: vec![root, child],
            main: 0,
            userdata_type_names: Vec::new(),
            classes: Vec::new(),
            first_classes: false,
        };
        let raw = RawUpvalueAnalysis::build(&chunk);
        let position = |byte_offset, line_one_based| DecompiledPosition {
            byte_offset,
            line_one_based,
            column_one_based: 1,
        };
        let place = |start, end| EmittedPlace {
            kind: EmittedSyntaxKind::Anonymous,
            name: None,
            span: DecompiledSpan { start, end },
        };
        let binding = BindingReference { binding_id: "local:1".into(), display_name: Some("held".into()) };
        let emitted = Emitted {
            bindings: vec![binding.clone()],
            places: vec![place(position(0, 1), position(14, 1)), place(position(15, 2), position(29, 2))],
        };

        let reconciled = reconcile_bindings(raw, "function() end\nfunction() end", vec![None, Some(emitted)]);
        let child = &reconciled.functions[1];
        assert_eq!(child.occurrences.len(), 2);
        let bindings = &child.upvalues[0].emitted_bindings;
        assert_eq!(bindings.len(), 2);
        assert!(bindings[0].occurrence_id != bindings[1].occurrence_id);
        assert!(bindings.iter().all(|emitted| emitted.binding == binding));
        assert_eq!(child.upvalues[0].name.confidence, NameConfidence::Exact);
        assert_eq!(child.status, AnalysisStatus::Complete);
    }

    #[test]
    fn overflowing_source_line_metadata_is_ignored() {
        let mut proto = function(
            0,
            1,
            vec![Instruction::BC {
                op_code: OpCode::LOP_RETURN,
                a: 0,
                b: 1,
                c: 0,
                aux: 0,
            }],
        );
        proto.line_gap_log2 = Some(0);
        proto.line_info_delta = Some(vec![u8::MAX]);
        proto.abs_line_info_delta = Some(vec![i32::MAX as u32]);

        assert_eq!(decode_source_lines(&proto), vec![None]);
    }

    #[test]
    fn extra_capture_marks_site_partial() {
        let mut root = function(
            0,
            1,
            vec![
                Instruction::AD {
                    op_code: OpCode::LOP_NEWCLOSURE,
                    a: 0,
                    d: 0,
                    aux: 0,
                },
                Instruction::BC {
                    op_code: OpCode::LOP_CAPTURE,
                    a: 0,
                    b: 0,
                    c: 0,
                    aux: 0,
                },
                Instruction::BC {
                    op_code: OpCode::LOP_CAPTURE,
                    a: 0,
                    b: 0,
                    c: 0,
                    aux: 0,
                },
            ],
        );
        root.functions.push(1);
        let child = function(
            1,
            1,
            vec![Instruction::BC {
                op_code: OpCode::LOP_RETURN,
                a: 0,
                b: 1,
                c: 0,
                aux: 0,
            }],
        );
        let chunk = Chunk {
            version: 9,
            string_table: Vec::new(),
            functions: vec![root, child],
            main: 0,
            userdata_type_names: Vec::new(),
            classes: Vec::new(),
            first_classes: false,
        };

        let analysis = RawUpvalueAnalysis::build(&chunk);
        let site = &analysis.prototypes[0].closure_sites[0];
        assert_eq!(site.status, AnalysisStatus::Partial);
        assert!(site.diagnostics.iter().any(|d| d.code == "extra_capture"));
        assert!(!analysis.prototypes[0]
            .diagnostics
            .iter()
            .any(|d| d.code == "orphan_capture"));
    }

    #[test]
    fn invalid_debug_metadata_is_partial() {
        let mut proto = function(
            1,
            1,
            vec![Instruction::BC {
                op_code: OpCode::LOP_RETURN,
                a: 0,
                b: 1,
                c: 0,
                aux: 0,
            }],
        );
        proto.has_debug_info = true;
        proto.debug_upvalue_name_indices = Vec::new();
        proto.debug_locals.push(DebugLocal {
            name_index: 2,
            start_pc: 1,
            end_pc: 1,
            register: 1,
        });
        let chunk = Chunk {
            version: 9,
            string_table: vec![b"only_name"],
            functions: vec![proto],
            main: 0,
            userdata_type_names: Vec::new(),
            classes: Vec::new(),
            first_classes: false,
        };

        let prototype = &RawUpvalueAnalysis::build(&chunk).prototypes[0];
        assert_eq!(prototype.status, AnalysisStatus::Partial);
        let codes = prototype
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.code.as_ref())
            .collect::<HashSet<_>>();
        assert!(codes.contains("debug_upvalue_count_mismatch"));
        assert!(codes.contains("invalid_debug_local_name"));
        assert!(codes.contains("invalid_debug_local_register"));
        assert!(codes.contains("invalid_debug_local_lifetime"));
    }

    #[test]
    fn zero_length_debug_local_inside_code_is_valid() {
        let mut proto = function(
            0,
            1,
            vec![Instruction::BC {
                op_code: OpCode::LOP_RETURN,
                a: 0,
                b: 1,
                c: 0,
                aux: 0,
            }],
        );
        proto.has_debug_info = true;
        proto.debug_locals.push(DebugLocal {
            name_index: 1,
            start_pc: 0,
            end_pc: 0,
            register: 0,
        });
        let chunk = Chunk {
            version: 9,
            string_table: vec![b"temporary"],
            functions: vec![proto],
            main: 0,
            userdata_type_names: Vec::new(),
            classes: Vec::new(),
            first_classes: false,
        };

        assert_eq!(
            RawUpvalueAnalysis::build(&chunk).prototypes[0].status,
            AnalysisStatus::Complete
        );
    }
}
