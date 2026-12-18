//! §2.8 OOP method-colon recovery + `self`.
//!
//! `function T:method(...)` is exact Lua sugar for `function T.method(self, ...)`.
//! On real decompiler output the implicit receiver survives as an ordinary first
//! parameter named `p`/`pN` (never `self`), so the formatter — which only renders
//! colon-form when param[0] is literally named `"self"` (path-1,
//! formatter.rs:1255) or is wholly unused with a matching call site (path-2) —
//! keeps the dot-form for the common OOP idiom `function T.method(p) ... p.field
//! / p:siblingMethod() ...`.
//!
//! This pass detects genuine *method definitions* (an assignment of a closure to
//! `Prefix.name`) whose first parameter is genuinely the receiver, and renames
//! that parameter's [`RcLocal`] to `Some("self")`. Because `RcLocal` identity is
//! id-based (the same `Arc` is shared at every body occurrence) the rename shows
//! everywhere the parameter is used, and the formatter's path-1 then emits
//! `function T:method()` with the body reading `self.field`.
//!
//! Renaming the definition to colon-form is ALWAYS runtime-safe: it only declares
//! the existing first parameter as the implicit `self`. Call sites are rendered
//! from separate AST nodes and are untouched — a dot-call `T.method(obj, x)` and
//! a colon-call `obj:method(x)` both still bind `obj` to `self`; no argument is
//! added or dropped. The gate below exists purely for *fidelity* (don't convert a
//! plain static utility whose first arg merely happens to be indexed), never for
//! correctness.
//!
//! ## Gate (convert iff `base` holds AND at least one receiver signal fires)
//!
//! `base` (all required — B2/B3 are load-bearing: violating them makes the
//! formatter silently emit invalid `function T.method(self, self)` / shadowed
//! `self`):
//!   * **B1** param[0] is never reassigned in the body.
//!   * **B2** no *other* parameter is already named `"self"`.
//!   * **B3** the body mentions no local/global named `"self"`.
//!
//! receiver signals (>= 1 required):
//!   * **sibling_a** param[0] is the receiver of `p0:X(...)` where `X` is a method
//!     defined on the SAME prefix elsewhere in the script (a true
//!     `self:otherMethod()` self-call). Raw `p0:anyMethod()` is BANNED — 55/57 of
//!     its false positives are static utils calling Roblox-API methods like
//!     `npcModel:FindFirstChild`.
//!   * **b** param[0] is the base of an assignment-LHS index (`p0.field = ..` /
//!     `p0[k] = ..`).
//!   * **c** param[0] is the base of an index whose key is an underscore-prefixed
//!     identifier (`p0._private`), read or written.
//!   * **d** the method name occurs anywhere in the script as a colon-call
//!     `<expr>:method(`, UNLESS the same name also appears as a static dot-call
//!     `Prefix.method(arg, ..)` (shaves the `Create`-vs-`TweenService:Create`
//!     collision).
//!
//! A closure field of a table constructor (`return { m = function(p0) ... }`,
//! which the module is still written as when this runs) is a method of that
//! table, its other closure fields the siblings. Props and handler tables also
//! hold closures under string keys, so there only the strong signals count:
//! `sibling_a` and `d`.
//!
//! ## Classes
//!
//! What a definition's own body and the calls do not tell, its class can
//! ([`Class`]): a component's definitions are methods, and so are those of a
//! metatable that use a field its methods or constructor do, or do not use
//! their first parameter although there are methods.

use rustc_hash::{FxHashMap, FxHashSet};

use crate::{Block, Index, LValue, Literal, LocalRw, RValue, RcLocal, Select, Statement, Traverse};

/// Stable id-key for an `RcLocal` (mirrors name_locals::local_ptr): identity is
/// the address of the inner `Arc<Mutex<Local>>`. Two clones of the same local
/// share the `Arc`, so they share this key.
fn local_ptr(local: &RcLocal) -> usize {
    &*local.0 .0 as *const _ as usize
}

/// `true` iff `name` is a valid (non-keyword) Lua identifier. Replicated from
/// the private `Formatter::is_valid_name` so this module does not couple to the
/// formatter.
fn is_valid_name(name: &[u8]) -> bool {
    if name.is_empty() {
        return false;
    }
    if !name
        .iter()
        .enumerate()
        .all(|(i, &c)| (i != 0 && c.is_ascii_digit()) || c.is_ascii_alphabetic() || c == b'_')
    {
        return false;
    }
    const RESERVED_KEYWORDS: &[&str] = &[
        "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in",
        "local", "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
    ];
    let name_str = std::str::from_utf8(name).unwrap_or("");
    !RESERVED_KEYWORDS.contains(&name_str)
}

/// `true` iff `value` is a legal prefix for a named-function definition: a
/// Global, a Local, or an index-chain whose every key is a valid-name string.
/// Replicated from the private `Formatter::is_valid_named_function_prefix`.
fn is_valid_named_function_prefix(value: &RValue) -> bool {
    match value {
        RValue::Global(_) | RValue::Local(_) => true,
        RValue::Index(index) => {
            matches!(
                index.right.as_ref(),
                RValue::Literal(Literal::String(key)) if is_valid_name(key)
            ) && is_valid_named_function_prefix(&index.left)
        }
        _ => false,
    }
}

/// If `name` is a method-definition LHS (`Prefix.method` with a valid name and a
/// valid prefix), return `(prefix, method)`. Mirrors
/// `Formatter::colon_method_target`.
fn method_target(name: &LValue) -> Option<(&RValue, &str)> {
    let LValue::Index(index) = name else {
        return None;
    };
    let RValue::Literal(Literal::String(method)) = index.right.as_ref() else {
        return None;
    };
    if !is_valid_name(method) || !is_valid_named_function_prefix(&index.left) {
        return None;
    }
    Some((&index.left, std::str::from_utf8(method).ok()?))
}

/// Module-level facts gathered in a single pre-scan of the whole body tree.
#[derive(Default)]
struct ScriptScan {
    /// For every method definition in the script: methodName -> the set of
    /// prefixes that define it. Keyed by name (a cheap hashable `String`) because
    /// `RValue` is only `PartialEq` (it carries an `f64`), so prefixes are
    /// compared linearly within the (tiny) per-name bucket. `RValue: PartialEq`
    /// is id-based for locals and structural elsewhere, so prefixes compare
    /// correctly. Used by receiver signal `sibling_a`.
    sibling_defs: FxHashMap<String, Vec<RValue>>,
    /// Every method name called colon-style (`<expr>:method(`) anywhere — signal
    /// `d`.
    colon_call_methods: FxHashSet<Vec<u8>>,
    /// Every method name called as a *static dot-call* (`Prefix.method(arg, ..)`,
    /// i.e. a plain `Call` whose callee is `Index{ .., String(method) }`) — used
    /// to suppress signal `d`.
    static_dot_call_methods: FxHashSet<Vec<u8>>,
    /// `Prefix.method(value, ..)` called on something that is no receiver in
    /// the making: not a parameter (a method passing its `self` on), not an
    /// object `setmetatable` made, not `Prefix` itself. A function called so
    /// is a utility of the table, whatever it stores into its first
    /// parameter (`Module.apply(humanoid, 100)`).
    called_on_others: Vec<(RValue, Vec<u8>)>,
    /// Every parameter and every local `setmetatable` gave its value.
    receivers: FxHashSet<usize>,
    /// The method definitions, each before those in its own body.
    definitions: Vec<Definition>,
    /// Prefixes used as a metatable: `P.__index = P`, `setmetatable(_, P)`.
    metatables: Vec<RValue>,
    /// Prefixes declared as `Base:extend(...)`.
    components: Vec<RValue>,
}

struct Definition {
    owner: Owner,
    method: String,
    function: by_address::ByAddress<triomphe::Arc<parking_lot::Mutex<crate::Function>>>,
}

/// Entry point. Scan the whole tree for module-level facts and method
/// definitions, then convert each genuine definition in place.
pub fn recover_methods(block: &mut Block) {
    let mut scan = ScriptScan::default();
    crate::functions::each_function(block, |function| scan.receivers.extend(function.parameters.iter().map(local_ptr)));
    crate::functions::each_ref(block, |body| {
        body.any_statement(&mut |statement| {
            if let Statement::Assign(assign) = statement {
                for (left, right) in assign.left.iter().zip(&assign.right) {
                    if let (LValue::Local(local), RValue::Call(call) | RValue::Select(Select::Call(call))) = (left, right)
                        && set_metatable(call).is_some()
                    {
                        scan.receivers.insert(local_ptr(local));
                    }
                }
            }
            false
        });
    });
    scan_block(block, true, &mut scan);
    for definition in &scan.definitions {
        try_convert_method(definition, |function, p0| is_receiver(definition, function, p0, &scan));
    }
    for class in Class::of(&scan) {
        for definition in class.definitions(&scan) {
            try_convert_method(definition, |function, p0| class.is_receiver(&definition.method, function, p0));
        }
    }
}

// ---------------------------------------------------------------------------
// Pre-scan (read-only): gather sibling defs + colon/static-dot call method names
// ---------------------------------------------------------------------------

/// `called`: whether the calls here count, as they do but in the closures of
/// an assignment's targets.
fn scan_block(block: &Block, called: bool, scan: &mut ScriptScan) {
    for statement in block.iter() {
        scan_statement(statement, called, scan);
    }
}

fn scan_statement(statement: &Statement, called: bool, scan: &mut ScriptScan) {
    if let Statement::Assign(assign) = statement
        && let ([left], [RValue::Closure(closure)]) = (assign.left.as_slice(), assign.right.as_slice())
        && let Some((prefix, method)) = method_target(left)
    {
        // Method definitions (for sibling_a).
        if called {
            let bucket = scan.sibling_defs.entry(method.to_string()).or_default();
            if !bucket.contains(prefix) {
                bucket.push(prefix.clone());
            }
        }
        scan.define(Owner::Prefix(prefix.clone()), method, closure);
    }
    if let Statement::Assign(assign) = statement
        && let ([left], [right]) = (assign.left.as_slice(), assign.right.as_slice())
    {
        match (left, right) {
            (LValue::Index(index), RValue::Local(_) | RValue::Index(_)) if *index.left == *right
                && matches!(index.right.as_ref(), RValue::Literal(Literal::String(key)) if key == b"__index") => scan.note_metatable(right),
            (LValue::Local(local), RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call))) if call.method == "extend" =>
                scan.components.push(local.clone().into()),
            _ => {}
        }
    }

    // Statement-position colon call: `obj:method(...)`.
    if let Statement::MethodCall(method_call) = statement {
        scan.note_colon_call(method_call, called);
    }

    // Statement-position plain call: `Prefix.method(arg, ..)` (static dot-call).
    // `statement.rvalues()` only yields the call's *children* (callee + args),
    // never the `Call` node itself, so it must be matched here directly.
    if let Statement::Call(call) = statement {
        note_static_dot_call(call, called, scan);
    }

    // Expression-position calls inside this statement (descends into nested
    // closures too — a call there is still "somewhere in the script").
    statement.visit_rvalues(&mut |rvalue| {
        scan_rvalue(rvalue, called, scan);
        true
    });
    if let Statement::Assign(assign) = statement {
        for left in &assign.left {
            left.traverse_rvalues_ref(&mut |value| if let RValue::Closure(closure) = value {
                scan_block(&closure.function.lock().body, false, scan);
            });
        }
    }

    // Recurse into nested blocks.
    for_each_child_block(statement, |child| scan_block(child, called, scan));
}

fn scan_rvalue(rvalue: &RValue, called: bool, scan: &mut ScriptScan) {
    match rvalue {
        RValue::MethodCall(method_call) | RValue::Select(Select::MethodCall(method_call)) => {
            scan.note_colon_call(method_call, called);
        }
        RValue::Call(call) | RValue::Select(Select::Call(call)) => {
            note_static_dot_call(call, called, scan);
        }
        RValue::Table(table) => define_table_methods(table, scan),
        // Descend into a closure body so calls nested inside lambdas are seen.
        RValue::Closure(closure) => scan_block(&closure.function.lock().body, called, scan),
        _ => {}
    }

    rvalue.visit_rvalues(&mut |child| {
        scan_rvalue(child, called, scan);
        true
    });
}

impl ScriptScan {
    fn define(&mut self, owner: Owner, method: &str, closure: &crate::Closure) {
        self.definitions.push(Definition { owner, method: method.to_string(), function: closure.function.clone() });
    }

    fn note_metatable(&mut self, table: &RValue) {
        if is_valid_named_function_prefix(table) && !self.metatables.contains(table) {
            self.metatables.push(table.clone());
        }
    }

    fn note_colon_call(&mut self, call: &crate::MethodCall, called: bool) {
        if called && !self.colon_call_methods.contains(call.method.as_bytes()) {
            self.colon_call_methods.insert(call.method.clone().into());
        }
    }
}

/// Record a static dot-call `Prefix.method(arg, ..)` — a plain `Call` whose
/// callee is `Index{ .., String(method) }` — for signal-`d` suppression.
fn note_static_dot_call(call: &crate::Call, called: bool, scan: &mut ScriptScan) {
    if let Some((_, table)) = set_metatable(call) {
        scan.note_metatable(table);
    }
    if called
        && let RValue::Index(index) = call.value.as_ref()
        && let RValue::Literal(Literal::String(method)) = index.right.as_ref()
        && is_valid_name(method)
    {
        scan.static_dot_call_methods.insert(method.clone());
        let other = match call.arguments.first() {
            Some(RValue::Local(local)) => !scan.receivers.contains(&local_ptr(local)) && *index.left != RValue::Local(local.clone()),
            Some(first) => *first != *index.left,
            None => false,
        };
        if other && !scan.called_on_others.iter().any(|(prefix, name)| name == method && *prefix == *index.left) {
            scan.called_on_others.push(((*index.left).clone(), method.clone()));
        }
    }
}

// ---------------------------------------------------------------------------
// Conversion pass
// ---------------------------------------------------------------------------

/// What a method is defined on: `Prefix.method = function` or a closure field
/// of a table constructor, given the names of its closure fields.
enum Owner {
    Prefix(RValue),
    Fields(std::rc::Rc<FxHashSet<String>>),
}

/// Methods written as closure fields of a table constructor.
fn define_table_methods(table: &crate::Table, scan: &mut ScriptScan) {
    fn field_method<'a>(key: &'a Option<RValue>, value: &RValue) -> Option<&'a str> {
        match (key, value) {
            (Some(RValue::Literal(Literal::String(name))), RValue::Closure(_)) if is_valid_name(name) => {
                std::str::from_utf8(name).ok()
            }
            _ => None,
        }
    }
    let mut siblings = None;
    for (key, value) in &table.0 {
        if let (Some(method), RValue::Closure(closure)) = (field_method(key, value), value) {
            let siblings = siblings.get_or_insert_with(|| std::rc::Rc::new(table.0.iter()
                .filter_map(|(key, value)| field_method(key, value).map(str::to_string)).collect::<FxHashSet<_>>()));
            scan.define(Owner::Fields(siblings.clone()), method, closure);
        }
    }
}

/// The object and the metatable of `setmetatable(object, metatable)`.
fn set_metatable(call: &crate::Call) -> Option<(&RValue, &RValue)> {
    match (call.value.as_ref(), call.arguments.as_slice()) {
        (RValue::Global(global), [object, table]) if global.0 == b"setmetatable" => Some((object, table)),
        _ => None,
    }
}

/// What the code of one class tells about its methods.
struct Class<'a> {
    prefix: &'a RValue,
    component: bool,
    has_methods: bool,
    /// The fields its methods and constructor use on an object.
    fields: FxHashSet<Vec<u8>>,
}

impl<'a> Class<'a> {
    fn of(scan: &'a ScriptScan) -> Vec<Self> {
        let prefixes = scan.components.iter().chain(scan.metatables.iter().filter(|table| !scan.components.contains(table)));
        prefixes.enumerate().map(|(index, prefix)| {
            let mut class = Self { prefix, component: index < scan.components.len(), has_methods: false, fields: FxHashSet::default() };
            for definition in class.definitions(scan) {
                let function = definition.function.lock();
                match function.parameters.first() {
                    Some(receiver) if receiver.0.0.lock().0.as_deref() == Some("self") => {
                        class.has_methods = true;
                        note_fields(&function.body, &|local| local == receiver, &mut class.fields);
                    }
                    _ if is_constructor(&definition.method) => {
                        let mut objects = FxHashSet::default();
                        note_objects(&function.body, &mut objects, &mut class.fields);
                        note_fields(&function.body, &|local| objects.contains(local), &mut class.fields);
                    }
                    _ => {}
                }
            }
            class
        }).collect()
    }

    fn definitions(&self, scan: &'a ScriptScan) -> impl Iterator<Item = &'a Definition> + use<'a> {
        let prefix = self.prefix;
        scan.definitions.iter().filter(move |definition| matches!(&definition.owner, Owner::Prefix(owner) if owner == prefix))
    }

    fn is_receiver(&self, method: &str, function: &crate::Function, p0: &RcLocal) -> bool {
        if method.starts_with("__") || is_constructor(method) {
            return false;
        }
        if self.component {
            return !matches!(method, "getDerivedStateFromProps" | "validateProps");
        }
        // A predicate or a conversion takes any value.
        if ["is", "from"].iter().any(|prefix| method.strip_prefix(prefix)
            .is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_lowercase()))) {
            return false;
        }
        let mut fields = FxHashSet::default();
        note_fields(&function.body, &|local| local == p0, &mut fields);
        fields.iter().any(|field| self.fields.contains(field))
            || self.has_methods && !any_statement(&function.body, &mut |statement| !statement.visit_local_reads(&mut |local| local != p0))
    }
}

fn is_constructor(method: &str) -> bool {
    matches!(method, "new" | "New" | "create" | "Create")
}

/// Whether `test` holds for a statement of `block` or a function created in it.
fn any_statement(block: &Block, test: &mut dyn FnMut(&Statement) -> bool) -> bool {
    block.any_statement(&mut |statement| {
        let mut found = test(statement);
        crate::functions::closures(statement, &mut |closure| found = found || any_statement(&closure.function.lock().body, test));
        found
    })
}

/// The fields used on an `object`.
fn note_fields(block: &Block, object: &dyn Fn(&RcLocal) -> bool, fields: &mut FxHashSet<Vec<u8>>) {
    let mut note = |index: &Index| {
        if let (RValue::Local(local), RValue::Literal(Literal::String(key))) = (index.left.as_ref(), index.right.as_ref())
            && object(local)
        {
            fields.insert(key.clone());
        }
    };
    any_statement(block, &mut |statement| {
        if let Statement::Assign(assign) = statement {
            assign.left.iter().filter_map(LValue::as_index).for_each(&mut note);
        }
        crate::functions::values(statement, &mut |value| if let RValue::Index(index) = value { note(index) });
        false
    });
}

/// The locals given a metatable, and the fields they are made with.
fn note_objects(block: &Block, objects: &mut FxHashSet<RcLocal>, fields: &mut FxHashSet<Vec<u8>>) {
    fn keys(table: &crate::Table) -> impl Iterator<Item = Vec<u8>> + '_ {
        table.0.iter().filter_map(|(key, _)| match key {
            Some(RValue::Literal(Literal::String(key))) => Some(key.clone()),
            _ => None,
        })
    }
    // `local object = {field = ...}`, given its metatable later.
    let mut made_with = FxHashMap::<RcLocal, Vec<Vec<u8>>>::default();
    let note = |value: &RValue, objects: &mut FxHashSet<RcLocal>, fields: &mut FxHashSet<Vec<u8>>,
                    made_with: &FxHashMap<RcLocal, Vec<Vec<u8>>>| match value {
        RValue::Local(local) => {
            objects.insert(local.clone());
            fields.extend(made_with.get(local).into_iter().flatten().cloned());
        }
        RValue::Table(table) => fields.extend(keys(table)),
        _ => {}
    };
    any_statement(block, &mut |statement| {
        if let Statement::Assign(assign) = statement
            && let ([LValue::Local(local)], [RValue::Table(table)]) = (assign.left.as_slice(), assign.right.as_slice())
        {
            made_with.insert(local.clone(), keys(table).collect());
        }
        let mut made = false;
        if let Statement::Call(call) = statement && let Some((object, _)) = set_metatable(call) {
            note(object, objects, fields, &made_with);
        }
        crate::functions::values(statement, &mut |value| {
            if let RValue::Call(call) | RValue::Select(Select::Call(call)) = value && let Some((object, _)) = set_metatable(call) {
                made = true;
                note(object, objects, fields, &made_with);
            }
        });
        if made && let Statement::Assign(assign) = statement && let [LValue::Local(local)] = assign.left.as_slice() {
            objects.insert(local.clone());
        }
        false
    });
}

/// Evaluate the AND-gate for one method definition and, if it passes, rename
/// param[0] to `self`.
fn try_convert_method(definition: &Definition, is_receiver: impl FnOnce(&crate::Function, &RcLocal) -> bool) {
    let function = definition.function.lock();
    let Some(p0) = function.parameters.first() else {
        return;
    };
    // Recorded parameter spelling outranks a receiver-role inference.
    if p0.0.lock().source_name().is_some_and(|name| name != "self") {
        return;
    }

    // Already a `self` receiver (idempotence / pre-existing) — nothing to do.
    if p0.0 .0.lock().0.as_deref() == Some("self") {
        return;
    }

    let p0_key = local_ptr(p0);

    // ---- base gate ----
    // B2: no OTHER parameter is named "self".
    if function
        .parameters
        .iter()
        .skip(1)
        .any(|param| param.0 .0.lock().0.as_deref() == Some("self"))
    {
        return;
    }

    if !is_receiver(&function, p0) {
        return;
    }

    // ---- base gate, the rest ----
    // B3: body mentions no local/global "self".
    if block_mentions_self_name(&function.body) {
        return;
    }
    // B4: no nested closure declaring its own `self` parameter captures/uses
    // `p0`, otherwise renaming `p0` to `self` would be shadowed by that inner
    // `self` parameter (changing upvalue reads of `p0` into inner `self` reads).
    if block_shadows_p0_with_self(&function.body, p0_key) {
        return;
    }
    // B1: param[0] never reassigned in the body.
    if block_writes_local(&function.body, p0_key) {
        return;
    }

    // All gates passed: declare param[0] as `self`. Leave it IN the parameters
    // Vec — the formatter strips index 0 when rendering colon-form; popping it
    // would desync param/arg counts.
    p0.0 .0.lock().0 = Some("self".into());
}

/// Whether a receiver signal fires.
fn is_receiver(Definition { owner, method, .. }: &Definition, function: &crate::Function, p0: &RcLocal, scan: &ScriptScan) -> bool {
    // signal d: method called colon-style anywhere, unless also a static dot-call.
    if scan.colon_call_methods.contains(method.as_bytes()) && !scan.static_dot_call_methods.contains(method.as_bytes()) {
        return true;
    }
    let mut signals = ReceiverSignals::default();
    gather_receiver_signals(&function.body, owner, local_ptr(p0), scan, &mut signals);
    // What it stores into its first parameter says nothing once a call shows
    // that parameter to be something else's.
    let utility = matches!(owner, Owner::Prefix(prefix)
        if scan.called_on_others.iter().any(|(called, name)| name == method.as_bytes() && called == prefix));
    signals.sibling_a || matches!(owner, Owner::Prefix(_)) && !utility && (signals.assign_lhs_index || signals.underscore_field)
}

#[derive(Default)]
struct ReceiverSignals {
    sibling_a: bool,
    assign_lhs_index: bool,
    underscore_field: bool,
}

/// Walk a method body collecting the per-body receiver signals for param[0]
/// (`p0_key`). Descends into nested blocks AND nested closures (a capture of the
/// receiver counts).
fn gather_receiver_signals(
    block: &Block,
    owner: &Owner,
    p0_key: usize,
    scan: &ScriptScan,
    out: &mut ReceiverSignals,
) {
    for statement in block.iter() {
        // signal b: assignment-LHS index whose base is p0 (`p0.field = ..`).
        if let Statement::Assign(assign) = statement {
            for lvalue in &assign.left {
                if let LValue::Index(index) = lvalue {
                    if rvalue_is_local(&index.left, p0_key) {
                        out.assign_lhs_index = true;
                        // signal c: written underscore field.
                        if index_key_is_underscore(index) {
                            out.underscore_field = true;
                        }
                    }
                    // A store's address is read too (`p0:remote(name).OnInvoke = f`).
                    gather_signals_in_rvalue(&index.left, owner, p0_key, scan, out);
                    gather_signals_in_rvalue(&index.right, owner, p0_key, scan, out);
                }
            }
        }

        // Statement-position method call: `p0:X(...)`.
        if let Statement::MethodCall(method_call) = statement {
            check_sibling_call(method_call, owner, p0_key, scan, out);
        }

        // Expression-position signals (reads of `p0._x`, `p0:X(...)`, nested
        // closures capturing p0, etc.).
        statement.visit_rvalues(&mut |rvalue| {
            gather_signals_in_rvalue(rvalue, owner, p0_key, scan, out);
            true
        });

        for_each_child_block(statement, |child| {
            gather_receiver_signals(child, owner, p0_key, scan, out)
        });
    }
}

fn gather_signals_in_rvalue(
    rvalue: &RValue,
    owner: &Owner,
    p0_key: usize,
    scan: &ScriptScan,
    out: &mut ReceiverSignals,
) {
    match rvalue {
        // signal c (read): `p0._private`.
        RValue::Index(index) => {
            if rvalue_is_local(&index.left, p0_key) && index_key_is_underscore(index) {
                out.underscore_field = true;
            }
        }
        // signal a: `p0:X(...)` where X is a sibling method.
        RValue::MethodCall(method_call) | RValue::Select(Select::MethodCall(method_call)) => {
            check_sibling_call(method_call, owner, p0_key, scan, out);
        }
        // Descend into nested closures (capture of the receiver counts).
        RValue::Closure(closure) => {
            gather_receiver_signals(
                &closure.function.lock().body,
                owner,
                p0_key,
                scan,
                out,
            );
        }
        _ => {}
    }

    rvalue.visit_rvalues(&mut |child| {
        gather_signals_in_rvalue(child, owner, p0_key, scan, out);
        true
    });
}

/// signal a: a colon-call whose receiver is p0 AND whose method is defined on the
/// SAME prefix as the current method (a genuine `self:otherMethod()` self-call).
fn check_sibling_call(
    method_call: &crate::MethodCall,
    owner: &Owner,
    p0_key: usize,
    scan: &ScriptScan,
    out: &mut ReceiverSignals,
) {
    let sibling = match owner {
        Owner::Prefix(prefix) => scan
            .sibling_defs
            .get(&method_call.method)
            .is_some_and(|prefixes| prefixes.iter().any(|p| p == prefix)),
        Owner::Fields(fields) => fields.contains(&method_call.method),
    };
    if sibling && rvalue_is_local(&method_call.value, p0_key) {
        out.sibling_a = true;
    }
}

// ---------------------------------------------------------------------------
// Small predicates
// ---------------------------------------------------------------------------

fn rvalue_is_local(rvalue: &RValue, key: usize) -> bool {
    matches!(rvalue, RValue::Local(local) if local_ptr(local) == key)
}

/// `true` iff the index key is an underscore-prefixed identifier (`p0._private`).
fn index_key_is_underscore(index: &Index) -> bool {
    matches!(
        index.right.as_ref(),
        RValue::Literal(Literal::String(key))
            if key.first() == Some(&b'_') && is_valid_name(key)
    )
}

/// `true` iff some statement writes the local identified by `key` (full
/// traversal incl. nested blocks AND nested closures — a write captured in a
/// lambda still disqualifies B1).
fn block_writes_local(block: &Block, key: usize) -> bool {
    block.iter().any(|s| statement_writes_local(s, key))
}

fn statement_writes_local(statement: &Statement, key: usize) -> bool {
    if !statement.visit_local_writes(&mut |w| local_ptr(w) != key)
    {
        return true;
    }
    // Writes nested inside closures captured by this statement.
    if !statement.visit_rvalues(&mut |r| !rvalue_writes_local(r, key))
    {
        return true;
    }
    let mut found = false;
    for_each_child_block(statement, |child| {
        found = found || block_writes_local(child, key);
    });
    found
}

fn rvalue_writes_local(rvalue: &RValue, key: usize) -> bool {
    if let RValue::Closure(closure) = rvalue {
        if block_writes_local(&closure.function.lock().body, key) {
            return true;
        }
    }
    !rvalue.visit_rvalues(&mut |child| !rvalue_writes_local(child, key))
}

/// `true` iff the block mentions any local/global named `"self"` (full traversal
/// incl. nested blocks and closures). Mirrors the semantics of the formatter's
/// private `block_mentions_self_name`.
fn block_mentions_self_name(block: &Block) -> bool {
    block.iter().any(statement_mentions_self_name)
}

fn statement_mentions_self_name(statement: &Statement) -> bool {
    if !statement.visit_local_reads(&mut |local| !local_is_named_self(local))
        || !statement.visit_local_writes(&mut |local| !local_is_named_self(local))
    {
        return true;
    }
    if !statement.visit_rvalues(&mut |value| !rvalue_mentions_self_name(value))
    {
        return true;
    }
    if let Statement::Assign(assign) = statement {
        if assign.left.iter().any(lvalue_mentions_self_name) {
            return true;
        }
    }
    let mut found = false;
    for_each_child_block(statement, |child| {
        found = found || block_mentions_self_name(child);
    });
    found
}

fn lvalue_mentions_self_name(lvalue: &LValue) -> bool {
    match lvalue {
        LValue::Local(local) => local_is_named_self(local),
        LValue::Global(global) => global.0.as_slice() == b"self",
        LValue::Index(index) => {
            rvalue_mentions_self_name(&index.left) || rvalue_mentions_self_name(&index.right)
        }
    }
}

fn rvalue_mentions_self_name(rvalue: &RValue) -> bool {
    match rvalue {
        RValue::Local(local) => local_is_named_self(local),
        RValue::Global(global) => global.0.as_slice() == b"self",
        RValue::Closure(closure) => {
            let function = closure.function.lock();
            // A nested closure that itself declares a `self` parameter shadows the
            // name, so its body's `self` references do not count for the OUTER
            // method (matches Formatter::rvalue_mentions_self_name).
            !function.parameters.iter().any(local_is_named_self)
                && block_mentions_self_name(&function.body)
        }
        _ => !rvalue.visit_rvalues(&mut |value| !rvalue_mentions_self_name(value)),
    }
}

fn local_is_named_self(local: &RcLocal) -> bool {
    local.0 .0.lock().0.as_deref() == Some("self")
}

/// `true` iff `block` (including any nested blocks or closures) reads or writes
/// the local identified by `key`.
fn block_uses_local(block: &Block, key: usize) -> bool {
    block.iter().any(|s| statement_uses_local(s, key))
}

fn statement_uses_local(statement: &Statement, key: usize) -> bool {
    if !statement.visit_local_reads(&mut |r| local_ptr(r) != key)
        || !statement.visit_local_writes(&mut |w| local_ptr(w) != key)
    {
        return true;
    }
    if !statement.visit_rvalues(&mut |r| !rvalue_uses_local(r, key)) {
        return true;
    }
    if let Statement::Assign(assign) = statement {
        if assign.left.iter().any(|lv| lvalue_uses_local(lv, key)) {
            return true;
        }
    }
    let mut found = false;
    for_each_child_block(statement, |child| {
        found = found || block_uses_local(child, key);
    });
    found
}

fn lvalue_uses_local(lvalue: &LValue, key: usize) -> bool {
    match lvalue {
        LValue::Local(local) => local_ptr(local) == key,
        LValue::Global(_) => false,
        LValue::Index(index) => {
            rvalue_uses_local(&index.left, key) || rvalue_uses_local(&index.right, key)
        }
    }
}

fn rvalue_uses_local(rvalue: &RValue, key: usize) -> bool {
    match rvalue {
        RValue::Local(local) => local_ptr(local) == key,
        RValue::Closure(closure) => block_uses_local(&closure.function.lock().body, key),
        _ => !rvalue.visit_rvalues(&mut |child| !rvalue_uses_local(child, key)),
    }
}

/// `true` iff any nested closure inside `block` declares a parameter named
/// `"self"` while referencing `p0_key` inside its body (directly or via deeper
/// closures), which would shadow `p0` if `p0` were renamed to `"self"`.
fn block_shadows_p0_with_self(block: &Block, p0_key: usize) -> bool {
    block.iter().any(|s| statement_shadows_p0_with_self(s, p0_key))
}

fn statement_shadows_p0_with_self(statement: &Statement, p0_key: usize) -> bool {
    if !statement.visit_rvalues(&mut |v| !rvalue_shadows_p0_with_self(v, p0_key)) {
        return true;
    }
    if let Statement::Assign(assign) = statement {
        if assign.left.iter().any(|lv| lvalue_shadows_p0_with_self(lv, p0_key)) {
            return true;
        }
    }
    let mut found = false;
    for_each_child_block(statement, |child| {
        found = found || block_shadows_p0_with_self(child, p0_key);
    });
    found
}

fn lvalue_shadows_p0_with_self(lvalue: &LValue, p0_key: usize) -> bool {
    match lvalue {
        LValue::Index(index) => {
            rvalue_shadows_p0_with_self(&index.left, p0_key)
                || rvalue_shadows_p0_with_self(&index.right, p0_key)
        }
        _ => false,
    }
}

fn rvalue_shadows_p0_with_self(rvalue: &RValue, p0_key: usize) -> bool {
    match rvalue {
        RValue::Closure(closure) => {
            let function = closure.function.lock();
            if function.parameters.iter().any(local_is_named_self) {
                block_uses_local(&function.body, p0_key)
            } else {
                block_shadows_p0_with_self(&function.body, p0_key)
            }
        }
        _ => !rvalue.visit_rvalues(&mut |child| !rvalue_shadows_p0_with_self(child, p0_key)),
    }
}

// ---------------------------------------------------------------------------
// Child-block traversal
// ---------------------------------------------------------------------------

fn for_each_child_block(statement: &Statement, mut f: impl FnMut(&Block)) {
    match statement {
        Statement::If(r#if) => {
            f(&r#if.then_block.lock());
            f(&r#if.else_block.lock());
        }
        Statement::While(r#while) => f(&r#while.block.lock()),
        Statement::Repeat(repeat) => f(&repeat.block.lock()),
        Statement::NumericFor(numeric_for) => f(&numeric_for.block.lock()),
        Statement::GenericFor(generic_for) => f(&generic_for.block.lock()),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Assign, Block, Call, Closure, Function, Global, Index, LValue, Literal, Local, MethodCall,
        RValue, RcLocal, Return, Statement,
    };
    use by_address::ByAddress;
    use parking_lot::Mutex;
    use triomphe::Arc;

    fn local(name: &str) -> RcLocal {
        RcLocal::new(Local::new(Some(name.to_string())))
    }

    fn local_value(local: &RcLocal) -> RValue {
        RValue::Local(local.clone())
    }

    fn global(name: &str) -> RValue {
        RValue::Global(Global(name.as_bytes().to_vec()))
    }

    fn string(value: &str) -> RValue {
        RValue::Literal(Literal::String(value.as_bytes().to_vec()))
    }

    fn number(value: f64) -> RValue {
        RValue::Literal(Literal::Number(value))
    }

    /// `Prefix.method = function(params) body end`
    fn method_assignment(
        prefix: RValue,
        method: &str,
        parameters: Vec<RcLocal>,
        body: Block,
    ) -> Statement {
        let function = Function {
            parameters,
            body,
            ..Default::default()
        };
        Assign::new(
            vec![LValue::Index(Index::new(prefix, string(method)))],
            vec![RValue::Closure(Closure {
                node_origin: Default::default(),
                function: ByAddress(Arc::new(Mutex::new(function))),
                upvalues: Vec::new(),
            })],
        )
        .into()
    }

    fn method_call_stmt(receiver: RValue, method: &str, arguments: Vec<RValue>) -> Statement {
        MethodCall::new(receiver, method.to_string(), arguments).into()
    }

    /// First-parameter name of the method-def assignment at `block[index]`.
    fn first_param_name(block: &Block, index: usize) -> Option<String> {
        let Statement::Assign(assign) = &block.0[index] else {
            panic!("expected assign");
        };
        let RValue::Closure(closure) = &assign.right[0] else {
            panic!("expected closure");
        };
        let function = closure.function.lock();
        let name = function.parameters[0].0 .0.lock().0.clone();
        name
    }

    fn closure(parameters: Vec<RcLocal>, body: Block) -> RValue {
        RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(Function { parameters, body, ..Default::default() }))),
            upvalues: Vec::new(),
        })
    }

    fn first_param(value: &RValue) -> Option<String> {
        let RValue::Closure(closure) = value else { panic!("expected closure") };
        let name = closure.function.lock().parameters[0].0 .0.lock().0.clone();
        name
    }

    // --- conversions ---

    #[test]
    fn converts_table_constructor_fields_by_strong_signals_only() {
        // return { Remote = function(p) end, Connect = function(p) p:Remote() end,
        //          Changed = function(p) p.Value = 1 end }
        let (remote, connect, changed) = (local("p"), local("p"), local("p"));
        let store = Assign::new(vec![LValue::Index(Index::new(local_value(&changed), string("Value")))], vec![number(1.0)]);
        let table = RValue::Table(crate::Table::new(vec![
            (Some(string("Remote")), closure(vec![remote], Block::default())),
            (Some(string("Connect")), closure(vec![connect.clone()], Block(vec![method_call_stmt(local_value(&connect), "Remote", vec![])]))),
            (Some(string("Changed")), closure(vec![changed], Block(vec![store.into()]))),
        ]));
        let mut block = Block(vec![Return::new(vec![table]).into()]);
        recover_methods(&mut block);
        let Statement::Return(ret) = &block.0[0] else { unreachable!() };
        let RValue::Table(table) = &ret.values[0] else { unreachable!() };
        // `Remote` is called with `:` (signal d), `Connect` calls a sibling;
        // a field store alone does not make a props callback a method.
        let names: Vec<_> = table.0.iter().map(|(_, value)| first_param(value)).collect();
        assert_eq!(names, vec![Some("self".into()), Some("self".into()), Some("p".into())]);
    }

    /// `new` makes objects with `kind`; `describe` uses it, `reset` is unused
    /// next to a method, `convert` uses a field no object has.
    #[test]
    fn a_class_tells_its_methods() {
        for class in [true, false] {
            let t = local("T");
            let object = local("object");
            let make = RValue::Call(Call::new(global("setmetatable"), vec![
                crate::Table::new(vec![(Some(string("kind")), number(1.0))]).into(), local_value(&t)]));
            let read = |field: &str| {
                let p = local("p");
                let body = Block(vec![Return::new(vec![Index::new(local_value(&p), string(field)).into()]).into()]);
                (p, body)
            };
            let mut body = vec![method_assignment(local_value(&t), "new", vec![local("p")], Block(vec![
                Assign::new(vec![object.clone().into()], vec![if class { make } else { number(1.0) }]).into(),
                Return::new(vec![object.into()]).into()]))];
            for (name, field) in [("describe", "kind"), ("convert", "other"), ("isKind", "kind")] {
                let (p, read) = read(field);
                body.push(method_assignment(local_value(&t), name, vec![p], read));
            }
            let stored = local("p");
            body.push(method_assignment(local_value(&t), "store", vec![stored.clone()], Block(vec![
                Assign::new(vec![LValue::Index(Index::new(local_value(&stored), string("kind")))], vec![number(2.0)]).into()])));
            body.push(method_assignment(local_value(&t), "reset", vec![local("p")], Block::default()));
            let mut block = Block(body);
            recover_methods(&mut block);
            let methods = (0..block.0.len()).filter(|&index| first_param_name(&block, index).as_deref() == Some("self")).collect::<Vec<_>>();
            assert_eq!(methods, if class { vec![1, 4, 5] } else { vec![4] });
        }
    }

    #[test]
    fn a_component_has_methods() {
        for base in ["extend", "other"] {
            let t = local("T");
            let mut block = Block(vec![
                Assign::new(vec![t.clone().into()], vec![MethodCall::new(global("Component"), base.to_string(), vec![string("T")]).into()]).into(),
                method_assignment(local_value(&t), "render", vec![local("p")], Block::default()),
                method_assignment(local_value(&t), "getDerivedStateFromProps", vec![local("p")], Block::default()),
            ]);
            recover_methods(&mut block);
            assert_eq!(first_param_name(&block, 1).as_deref() == Some("self"), base == "extend");
            assert_eq!(first_param_name(&block, 2).as_deref(), Some("p"));
        }
    }

    #[test]
    fn a_sibling_call_in_a_store_address_is_a_receiver_signal() {
        // function T.Handle(p, f) p:Remote().OnInvoke = f end ; function T.Remote(p) end
        let t = global("T");
        let (p, f, p2) = (local("p"), local("f"), local("p"));
        let address = RValue::MethodCall(MethodCall::new(local_value(&p), "Remote".to_string(), vec![]));
        let store = Assign::new(vec![LValue::Index(Index::new(address, string("OnInvoke")))], vec![local_value(&f)]);
        let mut block = Block(vec![
            method_assignment(t.clone(), "Handle", vec![p, f], Block(vec![store.into()])),
            method_assignment(t, "Remote", vec![p2], Block::default()),
        ]);
        recover_methods(&mut block);
        assert_eq!(first_param_name(&block, 0).as_deref(), Some("self"));
    }

    #[test]
    fn converts_when_sibling_self_call() {
        // function T.Update(p) p:Helper() end ; function T.Helper(p) end
        // p:Helper is a sibling method on T -> signal a.
        let t = global("T");
        let p = local("p");
        let p2 = local("p");
        let block = Block(vec![
            method_assignment(
                t.clone(),
                "Update",
                vec![p.clone()],
                Block(vec![method_call_stmt(local_value(&p), "Helper", vec![])]),
            ),
            method_assignment(t.clone(), "Helper", vec![p2], Block::default()),
        ]);
        let mut block = block;
        recover_methods(&mut block);
        assert_eq!(first_param_name(&block, 0).as_deref(), Some("self"));
    }

    #[test]
    fn converts_when_underscore_field_read() {
        // function T.Get(p) return p._value end -> signal c.
        let t = global("T");
        let p = local("p");
        let block = Block(vec![method_assignment(
            t,
            "Get",
            vec![p.clone()],
            Block(vec![Return::new(vec![RValue::Index(Index::new(
                local_value(&p),
                string("_value"),
            ))])
            .into()]),
        )]);
        let mut block = block;
        recover_methods(&mut block);
        assert_eq!(first_param_name(&block, 0).as_deref(), Some("self"));
    }

    #[test]
    fn converts_when_field_assigned() {
        // function T.Set(p) p.x = 1 end -> signal b.
        let t = global("T");
        let p = local("p");
        let block = Block(vec![method_assignment(
            t,
            "Set",
            vec![p.clone()],
            Block(vec![Assign::new(
                vec![LValue::Index(Index::new(local_value(&p), string("x")))],
                vec![number(1.0)],
            )
            .into()]),
        )]);
        let mut block = block;
        recover_methods(&mut block);
        assert_eq!(first_param_name(&block, 0).as_deref(), Some("self"));
    }

    #[test]
    fn converts_when_method_called_colon_style_elsewhere() {
        // function T.Run(p) ... (no per-body signal) ... and `obj:Run()` somewhere
        // -> signal d. Body only reads a non-underscore field so b/c/a don't fire.
        let t = global("T");
        let p = local("p");
        let obj = local("obj");
        let block = Block(vec![
            method_assignment(
                t,
                "Run",
                vec![p.clone()],
                Block(vec![Return::new(vec![RValue::Index(Index::new(
                    local_value(&p),
                    string("Public"),
                ))])
                .into()]),
            ),
            method_call_stmt(local_value(&obj), "Run", vec![]),
        ]);
        let mut block = block;
        recover_methods(&mut block);
        assert_eq!(first_param_name(&block, 0).as_deref(), Some("self"));
    }

    #[test]
    fn converts_receiver_deref_inside_nested_closure() {
        // function T.Get(p) local f = function() return p._x end end -> signal c
        // fires only by descending into the nested closure.
        let t = global("T");
        let p = local("p");
        let inner = Function {
            parameters: vec![],
            body: Block(vec![Return::new(vec![RValue::Index(Index::new(
                local_value(&p),
                string("_x"),
            ))])
            .into()]),
            ..Default::default()
        };
        let nested_closure = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(inner))),
            upvalues: Vec::new(),
        });
        let f = local("f");
        let block = Block(vec![method_assignment(
            t,
            "Get",
            vec![p.clone()],
            Block(vec![Assign::new(
                vec![LValue::Local(f)],
                vec![nested_closure],
            )
            .into()]),
        )]);
        let mut block = block;
        recover_methods(&mut block);
        assert_eq!(first_param_name(&block, 0).as_deref(), Some("self"));
    }

    // --- correctly kept as dot ---

    #[test]
    fn keeps_dot_when_sibling_name_on_different_prefix() {
        // function T.Update(p) p:Helper() end ; function U.Helper(p) end
        // `Helper` is defined on U, not on p0's own prefix T, so sibling_a must
        // NOT fire — this exercises the load-bearing prefix-equality check in
        // check_sibling_call. "Update" is never colon-called, so signal d is
        // absent too. T.Update must keep dot (first param stays "p").
        let t = global("T");
        let u = global("U");
        let p = local("p");
        let p2 = local("p");
        let mut block = Block(vec![
            method_assignment(
                t,
                "Update",
                vec![p.clone()],
                Block(vec![method_call_stmt(local_value(&p), "Helper", vec![])]),
            ),
            method_assignment(u, "Helper", vec![p2], Block::default()),
        ]);
        recover_methods(&mut block);
        assert_eq!(first_param_name(&block, 0).as_deref(), Some("p"));
    }

    #[test]
    fn keeps_dot_for_static_util_calling_roblox_api() {
        // function Util.Validate(p) p:FindFirstChild("X") end
        // FindFirstChild is NOT a sibling method on Util -> raw colon-call is
        // banned, no other signal -> keep dot.
        let util = global("Util");
        let p = local("p");
        let block = Block(vec![method_assignment(
            util,
            "Validate",
            vec![p.clone()],
            Block(vec![method_call_stmt(
                local_value(&p),
                "FindFirstChild",
                vec![string("X")],
            )]),
        )]);
        let mut block = block;
        recover_methods(&mut block);
        assert_eq!(first_param_name(&block, 0).as_deref(), Some("p"));
    }

    #[test]
    fn keeps_dot_for_public_field_read_only() {
        // function Vec.Mag(p) return p.X end -> only a public (non-underscore)
        // field read, no other signal -> keep dot.
        let vec_ = global("Vec");
        let p = local("p");
        let block = Block(vec![method_assignment(
            vec_,
            "Mag",
            vec![p.clone()],
            Block(vec![Return::new(vec![RValue::Index(Index::new(
                local_value(&p),
                string("X"),
            ))])
            .into()]),
        )]);
        let mut block = block;
        recover_methods(&mut block);
        assert_eq!(first_param_name(&block, 0).as_deref(), Some("p"));
    }

    #[test]
    fn keeps_dot_for_value_only_argument() {
        // function Util.Apply(p) Util.Other(p) end -> p only forwarded as a value.
        let util = global("Util");
        let p = local("p");
        let block = Block(vec![method_assignment(
            util.clone(),
            "Apply",
            vec![p.clone()],
            Block(vec![Call::new(
                RValue::Index(Index::new(util, string("Other"))),
                vec![local_value(&p)],
            )
            .into()]),
        )]);
        let mut block = block;
        recover_methods(&mut block);
        assert_eq!(first_param_name(&block, 0).as_deref(), Some("p"));
    }

    #[test]
    fn keeps_dot_when_param_reassigned() {
        // function T.Get(p) p._x ; p = nil end -> B1 fails even though c fires.
        let t = global("T");
        let p = local("p");
        let block = Block(vec![method_assignment(
            t,
            "Get",
            vec![p.clone()],
            Block(vec![
                Return::new(vec![RValue::Index(Index::new(
                    local_value(&p),
                    string("_x"),
                ))])
                .into(),
                Assign::new(
                    vec![LValue::Local(p.clone())],
                    vec![RValue::Literal(Literal::Nil)],
                )
                .into(),
            ]),
        )]);
        let mut block = block;
        recover_methods(&mut block);
        assert_eq!(first_param_name(&block, 0).as_deref(), Some("p"));
    }

    #[test]
    fn keeps_dot_when_later_param_is_self() {
        // function T.Get(p, self) p._x end -> B2 fails.
        let t = global("T");
        let p = local("p");
        let self_param = local("self");
        let block = Block(vec![method_assignment(
            t,
            "Get",
            vec![p.clone(), self_param],
            Block(vec![Return::new(vec![RValue::Index(Index::new(
                local_value(&p),
                string("_x"),
            ))])
            .into()]),
        )]);
        let mut block = block;
        recover_methods(&mut block);
        assert_eq!(first_param_name(&block, 0).as_deref(), Some("p"));
    }

    #[test]
    fn keeps_dot_when_body_mentions_self() {
        // function T.Get(p) local self = p ; return p._x end -> B3 fails.
        let t = global("T");
        let p = local("p");
        let self_local = local("self");
        let block = Block(vec![method_assignment(
            t,
            "Get",
            vec![p.clone()],
            Block(vec![
                Assign::new(vec![LValue::Local(self_local)], vec![local_value(&p)]).into(),
                Return::new(vec![RValue::Index(Index::new(
                    local_value(&p),
                    string("_x"),
                ))])
                .into(),
            ]),
        )]);
        let mut block = block;
        recover_methods(&mut block);
        assert_eq!(first_param_name(&block, 0).as_deref(), Some("p"));
    }

    #[test]
    fn suppresses_signal_d_when_also_static_dot_call() {
        // function T.Create(p) return p.X end (only public read) and BOTH a
        // colon-call `obj:Create()` and a static dot-call `TweenService.Create(x)`
        // exist -> signal d suppressed, no other signal -> keep dot.
        let t = global("T");
        let p = local("p");
        let obj = local("obj");
        let tween = global("TweenService");
        let block = Block(vec![
            method_assignment(
                t,
                "Create",
                vec![p.clone()],
                Block(vec![Return::new(vec![RValue::Index(Index::new(
                    local_value(&p),
                    string("X"),
                ))])
                .into()]),
            ),
            method_call_stmt(local_value(&obj), "Create", vec![]),
            Call::new(
                RValue::Index(Index::new(tween, string("Create"))),
                vec![number(1.0)],
            )
            .into(),
        ]);
        let mut block = block;
        recover_methods(&mut block);
        assert_eq!(first_param_name(&block, 0).as_deref(), Some("p"));
    }

    #[test]
    fn idempotent() {
        // Running twice yields the same result, and an already-`self` param is
        // left alone.
        let t = global("T");
        let p = local("p");
        let block = Block(vec![method_assignment(
            t,
            "Set",
            vec![p.clone()],
            Block(vec![Assign::new(
                vec![LValue::Index(Index::new(local_value(&p), string("x")))],
                vec![number(1.0)],
            )
            .into()]),
        )]);
        let mut block = block;
        recover_methods(&mut block);
        assert_eq!(first_param_name(&block, 0).as_deref(), Some("self"));
        recover_methods(&mut block);
        assert_eq!(first_param_name(&block, 0).as_deref(), Some("self"));
    }

    #[test]
    fn recurses_into_nested_method_def() {
        // A method defined inside another function's body is still converted.
        let t = global("T");
        let p = local("p");
        let inner_def = method_assignment(
            t,
            "Inner",
            vec![p.clone()],
            Block(vec![Assign::new(
                vec![LValue::Index(Index::new(local_value(&p), string("y")))],
                vec![number(2.0)],
            )
            .into()]),
        );
        let outer_fn = Function {
            parameters: vec![],
            body: Block(vec![inner_def]),
            ..Default::default()
        };
        let outer_closure = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(outer_fn))),
            upvalues: Vec::new(),
        });
        let setup = local("setup");
        let mut block = Block(vec![Assign::new(
            vec![LValue::Local(setup)],
            vec![outer_closure],
        )
        .into()]);
        recover_methods(&mut block);

        // Reach into the nested method def and check its first param.
        let Statement::Assign(outer_assign) = &block.0[0] else {
            panic!("expected outer assign");
        };
        let RValue::Closure(outer) = &outer_assign.right[0] else {
            panic!("expected outer closure");
        };
        let inner_body = &outer.function.lock().body;
        assert_eq!(first_param_name(inner_body, 0).as_deref(), Some("self"));
    }

    #[test]
    fn skips_method_conversion_when_inner_self_shadows_captured_p0() {
        let t = global("T");
        let p0 = local("p0");
        let inner_self = local("self");
        let inner_fn = Function {
            parameters: vec![inner_self],
            body: Block(vec![Assign::new(
                vec![LValue::Index(Index::new(local_value(&p0), string("flag")))],
                vec![RValue::Literal(Literal::Boolean(true))],
            )
            .into()]),
            ..Default::default()
        };
        let inner_closure = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(inner_fn))),
            upvalues: Vec::new(),
        });
        let mut block = Block(vec![method_assignment(
            t,
            "Make",
            vec![p0.clone()],
            Block(vec![
                Assign::new(
                    vec![LValue::Index(Index::new(local_value(&p0), string("x")))],
                    vec![number(1.0)],
                )
                .into(),
                Assign::new(
                    vec![LValue::Index(Index::new(local_value(&p0), string("cb")))],
                    vec![inner_closure],
                )
                .into(),
            ]),
        )]);
        recover_methods(&mut block);
        assert_eq!(
            first_param_name(&block, 0).as_deref(),
            Some("p0"),
            "outer p0 must not be renamed to self when captured inside a closure with its own self param"
        );
    }
}
