//! Lift order assigns identity ranges. A checked body never pays for the
//! general CFG. Inlined definitions can still request a presentation twin.

use super::{Context, route};
use crate::{
    deserializer::{constant::Constant, function::Function as BytecodeFunction},
    engine::{
        Engine, EngineReport, analysis,
        ir::{Issue, Pc, ProtoId, Refusal},
    },
    instruction::Instruction,
    lifter::{
        Lifter, TypedLocalHint,
        constructors::{Child, Site},
    },
    op_code::OpCode::{self, LOP_DUPCLOSURE, LOP_NEWCLOSURE},
    parameter_types_from_bytecode, prof, typed_local_hints_from_bytecode,
};
use cfg::function::Function;
use parking_lot::Mutex;
use triomphe::Arc;

pub(in crate::engine) type Handle = Arc<Mutex<ast::Function>>;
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
    typed_locals: &'a [TypedLocalHint],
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
        let (chunk, facts) = (&ctx.facts.chunk, ctx.facts);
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
                    None,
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
        self.lift_general(name, position, None)
    }

    fn lift_general(
        self,
        name: Option<String>,
        position: u64,
        preallocated: Option<&[(usize, Handle)]>,
    ) -> (Work, Vec<ast::RcLocal>, Vec<Child>) {
        let Self {
            ctx,
            function: id,
            lines,
            ..
        } = self;
        let (chunk, facts, options) = (&ctx.facts.chunk, ctx.facts, ctx.options);
        ast::telemetry::count("cfg_functions", 1);
        let lifted_start = ast::current_local_id();
        let (mut function, upvalues, children) = Lifter::lift_with_lines_and_children(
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
            preallocated,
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

type ClosureSite = (usize, usize, Option<usize>);

struct LiftTask {
    handle: Handle,
    primary_handle: Option<Handle>,
    func_id: usize,
    name: Option<String>,
    presentation: bool,
    children: Vec<(usize, Handle)>,
}

struct PreparedMeta {
    annotations: Vec<Option<String>>,
    hints: Vec<Option<String>>,
    source_lines: ast::source_lines::SourceLines,
    has_source_lines: bool,
}

enum TaskOutcome {
    Checked {
        parameters: Vec<ast::RcLocal>,
        body: ast::Block,
        orphans: Vec<(ast::RcLocal, ast::Closure)>,
        folded_children: Vec<Handle>,
        upvalues: Vec<ast::RcLocal>,
        trace: Option<Box<cfg::provenance::FunctionTrace>>,
    },
    General {
        issue: Issue,
        typed_locals: Vec<TypedLocalHint>,
    },
}

struct TaskResult {
    task: LiftTask,
    meta: PreparedMeta,
    outcome: TaskOutcome,
}

fn raw_closures(proto: &BytecodeFunction) -> Option<Vec<ClosureSite>> {
    let mut sites = Vec::new();
    for (pc, instruction) in proto.instructions.iter().enumerate() {
        let Instruction::AD {
            op_code: op_code @ (LOP_NEWCLOSURE | LOP_DUPCLOSURE),
            d,
            ..
        } = *instruction
        else {
            continue;
        };
        let shared = op_code == LOP_DUPCLOSURE;
        let child = if shared {
            match proto.constants.get(d as usize) {
                Some(Constant::Closure(child)) => Some(*child),
                _ => None,
            }
        } else {
            proto.functions.get(d as usize).copied()
        };
        let child = child.and_then(|p| usize::try_from(p).ok())?;
        sites.push((pc, child, shared.then_some(d as usize)));
    }
    Some(sites)
}

fn lifter_closures(proto: &BytecodeFunction) -> Option<Vec<ClosureSite>> {
    let insns = &proto.instructions;
    if insns.is_empty() {
        return Some(Vec::new());
    }
    let mut starts = vec![false; insns.len()];
    let mut mark = |pc: usize| -> Option<()> {
        *starts.get_mut(pc)? = true;
        Some(())
    };
    mark(0)?;
    for (insn_index, insn) in insns.iter().enumerate() {
        match *insn {
            Instruction::BC {
                op_code: OpCode::LOP_LOADB,
                c,
                ..
            } if c != 0 => {
                let dest = (insn_index + 1).checked_add_signed(c.into())?;
                mark(insn_index + 1)?;
                mark(dest)?;
            }
            Instruction::AD { op_code, d, .. } => match op_code {
                OpCode::LOP_JUMP
                | OpCode::LOP_JUMPBACK
                | OpCode::LOP_JUMPIF
                | OpCode::LOP_JUMPIFNOT
                | OpCode::LOP_FORNPREP
                | OpCode::LOP_FORGPREP
                | OpCode::LOP_FORGPREP_NEXT
                | OpCode::LOP_FORGPREP_INEXT => {
                    let dest = (insn_index + 1).checked_add_signed(d.into())?;
                    mark(insn_index + 1)?;
                    mark(dest)?;
                }
                OpCode::LOP_JUMPIFEQ
                | OpCode::LOP_JUMPIFLE
                | OpCode::LOP_JUMPIFLT
                | OpCode::LOP_JUMPIFNOTEQ
                | OpCode::LOP_JUMPIFNOTLE
                | OpCode::LOP_JUMPIFNOTLT
                | OpCode::LOP_JUMPXEQKNIL
                | OpCode::LOP_JUMPXEQKB
                | OpCode::LOP_JUMPXEQKN
                | OpCode::LOP_JUMPXEQKS => {
                    let dest = (insn_index + 1).checked_add_signed(d.into())?;
                    mark(insn_index + 2)?;
                    mark(dest)?;
                }
                OpCode::LOP_FORNLOOP => {
                    let dest = (insn_index + 1).checked_add_signed(d.into())?;
                    mark(insn_index)?;
                    mark(insn_index + 1)?;
                    mark(dest)?;
                }
                OpCode::LOP_FORGLOOP => {
                    let dest = (insn_index + 1).checked_add_signed(d.into())?;
                    mark(insn_index + 1)?;
                    mark(dest)?;
                }
                OpCode::LOP_CMPPROTO => return None,
                _ => {}
            },
            Instruction::E {
                op_code: OpCode::LOP_JUMPX,
                e,
            } => {
                let dest = (insn_index + 1).checked_add_signed(e.try_into().ok()?)?;
                mark(insn_index + 1)?;
                mark(dest)?;
            }
            _ => {}
        }
    }
    let blocks: Vec<usize> = starts
        .iter()
        .enumerate()
        .filter_map(|(pc, &is_start)| is_start.then_some(pc))
        .collect();
    let mut sites = Vec::new();
    for (index, &start_pc) in blocks.iter().enumerate().rev() {
        let end_pc = blocks.get(index + 1).copied().unwrap_or(insns.len()) - 1;
        for (offset, insn) in insns[start_pc..=end_pc].iter().enumerate() {
            match *insn {
                Instruction::BC {
                    op_code: OpCode::LOP_RETURN,
                    ..
                } => break,
                Instruction::BC {
                    op_code: OpCode::LOP_LOADB,
                    c,
                    ..
                } if c != 0 => break,
                Instruction::AD {
                    op_code: op_code @ (LOP_NEWCLOSURE | LOP_DUPCLOSURE),
                    d,
                    ..
                } => {
                    let shared = op_code == LOP_DUPCLOSURE;
                    let child = if shared {
                        match proto.constants.get(d as usize) {
                            Some(Constant::Closure(child)) => Some(*child),
                            _ => None,
                        }
                    } else {
                        proto.functions.get(d as usize).copied()
                    };
                    let child = child.and_then(|p| usize::try_from(p).ok())?;
                    sites.push((start_pc + offset, child, shared.then_some(d as usize)));
                }
                _ => {}
            }
        }
    }
    Some(sites)
}

fn same_enqueue_order(a: &[ClosureSite], b: &[ClosureSite]) -> bool {
    if a == b {
        return true;
    }
    if a.len() != b.len() {
        return false;
    }
    let mut sa = a.to_vec();
    let mut sb = b.to_vec();
    sa.sort_by_key(|&(_, child, _)| child);
    sb.sort_by_key(|&(_, child, _)| child);
    sa == sb
}

/// Pre-plan every prototype's exact closure sites so `prepare_parallel` can
/// build the exact DFS worklist before launching parallel checked-region lifting.
fn preplan_closures(ctx: &Context<'_, '_>) -> Option<Vec<Vec<ClosureSite>>> {
    let facts = ctx.facts;
    let chunk = &facts.chunk;
    let mut planned = Vec::with_capacity(chunk.functions.len());
    let mut ambiguous: Vec<(usize, Vec<ClosureSite>)> = Vec::new();
    let mut analysis_ws = analysis::Workspace::default();
    for (id, proto) in chunk.functions.iter().enumerate() {
        let raw = raw_closures(proto)?;
        if raw.is_empty() {
            planned.push(raw);
            continue;
        }
        let gen_sites = lifter_closures(proto)?;
        let direct = proto.debug_locals.is_empty()
            && proto.debug_upvalue_name_indices.is_empty()
            && analysis::fits_direct(proto);
        let reachable = if direct {
            analysis::reachable_closures(ProtoId(id as u32), proto, &mut analysis_ws).ok()
        } else {
            None
        };
        if let Some(reach) = reachable {
            if same_enqueue_order(&reach, &gen_sites) {
                planned.push(reach);
            } else {
                ambiguous.push((id, gen_sites));
                planned.push(reach);
            }
        } else {
            // `route::lower` is guaranteed to refuse this prototype, so `Lifter` runs
            // and visits closures in `gen_sites` order.
            planned.push(gen_sites);
        }
    }
    if !ambiguous.is_empty() {
        // Resolve only prototypes where checked-region and general-CFG closure
        // order differ: keep `reach` if `route::lower` accepts, else `gen_sites`.
        let verdicts = crate::engine::schedule::functions_with_state(
            ambiguous,
            facts.pc_count,
            |&(id, _)| chunk.functions[id].instructions.len(),
            route::Workspace::default,
            |workspace, (_, (id, gen_sites))| {
                let lines = facts.source_lines(id);
                let typed = typed_local_hints_from_bytecode(
                    chunk.functions[id].type_info.as_ref(),
                    &chunk.userdata_type_names,
                );
                let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    route::lower(
                        ctx,
                        workspace,
                        id,
                        &lines,
                        None,
                        ID_STRIDE,
                        &ctx.globals,
                        &typed,
                        None,
                    )
                    .is_ok()
                }))
                .unwrap_or_else(|_| {
                    *workspace = route::Workspace::default();
                    false
                });
                (id, ok, gen_sites)
            },
        );
        for (id, ok, gen_sites) in verdicts {
            if !ok {
                planned[id] = gen_sites;
            }
        }
    }
    Some(planned)
}

pub(super) fn prepare(
    ctx: &Context<'_, '_>,
    report: Option<&mut EngineReport>,
    profile: &Option<ast::telemetry::Context>,
) -> Units {
    let _profile = ast::telemetry::Span::new("DESER_LIFT");
    let _timer = prof::Timer::new(&prof::DESER_LIFT);
    let facts = ctx.facts;
    let can_parallel = ctx.request.settings.engine == Engine::Adaptive
        && facts.pc_count >= crate::PARALLEL_INSTRUCTIONS
        && facts.chunk.functions.len() >= 2
        && rayon::current_num_threads() > 1
        && !(ctx.request.analysis
            && ctx.options.emit_binding_provenance
            && facts.restored.any());
    if can_parallel {
        // Warm lazy shared indices on the driver thread before entering Rayon.
        let _ = ctx.retained_calls();
        if let Some(closures) = preplan_closures(ctx) {
            return prepare_parallel(ctx, report, profile, &closures);
        }
    }
    prepare_serial(ctx, report)
}

fn prepare_parallel(
    ctx: &Context<'_, '_>,
    mut report: Option<&mut EngineReport>,
    profile: &Option<ast::telemetry::Context>,
    proto_closures: &[Vec<ClosureSite>],
) -> Units {
    let facts = ctx.facts;
    let chunk = &facts.chunk;
    let request = ctx.request;
    let options = ctx.options;
    let emit_upvalue_analysis = request.analysis;
    let globals = &ctx.globals;
    let inlined_prototypes = &facts.inlined;
    let held_copies = &facts.contains_copies;
    let lines_known = facts.lines_known;
    let retained_calls = ctx.retained_calls();

    let root_function_id = emit_upvalue_analysis.then(|| format!("root:p{}", chunk.main));
    let root_function = Arc::<Mutex<ast::Function>>::default();
    if let Some(root_function_id) = root_function_id.as_ref() {
        let mut root = root_function.lock();
        root.bytecode_proto_id = Some(chunk.main);
        root.bytecode_function_id = Some(root_function_id.clone());
    }
    let mut stack = vec![(root_function, chunk.main, root_function_id)];
    let mut tasks = Vec::with_capacity(chunk.functions.len().min(128));
    let mut loaded_constants = ast::closure_identity::LoadedConstants::default();
    let mut any_twin = false;

    while let Some((ast_func, func_id, static_function_id)) = stack.pop() {
        ast::reconstruction_search::register_function(Arc::as_ptr(&ast_func) as usize, func_id);
        let sites = &proto_closures[func_id];
        let mut child_functions = Vec::with_capacity(sites.len());
        let mut children_by_pc = Vec::with_capacity(sites.len());
        for &(pc, child_id, constant) in sites {
            let child = Site {
                parent: func_id,
                pc,
                child: child_id,
                constant,
            }
            .instantiate(
                &chunk.functions[child_id],
                &chunk.string_table,
                static_function_id.as_deref(),
            );
            children_by_pc.push((pc, child.0.0.clone()));
            child_functions.push(child);
        }
        children_by_pc.sort_unstable_by_key(|&(pc, _)| pc);

        let needs_twin = inlined_prototypes[func_id]
            && lines_known
            && child_functions.is_empty()
            && !held_copies[func_id];
        let twin = needs_twin.then(|| {
            any_twin = true;
            let twin = Arc::<Mutex<ast::Function>>::default();
            let orig_proto = ast_func.lock().bytecode_proto_id;
            twin.lock().bytecode_proto_id = orig_proto.or(Some(func_id));
            twin
        });
        let twin_identity = if needs_twin && emit_upvalue_analysis && options.emit_binding_provenance
        {
            ast_func.lock().bytecode_function_id.clone()
        } else {
            None
        };

        tasks.push(LiftTask {
            handle: ast_func.clone(),
            primary_handle: None,
            func_id,
            name: static_function_id,
            presentation: false,
            children: children_by_pc,
        });
        if let Some(twin) = twin {
            tasks.push(LiftTask {
                handle: twin,
                primary_handle: Some(ast_func),
                func_id,
                name: twin_identity,
                presentation: true,
                children: Vec::new(),
            });
        }
        enqueue(
            &mut stack,
            child_functions,
            &mut loaded_constants,
            inlined_prototypes,
            retained_calls,
        );
    }

    let twin_globals = any_twin.then(|| {
        std::sync::Arc::new(ast::ChunkGlobals {
            inlined_lines: Vec::new(),
            ..(**globals).clone()
        })
    });

    let results = crate::engine::schedule::functions_with_state(
        tasks,
        facts.pc_count,
        |task| chunk.functions[task.func_id].instructions.len(),
        route::Workspace::default,
        |workspace, (index, task)| {
            let _telemetry = ast::telemetry::enter(
                profile.as_ref().map(|c| c.prototype(task.func_id)),
            );
            let position = index as u64 + 1;
            let func_id = task.func_id;
            let proto = &chunk.functions[func_id];
            let lines = facts.source_lines(func_id);
            let (annotations, hints) = parameter_types_from_bytecode(
                proto.type_info.as_ref(),
                usize::from(proto.num_parameters),
                &chunk.userdata_type_names,
            );
            let has_source_lines = lines.iter().any(Option::is_some);
            let source_lines = if has_source_lines {
                ast::source_lines::SourceLines::of(
                    std::iter::once(proto.line_defined as u32)
                        .chain(lines.iter().copied().flatten()),
                )
            } else {
                ast::source_lines::SourceLines::default()
            };
            let typed_locals = typed_local_hints_from_bytecode(
                proto.type_info.as_ref(),
                &chunk.userdata_type_names,
            );
            let task_globals = if task.presentation {
                twin_globals.as_ref().expect("precomputed twin globals")
            } else {
                globals
            };
            let region = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                route::lower(
                    ctx,
                    workspace,
                    func_id,
                    &lines,
                    task.name.as_deref(),
                    position * ID_STRIDE,
                    task_globals,
                    &typed_locals,
                    Some(&task.children),
                )
            }))
            .unwrap_or_else(|_| {
                ast::telemetry::count("core_panics", 1);
                *workspace = route::Workspace::default();
                Err(Pc(0).issue(Refusal::Unsupported("panic")))
            });
            let outcome = match region {
                Ok(mut output) => {
                    ast::telemetry::count("region_functions", 1);
                    if !task.presentation
                        && (facts.inlined[func_id] || facts.contains_copies[func_id])
                    {
                        ast::rebuild_table_literals::rebuild_compared(
                            &mut output.body,
                            task_globals,
                        );
                    }
                    TaskOutcome::Checked {
                        parameters: output.parameters,
                        body: output.body,
                        orphans: output.orphans,
                        folded_children: output.folded_children,
                        upvalues: output.upvalues,
                        trace: output.trace,
                    }
                }
                Err(issue) => TaskOutcome::General {
                    issue,
                    typed_locals,
                },
            };
            TaskResult {
                task,
                meta: PreparedMeta {
                    annotations,
                    hints,
                    source_lines,
                    has_source_lines,
                },
                outcome,
            }
        },
    );

    let mut lifted = Vec::with_capacity(results.len());
    let mut twins = Vec::new();
    for (index, result) in results.into_iter().enumerate() {
        let position = index as u64 + 1;
        let TaskResult {
            task,
            meta,
            outcome,
        } = result;
        let func_id = task.func_id;
        {
            let mut target = task.handle.lock();
            target.parameter_annotations = meta.annotations;
            target.parameter_name_hints = meta.hints;
            if meta.has_source_lines {
                target.source_lines = meta.source_lines;
            }
        }
        let issue = match &outcome {
            TaskOutcome::Checked { .. } => None,
            TaskOutcome::General { issue, .. } => Some(*issue),
        };
        if !task.presentation
            && let Some(report) = report.as_deref_mut()
        {
            report.record(
                index,
                func_id,
                chunk.functions[func_id].instructions.len(),
                issue,
            );
        }
        let (work, upvalues) = match outcome {
            TaskOutcome::Checked {
                parameters,
                body,
                orphans,
                folded_children,
                upvalues,
                trace,
            } => {
                {
                    let mut target = task.handle.lock();
                    target.parameters = parameters;
                    target.is_variadic = chunk.functions[func_id].is_vararg;
                    target.body = body;
                    target.lowered = true;
                    target.orphans = orphans;
                }
                for child in folded_children {
                    child.lock().named_store_fold = true;
                }
                (Work::Checked(trace), upvalues)
            }
            TaskOutcome::General { typed_locals, .. } => {
                let lines = facts.source_lines(func_id);
                let task_globals = if task.presentation {
                    twin_globals.as_ref().expect("precomputed twin globals")
                } else {
                    globals
                };
                let (work, upvalues, _) = Body {
                    ctx,
                    function: func_id,
                    lines: &lines,
                    typed_locals: &typed_locals,
                    globals: task_globals,
                    presentation: task.presentation,
                }
                .lift_general(task.name, position, Some(&task.children));
                (work, upvalues)
            }
        };
        if let Some(primary) = task.primary_handle {
            twins.push((primary, task.handle.clone(), lifted.len() - 1));
        }
        lifted.push((task.handle, work, upvalues));
    }

    Units {
        lifted,
        twins,
        loaded_constants,
    }
}

fn prepare_serial(ctx: &Context<'_, '_>, mut report: Option<&mut EngineReport>) -> Units {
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
