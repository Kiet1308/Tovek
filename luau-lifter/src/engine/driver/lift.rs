//! Lift order assigns identity ranges. A checked body never pays for the
//! general CFG. Inlined definitions can still request a presentation twin.

use super::{Context, route};
use crate::{
    engine::{
        Engine, observe::EngineReport,
        ir::{Pc, Refusal},
    },
    lifter::{Lifter, constructors::Child},
    parameter_types_from_bytecode, prof, typed_local_hints_from_bytecode,
};
use cfg::function::Function;
use parking_lot::Mutex;
use triomphe::Arc;

pub(super) type Handle = Arc<Mutex<ast::Function>>;
pub(super) type Unit = (Handle, Work, Vec<ast::RcLocal>);
pub(super) const ID_STRIDE: u64 = 1 << 40;

pub(super) struct Units {
    pub lifted: Vec<Unit>,
    /// Primary and presentation body, then the primary's position in lifted.
    pub twins: Vec<(Handle, Handle, usize)>,
    pub loaded_constants: ast::closure_identity::LoadedConstants,
}

pub(super) enum Work {
    General(Function),
    Checked(Option<Box<cfg::provenance::FunctionTrace>>),
}

impl Work {
    pub fn weight(&self) -> usize {
        match self {
            Self::General(graph) => graph.graph().node_count(),
            Self::Checked(_) => 0,
        }
    }
}

/// One prototype and the form its body takes: the one copies of it are
/// compared with, or the one that is printed.
#[derive(Clone, Copy)]
struct Body<'a, 'code, 'c, 'r> {
    ctx: &'code Context<'c, 'r>,
    function: usize,
    lines: &'a [Option<u32>],
    typed_locals: &'a [crate::lifter::TypedLocalHint],
    globals: &'a std::sync::Arc<ast::ChunkGlobals>,
    presentation: bool,
}

impl<'code> Body<'_, 'code, '_, '_> {
    fn lift(
        self,
        workspace: &mut route::Workspace<'code>,
        target: &Handle,
        name: Option<String>,
        position: u64,
        report: Option<&mut EngineReport>,
    ) -> (Work, Vec<ast::RcLocal>, Vec<Child>) {
        let Self {
            ctx,
            function: id,
            lines,
            ..
        } = self;
        let (chunk, facts, options) = (&ctx.facts.chunk, ctx.facts, ctx.options);
        let region = if ctx.request.settings.engine == Engine::Adaptive {
            // The core may refuse a function and the general CFG takes it; a
            // panic in the core is such a refusal, never the end of the file.
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                route::lower(
                    ctx,
                    workspace,
                    id,
                    lines,
                    name.as_deref(),
                    position * ID_STRIDE,
                    self.globals,
                    self.typed_locals,
                )
            }))
            .unwrap_or_else(|_| {
                ast::telemetry::count("core_panics", 1);
                *workspace = route::Workspace::default();
                Err(Pc(0).issue(Refusal::Unsupported("panic")))
            })
        } else {
            Err(Pc(0).issue(Refusal::Unsupported("general_requested")))
        };
        if let Some(report) = report {
            report.record(
                position as usize - 1,
                id,
                chunk.functions[id].instructions.len(),
                region.as_ref().err().copied(),
            );
        }
        if let Ok(output) = region {
            ast::telemetry::count("region_functions", 1);
            let mut target = target.lock();
            target.parameters = output.parameters;
            target.is_variadic = chunk.functions[id].is_vararg;
            target.body = output.body;
            target.lowered = true;
            target.orphans = output.orphans;
            // Copies of a helper are compared with their constructors whole.
            if !self.presentation && (facts.inlined[id] || facts.contains_copies[id]) {
                ast::rebuild_table_literals::rebuild_compared(&mut target.body, self.globals);
            }
            return (Work::Checked(output.trace), output.upvalues, output.children);
        }
        ast::telemetry::count("cfg_functions", 1);
        let lifted_start = ast::current_local_id();
        let (mut function, upvalues, children) = Lifter::lift_with_lines(
            &chunk.functions,
            &chunk.string_table,
            chunk.version,
            id,
            name,
            self.typed_locals,
            ctx.request.analysis && options.emit_binding_provenance,
            Some(position * ID_STRIDE),
            lines,
            facts.restored.calls.get(id).map_or(&[], Vec::as_slice),
        );
        function.lifted_ids = lifted_start..ast::current_local_id();
        function.globals = self.globals.clone();
        if chunk.functions[id].constants.len() > i16::MAX as usize {
            std::sync::Arc::make_mut(&mut function.globals).sized_by_stores = false;
        }
        function.may_hold_closures = !children.is_empty();
        function.keep_imports = id == chunk.main
            && chunk.version == 9
            && ctx.request.settings.engine == Engine::Adaptive
            && ctx.sharing == ast::coalesce_locals::Sharing::Apart;
        // Unknown without line info.
        function.inlined_elsewhere =
            !self.presentation && (facts.inlined[id] || !facts.lines_known);
        (Work::General(function), upvalues, children)
    }
}

pub(super) fn prepare(ctx: &Context<'_, '_>, mut report: Option<&mut EngineReport>) -> Units {
    let _profile = ast::telemetry::Span::new("DESER_LIFT");
    let _timer = prof::Timer::new(&prof::DESER_LIFT);
    let facts = ctx.facts;
    let chunk = &facts.chunk;
    let request = ctx.request;
    let options = ctx.options;
    let emit_upvalue_analysis = request.analysis;
    let globals = &ctx.globals;
    let inlined_prototypes = &facts.inlined;
    let held_copies = &facts.contains_copies;
    let lines_known = facts.lines_known;
    let mut lifted = Vec::with_capacity(chunk.functions.len().min(128));
    let retained_calls = ctx.retained_calls();
    let root_function_id = emit_upvalue_analysis.then(|| format!("root:p{}", chunk.main));
    let root_function = Arc::<Mutex<ast::Function>>::default();
    if let Some(root_function_id) = root_function_id.as_ref() {
        let mut root = root_function.lock();
        root.bytecode_proto_id = Some(chunk.main);
        root.bytecode_function_id = Some(root_function_id.clone());
    }
    let mut stack = vec![(root_function, chunk.main, root_function_id)];
    // A function Luau inlined keeps the form of its copies until the
    // calls are rebuilt; one lifted again as if it were none takes its
    // place then. Lines of inlined functions are copies only in others.
    let mut twins = Vec::new();
    let twin_globals = std::cell::OnceCell::new();
    let mut loaded_constants = ast::closure_identity::LoadedConstants::default();
    let mut workspace = route::Workspace::default();
    while let Some((ast_func, func_id, static_function_id)) = stack.pop() {
        ast::reconstruction_search::register_function(Arc::as_ptr(&ast_func) as usize, func_id);
        let lines = facts.source_lines(func_id);
        let typed_locals = {
            let proto = &chunk.functions[func_id];
            let (annotations, hints) = parameter_types_from_bytecode(
                proto.type_info.as_ref(),
                usize::from(proto.num_parameters),
                &chunk.userdata_type_names,
            );
            let mut ast_func = ast_func.lock();
            ast_func.parameter_annotations = annotations;
            ast_func.parameter_name_hints = hints;
            if lines.iter().any(Option::is_some) {
                ast_func.source_lines = ast::source_lines::SourceLines::of(
                    std::iter::once(proto.line_defined as u32)
                        .chain(lines.iter().copied().flatten()),
                );
            }
            typed_local_hints_from_bytecode(proto.type_info.as_ref(), &chunk.userdata_type_names)
        };
        let request = Body {
            ctx,
            function: func_id,
            lines: &lines,
            typed_locals: &typed_locals,
            globals,
            presentation: false,
        };
        let (work, upvalues, child_functions) = request.lift(
            &mut workspace,
            &ast_func,
            static_function_id,
            lifted.len() as u64 + 1,
            report.as_deref_mut(),
        );
        // One holding copies of others would lose the calls rebuilt in it.
        let twin = (inlined_prototypes[func_id]
            && lines_known
            && child_functions.is_empty()
            && !held_copies[func_id])
            .then(|| {
                let twin = Arc::<Mutex<ast::Function>>::default();
                {
                    let (original, mut copy) = (ast_func.lock(), twin.lock());
                    copy.bytecode_proto_id = original.bytecode_proto_id.or(Some(func_id));
                    copy.parameter_annotations = original.parameter_annotations.clone();
                    copy.parameter_name_hints = original.parameter_name_hints.clone();
                    copy.source_lines = original.source_lines;
                }
                twin
            });
        lifted.push((ast_func.clone(), work, upvalues));
        if let Some(twin) = twin {
            let trace = emit_upvalue_analysis && options.emit_binding_provenance;
            let identity = trace
                .then(|| ast_func.lock().bytecode_function_id.clone())
                .flatten();
            let globals = twin_globals.get_or_init(|| {
                std::sync::Arc::new(ast::ChunkGlobals {
                    inlined_lines: Vec::new(),
                    ..(**globals).clone()
                })
            });
            let (work, upvalues, _) = Body {
                globals,
                presentation: true,
                ..request
            }
            .lift(
                &mut workspace,
                &twin,
                identity,
                lifted.len() as u64 + 1,
                None,
            );
            twins.push((ast_func.clone(), twin.clone(), lifted.len() - 1));
            lifted.push((twin, work, upvalues));
        }
        enqueue(
            &mut stack,
            child_functions,
            &mut loaded_constants,
            inlined_prototypes,
            retained_calls,
        );
    }
    Units {
        lifted,
        twins,
        loaded_constants,
    }
}

fn enqueue(
    stack: &mut Vec<(Handle, usize, Option<String>)>,
    child_functions: Vec<Child>,
    loaded_constants: &mut ast::closure_identity::LoadedConstants,
    inlined_prototypes: &[bool],
    retained_calls: Option<&crate::engine::recover::calls::RetainedCalls>,
) {
    if child_functions.is_empty() {
        return;
    }
    // The whole-program decompile order determines the monotonic
    // local-id assignment and thus the generated local names, so it
    // must be deterministic. `child_functions` is already in bytecode
    // (PC) order; sort it by the bytecode `func_index` (a STABLE sort,
    // so PC order breaks any `func_index` ties — the same proto can be
    // instantiated by several closure sites) for a fully reproducible
    // order independent of heap addresses.
    loaded_constants.record_prototype(child_functions.iter().map(|(function, _, _)| &function.0));
    for (child, func_index, _) in &child_functions {
        let mut f = child.0.lock();
        f.inlined_by_compiler = inlined_prototypes[*func_index];
        if retained_calls.is_some_and(|h| h.keeps(*func_index)) {
            f.retain_for_reconstruction = true;
        }
    }
    let mut children = child_functions;
    children.sort_by_key(|&(_, func_index, _)| func_index);
    stack.extend(
        children
            .into_iter()
            .map(|(child, id, name)| (child.0, id, name)),
    );
}
