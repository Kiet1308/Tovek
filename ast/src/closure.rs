use std::fmt;

use by_address::ByAddress;
use parking_lot::Mutex;
use triomphe::Arc;

use crate::{
    Block, Literal, LocalRw, RcLocal, Reduce, SideEffects, Traverse, Type,
    formatter::Formatter,
    type_system::{Infer, TypeSystem},
};

#[derive(Debug, PartialEq, Clone)]
pub enum Upvalue {
    Copy(RcLocal),
    Ref(RcLocal),
}

#[derive(Default, Debug, PartialEq, Clone)]
pub struct Function {
    /// Index of the Luau bytecode prototype this function was lifted from.
    ///
    /// The same prototype can be instantiated at several closure sites (most
    /// notably after `-O2` inlining), so pointer identity is not sufficient to
    /// recognise equivalent closure constructors. Keeping the prototype id lets
    /// the de-inliner compare those constructors exactly, together with their
    /// capture modes and mapped upvalues. Functions synthesized by AST cleanup
    /// passes deliberately leave this as `None`.
    pub bytecode_proto_id: Option<usize>,
    /// Deterministic static occurrence id inside one immutable analysis artifact.
    ///
    /// Unlike `bytecode_proto_id`, this distinguishes multiple closure sites that
    /// instantiate the same prototype. Synthetic functions leave it as `None`.
    pub bytecode_function_id: Option<String>,
    /// The parent prototype's constant a DUPCLOSURE loaded this closure from.
    /// Every load of one constant yields the same closure object while the
    /// captured values stay rawequal, so copies `-O2` inlining made of one
    /// literal are one object ([`crate::closure_identity`]). `None` for
    /// NEWCLOSURE (a new object each time), synthesized functions, and a
    /// copy whose captures never equal those another copy, run first, filled
    /// the constant with (a new object each time too,
    /// [`crate::closure_identity::LoadedConstants::mark_uncached_copies`]).
    pub closure_constant: Option<usize>,
    /// Immutable bytecode hint: retain the local closure binder through SSA so
    /// the module reconstruction pass can inspect it after child bodies exist.
    /// This is only an inlining refusal, never a semantic equivalence proof.
    pub retain_for_reconstruction: bool,
    /// The SSA inliner proved this closure may move into the one store that
    /// reads its binder, a field or global of the function's own name (`M.F =
    /// F` -> `function M.F`), and left it in place: the statement de-inliner
    /// may still rebuild calls of `F` first. [`crate::fold_function_names`]
    /// makes the move afterwards where `F` gained no other read.
    pub named_store_fold: bool,
    /// Line info shows this prototype's code inside another function: Luau
    /// `-O2` inlined it there. Only then does the SSA inliner leave a
    /// function-name fold to [`crate::fold_function_names`]; an evidence
    /// hint, never a proof.
    pub inlined_by_compiler: bool,
    /// See [`crate::local::BindingRoles::keeps_snapshots`].
    pub keeps_snapshots: bool,
    /// The dead declarations `local f = function ... end` the SSA inliner
    /// kept aside for the de-inliner, of anonymous function literals
    /// capturing nothing that Luau inlined everywhere
    /// ([`crate::deinline::deinline_with_orphans`]). They count as no use.
    pub orphans: Vec<(RcLocal, Closure)>,
    /// The source gave the function the `@native` attribute (the prototype's
    /// `LPF_NATIVE_FUNCTION` flag); printed back before its `function`.
    pub native: bool,
    pub name: Option<String>,
    /// The script reads the names of functions and this one has none: stored,
    /// it prints as `local f = function`, not `local function f`.
    pub unnamed: bool,
    pub parameters: Vec<RcLocal>,
    /// Source-recoverable Luau type annotation per parameter (aligned with
    /// `parameters`, `self` included), rendered from the compiler's bytecode
    /// type information.  `None` when the bytecode records no exact type.
    pub parameter_annotations: Vec<Option<String>>,
    /// Return pack proven from the final body; never inferred from API names.
    pub return_annotation: Option<String>,
    pub source_lines: crate::source_lines::SourceLines,
    /// Naming hint per parameter derived from its bytecode type (for example
    /// `cframe` for a tagged `CFrame`), consulted only when usage-based naming
    /// found nothing better.
    pub parameter_name_hints: Vec<Option<String>>,
    pub is_variadic: bool,
    /// `body` is the one lowered from the function's bytecode: put there
    /// once, whole, and left as it is while other functions are lowered. A
    /// body that is still empty may yet appear; this one will not change.
    pub lowered: bool,
    pub body: Block,
}

#[derive(PartialEq, Clone)]
pub struct Closure {
    pub node_origin: crate::node_origins::Origin,
    pub function: ByAddress<Arc<Mutex<Function>>>,
    pub upvalues: Vec<Upvalue>,
}

/// Mark the functions that shall print without a name ([`Function::unnamed`]),
/// but for one that calls itself: only `local function` is in its own scope.
pub fn keep_functions_unnamed(body: &mut crate::Block) {
    crate::functions::each_function(body, |function| function.unnamed = function.name.is_none());
    crate::functions::each(body, |body, _| {
        body.any_statement(&mut |statement| {
            if let crate::Statement::Assign(assign) = statement
                && assign.prefix
                && let ([crate::LValue::Local(local)], [crate::RValue::Closure(closure)]) = (&assign.left[..], &assign.right[..])
                && closure.upvalues.iter().any(|(Upvalue::Copy(captured) | Upvalue::Ref(captured))| *captured == *local)
            {
                closure.function.lock().unnamed = false;
            }
            false
        });
    });
}

impl Reduce for Closure {
    fn reduce(self) -> crate::RValue {
        self.into()
    }

    fn reduce_condition(self) -> crate::RValue {
        Literal::Boolean(true).into()
    }
}

impl Infer for Closure {
    fn infer<'a: 'b, 'b>(&'a mut self, _system: &mut TypeSystem<'b>) -> Type {
        todo!()
        // let return_values = system.analyze_block(&mut self.body);
        // let parameters = self
        //     .parameters
        //     .iter_mut()
        //     .map(|l| l.infer(system))
        //     .collect_vec();

        // Type::Function(parameters, return_values)
    }
}

impl fmt::Display for Closure {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        Formatter {
            indentation_level: 0,
            indentation_mode: Default::default(),
            output: f,
            colon_method_calls: Default::default(),
            position_query: None,
            closure_observer: None,
            emission_map: None,
            layout_budget: None,
            compact_annotations: false,
            output_plan: Default::default(),
            next_line: None,
        }
        .format_closure(self)
    }
}

impl LocalRw for Closure {
    fn visit_local_reads<'a, F: FnMut(&'a RcLocal) -> bool + ?Sized>(&'a self, visit: &mut F) -> bool {
        self.upvalues.iter().all(|upvalue| match upvalue {
            Upvalue::Copy(local) | Upvalue::Ref(local) => visit(local),
        })
    }

    fn values_read(&self) -> Vec<&RcLocal> {
        crate::local::collect_reads(self)
    }

    fn visit_local_reads_mut<'a, F: FnMut(&'a mut RcLocal) -> bool + ?Sized>(&'a mut self, visit: &mut F) -> bool {
        self.upvalues.iter_mut().all(|upvalue| match upvalue {
            Upvalue::Copy(local) | Upvalue::Ref(local) => visit(local),
        })
    }

    fn values_read_mut(&mut self) -> Vec<&mut RcLocal> {
        crate::local::collect_reads_mut(self)
    }
}

impl SideEffects for Closure {}

impl Traverse for Closure {}

crate::node_origins::semantic_debug!(Closure; function,upvalues);
