#[cfg(test)]
use crate::inline_temps::{collect_closures_in_statement, collect_usage};
use itertools::Either;
use rustc_hash::{FxHashMap, FxHashSet};
use triomphe::Arc;

use crate::{
    inline_temps::{is_movable_single_value, Usage},
    Binary, BinaryOperation, Block, Call, Global, Index, LValue, Literal, Local, LocalRw, MethodCall,
    RValue, RcLocal, Select, Statement, Table, Traverse, UnaryOperation,
};

use crate::name_spelling::{IdentifierCase, sanitize_with_case};

/// Stable identity of a local, based on the address of its backing allocation.
/// Using the address (instead of cloning the `Arc`) avoids inflating the
/// strong count, which `name_one` relies on to detect unused locals.
fn local_ptr(local: &RcLocal) -> usize {
    &*local.0 .0 as *const _ as usize
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum NameRole {
    Noun,
    Description,
    Callable,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct Hint {
    name: String,
    score: u8,
    role: NameRole,
}

/// Score of a name derived only from the parameter's bytecode type.
const TYPE_HINT_SCORE: u8 = 20;

/// Score of a name a local takes from the parameter it is passed to.
const ARGUMENT_HINT_SCORE: u8 = 30;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NameLocalOptions {
    pub dont_reuse_var: bool,
    /// How vector constants will print; naming keeps that global free.
    pub vector_spelling: crate::materialize_vectors::VectorSpelling,
}

/// A name derived from evidence (a field key, a child, a callee's noun):
/// lowerCamelCase, without the private `_` of the token it was read from. It
/// keeps the evidence's word even when that spells a builtin (`type`), so
/// names composed from it read right (`types`, `typeByName`); only the binding
/// that finally takes it reads the alternative (`kind`, see
/// [`crate::name_spelling::binding_spelling`]).
fn sanitize(raw: &str) -> Option<String> {
    sanitize_with_case(crate::name_spelling::strip_private(raw), IdentifierCase::LowerCamel)
}

/// A local that aliases a global (`local type = type`) is spelled exactly as
/// the global it holds, builtins included: the namers' reservations keep it
/// from capturing any read of the global itself.
fn sanitize_global(raw: &str) -> Option<String> {
    sanitize_with_case(raw, IdentifierCase::LowerCamel)
}

/// Roblox service/module locals in source are commonly PascalCase.
fn sanitize_pascal(raw: &str) -> Option<String> {
    sanitize_with_case(raw, IdentifierCase::Pascal)
}

fn sanitize_preserve(raw: &str) -> Option<String> {
    sanitize_with_case(raw, IdentifierCase::Preserve)
}

/// The param name derived from a field-store destination KEY (`obj.Key = param`)
/// or an attribute key (`obj:SetAttribute("Key", param)`) — both are a literal
/// source identifier naming the value written through them, so they share this
/// helper. Strips a leading `_` (private-field convention: `_balance` ->
/// `balance`) and a trailing type/index digit (`BackgroundColor3` ->
/// `backgroundColor`), and refuses keys no more informative than the honest
/// default `p`: a generic-content word, a single letter, or junk that fails
/// `sanitize`. NO singularization — `self.items = p` means `p` *is* the
/// collection, so `items` is the right name.
pub(crate) fn param_name_from_field_key(key: &str) -> Option<String> {
    // Keys that carry no more meaning than `p`. `name`/`text`/`parent`/etc. are
    // deliberately NOT here — a param written to `.Name`/`.Text` is genuinely a
    // name/text, which is more informative than `p`.
    const GENERIC_FIELD_KEYS: &[&str] = &[
        "value", "val", "v", "data", "item", "key", "index", "self", "type", "result", "arg", "n",
    ];
    let sanitized = sanitize_with_case(key.trim_start_matches('_'), IdentifierCase::LowerCamel)?;
    // Strip a trailing type/index digit exactly as `constructor_type_name` does
    // (`BackgroundColor3` -> `backgroundColor`, `Part0` -> `part`): kept, the
    // digit chains into a misleading doubly-numeric `backgroundColor33` once the
    // collision disambiguator appends its own counter. Only strip when a
    // multi-char stem survives, so an all-digit key keeps its sanitized form.
    // `icon_0` -> `icon`, not `icon_`.
    let trimmed = sanitized.trim_end_matches(|c: char| c.is_ascii_digit() || c == '_');
    // `End1` would trim to the keyword `end`: keep its digit then.
    let name = if trimmed.len() >= 2 && !crate::local::reserved_identifier(trimmed) {
        trimmed.to_string()
    } else {
        sanitized
    };
    if name.len() < 2 || GENERIC_FIELD_KEYS.contains(&name.as_str()) {
        return None;
    }
    // A key spelling a builtin (`.Shared`, `.Error`) names its value as any
    // other derived name does: the binding reads the alternative.
    Some(name)
}

/// A stored signal connection, named after its event when the signal is one
/// (`part.Touched:Connect(..)` -> `touchedConnection`,
/// `humanoid:GetPropertyChangedSignal("Health"):Connect(..)` ->
/// `healthChangedConnection`).
fn connection_name(signal: &RValue) -> String {
    let event = match signal {
        RValue::Index(index) => index_key(index).map(str::to_string),
        RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call))
            if matches!(call.method.as_str(), "GetPropertyChangedSignal" | "GetAttributeChangedSignal") =>
        {
            single_string_key(&call.arguments).map(|key| format!("{key}Changed"))
        }
        _ => None,
    };
    event
        .filter(|event| {
            event.starts_with(|c: char| c.is_ascii_alphabetic()) && event.chars().all(|c| c.is_ascii_alphanumeric())
        })
        .and_then(|event| sanitize(&format!("{}Connection", lower_first(&event))))
        .unwrap_or_else(|| "connection".to_string())
}

/// The one string literal among `arguments`, if exactly one.
fn single_string_key(arguments: &[RValue]) -> Option<&str> {
    let mut keys = arguments.iter().filter_map(string_literal);
    let key = keys.next()?;
    keys.next().is_none().then_some(key)
}

/// A string key read as a name: `"EmitDelay"` -> `emitDelay`,
/// `"Transparency_Duration"` -> `transparencyDuration`. Keys that name nothing
/// (`"Value"`) or are not identifiers (`"rbxassetid://1"`) give none.
fn key_name(key: &str) -> Option<String> {
    if !key.starts_with(|c: char| c.is_ascii_alphabetic())
        || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return None;
    }
    let screaming = key.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    let joined: String = if screaming {
        key.to_string()
    } else {
        key.split('_')
            .filter(|part| !part.is_empty())
            .enumerate()
            .map(|(index, part)| if index == 0 { part.to_string() } else { capitalize_first(part) })
            .collect()
    };
    param_name_from_field_key(&joined)
}

/// A name derived from a "base" expression, e.g. the `Instance` in `Instance.new`
/// or the global in `require(...)`.
fn base_name_of(rvalue: &RValue) -> Option<String> {
    match rvalue {
        RValue::Global(global) => std::str::from_utf8(&global.0).ok().and_then(sanitize_global),
        RValue::Index(index) => index_hint(index),
        // require(script.Parent:WaitForChild("Notification")) -> "notification":
        // the module name lives in the trailing :WaitForChild/:FindFirstChild arg.
        RValue::MethodCall(method_call) | RValue::Select(Select::MethodCall(method_call)) => {
            method_call_hint(method_call)
        }
        _ => None,
    }
}

/// The module a `require` path names, spelled as the module is: source
/// binds `require(script.Signal)` to `Signal` and `require(script.nameOf)` to
/// `nameOf` (97% of public requires use the module name verbatim).
fn module_name_of(path: &RValue) -> Option<String> {
    let name = match path {
        RValue::Global(global) => std::str::from_utf8(&global.0).ok()?,
        RValue::Index(index) => match index.right.as_ref() {
            RValue::Literal(Literal::String(key)) => std::str::from_utf8(key).ok()?,
            _ => return None,
        },
        // `require("@pkg/React")`, `require("./Util/init.luau")`.
        RValue::Literal(Literal::String(path)) => {
            let mut parts = std::str::from_utf8(path).ok()?.rsplit('/')
                .map(|part| part.strip_suffix(".luau").or_else(|| part.strip_suffix(".lua")).unwrap_or(part));
            let name = parts.find(|part| *part != "init")?.trim_start_matches('@');
            if name.contains('-') {
                return script_module_hint(name);
            }
            return name.starts_with(|c: char| c.is_ascii_alphabetic()).then(|| sanitize_preserve(name))?;
        }
        RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call))
            if call.method.starts_with("FindFirst") || call.method.starts_with("WaitFor") =>
        {
            match call.arguments.first() {
                Some(RValue::Literal(Literal::String(arg))) => std::str::from_utf8(arg).ok()?,
                _ => return None,
            }
        }
        _ => return None,
    };
    sanitize_preserve(name)
}

/// Whether `value` reads a private field (`self._light`, also behind a
/// default: `self._light or fallback`) whose key spells `name` without its
/// `_`: the field's own spelling is then the binding's fallback when `name`
/// is taken (`crate::local::BindingRoles::private_stem`).
fn reads_private_field(value: &RValue, name: &str) -> bool {
    let value = match value {
        RValue::Binary(binary) if binary.operation == BinaryOperation::Or => &*binary.left,
        value => value,
    };
    let RValue::Index(index) = value else { return false };
    index_key(index).is_some_and(|key| {
        crate::name_spelling::strip_private(key).len() < key.len() && sanitize(key).as_deref() == Some(name)
    })
}

fn index_hint(index: &Index) -> Option<String> {
    if let RValue::Literal(Literal::String(key)) = &*index.right {
        let key = std::str::from_utf8(key).ok()?;
        // `local create = vector.create`: a bare constructor verb names its library too.
        if let (RValue::Global(library), "create" | "new") = (&*index.left, key)
            && let Ok(library) = std::str::from_utf8(&library.0)
        {
            return sanitize(&format!("{key}{}", capitalize_first(library)));
        }
        return sanitize(key);
    }
    None
}

fn call_hint(call: &Call) -> Option<String> {
    call_hint_of(&call.value, &call.arguments)
}

/// `call_hint` for a call of `callee`, which may stand in for the local alias
/// actually called (`assignment_hint`).
fn call_hint_of(callee: &RValue, arguments: &[RValue]) -> Option<String> {
    // require(script.Foo) -> "Foo"; require(script.Parent) -> "parentModule"
    // (the value is a module, not the parent Instance); require(<local>) ->
    // "module" (the path carries no name, the value is still a module).
    if let RValue::Global(global) = callee
        && global.0.as_slice() == b"require"
        && arguments.len() == 1
    {
        return match module_name_of(&arguments[0]) {
            Some(name) if name.eq_ignore_ascii_case("parent") => Some("parentModule".to_string()),
            Some(name) => Some(name),
            None => Some("module".to_string()),
        };
    }
    // A loader names what it loads: `load("Maid")`, `import("package:Promise")`.
    if let [RValue::Literal(Literal::String(path))] = arguments
        && loader(callee)
        && let Some(name) = std::str::from_utf8(path).ok().and_then(loaded_name)
    {
        return Some(name);
    }
    // A curried class factory (`scope:New("Frame") { ... }`) is still the class.
    if let RValue::MethodCall(inner) = callee
        && inner.method == "New"
        && let Some(RValue::Literal(Literal::String(arg))) = inner.arguments.first()
    {
        return std::str::from_utf8(arg).ok().and_then(sanitize);
    }
    // Fusion's `peek` is usually bound to a local (`local peek = Fusion.peek`);
    // it reads a state as transparently as the global does below.
    if let RValue::Local(local) = callee
        && arguments.len() == 1
        && local.0 .0.lock().0.as_deref() == Some("peek")
    {
        return rvalue_hint(&arguments[0]);
    }
    if let Some((namespace, member)) = static_callee_of(callee) {
        let argument_count = arguments.len();
        // A single-argument numeric/string/state transform is transparent for
        // naming: `math.floor(x.Y)` is still `y`, `peek(state.Key)` is `key`.
        if argument_count == 1
            && matches!(
                (namespace, member),
                (None, "peek")
                    | (Some("math"), "floor" | "ceil" | "round" | "abs" | "sqrt" | "rad" | "deg" | "sign")
                    | (Some("string"), "lower" | "upper")
                    | (Some("table"), "freeze")
            )
            && let Some(name) = rvalue_hint(&arguments[0])
        {
            return Some(name);
        }
        match (namespace, member) {
            (None, "typeof" | "type") if argument_count == 1 => {
                return Some("typeName".to_string());
            }
            (None, "getmetatable") => return Some("metatable".to_string()),
            // The value checked.
            (None, "assert") => return arguments.first().and_then(rvalue_hint),
            (Some("coroutine"), "running" | "create" | "wrap")
            | (Some("task"), "spawn" | "defer" | "delay") => return Some("thread".to_string()),
            (Some("table"), "find") => return Some("index".to_string()),
            // Kept within bounds, a value is still what it was (`shapePartial`
            // of `math.clamp(props.ShapePartial or 0, 0, 1)`).
            (Some("math"), "clamp") if argument_count == 3 => return arguments.first().and_then(rvalue_hint),
            (Some("debug"), "traceback") => return Some("traceback".to_string()),
            (Some("vector"), "create") => return Some("vector".to_string()),
            (Some("string"), "format") => return Some("formatted".to_string()),
            (Some("string"), "split") => return Some("parts".to_string()),
            (Some("buffer"), "create") => return Some("buf".to_string()),
            // Fusion scoping helpers always yield a scope.
            (_, "scoped" | "innerScope" | "deriveScope") => return Some("scope".to_string()),
            // A keyed getter reads the value stored under its key
            // (`config.get(instance, "EmitDelay", 0)` -> `emitDelay`).
            (Some(_), "get" | "Get") => {
                if let Some(name) = single_string_key(arguments).and_then(key_name) {
                    return Some(name);
                }
            }
            _ => {}
        }
        // A transform verb names its product (`utils.merge(a, b)` -> `merged`,
        // `table.clone(t)` -> `clone`). Library namespaces whose members are
        // plain operations (`math.max`) carry no such verb and fall through.
        if !matches!(namespace, Some("math" | "string" | "os" | "bit32" | "utf8" | "coroutine"))
            && let Some(result) = verb_result_name(member)
        {
            return Some(result.to_string());
        }
    }
    // A numeric/string coercion is transparent for naming: the wrapped value
    // names the local. `tonumber(afkConfig.PlaceId)` -> "placeId",
    // `tostring(inst:GetAttribute("OwnerId"))` -> "ownerId". Only a single
    // argument is recursed (a 2-arg `tonumber(v, 16)` base-conversion carries no
    // name and is left alone); a bare local/literal arg yields None. The local's
    // OWN RHS is a Call (this `tonumber(..)`), which is non-movable, so naming the
    // result is sound regardless of what the inner hint resolves to (it may be a
    // field/method name, or a Global name for `tonumber(SomeGlobal)`).
    if let RValue::Global(global) = callee
        && matches!(global.0.as_slice(), b"tonumber" | b"tostring")
        && arguments.len() == 1
    {
        return rvalue_hint(&arguments[0]);
    }
    // A bare time read is an instantaneous sample. The whole-tree usage pass
    // upgrades it to `lastTime` when it is later used as the subtraction base in
    // `os.clock() - local`; keeping the RHS-only fallback as `now` avoids calling
    // every unrelated clock sample a persistent timestamp.
    // The offset form (`os.clock() + delay`) is a `Binary` RHS that never reaches
    // `call_hint`, so it correctly stays unnamed (source names those
    // `deadline`/`elapsed`).
    if arguments.is_empty() && Clock::callee(callee).is_some() {
        return Some("now".to_string());
    }
    // Constructor-style calls read as their type:
    //   Instance.new("Part") -> "part" ; Color3.new(...) / Color3.fromRGB(...) -> "color"
    if let RValue::Index(index) = callee
        && let RValue::Literal(Literal::String(method)) = &*index.right
    {
        let method = method.as_slice();
        if method == b"new" {
            if let Some(RValue::Literal(Literal::String(arg))) = arguments.first()
                && let Some(name) = std::str::from_utf8(arg).ok().and_then(sanitize)
            {
                return Some(name);
            }
            return constructor_type_name(&index.left);
        }
        // Alternate constructors (`Color3.fromRGB`, `Vector3.fromAxis`, ...) name
        // the local after the constructor type exactly as `.new` does. Their
        // arguments are scalars, so only the type-name fallback applies.
        if matches!(
            method,
            b"fromRGB" | b"fromHSV" | b"fromHex" | b"fromName" | b"fromAxis"
        ) || method.starts_with(b"from")
            || method.starts_with(b"From")
            || matches!(method, b"Angles" | b"lookAt" | b"lookAlong")
        {
            return constructor_type_name(&index.left);
        }
    }
    None
}

/// The names of what loads a module by its name.
const LOADERS: &[&str] = &[
    "load", "Load", "import", "Import", "include", "loadModule", "LoadModule", "getModule", "GetModule",
    "requireModule", "loadLibrary", "LoadLibrary", "getController", "GetController", "getService",
];

/// Whether a callee is named as what loads a module by its name.
fn loader(callee: &RValue) -> bool {
    match callee {
        RValue::Global(global) => std::str::from_utf8(&global.0).is_ok_and(|name| LOADERS.contains(&name)),
        RValue::Index(index) => index_key(index).is_some_and(|name| LOADERS.contains(&name)),
        RValue::Local(local) => local.0 .0.lock().0.as_deref().is_some_and(|name| LOADERS.contains(&name)),
        _ => false,
    }
}

/// The last part of what a loader was asked for, spelled as it is:
/// `"package:Promise"` -> `Promise`, `"Shared/Util"` -> `Util`.
fn loaded_name(path: &str) -> Option<String> {
    let name = path.rsplit([':', '/', '.', '\\']).next()?;
    (name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .then(|| sanitize_preserve(name))?
}

fn instance_constructor_hint(rvalue: &RValue) -> Option<String> {
    let (RValue::Call(call) | RValue::Select(Select::Call(call))) = rvalue else {
        return None;
    };
    let RValue::Index(callee) = &*call.value else {
        return None;
    };
    if global_name(&callee.left) != Some("Instance") || index_key(callee) != Some("new") {
        return None;
    }
    call.arguments
        .first()
        .and_then(string_literal)
        .and_then(sanitize)
}

fn is_instance_compatible_placeholder(rvalue: &RValue) -> bool {
    matches!(rvalue, RValue::Literal(Literal::Nil))
}

/// Whether `name`, the hint of `value`, is only the type a constructor call
/// builds (`Vector2.new(x, y)` -> `vector2`), not a name it was given
/// (`Instance.new("Part")` -> `part`).
fn is_constructor_type_name(value: &RValue, name: &str) -> bool {
    if let RValue::Call(call) | RValue::Select(Select::Call(call)) = value
        && let RValue::Index(index) = &*call.value
    {
        constructor_type_name(&index.left).as_deref() == Some(name)
    } else {
        false
    }
}

fn constructor_type_name(receiver: &RValue) -> Option<String> {
    // Vector dimensions distinguish types. Numeric stems already use `_2`
    // for collisions, so vector3 never becomes the misleading vector32.
    if matches!(global_name(receiver), Some("Vector2" | "Vector3")) {
        return base_name_of(receiver);
    }
    // `CFrame` lowercases to the conventional `cframe`, not `cFrame` (matches
    // the bytecode-type hint so the two never produce a `cFrame`/`cframe2` pair).
    if global_name(receiver) == Some("CFrame") {
        return Some("cframe".to_string());
    }
    let base = base_name_of(receiver)?;
    let trimmed = base.trim_end_matches(|c: char| c.is_ascii_digit());
    Some(if trimmed.is_empty() {
        base
    } else {
        trimmed.to_string()
    })
}

/// The descriptive stem of a boolean-predicate function name: `isGraphicsDisabled`
/// -> `GraphicsDisabled`, `hasOwner` -> `Owner`. Returns `None` unless the name
/// starts with a recognised predicate verb (`is`/`has`) *immediately followed by an
/// uppercase letter*, so non-predicates like `island`/`hasher`/`issue` and the bare
/// verbs `is`/`has` are left alone. The remainder is returned with its original case
/// for the caller to `sanitize` into lowerCamel (§2.7 Layer A). Only `is`/`has` are
/// recognised: they strip to a noun/adjective that reads as a boolean
/// (`graphicsDisabled`), whereas `can`/`should`/`will` would strip to an imperative
/// verb (`canEdit` -> `edit`) that reads worse than the default `v`, and have zero
/// corpus sites anyway.
fn strip_predicate_prefix(name: &str) -> Option<&str> {
    const PREDICATE_PREFIXES: &[&str] = &["is", "has"];
    for prefix in PREDICATE_PREFIXES {
        if let Some(rest) = name.strip_prefix(prefix)
            && rest.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        {
            return Some(rest);
        }
    }
    None
}

/// The one local every `return` of a function body gives (`return roots`),
/// its nested functions aside; `None` where a return gives anything else.
fn only_returned_local(body: &Block) -> Option<RcLocal> {
    fn visit(block: &Block, found: &mut Option<RcLocal>) -> bool {
        block.0.iter().all(|statement| {
            let own = match statement {
                Statement::Return(ret) => match ret.values.as_slice() {
                    [RValue::Local(local)] => match found {
                        Some(other) => other == local,
                        None => {
                            *found = Some(local.clone());
                            true
                        }
                    },
                    _ => false,
                },
                _ => true,
            };
            own && match statement {
                Statement::If(branch) => visit(&branch.then_block.lock(), found) && visit(&branch.else_block.lock(), found),
                Statement::While(node) => visit(&node.block.lock(), found),
                Statement::Repeat(node) => visit(&node.block.lock(), found),
                Statement::NumericFor(node) => visit(&node.block.lock(), found),
                Statement::GenericFor(node) => visit(&node.block.lock(), found),
                _ => true,
            }
        })
    }
    let mut found = None;
    visit(body, &mut found).then_some(found).flatten()
}

/// The descriptive subject of a factory/getter function name: `getOwnPlot` ->
/// `OwnPlot`, `createButton` -> `Button`, `normalizeContentId` -> `ContentId`.
/// Returns `None` unless the name starts with an allow-listed verb *immediately
/// followed by an uppercase letter*, so non-verbs (`getter`, `island`) and bare
/// verbs (`get`) are left alone. The remainder keeps its original case for the
/// caller to `sanitize` into lowerCamel.
///
/// A compound factory verb (`getOrCreate`/`findOrCreate`/...) is stripped as a
/// *whole phrase* — `getOrCreateFXPart` -> `fXPart`, NOT `orCreateFXPart` (a
/// garbage identifier). The allow-list is deliberately small and ground-truth
/// verified: only verbs that strip to a noun reading as the produced value are
/// included. Notably `summarize` is excluded (`summarizeStatus` -> `status`
/// inverts a summary-of-status into a status), as are weak/ambiguous verbs
/// (`process`, `apply`, `use`, `handle`, `update`).
///
/// A stripped remainder whose leading PascalCase word is a preposition or
/// conjunction is REFUSED (`cloneFromNode` -> `FromNode` -> *refused*, keeps `v`;
/// `cloneAndPosition` -> `AndPosition` -> *refused*): such a name reads as a
/// qualifier ("from node", "and position"), not as the produced value, so it is
/// worse than the generic `vN`. Catches the verb+preposition+noun shape the
/// compound `getOr…`/`findOr…` rule does not.
pub(crate) fn strip_verb_prefix(name: &str) -> Option<&str> {
    // Accept a stripped remainder only if it is a noun-like PascalCase word — it
    // must be uppercase-led AND not begin with a connective word.
    fn noun_like(rest: &str) -> Option<&str> {
        if rest.chars().next().is_some_and(|c| c.is_ascii_uppercase())
            && !starts_with_connective(rest)
        {
            Some(rest)
        } else {
            None
        }
    }
    // Compound factory verbs first: strip the leading `getOr`/`findOr` AND the
    // following factory verb (`Create`/`Make`/...) so only the noun survives.
    // `getOrCreate` (no trailing noun) -> refused (the noun-tail check fails).
    const COMPOUND: &[&str] = &["getOr", "findOr", "getAnd", "findAnd"];
    const SECOND_VERBS: &[&str] = &["Create", "Make", "Build", "Get", "Find", "Spawn"];
    for compound in COMPOUND {
        if let Some(rest) = name.strip_prefix(compound)
            && rest.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        {
            for verb in SECOND_VERBS {
                if let Some(tail) = rest.strip_prefix(verb) {
                    return noun_like(tail);
                }
            }
            return noun_like(rest);
        }
    }
    const VERBS: &[&str] = &[
        "get",
        "find",
        "create",
        "clone",
        "resolve",
        "ensure",
        "build",
        "make",
        "normalize",
    ];
    // No verb has an uppercase letter: one ends where the first is.
    let (verb, rest) = name.split_at(name.find(|c: char| c.is_ascii_uppercase())?);
    if VERBS.contains(&verb) {
        return noun_like(rest);
    }
    None
}

/// Whether a PascalCase remainder begins with a preposition/conjunction word
/// (`FromNode` -> yes via `From`; `AndPosition` -> yes via `And`). Only the
/// *whole* leading word counts, so genuine nouns that merely start with those
/// letters are unaffected (`Information` != `In`, `Output` != `Out`,
/// `Inventory` != `In`). Used to refuse verb-strips that would read as a
/// qualifier instead of the produced value.
fn starts_with_connective(rest: &str) -> bool {
    const CONNECTIVES: &[&str] = &[
        "and", "or", "from", "to", "with", "by", "of", "in", "for", "on", "into", "out", "off",
        "via", "at", "as", "the", "a",
    ];
    let mut chars = rest.chars();
    let mut word = String::new();
    if let Some(first) = chars.next() {
        word.push(first.to_ascii_lowercase());
    }
    for c in chars {
        if c.is_ascii_uppercase() {
            break;
        }
        word.push(c);
    }
    CONNECTIVES.contains(&word.as_str())
}

fn method_call_hint(method_call: &MethodCall) -> Option<String> {
    let method = method_call.method.as_str();
    // Lookups carrying the name as a string argument:
    // obj:GetService("Players"), obj:FindFirstChild("Humanoid"), obj:WaitForChild("Remote")
    // `Roact.Component:extend("Button")` declares the component `Button`.
    if matches!(method, "GetService" | "extend")
        && let Some(RValue::Literal(Literal::String(arg))) = method_call.arguments.first()
    {
        return std::str::from_utf8(arg).ok().and_then(sanitize_pascal);
    }
    if (method.starts_with("FindFirst") || method.starts_with("WaitFor"))
        && let Some(RValue::Literal(Literal::String(arg))) = method_call.arguments.first()
    {
        return std::str::from_utf8(arg).ok().and_then(sanitize);
    }
    // The ATTRIBUTE KEY names the local (`inst:GetAttribute("OwnerId")` ->
    // "ownerId"), not the generic "attribute" the `Get`-prefix rule below would
    // otherwise yield. Must precede the `Get`-prefix strip. A dynamic-key
    // `:GetAttribute(var)` has no string literal, so it falls through to the
    // generic getter rule (-> "attribute"), unchanged.
    if method == "GetAttribute"
        && let Some(RValue::Literal(Literal::String(arg))) = method_call.arguments.first()
    {
        return std::str::from_utf8(arg).ok().and_then(sanitize);
    }
    // Result-of-method idioms with a fixed, near-universal source name. A stored
    // signal connection reads as `connection`, a played animation as `track`, a
    // cloned instance as `clone`. (Distinct from the existing event-callback
    // PARAM naming, which names the closure's arguments, not this result local.)
    match method {
        "Connect" | "Once" | "ConnectParallel" | "connect" => return Some(connection_name(&method_call.value)),
        "LoadAnimation" => return Some("track".to_string()),
        "Clone" => return Some("clone".to_string()),
        // A `:Raycast(...)` result is a `RaycastResult` regardless of the receiver
        // (Workspace/WorldRoot), so the type-accurate name is unconditional. Source
        // commonly names it `result`; `raycastResult` is the unambiguous, never-
        // misleading form (it *is* a RaycastResult) and avoids colliding with the
        // generic `result` minted by the pcall-tuple / loop-fill hints.
        "Raycast" => return Some("raycastResult".to_string()),
        _ => {}
    }
    // A class test says what its subject is: `part:IsA("BasePart")` -> `isBasePart`.
    if method == "IsA"
        && let Some(class) = method_call.arguments.first().and_then(string_literal)
        && let Some(class) = sanitize_pascal(class)
    {
        return Some(format!("is{class}"));
    }
    // A cleanup container gives back what it was given
    // (`trove:Add(Instance.new("Part"))` -> `part`).
    if matches!(method, "Add" | "add" | "give" | "Give")
        && let Some(given) = method_call.arguments.first()
    {
        return rvalue_hint(given);
    }
    // `player.CharacterAdded:Wait()` yields what was added.
    if method == "Wait"
        && method_call.arguments.is_empty()
        && let RValue::Index(signal) = &*method_call.value
        && let Some(added) = index_key(signal).and_then(|key| key.strip_suffix("Added"))
        && !added.is_empty()
    {
        return sanitize(added);
    }
    if matches!(method, "format" | "Format") {
        return Some("formatted".to_string());
    }
    if matches!(method, "split" | "Split") {
        return Some("parts".to_string());
    }
    // A keyed getter reads the value stored under its key
    // (`cache:Get("Coins")` -> `coins`).
    if matches!(method, "Get" | "get")
        && let Some(name) = single_string_key(&method_call.arguments).and_then(key_name)
    {
        return Some(name);
    }
    // A lookup by one literal name gives what bears it
    // (`replion:WaitReplion("Data")` -> `data`, `store:GetAsync("Coins")` -> `coins`).
    if ["Get", "Wait", "Find", "Load", "Fetch", "Require"].iter().any(|verb| method.starts_with(verb))
        && let [RValue::Literal(Literal::String(key))] = method_call.arguments.as_slice()
        // Looked up by the name `"Data"`, it is the data: a word that says
        // little of a field says what was asked for here.
        && let Some(name) = std::str::from_utf8(key).ok()
            .and_then(|key| key_name(key).or_else(|| (key == "Data" || key == "data").then(|| "data".to_string())))
    {
        return Some(name);
    }
    // Getter-style methods: obj:GetChildren() -> "children", obj:GetMouse() -> "mouse"
    if let Some(rest) = method.strip_prefix("Get")
        && !rest.is_empty()
    {
        return sanitize(rest);
    }
    // A class-name factory (`scope:New("Frame")`, Fusion's `New`) names its
    // result after the class exactly as `Instance.new("Frame")` does.
    if method == "New"
        && let Some(RValue::Literal(Literal::String(arg))) = method_call.arguments.first()
    {
        return std::str::from_utf8(arg).ok().and_then(sanitize);
    }
    // A relation lookup keyed by a literal source identifier
    // (`state:KeyOf(t, "InputType")`, `t:PropertyOf(x, "Size")`) is named after
    // that identifier, like `GetAttribute("Key")`.
    if (method.ends_with("Of") || method.ends_with("By"))
        && method.len() > 2
        && let Some(key) = first_string_argument(&method_call.arguments)
    {
        return sanitize(key);
    }
    // A case fold is transparent for naming: `name:lower()` is still the name.
    if matches!(method, "lower" | "upper") && method_call.arguments.is_empty() {
        return rvalue_hint(&method_call.value);
    }
    None
}

/// The instance-lookup `MethodCall` at the heart of a nil-guarded lookup, looking
/// through both the `and` guard and a trailing `... or default`:
///   `X and X:FindFirstChild("Name")`              -> the `:FindFirstChild` call
///   `X and X:FindFirstChild("Name") or default`   -> same
///   `X:FindFirstChild("Name") or fallback`        -> same (bare primary)
///
/// Luau emits these short-circuit forms pervasively: the `and` only nil-guards
/// `X`, and the local stores the *lookup result*, so it deserves the same name a
/// bare `X:FindFirstChild("Name")` gets. `and` names from its right operand (the
/// guarded access); `or` names from its left operand (the primary), never the
/// fallback. Returns `None` for anything that isn't such a lookup. Both naming
/// layers route through this one function so they can never drift apart.
fn binary_lookup_method_call(binary: &Binary) -> Option<&MethodCall> {
    match binary.operation {
        BinaryOperation::And => match &*binary.right {
            RValue::MethodCall(method_call) | RValue::Select(Select::MethodCall(method_call)) => {
                Some(method_call)
            }
            _ => None,
        },
        BinaryOperation::Or => match &*binary.left {
            RValue::Binary(inner) => binary_lookup_method_call(inner),
            RValue::MethodCall(method_call) | RValue::Select(Select::MethodCall(method_call)) => {
                Some(method_call)
            }
            _ => None,
        },
        _ => None,
    }
}

/// A dynamic child-name lookup cannot recover the concrete source name, but its
/// assigned result is still unambiguously a child Instance. Kept outside
/// [`rvalue_hint`] for two reasons: path expressions passed to `require` yield a
/// module export, not the child itself; and the generic `child` hypernym must use
/// a lower score than concrete body evidence such as `result:IsA("BasePart")`.
fn dynamic_child_lookup_rvalue_hint(rvalue: &RValue) -> Option<String> {
    fn lookup(rvalue: &RValue) -> Option<&MethodCall> {
        match rvalue {
            RValue::MethodCall(method_call) | RValue::Select(Select::MethodCall(method_call)) => {
                Some(method_call)
            }
            // `receiver and receiver:FindFirstChild(name)` only nil-guards the
            // receiver; the yielded truthy value is still the lookup result.
            RValue::Binary(binary) if binary.operation == BinaryOperation::And => {
                lookup(&binary.right)
            }
            // An `or nil` tail preserves the child-or-nil domain. Any other
            // fallback may change the value's type and must not inherit `child`.
            RValue::Binary(binary)
                if binary.operation == BinaryOperation::Or
                    && matches!(&*binary.right, RValue::Literal(Literal::Nil)) =>
            {
                lookup(&binary.left)
            }
            _ => None,
        }
    }

    let method_call = lookup(rvalue)?;
    (CHILD_LOOKUP_METHODS.contains(&method_call.method.as_str())
        && !method_call.arguments.is_empty()
        && method_call.arguments.first().and_then(string_literal).is_none())
    .then(|| "child".to_string())
}

/// Name a local after the operand its short-circuit expression *yields*: `A or B`
/// evaluates to its LEFT (primary) operand when truthy, `A and B` to its RIGHT
/// (guarded) operand. The chosen operand is named through the general
/// [`rvalue_hint`], so a field-access primary names uniformly
/// (`localPlayer.Character or localPlayer.CharacterAdded:Wait()` -> `character`),
/// a global names after the global, and a nested short-circuit chain recurses —
/// while the nil-guard `inst and inst:FindFirstChild("X")` keeps the method-call
/// name it always had (`rvalue_hint` routes the `MethodCall` operand through
/// `method_call_hint`, a strict superset of the old method-call-only behaviour).
///
/// `binary_lookup_method_call` above is intentionally kept: it is still used by
/// `guarded_lookup_qualified_hint`, which needs the `&MethodCall` itself to
/// parent-qualify a generic child lookup. Recursion terminates because each step
/// descends into a strictly smaller `Box<RValue>` subtree of a finite AST.
fn binary_value_hint(binary: &Binary) -> Option<String> {
    match binary.operation {
        // `attributes["Icon" .. level] or attributes.Icon`: an entry looked
        // up by a computed key says nothing, what stands in for it does.
        BinaryOperation::Or => rvalue_hint(&binary.left).or_else(||
            matches!(&*binary.left, RValue::Index(index) if !matches!(&*index.right, RValue::Literal(_)))
                .then(|| rvalue_hint(&binary.right)).flatten()),
        BinaryOperation::And => rvalue_hint(&binary.right),
        // The difference of two positions is the offset between them.
        BinaryOperation::Sub => {
            let position = |value: &RValue| rvalue_hint(value).is_some_and(|name| {
                let name = name.to_ascii_lowercase();
                name == "pos" || name.ends_with("position")
            });
            (position(&binary.left) && position(&binary.right)).then(|| "offset".to_string())
        }
        // A CFrame times a vector is a point, times anything else a CFrame.
        BinaryOperation::Mul if is_cframe(&binary.left) => Some(
            if matches!(&*binary.right, RValue::Call(call) | RValue::Select(Select::Call(call))
                if matches!(&*call.value, RValue::Index(index) if global_name(&index.left) == Some("Vector3")))
            { "position" } else { "cframe" }.to_string()),
        // `direction == Enum.FillDirection.Horizontal` -> `isHorizontal`,
        // `state == "Dead"` -> `isDead`: the test says which one it is. An
        // item too short to say much takes its kind along
        // (`Enum.KeyCode.A` -> `isKeyCodeA`).
        BinaryOperation::Equal => {
            let (kind, item) = match &*binary.right {
                RValue::Index(item) => match &*item.left {
                    RValue::Index(kind) if global_name(&kind.left) == Some("Enum") => (index_key(kind), index_key(item)?),
                    _ => return None,
                },
                RValue::Literal(Literal::String(text)) if !matches!(&*binary.left, RValue::Literal(_)) =>
                    (None, std::str::from_utf8(text).ok().filter(|text| text.len() >= 3)?),
                _ => return None,
            };
            if !item.starts_with(|c: char| c.is_ascii_alphabetic())
                || !item.chars().all(|c| c.is_ascii_alphanumeric())
                || item.len() > 24
            {
                return None;
            }
            let item = sanitize_pascal(item)?;
            Some(match kind.filter(|_| item.len() < 3).and_then(sanitize_pascal) {
                Some(kind) => format!("is{kind}{item}"),
                None => format!("is{item}"),
            })
        }
        _ => None,
    }
}

/// Whether a value reads as a CFrame: a `.CFrame` field, a `CFrame`
/// constructor or `:GetPivot()`.
fn is_cframe(value: &RValue) -> bool {
    match value {
        RValue::Index(index) => index_key(index) == Some("CFrame"),
        RValue::Call(call) | RValue::Select(Select::Call(call)) =>
            matches!(&*call.value, RValue::Index(index) if global_name(&index.left) == Some("CFrame")),
        RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) => call.method == "GetPivot",
        _ => false,
    }
}

/// The descriptive key of a boolean test's subject: a field access names after its
/// last key (`X.HideBaseParts` -> `HideBaseParts`), an attribute read after its
/// literal name (`X:GetAttribute("IsPlanted")` -> `IsPlanted`). Restricted to these
/// two shapes — a bare local / computed index `X[expr]` / arbitrary call carries no
/// reliable name.
fn boolean_subject_key(rvalue: &RValue) -> Option<&str> {
    match rvalue {
        RValue::Index(index) => index_key(index),
        RValue::MethodCall(method_call) | RValue::Select(Select::MethodCall(method_call))
            if method_call.method == "GetAttribute" =>
        {
            method_call.arguments.first().and_then(string_literal)
        }
        _ => None,
    }
}

fn bool_literal(rvalue: &RValue) -> Option<bool> {
    if let RValue::Literal(Literal::Boolean(b)) = rvalue {
        Some(*b)
    } else {
        None
    }
}

/// Name a local bound to a boolean field/attribute test (§2.7 Layer B):
/// `local v = X.Field == true` -> `field`, `local v = inst:GetAttribute("Planted")
/// == true` -> `planted`. A leading `_` (private marker) is dropped so `_isOpen`
/// reads as `isOpen`; the attribute key is NOT stem-stripped, so `IsPlanted` ->
/// `isPlanted` matches source.
///
/// Two soundness constraints, both essential to avoid a misleading name:
/// - The other operand must be a *boolean literal*, so `X.Field ~= nil` is excluded
///   by construction — its value is a boolean, not the field (source calls
///   `Parent ~= nil` `hadParent`, never `parent`).
/// - Only *positive-polarity* tests are named — `X == true` and `X ~= false`, where
///   the result tracks the field's truthiness. A negated test (`X == false`,
///   `X ~= true`) yields the OPPOSITE boolean, so naming after the field misleads
///   (source calls `IsFavorite ~= true` `newState`, not `isFavorite`).
fn boolean_compare_hint(rvalue: &RValue) -> Option<String> {
    let RValue::Binary(binary) = rvalue else {
        return None;
    };
    // `positive` is true for `==` (result == field-truthiness) and false for `~=`.
    let positive = match binary.operation {
        BinaryOperation::Equal => true,
        BinaryOperation::NotEqual => false,
        _ => return None,
    };
    // Exactly one operand must be a boolean literal; name after the other. (Corpus
    // always has the literal on the right; the left case is handled defensively.)
    let (subject, literal) = match (bool_literal(&binary.left), bool_literal(&binary.right)) {
        (None, Some(b)) => (&*binary.left, b),
        (Some(b), None) => (&*binary.right, b),
        _ => return None,
    };
    // Name only when the result equals the field's truthiness: `== true` / `~= false`.
    if positive != literal {
        return None;
    }
    sanitize(boolean_subject_key(subject)?.trim_start_matches('_'))
}

/// Lookup child names that carry little information on their own and, when several
/// siblings look one up, collide into `client`/`client2`. These get qualified with
/// the receiver's name (`plantedSeeds` + `Client` -> `plantedSeedsClient`). Kept
/// small and structural on purpose: a specific child (`PlantedSeeds`, `Humanoid`)
/// is informative alone and must stay bare.
fn is_generic_lookup_child(name: &str) -> bool {
    matches!(
        name,
        "client"
            | "server"
            | "main"
            | "frame"
            | "container"
            | "holder"
            | "wrapper"
            | "object"
            | "model"
            | "folder"
            | "root"
            | "gui"
            | "ui"
    )
}

/// A generated default name (`v`, `p`, `v2`, `p3`, ...). A receiver named only by
/// such a default is no better than the bare child, so qualification is refused.
fn is_default_name(name: &str) -> bool {
    let stem = name.trim_end_matches(|c: char| c.is_ascii_digit());
    stem == "v" || stem == "p"
}

fn is_generic_semantic_name(name: &str) -> bool {
    is_default_name(name)
        || matches!(
            name,
            "_" | "i" | "j" | "k" | "n" | "x" | "y" | "fn" | "key" | "value" | "values" | "item" | "result"
        )
}

fn is_constant_identifier(name: &str) -> bool {
    let mut has_letter = false;
    !name.is_empty()
        && name.chars().all(|character| {
            has_letter |= character.is_ascii_uppercase();
            character.is_ascii_uppercase() || character.is_ascii_digit() || character == '_'
        })
        && has_letter
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
        None => String::new(),
    }
}

/// Whether `parent` already ends with `child` (case-insensitive), so qualifying
/// would only stutter — `clientModel` + `Model` -> `clientModelModel`, or the
/// degenerate `client` + `Client`. In that case the bare child name is kept.
fn name_ends_with_word(parent: &str, child: &str) -> bool {
    parent
        .to_ascii_lowercase()
        .ends_with(&child.to_ascii_lowercase())
}

/// Best-effort meaningful name for the value assigned to a local.
/// Score of the lowest-tier fallback that names a stored call result after
/// the callee's own noun-like name (`state:Computed(...)` -> `computed`).
const METHOD_NOUN_SCORE: u8 = 24;

/// The static callee of a call: `(None, "require")` for a global function,
/// `(Some("math"), "floor")` for a library function on a global namespace,
/// `(Some(""), "merge")` for a member of a non-global table (`utils.merge`).
/// A local or computed callee yields `None`.
/// Fusion's `use`/`peek`, spelled `use2`, `peek3`, ... in a nested scope.
pub(crate) fn is_state_reader(name: &str) -> bool {
    matches!(name.trim_end_matches(|c: char| c.is_ascii_digit()), "use" | "peek")
}

/// The value read from a state object named `state`: `textState` -> `text`,
/// `deviceScale` -> `currentDeviceScale`. A generic state name (`value`,
/// `computed`) says nothing about its value.
pub(crate) fn state_value_name(state: &str) -> Option<String> {
    let base = crate::name_spelling::strip_private(state.trim_end_matches(|c: char| c.is_ascii_digit()));
    if is_default_name(state)
        || is_generic_semantic_name(base)
        || matches!(base, "computed" | "fallback" | "output" | "object" | "child" | "length" | "update" | "state" | "scope")
    {
        return None;
    }
    if let Some(stem) = base.strip_suffix("State")
        && !stem.is_empty()
    {
        return sanitize(stem);
    }
    // A state already named for its current value (`currentServerTime`)
    // reads as the quantity itself, never `currentCurrentServerTime`.
    match base.strip_prefix("current") {
        Some(rest) if rest.starts_with(|c: char| c.is_ascii_uppercase()) => sanitize(rest),
        _ => sanitize(&format!("current{}", capitalize_first(base))),
    }
}

/// The callee a `local floor = math.floor` / `local innerScope =
/// Fusion.innerScope` / `local require = require` declaration binds, rebuilt
/// so a call through the alias reads as a call of the member itself. A local
/// namespace reads as an unknown one, as in `static_callee`.
fn alias_callee(value: &RValue) -> Option<RValue> {
    match value {
        RValue::Global(global) => Some(RValue::Global(Global::new(global.0.clone()))),
        RValue::Index(index) => {
            let key = index_key(index)?;
            let namespace = match &*index.left {
                RValue::Global(namespace) => namespace.0.clone(),
                // A member of a local, or of what a call gives
                // (`require(path).load`): known by its name alone.
                _ => Vec::new(),
            };
            let key = RValue::Literal(Literal::String(key.as_bytes().to_vec()));
            Some(RValue::Index(Index::new(RValue::Global(Global::new(namespace)), key)))
        }
        _ => None,
    }
}

fn static_callee(call: &Call) -> Option<(Option<&str>, &str)> {
    static_callee_of(&call.value)
}

fn static_callee_of(callee: &RValue) -> Option<(Option<&str>, &str)> {
    match callee {
        RValue::Global(global) => std::str::from_utf8(&global.0).ok().map(|name| (None, name)),
        RValue::Index(index) => {
            let member = index_key(index)?;
            let namespace = match &*index.left {
                RValue::Global(namespace) => std::str::from_utf8(&namespace.0).ok()?,
                _ => "",
            };
            Some((Some(namespace), member))
        }
        _ => None,
    }
}

/// What a function named like a type builds: `FrameClock` -> `frameClock`.
/// A leading verb or a trailing `New`/`Of` is dropped as for a camelCase
/// callee (`GetState` -> `state`, `PropertyOf` -> `property`). Only a
/// PascalCase name with a lowercase letter, so `PI`-style constants say
/// nothing.
pub(crate) fn type_call_name(callee: &str) -> Option<String> {
    if !callee.starts_with(|c: char| c.is_ascii_uppercase()) || !callee.contains(|c: char| c.is_ascii_lowercase()) {
        return None;
    }
    let lowered = lower_first(callee);
    let noun = strip_verb_prefix(&lowered).or_else(|| strip_predicate_prefix(&lowered)).unwrap_or(&lowered);
    let noun = ["New", "Of"]
        .iter()
        .find_map(|suffix| noun.strip_suffix(suffix).filter(|rest| rest.len() > 1))
        .unwrap_or(noun);
    sanitize(noun)
}

/// Lowercase-first copy of an identifier (`NextNumber` -> `nextNumber`).
fn lower_first(name: &str) -> String {
    let mut name = name.to_string();
    if let Some(first) = name.get_mut(..1) {
        first.make_ascii_lowercase();
    }
    name
}

/// A transform verb whose call RESULT reads as a fixed noun: the past
/// participle for a value-producing transform (`merge(a, b)` -> `merged`,
/// `table.freeze(t)` -> `frozen`), the verb itself when it already names the
/// product (`clone`, `copy`, `hash`, `sum`). Case-insensitive on the first
/// letter so `:Lerp(...)` and `lerp(...)` agree. Only verbs whose participle
/// unambiguously denotes the produced value are listed.
fn verb_result_name(name: &str) -> Option<&'static str> {
    Some(match lower_first(name).as_str() {
        "merge" | "deepMerge" | "shallowMerge" => "merged",
        "clone" | "deepClone" | "shallowClone" => "clone",
        "copy" | "deepCopy" | "shallowCopy" => "copy",
        "sort" => "sorted",
        "filter" => "filtered",
        "map" => "mapped",
        "parse" => "parsed",
        "format" => "formatted",
        "load" => "loaded",
        "fetch" => "fetched",
        "split" => "parts",
        "join" | "concat" => "joined",
        "trim" => "trimmed",
        "round" => "rounded",
        "clamp" => "clamped",
        "lerp" => "lerped",
        "freeze" => "frozen",
        "reverse" => "reversed",
        "shuffle" => "shuffled",
        "flatten" => "flattened",
        "encode" => "encoded",
        "decode" => "decoded",
        "serialize" => "serialized",
        "deserialize" => "deserialized",
        "compress" => "compressed",
        "decompress" => "decompressed",
        "normalize" => "normalized",
        "resolve" => "resolved",
        "instantiate" => "instance",
        "wrap" => "wrapped",
        "unwrap" => "unwrapped",
        "hash" => "hash",
        "compute" => "computed",
        "calculate" => "calculated",
        "sum" => "sum",
        "count" => "count",
        "measure" => "measured",
        "sample" => "sample",
        "convert" => "converted",
        "scale" => "scaled",
        "rotate" => "rotated",
        "translate" => "translated",
        "transform" => "transformed",
        "interpolate" => "interpolated",
        "smooth" => "smoothed",
        "snap" => "snapped",
        "mix" => "mixed",
        "blend" => "blended",
        "invert" => "inverted",
        "escape" => "escaped",
        "unescape" => "unescaped",
        "pad" => "padded",
        "combine" => "combined",
        "reduce" => "reduced",
        "aggregate" => "aggregated",
        "extend" => "extended",
        "choose" => "chosen",
        "tween" => "tween",
        "spring" => "spring",
        "diff" => "diff",
        _ => return None,
    })
}

/// Bare action verbs (and string-library verbs) whose stored result must NOT
/// be named after them: `x:Fire()` does not produce "a fire", `t:Add(v)` not
/// "an add". Compared against the lowercase-first form of the method name.
fn is_action_verb(name: &str) -> bool {
    const VERBS: &[&str] = &[
        "invoke", "fire", "destroy", "set", "add", "remove", "update", "apply", "play", "stop",
        "pause", "resume", "wait", "connect", "disconnect", "clear", "reset", "save", "send",
        "emit", "register", "unregister", "bind", "unbind", "call", "run", "start", "init",
        "initialize", "push", "pop", "insert", "append", "prepend", "attach", "detach", "move",
        "show", "hide", "toggle", "enable", "disable", "cancel", "kick", "ban", "teleport",
        "print", "warn", "log", "sub", "gsub", "gmatch", "find", "rep", "byte", "len", "get",
        "put", "delete", "dispose", "cleanup", "clean", "close", "open", "notify", "dispatch",
        "trigger", "listen", "subscribe", "unsubscribe", "mount", "unmount", "refresh", "reload",
        "flush", "tick", "step", "advance", "execute", "exec", "perform", "do", "process",
        "handle", "on", "once", "await", "yield", "suspend", "throw", "raise", "error",
        "assert", "check", "verify", "test", "ensure", "require", "use", "try", "catch",
        "finally", "then", "defer", "delay", "schedule", "queue", "enqueue", "dequeue",
        "publish", "broadcast", "replicate", "sync", "animate", "change", "modify", "mutate",
        "configure", "setup", "install", "uninstall", "write", "read", "seek", "scan", "walk",
        "visit", "iterate", "loop", "repeat", "retry", "abort", "exit", "quit", "kill", "spawn",
        "respawn", "restore", "backup", "store", "focus", "blur", "select", "deselect",
        "highlight", "draw", "paint", "erase", "validate", "sanitize", "bump", "increment",
        "decrement", "accumulate", "watch", "observe", "poll", "ping", "post", "patch",
        "make", "create", "build", "new", "destruct", "construct", "release", "acquire",
        "lock", "unlock", "grant", "revoke", "give", "take", "drop", "pick", "equip",
        "unequip", "cast", "reject", "fulfill", "finish", "complete", "begin", "end", "peek",
        "seed", "activate", "deactivate", "trace", "debug", "prepare", "compose", "invalidate",
        "mark", "unmark", "tag", "untag", "swap", "exchange", "replace", "assign", "reconcile",
        "render", "draw", "consume", "produce", "emit", "collect", "gather", "dump", "seek",
    ];
    static SET: std::sync::LazyLock<FxHashSet<&str>> = std::sync::LazyLock::new(|| VERBS.iter().copied().collect());
    SET.contains(name)
}

/// Verb prefixes stripped from a method name before its noun fallback
/// (`NextNumber` -> `number`, `ToObjectSpace` -> `objectSpace`,
/// `RequestData` -> `data`); the remainder must be a noun-like PascalCase
/// word exactly as in [`strip_verb_prefix`].
fn strip_method_verb_prefix(name: &str) -> Option<&str> {
    const VERBS: &[&str] = &[
        "next", "to", "compute", "calculate", "load", "fetch", "read", "parse", "render",
        "spawn", "generate", "request", "query", "select", "pick", "choose", "derive",
        "extract", "collect", "gather", "lookup", "search", "detect", "determine", "evaluate",
        "measure", "sample", "allocate", "register", "compose", "new", "open", "acquire",
        "obtain", "retrieve", "wrap", "as",
    ];
    // No verb has an uppercase letter: one ends where the first is.
    let (verb, rest) = name.split_at(name.find(|c: char| c.is_ascii_uppercase())?);
    (VERBS.contains(&verb) && !starts_with_connective(rest)).then_some(rest)
}

// Query qualifiers describe how a result is found, not the result itself:
// `PlayerFromCharacter` -> `Player`, `PartOnRayWithIgnoreList` -> `Part`.
// Apply only to weak get/find result hints, with whole PascalCase word
// boundaries. Strong getter/key hints and recorded identifiers are untouched.
fn query_result_noun(name: &str) -> &str {
    for (index, character) in name.char_indices().skip(1) {
        if !character.is_ascii_uppercase() { continue; }
        for qualifier in ["From", "With", "By", "On"] {
            // A location alone is useful (`ClosestPointOnPath`). Only
            // discard `On` when the query also spells out a `With` filter.
            if qualifier == "On" && !name[index..].match_indices("With").any(|(offset, _)|
                name[index + offset + 4..].chars().next().is_some_and(|c| c.is_ascii_uppercase()))
            { continue; }
            if let Some(tail) = name[index..].strip_prefix(qualifier)
                && tail.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                && index >= 3
            {
                return &name[..index];
            }
        }
    }
    name
}

/// What a call of a helper named `callee` gives back, read off its leading
/// verb: `loadTrack` -> `track`, `getOwnPlot` -> `ownPlot`, `findItemByName`
/// -> `item`. `None` without such a verb: a helper name that is itself a verb
/// (`fade`) names an action, not its result.
pub(crate) fn helper_result_noun(callee: &str) -> Option<String> {
    let lowered = lower_first(crate::name_spelling::strip_private(callee));
    let rest = strip_verb_prefix(&lowered).or_else(|| strip_method_verb_prefix(&lowered))?;
    let noun = if lowered.starts_with("get") || lowered.starts_with("find") { query_result_noun(rest) } else { rest };
    // An acronym left alone (`toCF` -> `CF`) would read as a constant.
    if noun.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()) {
        return sanitize(&noun.to_ascii_lowercase());
    }
    sanitize(noun)
}

/// Lowest-tier fallback: a stored method/function result reads as the callee's
/// own name when that name is noun-like — `state:Computed(fn)` -> `computed`,
/// `rng:NextNumber(a, b)` -> `number`, `p:Length(x)` -> `length`,
/// `v:IsValid(x)` -> `valid`, `cf:ToObjectSpace(o)` -> `objectSpace`. Verb-led
/// names are stripped to their subject, transform verbs yield their result
/// participle, and bare action verbs are refused (their result is not "an
/// invoke"). Names starting with a connective (`andThen`, `OrElse`) are
/// refused too. The caller applies this only to a call RHS (non-movable, so
/// naming never suppresses an inline) and only when nothing better exists.
fn callee_noun_hint(name: &str) -> Option<String> {
    // A private member (`self:_getLogStats()`) names its result as the public
    // one would.
    let name = crate::name_spelling::strip_private(name);
    if name.is_empty() {
        return None;
    }
    if let Some(rest) = strip_predicate_prefix(name) {
        return sanitize(rest);
    }
    let lowered = lower_first(name);
    if let Some(rest) =
        strip_verb_prefix(&lowered).or_else(|| strip_method_verb_prefix(&lowered))
    {
        let noun = if lowered.starts_with("get") || lowered.starts_with("find") {
            query_result_noun(rest)
        } else { rest };
        return sanitize(noun);
    }
    if let Some(result) = verb_result_name(name) {
        return Some(result.to_string());
    }
    // `InvokeSelf`/`fireAll`: the leading camel word is the verb.
    let leading_word: String = lowered
        .chars()
        .take_while(|c| !c.is_ascii_uppercase())
        .collect();
    if is_action_verb(&lowered)
        || is_action_verb(&leading_word)
        || starts_with_connective(name)
        || name.len() < 3
    {
        return None;
    }
    // A trailing `Of`/`By` names a relation, not the value (`KeyOf` with a
    // literal argument is handled by `method_call_hint`; a bare `ChildOf`
    // reads as the noun `child`).
    let trimmed = name
        .strip_suffix("Of")
        .or_else(|| name.strip_suffix("By"))
        .unwrap_or(name);
    if trimmed.is_empty() {
        return None;
    }
    sanitize(trimmed)
}

/// The first string literal among a call's arguments, looking one level into
/// a single-string table (`{ "DisplayName" }`).
fn first_string_argument(arguments: &[RValue]) -> Option<&str> {
    arguments.iter().find_map(|argument| match argument {
        RValue::Literal(Literal::String(_)) => string_literal(argument),
        RValue::Table(table) if table.0.len() == 1 => {
            let (key, value) = &table.0[0];
            key.is_none().then(|| string_literal(value)).flatten()
        }
        _ => None,
    })
}

pub(crate) fn rvalue_hint(rvalue: &RValue) -> Option<String> {
    match rvalue {
        RValue::Index(index) => index_hint(index),
        RValue::Call(call) | RValue::Select(Select::Call(call)) => call_hint(call),
        RValue::MethodCall(method_call) | RValue::Select(Select::MethodCall(method_call)) => {
            method_call_hint(method_call)
        }
        RValue::Global(global) => std::str::from_utf8(&global.0).ok().and_then(sanitize_global),
        // A short-circuit value expression is named after the operand it yields:
        // `A or B` -> A (primary), `A and B` -> B (guarded). So the nil-guard
        // `folder and folder:FindFirstChild("Client")` is named after its lookup,
        // and `localPlayer.Character or localPlayer.CharacterAdded:Wait()` after
        // its primary field (`character`).
        RValue::Binary(binary) => binary_value_hint(binary),
        // Luau bytecode keeps a debug name for each function (e.g. the name a
        // `local function isGroundHit` was defined with). The lifter stores it in
        // `Function::name`; prefer it so a closure-valued local reads as its real
        // name instead of a generic `fn`. Falls back to `fn` when absent
        // (anonymous closures) or unusable.
        RValue::Closure(closure) => closure
            .function
            .lock()
            .name
            .as_deref()
            .and_then(sanitize)
            .or_else(|| Some("fn".to_string())),
        _ => None,
    }
}

fn assignment_hint(rvalue: &RValue, aliases: &FxHashMap<usize, RValue>) -> Option<String> {
    rvalue_hint(rvalue).or_else(|| {
        let (RValue::Call(call) | RValue::Select(Select::Call(call))) = rvalue else { return None; };
        let RValue::Local(local) = &*call.value else { return None; };
        call_hint_of(aliases.get(&local_ptr(local))?, &call.arguments)
    })
}

// A transform result such as `serialized` describes a value; it does not
// identify the noun a collection contains. Keep that distinction through local
// hints and collection consensus, rather than banning suffixes on source names.
fn rvalue_name_role(value: &RValue, name: &str, depth: usize) -> NameRole {
    if depth >= 32 { return NameRole::Description; }
    let (member, arguments) = match value {
        RValue::Call(call) | RValue::Select(Select::Call(call)) =>
            (static_callee(call).map(|(_, member)| member), call.arguments.as_slice()),
        RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) =>
            (Some(call.method.as_str()), call.arguments.as_slice()),
        RValue::Closure(_) => return NameRole::Callable,
        RValue::Binary(binary) => {
            let source = match binary.operation {
                BinaryOperation::Or => &binary.left,
                BinaryOperation::And => &binary.right,
                _ => return NameRole::Description,
            };
            return rvalue_name_role(source, name, depth + 1);
        }
        _ => return NameRole::Noun,
    };
    if member.and_then(verb_result_name) == Some(name)
        && !matches!(name, "clone" | "copy" | "parts" | "hash" | "sum" | "count" | "sample")
    {
        return NameRole::Description;
    }
    if let [argument] = arguments
        && rvalue_hint(argument).as_deref() == Some(name)
    {
        return rvalue_name_role(argument, name, depth + 1);
    }
    NameRole::Noun
}

fn string_literal(rvalue: &RValue) -> Option<&str> {
    if let RValue::Literal(Literal::String(bytes)) = rvalue {
        std::str::from_utf8(bytes).ok()
    } else {
        None
    }
}

fn index_key(index: &Index) -> Option<&str> {
    string_literal(&index.right)
}

fn global_name(rvalue: &RValue) -> Option<&str> {
    if let RValue::Global(global) = rvalue {
        std::str::from_utf8(&global.0).ok()
    } else {
        None
    }
}

fn class_name_hint(class_name: &str) -> Option<String> {
    match class_name {
        "BasePart" | "Part" | "MeshPart" | "UnionOperation" => Some("part".to_string()),
        "Script" | "LocalScript" => Some("script".to_string()),
        "GuiObject" => Some("guiObject".to_string()),
        "GuiButton" | "TextButton" | "ImageButton" => Some("button".to_string()),
        "TextLabel" => Some("label".to_string()),
        "ImageLabel" => Some("image".to_string()),
        "ParticleEmitter" => Some("emitter".to_string()),
        "PointLight" | "SpotLight" | "SurfaceLight" => Some("light".to_string()),
        "RemoteEvent" => Some("remoteEvent".to_string()),
        "RemoteFunction" => Some("remoteFunction".to_string()),
        other => sanitize(other),
    }
}

fn class_hint_family(class_name: &str) -> String {
    match class_name {
        "BasePart" | "Part" | "MeshPart" | "UnionOperation" => "part".to_string(),
        "Script" | "LocalScript" | "ModuleScript" | "BaseScript" => "script".to_string(),
        "ParticleEmitter" | "Beam" | "Trail" => "effect".to_string(),
        "GuiObject" | "GuiButton" | "TextButton" | "ImageButton" | "Frame" | "ScrollingFrame"
        | "TextLabel" | "ImageLabel" => "guiObject".to_string(),
        "PointLight" | "SpotLight" | "SurfaceLight" => "light".to_string(),
        other => other.to_string(),
    }
}

fn table_value_name(value: &RValue) -> Option<&str> {
    match value {
        RValue::Index(index) => index_key(index),
        RValue::MethodCall(method_call) | RValue::Select(Select::MethodCall(method_call))
            if method_call.method == "GetService"
                || method_call.method.starts_with("FindFirst")
                || method_call.method.starts_with("WaitFor") =>
        {
            method_call.arguments.first().and_then(string_literal)
        }
        _ => None,
    }
}

fn table_collection_hint(table: &Table) -> Option<String> {
    let field_names = table
        .0
        .iter()
        .filter_map(|(key, value)| {
            if key.is_some() {
                return None;
            }
            table_value_name(value)
        })
        .collect::<Vec<_>>();

    if field_names.len() < 2 {
        return None;
    }

    let known_target_folder_count = field_names
        .iter()
        .filter(|name| {
            matches!(
                name.to_ascii_lowercase().as_str(),
                "npcs"
                    | "debris"
                    | "animals"
                    | "characters"
                    | "farm"
                    | "farms"
                    | "plots"
                    | "plants"
                    | "clouds"
                    | "folders"
            )
        })
        .count();

    if known_target_folder_count >= 2 {
        return Some("TargetFolders".to_string());
    }

    if field_names
        .iter()
        .any(|name| name.to_ascii_lowercase().contains("folder"))
    {
        return Some("Folders".to_string());
    }

    None
}

/// A table of required modules (`{ Stroke = require(package.Components.Base.
/// Stroke), ... }`) is named after the deepest plural folder they all live in
/// (`components`), or `modules`.
pub(crate) fn module_table_hint(table: &Table) -> Option<String> {
    let mut common: Option<Vec<&str>> = None;
    for (_, value) in &table.0 {
        let (RValue::Call(call) | RValue::Select(Select::Call(call))) = value else {
            return None;
        };
        let (RValue::Global(callee), [path]) = (call.value.as_ref(), call.arguments.as_slice()) else {
            return None;
        };
        if callee.0 != b"require" {
            return None;
        }
        // The folders above the module, outermost first.
        let mut folders = Vec::new();
        let mut node = path;
        while let RValue::Index(index) = node {
            match index_key(index) {
                Some(key) => folders.push(key),
                None => folders.clear(),
            }
            node = &index.left;
        }
        folders.reverse();
        folders.pop();
        common = Some(match common {
            None => folders,
            Some(mut prefix) => {
                let shared = prefix.iter().zip(&folders).take_while(|(a, b)| a == b).count();
                prefix.truncate(shared);
                prefix
            }
        });
    }
    let plural = |folder: &&str| {
        folder.len() > 3
            && folder.ends_with('s')
            && !folder.ends_with("ss")
            && folder.chars().all(|c| c.is_ascii_alphabetic())
    };
    match common?.into_iter().rev().find(plural) {
        Some(folder) => sanitize(&lower_first(folder)),
        None => Some("modules".to_string()),
    }
}

fn strip_script_suffixes(mut name: &str) -> &str {
    loop {
        let Some((stem, suffix)) = name.rsplit_once('.') else {
            return name;
        };
        match suffix.to_ascii_lowercase().as_str() {
            "lua" | "luau" | "client" | "server" | "module" => name = stem,
            _ => return name,
        }
    }
}

/// Whether a returned local of that value is the module.
fn makes_module(value: &RValue) -> bool {
    match value {
        RValue::Table(_) => true,
        RValue::Call(call) | RValue::Select(Select::Call(call)) =>
            matches!(call.value.as_ref(), RValue::Global(global) if matches!(global.0.as_slice(), b"setmetatable" | b"newproxy")),
        _ => false,
    }
}

/// Complete script-name input to source naming; cache keys must use this same projection.
pub fn script_module_hint(script_name: &str) -> Option<String> {
    let trimmed = script_name.trim();
    if trimmed.is_empty() {
        return None;
    }

    let mut parts = trimmed
        .split(['\\', '/'])
        .filter(|part| !part.trim().is_empty())
        .flat_map(|part| {
            let stripped = strip_script_suffixes(part.trim()).trim();
            stripped
                .split('.')
                .filter(|part| !part.trim().is_empty())
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let mut stem = parts.pop().unwrap_or(trimmed).trim();

    if stem.eq_ignore_ascii_case("init") {
        stem = parts
            .pop()
            .map(|part| strip_script_suffixes(part.trim()).trim())
            .unwrap_or("");
    }

    if stem.is_empty()
        || matches!(
            stem.to_ascii_lowercase().as_str(),
            "init" | "client" | "server" | "script" | "localscript" | "modulescript"
        )
    {
        return None;
    }

    let compound = stem
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            let Some(first) = chars.next() else {
                return String::new();
            };
            first.to_ascii_uppercase().to_string() + chars.as_str()
        })
        .collect::<String>();
    // `1`: a script of a series says what it is by its folder.
    if compound.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    sanitize_pascal(&compound)
}

fn state_name_from_setter(setter: &str) -> Option<String> {
    let rest = setter.strip_prefix("set")?;
    if rest.is_empty() || !rest.as_bytes()[0].is_ascii_uppercase() {
        return None;
    }
    sanitize(rest)
}

fn setter_name_for_state(state: &str) -> Option<String> {
    let mut chars = state.chars();
    let first = chars.next()?;
    let mut setter = String::from("set");
    setter.push(first.to_ascii_uppercase());
    setter.extend(chars);
    sanitize_preserve(&setter)
}

fn callable_static_name(rvalue: &RValue) -> Option<&str> {
    match rvalue {
        RValue::Global(global) => std::str::from_utf8(&global.0).ok(),
        RValue::Index(index) => index_key(index),
        _ => None,
    }
}

fn protected_call_result_hint(rvalue: &RValue) -> Option<String> {
    let RValue::Index(index) = rvalue else {
        return None;
    };
    let key = index_key(index)?;
    let getter_name = key
        .strip_prefix("Get")
        .or_else(|| key.strip_prefix("Find"))
        .filter(|rest| !rest.is_empty())?;
    sanitize(getter_name)
}

// Naming can see a saved iterator without moving its lookup past the argument.
fn iterator_global<'a>(rvalue: &'a RValue, aliases: &'a FxHashMap<usize, RValue>) -> Option<&'a [u8]> {
    let callee = match rvalue {
        RValue::Local(local) => aliases.get(&local_ptr(local))?,
        callee => callee,
    };
    match callee {
        RValue::Global(global) => Some(global.0.as_slice()),
        _ => None,
    }
}

/// Names for the variables of a generic `for`, inferred from the iterator.
fn iterator_names(right: &[RValue], aliases: &FxHashMap<usize, RValue>) -> Option<Vec<&'static str>> {
    fn generator_global<'a>(rvalue: &'a RValue, aliases: &'a FxHashMap<usize, RValue>) -> Option<&'a [u8]> {
        match rvalue {
            RValue::Global(_) | RValue::Local(_) => iterator_global(rvalue, aliases),
            RValue::Call(call) | RValue::Select(Select::Call(call)) => {
                generator_global(&call.value, aliases)
            }
            _ => None,
        }
    }
    fn generator_method<'a>(rvalue: &'a RValue, aliases: &FxHashMap<usize, RValue>) -> Option<&'a str> {
        match rvalue {
            RValue::MethodCall(method_call) | RValue::Select(Select::MethodCall(method_call)) => {
                Some(method_call.method.as_str())
            }
            RValue::Call(call) | RValue::Select(Select::Call(call))
                if generator_global(&call.value, aliases)
                    .is_some_and(|name| name == b"ipairs" || name == b"pairs") =>
            {
                call.arguments.first().and_then(|argument| generator_method(argument, aliases))
            }
            RValue::Call(call) | RValue::Select(Select::Call(call)) => {
                generator_method(&call.value, aliases)
            }
            _ => None,
        }
    }
    for rvalue in right {
        if let Some(method) = generator_method(rvalue, aliases) {
            match method {
                "GetChildren" => return Some(vec!["i", "child"]),
                "GetDescendants" => return Some(vec!["i", "descendant"]),
                _ => {}
            }
        }
        if let Some(name) = generator_global(rvalue, aliases) {
            if name == b"ipairs" {
                return Some(vec!["i", "v"]);
            }
            if name == b"pairs" || name == b"next" {
                return Some(vec!["k", "v"]);
            }
        }
    }
    None
}

const IRREGULAR_PLURALS: &[(&str, &str)] = &[
    ("children", "child"), ("people", "person"), ("indices", "index"),
    ("vertices", "vertex"), ("matrices", "matrix"), ("analyses", "analysis"),
    ("crises", "crisis"), ("theses", "thesis"), ("diagnoses", "diagnosis"),
    ("hypotheses", "hypothesis"), ("parentheses", "parenthesis"),
    ("feet", "foot"), ("teeth", "tooth"), ("mice", "mouse"), ("geese", "goose"),
];

/// Singular form of a (presumed) plural collection identifier, used to name a
/// generic-for element variable after the collection it iterates
/// (`crops` -> `crop`, `MAIL_BODY_KEYS`/`keys` -> `key`). Returns `None` when the
/// word is not a clear plural so the caller falls back to the default iterator
/// name rather than inventing a non-word (`status` -> never `statu`).
fn singularize(name: &str) -> Option<String> {
    // Non-ASCII identifiers can't be cleanly singularized, and the byte slicing
    // below assumes 1 byte == 1 char — guarding here keeps it panic-safe.
    if !name.is_ascii() {
        return None;
    }
    let lower = name.to_ascii_lowercase();
    if let Some((_, singular)) = IRREGULAR_PLURALS.iter().find(|(plural, _)| *plural == lower) {
        return Some((*singular).to_string());
    }
    // Words that LOOK plural (end in `s`) but aren't, or whose singular our rules
    // would mangle into a non-word (Latin irregulars, `consonant+ie+s`). Refusing
    // them falls back to the default iterator name rather than inventing junk.
    const NON_PLURAL: &[&str] = &[
        // singular nouns ending in s/is/us/ss
        "status",
        "data",
        "address",
        "class",
        "process",
        "bonus",
        "physics",
        "analysis",
        "axis",
        "props",
        "series",
        "species",
        "news",
        "progress",
        "pass",
        "mass",
        "boss",
        "loss",
        "glass",
        "lens",
        "gas",
        "basis",
        "access",
        "success",
        "focus",
        "bias",
        "canvas",
        "radius",
        "virus",
        "index",
        "this",
        "kudos",
        // Ambiguous: axes can mean axe or axis; bases can mean base or basis.
        "axes",
        "bases",
        // singular ends in `ie`, so `ies`->`y` is wrong (movie -> "movy")
        "movies",
        "cookies",
        "zombies",
        "rookies",
        "newbies",
        "selfies",
        "calories",
        "brownies",
    ];
    if NON_PLURAL.contains(&lower.as_str()) {
        return None;
    }

    let n = name.len();
    let bytes = name.as_bytes();
    let singular = if let Some(stem) = name.strip_suffix("ies") {
        // entries -> entry, but only `consonant + ies` and a stem >= 3 chars
        // (rejects ties/dies/lies/pies and the like).
        let prev = stem.chars().last();
        if stem.len() < 3 || prev.is_some_and(|c| "aeiou".contains(c.to_ascii_lowercase())) {
            return None;
        }
        format!("{}y", stem)
    } else if lower.ends_with("ses")
        || lower.ends_with("xes")
        || lower.ends_with("zes")
        || lower.ends_with("ches")
        || lower.ends_with("shes")
    {
        // boxes -> box, matches -> match.
        name[..n - 2].to_string()
    } else if lower.ends_with("oes") {
        // heroes->hero needs drop-`es` but shoes->shoe needs drop-`s`; ambiguous,
        // so refuse rather than risk a non-word.
        return None;
    } else if name.ends_with('s') {
        // crops -> crop, lines -> line, markers -> marker. Reject `ss`/`is`/`us`,
        // which are almost never plural markers (address, axis, bonus, ...).
        if n < 2 {
            return None;
        }
        let prev = bytes[n - 2].to_ascii_lowercase();
        if prev == b's' || prev == b'i' || prev == b'u' {
            return None;
        }
        name[..n - 1].to_string()
    } else {
        return None;
    };

    if singular.eq_ignore_ascii_case(name) || singular.len() < 2 {
        return None;
    }
    sanitize(&singular)
}

/// The name of one element of a collection named `collection`: its
/// singular (`parts` -> `part`), what a map by a key holds (`modulesByName`
/// -> `module`, `zoneIdToZoneObj` -> `zoneObj`), or the noun a container
/// word follows (`pointList` -> `point`).
fn element_name(collection: &str) -> Option<String> {
    // `CHANNEL_NAMES` -> `channelName`.
    if is_constant_identifier(collection) {
        let mut words = collection.split('_').filter(|word| !word.is_empty()).map(str::to_ascii_lowercase);
        let name = words.next()? + &words.map(|word| capitalize_first(&word)).collect::<String>();
        return sanitize(&name).and_then(|name| singularize(&name));
    }
    if let Some(singular) = singularize(collection) {
        return Some(singular);
    }
    let base = collection.trim_end_matches(|c: char| c.is_ascii_digit());
    // A camel-case word boundary at `at`: an upper-case letter after a lower-case one.
    let boundary = |at: usize| {
        at > 0
            && base.as_bytes().get(at).is_some_and(u8::is_ascii_uppercase)
            && base.as_bytes()[at - 1].is_ascii_lowercase()
    };
    if let Some(at) = base.find("By").filter(|&at| boundary(at) && base.as_bytes().get(at + 2).is_some_and(u8::is_ascii_uppercase)) {
        return element_name(&base[..at]);
    }
    if let Some(at) = base.find("To").filter(|&at| boundary(at) && base.as_bytes().get(at + 2).is_some_and(u8::is_ascii_uppercase))
        && ["Id", "Name", "Key", "Index"].iter().any(|key| base[..at].ends_with(key))
    {
        let target = &base[at + 2..];
        return sanitize(&format!("{}{}", target[..1].to_ascii_lowercase(), &target[1..]));
    }
    for suffix in ["List", "Array", "Map", "Dict", "Lookup", "Registry", "Cache", "Table"] {
        if let Some(stem) = base.strip_suffix(suffix)
            && boundary(stem.len())
        {
            return singularize(stem).or_else(|| sanitize(stem));
        }
    }
    None
}

/// The collection a getter hands out: `players` of `Players:GetPlayers()`.
fn fetched_collection(value: &RValue) -> Option<String> {
    let getter = match value {
        RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) => call.method.as_str(),
        RValue::Call(call) | RValue::Select(Select::Call(call)) => static_callee(call)?.1,
        RValue::Binary(binary) if binary.operation == BinaryOperation::Or => return fetched_collection(&binary.left),
        _ => return None,
    };
    let name = ["GetAll", "getAll", "Get", "get"].iter().find_map(|prefix| getter.strip_prefix(prefix))?;
    // `iterator_names` names those, as the context an `IsA` check can refine.
    if matches!(name, "Children" | "Descendants") {
        return None;
    }
    name.starts_with(|c: char| c.is_ascii_uppercase()).then(|| lower_first(name))
}

/// A collection named for being one alone (`list`, `array2`): its element
/// is an `item`, a name any usage evidence outranks.
fn bare_collection(name: &str) -> bool {
    matches!(name.trim_end_matches(|c: char| c.is_ascii_digit()), "list" | "List" | "array" | "Array")
}

fn pluralize(name: &str) -> Option<String> {
    if !name.is_ascii() || name.is_empty() {
        return None;
    }
    if matches!(name, "children" | "people" | "data") {
        return Some(name.to_string());
    }
    if singularize(name).is_some() {
        return Some(name.to_string());
    }
    if name == "visible" {
        return Some("visibility".to_string());
    }
    if let Some(stem) = name.strip_suffix("Entry") {
        return Some(format!("{stem}Entries"));
    }
    if let Some((plural, _)) = IRREGULAR_PLURALS.iter().find(|(_, singular)| *singular == name) {
        return Some((*plural).to_string());
    }
    let bytes = name.as_bytes();
    if name.ends_with('y')
        && bytes.len() >= 2
        && !matches!(
            bytes[bytes.len() - 2].to_ascii_lowercase(),
            b'a' | b'e' | b'i' | b'o' | b'u'
        )
    {
        return Some(format!("{}ies", &name[..name.len() - 1]));
    }
    if name.ends_with('s')
        || name.ends_with('x')
        || name.ends_with('z')
        || name.ends_with("ch")
        || name.ends_with("sh")
    {
        return Some(format!("{name}es"));
    }
    Some(format!("{name}s"))
}

/// `pairs(x)`/`ipairs(x)`/`next(x)` -> `x`; anything else is returned unchanged.
/// Used to look through a generic-for iterator wrapper at the real collection.
fn unwrap_iter_arg<'a>(rvalue: &'a RValue, aliases: &FxHashMap<usize, RValue>) -> &'a RValue {
    if let RValue::Call(call) | RValue::Select(Select::Call(call)) = rvalue
        && let Some(global) = iterator_global(&call.value, aliases)
        && matches!(global, b"pairs" | b"ipairs" | b"next")
        && let Some(arg) = call.arguments.first()
    {
        return arg;
    }
    rvalue
}

/// `react.createElement(...)` / `React.createElement(...)` / `e(...)` where `e`
/// is a local aliased to `*.createElement`. The React element constructor is the
/// signal that a filled table is a `children` map and a function is a component.
fn is_create_element_call(rvalue: &RValue, aliases: &FxHashSet<usize>) -> bool {
    let call = match rvalue {
        RValue::Call(call) | RValue::Select(Select::Call(call)) => call,
        _ => return false,
    };
    match &*call.value {
        RValue::Index(index) => index_key(index) == Some("createElement"),
        RValue::Global(global) => global.0.as_slice() == b"createElement",
        RValue::Local(local) => aliases.contains(&local_ptr(local)),
        _ => false,
    }
}

/// `react.useRef(...)` / `React.useRef(...)` / `Roact.createRef()`.
fn is_use_ref_call(rvalue: &RValue) -> bool {
    let call = match rvalue {
        RValue::Call(call) | RValue::Select(Select::Call(call)) => call,
        _ => return false,
    };
    match &*call.value {
        RValue::Index(index) => matches!(index_key(index), Some("useRef") | Some("createRef")),
        RValue::Global(global) => matches!(global.0.as_slice(), b"useRef" | b"createRef"),
        _ => false,
    }
}

/// `onClose`, `onActivated`, `setVisible`, ... — a React callback/handler prop
/// key. The name itself is the source string, so a local stored under such a key
/// can safely take that name.
fn is_callback_key(key: &str) -> bool {
    ["on", "set"].iter().any(|prefix| {
        key.strip_prefix(prefix)
            .and_then(|rest| rest.chars().next())
            .is_some_and(|c| c.is_ascii_uppercase())
    })
}

/// Does an rvalue (not descending into closures) contain a `createElement` call?
fn rvalue_contains_create_element(rvalue: &RValue, aliases: &FxHashSet<usize>) -> bool {
    is_create_element_call(rvalue, aliases)
        || !rvalue.visit_rvalues(&mut |child| !rvalue_contains_create_element(child, aliases))
}

/// Does a function body render a React element (call `createElement` in its own
/// body, excluding nested closures)? Marks the enclosing function as a component,
/// which gates the `props` parameter heuristic.
fn uses_create_element(block: &Block, aliases: &FxHashSet<usize>) -> bool {
    block.0.iter().any(|statement| {
        !statement.visit_rvalues(&mut |rvalue| !rvalue_contains_create_element(rvalue, aliases))
            || match statement {
                Statement::If(r#if) => {
                    uses_create_element(&r#if.then_block.lock(), aliases)
                        || uses_create_element(&r#if.else_block.lock(), aliases)
                }
                Statement::While(r#while) => uses_create_element(&r#while.block.lock(), aliases),
                Statement::Repeat(repeat) => uses_create_element(&repeat.block.lock(), aliases),
                Statement::NumericFor(numeric_for) => {
                    uses_create_element(&numeric_for.block.lock(), aliases)
                }
                Statement::GenericFor(generic_for) => {
                    uses_create_element(&generic_for.block.lock(), aliases)
                }
                _ => false,
            }
    })
}

/// Locals carrying an OOP "class" signal: the 2nd argument of
/// `setmetatable(_, X)`, or the receiver of a
/// colon method-call `X:method(...)`. The `collect` table-arm combines this with
/// an empty-table declaration `local X = {}` to name the class table `class`.
///
/// Each signal alone is too broad (every instance is colon-called), so the
/// empty-table-decl gate is what makes the pair sound: a bare `{}` that is later
/// used as a metatable or colon-invoked can only be a class/object table.
#[cfg(test)]
fn collect_class_signals(block: &mut Block, out: &mut FxHashSet<usize>) {
    fn note_setmetatable(call: &Call, out: &mut FxHashSet<usize>) {
        if global_name(&call.value) == Some("setmetatable")
            && let Some(RValue::Local(meta)) = call.arguments.get(1)
        {
            out.insert(local_ptr(meta));
        }
    }
    fn note_colon_receiver(method_call: &MethodCall, out: &mut FxHashSet<usize>) {
        if let RValue::Local(receiver) = &*method_call.value {
            out.insert(local_ptr(receiver));
        }
    }

    for statement in &mut block.0 {
        // Nested rvalues: `setmetatable(_, X)` calls and colon-calls `X:m()`.
        let mut functions = Vec::new();
        statement.post_traverse_values(&mut |value| -> Option<()> {
            match value {
                Either::Right(RValue::Closure(closure)) => {
                    functions.push(closure.function.clone());
                }
                Either::Right(RValue::Call(call))
                | Either::Right(RValue::Select(Select::Call(call))) => note_setmetatable(call, out),
                Either::Right(RValue::MethodCall(method_call))
                | Either::Right(RValue::Select(Select::MethodCall(method_call))) => {
                    note_colon_receiver(method_call, out)
                }
                _ => {}
            }
            None
        });
        // Top-level call / method-call statements are not exposed above.
        match &*statement {
            Statement::Call(call) => note_setmetatable(call, out),
            Statement::MethodCall(method_call) => note_colon_receiver(method_call, out),
            _ => {}
        }

        for function in functions {
            collect_class_signals(&mut function.lock().body, out);
        }
        match &*statement {
            Statement::If(r#if) => {
                collect_class_signals(&mut r#if.then_block.lock(), out);
                collect_class_signals(&mut r#if.else_block.lock(), out);
            }
            Statement::While(r#while) => collect_class_signals(&mut r#while.block.lock(), out),
            Statement::Repeat(repeat) => collect_class_signals(&mut repeat.block.lock(), out),
            Statement::NumericFor(numeric_for) => {
                collect_class_signals(&mut numeric_for.block.lock(), out)
            }
            Statement::GenericFor(generic_for) => {
                collect_class_signals(&mut generic_for.block.lock(), out)
            }
            _ => {}
        }
    }
}

/// Locals declared as `local x = <something>.createElement`, so a later `x(...)`
/// can be recognised as a React element constructor.
#[cfg(test)]
fn collect_create_element_aliases(block: &mut Block, aliases: &mut FxHashSet<usize>) {
    for statement in &mut block.0 {
        if let Statement::Assign(assign) = &*statement
            && assign.prefix
        {
            for (lvalue, rvalue) in assign.left.iter().zip(assign.right.iter()) {
                if let Some(local) = lvalue.as_local()
                    && let RValue::Index(index) = rvalue
                    && index_key(index) == Some("createElement")
                {
                    aliases.insert(local_ptr(local));
                }
            }
        }

        let mut functions = Vec::new();
        statement.post_traverse_values(&mut |value| -> Option<()> {
            if let Either::Right(RValue::Closure(closure)) = value {
                functions.push(closure.function.clone());
            }
            None
        });
        for function in functions {
            collect_create_element_aliases(&mut function.lock().body, aliases);
        }
        match &*statement {
            Statement::If(r#if) => {
                collect_create_element_aliases(&mut r#if.then_block.lock(), aliases);
                collect_create_element_aliases(&mut r#if.else_block.lock(), aliases);
            }
            Statement::While(r#while) => {
                collect_create_element_aliases(&mut r#while.block.lock(), aliases)
            }
            Statement::Repeat(repeat) => {
                collect_create_element_aliases(&mut repeat.block.lock(), aliases)
            }
            Statement::NumericFor(numeric_for) => {
                collect_create_element_aliases(&mut numeric_for.block.lock(), aliases)
            }
            Statement::GenericFor(generic_for) => {
                collect_create_element_aliases(&mut generic_for.block.lock(), aliases)
            }
            _ => {}
        }
    }
}

/// Per-local usage facts gathered in one whole-tree pass before naming, so the
/// scoring heuristics (props/children/result/ref/callback/iterator) can consult
/// complete information regardless of statement order.
#[derive(Default, Clone)]
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
struct LocalUsage {
    /// Literal string repetition uses this number as its repeat count.
    repetition_count: bool,
    /// A simple copy/default/constant offset preserves a scalar count role.
    count_role_source: Option<usize>,
    buffer_size: bool,
    size_role_source: Option<usize>,
    /// Function/table alternatives can share a callable role; scalar
    /// alternatives cannot be named from a call made in only one branch.
    typeof_non_callable: bool,
    /// Distinct string field keys read as `local.Field` / `local["Field"]`.
    string_fields_read: FxHashSet<String>,
    /// Invoked directly: `local(...)`.
    used_as_callee: bool,
    /// Indexed by a non-string-literal key (`local[i]`), i.e. array/map access.
    dynamic_indexed: bool,
    /// Iterated over by a generic-for.
    iterated: bool,
    /// Some `local.Field = ...` write (a mutated record is `state`, not `props`).
    field_written: bool,
    /// `local[k] = ...` keyed write occurred inside a loop (an accumulator fill).
    keyed_assign_in_loop: bool,
    /// How many fills store a `createElement(...)` value (`local[k] = e(...)` or
    /// `table.insert(local, e(...))`) — a React children map needs >=2, or >=1 in
    /// a loop. Counting elements (not total assigns) avoids mislabeling a config
    /// table that merely holds one nested element as `children`.
    create_element_fill_count: u32,
    create_element_fill_in_loop: bool,
    /// `table.insert(local, ...)` inside a loop.
    table_insert_in_loop: bool,
    /// Homogeneous collection fills whose values are RBXScriptConnections.
    /// Unknown/mixed fills conflict so a table is never optimistically called
    /// `connections` after also storing unrelated values.
    connection_fills: u32,
    unknown_collection_fill: bool,
    /// Semantic sources written into an array/map container. Local sources are
    /// stored by address (never as `RcLocal`) so the census cannot perturb the
    /// Arc-count based unused-local test. They are resolved after the naming
    /// collector has seen the whole tree.
    collection_value_sources: FxHashSet<FillSource>,
    /// Semantic sources used as dynamic map keys (`map[key] = value`). These are
    /// optional: a unanimous value can still name a collection when its keys are
    /// opaque, while a unanimous key upgrades `models` to `modelsByPlayer`.
    collection_key_sources: FxHashSet<FillSource>,
    unknown_collection_key: bool,
    /// At least one fill had no trustworthy semantic source. A mixed/unknown
    /// collection is deliberately left at its existing name.
    unknown_semantic_fill: bool,
    /// Exact update-shape facts for otherwise mute numeric/boolean state.
    counter_updates: u32,
    counter_invalid_write: bool,
    boolean_writes: u32,
    boolean_invalid_write: bool,
    boolean_guarded: bool,
    /// Writes of `true`: all of them, those a `break` follows in a loop (a
    /// search found what it looked for), and those the handlers of one event
    /// make (`Stopped`: it has stopped).
    true_writes: u32,
    found_writes: u32,
    event_writes: u32,
    event_name: Agreed,
    /// The other locals written into it, those of them a `break` follows in
    /// a loop, and whether anything but a local or a literal is written.
    copied_from: FxHashSet<usize>,
    found_from: FxHashSet<usize>,
    copy_invalid_write: bool,
    /// The locals it is tested equal or unequal to (`if speed ~= last`).
    compared_with: FxHashSet<usize>,
    /// `local = local .. piece` updates, and whether anything but a string
    /// is written otherwise.
    concat_updates: u32,
    concat_invalid_write: bool,
    /// What a running sum adds: these locals, or something else too.
    added: FxHashSet<usize>,
    added_other: bool,
    /// Used as the saved side of `os.clock() - local` / `tick() - local`.
    elapsed_clock_base: Option<Clock>,
    clock: Option<Clock>,
    clock_invalid_write: bool,
    /// A multi-result/vararg assignment may write this slot without an explicit
    /// one-to-one RHS node. Such a write invalidates every value-shape consensus.
    unknown_value_write: bool,
    /// RHS names must agree before traversal can publish one to other locals.
    assignment_name: Option<String>,
    assignment_name_conflict: bool,
    assignment_sources: u8,
    /// The writes of anything but a literal: one of them alone names the
    /// local, where another (a local nothing names, say) could be anything.
    naming_sources: u8,
    /// The writes that take an element by a computed key, and the lists
    /// they take it from.
    element_writes: u8,
    element_of: FxHashSet<usize>,
    incoming_parameter: bool,
    object_name: Option<String>,
    object_name_conflict: bool,
    /// Returned from its enclosing block/function.
    returned: bool,
    /// What the functions whose every `return` gives it are named to return.
    returned_as: Agreed,
    /// Stored as the value of a callback-shaped table field (`onClose = local`).
    callback_field_name: Option<String>,
    callback_name_conflict: bool,
    /// Implied type from a `typeof(x)`/`type(x)` guard, collapsed to a small
    /// stable tag (see [`type_tag`]). `None` until a guard is seen.
    typeof_type: Option<&'static str>,
    /// Two *different* type guards were seen on this local — it is genuinely
    /// polymorphic, so the namer refuses to name it from a type.
    typeof_conflict: bool,
    /// Used as the receiver of an instance-shaped method call (see
    /// [`INSTANCE_METHODS`]).
    instance_method_seen: bool,
    /// String-literal field KEY this local was stored INTO (`obj.Key = local`):
    /// a setter/ctor writes a param's value into a named field, so the field
    /// names the param (`self.range = p2` -> `range`). A direct dataflow fact,
    /// not a guess. `None` until a store is seen.
    field_store_key: Option<String>,
    /// The same local was stored into two *different* fields — ambiguous, so the
    /// namer refuses rather than pick one (mirrors `typeof_conflict`).
    field_store_conflict: bool,
    /// What argument checks on the local call it.
    checked_as: Agreed,
    /// The `ClassName` the table is given.
    class_name: Agreed,
    /// `setmetatable` gives it a metatable.
    given_metatable: bool,
    /// How many locals are declared as a field of it.
    fields_declared: usize,
    /// Indexes a table.
    used_as_key: bool,
    /// Every value assigned is the result of a call of a plain function.
    call_results: u8,
    /// Used as the receiver of a string method (`local:gsub(...)`) — the local is
    /// a string (see [`STRING_METHODS`]).
    string_method_seen: bool,
    /// A known name-string API slot this local fills as an ARGUMENT
    /// (`x:FindFirstChild(local)` -> `"childName"`; `x:GetAttribute(local)` ->
    /// `"attributeName"`). `None` until such a use is seen.
    api_slot: Option<&'static str>,
    /// The local fills two *different* API slots — ambiguous, refuse.
    api_slot_conflict: bool,
    /// Literal attribute key this local sets (`x:SetAttribute("Key", local)` ->
    /// `"Key"`): the key is a source identifier naming the value. `None` until
    /// seen.
    attr_key: Option<String>,
    /// The local set two *different* attribute keys — ambiguous, refuse.
    attr_key_conflict: bool,
    /// Type implied by a `local or DEFAULT` fallback whose LEFT operand is this
    /// local (`number`/`string`/`table`). Reinforces a missing `typeof` guard.
    or_default_type: Option<&'static str>,
    /// Two *different* default types were seen — refuse.
    or_default_conflict: bool,
    /// `local = local + <non-unit>` running-sum updates (a `total`), with the
    /// invalidating write flag mirroring the counter facts.
    accumulator_updates: u32,
    accumulator_seed: Option<usize>,
    closure_assignment: bool,
    dispatch_name: Agreed,
    dispatch_arms: u8,
    tested_labels: u8,
    reads_by_index: bool,
    indexed_source: bool,
    accumulator_invalid_write: bool,
    /// `local = math.max(local, E)` (or `min`) updates, a running extremum
    /// ([`extremum_update`]): which one, the noun of every `E` where they
    /// agree, and the invalidating write flag.
    /// Writes of the local that are an empty table, and stores into it of
    /// `true` (a set) or of anything else.
    empty_table_writes: u32,
    true_fills: u32,
    other_fill: bool,
    extremum: Option<&'static str>,
    extremum_noun: Option<String>,
    extremum_noun_conflict: bool,
    extremum_invalid_write: bool,
    /// Some write starts it at a zero vector ([`is_zero_vector`]).
    zero_vector_start: bool,
    /// Written `sum / #list`, by the local divided: a mean when that local
    /// is a running sum.
    mean_of: Option<usize>,
    /// `#local` was taken — the local is a sequence.
    length_taken: bool,
    /// `local[<number literal>]` / `local[<numeric-for counter>]` — indexed
    /// like an array.
    numeric_indexed: bool,
    /// Indexed by a Fusion special key (`local[Children]`,
    /// `local[OnEvent("Activated")]`): a component's `props` table.
    props_key_indexed: bool,
    /// Receiver of a method that is neither a string nor an Instance method
    /// (`local:PauseRender()`): a user object.
    custom_method_seen: bool,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum FillSource {
    Static(Hint),
    Local(usize),
}

fn note_callback_name(local: &RcLocal, name: String, usage: &mut FxHashMap<usize, LocalUsage>) {
    let entry = usage.entry(local_ptr(local)).or_default();
    match &entry.callback_field_name {
        None => entry.callback_field_name = Some(name),
        Some(existing) if existing != &name => entry.callback_name_conflict = true,
        _ => {}
    }
}

fn is_connection_value(value: &RValue) -> bool {
    match value {
        RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) => {
            matches!(call.method.as_str(), "Connect" | "Once" | "ConnectParallel" | "connect")
        }
        RValue::Table(table) if !table.0.is_empty() => {
            table.0.iter().all(|(_, value)| is_connection_value(value))
        }
        _ => false,
    }
}

fn table_entry_hint(table: &Table) -> Option<String> {
    let mut stem = None;
    for (key, _) in &table.0 {
        let Some(key) = key.as_ref().and_then(string_literal) else {
            continue;
        };
        let Some(prefix) = key.strip_suffix("Key").filter(|prefix| !prefix.is_empty()) else {
            continue;
        };
        let Some(candidate) = sanitize(prefix) else {
            continue;
        };
        match &stem {
            None => stem = Some(candidate),
            Some(existing) if existing != &candidate => return None,
            _ => {}
        }
    }
    stem.and_then(|stem| sanitize_preserve(&format!("{stem}Entry")))
}

fn fill_source(value: &RValue) -> Option<FillSource> {
    let source = match value {
        RValue::Local(local) => match current_name(local) {
            Some(name) if !is_generic_semantic_name(&name) => FillSource::Static(Hint { name, score: 100, role: NameRole::Noun }),
            _ => FillSource::Local(local_ptr(local)),
        },
        RValue::Table(table) => FillSource::Static(Hint { name: table_entry_hint(table)?, score: 52, role: NameRole::Noun }),
        _ => {
            let name = rvalue_hint(value)?;
            let role = rvalue_name_role(value, &name, 0);
            FillSource::Static(Hint { name, score: 60, role })
        }
    };
    match &source {
        FillSource::Static(hint) if is_generic_semantic_name(&hint.name) => None,
        _ => Some(source),
    }
}

fn note_map_key(local: &RcLocal, key: &RValue, usage: &mut FxHashMap<usize, LocalUsage>) {
    let entry = usage.entry(local_ptr(local)).or_default();
    if let Some(source) = fill_source(key) {
        entry.collection_key_sources.insert(source);
    } else {
        entry.unknown_collection_key = true;
    }
}

fn note_collection_fill(local: &RcLocal, value: &RValue, usage: &mut FxHashMap<usize, LocalUsage>) {
    let entry = usage.entry(local_ptr(local)).or_default();
    if matches!(value, RValue::Literal(Literal::Boolean(true))) {
        entry.true_fills += 1;
    } else {
        entry.other_fill = true;
    }
    if is_connection_value(value) {
        entry.connection_fills += 1;
        entry
            .collection_value_sources
            .insert(FillSource::Static(Hint { name: "connection".to_string(), score: 60, role: NameRole::Noun }));
    } else {
        entry.unknown_collection_fill = true;
        if let Some(source) = fill_source(value) {
            entry.collection_value_sources.insert(source);
        } else {
            entry.unknown_semantic_fill = true;
        }
    }
}

fn is_number(value: &RValue, expected: f64) -> bool {
    matches!(value, RValue::Literal(Literal::Number(number)) if *number == expected)
}

fn is_counter_update(local: &RcLocal, value: &RValue) -> bool {
    let RValue::Binary(binary) = value else {
        return false;
    };
    if binary.operation != BinaryOperation::Add {
        return false;
    }
    (matches!(&*binary.left, RValue::Local(source) if local_ptr(source) == local_ptr(local))
        && is_number(&binary.right, 1.0))
        || (is_number(&binary.left, 1.0)
            && matches!(&*binary.right, RValue::Local(source)
                if local_ptr(source) == local_ptr(local)))
}

/// `local = local + X` (either side) where `X` is not the unit literal a
/// counter adds: a running sum. `X` may be any expression, including another
/// numeric literal (`elapsed = elapsed + 0.1`).
/// `math.max(local, E)` / `math.min(E, local)` (a local alias of either
/// too): `"max"` or `"min"`, and `E`.
fn extremum_update<'a>(local: &RcLocal, value: &'a RValue, aliases: &'a FxHashMap<usize, RValue>) -> Option<(&'static str, &'a RValue)> {
    let (RValue::Call(call) | RValue::Select(Select::Call(call))) = value else { return None };
    let callee = match call.value.as_ref() {
        RValue::Local(alias) => aliases.get(&local_ptr(alias))?,
        callee => callee,
    };
    let kind = match static_callee_of(callee)? {
        (Some("math"), "max") => "max",
        (Some("math"), "min") => "min",
        _ => return None,
    };
    let is_self = |side: &RValue| matches!(side, RValue::Local(source) if local_ptr(source) == local_ptr(local));
    match call.arguments.as_slice() {
        [own, other] | [other, own] if is_self(own) && !is_self(other) => Some((kind, other)),
        _ => None,
    }
}

/// A start a running extremum takes: a number, or `math.huge` either way.
fn extremum_start(value: &RValue) -> bool {
    match value {
        RValue::Literal(Literal::Number(_)) => true,
        RValue::Unary(unary) => unary.operation == UnaryOperation::Negate && extremum_start(&unary.value),
        RValue::Index(_) => static_callee_of(value) == Some((Some("math"), "huge")),
        _ => false,
    }
}

fn is_accumulator_update(local: &RcLocal, value: &RValue) -> bool {
    let RValue::Binary(binary) = value else {
        return false;
    };
    if !matches!(binary.operation, BinaryOperation::Add | BinaryOperation::Sub) {
        return false;
    }
    let is_self = |side: &RValue| {
        matches!(side, RValue::Local(source) if local_ptr(source) == local_ptr(local))
    };
    (is_self(&binary.left) && !is_number(&binary.right, 1.0))
        || (binary.operation == BinaryOperation::Add && is_self(&binary.right) && !is_number(&binary.left, 1.0))
}

/// A zero vector (`Vector3.zero`, `vector.create(0, 0, 0)`, `Vector3.new()`,
/// through a local alias too, or the constant Luau folds it to): a sum
/// starts from it as from `0`.
fn is_zero_vector(value: &RValue, aliases: &FxHashMap<usize, RValue>) -> bool {
    const VECTORS: [(Option<&str>, &str); 3] = [(Some("Vector3"), "new"), (Some("Vector2"), "new"), (Some("vector"), "create")];
    match value {
        RValue::Literal(Literal::Vector(x, y, z)) => [x, y, z].iter().all(|component| **component == 0.0),
        RValue::Literal(Literal::VectorD(x, y, z)) => [x, y, z].iter().all(|component| **component == 0.0),
        RValue::Index(index) => matches!(static_callee_of(value), Some((Some("Vector3" | "Vector2" | "vector"), "zero")))
            && matches!(&*index.left, RValue::Global(_)),
        RValue::Call(call) | RValue::Select(Select::Call(call)) => {
            let callee = match &*call.value {
                RValue::Local(local) => aliases.get(&local_ptr(local)).unwrap_or(&call.value),
                callee => callee,
            };
            static_callee_of(callee).is_some_and(|name| VECTORS.contains(&name))
                && call.arguments.iter().all(|argument| is_number(argument, 0.0))
        }
        _ => false,
    }
}

fn keeps_assignment_role(local: &RcLocal, value: &RValue) -> bool {
    let is_self = |value: &RValue| matches!(value, RValue::Local(source) if source == local);
    match value {
        RValue::Local(_) => is_self(value),
        RValue::Unary(unary) => unary.operation == UnaryOperation::Negate && is_self(&unary.value),
        RValue::Binary(binary) => matches!(binary.operation,
            BinaryOperation::Add | BinaryOperation::Sub | BinaryOperation::Mul | BinaryOperation::Div
            | BinaryOperation::IDiv | BinaryOperation::Mod | BinaryOperation::Pow)
            && (is_self(&binary.left) || is_self(&binary.right)),
        // `x = lerp(x, goal, t)`, `s = s:lower()`: the value transformed in place.
        RValue::Call(call) | RValue::Select(Select::Call(call)) => call.arguments.iter().any(is_self),
        RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) => {
            is_self(&call.value) || call.arguments.iter().any(is_self)
        }
        // `node = node.next`: a step along a chain is still a node.
        RValue::Index(index) => is_self(&index.left),
        _ => false,
    }
}

fn note_field_declaration(assign: &crate::Assign, usage: &mut FxHashMap<usize, LocalUsage>) {
    if assign.prefix && let [RValue::Index(Index { left: box RValue::Local(object), .. })] = assign.right.as_slice() {
        usage.entry(local_ptr(object)).or_default().fields_declared += 1;
    }
}

/// What a module is loaded by: `require(script.Maid)`, or roblox-ts'
/// `TS.import(script, script.Parent, "maid")` and the path it names.
fn module_load(value: &RValue) -> Option<Option<&str>> {
    let (RValue::Call(call) | RValue::Select(Select::Call(call))) = value else { return None };
    if global_name(&call.value) == Some("require") { return Some(None); }
    let RValue::Index(callee) = &*call.value else { return None };
    let script = call.arguments.first().is_some_and(|first| global_name(first) == Some("script"));
    if !script || !matches!(&*callee.left, RValue::Local(_)) || index_key(callee) != Some("import") { return None; }
    // A package is `TS.getModule(script, "@rbxts", "react").out`.
    let mut path = call.arguments.last()?;
    while let RValue::Index(index) = path { path = &index.left; }
    Some(match path {
        RValue::Call(package) | RValue::Select(Select::Call(package)) => package.arguments.last().and_then(string_literal),
        path => string_literal(path),
    })
}

fn note_local_write(local: &RcLocal, value: &RValue, aliases: &FxHashMap<usize, RValue>, usage: &mut FxHashMap<usize, LocalUsage>) {
    let entry = usage.entry(local_ptr(local)).or_default();
    entry.count_role_source = count_role_source(value, 0);
    entry.size_role_source = size_role_source(value, 0);
    if let Some(name) = metatable_name(value) { entry.class_name.note(Some(name)); }
    if let RValue::Table(table) = value {
        for (key, value) in &table.0 {
            if let Some(key) = key { note_object_name(key, Some(value), entry); }
        }
        if table.0.is_empty() {
            entry.empty_table_writes += 1;
        }
    }
    // An in-place arithmetic update retains the noun; this is no type/effect proof.
    if matches!(value, RValue::Call(_) | RValue::Select(Select::Call(_))) {
        entry.call_results = entry.call_results.saturating_add(1);
    }
    if !matches!(value, RValue::Literal(Literal::Nil)) && !keeps_assignment_role(local, value) {
        entry.assignment_sources = entry.assignment_sources.saturating_add(1);
        if !matches!(value, RValue::Literal(_)) {
            entry.naming_sources = entry.naming_sources.saturating_add(1);
        }
        if let RValue::Index(index) = value
            && string_literal(&index.right).is_none()
            && let RValue::Local(list) = &*index.left
        {
            entry.element_writes = entry.element_writes.saturating_add(1);
            entry.element_of.insert(local_ptr(list));
        }
        match assignment_hint(value, aliases) {
            Some(name) => match &entry.assignment_name {
                None => entry.assignment_name = Some(name),
                Some(previous) if previous != &name => entry.assignment_name_conflict = true,
                _ => {}
            },
            // `local visible = false` before `visible = shadow.Visible`: a
            // literal is where the local starts, it names nothing else.
            None if matches!(value, RValue::Literal(Literal::Boolean(_) | Literal::Number(_) | Literal::String(_))) => {}
            None => entry.assignment_name_conflict = true,
        }
    }
    match value {
        RValue::Literal(_) => {}
        RValue::Local(source) if source != local => { entry.copied_from.insert(local_ptr(source)); }
        _ => entry.copy_invalid_write = true,
    }
    match value {
        RValue::Binary(binary) if binary.operation == BinaryOperation::Concat
            && matches!(&*binary.left, RValue::Local(source) if source == local) => entry.concat_updates += 1,
        RValue::Literal(Literal::String(_)) => {}
        _ => entry.concat_invalid_write = true,
    }
    if is_counter_update(local, value) {
        entry.counter_updates += 1;
    } else if !is_number(value, 0.0) {
        entry.counter_invalid_write = true;
    }
    if let RValue::Binary(binary) = value
        && binary.operation == BinaryOperation::Div
        && let (RValue::Local(sum), RValue::Unary(length)) = (&*binary.left, &*binary.right)
        && length.operation == UnaryOperation::Length
    {
        entry.mean_of = Some(local_ptr(sum));
    }
    match extremum_update(local, value, aliases) {
        // Against a constant it is a bound (`math.max(v, 0)`), not the largest seen.
        Some((kind, other)) if entry.extremum.is_none_or(|seen| seen == kind) && !matches!(other, RValue::Literal(_)) => {
            entry.extremum = Some(kind);
            match (rvalue_hint(other), &entry.extremum_noun) {
                (Some(noun), None) if !entry.extremum_noun_conflict => entry.extremum_noun = Some(noun),
                (Some(noun), Some(seen)) if &noun == seen => {}
                _ => {
                    entry.extremum_noun = None;
                    entry.extremum_noun_conflict = true;
                }
            }
        }
        None if extremum_start(value) => {}
        _ => entry.extremum_invalid_write = true,
    }
    if let RValue::Index(index) = value
        && matches!(&*index.right, RValue::Literal(Literal::Number(_)))
    {
        entry.indexed_source = true;
    }
    if matches!(value, RValue::Closure(_)) {
        entry.closure_assignment = true;
    }
    if is_accumulator_update(local, value) {
        if let RValue::Binary(binary) = value && binary.operation == BinaryOperation::Add {
            entry.accumulator_updates += 1;
            match (&*binary.left, &*binary.right) {
                (RValue::Local(left), RValue::Local(right)) => {
                    entry.added.insert(local_ptr(if left == local { right } else { left }));
                }
                _ => entry.added_other = true,
            }
        }
    } else if let RValue::Local(seed) = value
        && entry.assignment_sources == 1
        && entry.accumulator_updates == 0
        && entry.accumulator_seed.is_none()
    {
        entry.accumulator_seed = Some(local_ptr(seed));
    } else if is_zero_vector(value, aliases) {
        entry.zero_vector_start = true;
    } else if !matches!(value, RValue::Literal(Literal::Number(_)))
        && !is_counter_update(local, value)
    {
        entry.accumulator_invalid_write = true;
    }

    match value {
        RValue::Literal(Literal::Boolean(truth)) => {
            entry.boolean_writes += 1;
            entry.true_writes += u32::from(*truth);
        }
        // A nil declaration is an uninitialized boolean cell, not evidence of a
        // second semantic type. Every concrete write still has to be boolean.
        RValue::Literal(Literal::Nil) => {}
        _ => entry.boolean_invalid_write = true,
    }

    // `local lastUse = 0` before `lastUse = os.clock()`: a number start is "never yet".
    if let Some(clock) = Clock::sample(value) {
        entry.clock_invalid_write |= entry.clock.is_some_and(|previous| previous != clock);
        entry.clock = Some(clock);
    // `last = now` keeps a time another local read off the clock.
    } else if !matches!(value, RValue::Local(_) | RValue::Literal(Literal::Nil | Literal::Number(_) | Literal::Boolean(false))) {
        entry.clock_invalid_write = true;
    }
}

/// The locals a condition tests as they stand: `flag`, `not flag`, and
/// either side of `and`/`or`.
fn note_guards(condition: &RValue, usage: &mut FxHashMap<usize, LocalUsage>) {
    match condition {
        RValue::Local(local) => usage.entry(local_ptr(local)).or_default().boolean_guarded = true,
        RValue::Unary(unary) if unary.operation == UnaryOperation::Not => note_guards(&unary.value, usage),
        RValue::Binary(binary) if matches!(binary.operation, BinaryOperation::And | BinaryOperation::Or) => {
            note_guards(&binary.left, usage);
            note_guards(&binary.right, usage);
        }
        _ => {}
    }
}

/// `found = true` or `match = item` with a `break` after it: what the loop
/// was searching for.
fn note_search_results(block: &Block, usage: &mut FxHashMap<usize, LocalUsage>) {
    for pair in block.0.windows(2) {
        if let [Statement::Assign(assign), Statement::Break(_)] = pair
            && !assign.prefix
            && let ([LValue::Local(local)], [value]) = (assign.left.as_slice(), assign.right.as_slice())
        {
            let entry = usage.entry(local_ptr(local)).or_default();
            match value {
                RValue::Literal(Literal::Boolean(true)) => entry.found_writes += 1,
                RValue::Local(found) => { entry.found_from.insert(local_ptr(found)); }
                _ => {}
            }
        }
    }
}

/// `sound.Stopped:Once(function() stopped = true end)`: the flag its handler
/// sets says the event has happened.
fn note_event_flags(method_call: &MethodCall, usage: &mut FxHashMap<usize, LocalUsage>) {
    if !matches!(method_call.method.as_str(), "Connect" | "Once" | "ConnectParallel" | "connect") {
        return;
    }
    let (RValue::Index(signal), Some(RValue::Closure(handler))) = (&*method_call.value, method_call.arguments.first()) else { return; };
    let Some(event) = index_key(signal) else { return; };
    for statement in &handler.function.lock().body.0 {
        if let Statement::Assign(assign) = statement
            && !assign.prefix
            && let ([LValue::Local(local)], [RValue::Literal(Literal::Boolean(true))]) = (assign.left.as_slice(), assign.right.as_slice())
        {
            let entry = usage.entry(local_ptr(local)).or_default();
            entry.event_writes += 1;
            entry.event_name.note(Some(event.to_string()));
        }
    }
}

fn note_unknown_local_write(local: &RcLocal, usage: &mut FxHashMap<usize, LocalUsage>) {
    let entry = usage.entry(local_ptr(local)).or_default();
    entry.counter_invalid_write = true;
    entry.accumulator_invalid_write = true;
    entry.boolean_invalid_write = true;
    entry.clock_invalid_write = true;
    entry.extremum_invalid_write = true;
    entry.copy_invalid_write = true;
    entry.concat_invalid_write = true;
    entry.naming_sources = entry.naming_sources.saturating_add(2);
    entry.unknown_value_write = true;
}

/// Only the same time source can name the result of a subtraction.
/// This is naming evidence, never a claim that two reads are interchangeable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Clock { Tick, Time, Process, Calendar }

impl Clock {
    fn callee(value: &RValue) -> Option<Self> {
        match value {
            RValue::Global(g) if g.0 == b"tick" => Some(Self::Tick),
            RValue::Global(g) if g.0 == b"time" => Some(Self::Time),
            RValue::Index(i) if global_name(&i.left) == Some("os") => match index_key(i)? {
                "clock" => Some(Self::Process),
                "time" => Some(Self::Calendar),
                _ => None,
            },
            _ => None,
        }
    }

    fn sample(value: &RValue) -> Option<Self> {
        match value {
            RValue::Call(call) | RValue::Select(Select::Call(call)) if call.arguments.is_empty() =>
                Self::callee(&call.value),
            _ => None,
        }
    }

    fn delta(binary: &Binary) -> Option<(usize, Self)> {
        if binary.operation != BinaryOperation::Sub { return None; }
        Some((local_ptr(binary.right.as_local()?), Self::sample(&binary.left)?))
    }
}

/// `clock() - base`, or `now - base` where `now` was read off the clock.
fn clock_delta(binary: &Binary, usage: &FxHashMap<usize, LocalUsage>) -> Option<(usize, Clock)> {
    Clock::delta(binary).or_else(|| {
        if binary.operation != BinaryOperation::Sub { return None; }
        let (RValue::Local(now), RValue::Local(base)) = (&*binary.left, &*binary.right) else { return None; };
        let now = usage.get(&local_ptr(now)).filter(|usage| !usage.clock_invalid_write && !usage.incoming_parameter)?;
        Some((local_ptr(base), now.clock?))
    })
}

fn note_elapsed_clock_base(binary: &Binary, usage: &mut FxHashMap<usize, LocalUsage>) {
    if let Some((base, clock)) = clock_delta(binary, usage) {
        let entry = usage.entry(base).or_default();
        entry.clock_invalid_write |= entry.elapsed_clock_base.is_some_and(|other| other != clock);
        entry.elapsed_clock_base = Some(clock);
    }
}

fn note_call_usage(
    call: &Call,
    in_loop: bool,
    aliases: &FxHashSet<usize>,
    callee_aliases: &FxHashMap<usize, RValue>,
    usage: &mut FxHashMap<usize, LocalUsage>,
) {
    let callee = match &*call.value {
        RValue::Local(local) => callee_aliases.get(&local_ptr(local)).unwrap_or(&call.value),
        callee => callee,
    };
    if static_callee_of(callee) == Some((Some("string"), "rep"))
        && call.arguments.first().and_then(string_literal).is_some()
        && let Some(count) = call.arguments.get(1).and_then(|value| count_role_source(value, 0))
    {
        usage.entry(count).or_default().repetition_count = true;
    }
    if let Some((Some("buffer"), member)) = static_callee_of(callee)
        && crate::naming_api::buffer_arguments(member).first() == Some(&"size")
        && let Some(size) = call.arguments.first().and_then(|value| size_role_source(value, 0))
    {
        usage.entry(size).or_default().buffer_size = true;
    }
    if let RValue::Local(local) = &*call.value {
        usage.entry(local_ptr(local)).or_default().used_as_callee = true;
    }
    if global_name(&call.value) == Some("setmetatable")
        && let Some(RValue::Local(table)) = call.arguments.first()
    {
        usage.entry(local_ptr(table)).or_default().given_metatable = true;
    }
    if global_name(&call.value) == Some("assert")
        && let [condition, message] = call.arguments.as_slice()
        && let Some(name) = string_literal(message).and_then(checked_name)
        && let Some(local) = checked_local(condition)
    {
        usage.entry(local_ptr(local)).or_default().checked_as.note(Some(name));
    }
    if let RValue::Index(index) = callee
        && index_key(index) == Some("insert")
        && let RValue::Global(global) = &*index.left
        && global.0.as_slice() == b"table"
        && let Some(RValue::Local(local)) = call.arguments.first()
    {
        if let Some(value) = call.arguments.get(1) {
            note_collection_fill(local, value, usage);
        }
        let pushes_element = call
            .arguments
            .get(1)
            .is_some_and(|value| is_create_element_call(value, aliases));
        let entry = usage.entry(local_ptr(local)).or_default();
        entry.table_insert_in_loop |= in_loop;
        // `table.insert(children, e(...))` in a loop is an array-style children map.
        if in_loop && pushes_element {
            entry.create_element_fill_count += 1;
            entry.create_element_fill_in_loop = true;
        }
    }

    // Stable standard-library argument slots (§2.C). These are positional API
    // contracts, not guesses from surrounding syntax, and disagreement is
    // handled by the same conflict-on-consensus gate as other slots.
    if let RValue::Index(callee) = callee
        && let RValue::Global(namespace) = &*callee.left
        && let Some(member) = string_literal(&callee.right)
    {
        let namespace = namespace.0.as_slice();
        let slots: &[&str] = match (namespace, member) {
            (b"math", "clamp") => &["value", "min", "max"],
            (b"task", "wait") => &["duration"],
            (b"task", "delay") => &["duration", "callback"],
            (b"task", "spawn" | "defer") | (b"coroutine", "wrap" | "create") => &["callback"],
            (b"string", "format") => &["formatString"],
            // Only APIs that use the sequence part suggest a list.
            // clear, freeze and isfrozen apply just as well to a dictionary.
            (
                b"table",
                "insert" | "remove" | "sort" | "concat" | "unpack" | "find" | "maxn",
            ) => &["list"],
            (b"Instance", "new") => &["className", "parent"],
            (b"CFrame", "new") if call.arguments.len() == 1 => &["position"],
            (b"TweenInfo", "new") => &["duration"],
            // Naming metadata only; syntactic globals do not prove runtime
            // API identity, purity, totality, or author-written annotations.
            (b"buffer", member) => crate::naming_api::buffer_arguments(member),
            _ => std::str::from_utf8(namespace).map_or(&[][..], |library|
                crate::naming_api::library_arguments(library, member, call.arguments.len())),
        };
        for (argument, slot) in call.arguments.iter().zip(slots) {
            if let RValue::Local(local) = argument && !slot.is_empty() {
                note_api_slot(local, slot, usage);
            }
        }
        // `string.sub(local, ...)` is the dot-call twin of `local:sub(...)`.
        if namespace == b"string"
            && STRING_METHODS.contains(&member)
            && let Some(RValue::Local(local)) = call.arguments.first()
        {
            usage.entry(local_ptr(local)).or_default().string_method_seen = true;
        }
    }
    // Fusion scope plumbing (`innerScope(outerScope, ...)`, `doCleanup(scope)`)
    // and state reads (`peek(state)`), whether called bare, through the
    // library table (`Fusion.peek(state)`) or through a local alias of it.
    if let Some(member) = callable_static_name(callee) {
        let slot = match member {
            // Fusion's docs name the scope an inner scope is made from
            // `outerScope`; the inner one is the `scope`.
            "innerScope" => Some("outerScope"),
            "deriveScope" | "doCleanup" => Some("scope"),
            "peek" => Some("state"),
            _ => None,
        };
        if let Some(slot) = slot
            && let Some(RValue::Local(local)) = call.arguments.first()
        {
            note_api_slot(local, slot, usage);
        }
    }
    // Global builtins with one stable positional contract.
    if let RValue::Global(global) = callee {
        let slots: &[&str] = match global.0.as_slice() {
            b"ipairs" | b"unpack" => &["list"],
            b"next" => {
                if let Some(RValue::Local(local)) = call.arguments.first() {
                    usage.entry(local_ptr(local)).or_default().iterated = true;
                }
                &[]
            }
            b"error" => &["message"],
            b"require" => &["moduleScript"],
            b"pcall" | b"xpcall" => &["callback"],
            _ => &[],
        };
        for (argument, slot) in call.arguments.iter().zip(slots) {
            if let RValue::Local(local) = argument {
                note_api_slot(local, slot, usage);
            }
        }
    }
}

/// Roblox/Lua `typeof`/`type` strings collapsed to a small stable tag. Only
/// `string`, `number`, `Instance` and `function` are nameable; every other
/// recognised type (and anything unrecognised) collapses to `"other"`, so two
/// *different* type guards on the same local register as a conflict without us
/// having to store arbitrary strings.
fn type_tag(type_name: &str) -> &'static str {
    match type_name {
        "string" => "string",
        "number" => "number",
        "table" => "table",
        "boolean" => "boolean",
        "nil" => "nil",
        "Instance" => "Instance",
        "function" => "function",
        _ => "other",
    }
}

/// The `RcLocal` of a bare `typeof(x)` / `type(x)` call, or `None`. Requires
/// exactly one argument that is a plain local, so `typeof(x.Field)`,
/// `typeof(f())` and `typeof(a) == typeof(b)` are all rejected.
fn typeof_call_local(rvalue: &RValue) -> Option<&RcLocal> {
    let call = match rvalue {
        RValue::Call(call) | RValue::Select(Select::Call(call)) => call,
        _ => return None,
    };
    let RValue::Global(global) = &*call.value else {
        return None;
    };
    if global.0.as_slice() != b"typeof" && global.0.as_slice() != b"type" {
        return None;
    }
    if call.arguments.len() != 1 {
        return None;
    }
    match &call.arguments[0] {
        RValue::Local(local) => Some(local),
        _ => None,
    }
}

/// `typeof(x) == "T"` / `typeof(x) ~= "T"` (either operand order) -> `(x, "T")`.
/// Both `==` and `~=` are read as "x is intended to be of type T": a `~=` guard
/// is the idiomatic early-return form (`if typeof(x) ~= "string" then return end`)
/// and still tells us the param's type.
fn type_guard_parts(binary: &Binary) -> Option<(&RcLocal, &str)> {
    if let Some(local) = typeof_call_local(&binary.left)
        && let Some(type_name) = string_literal(&binary.right)
    {
        return Some((local, type_name));
    }
    if let Some(local) = typeof_call_local(&binary.right)
        && let Some(type_name) = string_literal(&binary.left)
    {
        return Some((local, type_name));
    }
    None
}

/// Instance-shaped methods: a local used as the receiver of one of these is very
/// likely a Roblox `Instance`. `IsA` is deliberately excluded — it routes through
/// `set_isa_hint`, which yields the more specific class word at a higher score.
const INSTANCE_METHODS: &[&str] = &[
    "FindFirstChild",
    "FindFirstChildOfClass",
    "FindFirstChildWhichIsA",
    "FindFirstAncestor",
    "WaitForChild",
    "GetChildren",
    "GetDescendants",
    "GetPivot",
    "PivotTo",
    "Clone",
    "Destroy",
    "GetAttribute",
    "SetAttribute",
    "GetFullName",
    "IsDescendantOf",
    "ScaleTo",
    "GetBoundingBox",
    "IsA",
    "HasTag",
    "AddTag",
    "RemoveTag",
    "GetTags",
    "IsAncestorOf",
    "GetPropertyChangedSignal",
    "FindFirstAncestorOfClass",
    "FindFirstAncestorWhichIsA",
];

/// String methods: a local used as the receiver of one of these is a string.
/// Kept strictly disjoint from [`INSTANCE_METHODS`] so the two never both fire on
/// one local (a string is not an Instance). Only the unambiguous `string` library
/// methods are listed.
const STRING_METHODS: &[&str] = &[
    "sub", "gsub", "gmatch", "match", "find", "lower", "upper", "split", "rep", "byte", "len",
    "format",
];

/// Methods of the Roblox value types (Vector3/CFrame/Color3/UDim2/...): a
/// receiver of one is a value, not a user object, so they are excluded from
/// the `object` hypernym evidence.
const VALUE_TYPE_METHODS: &[&str] = &[
    "Lerp", "Dot", "Cross", "Unit", "FuzzyEq", "Angle", "Max", "Min", "Abs", "Ceil", "Floor",
    "Sign", "ToObjectSpace", "ToWorldSpace", "PointToObjectSpace", "PointToWorldSpace",
    "VectorToObjectSpace", "VectorToWorldSpace", "Inverse", "GetComponents", "ToEulerAnglesXYZ",
    "ToEulerAnglesYXZ", "ToAxisAngle", "ToOrientation", "Orthonormalize", "ToHSV", "ToHex",
];

/// Instance lookups whose first ARGUMENT is a child NAME string. Restricted to the
/// two that genuinely take a name (`FindFirstChildOfClass`/`WhichIsA` take a class
/// name, not a child name, so they are excluded — naming their arg `childName`
/// would mislead).
const CHILD_LOOKUP_METHODS: &[&str] = &["FindFirstChild", "WaitForChild"];

/// Record method-call facts: receiver-side (instance/string shape) and
/// argument-side (a bare-local argument is named after the API slot it fills).
fn note_method_usage(method_call: &MethodCall, usage: &mut FxHashMap<usize, LocalUsage>) {
    let method = method_call.method.as_str();
    note_event_flags(method_call, usage);
    if let RValue::Local(local) = &*method_call.value {
        if INSTANCE_METHODS.contains(&method) {
            usage
                .entry(local_ptr(local))
                .or_default()
                .instance_method_seen = true;
        }
        if STRING_METHODS.contains(&method) {
            usage
                .entry(local_ptr(local))
                .or_default()
                .string_method_seen = true;
        }
        if !INSTANCE_METHODS.contains(&method)
            && !STRING_METHODS.contains(&method)
            && !VALUE_TYPE_METHODS.contains(&method)
        {
            usage
                .entry(local_ptr(local))
                .or_default()
                .custom_method_seen = true;
        }
    }
    if matches!(method, "Connect" | "Once" | "ConnectParallel")
        && let Some(RValue::Local(callback)) = method_call.arguments.first()
        && let RValue::Index(event) = &*method_call.value
        && let Some(event) = index_key(event)
    {
        let name = format!("on{}", capitalize_first(event));
        if let Some(name) = sanitize_preserve(&name) {
            note_callback_name(callback, name, usage);
        }
    }
    note_method_arg_usage(method_call, usage);
}

/// The parameters a signal passes the function connected to it by
/// `method_call`, where the signal is one Roblox documents.
fn event_signature(method_call: &MethodCall) -> Option<&'static [Option<&'static str>]> {
    if !matches!(method_call.method.as_str(), "Connect" | "Once" | "ConnectParallel" | "connect") {
        return None;
    }
    match &*method_call.value {
        RValue::Index(index) => crate::naming_api::roblox_event_parameters(index_key(index)?),
        RValue::MethodCall(signal) | RValue::Select(Select::MethodCall(signal)) =>
            crate::naming_api::roblox_signal_parameters(&signal.method),
        _ => None,
    }
}

/// Name a bare-local ARGUMENT from the API slot it fills. The argument is a
/// *different* local from the receiver, so this never collides with the
/// receiver's instance hint. Only bare `RValue::Local` args qualify (a `p.Field`
/// or `p:Method()` arg is an `Index`/`MethodCall` node and is skipped).
fn note_method_arg_usage(method_call: &MethodCall, usage: &mut FxHashMap<usize, LocalUsage>) {
    let method = method_call.method.as_str();
    let args = &method_call.arguments;
    if method == "rep" && string_literal(&method_call.value).is_some()
        && let Some(count) = args.first().and_then(|value| count_role_source(value, 0))
    {
        usage.entry(count).or_default().repetition_count = true;
    }
    if CHILD_LOOKUP_METHODS.contains(&method)
        && let Some(RValue::Local(arg)) = args.first()
    {
        note_api_slot(arg, "childName", usage);
    }
    if method == "GetAttribute"
        && args.len() == 1
        && let Some(RValue::Local(arg)) = args.first()
    {
        note_api_slot(arg, "attributeName", usage);
    }
    // Roblox instance methods whose FIRST argument has one documented role.
    let first_slot = match method {
        "FireClient" | "InvokeClient" => Some("player"),
        "GetPlayerFromCharacter" => Some("character"),
        "IsDescendantOf" => Some("ancestor"),
        "IsAncestorOf" => Some("descendant"),
        "LoadAnimation" => Some("animation"),
        "PivotTo" | "SetPrimaryPartCFrame" => Some("cframe"),
        "MoveTo" => Some("position"),
        "IsA" | "FindFirstChildOfClass" | "FindFirstChildWhichIsA" | "FindFirstAncestorOfClass"
        | "FindFirstAncestorWhichIsA" => Some("className"),
        "GetPropertyChangedSignal" => Some("propertyName"),
        "FindFirstAncestor" => Some("ancestorName"),
        "GetService" => Some("serviceName"),
        "JSONDecode" => Some("json"),
        // `Instance:HasTag(tag)` (one arg) vs `CollectionService:HasTag(instance,
        // tag)` (two args): the arity tells the receiver kind apart.
        "HasTag" | "AddTag" | "RemoveTag" if args.len() == 1 => Some("tag"),
        "GetTagged" => Some("tag"),
        _ => None,
    };
    if let Some(slot) = first_slot
        && let Some(RValue::Local(arg)) = args.first()
    {
        note_api_slot(arg, slot, usage);
    }
    // Roblox methods whose every argument has one documented role.
    let receiver_tweens = match method_call.value.as_ref() {
        RValue::Local(receiver) => current_name(receiver)
            .or_else(|| usage.get(&local_ptr(receiver)).and_then(|entry| entry.assignment_name.clone()))
            .is_some_and(|name| name.contains("Tween")),
        RValue::Global(global) => global.0.windows(5).any(|window| window == b"Tween"),
        _ => false,
    };
    let slots: &[&str] = match method {
        "Raycast" => &["origin", "direction", "raycastParams"],
        "Create" if args.len() == 3 && receiver_tweens => &["instance", "tweenInfo", "goal"],
        "BulkMoveTo" => &["parts", "cframes"],
        _ => &[],
    };
    let slots = if slots.is_empty() { crate::naming_api::roblox_method_arguments(method, args.len()) } else { slots };
    for (argument, slot) in args.iter().zip(slots) {
        if let RValue::Local(arg) = argument && !slot.is_empty() {
            note_api_slot(arg, slot, usage);
        }
    }
    if matches!(method, "HasTag" | "AddTag" | "RemoveTag") && args.len() == 2 {
        if let Some(RValue::Local(arg)) = args.first() {
            note_api_slot(arg, "instance", usage);
        }
        if let Some(RValue::Local(arg)) = args.get(1) {
            note_api_slot(arg, "tag", usage);
        }
    }
    // `x:SetAttribute("Key", local)` — the literal key is a source identifier
    // naming the value being written.
    if method == "SetAttribute"
        && let Some(key) = args.first().and_then(string_literal)
        && let Some(RValue::Local(arg)) = args.get(1)
    {
        let entry = usage.entry(local_ptr(arg)).or_default();
        match &entry.attr_key {
            None => entry.attr_key = Some(key.to_string()),
            Some(existing) if existing != key => entry.attr_key_conflict = true,
            _ => {}
        }
    }
}

/// Record (with conflict-on-disagreement) that `arg` fills the given API slot.
fn note_api_slot(arg: &RcLocal, slot: &'static str, usage: &mut FxHashMap<usize, LocalUsage>) {
    let entry = usage.entry(local_ptr(arg)).or_default();
    match entry.api_slot {
        None => entry.api_slot = Some(slot),
        Some(existing) if existing != slot => entry.api_slot_conflict = true,
        _ => {}
    }
}

fn count_role_source(value: &RValue, depth: usize) -> Option<usize> {
    if depth >= 8 { return None; }
    match value {
        RValue::Local(local) => Some(local_ptr(local)),
        RValue::Binary(binary)
            if matches!(binary.operation, BinaryOperation::Add | BinaryOperation::Sub | BinaryOperation::Or)
                && matches!(&*binary.right, RValue::Literal(Literal::Number(n)) if n.is_finite()) =>
            count_role_source(&binary.left, depth + 1),
        _ => None,
    }
}

// Scaling a byte capacity by a positive constant keeps its size role. This is
// naming context only: it proves neither a numeric value nor arithmetic purity.
fn size_role_source(value: &RValue, depth: usize) -> Option<usize> {
    if depth >= 8 { return None; }
    match value {
        RValue::Local(local) => Some(local_ptr(local)),
        RValue::Binary(binary)
            if matches!(binary.operation, BinaryOperation::Add | BinaryOperation::Sub | BinaryOperation::Or
                | BinaryOperation::Mul | BinaryOperation::Div | BinaryOperation::IDiv)
                && matches!(&*binary.right, RValue::Literal(Literal::Number(n)) if n.is_finite() && *n > 0.0) =>
            size_role_source(&binary.left, depth + 1),
        _ => None,
    }
}

/// The one name every witness gives, if they agree.
#[derive(Default, Clone)]
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
enum Agreed {
    #[default]
    Unseen,
    Name(String),
    Conflict,
}

impl Agreed {
    fn note(&mut self, name: Option<String>) {
        *self = match (std::mem::take(self), name) {
            (Self::Unseen, Some(name)) => Self::Name(name),
            (Self::Name(seen), Some(name)) if seen == name => Self::Name(seen),
            _ => Self::Conflict,
        };
    }

    fn name(&self) -> Option<&str> {
        match self {
            Self::Name(name) => Some(name),
            _ => None,
        }
    }
}

/// What a setter sets: `color` of `SetColor`.
fn set_name(function: &str) -> Option<String> {
    let name = function.strip_prefix("Set").or_else(|| function.strip_prefix("set"))?;
    (name.starts_with(|c: char| c.is_ascii_uppercase()) && crate::valid_source_name(name)).then(|| lower_first(name))
}

/// What an argument check says it checks: `serviceBag` of "No serviceBag",
/// `player` of "Bad player".
fn checked_name(message: &str) -> Option<String> {
    let (complaint, name) = message.split_once(' ')?;
    (matches!(complaint, "Bad" | "No" | "Missing" | "Invalid") && crate::valid_source_name(name)).then(|| lower_first(name))
}

/// The local an argument check tests: the only one among the operands and
/// arguments of its condition.
fn checked_local(condition: &RValue) -> Option<&RcLocal> {
    fn visit<'a>(value: &'a RValue, found: &mut Option<&'a RcLocal>) -> bool {
        match value {
            RValue::Local(local) => found.replace(local).is_none_or(|previous| previous == local),
            RValue::Call(call) | RValue::Select(Select::Call(call)) => call.arguments.iter().all(|argument| visit(argument, found)),
            RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) => {
                visit(&call.value, found) && call.arguments.iter().all(|argument| visit(argument, found))
            }
            RValue::Unary(unary) => visit(&unary.value, found),
            RValue::Binary(binary) => visit(&binary.left, found) && visit(&binary.right, found),
            RValue::Index(index) => visit(&index.left, found) && visit(&index.right, found),
            RValue::Literal(_) | RValue::Global(_) => true,
            _ => false,
        }
    }
    let mut found = None;
    visit(condition, &mut found).then_some(found).flatten()
}

/// `local` of `assert(local, message)`, or the local itself.
fn asserted_local(value: &RValue) -> Option<&RcLocal> {
    match value {
        RValue::Local(local) => Some(local),
        RValue::Call(call) | RValue::Select(Select::Call(call)) if global_name(&call.value) == Some("assert") => {
            call.arguments.first().and_then(RValue::as_local)
        }
        _ => None,
    }
}

/// The name of a class or a module: `Maid`, `RxBinderUtils`.
fn pascal_name(name: &str) -> Option<&str> {
    (crate::valid_source_name(name) && name.len() >= 2 && name.starts_with(|c: char| c.is_ascii_uppercase())
        && name.contains(|c: char| c.is_ascii_lowercase())).then_some(name)
}

/// The name a class gives of itself: `setmetatable({}, { __tostring =
/// function() return "Maid" end })`, as roblox-ts writes one.
fn metatable_name(value: &RValue) -> Option<String> {
    let (RValue::Call(call) | RValue::Select(Select::Call(call))) = value else { return None };
    let Some(RValue::Table(metatable)) = call.arguments.get(1).filter(|_| global_name(&call.value) == Some("setmetatable")) else { return None };
    let text = metatable.0.iter().find(|(key, _)| key.as_ref().and_then(string_literal) == Some("__tostring")).map(|(_, value)| value);
    let Some(RValue::Closure(text)) = text else { return None };
    let function = text.function.lock();
    let [Statement::Return(ret)] = function.body.0.as_slice() else { return None };
    let [name] = ret.values.as_slice() else { return None };
    string_literal(name).and_then(pascal_name).map(str::to_string)
}

fn note_object_name(key: &RValue, value: Option<&RValue>, entry: &mut LocalUsage) {
    if string_literal(key) == Some("ClassName") {
        entry.class_name.note(value.and_then(string_literal).and_then(pascal_name).map(str::to_string));
    }
    if string_literal(key) == Some("Name") {
        match value.and_then(string_literal).and_then(sanitize) {
            Some(name) => match &entry.object_name {
                None => entry.object_name = Some(name),
                Some(previous) if previous != &name => entry.object_name_conflict = true,
                _ => {}
            },
            None => entry.object_name_conflict = true,
        }
    } else if !matches!(key, RValue::Literal(_)) {
        entry.object_name_conflict = true;
    }
}

/// A direct store, assertion or literal fallback can name its source.
/// Refuse dynamic keys, computed arguments and conflicting destinations.
fn note_field_store(lvalue: &LValue, rvalue: Option<&RValue>, usage: &mut FxHashMap<usize, LocalUsage>) {
    let LValue::Index(index) = lvalue else {
        return;
    };
    if let RValue::Local(object) = &*index.left {
        note_object_name(&index.right, rvalue, usage.entry(local_ptr(object)).or_default());
    }
    let Some(key) = string_literal(&index.right) else {
        return;
    };
    let Some(local) = rvalue.and_then(field_parameter) else {
        return;
    };
    note_parameter_key(local, key, usage);
}

fn field_parameter(value: &RValue) -> Option<&RcLocal> {
    if let RValue::Binary(b) = value
        && b.operation == BinaryOperation::Or
        && matches!(&*b.right, RValue::Literal(_))
    {
        return b.left.as_local();
    }
    asserted_local(value)
}

fn note_parameter_key(local: &RcLocal, key: &str, usage: &mut FxHashMap<usize, LocalUsage>) {
    let entry = usage.entry(local_ptr(local)).or_default();
    match &entry.field_store_key {
        None => entry.field_store_key = Some(key.to_string()),
        Some(existing) if existing != key => entry.field_store_conflict = true,
        _ => {}
    }
}

/// Record the implied type of a `param or DEFAULT` fallback (LEFT operand is the
/// param). Only literal/empty-table defaults are classified — they are
/// unambiguous. Two different default types flag a conflict (refuse).
fn note_or_default(binary: &Binary, usage: &mut FxHashMap<usize, LocalUsage>) {
    if binary.operation != BinaryOperation::Or {
        return;
    }
    let RValue::Local(local) = &*binary.left else {
        return;
    };
    let tag = match &*binary.right {
        RValue::Literal(Literal::Number(_)) => "number",
        RValue::Literal(Literal::String(_)) => "string",
        RValue::Table(table) if table.0.is_empty() => "table",
        _ => return,
    };
    let entry = usage.entry(local_ptr(local)).or_default();
    match entry.or_default_type {
        None => entry.or_default_type = Some(tag),
        Some(existing) if existing != tag => entry.or_default_conflict = true,
        _ => {}
    }
}

/// Record a `typeof(x)`/`type(x)` guard's implied type for `x`, flagging a
/// conflict if a different type was already seen (so the namer refuses rather
/// than guess).
fn note_type_guard(binary: &Binary, usage: &mut FxHashMap<usize, LocalUsage>) {
    if !matches!(
        binary.operation,
        BinaryOperation::Equal | BinaryOperation::NotEqual
    ) {
        return;
    }
    let Some((local, type_name)) = type_guard_parts(binary) else {
        return;
    };
    let tag = type_tag(type_name);
    // Absence makes a role optional; it is not a competing value shape.
    if tag == "nil" { return; }
    let entry = usage.entry(local_ptr(local)).or_default();
    entry.typeof_non_callable |= !matches!(tag, "function" | "table");
    match entry.typeof_type {
        None => entry.typeof_type = Some(tag),
        Some(existing) if existing != tag => entry.typeof_conflict = true,
        _ => {}
    }
}

/// Whether an index key is a Fusion special key: a local/global named
/// `Children`/`children`, or a call to `OnEvent`/`OnChange`/`Out`/`Ref`/
/// `Attribute*` (any case), all of which only ever key a props table.
fn is_props_special_key(key: &RValue, aliases: &FxHashMap<usize, String>) -> bool {
    const KEY_LOCALS: &[&str] = &["Children"];
    const KEY_CALLS: &[&str] = &[
        "OnEvent", "OnChange", "Out", "Ref", "Attribute", "AttributeChange", "AttributeOut",
    ];
    // `local Children = Fusion.Children` binds the special key to a local whose
    // NAME is not assigned yet; its declaration field key is the identity.
    let local_key = |local: &RcLocal| aliases.get(&local_ptr(local)).cloned();
    match key {
        RValue::Local(local) => local_key(local).is_some_and(|name| KEY_LOCALS.contains(&name.as_str())),
        RValue::Index(index) => index_key(index).is_some_and(|name| KEY_LOCALS.contains(&name)),
        RValue::Call(call) | RValue::Select(Select::Call(call)) => match &*call.value {
            RValue::Local(local) => {
                local_key(local).is_some_and(|name| KEY_CALLS.contains(&name.as_str()))
            }
            RValue::Index(index) => index_key(index).is_some_and(|name| KEY_CALLS.contains(&name)),
            _ => false,
        },
        _ => false,
    }
}

/// `local x = Y.Key` declarations anywhere in the tree, keyed by the local:
/// the field key a module-level alias was bound to (`Children`, `OnEvent`).
fn gather_usage(
    block: &mut Block,
    in_loop: bool,
    aliases: &FxHashSet<usize>,
    field_aliases: &FxHashMap<usize, String>,
    callee_aliases: &FxHashMap<usize, RValue>,
    usage: &mut FxHashMap<usize, LocalUsage>,
) {
    let mut context = UsageContext {
        aliases,
        field_aliases,
        callee_aliases,
        counters: Vec::new(),
        returns: None,
        returned: None,
    };
    gather_usage_in(block, in_loop, &mut context, usage);
}

/// Read-only census context: the React `createElement` aliases, the
/// `local x = Y.Key` field aliases, and the stack of enclosing numeric-for
/// counters (for `t[i]` array-shape detection).
struct UsageContext<'a> {
    aliases: &'a FxHashSet<usize>,
    field_aliases: &'a FxHashMap<usize, String>,
    /// What the single-write `local floor = math.floor` aliases call.
    callee_aliases: &'a FxHashMap<usize, RValue>,
    counters: Vec<usize>,
    /// What the function being read is named to return (`rank` of `getRank`).
    returns: Option<String>,
    /// What its `return`s give: nothing yet, one local each time, or more.
    returned: Option<Option<usize>>,
}

/// What a function named for what it gets returns: `rank` of `getRank`,
/// `sortedTiers` of `Module:GetSortedTiers`.
fn returned_noun(function: &str) -> Option<String> {
    helper_result_noun(function.rsplit(['.', ':']).next()?)
}

/// A string-dispatch arm can name a local helper only when the entire arm
/// forwards its result. A call somewhere in a larger block is not evidence.
fn note_dispatch(node: &crate::If, usage: &mut FxHashMap<usize, LocalUsage>) {
    let RValue::Binary(test) = &node.condition else {
        return;
    };
    let arm = match test.operation {
        BinaryOperation::Equal => &node.then_block,
        BinaryOperation::NotEqual => &node.else_block,
        _ => return,
    };
    let (key, label) = match (&*test.left, &*test.right) {
        (RValue::Local(key), value) | (value, RValue::Local(key)) => (key, value),
        _ => return,
    };
    let Some(label) = string_literal(label) else {
        return;
    };
    let tag = usage.entry(local_ptr(key)).or_default();
    tag.tested_labels = tag.tested_labels.saturating_add(1);
    let arm = arm.lock();
    let [Statement::Return(ret)] = &arm[..] else {
        return;
    };
    let [RValue::Call(call) | RValue::Select(Select::Call(call))] = &ret.values[..] else {
        return;
    };
    let RValue::Local(callee) = &*call.value else {
        return;
    };
    if callee == key {
        return;
    }
    let selector = usage.entry(local_ptr(key)).or_default();
    selector.dispatch_arms = selector.dispatch_arms.saturating_add(1);
    let handler = usage.entry(local_ptr(callee)).or_default();
    handler
        .dispatch_name
        .note((label.len() <= 32 && crate::valid_source_name(label)).then(|| label.to_owned()));
}

fn gather_usage_in(
    block: &mut Block,
    in_loop: bool,
    context: &mut UsageContext<'_>,
    usage: &mut FxHashMap<usize, LocalUsage>,
) {
    let aliases = context.aliases;
    if in_loop {
        note_search_results(block, usage);
    }
    for statement in &mut block.0 {
        // Complete this statement's facts before processing the collected child
        // functions, exactly as before, but discover them in the same traversal.
        let mut functions = Vec::new();
        statement.post_traverse_values(&mut |value| -> Option<()> {
            #[cfg(test)]
            preparation_tests::FUSED_USAGE_VALUES.with(|count| count.set(count.get() + 1));
            match value {
                Either::Right(RValue::Closure(closure)) => functions.push(closure.function.clone()),
                Either::Right(RValue::Index(index)) => {
                    if let RValue::Local(key) = &*index.right {
                        usage.entry(local_ptr(key)).or_default().used_as_key = true;
                    }
                    if let RValue::Local(local) = &*index.left {
                        let entry = usage.entry(local_ptr(local)).or_default();
                        match string_literal(&index.right) {
                            Some(key) => {
                                if !entry.string_fields_read.contains(key) {
                                    entry.string_fields_read.insert(key.to_string());
                                }
                            }
                            None => {
                                // Reading only the last element via sequence[#sequence]
                                // is stack-like, not evidence for an indexed record set.
                                if !matches!(&*index.right, RValue::Unary(u) if u.operation == UnaryOperation::Length) {
                                    entry.reads_by_index = true;
                                }
                                entry.dynamic_indexed = true;
                                let numeric_key = match &*index.right {
                                    RValue::Literal(Literal::Number(_)) => true,
                                    RValue::Local(key) => context.counters.contains(&local_ptr(key)),
                                    _ => false,
                                };
                                if numeric_key {
                                    entry.numeric_indexed = true;
                                }
                                if is_props_special_key(&index.right, context.field_aliases) {
                                    entry.props_key_indexed = true;
                                }
                            }
                        }
                    }
                }
                Either::Right(RValue::Unary(unary)) => {
                    if unary.operation == UnaryOperation::Length
                        && let RValue::Local(local) = &*unary.value
                    {
                        usage.entry(local_ptr(local)).or_default().length_taken = true;
                    }
                }
                Either::Left(crate::LValue::Index(index)) => {
                    if let RValue::Local(key) = &*index.right {
                        usage.entry(local_ptr(key)).or_default().used_as_key = true;
                    }
                    if let RValue::Local(local) = &*index.left {
                        let entry = usage.entry(local_ptr(local)).or_default();
                        match string_literal(&index.right) {
                            Some(_) => entry.field_written = true,
                            None => {
                                entry.dynamic_indexed = true;
                                if matches!(&*index.right, RValue::Literal(Literal::Number(_)))
                                    || matches!(&*index.right, RValue::Local(key) if context.counters.contains(&local_ptr(key)))
                                {
                                    entry.numeric_indexed = true;
                                }
                            }
                        }
                    }
                }
                Either::Right(RValue::Call(call))
                | Either::Right(RValue::Select(Select::Call(call))) => {
                    note_call_usage(call, in_loop, aliases, context.callee_aliases, usage)
                }
                Either::Right(RValue::Table(table)) => {
                    for (key, val) in &table.0 {
                        if let Some(key) = key.as_ref().and_then(string_literal)
                            && matches!(val, RValue::Binary(_))
                            && let Some(local) = field_parameter(val)
                        {
                            note_parameter_key(local, key, usage);
                        }
                        if let (Some(key), RValue::Local(local)) = (key.as_ref(), val)
                            && let Some(key) = string_literal(key)
                            && is_callback_key(key)
                        {
                            note_callback_name(local, key.to_string(), usage);
                        }
                    }
                }
                Either::Right(RValue::MethodCall(method_call))
                | Either::Right(RValue::Select(Select::MethodCall(method_call))) => {
                    note_method_usage(method_call, usage);
                }
                Either::Right(RValue::Binary(binary)) => {
                    note_type_guard(binary, usage);
                    note_or_default(binary, usage);
                    note_elapsed_clock_base(binary, usage);
                    if matches!(binary.operation, BinaryOperation::Equal | BinaryOperation::NotEqual)
                        && let (RValue::Local(left), RValue::Local(right)) = (&*binary.left, &*binary.right)
                    {
                        usage.entry(local_ptr(left)).or_default().compared_with.insert(local_ptr(right));
                        usage.entry(local_ptr(right)).or_default().compared_with.insert(local_ptr(left));
                    }
                }
                _ => {}
            }
            None
        });

        match &*statement {
            Statement::Call(call) => note_call_usage(call, in_loop, aliases, context.callee_aliases, usage),
            Statement::MethodCall(method_call) => note_method_usage(method_call, usage),
            Statement::Assign(assign) => {
                note_field_declaration(assign, usage);
                for (index, lvalue) in assign.left.iter().enumerate() {
                    let rvalue = assign.right.get(index);
                    note_field_store(lvalue, rvalue, usage);
                    let Some(rvalue) = rvalue else { continue; };
                    if let LValue::Local(local) = lvalue {
                        note_local_write(local, rvalue, context.callee_aliases, usage);
                    }
                    if let crate::LValue::Index(index) = lvalue
                        && let RValue::Local(local) = &*index.left
                    {
                        if string_literal(&index.right).is_none() {
                            note_collection_fill(local, rvalue, usage);
                            note_map_key(local, &index.right, usage);
                        } else {
                            usage.entry(local_ptr(local)).or_default().other_fill = true;
                        }
                        let create_element = is_create_element_call(rvalue, aliases);
                        let entry = usage.entry(local_ptr(local)).or_default();
                        if in_loop {
                            entry.keyed_assign_in_loop = true;
                        }
                        if create_element {
                            entry.create_element_fill_count += 1;
                            if in_loop {
                                entry.create_element_fill_in_loop = true;
                            }
                        }
                    }
                }
                if assign
                    .right
                    .last()
                    .is_some_and(|value| matches!(value, RValue::Select(_) | RValue::VarArg(_)))
                {
                    for lvalue in assign.left.iter().skip(assign.right.len()) {
                        if let LValue::Local(local) = lvalue {
                            note_unknown_local_write(local, usage);
                        }
                    }
                }
            }
            Statement::Return(ret) => {
                if ret.values.len() != 1 {
                    context.returned = Some(None);
                }
                for value in &ret.values {
                    // `return self:constructor(...) or self` returns it too.
                    let value = match value {
                        RValue::Binary(Binary { left: box RValue::MethodCall(call) | box RValue::Select(Select::MethodCall(call)),
                            right, operation: BinaryOperation::Or, .. }) if call.value == *right => &**right,
                        value => value,
                    };
                    if let RValue::Local(local) = value {
                        usage.entry(local_ptr(local)).or_default().returned = true;
                    }
                    // `return cached or 0`: what is returned, with a default.
                    let value = match value {
                        RValue::Binary(Binary { left, operation: BinaryOperation::Or, .. }) => &**left,
                        value => value,
                    };
                    let local = match (value, ret.values.len()) {
                        (RValue::Local(local), 1) => Some(local_ptr(local)),
                        _ => None,
                    };
                    context.returned = Some(match context.returned {
                        None => local,
                        Some(seen) => seen.filter(|seen| Some(*seen) == local),
                    });
                }
            }
            Statement::GenericFor(generic_for) => {
                for rvalue in &generic_for.right {
                    if let RValue::Local(local) = unwrap_iter_arg(rvalue, context.callee_aliases) {
                        usage.entry(local_ptr(local)).or_default().iterated = true;
                    }
                }
            }
            Statement::If(node) => {
                note_dispatch(node, usage);
                note_guards(&node.condition, usage);
            }
            Statement::While(node) => note_guards(&node.condition, usage),
            Statement::Repeat(node) => note_guards(&node.condition, usage),
            _ => {}
        }

        // Recurse: closures reset the loop context; loops set it.
        for function in functions {
            let mut function = function.lock();
            for parameter in &function.parameters {
                usage.entry(local_ptr(parameter)).or_default().incoming_parameter = true;
            }
            let returns = std::mem::replace(&mut context.returns, function.name.as_deref().and_then(returned_noun));
            let returned = context.returned.take();
            gather_usage_in(&mut function.body, false, context, usage);
            if let (Some(noun), Some(Some(local))) = (&context.returns, context.returned) {
                usage.entry(local).or_default().returned_as.note(Some(noun.clone()));
            }
            context.returns = returns;
            context.returned = returned;
        }
        match &*statement {
            Statement::If(r#if) => {
                gather_usage_in(&mut r#if.then_block.lock(), in_loop, context, usage);
                gather_usage_in(&mut r#if.else_block.lock(), in_loop, context, usage);
            }
            Statement::While(r#while) => {
                gather_usage_in(&mut r#while.block.lock(), true, context, usage)
            }
            Statement::Repeat(repeat) => {
                gather_usage_in(&mut repeat.block.lock(), true, context, usage)
            }
            Statement::NumericFor(numeric_for) => {
                context.counters.push(local_ptr(&numeric_for.counter));
                gather_usage_in(&mut numeric_for.block.lock(), true, context, usage);
                context.counters.pop();
            }
            Statement::GenericFor(generic_for) => {
                gather_usage_in(&mut generic_for.block.lock(), true, context, usage)
            }
            _ => {}
        }
    }
}

/// The local of a `local v` / `local v = nil` empty declaration (the shape a
/// `conditional_expressions` diamond temp is declared with). Mirrors that pass's
/// `candidate_decl` (conditional_expressions.rs:141).
fn empty_decl_local(statement: &Statement) -> Option<RcLocal> {
    let Statement::Assign(assign) = statement else {
        return None;
    };
    if !assign.prefix || assign.parallel || assign.left.len() != 1 {
        return None;
    }
    if !(assign.right.is_empty()
        || matches!(assign.right.as_slice(), [RValue::Literal(Literal::Nil)]))
    {
        return None;
    }
    assign.left[0].as_local().cloned()
}

/// Whether `block` is exactly `[local? assigned-to `local`]` — one non-prefix
/// single assignment to `local` (an `if`/`else` arm of a diamond). Mirrors
/// `single_local_assignment_value` (conditional_expressions.rs:165).
fn arm_assigns_only(block: &Block, local: &RcLocal) -> bool {
    let [Statement::Assign(assign)] = block.0.as_slice() else {
        return false;
    };
    !assign.prefix
        && !assign.parallel
        && assign.left.len() == 1
        && assign.right.len() == 1
        && assign.left[0].as_local() == Some(local)
}

/// Collect the locals that look like `conditional_expressions` ternary-collapse
/// candidates: a `local v` empty decl, an `if` immediately after whose then/else
/// arms each *solely* assign `v`, and a use of `v` in the *immediately* following
/// statement. Naming such a temp from an arm RHS would make `is_generated_temp(v)`
/// false and suppress the collapse (+lines), so it must keep its generated name.
/// The strict adjacency is what keeps a 3-write/1-read temp whose use is NOT
/// adjacent (so it never collapses) nameable — e.g.
/// `local cFrame; if .. end; local a; local b; use(cFrame*a*b)`.
///
/// This is a deliberately CONSERVATIVE SUPERSET of what the pass actually
/// collapses: it does not mirror the pass's `replaceable_direct_rvalue_read_count
/// == 1` / `classify_replaceable_use` / `contains_unsupported_value` /
/// `complexity_allowed` gates (conditional_expressions.rs:110-124). So a few
/// adjacent-but-non-collapsible shapes (an `if v then`/`v.f = x` use, a
/// Closure/VarArg or over-complex arm) are over-matched: naming is suppressed and
/// the local keeps its `vN` name even though it survives. That is a pure
/// readability trade (never a semantic change, never +lines) on the safe side —
/// suppressing a name can only ever ENABLE a collapse, never break one.
#[cfg(test)]
fn collect_collapse_candidates(block: &mut Block, out: &mut FxHashSet<usize>) {
    let len = block.0.len();
    for i in 0..len {
        if i + 2 < len
            && let Some(local) = empty_decl_local(&block.0[i])
            && let Statement::If(r#if) = &block.0[i + 1]
            && arm_assigns_only(&r#if.then_block.lock(), &local)
            && arm_assigns_only(&r#if.else_block.lock(), &local)
            && block.0[i + 2].values_read().iter().any(|r| **r == local)
        {
            out.insert(local_ptr(&local));
        }
    }
    // Recurse into every nested block (the diamond may sit inside a branch,
    // loop, or closure body).
    for statement in &mut block.0 {
        let mut functions = Vec::new();
        statement.post_traverse_values(&mut |value| -> Option<()> {
            if let Either::Right(RValue::Closure(closure)) = value {
                functions.push(closure.function.clone());
            }
            None
        });
        for function in functions {
            collect_collapse_candidates(&mut function.lock().body, out);
        }
        match statement {
            Statement::If(r#if) => {
                collect_collapse_candidates(&mut r#if.then_block.lock(), out);
                collect_collapse_candidates(&mut r#if.else_block.lock(), out);
            }
            Statement::While(r#while) => {
                collect_collapse_candidates(&mut r#while.block.lock(), out)
            }
            Statement::Repeat(repeat) => collect_collapse_candidates(&mut repeat.block.lock(), out),
            Statement::NumericFor(nf) => collect_collapse_candidates(&mut nf.block.lock(), out),
            Statement::GenericFor(gf) => collect_collapse_candidates(&mut gf.block.lock(), out),
            _ => {}
        }
    }
}

/// Parameter metadata stays unchanged until naming applies its results. Keep
/// identities instead of owners, including through call-site consensus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ParameterIdentity { ptr: usize, stable_id: u64 }
impl ParameterIdentity {
    fn of(local: &RcLocal) -> Self { Self { ptr: local_ptr(local), stable_id: local.stable_id() } }
}
type FunctionDefinitions = FxHashMap<usize, Vec<ParameterIdentity>>;

/// The parameters of each function stored under a field name; `None` for a
/// name stored under twice.
type Methods = FxHashMap<Vec<u8>, Option<Vec<ParameterIdentity>>>;

fn define_method(methods: &mut Methods, key: &RValue, value: &RValue) {
    if let (RValue::Literal(Literal::String(name)), RValue::Closure(closure)) = (key, value) {
        let parameters = closure.function.lock().parameters.iter().map(ParameterIdentity::of).collect();
        methods.entry(name.clone()).and_modify(|known| *known = None).or_insert(Some(parameters));
    }
}

// Distinct historical selectors are deliberately kept distinct. The usage and
// field-alias censuses enter every closure, store addresses included
// (`t[function() x = 1 end] = v` reads and writes `x`), while definition
// discovery excludes internal loop markers.
#[derive(Clone, Copy)]
struct PreparationDomains { usage: bool, reads: bool, definitions: bool }

/// One read-only occurrence walk for naming prerequisites. The explicit domains
/// preserve historical selector differences; no fact survives this naming call.
/// All retained identities are numeric, so unused-local ownership stays exact.
#[derive(Default)]
struct NamingPreparation {
    create_element_aliases: FxHashSet<usize>,
    collapse_candidates: FxHashSet<usize>,
    class_signal_locals: FxHashSet<usize>,
    field_aliases: FxHashMap<usize, String>,
    callee_aliases: FxHashMap<usize, RValue>,
    counts: FxHashMap<usize, Usage>,
    identities: Option<FxHashMap<usize, u64>>,
    definitions: FunctionDefinitions,
    invalid_definitions: FxHashSet<usize>,
    /// The statements creating closures, by address, which stay in place
    /// while locals are named: few do, and nothing else is asked of the rest.
    creating: Option<FxHashSet<usize>>,
    /// Where each function is created in one place, as this walk meets it.
    methods: Option<Methods>,
    created: bool,
}

impl NamingPreparation {
    #[cfg(test)]
    fn collect(block: &Block) -> Self { Self::for_naming(block, false) }

    fn for_naming(block: &Block, collect_evidence: bool) -> Self {
        let mut result = Self { identities: collect_evidence.then(FxHashMap::default), creating: Some(FxHashSet::default()),
            methods: crate::functions::unshared(block).then(Methods::default), ..Self::default() };
        result.block(block, PreparationDomains { usage: true, reads: true, definitions: true });
        result.definitions.retain(|binder, _| !result.invalid_definitions.contains(binder));
        result.invalid_definitions = FxHashSet::default();
        result
    }

    fn usage(&mut self, local: &RcLocal) -> &mut Usage {
        let ptr = local_ptr(local);
        if let Some(identities) = &mut self.identities { identities.entry(ptr).or_insert(local.stable_id()); }
        self.counts.entry(ptr).or_default()
    }

    fn call(&mut self, call: &Call) {
        if global_name(&call.value) == Some("setmetatable")
            && let Some(RValue::Local(meta)) = call.arguments.get(1) {
            self.class_signal_locals.insert(local_ptr(meta));
        }
    }

    fn method(&mut self, call: &MethodCall) {
        if let RValue::Local(receiver) = &*call.value { self.class_signal_locals.insert(local_ptr(receiver)); }
    }

    fn expression(&mut self, value: &RValue, domains: PreparationDomains) {
        #[cfg(test)]
        preparation_tests::FUSED_EXPRESSIONS.with(|count| count.set(count.get() + 1));
        match value {
            RValue::Local(local) if domains.usage && domains.reads => self.usage(local).reads += 1,
            RValue::Closure(closure) => {
                self.created = true;
                if domains.usage {
                    for upvalue in &closure.upvalues {
                        let (crate::Upvalue::Copy(local) | crate::Upvalue::Ref(local)) = upvalue;
                        let usage = self.usage(local);
                        usage.reads += usize::from(domains.reads);
                        usage.captured = true;
                    }
                }
                // No deduplication: shared bodies contribute once per occurrence,
                // and an indexed-LHS occurrence can have different active domains.
                self.block(&closure.function.lock().body, domains);
            }
            RValue::Call(call) | RValue::Select(Select::Call(call)) => self.call(call),
            RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) => self.method(call),
            RValue::Table(table) => if let Some(methods) = &mut self.methods {
                for (key, value) in &table.0 {
                    if let Some(key) = key { define_method(methods, key, value); }
                }
            },
            _ => {}
        }
        value.visit_rvalues(&mut |child| { self.expression(child, domains); true });
    }

    fn definitions(&mut self, assign: &crate::Assign) {
        let multi_tail = assign.right.last().is_some_and(|value| matches!(value, RValue::Select(_) | RValue::VarArg(_)));
        for (index, left) in assign.left.iter().enumerate() {
            let LValue::Local(binder) = left else { continue; };
            let ptr = local_ptr(binder);
            match assign.right.get(index) {
                Some(RValue::Closure(closure)) => {
                    let parameters = closure.function.lock().parameters.iter().map(ParameterIdentity::of).collect();
                    if self.definitions.insert(ptr, parameters).is_some() { self.invalid_definitions.insert(ptr); }
                }
                Some(RValue::Literal(Literal::Nil)) if assign.prefix => {}
                None if assign.prefix && !multi_tail => {}
                _ => { self.invalid_definitions.insert(ptr); }
            }
        }
    }

    fn block(&mut self, block: &Block, domains: PreparationDomains) {
        #[cfg(test)]
        preparation_tests::FUSED_STATEMENTS.with(|count| count.set(count.get() + block.len()));
        for window in block.windows(3) {
            if let Some(local) = empty_decl_local(&window[0])
                && let Statement::If(branch) = &window[1]
                && arm_assigns_only(&branch.then_block.lock(), &local)
                && arm_assigns_only(&branch.else_block.lock(), &local)
                && window[2].any_local_read(&mut |read| read == &local) {
                self.collapse_candidates.insert(local_ptr(&local));
            }
        }
        for statement in block.iter() {
            let marker = matches!(statement, Statement::NumForInit(_) | Statement::NumForNext(_)
                | Statement::GenericForInit(_) | Statement::GenericForNext(_));
            // The other statements read the locals in their expressions alone.
            let reads = !marker && !matches!(statement, Statement::SetList(_));
            if domains.usage {
                if !reads {
                    statement.visit_local_reads(&mut |local| { self.usage(local).reads += 1; true });
                }
                statement.visit_local_writes(&mut |local| { self.usage(local).writes += 1; true });
            }
            if let Statement::Assign(assign) = statement {
                if domains.definitions { self.definitions(assign); }
                if let Some(methods) = &mut self.methods {
                    for (left, right) in assign.left.iter().zip(&assign.right) {
                        if let LValue::Index(index) = left { define_method(methods, &index.right, right); }
                    }
                }
                if assign.prefix {
                    for (left, right) in assign.left.iter().zip(&assign.right) {
                        if domains.usage && let LValue::Local(local) = left && let Some(callee) = alias_callee(right) {
                            self.callee_aliases.insert(local_ptr(local), callee);
                        }
                        if let LValue::Local(local) = left && let RValue::Index(index) = right {
                            if domains.usage && let Some(key) = index_key(index) {
                                self.field_aliases.insert(local_ptr(local), key.to_string());
                            }
                            if index_key(index) == Some("createElement") {
                                self.create_element_aliases.insert(local_ptr(local));
                            }
                        }
                    }
                }
            }
            match statement {
                Statement::Call(call) => self.call(call),
                Statement::MethodCall(call) => self.method(call),
                _ => {}
            }
            let created = std::mem::take(&mut self.created);
            let rhs_domains = PreparationDomains { usage: domains.usage, reads, definitions: domains.definitions && !marker };
            // This one marker's old alias/capture selector intentionally differs
            // from Traverse. Keep its counter/limit/step order, including aliases
            // overwritten by closure bodies in either operand.
            if let Statement::NumForNext(next) = statement {
                self.expression(&next.counter.1, rhs_domains);
                self.expression(&next.limit, rhs_domains);
                self.expression(&next.step, rhs_domains);
            } else {
                statement.visit_rvalues(&mut |right| { self.expression(right, rhs_domains); true });
            }
            let lhs_domains = PreparationDomains { usage: domains.usage, reads,
                definitions: domains.definitions && matches!(statement, Statement::Assign(_)) };
            statement.visit_lvalues(&mut |left| {
                left.visit_rvalues(&mut |value| { self.expression(value, lhs_domains); true });
                true
            });
            if std::mem::replace(&mut self.created, created) && let Some(creating) = &mut self.creating {
                creating.insert(std::ptr::from_ref(statement).addr());
            }
            match statement {
                Statement::If(node) => {
                    self.block(&node.then_block.lock(), domains);
                    self.block(&node.else_block.lock(), domains);
                }
                Statement::While(node) => self.block(&node.block.lock(), domains),
                Statement::Repeat(node) => self.block(&node.block.lock(), domains),
                Statement::NumericFor(node) => self.block(&node.block.lock(), domains),
                Statement::GenericFor(node) => self.block(&node.block.lock(), domains),
                _ => {}
            }
        }
    }
}

fn rewind_scope_suffixes(cursors: &mut FxHashMap<String, usize>, released: &str) {
    let bytes = released.as_bytes();
    let mut split = bytes.len();
    while split > 0 && bytes[split - 1].is_ascii_digit() {
        split -= 1;
        // `name_spelling::suffixed` never produces a leading zero, and
        // separates the counter of a base ending in a digit with `_`.
        if bytes[split] != b'0'
            && let Ok(suffix) = released[split..].parse::<usize>()
            && suffix >= 2
        {
            let base = match released[..split].strip_suffix('_') {
                Some(base) if base.ends_with(|c: char| c.is_ascii_digit()) => base,
                _ => &released[..split],
            };
            if let Some(cursor) = cursors.get_mut(base) {
                *cursor = (*cursor).min(suffix);
            }
        }
    }
}

struct Namer {
    /// The names the bytecode gives the local functions declared in each
    /// function or below it, by the function's address (0: the script).
    /// Such a name is a fact: a local named by a guess leaves it alone.
    function_names: FxHashMap<usize, Vec<String>>,
    /// The functions being read, the script first.
    function_stack: Vec<usize>,
    /// The locals holding a function the bytecode names.
    named_functions: FxHashSet<usize>,
    /// [`NamingPreparation::creating`].
    creating: Option<FxHashSet<usize>>,
    rename: bool,
    dont_reuse_var: bool,
    /// The global vector constants print through (`vector` or `Vector3`).
    vector_global: &'static str,
    module_hint: Option<String>,
    /// Names that may not currently be assigned to a local: every global
    /// referenced in the program (added once in `collect`, kept reserved
    /// program-wide so a referenced global is never shadowed) plus the names of
    /// every local that is CURRENTLY in scope. Lexically scoped names are added
    /// when a scope is entered and released (via `release`) when it ends, so two
    /// locals in disjoint/sibling scopes may reuse the same base name while two
    /// simultaneously-visible locals never collide.
    reserved: crate::FxIndexSet<String>,
    /// Names already assigned in this file when `dont_reuse_var` is enabled.
    /// Regular locals consult this set. Loop header locals add to it, but do not
    /// consult it, so sibling `for i` / `for k, v` loops stay idiomatic while
    /// later regular locals still avoid those names.
    used_file_names: FxHashSet<String>,
    /// Next suffix to try for a base in `dont_reuse_var` mode, avoiding repeated
    /// scans through `v2`, `v3`, ... in large files.
    next_file_suffix: FxHashMap<String, usize>,
    /// Scope-reusable suffix cursors; releasing a spelling restores every
    /// matching base's cursor, including bases that themselves end in digits.
    next_scope_suffix: FxHashMap<String, usize>,
    /// Preferred base name for a local, keyed by `local_ptr`.
    hints: FxHashMap<usize, Hint>,
    evidence: Option<crate::naming_evidence::Collector>,
    evidence_rule: &'static str,
    /// Broader context names that are safer than a narrow type name when usage
    /// proves the same local may hold several unrelated Instance classes.
    context_hints: FxHashMap<usize, String>,
    /// Class families observed through `:IsA(...)`, used to avoid naming a
    /// mixed-class local after only the first branch that inspected it.
    isa_families: FxHashMap<usize, String>,
    isa_conflicts: FxHashSet<usize>,
    isa_derived_hints: FxHashMap<usize, String>,
    /// Exact `Instance.new("Class")` assignment consensus. This is gathered
    /// across all writes before any class hint is applied, so branch traversal
    /// order cannot choose a misleading first class.
    instance_assignment_hints: FxHashMap<usize, String>,
    instance_assignment_conflicts: FxHashSet<usize>,
    /// Root locals declared from a table literal. A root-level final return of
    /// one of these locals can safely use the script/module name.
    module_table_locals: FxHashSet<usize>,
    /// Locals holding a loaded module.
    loaded: FxHashSet<usize>,
    /// Locals that have already been named.
    named: FxHashSet<usize>,
    repeated_declaration: bool,
    /// Locals bound to a closure. Such a local keeps its (function-derived) name
    /// even when unused, so a recovered local function whose calls were inlined
    /// away by the Luau -O2 compiler reads as itself rather than `_`.
    closure_locals: FxHashSet<usize>,
    /// Per-local usage facts gathered before naming (see `LocalUsage`).
    usage: FxHashMap<usize, LocalUsage>,
    /// Locals aliased to `*.createElement` (see `collect_create_element_aliases`).
    create_element_aliases: FxHashSet<usize>,
    /// What the single-write `local floor = math.floor` aliases call.
    callee_aliases: FxHashMap<usize, RValue>,
    /// Read/write/capture counts, preserving the exact selectors and occurrence
    /// semantics of `inline_temps::collect_usage`, so `is_collapse_candidate`
    /// agrees bit-for-bit with the gate the elimination passes apply. Keyed by `local_ptr` (the
    /// Arc *address*), NOT `RcLocal` — holding an `RcLocal` here would keep a
    /// strong Arc clone alive for every local, inflating `Arc::count` and
    /// breaking `name_one`'s unused-local detection (`Arc::count == 1` -> `_`).
    /// See the note on `local_ptr`.
    counts: FxHashMap<usize, Usage>,
    /// Declaration temps with a MOVABLE RHS in exactly the single-use shape the
    /// later temp-inline / copy-cleanup passes fold away. Naming one of these
    /// from whole-tree facts (a collection fill, a counter) would keep it alive
    /// (+1 line), so `usage_based_hints` skips them — the fact then lands on
    /// nothing, and the copy disappears as before.
    movable_temp_locals: FxHashSet<usize>,
    /// How many enclosing functions (innermost first) have a first parameter
    /// used like an object (`p.field`, `p:method()`): a method candidate whose
    /// `p0` the later `recover_methods` pass may rename to `self`. Declaring a
    /// `local self` inside such a body would defeat that recovery, so the
    /// constructor `self` name is only minted at depth 0.
    receiver_like_depth: usize,
    /// Whether `collect` is currently walking the chunk's root block.
    at_root: bool,
    /// Locals matching the EXACT structural shape `conditional_expressions`
    /// collapses (`local v; if c then v=A else v=B end; use(v)` — adjacent).
    /// See `collect_collapse_candidates`.
    collapse_candidates: FxHashSet<usize>,
    /// Chunk-root aliases of a handle's PascalCase member: the name the member
    /// derives and its source spelling (see `root_alias_spelling`).
    root_spellings: FxHashMap<usize, (String, String)>,
    /// Locals carrying an OOP "class" signal (`setmetatable(_, X)`
    /// or a colon-call `X:m()`). Combined with an empty-
    /// table declaration `local X = {}` to name the class table `class`.
    /// See `collect_class_signals`.
    class_signal_locals: FxHashSet<usize>,
}

struct ParamConsensus {
    calls: usize,
    names: Vec<Option<Hint>>,
    valid: Vec<bool>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum ReusePolicy {
    FileUnique,
    LoopReusable,
}

/// The spelling of a declared local nothing reads. Its value is still
/// evaluated, so a name with strong evidence says what was read, as source
/// does: `local _player = data.Player`, or for a chunk's header import
/// exactly the source spelling (`local OnEvent = Fusion.OnEvent`, unused).
#[derive(Clone, Copy, Eq, PartialEq)]
enum UnusedSpelling {
    /// `_`: parameters, loop variables, tuple slots, weak evidence.
    Underscore,
    /// `_` and the hint: `local _contentScale = merged.ContentScale or 1`.
    Hinted,
    /// The hint as is, for a chunk-root `require`, `GetService` or field alias.
    SourceSpelled,
}

impl Namer {
    /// Whether `local` is a `conditional_expressions` ternary-collapse candidate
    /// — the exact gate that pass applies (`reads == 1 && writes == 3 &&
    /// !captured`, conditional_expressions.rs:99). Such a temp (`local v; if c
    /// then v = A else v = B end; use(v)`) must keep its generated `vN` name so
    /// `is_generated_temp(v)` stays true and the collapse fires; naming it from
    /// an arm RHS would suppress the collapse and leave the expanded if-else
    /// (+lines). Counts are stable between here and that pass (only recover_methods
    /// and a movable-temp inline run in between, neither of which alters a
    /// 3-write temp's read/write counts).
    fn is_collapse_candidate(&self, ptr: usize) -> bool {
        // Both the count gate (what the pass tests) AND the exact adjacency
        // structure must hold. The structural set keeps a 3-write/1-read temp
        // whose use is NOT adjacent (so it never actually collapses) nameable.
        self.collapse_candidates.contains(&ptr)
            && self
                .counts
                .get(&ptr)
                .is_some_and(|u| u.reads == 1 && u.writes == 3 && !u.captured)
    }

    #[track_caller]
    fn set_hint_ptr(&mut self, ptr: usize, name: String, score: u8) {
        self.set_hint_ptr_with_role(ptr, name, score, NameRole::Noun);
    }

    #[track_caller]
    fn set_hint_ptr_with_role(&mut self, ptr: usize, name: String, score: u8, role: NameRole) {
        // A keyword spelled from a field or a type (`End1` -> `end`) names nothing.
        if crate::local::reserved_identifier(&name) {
            return;
        }
        if let Some(evidence) = &mut self.evidence {
            evidence.record(ptr, &name, score, self.evidence_rule, std::panic::Location::caller());
        }
        // `MEDAL_TRACE_NAMES=1`: every name proposed, its score and the rule
        // (source line) that proposed it; the highest score wins.
        if crate::env_flag!("MEDAL_TRACE_NAMES") {
            eprintln!("NAME {name} score={score} local={ptr:x} rule={} at {}", self.evidence_rule, std::panic::Location::caller());
        }
        let replace = match self.hints.get(&ptr) {
            Some(existing) => (crate::NameTier::from_priority(score), score)
                > (crate::NameTier::from_priority(existing.score), existing.score),
            None => true,
        };
        if replace {
            self.hints.insert(ptr, Hint { name, score, role });
        }
    }

    #[track_caller]
    fn set_hint(&mut self, local: &RcLocal, name: String, score: u8) {
        if let Some(evidence) = &mut self.evidence {
            evidence.register(local_ptr(local), local.stable_id());
        }
        self.set_hint_ptr(local_ptr(local), name, score);
    }

    #[track_caller]
    fn set_hint_str(&mut self, local: &RcLocal, name: &'static str, score: u8) {
        self.set_hint(local, name.to_string(), score);
    }

    #[track_caller]
    fn set_context_hint_str(&mut self, local: &RcLocal, name: &'static str, score: u8) {
        self.context_hints
            .insert(local_ptr(local), name.to_string());
        self.set_hint_str(local, name, score);
    }

    #[track_caller]
    fn set_isa_derived_hint(&mut self, local: &RcLocal, name: String, score: u8) {
        let ptr = local_ptr(local);
        self.set_hint_ptr(ptr, name.clone(), score);
        if self
            .hints
            .get(&ptr)
            .is_some_and(|hint| hint.score == score && hint.name == name)
        {
            self.isa_derived_hints.insert(ptr, name);
        }
    }

    fn note_instance_assignment(&mut self, local: &RcLocal, name: String) {
        let ptr = local_ptr(local);
        match self.instance_assignment_hints.get(&ptr) {
            None => {
                self.instance_assignment_hints.insert(ptr, name);
            }
            Some(existing) if existing != &name => {
                self.instance_assignment_conflicts.insert(ptr);
            }
            _ => {}
        }
    }

    fn set_isa_hint(&mut self, local: &RcLocal, class_name: &str) {
        let Some(hint) = class_name_hint(class_name) else {
            return;
        };

        let ptr = local_ptr(local);
        let family = class_hint_family(class_name);
        if self.isa_conflicts.contains(&ptr) {
            return;
        }
        if let Some(existing_family) = self.isa_families.get(&ptr) {
            if existing_family != &family {
                self.isa_conflicts.insert(ptr);
                if let Some(derived) = self.isa_derived_hints.remove(&ptr)
                    && self
                        .hints
                        .get(&ptr)
                        .is_some_and(|hint| hint.score <= 56 && hint.name == derived)
                {
                    self.hints.remove(&ptr);
                    if let Some(evidence) = &mut self.evidence {
                        evidence.invalidate(ptr, "conflicting_IsA_families");
                    }
                }
                if let Some(fallback) = self.context_hints.get(&ptr).cloned() {
                    self.set_hint(local, fallback, 56);
                } else {
                    // Checked against unrelated classes: still certainly an
                    // Instance, so say exactly that.
                    self.set_hint_str(local, "instance", 41);
                }
                return;
            }
            if self
                .isa_derived_hints
                .get(&ptr)
                .is_some_and(|existing| existing != &hint)
            {
                // Several concrete classes from one semantic family should use
                // the honest family name (`ParticleEmitter|Beam` -> `effect`),
                // never whichever `:IsA` happened to be visited first.
                self.set_isa_derived_hint(local, family.clone(), 56);
                return;
            }
        } else {
            self.isa_families.insert(ptr, family);
        }

        self.set_isa_derived_hint(local, hint, 55);
    }

    fn hint_name(&self, local: &RcLocal) -> Option<&str> {
        self.hints
            .get(&local_ptr(local))
            .map(|hint| hint.name.as_str())
    }

    fn local_known_name(&self, local: &RcLocal) -> Option<String> {
        current_name(local).or_else(|| self.hint_name(local).map(str::to_string))
    }

    fn resolve_fill_source(&self, source: &FillSource) -> Option<Hint> {
        let hint = match source {
            FillSource::Static(hint) => hint.clone(),
            FillSource::Local(ptr) => self.hints.get(ptr)?.clone(),
        };
        (!is_generic_semantic_name(&hint.name)).then_some(hint)
    }

    fn unanimous_fill_name(&self, sources: &FxHashSet<FillSource>) -> Option<Hint> {
        // A constructed object's name (`self`/`object`) says nothing about
        // the collection it is pushed into (`selfs` is not a word).
        let mut result: Option<Hint> = None;
        for source in sources {
            let hint = self.resolve_fill_source(source)?;
            if hint.role != NameRole::Noun || hint.score <= TYPE_HINT_SCORE { return None; }
            if matches!(hint.name.as_str(), "self" | "object") { return None; }
            match &mut result {
                None => result = Some(hint),
                Some(existing) if existing.name != hint.name => return None,
                Some(existing) => existing.score = existing.score.min(hint.score),
            }
        }
        result
    }

    /// Apply whole-tree state/container facts after `collect` has populated every
    /// RHS-derived hint. Deferring this step lets `map[k] = valueLocal` resolve
    /// `valueLocal` even when its declaration appears later in traversal order.
    fn usage_based_hints(&mut self) {
        let mut candidates = Vec::new();
        let mut copies = Vec::new();
        let ambiguous_instances: Vec<usize> = self
            .instance_assignment_hints
            .keys()
            .copied()
            .filter(|ptr| self.instance_assignment_conflicts.contains(ptr))
            .collect();
        for ptr in ambiguous_instances {
            // A lookup-derived class word (score 60) is no more trustworthy than
            // the conflicting constructor class. Remove it instead of letting
            // traversal order choose either concrete class.
            if self.hints.get(&ptr).is_some_and(|hint| hint.score <= 60) {
                self.hints.remove(&ptr);
                if let Some(evidence) = &mut self.evidence {
                    evidence.invalidate(ptr, "conflicting_Instance_constructors");
                }
            }
        }
        for (&ptr, name) in &self.instance_assignment_hints {
            if !self.instance_assignment_conflicts.contains(&ptr)
                && !self.collapse_candidates.contains(&ptr)
                && !self.movable_temp_locals.contains(&ptr)
                && !self
                    .usage
                    .get(&ptr)
                    .is_some_and(|usage| usage.unknown_value_write || usage.incoming_parameter)
            {
                candidates.push((ptr, name.clone(), 65, "instance_constructor_consensus"));
            }
        }
        for (&ptr, usage) in &self.usage {
            if !usage.object_name_conflict && !self.is_collapse_candidate(ptr)
                && !self.movable_temp_locals.contains(&ptr)
                && let Some(name) = &usage.object_name
            {
                candidates.push((ptr, name.clone(), 75, "literal_object_name"));
            }
            if self.collapse_candidates.contains(&ptr) || self.movable_temp_locals.contains(&ptr) {
                continue;
            }

            if !usage.unknown_semantic_fill
                && let Some(value) = self.unanimous_fill_name(&usage.collection_value_sources)
                && let Some(values) = pluralize(&value.name)
            {
                let key = (!usage.unknown_collection_key)
                    .then(|| self.unanimous_fill_name(&usage.collection_key_sources))
                    .flatten();
                let (name, score) = match key {
                    Some(key) if !name_ends_with_word(&values, &key.name) => {
                        (format!("{values}By{}", capitalize_first(&key.name)), 53.min(value.score).min(key.score))
                    }
                    _ => (values, 52.min(value.score)),
                };
                if let Some(name) = sanitize_preserve(&name) {
                    candidates.push((ptr, name, score, "collection_content_consensus"));
                }
            } else if !usage.unknown_semantic_fill
                && usage.collection_value_sources.iter().any(|source|
                    self.resolve_fill_source(source).is_some_and(|hint| hint.role == NameRole::Description))
            {
                // We know these are collected values, without inventing a noun
                // from a transform adjective. A returned loop result (35), API
                // slot or source role still outranks this neutral fallback.
                candidates.push((ptr, "values".to_string(), 30, "collection_transform_values"));
            }
            if usage.dispatch_arms >= 2 && usage.incoming_parameter {
                candidates.push((ptr, "action".to_string(), 38, "dispatch_selector"));
            } else if usage.tested_labels >= 3 && usage.indexed_source && !usage.used_as_callee && !usage.dynamic_indexed {
                candidates.push((ptr, "kind".to_string(), 29, "string_discriminant"));
            }
            if usage.used_as_key && usage.counter_updates > 0 && usage.counter_invalid_write
                && !usage.used_as_callee && !usage.dynamic_indexed && !usage.incoming_parameter
            {
                candidates.push((ptr, "index".to_string(), 29, "advancing_key"));
            }
            if usage.closure_assignment && usage.assignment_sources == 1
                && let Some(name) = usage.dispatch_name.name()
                && self.hints.get(&ptr).is_none_or(|h| h.name == "fn")
            {
                candidates.push((ptr, name.to_owned(), 61, "dispatch_arm"));
            }
            if usage.empty_table_writes == 1 && usage.assignment_sources == 1
                && usage.reads_by_index && usage.string_fields_read.is_empty() && !usage.field_written
            {
                if usage.length_taken {
                    candidates.push((ptr, "entries".to_string(), 29, "indexed_sequence"));
                } else if usage.iterated {
                    candidates.push((ptr, "valuesByKey".to_string(), 29, "iterated_map"));
                }
            }
            if usage.counter_updates > 0 && !usage.counter_invalid_write {
                candidates.push((ptr, "count".to_string(), 46, "counter_updates"));
            }
            // A numeric cell that only ever accumulates (`v = v + dt`) is a
            // running sum; a unit-step-only cell stays `count` (above).
            if usage.accumulator_updates > 0 && !usage.accumulator_invalid_write
                && usage.accumulator_seed.is_none_or(|id| self.usage.get(&id).is_some_and(|src| src.incoming_parameter))
            {
                if let Some(seed) = usage.accumulator_seed {
                    candidates.push((seed, "initial".to_string(), 33, "accumulator_seed"));
                }
                // `Vector3.zero` names only a type; summing into it names the role.
                let score = if usage.zero_vector_start { 61 } else { 40 };
                // What only ever adds a frame's `dt` is the time gone by.
                let frames = !usage.added_other && !usage.added.is_empty() && usage.added.iter().all(|added|
                    self.hints.get(added).is_some_and(|hint| matches!(hint.name.as_str(), "dt" | "deltaTime")));
                candidates.push((ptr, if frames { "elapsed" } else { "total" }.to_string(), score, "accumulator_updates"));
            }
            // `text = text .. piece` from a string start: the text built.
            if usage.concat_updates > 0 && !usage.concat_invalid_write && !usage.incoming_parameter {
                candidates.push((ptr, "text".to_string(), 30, "concat_updates"));
            }
            if usage.true_writes > 0 && !usage.boolean_invalid_write && !usage.incoming_parameter {
                // `found = true` then `break`: the loop searched, and found.
                if usage.found_writes == usage.true_writes {
                    candidates.push((ptr, "found".to_string(), 45, "search_flag"));
                } else if usage.event_writes == usage.true_writes
                    && let Some(event) = usage.event_name.name()
                    && event.ends_with("ed")
                    && let Some(name) = sanitize_preserve(&lower_first(event))
                {
                    // Set only by the handlers of `Stopped`: it has stopped.
                    candidates.push((ptr, name, 45, "event_flag"));
                }
            }
            // Every write takes an element of one list (`last = parts[#parts]`,
            // and again once the list is shorter): it is one of its elements.
            if usage.element_writes > 1 && usage.element_writes == usage.assignment_sources
                && !usage.incoming_parameter && !usage.unknown_value_write
                && let [list] = usage.element_of.iter().collect::<Vec<_>>()[..]
                && let Some(list) = self.hints.get(list)
                && !is_default_name(&list.name)
                && let Some(element) = element_name(&list.name)
            {
                candidates.push((ptr, element, 45, "element_of_one_list"));
            }
            // `getRank` returns it: it is the rank.
            if let Some(name) = usage.returned_as.name() && !usage.incoming_parameter {
                candidates.push((ptr, name.to_string(), 36, "getter_result"));
            }
            // Written from one other local, and from literals: a copy of it
            // kept for later, named below once that local has its name.
            if usage.copied_from.len() == 1 && !usage.copy_invalid_write && !usage.incoming_parameter
                && let Some(&source) = usage.copied_from.iter().next()
                && (usage.found_from.contains(&source) || usage.compared_with.contains(&source))
            {
                copies.push((ptr, source, usage.found_from.contains(&source)));
            }
            // `local seen = {}` stored only `seen[child] = true`: a set.
            if usage.true_fills > 0
                && !usage.other_fill
                && usage.empty_table_writes > 0
                && u32::from(usage.assignment_sources) == usage.empty_table_writes
                && !usage.incoming_parameter
            {
                let key = (!usage.unknown_collection_key)
                    .then(|| self.unanimous_fill_name(&usage.collection_key_sources))
                    .flatten();
                // A bare `set` yields to a role (`result`, returned).
                let (name, score) = match key {
                    Some(key) => (format!("{}Set", key.name), 44),
                    None => ("set".to_string(), 34),
                };
                if let Some(name) = sanitize_preserve(&name) {
                    candidates.push((ptr, name, score, "boolean_set"));
                }
            }
            // `best = math.max(best, lifetime(p))`: the largest seen.
            if let Some(kind) = usage.extremum
                && !usage.extremum_invalid_write
                && !usage.incoming_parameter
            {
                let name = match &usage.extremum_noun {
                    Some(noun) if noun.to_ascii_lowercase().starts_with(kind) => noun.clone(),
                    Some(noun) => format!("{kind}{}", capitalize_first(noun)),
                    None => format!("{kind}Value"),
                };
                if let Some(name) = sanitize_preserve(&name) {
                    candidates.push((ptr, name, 44, "running_extremum"));
                }
            }
            if usage.assignment_sources == 1
                && usage.mean_of.and_then(|sum| self.usage.get(&sum))
                    .is_some_and(|sum| sum.accumulator_updates > 0 && !sum.accumulator_invalid_write)
            {
                candidates.push((ptr, "average".to_string(), 45, "mean_of_running_sum"));
            }
            if usage.boolean_writes > 0 && usage.boolean_guarded && !usage.boolean_invalid_write {
                candidates.push((ptr, "flag".to_string(), 38, "boolean_guard"));
            }
            // `last = now` keeps a time only where `now` is one.
            let times = usage.copied_from.iter().all(|source| self.usage.get(source)
                .is_some_and(|source| source.clock == usage.clock && !source.clock_invalid_write && !source.incoming_parameter));
            if usage.clock.is_some() && !usage.clock_invalid_write && !usage.incoming_parameter && times {
                // Read once and subtracted, it is when something started. Read
                // again, it is when something last happened: a clock stored
                // over `0` is kept for later, whether or not this code is
                // where it is subtracted.
                let once = self.counts.get(&ptr).is_some_and(|count| count.writes == 1);
                if !once {
                    candidates.push((ptr, "lastTime".to_string(), 61, "clock_delta"));
                } else if usage.elapsed_clock_base == usage.clock {
                    candidates.push((ptr, "startTime".to_string(), 61, "clock_delta"));
                }
            }
        }
        for (ptr, name, score, reason) in candidates {
            self.evidence_rule = reason;
            self.set_hint_ptr(ptr, name, score);
        }
        // Every copy is named from what its source is called now, so a copy
        // of a copy reads the same whichever is met first.
        let copies: Vec<_> = copies.into_iter().map(|(ptr, source, found)| {
            let noun = self.hints.get(&source)
                .filter(|hint| hint.role == NameRole::Noun && !is_default_name(&hint.name)
                    && !matches!(hint.name.as_str(), "_" | "fn" | "i" | "j" | "k" | "n"))
                .map(|hint| {
                    // `if newSpeed ~= last then last = newSpeed`: the last
                    // speed; the last `now` is a time.
                    let name = hint.name.as_str();
                    let noun = ["new", "last", "current"].into_iter()
                        .find_map(|prefix| name.strip_prefix(prefix).filter(|rest| rest.starts_with(|c: char| c.is_ascii_uppercase())))
                        .unwrap_or(name);
                    if noun == "now" { "Time".to_string() } else { capitalize_first(noun) }
                });
            if found {
                // `match = item` then `break`: what the search found. Below
                // what its function is named to return (`quest` of `findQuest`).
                (ptr, format!("found{}", noun.unwrap_or_default()), 38, "search_result")
            } else {
                // `if speed ~= last then last = speed`: the speed there was.
                // Declared as the copy, it is what the other local held
                // before it changed.
                let kept = if self.counts.get(&ptr).is_some_and(|count| count.writes == 1) { "previous" } else { "last" };
                (ptr, format!("{kept}{}", noun.as_deref().unwrap_or("Value")), 45, "last_value")
            }
        }).collect();
        for (ptr, name, score, reason) in copies {
            self.evidence_rule = reason;
            self.set_hint_ptr(ptr, name, score);
        }
    }

    fn callable_name(&self, rvalue: &RValue) -> Option<String> {
        callable_static_name(rvalue)
            .map(str::to_string)
            .or_else(|| {
                if let RValue::Local(local) = rvalue {
                    self.local_known_name(local)
                } else {
                    None
                }
            })
    }

    fn is_use_state_call(&self, call: &Call) -> bool {
        self.callable_name(&call.value)
            .is_some_and(|name| name == "useState")
    }

    // Yield receives the arguments passed by the next resume. The first
    // value can be arbitrary data, even when there are multiple results.
    fn apply_yield_tuple_hints(&mut self, assign: &crate::Assign, call: &Call, start: usize) {
        if assign.left.len() <= start + 1
            || static_callee_of(&call.value) != Some((Some("coroutine"), "yield"))
        {
            return;
        }

        for target in &assign.left[start..] {
            if let Some(local) = target.as_local()
                && self.counts.get(&local_ptr(local)).is_some_and(|usage| usage.writes == 1)
            {
                self.set_hint_str(local, "resumeValue", 35);
            }
        }
    }

    /// `local hue, saturation, value = color:ToHSV()`: several results of a
    /// call the API documents take the names it gives them.
    fn apply_api_tuple_hints(&mut self, assign: &crate::Assign) {
        let Some(start) = assign.right.len().checked_sub(1) else { return; };
        if assign.left.len() < start + 2 { return; }
        let names = match &assign.right[start] {
            RValue::Call(call) | RValue::Select(Select::Call(call)) => match static_callee_of(&call.value) {
                Some((library, member)) => crate::naming_api::library_results(library, member),
                None => return,
            },
            RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) => crate::naming_api::roblox_method_results(&call.method),
            _ => return,
        };
        for (target, name) in assign.left[start..].iter().zip(names) {
            if let Some(local) = target.as_local() {
                self.set_hint_str(local, name, 65);
            }
        }
    }

    /// `local success, result = pcall(f, ...)`, and the same for `xpcall`, whose
    /// handler argument comes before the callee's own arguments.
    fn apply_pcall_tuple_hints(&mut self, assign: &crate::Assign, call: &Call, left_start: usize) {
        let first_argument = match self.callable_name(&call.value).as_deref() {
            Some("pcall") => 1,
            Some("xpcall") => 2,
            _ => return,
        };
        if assign.left.len() < left_start + 2 {
            return;
        }

        if let Some(status) = assign.left[left_start].as_local() {
            self.set_hint_str(status, "success", 85);
        }

        let result_hint = call
            .arguments
            .first()
            .and_then(|callable| {
                if global_name(callable) == Some("require") {
                    call.arguments.get(first_argument).and_then(base_name_of)
                } else {
                    protected_call_result_hint(callable)
                }
            })
            .unwrap_or_else(|| "result".to_string());

        if let Some(result) = assign.left[left_start + 1].as_local() {
            self.set_hint(result, result_hint, 80);
        }
    }

    fn apply_use_state_tuple_hints(
        &mut self,
        assign: &crate::Assign,
        call: &Call,
        left_start: usize,
    ) {
        if !self.is_use_state_call(call) || assign.left.len() < left_start + 2 {
            return;
        }

        let Some(state) = assign.left[left_start].as_local() else {
            return;
        };
        let Some(setter) = assign.left[left_start + 1].as_local() else {
            return;
        };

        if let Some(setter_name) = self.local_known_name(setter)
            && let Some(state_name) = state_name_from_setter(&setter_name)
        {
            self.set_hint(state, state_name, 95);
            self.set_hint(setter, setter_name, 95);
            return;
        }

        if let Some(state_name) = self.local_known_name(state)
            && let Some(setter_name) = setter_name_for_state(&state_name)
        {
            self.set_hint(state, state_name, 95);
            self.set_hint(setter, setter_name, 95);
            return;
        }

        self.set_hint_str(state, "state", 70);
        self.set_hint_str(setter, "setState", 70);
    }

    fn collect_method_usage(&mut self, method_call: &MethodCall) {
        let RValue::Local(local) = &*method_call.value else {
            return;
        };

        match method_call.method.as_str() {
            "IsA" => {
                if let Some(class_name) = method_call.arguments.first().and_then(string_literal) {
                    self.set_isa_hint(local, class_name);
                }
            }
            // The receiver of Fusion's scoped constructors (`scope:Computed(fn)`,
            // `scope:ForPairs(...)`, `scope:New("Frame")`) is universally named
            // `scope` in source. The distinctive members are required; a bare
            // `:Value(...)`/`:New(x)` is too generic on its own.
            "Computed" | "ForPairs" | "ForValues" | "ForKeys" | "Observer"
            | "deriveScope" | "Hydrate" | "Spring" | "Tween" => {
                self.set_hint_str(local, "scope", 50)
            }
            // `outerScope:innerScope(...)` makes the `scope` (Fusion's docs),
            // which outranks the receiver's own constructor calls.
            "innerScope" => self.set_hint_str(local, "outerScope", 51),
            "New" if method_call.arguments.first().and_then(string_literal).is_some() => {
                self.set_hint_str(local, "scope", 50)
            }
            // Cmdr's registry callback (`return function(registry)
            // registry:RegisterType(...) end`).
            "RegisterType" | "RegisterCommand" | "RegisterHook" | "RegisterTypePrefix"
            | "RegisterTypeAlias" | "RegisterCommandsIn" | "RegisterTypesIn" => {
                self.set_hint_str(local, "registry", 45)
            }
            // A Maid/Janitor: `maid:GiveTask(x)`, `maid:Add(function() ... end)`
            // (a closure task is what only a cleanup container accepts).
            "GiveTask" => self.set_hint_str(local, "maid", 41),
            "Add" if matches!(
                method_call.arguments.first(),
                Some(RValue::Closure(_))
                    | Some(RValue::Call(_))
                    | Some(RValue::MethodCall(_))
                    | Some(RValue::Select(_))
            ) =>
            {
                self.set_hint_str(local, "maid", 41)
            }
            // CFrame-only, Vector-only and connection-only methods name the
            // receiver by type.
            "ToObjectSpace" | "ToWorldSpace" | "PointToObjectSpace" | "PointToWorldSpace"
            | "VectorToObjectSpace" | "VectorToWorldSpace" | "Inverse" | "GetComponents"
            | "ToEulerAnglesXYZ" | "ToEulerAnglesYXZ" | "toEulerAnglesYXZ" | "ToAxisAngle"
            | "ToOrientation" | "Orthonormalize" => self.set_hint_str(local, "cframe", 45),
            "Dot" | "Cross" | "FuzzyEq" | "Angle" => self.set_hint_str(local, "vector", 41),
            "Disconnect" => self.set_hint_str(local, "connection", 45),
            // `:LoadAnimation` lives on Animator (and the deprecated Humanoid path).
            "LoadAnimation" => self.set_hint_str(local, "animator", 42),
            _ => {}
        }
    }

    /// A chunk-root alias of a handle's PascalCase member keeps the member's
    /// spelling, as source writes its header (`local Children =
    /// Fusion.Children`, `local Shared = ReplicatedStorage:WaitForChild(
    /// "Shared")`, `local KeyCode = Enum.KeyCode`). The base or receiver must
    /// be a handle: a global, a PascalCase-named local (a module or service),
    /// or a PascalCase path down from one. Values of ordinary locals and all
    /// locals inside functions stay camelCase (`local humanoid =
    /// character:WaitForChild("Humanoid")`).
    ///
    /// Returns the name the member alone derives (`children`) and its source
    /// spelling (`Children`): only a local whose winning name is the derived
    /// one is respelled, so stronger or conflicting evidence still decides.
    fn root_alias_spelling(&self, value: &RValue) -> Option<(String, String)> {
        let key = match value {
            // `script.Parent.Parent` navigates and `.Value` reads a property:
            // neither names a member.
            RValue::Index(index) => index_key(index)
                .filter(|&key| !matches!(key, "Parent" | "Value" | "Name" | "ClassName") && self.is_handle_path(&index.left, 0))?,
            RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call))
                if matches!(call.method.as_str(), "WaitForChild" | "FindFirstChild" | "FindFirstAncestor")
                    && self.is_handle_path(&call.value, 0) =>
            {
                call.arguments.first().and_then(string_literal)?
            }
            _ => return None,
        };
        // A PascalCase word, not SCREAMING_CASE, and never a builtin global
        // (`local CFrame = Types.CFrame` would capture the library).
        let word = key.starts_with(|c: char| c.is_ascii_uppercase())
            && key.contains(|c: char| c.is_ascii_lowercase())
            && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !word || crate::name_spelling::soft_reserved(key) {
            return None;
        }
        Some((sanitize(key)?, sanitize_preserve(key)?))
    }

    /// The spelling of `base`, the winning name of the local at `ptr`: the
    /// source spelling of a chunk-root alias (see `root_alias_spelling`),
    /// unless that is taken or the module's own name (`local crab =
    /// Mounts.Crab` in the module `Crab` reads better than `Crab2`).
    fn spelled(&self, ptr: usize, base: String) -> String {
        match self.root_spellings.get(&ptr) {
            Some((derived, spelling))
                if *derived == base
                    && !self.reserved.contains(spelling)
                    && self.module_hint.as_deref() != Some(spelling.as_str()) =>
            {
                spelling.clone()
            }
            _ => base,
        }
    }

    fn is_handle_path(&self, value: &RValue, depth: usize) -> bool {
        match value {
            // Roblox's handle globals, or a PascalCase one (`Enum`).
            RValue::Global(global) => matches!(global.0.as_slice(), b"game" | b"workspace" | b"script" | b"shared" | b"plugin" | b"_G")
                || global.0.first().is_some_and(u8::is_ascii_uppercase),
            RValue::Local(local) => {
                let ptr = local_ptr(local);
                current_name(local)
                    .or_else(|| self.hints.get(&ptr).map(|hint| self.spelled(ptr, hint.name.clone())))
                    .is_some_and(|name| name.starts_with(|c: char| c.is_ascii_uppercase()))
            }
            RValue::Index(index) if depth < 16 => {
                index_key(index).is_some_and(|key| key.starts_with(|c: char| c.is_ascii_uppercase()))
                    && self.is_handle_path(&index.left, depth + 1)
            }
            _ => false,
        }
    }

    /// Parent-qualified name for a *generic* guarded lookup
    /// (`folder and folder:FindFirstChild("Client")`, where `folder` is already
    /// named `plantedSeeds`, yields `plantedSeedsClient`). Returns the qualified
    /// name and its score, or `None` to fall back to the bare child name. Mirrors
    /// how the original source disambiguates colliding generic children
    /// (ground truth: `plantClientFolder`/`potClientFolder`). Score 63 sits just
    /// above the bare lookup (60) and the callback hint (62) and below every
    /// string-anchored hint (70+).
    fn guarded_lookup_qualified_hint(&self, rvalue: &RValue) -> Option<(String, u8)> {
        let RValue::Binary(binary) = rvalue else {
            return None;
        };
        // Same lookup extraction as Layer 1, so an `... or default` tail is peeled
        // here too (`placedPots and placedPots:FindFirstChild("Server") or nil`
        // still qualifies to `placedPotsServer`).
        let method_call = binary_lookup_method_call(binary)?;
        let child = method_call_hint(method_call)?;
        if !is_generic_lookup_child(&child) {
            return None;
        }
        // The receiver must be a plain local with a real (non-default) name that
        // doesn't already carry the child word, else qualifying adds nothing.
        let RValue::Local(receiver) = &*method_call.value else {
            return None;
        };
        let parent = self.local_known_name(receiver)?;
        if is_default_name(&parent) || name_ends_with_word(&parent, &child) {
            return None;
        }
        let qualified = sanitize(&format!("{}{}", parent, capitalize_first(&child)))?;
        Some((qualified, 63))
    }

    /// A local bound to a boolean-predicate call (`local v = isGraphicsDisabled(x)`)
    /// reads as the predicate's subject (`graphicsDisabled`), matching how source
    /// names such results (§2.7 Layer A). Only a direct call (not a method call)
    /// whose callee resolves to an `is`/`has` predicate name qualifies; non-predicate
    /// calls and a multi-return call's extra slots fall through untouched. The callee
    /// is usually a recovered `local function isX` reference, so resolution needs
    /// `callable_name` (its name lives on the closure hint set earlier in this
    /// top-down collect); a callee whose name isn't yet known is a safe no-op.
    fn predicate_call_hint(&self, rvalue: &RValue) -> Option<String> {
        let (RValue::Call(call) | RValue::Select(Select::Call(call))) = rvalue else {
            return None;
        };
        let name = self.callable_name(&call.value)?;
        sanitize(strip_predicate_prefix(crate::name_spelling::strip_private(&name))?)
    }

    /// A local bound to a factory/getter call reads as the call's subject:
    /// `local v = getOwnPlot()` -> `ownPlot`, `local v = createButton(...)` ->
    /// `button`, `local v = getOrCreateFXPart(...)` -> `fxPart`. The callee is
    /// resolved exactly as `predicate_call_hint` does (`callable_name` — a local
    /// function, a global, or an indexed method), then an allow-listed verb prefix
    /// is stripped (see `strip_verb_prefix`). The RHS is a `Call` (non-movable,
    /// `is_movable_single_value` = false), so the local is a guaranteed survivor of
    /// the inline/collapse passes — naming it can never suppress one (+lines-safe).
    fn verb_call_hint(&self, rvalue: &RValue) -> Option<String> {
        let (RValue::Call(call) | RValue::Select(Select::Call(call))) = rvalue else {
            return None;
        };
        let name = self.callable_name(&call.value)?;
        sanitize(strip_verb_prefix(crate::name_spelling::strip_private(&name))?)
    }

    /// Fusion's `use(state)` and `peek(state)` read a state object's current
    /// value, which reads as the field the state came from (`use(props.Size)`
    /// -> `size`), also behind a default (`use(stats.Level) or 1`).
    fn state_read_hint(&self, rvalue: &RValue) -> Option<String> {
        let value = match rvalue {
            RValue::Binary(binary) if binary.operation == BinaryOperation::Or => &*binary.left,
            value => value,
        };
        let (RValue::Call(call) | RValue::Select(Select::Call(call))) = value else {
            return None;
        };
        let [RValue::Index(index)] = call.arguments.as_slice() else {
            return None;
        };
        if !self.reads_state(call) {
            return None;
        }
        sanitize(index_key(index)?)
    }

    fn reads_state(&self, call: &Call) -> bool {
        self.callable_name(&call.value).is_some_and(|name| is_state_reader(&name))
    }

    /// The value read from a named state object: `use(textState)` -> `text`,
    /// `use(deviceScale)` -> `currentDeviceScale`. A generic state name
    /// (`value`, `computed`) says nothing about its value.
    fn state_value_hint(&self, rvalue: &RValue) -> Option<String> {
        let value = match rvalue {
            RValue::Binary(binary) if binary.operation == BinaryOperation::Or => &*binary.left,
            value => value,
        };
        let (RValue::Call(call) | RValue::Select(Select::Call(call))) = value else {
            return None;
        };
        let [RValue::Local(state)] = call.arguments.as_slice() else {
            return None;
        };
        if !self.reads_state(call) {
            return None;
        }
        state_value_name(&self.local_known_name(state)?)
    }

    /// A stored `TweenService:Create(...)` result reads as `tween` (the near-
    /// universal source name). Gated on the receiver actually being TweenService —
    /// `method == "Create"` alone is ambiguous (a custom class can define a
    /// `:Create()` constructor, e.g. `EmiliaFBXTalkFX:Create()`, which must NOT be
    /// named `tween`).
    fn tween_create_hint(&self, rvalue: &RValue) -> Option<String> {
        let (RValue::MethodCall(method_call) | RValue::Select(Select::MethodCall(method_call))) =
            rvalue
        else {
            return None;
        };
        if method_call.method != "Create" {
            return None;
        }
        self.is_tween_service(&method_call.value)
            .then(|| "tween".to_string())
    }

    /// Whether `receiver` denotes the TweenService — either a local resolving to
    /// the name `TweenService` (the GetService-preserved header local) or the
    /// inline `_:GetService("TweenService")` call.
    fn is_tween_service(&self, receiver: &RValue) -> bool {
        match receiver {
            RValue::Local(local) => self.local_known_name(local).as_deref() == Some("TweenService"),
            RValue::MethodCall(method_call) | RValue::Select(Select::MethodCall(method_call)) => {
                method_call.method == "GetService"
                    && method_call.arguments.first().and_then(string_literal)
                        == Some("TweenService")
            }
            _ => false,
        }
    }

    /// Singularize a generic-for element variable after the collection it
    /// iterates (`for index, crop in crops`). Higher priority (47) than the
    /// hardcoded `child`/`descendant` context names because it is derived from a
    /// real source identifier rather than guessed.
    /// Whether the loop iterates a collection named `list` alone ([`bare_collection`]).
    fn iterates_bare_collection(&self, right: &[RValue]) -> bool {
        right.first().is_some_and(|value| match unwrap_iter_arg(value, &self.callee_aliases) {
            RValue::Local(local) => self.local_known_name(local).as_deref().is_some_and(bare_collection),
            RValue::Index(index) => index_key(index).is_some_and(bare_collection),
            _ => false,
        })
    }

    fn collection_element_name(&self, right: &[RValue]) -> Option<String> {
        for rvalue in right {
            let name = match unwrap_iter_arg(rvalue, &self.callee_aliases) {
                RValue::Local(local) => self.local_known_name(local),
                RValue::Index(index) => index_key(index).map(str::to_string),
                value => fetched_collection(value),
            };
            if let Some(name) = name
                && let Some(singular) = element_name(&name)
            {
                return Some(singular);
            }
        }
        None
    }

    /// A local initialized to a table literal that is filled with React elements
    /// (`children`, score 48) or filled in a loop and returned (`result`, 35).
    fn children_or_result_hint(&mut self, local: &RcLocal) {
        let (children, result, connections) = match self.usage.get(&local_ptr(local)) {
            Some(usage) => (
                usage.create_element_fill_count >= 2 || usage.create_element_fill_in_loop,
                (usage.keyed_assign_in_loop || usage.table_insert_in_loop) && usage.returned,
                usage.connection_fills > 0 && !usage.unknown_collection_fill,
            ),
            None => (false, false, false),
        };
        if children {
            self.set_hint_str(local, "children", 48);
        } else if connections {
            self.set_hint_str(local, "connections", 52);
        } else if result {
            self.set_hint_str(local, "result", 35);
        }
    }

    /// A local assigned from `useRef`/`createRef` reads as `ref`. Source type
    /// annotations that would yield `frameRef`/`mountedRef` are gone in bytecode,
    /// so we emit the honest generic name rather than guess a stem.
    fn ref_hint(&mut self, local: &RcLocal, rvalue: &RValue) {
        if is_use_ref_call(rvalue) {
            self.set_hint_str(local, "ref", 50);
        }
    }

    /// A local stored under a callback-shaped table field (`onClose = local`)
    /// takes that key as its name (score 62). The key is a literal source string,
    /// so this is safe; it still yields to `useState` (95) and friends.
    fn callback_hint(&mut self, local: &RcLocal) {
        let key = self.usage.get(&local_ptr(local)).and_then(|usage| {
            (!usage.callback_name_conflict)
                .then(|| usage.callback_field_name.clone())
                .flatten()
        });
        if let Some(key) = key
            && let Some(name) = sanitize_preserve(&key)
        {
            self.set_hint(local, name, 62);
        }
    }

    /// Whether `local` is exactly the single-use temp shape the later
    /// `inline_single_use_temps` pass folds away (`reads == 1 && writes == 1 &&
    /// !captured`). Naming such a temp makes `is_generated_temp` false and
    /// suppresses that inline (+1 line), so movable-RHS rules must skip it.
    fn is_inlinable_temp(&self, local: &RcLocal) -> bool {
        self.counts
            .get(&local_ptr(local))
            .is_some_and(|u| u.reads == 1 && u.writes == 1 && !u.captured)
    }

    /// Declaration-only naming rules that need whole-tree facts or serve as a
    /// last resort. All are `+lines`-safe: every movable RHS shape is gated on
    /// the local NOT being an inlinable temp; a call/index/binary RHS is never
    /// inlined by the AST temp pass, so naming it is unconditional.
    /// `Maid` of `load("Maid")`, where `load` is itself the result of a call
    /// (`require(script.Parent.loader).load(script)`): a module loader.
    fn loaded_module_name(&self, value: &RValue) -> Option<String> {
        let (RValue::Call(call) | RValue::Select(Select::Call(call))) = value else { return None };
        let (RValue::Local(loader), [path]) = (&*call.value, call.arguments.as_slice()) else {
            return None;
        };
        // `Require(ReplicatedStorage.Shared.Packs)`, where the script made a
        // `Require` of its own: what `require` would call the module.
        if self.hint_name(loader).is_some_and(|name| name.eq_ignore_ascii_case("require") || LOADERS.contains(&name))
            && let Some(name) = match string_literal(path) {
                // `load("package:Sift")` asks for `Sift`.
                Some(text) if text.contains(':') => loaded_name(text),
                _ => module_name_of(path),
            }
        {
            return Some(name);
        }
        let usage = self.usage.get(&local_ptr(loader))?;
        (usage.call_results == 1 && usage.assignment_sources == 1)
            .then(|| string_literal(path).and_then(pascal_name).map(str::to_string))?
    }

    /// `maid` of `Maid.new()`, the class a local named here by its own evidence.
    fn constructed_name(&self, value: &RValue) -> Option<String> {
        let (RValue::Call(call) | RValue::Select(Select::Call(call))) = value else { return None };
        let RValue::Index(callee) = &*call.value else { return None };
        let RValue::Local(class) = &*callee.left else { return None };
        (index_key(callee) == Some("new")).then(|| self.hint_name(class).and_then(pascal_name).and_then(sanitize))?
    }

    /// The name of a module's field, which sources keep (`Fusion.New`), and of
    /// what roblox-ts loads: a module it takes apart has an underscore.
    fn import_name(&self, local: &RcLocal, value: &RValue, is_root: bool) -> Option<String> {
        if let RValue::Index(index) = value {
            if global_name(&index.left) == Some("_G") && global_name(&index.right) == Some("script") { return Some("TS".to_string()); }
            let module = module_load(&index.left).is_some()
                || matches!(&*index.left, RValue::Local(module) if self.loaded.contains(&local_ptr(module)));
            let key = index_key(index).filter(|key| is_root && module && key.starts_with(|c: char| c.is_ascii_uppercase()))?;
            return sanitize_preserve(key);
        }
        let path = module_load(value)??;
        let taken_apart = self.usage.get(&local_ptr(local)).is_some_and(|usage| usage.fields_declared != 0
            && self.counts.get(&local_ptr(local)).is_some_and(|count| count.reads == usage.fields_declared));
        if taken_apart {
            let name: String = path.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
            return crate::valid_source_name(&name).then(|| format!("_{name}"));
        }
        sanitize_pascal(&path.split(|c: char| !c.is_ascii_alphanumeric()).map(capitalize_first).collect::<String>())
    }

    /// A function stored in a field whose first parameter has private fields
    /// is a method spelled with a dot.
    fn receiver_hint(&mut self, function: &crate::Function) {
        if let Some(receiver) = function.parameters.first()
            && self.usage.get(&local_ptr(receiver)).is_some_and(|usage| usage.string_fields_read.iter()
                .any(|key| key.strip_prefix('_').is_some_and(|name| name.starts_with(|c: char| c.is_ascii_lowercase()))))
        {
            self.set_hint_str(receiver, "self", 57);
        }
    }

    fn declaration_fallback_hints(&mut self, local: &RcLocal, rvalue: &RValue) {
        let inlinable_temp = self.is_inlinable_temp(local);
        // Declared as a value kept within bounds, with no name of its own.
        if let RValue::Call(call) | RValue::Select(Select::Call(call)) = rvalue
            && static_callee_of(&call.value) == Some((Some("math"), "clamp"))
            && call.arguments.len() == 3
        {
            self.set_hint_str(local, "clamped", 30);
        }
        if let Some(name) = self.loaded_module_name(rvalue) {
            self.set_hint(local, name, 70);
        }
        if let Some(name) = self.constructed_name(rvalue) {
            self.set_hint(local, name, 53);
        }
        match rvalue {
            // `local v = setmetatable({}, Class)`: the constructed object. A
            // returned one is the idiomatic `self` of a constructor; otherwise
            // the honest `object`.
            RValue::Call(call) | RValue::Select(Select::Call(call))
                if global_name(&call.value) == Some("setmetatable") =>
            {
                let returned = self
                    .usage
                    .get(&local_ptr(local))
                    .is_some_and(|usage| usage.returned);
                // A captured `self` would be an upvalue named `self` inside the
                // nested closures, which blocks their own `p0 -> self` method
                // recovery; a chunk-level object is a module, not a `self`.
                let captured = self
                    .counts
                    .get(&local_ptr(local))
                    .is_some_and(|u| u.captured);
                let name = if returned && !captured && self.receiver_like_depth == 0 && !self.at_root
                {
                    "self"
                } else {
                    "object"
                };
                self.set_hint_str(local, name, 58);
            }
            // `local v = #x`: a length. Movable (Unary), so temp-gated.
            RValue::Unary(unary) if unary.operation == UnaryOperation::Length => {
                if !inlinable_temp {
                    self.set_hint_str(local, "count", 30);
                }
            }
            // `local v = items[i]`: one element of a named collection. An Index
            // RHS is never folded by the temp pass, so this is unconditional.
            RValue::Index(index) if string_literal(&index.right).is_none() => {
                let collection = match &*index.left {
                    RValue::Local(collection) => self.local_known_name(collection),
                    RValue::Index(inner) => index_key(inner).map(str::to_string),
                    RValue::Global(global) => std::str::from_utf8(&global.0).ok().map(str::to_string),
                    _ => None,
                };
                if let Some(collection) = &collection
                    && !is_default_name(collection)
                    && let Some(element) = element_name(collection)
                {
                    self.set_hint(local, element, 45);
                } else if collection.as_deref().is_some_and(bare_collection) {
                    self.set_hint_str(local, "item", 30);
                } else if let RValue::Local(collection) = &*index.left
                    && self.usage.get(&local_ptr(collection)).is_some_and(|usage| usage.typeof_conflict && usage.iterated)
                {
                    self.set_hint_str(local, "item", 39);
                }
            }
            _ => {}
        }
        // Lowest tier: the callee's own noun. Static callees only — a local
        // callee is usually a generically named parameter (`callback(...)`).
        let callee_noun = match rvalue {
            RValue::MethodCall(method_call) | RValue::Select(Select::MethodCall(method_call)) => {
                callee_noun_hint(&method_call.method)
            }
            RValue::Call(call) | RValue::Select(Select::Call(call)) => {
                match static_callee(call) {
                    // Library operations (`math.max`) are not nouns.
                    Some((Some("math" | "string" | "table" | "os" | "bit32" | "utf8" | "coroutine" | "task" | "debug" | "buffer" | "vector"), _))
                    | Some((None, _)) => None,
                    Some((Some(_), member)) => callee_noun_hint(member),
                    None => None,
                }
            }
            _ => None,
        };
        if let Some(name) = callee_noun {
            let member = match rvalue {
                RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) => Some(call.method.as_str()),
                RValue::Call(call) | RValue::Select(Select::Call(call)) => static_callee(call).map(|(_, member)| member),
                _ => None,
            };
            // An explicit getter/factory subject carries more evidence than a
            // bare callee noun, while IsA/literal-child evidence still wins.
            let score = if member.is_some_and(|member| !CHILD_LOOKUP_METHODS.contains(&member)
                && strip_verb_prefix(&lower_first(member)).is_some()) {
                54
            } else { METHOD_NOUN_SCORE };
            let role = rvalue_name_role(rvalue, &name, 0);
            if let Some(evidence) = &mut self.evidence {
                evidence.register(local_ptr(local), local.stable_id());
            }
            self.set_hint_ptr_with_role(local_ptr(local), name, score, role);
        }
        // Bytecode type hint: the weakest evidence of all, and skipped on an
        // inlinable movable temp so it can never cost a line.
        let type_hint = local.0 .0.lock().type_hint().map(str::to_string);
        if let Some(hint) = type_hint
            && !(inlinable_temp && is_movable_single_value(rvalue))
        {
            self.set_hint(local, hint, TYPE_HINT_SCORE);
        }
    }

    fn callsite_argument_name(&self, value: &RValue) -> Option<Hint> {
        let hint = match value {
            RValue::Local(local) => match current_name(local) {
                Some(name) if !is_default_name(&name) => Some(Hint { name, score: 100, role: NameRole::Noun }),
                _ => self.hints.get(&local_ptr(local)).cloned(),
            },
            _ => rvalue_hint(value).map(|name| {
                let role = rvalue_name_role(value, &name, 0);
                // `Vector2.new(x, y)` names only its type: that is no stronger
                // than the parameter's own type annotation (`point: Vector2`).
                let score = if is_constructor_type_name(value, &name) { TYPE_HINT_SCORE } else { 60 };
                Hint { name, score, role }
            }),
        }?;
        (!is_default_name(&hint.name) && hint.name != "_").then_some(hint)
    }

    /// Name local-function parameters from unanimous semantic call-site sources
    /// (`render(petData)` / `render(record.PetData)` -> `petData`). Definitions
    /// come from the immutable preparation; call sites are read after hints are
    /// complete. Any unknown or disagreeing site invalidates that slot.
    fn interprocedural_param_hints(&mut self, block: &Block, definitions: &FunctionDefinitions) {
        if definitions.is_empty() {
            return;
        }

        let mut consensus = FxHashMap::<usize, ParamConsensus>::default();
        collect_local_function_calls(block, definitions, self, &mut consensus);
        let mut hints = Vec::new();
        for (binder, state) in consensus {
            if state.calls == 0 {
                continue;
            }
            let Some(parameters) = definitions.get(&binder) else {
                continue;
            };
            for (index, parameter) in parameters.iter().enumerate() {
                if state.valid.get(index) == Some(&true)
                    && let Some(name) = state.names.get(index).and_then(Clone::clone)
                {
                    hints.push((*parameter, name));
                }
            }
        }
        for (parameter, hint) in hints {
            self.apply_callsite_hint(parameter, hint);
        }
    }

    /// Name a parameter passed to a rebuilt helper call after the parameter it
    /// fills: `_texProp(p2)` of `local function _texProp(instance)` names `p2`
    /// `instance`. The inlined copy's uses of `p2` named it, and rebuilding
    /// the call moved them into the helper, whose parameter kept that name.
    /// Weaker than any evidence about `p2` itself: it names only a local that
    /// is never assigned (a parameter or loop variable, with no value of its
    /// own to be named after) and has no hint, when every such use agrees.
    fn argument_hints_from_parameters(&mut self, block: &Block, definitions: &FunctionDefinitions) {
        if definitions.is_empty() {
            return;
        }
        // Numeric identities only: no `RcLocal` clone may outlive this pass.
        let mut arguments = FxHashMap::<usize, Option<(u64, Hint)>>::default();
        visit_local_function_calls(block, definitions, &mut |call, _, parameters, _| {
            for (argument, parameter) in call.arguments.iter().zip(parameters) {
                let RValue::Local(local) = argument else { continue };
                let ptr = local_ptr(local);
                let Some(hint) = self.hints.get(&parameter.ptr).filter(|hint| hint.score > TYPE_HINT_SCORE) else {
                    continue;
                };
                if self.hints.contains_key(&ptr)
                    || self.counts.get(&ptr).is_some_and(|usage| usage.writes > 0)
                    || current_name(local).is_some_and(|name| !is_default_name(&name))
                {
                    continue;
                }
                match arguments.entry(ptr).or_insert_with(|| Some((local.stable_id(), hint.clone()))) {
                    Some((_, agreed)) if agreed.name == hint.name && agreed.role == hint.role => {}
                    slot => *slot = None,
                }
            }
        });
        let mut arguments: Vec<_> = arguments.into_iter().filter_map(|(ptr, hint)| Some((ptr, hint?))).collect();
        arguments.sort_unstable_by_key(|&(_, (stable_id, _))| stable_id);
        for (ptr, (stable_id, hint)) in arguments {
            if let Some(evidence) = &mut self.evidence {
                evidence.register(ptr, stable_id);
            }
            self.set_hint_ptr_with_role(ptr, hint.name, ARGUMENT_HINT_SCORE.min(hint.score), hint.role);
        }
    }

    /// What the calls in the chunk pass to the parameters of a method stored
    /// under a name of its own (`Module.Init = function(self, bag)`), where
    /// every call agrees.
    fn method_param_hints(&mut self, block: &Block, methods: Option<Methods>) {
        let mut methods = methods.unwrap_or_else(|| {
            let mut methods = Methods::default();
            crate::functions::each_ref(block, |body| {
                body.any_statement(&mut |statement| {
                    if let Statement::Assign(assign) = statement {
                        for (left, right) in assign.left.iter().zip(&assign.right) {
                            if let LValue::Index(index) = left { define_method(&mut methods, &index.right, right); }
                        }
                    }
                    crate::functions::values(statement, &mut |value| if let RValue::Table(table) = value {
                        for (key, value) in &table.0 {
                            if let Some(key) = key { define_method(&mut methods, key, value); }
                        }
                    });
                    false
                });
            });
            methods
        });
        methods.retain(|_, parameters| parameters.as_ref().is_some_and(|parameters| !parameters.is_empty()));
        if methods.is_empty() {
            return;
        }
        // Per method, the name each parameter is passed under: `None` once
        // two calls disagree or one shows none.
        let mut passed = FxHashMap::<&[u8], Vec<Option<Hint>>>::default();
        let mut call = |name: &[u8], receiver: usize, arguments: &[RValue]| {
            let Some((name, Some(parameters))) = methods.get_key_value(name) else { return };
            let names = (receiver..parameters.len()).map(|index| {
                arguments.get(index - receiver).and_then(|argument| self.callsite_argument_name(argument))
            });
            let names = std::iter::repeat_n(None, receiver.min(parameters.len())).chain(names).collect::<Vec<_>>();
            match passed.entry(name) {
                std::collections::hash_map::Entry::Vacant(entry) => { entry.insert(names); }
                std::collections::hash_map::Entry::Occupied(mut entry) => {
                    for (known, name) in entry.get_mut().iter_mut().zip(names) {
                        if known.as_ref().map(|hint| (&hint.name, hint.role)) != name.as_ref().map(|hint| (&hint.name, hint.role)) {
                            *known = None;
                        }
                    }
                }
            }
        };
        crate::functions::each_ref(block, |body| {
            body.any_statement(&mut |statement| {
                fn member(node: &Call) -> Option<&[u8]> {
                    let RValue::Index(callee) = &*node.value else { return None };
                    let RValue::Literal(Literal::String(name)) = &*callee.right else { return None };
                    Some(name)
                }
                match statement {
                    Statement::Call(node) => if let Some(name) = member(node) { call(name, 0, &node.arguments) },
                    Statement::MethodCall(node) => call(node.method.as_bytes(), 1, &node.arguments),
                    _ => {}
                }
                crate::functions::values(statement, &mut |value| match value {
                    RValue::Call(node) | RValue::Select(Select::Call(node)) => if let Some(name) = member(node) {
                        call(name, 0, &node.arguments)
                    },
                    RValue::MethodCall(node) | RValue::Select(Select::MethodCall(node)) => {
                        call(node.method.as_bytes(), 1, &node.arguments)
                    }
                    _ => {}
                });
                false
            });
        });
        let mut hints: Vec<_> = passed.into_iter()
            .flat_map(|(name, hints)| methods[name].as_ref().unwrap().iter().copied().zip(hints))
            .filter_map(|(parameter, hint)| Some((parameter, hint?)))
            .collect();
        hints.sort_unstable_by_key(|(parameter, _)| parameter.stable_id);
        for (parameter, hint) in hints {
            if let Some(evidence) = &mut self.evidence {
                evidence.register(parameter.ptr, parameter.stable_id);
            }
            self.set_hint_ptr_with_role(parameter.ptr, hint.name, METHOD_NOUN_SCORE.min(hint.score), hint.role);
        }
    }

    fn apply_callsite_hint(&mut self, parameter: ParameterIdentity, hint: Hint) {
        if let Some(evidence) = &mut self.evidence {
            evidence.register(parameter.ptr, parameter.stable_id);
        }
        self.set_hint_ptr_with_role(parameter.ptr, hint.name, 49.min(hint.score), hint.role);
    }

    /// A component parameter read as a record of named fields reads as `props`
    /// (score 50). Gated hard: the enclosing function must render an element, and
    /// the param must look like a read-only record (>=3 distinct string fields,
    /// never invoked, indexed, iterated, mutated, or `self`-like).
    /// A component's parameter read as a plain record: `props`, when the
    /// function also renders an element.
    fn props_param_qualifies(&self, param: &RcLocal) -> bool {
        match self.usage.get(&local_ptr(param)) {
            Some(usage) => {
                let distinct = usage.string_fields_read.len();
                let underscore = usage
                    .string_fields_read
                    .iter()
                    .filter(|field| field.starts_with('_'))
                    .count();
                distinct >= 3
                    && underscore * 2 <= distinct
                    && !usage.used_as_callee
                    && !usage.dynamic_indexed
                    && !usage.iterated
                    && !usage.field_written
            }
            None => false,
        }
    }

    /// Low-confidence presentational names inferred from how a *parameter* is used
    /// (§2.1). Every score sits below `props`/`callback`/`isa`, so these only fill
    /// a slot that would otherwise default to `p`, and a neutral hypernym is
    /// preferred over a guess — the goal is "better than `p`, never misleading".
    /// Signals are applied in strict precedence; the first match returns and the
    /// rest are skipped, so no two ever race on the same param.
    fn usage_param_hint(&mut self, param: &RcLocal) {
        let Some(usage) = self.usage.get(&local_ptr(param)) else {
            return;
        };
        // `.UserId` alone is common on plain data records and must not turn a
        // pet/user entry into `player`. `.Character` is Player-specific; the
        // UserId+DisplayName pair is also strong enough when Character is absent.
        let is_player = usage.string_fields_read.contains("Character")
            || (usage.string_fields_read.contains("UserId")
                && usage.string_fields_read.contains("DisplayName"));
        let instance_shaped = usage.instance_method_seen;
        let typeof_conflict = usage.typeof_conflict;
        let typeof_type = usage.typeof_type;

        // Different type branches describe a polymorphic input. A property or
        // loop in just one branch must not name the whole parameter's type.
        if typeof_conflict {
            self.set_hint_str(param, "value", 32);
            return;
        }
        if is_player {
            self.set_hint_str(param, "player", 44);
            return;
        }
        if instance_shaped {
            // typeof says scalar but it is used like an Instance -> contradiction.
            if matches!(typeof_type, Some("string") | Some("number")) {
                return;
            }
            self.set_hint_str(param, "instance", 42);
            return;
        }
        match typeof_type {
            Some("Instance") => self.set_hint_str(param, "instance", 41),
            Some("string") | Some("number") => self.set_hint_str(param, "value", 40),
            Some("function") => self.set_hint_str(param, "callback", 39),
            _ => {}
        }
    }

    /// Names a param from DATAFLOW facts about how its value is used (§param
    /// naming v1). Unlike `usage_param_hint` (a single early-return ladder of
    /// type GUESSES), these are independent and arbitrated purely by score via
    /// `set_hint`'s strict `>`, so a stronger signal always wins regardless of
    /// call order. All are intra-function and `+lines`-safe (a param is never an
    /// inliner candidate). Scores: a written source token (field key 48, attr key
    /// 47) outranks the type-hypernym band (api name-string 43, or-default options
    /// 41 / value 40, string-method value 40); the weakest GUESS (callee 37) sits
    /// below every existing param hint so it only fills an otherwise-`p` slot.
    fn param_dataflow_hint(&mut self, param: &RcLocal, declared: bool) {
        let Some(usage) = self.usage.get(&local_ptr(param)) else {
            return;
        };
        let instance_shaped = usage.instance_method_seen;
        let typeof_type = usage.typeof_type;
        let is_instance_typeof = typeof_type == Some("Instance");

        // A destination field key names the value written into it (dataflow fact).
        let field_name = if usage.field_store_conflict {
            None
        } else {
            usage
                .field_store_key
                .as_deref()
                .and_then(param_name_from_field_key)
        };
        // A literal attribute key is a source identifier naming the value — same
        // shape as a field key, so it strips `_`/trailing digits and refuses
        // generic keys identically (shared helper).
        let checked_name = usage.checked_as.name().map(str::to_string);
        let used_as_key = usage.used_as_key && !usage.used_as_callee && usage.string_fields_read.is_empty() && !usage.dynamic_indexed;
        let attr_name = if usage.attr_key_conflict {
            None
        } else {
            usage
                .attr_key
                .as_deref()
                .and_then(param_name_from_field_key)
        };
        if usage.typeof_conflict {
            // Explicit destination roles can still name a polymorphic value;
            // shape guesses below cannot. Preserve source/debug names as usual.
            let callable_role = usage.used_as_callee && !usage.typeof_non_callable && !instance_shaped;
            if callable_role { self.set_hint_str(param, "callback", 37); }
            if let Some(name) = field_name { self.set_hint(param, name, 48); }
            if let Some(name) = checked_name { self.set_hint(param, name, 49); }
            if let Some(name) = attr_name { self.set_hint(param, name, 47); }
            return;
        }
        // A name-string API slot — but a name string can't be an Instance, so a
        // contradicting instance use refuses it.
        let api_name = if usage.api_slot_conflict || instance_shaped || is_instance_typeof {
            None
        } else {
            usage.api_slot
        };
        // A string-method receiver is a string (=> the `value` hypernym, matching
        // the typeof-string tier). Refuse on a contradicting Instance use.
        let string_value = usage.string_method_seen && !instance_shaped && !is_instance_typeof;
        let numeric_role = !instance_shaped && !is_instance_typeof
            && !matches!(typeof_type, Some("string") | Some("function") | Some("table"));
        let repetition_count = numeric_role && usage.repetition_count && !usage.buffer_size;
        let buffer_size = numeric_role && usage.buffer_size && !usage.repetition_count;
        // A literal/empty-table default reveals a scalar/table type. Refuse on a
        // contradicting Instance use (an Instance param can't default to 0/{}).
        let or_default = if usage.or_default_conflict || instance_shaped || is_instance_typeof {
            None
        } else {
            usage.or_default_type
        };
        // An invoked param is a callback — the weakest GUESS, refused by any
        // contradicting scalar/Instance evidence.
        let callee = usage.used_as_callee
            && !instance_shaped
            && !matches!(
                typeof_type,
                Some("string") | Some("number") | Some("Instance")
            );

        // Array shape: `#p`, `p[1]`, `ipairs(p)` / `table.insert(p, ...)` (the
        // latter two arrive as the `list` API slot above) name a sequence
        // `list`; a bare/`pairs` iteration names an unknown collection `items`.
        // Any record-style field read, string use or scalar type refuses both
        // (a mixed shape is not a plain list).
        let scalar_typeof = matches!(typeof_type, Some("string") | Some("number"));
        let collection_shape = !instance_shaped
            && !is_instance_typeof
            && !scalar_typeof
            && !usage.string_method_seen
            && usage.string_fields_read.is_empty()
            && usage.or_default_type != Some("number")
            && usage.or_default_type != Some("string");
        let list_name = if collection_shape && (usage.length_taken || usage.numeric_indexed) {
            Some("list")
        } else if collection_shape && usage.iterated {
            Some("items")
        } else {
            None
        };
        // Instance shape from property reads. Fusion/React prop tables also
        // carry `Position`/`Size`/`Name`, so a genuinely Instance-only key
        // (`ClassName`, `Archivable`, an ancestry signal, ...) or the
        // `Name`+`Parent` pair on a never-written record is required.
        const STRONG_INSTANCE_KEYS: &[&str] = &[
            "ClassName", "Archivable", "AncestryChanged", "ChildAdded", "ChildRemoved",
            "DescendantAdded", "DescendantRemoving", "Destroying", "PrimaryPart",
            "AssemblyLinearVelocity", "AssemblyAngularVelocity", "Humanoid",
        ];
        const INSTANCE_PROPERTY_KEYS: &[&str] = &[
            "Name", "ClassName", "Position", "CFrame", "Size", "Anchored", "Transparency",
            "Visible", "Enabled", "Color", "Material", "CanCollide", "Text", "Adornee",
            "Parent", "Orientation", "Rotation", "Velocity", "Massless", "CanQuery", "CanTouch",
        ];
        let fields = &usage.string_fields_read;
        let property_reads = INSTANCE_PROPERTY_KEYS
            .iter()
            .filter(|key| fields.contains(**key))
            .count();
        let instance_fields = STRONG_INSTANCE_KEYS.iter().any(|key| fields.contains(*key))
            || (fields.contains("Parent") && property_reads >= 2)
            || (fields.contains("CFrame") && (fields.contains("Position") || fields.contains("Size")));
        let props_shape = usage.props_key_indexed && !instance_shaped && !is_instance_typeof;
        let instance_name = instance_fields
            && !scalar_typeof
            && !usage.string_method_seen
            && usage.or_default_type.is_none()
            && !usage.length_taken
            && !usage.numeric_indexed;
        // `.Keypoints` is unique to Number/ColorSequence values.
        let sequence_name = fields.contains("Keypoints") && !instance_shaped;
        // Honest hypernyms for a table-shaped param nothing more specific
        // describes: a record read through several named fields is `data`
        // (`state` once it is mutated), and anything a custom method is called
        // on is an `object`. Both sit below every typed hint. A parameter whose
        // declared type is not a table (`color: Color3`) is neither.
        let table_shape = !declared
            && !instance_shaped
            && !is_instance_typeof
            && !scalar_typeof
            && !usage.string_method_seen
            && !usage.used_as_callee
            && usage.or_default_type != Some("number")
            && usage.or_default_type != Some("string")
            && !usage.length_taken
            && !usage.numeric_indexed
            && !usage.iterated;
        let record_name = if table_shape
            && (fields.len() >= 3 || (fields.len() >= 2 && usage.field_written))
        {
            let name = if usage.field_written { "state" } else { "data" };
            // `state.state.isChecked` says nothing of the outer one.
            Some(if fields.contains(name) { "object" } else { name })
        } else {
            None
        };
        let object_name = table_shape && usage.custom_method_seen;

        // The immutable `usage` borrow ends here; the `set_hint` calls take
        // `&mut self`. Scores arbitrate — order below is immaterial.
        if used_as_key {
            self.set_hint_str(param, "key", 18);
        }
        if let Some(name) = list_name {
            self.set_hint_str(param, name, 39);
        }
        if instance_name {
            self.set_hint_str(param, "instance", 40);
        }
        if props_shape {
            self.set_hint_str(param, "props", 45);
        }
        if sequence_name {
            self.set_hint_str(param, "sequence", 40);
        }
        if let Some(name) = record_name {
            self.set_hint_str(param, name, 33);
        }
        if object_name {
            self.set_hint_str(param, "object", 34);
        }
        if let Some(name) = field_name {
            self.set_hint(param, name, 48);
        }
        if let Some(name) = checked_name {
            self.set_hint(param, name, 49);
        }
        if let Some(name) = attr_name {
            self.set_hint(param, name, 47);
        }
        if let Some(slot) = api_name {
            self.set_hint_str(param, slot, 43);
        }
        if string_value {
            self.set_hint_str(param, "value", 40);
        }
        if repetition_count {
            self.set_hint_str(param, "count", 43);
        }
        if buffer_size {
            self.set_hint_str(param, "size", 43);
        }
        match or_default {
            Some("number") | Some("string") => self.set_hint_str(param, "value", 40),
            Some("table") => self.set_hint_str(param, "options", 41),
            _ => {}
        }
        if callee {
            self.set_hint_str(param, "callback", 37);
        }
    }

    /// Apply a name-string API-slot fact to a non-parameter local. The usage
    /// census is whole-tree, so this works even when the use occurs later or in
    /// a nested branch. As with parameter dataflow, contradictory Instance use,
    /// an Instance type guard, or disagreement between API slots suppresses the
    /// hint rather than producing a confident but false name.
    fn api_slot_local_hint(&mut self, local: &RcLocal) {
        let slot = self.usage.get(&local_ptr(local)).and_then(|usage| {
            (!usage.api_slot_conflict
                && !usage.typeof_conflict
                && !usage.instance_method_seen
                && matches!(usage.typeof_type, None | Some("string")))
            .then_some(usage.api_slot)
            .flatten()
        });
        if let Some(slot) = slot {
            // A positional API contract is stronger than the collection-name
            // singularization tier (47): `names` may describe what the strings
            // refer to, while `childName` describes what each value actually is.
            self.set_hint_str(local, slot, 50);
        }
    }

    /// Name an event callback's parameters from the event's known signature
    /// (`RunService.Heartbeat:Connect(function(dt) ... end)`). These are
    /// documented API conventions (near-deterministic), but still scored low so an
    /// existing stronger hint (e.g. an `:IsA` class word) wins.
    fn event_callback_hint(&mut self, method_call: &MethodCall) {
        let Some(signature) = event_signature(method_call) else {
            return;
        };
        let Some(RValue::Closure(closure)) = method_call.arguments.first() else {
            return;
        };
        let function = closure.function.lock();
        for (i, slot) in signature.iter().enumerate() {
            let Some(name) = *slot else {
                continue;
            };
            if let Some(param) = function.parameters.get(i) {
                // The event's positional role beats a destination field (48),
                // which describes where the value is stored, not what it is.
                self.set_hint_str(param, name, 50);
            }
        }
    }

    /// [`Self::event_callback_hint`] for a function connected by its name
    /// (`UserInputService.InputBegan:Connect(onInput)`).
    fn event_reference_hints(&mut self, block: &Block, definitions: &FunctionDefinitions) {
        if definitions.is_empty() {
            return;
        }
        let mut named = Vec::new();
        let mut connect = |call: &MethodCall| {
            if let Some(signature) = event_signature(call)
                && let Some(RValue::Local(binder)) = call.arguments.first()
                && let Some(parameters) = definitions.get(&local_ptr(binder))
            {
                named.extend(parameters.iter().zip(signature).filter_map(|(parameter, name)| Some((*parameter, (*name)?))));
            }
        };
        crate::functions::each_ref(block, |body| {
            body.any_statement(&mut |statement| {
                if let Statement::MethodCall(call) = statement {
                    connect(call);
                }
                crate::functions::values(statement, &mut |value| {
                    if let RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) = value {
                        connect(call);
                    }
                });
                false
            });
        });
        named.sort_unstable_by_key(|(parameter, _)| parameter.stable_id);
        for (parameter, name) in named {
            if let Some(evidence) = &mut self.evidence {
                evidence.register(parameter.ptr, parameter.stable_id);
            }
            self.set_hint_ptr_with_role(parameter.ptr, name.to_string(), 50, NameRole::Noun);
        }
    }

    /// Fusion's state builders call their callback with `use` and `scope`
    /// (`scope:Computed(function(use, scope) ... end)`; `ForPairs`, `ForKeys`
    /// and `ForValues` after their input, followed by the key/value). Only
    /// when the first parameter is used the way `use` is: called, nothing else.
    fn fusion_callback_hint(&mut self, method_call: &MethodCall) {
        let (position, entry): (usize, &[&'static str]) = match method_call.method.as_str() {
            "Computed" => (0, &[]),
            "ForPairs" => (1, &["key", "value"]),
            "ForKeys" => (1, &["key"]),
            "ForValues" => (1, &["value"]),
            _ => return,
        };
        let Some(RValue::Closure(closure)) = method_call.arguments.get(position) else {
            return;
        };
        let function = closure.function.lock();
        let Some(first) = function.parameters.first() else {
            return;
        };
        let called_only = self.usage.get(&local_ptr(first)).is_none_or(|usage| {
            usage.string_fields_read.is_empty() && !usage.dynamic_indexed && !usage.iterated && !usage.field_written
        });
        if !called_only {
            return;
        }
        let names = ["use", "scope"].into_iter().map(|name| (name, 46)).chain(entry.iter().map(|&name| (name, 38)));
        for (param, (name, score)) in function.parameters.iter().zip(names) {
            self.set_hint_str(param, name, score);
        }
    }

    /// Name the two parameters of a `table.sort` comparator `a`/`b`, matching the
    /// near-universal source convention for sort predicates.
    fn comparator_hint(&mut self, call: &Call) {
        let RValue::Index(index) = &*call.value else {
            return;
        };
        if index_key(index) != Some("sort") {
            return;
        }
        let RValue::Global(global) = &*index.left else {
            return;
        };
        if global.0.as_slice() != b"table" {
            return;
        }
        let Some(RValue::Closure(closure)) = call.arguments.get(1) else {
            return;
        };
        let function = closure.function.lock();
        for (i, name) in ["a", "b"].into_iter().enumerate() {
            if let Some(param) = function.parameters.get(i) {
                self.set_hint_str(param, name, 45);
            }
        }
    }

    fn name_is_taken(&self, name: &str, policy: ReusePolicy) -> bool {
        self.reserved.contains(name)
            || (self.dont_reuse_var
                && policy == ReusePolicy::FileUnique
                && self.used_file_names.contains(name))
    }

    /// The ordered set is also the lexical reservation stack. Each scope
    /// remembers its starting length, so it need not copy its names again.
    fn unique(&mut self, base: &str, policy: ReusePolicy) -> String {
        self.unique_beside(base, policy, false)
    }

    /// Whether the function being named, or one below it, declares a local
    /// function the bytecode names `name`.
    fn names_a_function(&self, name: &str) -> bool {
        self.function_stack.last().and_then(|function| self.function_names.get(function))
            .is_some_and(|names| names.iter().any(|function| function == name))
    }

    /// [`Self::unique`], counting from `base2` where `kept` leaves `base`
    /// itself to the function declared under it.
    fn unique_beside(&mut self, base: &str, policy: ReusePolicy, kept: bool) -> String {
        let name = if !kept && !self.name_is_taken(base, policy) {
            base.to_string()
        } else {
            let file = self.dont_reuse_var && policy == ReusePolicy::FileUnique;
            let cursors = if file { &self.next_file_suffix } else { &self.next_scope_suffix };
            let mut counter = cursors.get(base).copied().unwrap_or(2);
            loop {
                let candidate = crate::name_spelling::suffixed(base, counter);
                counter += 1;
                if self.name_is_taken(&candidate, policy) {
                    continue;
                }
                let cursors = if file { &mut self.next_file_suffix } else { &mut self.next_scope_suffix };
                if let Some(cursor) = cursors.get_mut(base) {
                    *cursor = counter;
                } else {
                    cursors.insert(base.to_string(), counter);
                }
                break candidate;
            }
        };
        self.reserved.insert(name.clone());
        if self.dont_reuse_var {
            self.used_file_names.insert(name.clone());
        }
        name
    }

    /// Release the names a scope reserved, freeing them for reuse by sibling
    /// scopes. Globals are never passed here, so they stay reserved program-wide.
    fn release(&mut self, checkpoint: usize) {
        debug_assert!(checkpoint <= self.reserved.len());
        while self.reserved.len() > checkpoint {
            let name = self.reserved.pop().unwrap();
            rewind_scope_suffixes(&mut self.next_scope_suffix, &name);
        }
    }

    /// How an unused declared local is spelled when it has strong evidence
    /// (see [`UnusedSpelling`]). A tuple slot, a weak or type-only name, or a
    /// generic one stays `_`.
    fn unused_spelling(&self, assign: &crate::Assign, local: &RcLocal, is_root: bool) -> UnusedSpelling {
        let ([_], [value]) = (assign.left.as_slice(), assign.right.as_slice()) else {
            return UnusedSpelling::Underscore;
        };
        let Some(hint) = self.hints.get(&local_ptr(local)) else {
            return UnusedSpelling::Underscore;
        };
        if hint.score < 50
            || hint.role != NameRole::Noun
            || is_generic_semantic_name(&hint.name)
            || is_constructor_type_name(value, &hint.name)
        {
            return UnusedSpelling::Underscore;
        }
        // A chunk's header imports: `require`, services, children and field
        // aliases.
        let header = match value {
            // `require`, or the `Require` a script made of its own.
            RValue::Call(call) | RValue::Select(Select::Call(call)) => {
                call.arguments.len() == 1
                    && (global_name(&call.value) == Some("require")
                        || matches!(&*call.value, RValue::Local(loader)
                            if self.hint_name(loader).is_some_and(|name| name.eq_ignore_ascii_case("require"))))
            }
            RValue::MethodCall(call) | RValue::Select(Select::MethodCall(call)) => {
                matches!(call.method.as_str(), "GetService" | "WaitForChild" | "FindFirstChild" | "FindFirstAncestor")
                    && call.arguments.first().and_then(string_literal).is_some()
            }
            RValue::Index(index) => index_key(index).is_some(),
            _ => false,
        };
        if is_root && header { UnusedSpelling::SourceSpelled } else { UnusedSpelling::Hinted }
    }

    fn unused_binding_name(&self, ptr: usize, unused: UnusedSpelling) -> Option<String> {
        let hint = self.spelled(ptr, self.hints.get(&ptr)?.name.clone());
        match unused {
            UnusedSpelling::Underscore => None,
            UnusedSpelling::SourceSpelled => Some(hint),
            UnusedSpelling::Hinted => {
                let name = format!("_{}", crate::name_spelling::strip_private(&hint));
                (!matches!(name.as_str(), "_G" | "_VERSION" | "_ENV")).then_some(name)
            }
        }
    }

    /// `value`: the value a single declaration binds the local to, if any.
    fn name_one(
        &mut self,
        local: &RcLocal,
        default_prefix: &str,
        policy: ReusePolicy,
        unused: UnusedSpelling,
        value: Option<&RValue>,
    ) {
        #[cfg(test)]
        preparation_tests::note_name_owner(local);
        let ptr = local_ptr(local);
        let mut lock = local.0 .0.lock();
        if !self.named.insert(ptr) {
            self.repeated_declaration = true;
            if let Some(name) = &lock.0
                && name != "_"
                && self.reserved.insert(name.clone())
            {
                if self.dont_reuse_var {
                    self.used_file_names.insert(name.clone());
                }
            }
            return;
        }
        if let Some(name) = lock.source_name().map(str::to_string) {
            let spelled = self.unique(&name, policy);
            lock.set_counted_name(spelled, &name);
            lock.4.name_tier = crate::NameTier::Source;
            return;
        }
        if lock.0.as_deref().is_some_and(is_constant_identifier)
            && let Some(name) = lock.0.clone()
        {
            let spelled = self.unique(&name, policy);
            lock.set_counted_name(spelled, &name);
            lock.4.name_tier = crate::NameTier::Evidence;
            return;
        }
        // Late irreducible-control-flow dispatchers deliberately carry semantic
        // names.  They are minted after the normal hint-gathering phase, so
        // renaming them through the default path would degrade the rare fallback
        // to opaque `vN` state variables.  Preserve the readable base while still
        // applying normal collision handling across nested dispatchers/user names.
        if matches!(lock.0.as_deref(), Some("controlFlowState" | "controlFlowJumped" | "controlFlowExit"))
            && let Some(name) = lock.0.clone()
        {
            let spelled = self.unique(&name, policy);
            lock.set_counted_name(spelled, &name);
            return;
        }
        if !(self.rename || lock.0.is_none()) {
            return;
        }
        lock.4.name_tier = self.hints.get(&ptr)
            .map_or(crate::NameTier::Generated, |hint| crate::NameTier::from_priority(hint.score));
        // An unused local (its only reference is the declaration itself) is named
        // `_`, which is idiomatic and needs no uniqueness handling — UNLESS it is
        // a recovered local function (closure-bound) whose calls were inlined away
        // by the Luau -O2 compiler, which we keep named so it reads as itself,
        // or a declaration with strong evidence (`local _player = data.Player`,
        // a header `local OnEvent = Fusion.OnEvent`; see `UnusedSpelling`).
        // The script's own global `_` keeps its name: the local would shadow
        // it for every later read.
        if Arc::count(&local.0 .0) == 1 && !self.reserved.contains("_") {
            let base = if self.closure_locals.contains(&ptr) {
                self.hints.get(&ptr).map(|hint| hint.name.clone())
            } else {
                self.unused_binding_name(ptr, unused)
            };
            match base.map(crate::name_spelling::binding_spelling) {
                Some(base) => {
                    let spelled = self.unique(&base, policy);
                    lock.set_counted_name(spelled, &base);
                }
                None => {
                    lock.0 = Some("_".to_string());
                    lock.4.name_tier = crate::NameTier::Generated;
                }
            }
            return;
        }
        let mut base = match self.hints.get(&ptr) {
            Some(hint) => self.spelled(ptr, hint.name.clone()),
            None => default_prefix.to_string(),
        };
        // A derived name never spells a builtin (`type` reads `kind`), but a
        // local aliasing a global is spelled as the global it holds (`local
        // type = type`): `unique` counts it past a global the script reads.
        if !value.is_some_and(|value| matches!(value, RValue::Global(global) if global.0 == base.as_bytes())) {
            base = crate::name_spelling::binding_spelling(base);
        }
        // Nested loop counters read `i`, `j`, `k`, as source spells them.
        if policy == ReusePolicy::LoopReusable
            && base == "i"
            && let Some(free) = ["i", "j", "k"].into_iter().find(|name| !self.name_is_taken(name, policy))
        {
            base = free.to_string();
        }
        // `local clone = stand:Clone()` before `local function clone()`: the
        // function has its name from the bytecode, the local from a guess.
        let kept = !self.named_functions.contains(&ptr) && self.names_a_function(&base);
        let spelled = self.unique_beside(&base, policy, kept);
        lock.set_counted_name(spelled, &base);
        // `light2` for `self._light` beside a visible `light`: the final
        // namer tries the field's own spelling `_light` before the counter.
        lock.4.private_stem = lock.4.suffix_stem != 0 && value.is_some_and(|value| reads_private_field(value, &base));
    }

    /// First pass: gather reserved globals and per-local naming hints.
    fn collect(&mut self, block: &mut Block, is_root: bool) {
        for statement in &mut block.0 {
            self.at_root = is_root;
            let mut globals: Vec<String> = Vec::new();
            // An unfused SETLIST uses the Luau table.pack builtin to retain
            // nils and multret arity. Its formatter expansion must not resolve
            // to a local that happens to receive the name `table`.
            if matches!(statement, Statement::SetList(list) if list.tail.is_some()) {
                globals.push("table".to_string());
            }
            let mut functions = Vec::new();
            statement.post_traverse_values(&mut |value| -> Option<()> {
                match value {
                    Either::Right(RValue::Literal(crate::Literal::Vector(..) | crate::Literal::VectorD(..))) => {
                        // Literal formatting introduces this builtin even when
                        // the input bytecode contains no GETGLOBAL for it.
                        globals.push(self.vector_global.to_string());
                    }
                    Either::Right(RValue::Global(global)) | Either::Left(crate::LValue::Global(global)) => {
                        match std::str::from_utf8(&global.0) {
                            Ok(name) if crate::formatter::Formatter::<std::fmt::Formatter>::is_valid_name(&global.0) => {
                                if !self.reserved.contains(name) {
                                    globals.push(name.to_string())
                                }
                            }
                            // A name no identifier spells prints as
                            // `getfenv(1)["name"]`: that `getfenv` must
                            // stay the global.
                            _ => globals.push("getfenv".to_string()),
                        }
                    }
                    Either::Right(RValue::Closure(closure)) => {
                        functions.push(closure.function.clone());
                    }
                    Either::Right(RValue::MethodCall(method_call))
                    | Either::Right(RValue::Select(Select::MethodCall(method_call))) => {
                        self.collect_method_usage(method_call);
                        // Connect callbacks nested in an expression (assigned, or
                        // an argument of another call); bare-statement connects are
                        // handled in the statement match below.
                        self.event_callback_hint(method_call);
                        self.fusion_callback_hint(method_call);
                    }
                    Either::Right(RValue::Call(call))
                    | Either::Right(RValue::Select(Select::Call(call))) => {
                        self.comparator_hint(call);
                    }
                    Either::Right(RValue::Table(table)) => {
                        for (key, value) in &table.0 {
                            if let (Some(RValue::Literal(Literal::String(_))), RValue::Closure(closure)) = (key, value) {
                                self.receiver_hint(&closure.function.lock());
                            }
                        }
                    }
                    _ => {}
                }
                None
            });
            self.reserved.extend(globals);
            // A bare builder statement names `use` before its callback's body
            // is visited, as an expression-position one already is.
            if let Statement::MethodCall(method_call) = &*statement {
                self.fusion_callback_hint(method_call);
            }
            for function in functions {
                let address = Arc::as_ptr(&function.0).addr();
                let mut function = function.lock();
                // Parameter heuristics need the whole function: a component (one
                // that renders an element) whose parameter is read as a record is
                // `props`; a parameter stored under an `onX`/`setX` field is that
                // callback.
                // Scanning for element creation is needed only for a
                // record-like parameter; do it at most once per function.
                let mut renders_element = None;
                for (index, param) in function.parameters.iter().enumerate() {
                    let component = index == 0 && function.name.as_deref().and_then(pascal_name).is_some()
                        && self.usage.get(&local_ptr(param)).is_some_and(|usage| !usage.string_fields_read.is_empty()
                            && !usage.used_as_callee && !usage.field_written && !usage.custom_method_seen && !usage.instance_method_seen);
                    if (component || self.props_param_qualifies(param))
                        && *renders_element.get_or_insert_with(|| {
                            uses_create_element(&function.body, &self.create_element_aliases)
                        })
                    {
                        self.set_hint_str(param, "props", 50);
                    }
                    self.callback_hint(param);
                    self.usage_param_hint(param);
                    // The bytecode names a type only for non-table parameters.
                    let declared = function.parameter_name_hints.get(index).is_some_and(Option::is_some);
                    self.param_dataflow_hint(param, declared);
                }
                let receiver_like = function
                    .parameters
                    .first()
                    .and_then(|p0| self.usage.get(&local_ptr(p0)))
                    .is_some_and(|usage| {
                        !usage.string_fields_read.is_empty()
                            || usage.field_written
                            || usage.instance_method_seen
                    });
                // What a function named for what it gives (`getScanRoots`)
                // returns on every path, a local of its own: `scanRoots`.
                if let Some(name) = function.name.as_deref().and_then(set_name)
                    && let [value] | [_, value] = function.parameters.as_slice()
                    && (function.parameters.len() == 1 || receiver_like)
                {
                    self.set_hint(value, name, 25);
                }
                if let Some(noun) = function.name.as_deref().and_then(helper_result_noun)
                    && let Some(returned) = only_returned_local(&function.body)
                    && !function.parameters.contains(&returned)
                {
                    self.set_hint(&returned, noun, 40);
                }
                self.receiver_like_depth += usize::from(receiver_like);
                self.function_stack.push(address);
                self.collect(&mut function.body, false);
                self.function_stack.pop();
                self.receiver_like_depth -= usize::from(receiver_like);
            }

            match &*statement {
                // Bare-statement connects/sorts (`sig:Connect(fn)`,
                // `table.sort(t, fn)`): `post_traverse_values` only exposes a
                // statement's *nested* rvalues, never its own top-level call node,
                // so these must be matched at the statement level.
                Statement::MethodCall(method_call) => {
                    self.collect_method_usage(method_call);
                    self.event_callback_hint(method_call)
                }
                Statement::Call(call) => self.comparator_hint(call),
                Statement::Assign(assign) => {
                    for (right_index, rvalue) in assign.right.iter().enumerate() {
                        if right_index + 1 == assign.right.len()
                            && let RValue::Call(call) | RValue::Select(Select::Call(call)) = rvalue
                        {
                            self.apply_pcall_tuple_hints(assign, call, right_index);
                            self.apply_yield_tuple_hints(assign, call, right_index);
                            self.apply_use_state_tuple_hints(assign, call, right_index);
                        }
                    }
                    self.apply_api_tuple_hints(assign);

                    for (lvalue, rvalue) in assign.left.iter().zip(&assign.right) {
                        if let (LValue::Index(_), RValue::Closure(closure)) = (lvalue, rvalue) {
                            self.receiver_hint(&closure.function.lock());
                        }
                    }
                    for (index, lvalue) in assign.left.iter().enumerate() {
                        if let Some(local) = lvalue.as_local()
                            && let Some(rvalue) = assign.right.get(index)
                        {
                            let ptr = local_ptr(local);
                            // One write that can name it disagrees with no other.
                            let conflict = self.usage.get(&ptr).is_some_and(|u| u.incoming_parameter
                                || u.unknown_value_write
                                || (u.assignment_sources > 1 && u.assignment_name_conflict && u.naming_sources != 1));
                            self.children_or_result_hint(local);
                            if let RValue::Closure(closure) = rvalue {
                                if let Some(name) = closure.function.lock().name.as_deref().and_then(sanitize_preserve) {
                                    for function in &self.function_stack {
                                        self.function_names.entry(*function).or_default().push(name.clone());
                                    }
                                    self.named_functions.insert(local_ptr(local));
                                }
                                self.closure_locals.insert(local_ptr(local));
                                // A closure stored under an `onClose`/`setX` field
                                // takes that field's name.
                                self.callback_hint(local);
                            }
                            if is_root && assign.prefix && makes_module(rvalue) {
                                self.module_table_locals.insert(local_ptr(local));
                            }
                            if let RValue::Table(table) = rvalue {
                                if !conflict && let Some(hint) = table_collection_hint(table) {
                                    self.set_hint(local, hint, 90);
                                }
                                // An EMPTY table later used as a metatable
                                // (`setmetatable(_, X)`) or colon-
                                // invoked (`X:method()`) is an OOP class table; name
                                // it `class`. The empty-table gate is what makes the
                                // (otherwise broad) class signals sound — a bare `{}`
                                // that is metatable-/colon-used can only be a class.
                                // Score 36 is far below the module name (100) and
                                // collection (90), so a returned module class keeps
                                // its script-derived name.
                                //
                                // NOTE: an empty `{}` IS `is_movable_single_value`
                                // (vacuously — `.all()` over no entries), so a SINGLE-
                                // USE empty-table temp WOULD be folded by the later
                                // `inline_single_use_temps` (-1 line). Naming it `class`
                                // makes `is_generated_temp` false and suppresses that
                                // inline (+1 line). So additionally gate on it NOT being
                                // that inline shape (`reads == 1 && writes == 1 &&
                                // !captured`); a genuine class table is referenced by
                                // its metatable / method defs / return, hence always
                                // multi-use, so this never drops a real class (all 3
                                // corpus sites keep `class`).
                                let inlinable_temp = self
                                    .counts
                                    .get(&local_ptr(local))
                                    .is_some_and(|u| u.reads == 1 && u.writes == 1 && !u.captured);
                                if !conflict && table.0.is_empty()
                                    && !inlinable_temp
                                    && self.class_signal_locals.contains(&local_ptr(local))
                                {
                                    self.set_hint_str(local, "class", 36);
                                }
                                // `local self = {}; setmetatable(self, Class); ...; return self`
                                if !conflict && !is_root
                                    && self.usage.get(&ptr).is_some_and(|usage| usage.given_metatable && usage.returned)
                                {
                                    self.set_hint_str(local, "self", 58);
                                }
                            }
                            // RHS-derived naming must not fire on a
                            // `conditional_expressions` diamond temp (`local v; if c then
                            // v = A else v = B end; use(v)`): naming it makes
                            // `is_generated_temp(v)` false and suppresses the collapse to
                            // `if c then A else B` (+lines). Such a temp is exactly the
                            // pass's gate `reads == 1 && writes == 3 && !captured`
                            // (conditional_expressions.rs:99); `is_collapse_candidate`
                            // mirrors it. Naming on a *single*-reassign (`local v; v = X`,
                            // writes == 2) or any multi-read local stays enabled, so the
                            // common hoisted-init names are preserved.
                            let collapse_candidate = self.is_collapse_candidate(local_ptr(local));
                            if !collapse_candidate {
                                // Since a time read once, or since one a local
                                // read off the clock (`now - lastTime`).
                                if !conflict && let RValue::Binary(binary) = rvalue
                                    && let Some((base, clock)) = clock_delta(binary, &self.usage)
                                    && self.usage.get(&base).is_some_and(|u| u.clock == Some(clock)
                                        && !u.clock_invalid_write && !u.incoming_parameter)
                                    && self.counts.get(&ptr).is_some_and(|u| u.writes == 1)
                                    && (self.counts.get(&base).is_some_and(|u| u.writes == 1) || Clock::delta(binary).is_none())
                                {
                                    self.set_hint_str(local, "elapsed", 61);
                                }
                                if let Some(hint) = instance_constructor_hint(rvalue) {
                                    self.note_instance_assignment(local, hint);
                                } else {
                                    if !is_instance_compatible_placeholder(rvalue) {
                                        self.instance_assignment_conflicts.insert(local_ptr(local));
                                    }
                                    if let Some(hint) = assignment_hint(rvalue, &self.callee_aliases) {
                                        let role = rvalue_name_role(rvalue, &hint, 0);
                                        if let Some(evidence) = &mut self.evidence {
                                            evidence.register(ptr, local.stable_id());
                                            if conflict {
                                                evidence.record(ptr, &hint, 60, self.evidence_rule, std::panic::Location::caller());
                                                evidence.invalidate(ptr, "conflicting_assignment_names");
                                            }
                                        }
                                        if !conflict {
                                            self.set_hint_ptr_with_role(ptr, hint, 60, role);
                                        }
                                    }
                                    // A dynamic FindFirstChild/WaitForChild result
                                    // has only the honest hypernym `child`. Keep it
                                    // below concrete body/type evidence (`IsA`,
                                    // collection context), and out of rvalue_hint
                                    // so nested require paths cannot leak it onto
                                    // the module export local.
                                    if !conflict && let Some(hint) = dynamic_child_lookup_rvalue_hint(rvalue) {
                                        self.set_hint(local, hint, 50);
                                    }
                                }
                                if !conflict && let RValue::Closure(closure) = rvalue
                                    && let Some(name) = closure
                                        .function
                                        .lock()
                                        .name
                                        .as_deref()
                                        .and_then(sanitize_preserve)
                                {
                                    self.set_hint(local, name, 80);
                                }
                            }
                            // §2.7 predicate/boolean naming fires only on DECLARATIONS
                            // (still prefix-gated) and additionally never on a collapse
                            // candidate.
                            if assign.prefix && !collapse_candidate && !conflict {
                                // §2.7 Layer A: a predicate-call result reads as the
                                // predicate's subject (`local v = isFoo(x)` -> `foo`).
                                // Score 60 = rvalue_hint tier; `call_hint` returns
                                // nothing for a local-function callee, so this fills the
                                // empty slot without contending with a stronger hint.
                                if let Some(name) = self.predicate_call_hint(rvalue) {
                                    self.set_hint(local, name, 60);
                                }
                                // §2.7 Layer B: a boolean field/attribute test reads as
                                // the subject (`local v = X.Field == true` -> `field`).
                                // Score 58, just below the direct rvalue_hint tier.
                                if let Some(name) = boolean_compare_hint(rvalue) {
                                    self.set_hint(local, name, 58);
                                }
                                // Factory/getter call result -> its subject
                                // (`local v = getOwnPlot()` -> `ownPlot`). Score 60 =
                                // rvalue_hint tier; `call_hint` returns nothing for a
                                // local-function callee, so this fills the empty slot.
                                if let Some(name) = self.verb_call_hint(rvalue) {
                                    // A lookup helper's hypernym (`findChild` -> `child`)
                                    // is a fallback: the name a constant argument gives
                                    // (`refine_names`) or any evidence decides first.
                                    let score = if matches!(name.as_str(), "child" | "descendant") { 20 } else { 60 };
                                    self.set_hint(local, name, score);
                                }
                                // `TweenService:Create(...)` result -> `tween`
                                // (`method_call_hint` returns nothing for `:Create`).
                                if let Some(name) = self.tween_create_hint(rvalue) {
                                    self.set_hint(local, name, 60);
                                }
                                // `use(props.Size)` -> `size`.
                                if let Some(name) = self.state_read_hint(rvalue) {
                                    self.set_hint(local, name, 56);
                                }
                                // `use(deviceScale)` -> `currentDeviceScale`.
                                if let Some(name) = self.state_value_hint(rvalue) {
                                    self.set_hint(local, name, 40);
                                }
                            }
                            if assign.prefix
                                && self.is_inlinable_temp(local)
                                && is_movable_single_value(rvalue)
                            {
                                self.movable_temp_locals.insert(local_ptr(local));
                            }
                            if assign.prefix && module_load(rvalue).is_some() { self.loaded.insert(local_ptr(local)); }
                            if assign.prefix && !conflict && let Some(name) = self.import_name(local, rvalue, is_root) {
                                self.set_hint(local, name, 75);
                            }
                            let class_name = self.usage.get(&local_ptr(local)).and_then(|usage| usage.class_name.name()).map(str::to_string);
                            if let Some(name) = class_name.filter(|_| !collapse_candidate) {
                                self.set_hint(local, name, 92);
                            }
                            // `local cooldown = 2` stored once more from a call
                            // is named as if that call declared it.
                            let names = assign.prefix || !matches!(rvalue, RValue::Literal(_))
                                && !keeps_assignment_role(local, rvalue)
                                && self.usage.get(&ptr).is_some_and(|usage| usage.naming_sources == 1);
                            if names && !collapse_candidate && !conflict {
                                self.declaration_fallback_hints(local, rvalue);
                            }
                            if !conflict { self.ref_hint(local, rvalue); }
                            // Generic guarded-lookup children get parent-qualified
                            // (`plantedSeedsClient`) rather than colliding to
                            // `client`/`client2`.
                            if !conflict && let Some((name, score)) = self.guarded_lookup_qualified_hint(rvalue)
                            {
                                self.set_hint(local, name, score);
                            }
                            // Chunk-root header aliases keep the member's
                            // PascalCase spelling, if the member's name wins.
                            if is_root
                                && assign.prefix
                                && assign.left.len() == 1
                                && assign.right.len() == 1
                                && let Some(spelling) = self.root_alias_spelling(rvalue)
                            {
                                self.root_spellings.insert(local_ptr(local), spelling);
                            }
                        }
                    }
                }
                Statement::NumericFor(numeric_for) => {
                    self.set_hint_str(&numeric_for.counter, "i", 40);
                    if let RValue::Local(limit) = &numeric_for.limit {
                        let role = if is_number(&numeric_for.initial, 1.0) && is_number(&numeric_for.step, 1.0) {
                            "count"
                        } else {
                            "limit"
                        };
                        self.set_hint_str(limit, role, 30);
                    }
                    if let RValue::Local(step) = &numeric_for.step {
                        self.set_hint_str(step, "step", 30);
                    }
                }
                Statement::GenericFor(generic_for) => {
                    let names = iterator_names(&generic_for.right, &self.callee_aliases);
                    // The element (second) variable can be named after the
                    // collection it iterates: `for index, crop in crops`.
                    let element_name = self.collection_element_name(&generic_for.right).or_else(|| {
                        generic_for.right.first().and_then(|value| match unwrap_iter_arg(value, &self.callee_aliases) {
                            RValue::Local(local) if self.usage.get(&local_ptr(local)).is_some_and(|usage| usage.typeof_conflict) => Some("item".to_string()),
                            _ => None,
                        })
                    });
                    for (index, res_local) in generic_for.res_locals.iter().enumerate() {
                        // Loop binders are not function parameters, but they can
                        // carry the same exact API-slot dataflow. In particular,
                        // `for _, name in ipairs({...}); FindFirstChild(name)`
                        // should expose that the iterated string is a child name.
                        self.api_slot_local_hint(res_local);
                        if index == 1
                            && let Some(element_name) = &element_name
                        {
                            self.set_hint(res_local, element_name.clone(), 47);
                            continue;
                        }
                        if index == 1 && self.iterates_bare_collection(&generic_for.right) {
                            self.set_hint_str(res_local, "item", 30);
                        }
                        let base = names
                            .as_ref()
                            .and_then(|n| n.get(index).copied())
                            .unwrap_or(if index == 0 { "k" } else { "v" });
                        match base {
                            "child" | "descendant" => {
                                self.set_context_hint_str(res_local, base, 45)
                            }
                            _ => self.set_hint_str(res_local, base, 30),
                        }
                    }
                }
                _ => {}
            }

            match &*statement {
                Statement::If(r#if) => {
                    self.collect(&mut r#if.then_block.lock(), false);
                    self.collect(&mut r#if.else_block.lock(), false);
                }
                Statement::While(r#while) => self.collect(&mut r#while.block.lock(), false),
                Statement::Repeat(repeat) => self.collect(&mut repeat.block.lock(), false),
                Statement::NumericFor(numeric_for) => {
                    self.collect(&mut numeric_for.block.lock(), false)
                }
                Statement::GenericFor(generic_for) => {
                    self.collect(&mut generic_for.block.lock(), false)
                }
                _ => {}
            }
        }

        if is_root
            && let Some(Statement::Return(ret)) = block.0.last()
            && let [RValue::Local(local)] = ret.values.as_slice()
            && self.module_table_locals.contains(&local_ptr(local))
        {
            // A function the script itself names `Ink` keeps that name.
            match self.module_hint.clone().filter(|name| !self.names_a_function(name)) {
                Some(module_hint) => self.set_hint(local, module_hint, 100),
                None => self.set_hint_str(local, "Module", 10),
            }
        }
    }

    /// Second pass: assign names. Outer/earlier locals are named before the
    /// locals of nested closures so they get the shorter, lower-numbered names.
    ///
    /// Names are reserved lexically: a `Block`'s prefix-assign locals stay
    /// reserved for the whole block (and its nested scopes), then are released so
    /// sibling blocks may reuse them; a `for`'s loop variables and a closure's
    /// parameters are reserved only for their own body. Enclosing-scope names
    /// remain reserved while naming nested scopes, so an inner local can never
    /// collide with a still-visible outer local (including a captured upvalue).
    fn apply(&mut self, block: &mut Block, is_root: bool) {
        // Names reserved by prefix-assign locals declared directly in this block.
        // They remain visible until the end of the block, so release them last.
        let block_scope = self.reserved.len();
        for statement in &mut block.0 {
            // Name the locals this statement declares directly into the block
            // scope BEFORE recursing into the statement's own nested scopes, so
            // the earliest declaration keeps the un-suffixed name.
            if let Statement::Assign(assign) = &*statement
                && assign.prefix
            {
                let single = assign.left.len() == assign.right.len();
                for (index, lvalue) in assign.left.iter().enumerate() {
                    if let Some(local) = lvalue.as_local() {
                        // Only an unused local (see `name_one`) needs it.
                        let unused = if Arc::count(&local.0 .0) == 1 {
                            self.unused_spelling(assign, local, is_root)
                        } else {
                            UnusedSpelling::Underscore
                        };
                        let value = assign.right.get(index).filter(|_| single);
                        self.name_one(local, "v", ReusePolicy::FileUnique, unused, value);
                    }
                }
            }

            // Closures appearing anywhere in this statement: their parameters are
            // scoped to the closure body only, so name them and apply the body in
            // a fresh scope, then release it for sibling closures to reuse.
            for function in created_functions(statement, self.creating.as_ref()) {
                self.function_stack.push(Arc::as_ptr(&function.0).addr());
                let mut function = function.lock();
                let param_scope = self.reserved.len();
                for (index, param) in function.parameters.iter().enumerate() {
                    // A bytecode type hint (`cframe`, `callback`, ...) is the
                    // weakest evidence: it fills in only when no usage-derived
                    // hint exists for the parameter. Against another type name
                    // (a caller's `Vector2.new(...)`), the declared type wins.
                    if let Some(hint) = function
                        .parameter_name_hints
                        .get(index)
                        .and_then(|hint| hint.clone())
                    {
                        if let Some(evidence) = &mut self.evidence {
                            evidence.register(local_ptr(param), param.stable_id());
                            evidence.record(local_ptr(param), &hint, TYPE_HINT_SCORE,
                                "bytecode_parameter_type_fallback", std::panic::Location::caller());
                        }
                        let slot = self.hints.entry(local_ptr(param)).or_insert(Hint {
                            name: hint.clone(),
                            score: TYPE_HINT_SCORE,
                            role: NameRole::Noun,
                        });
                        if slot.score <= TYPE_HINT_SCORE {
                            *slot = Hint { name: hint, score: TYPE_HINT_SCORE, role: NameRole::Noun };
                        }
                    }
                    self.name_one(param, "p", ReusePolicy::FileUnique, UnusedSpelling::Underscore, None);
                }
                self.apply(&mut function.body, false);
                self.release(param_scope);
                self.function_stack.pop();
            }

            // Nested blocks. A `for`'s loop variables are scoped to its body, so
            // name them into a fresh scope, apply the body, then release them so
            // sibling loops reuse `i`/`k`/`v`.
            match &*statement {
                Statement::If(r#if) => {
                    self.apply(&mut r#if.then_block.lock(), false);
                    self.apply(&mut r#if.else_block.lock(), false);
                }
                Statement::While(r#while) => self.apply(&mut r#while.block.lock(), false),
                Statement::Repeat(repeat) => self.apply(&mut repeat.block.lock(), false),
                Statement::NumericFor(numeric_for) => {
                    let loop_scope = self.reserved.len();
                    self.name_one(
                        &numeric_for.counter,
                        "v",
                        ReusePolicy::LoopReusable,
                        UnusedSpelling::Underscore,
                        None,
                    );
                    self.apply(&mut numeric_for.block.lock(), false);
                    self.release(loop_scope);
                }
                Statement::GenericFor(generic_for) => {
                    let loop_scope = self.reserved.len();
                    for res_local in &generic_for.res_locals {
                        self.name_one(res_local, "v", ReusePolicy::LoopReusable, UnusedSpelling::Underscore, None);
                    }
                    self.apply(&mut generic_for.block.lock(), false);
                    self.release(loop_scope);
                }
                _ => {}
            }
        }
        self.release(block_scope);
    }
}

fn record_local_function_call(
    call: &Call,
    ptr: usize,
    parameters: usize,
    namer: &Namer,
    consensus: &mut FxHashMap<usize, ParamConsensus>,
) {
    let state = consensus.entry(ptr).or_insert_with(|| ParamConsensus {
        calls: 0,
        names: vec![None; parameters],
        valid: vec![true; parameters],
    });
    state.calls += 1;
    for index in 0..parameters {
        // A rebuilt call's literal or left-out argument says nothing about
        // the slot: Luau folded the argument into the copy, so the call
        // passes the constant the copy shows, or one inferred for it.
        let argument = call.arguments.get(index);
        if call.rebuilt.is_some() && argument.is_none_or(|argument| matches!(argument, RValue::Literal(_))) {
            continue;
        }
        let Some(name) = argument.and_then(|argument| namer.callsite_argument_name(argument)) else {
            state.valid[index] = false;
            continue;
        };
        match &mut state.names[index] {
            None => state.names[index] = Some(name),
            Some(existing) if existing.name != name.name || existing.role != name.role => state.valid[index] = false,
            Some(existing) => existing.score = existing.score.min(name.score),
        }
    }
}

/// The calls of a helper written in the source decide its parameters'
/// names; the calls the de-inliner rebuilt (whose original call sites are
/// unknown) only where it has none, and its calls of itself (passing values
/// of its own making, `deepCopy(child)`) only where it has neither.
fn collect_local_function_calls<P>(
    block: &Block,
    definitions: &FxHashMap<usize, Vec<P>>,
    namer: &Namer,
    consensus: &mut FxHashMap<usize, ParamConsensus>,
) {
    let mut rebuilt = FxHashMap::<usize, ParamConsensus>::default();
    let mut recursive = FxHashMap::<usize, ParamConsensus>::default();
    visit_local_function_calls(block, definitions, &mut |call, binder, parameters, own| {
        let votes = if own {
            &mut recursive
        } else if call.rebuilt.is_some() {
            &mut rebuilt
        } else {
            &mut *consensus
        };
        record_local_function_call(call, binder, parameters.len(), namer, votes);
    });
    for (binder, state) in rebuilt.into_iter().chain(recursive) {
        consensus.entry(binder).or_insert(state);
    }
}

/// Every call `f(...)` of a local function in `definitions`, in `block` and
/// the closures inside it, with the callee's binder and parameters, and
/// whether the call is made inside that function's own body.
fn visit_local_function_calls<P>(
    block: &Block,
    definitions: &FxHashMap<usize, Vec<P>>,
    visit: &mut impl FnMut(&Call, usize, &[P], bool),
) {
    visit_calls_inside(block, definitions, &mut Vec::new(), visit);
}

/// [`visit_local_function_calls`] within the bodies of the binders `inside`.
fn visit_calls_inside<P>(
    block: &Block,
    definitions: &FxHashMap<usize, Vec<P>>,
    inside: &mut Vec<usize>,
    visit: &mut impl FnMut(&Call, usize, &[P], bool),
) {
    for statement in &block.0 {
        if let Statement::Call(call) = statement {
            visit_local_function_call(call, definitions, inside, visit);
        }
        if let Statement::Assign(assign) = statement {
            for (index, value) in assign.right.iter().enumerate() {
                // `f = function ... end`: its body is inside `f`.
                let binder = match (assign.left.get(index), value) {
                    (Some(LValue::Local(binder)), RValue::Closure(_)) if definitions.contains_key(&local_ptr(binder)) => {
                        Some(local_ptr(binder))
                    }
                    _ => None,
                };
                inside.extend(binder);
                visit_calls_in_rvalue(value, definitions, inside, visit);
                if binder.is_some() {
                    inside.pop();
                }
            }
            for left in &assign.left {
                if let LValue::Index(index) = left {
                    visit_calls_in_rvalue(&index.left, definitions, inside, visit);
                    visit_calls_in_rvalue(&index.right, definitions, inside, visit);
                }
            }
        } else {
            crate::deinline::visit_stmt_rvalues(statement, &mut |value| {
                visit_calls_in_rvalue(value, definitions, inside, visit);
                true
            });
        }
        match statement {
            Statement::If(node) => {
                visit_calls_inside(&node.then_block.lock(), definitions, inside, visit);
                visit_calls_inside(&node.else_block.lock(), definitions, inside, visit);
            }
            Statement::While(node) => visit_calls_inside(&node.block.lock(), definitions, inside, visit),
            Statement::Repeat(node) => visit_calls_inside(&node.block.lock(), definitions, inside, visit),
            Statement::NumericFor(node) => visit_calls_inside(&node.block.lock(), definitions, inside, visit),
            Statement::GenericFor(node) => visit_calls_inside(&node.block.lock(), definitions, inside, visit),
            _ => {}
        }
    }
}

fn visit_local_function_call<P>(
    call: &Call,
    definitions: &FxHashMap<usize, Vec<P>>,
    inside: &[usize],
    visit: &mut impl FnMut(&Call, usize, &[P], bool),
) {
    if let RValue::Local(binder) = &*call.value
        && let Some(parameters) = definitions.get(&local_ptr(binder))
    {
        let ptr = local_ptr(binder);
        visit(call, ptr, parameters, inside.contains(&ptr));
    }
}

fn visit_calls_in_rvalue<P>(
    value: &RValue,
    definitions: &FxHashMap<usize, Vec<P>>,
    inside: &mut Vec<usize>,
    visit: &mut impl FnMut(&Call, usize, &[P], bool),
) {
    match value {
        RValue::Call(call) | RValue::Select(Select::Call(call)) => visit_local_function_call(call, definitions, inside, visit),
        RValue::Closure(closure) => {
            visit_calls_inside(&closure.function.lock().body, definitions, inside, visit);
            return;
        }
        _ => {}
    }
    value.visit_rvalues(&mut |child| {
        visit_calls_in_rvalue(child, definitions, inside, visit);
        true
    });
}

/// The functions `statement` creates; `creating`: the statements that do.
fn created_functions(statement: &mut Statement, creating: Option<&FxHashSet<usize>>)
    -> Vec<by_address::ByAddress<Arc<parking_lot::Mutex<crate::Function>>>> {
    let mut functions = Vec::new();
    if creating.is_none_or(|creating| creating.contains(&std::ptr::from_ref(statement).addr())) {
        statement.post_traverse_values(&mut |value| -> Option<()> {
            if let Either::Right(RValue::Closure(closure)) = value {
                functions.push(closure.function.clone());
            }
            None
        });
    }
    functions
}

fn current_name(local: &RcLocal) -> Option<String> {
    local.0 .0.lock().0.clone().filter(|name| name != "_")
}

fn shadow_safe_base(name: &str) -> String {
    let base = name.trim_end_matches(|c: char| c.is_ascii_digit());
    // Collapse a *generated default* name to its prefix when re-suffixing to
    // avoid a shadow (`v12` -> `v`, `k3` -> `k`, `i2` -> `i`). Every generated
    // prefix is a single letter (`v`/`p`/`k`/`i`/`a`/`b`), so a single-char stem
    // is the reliable tell. A genuine semantic name that merely ends in a digit
    // (`color3`, `udim2`, `vector2` from the Roblox constructors) has a
    // multi-char stem and must keep its digits, or it would be re-suffixed off a
    // different, misleading stem (`color3` -> `color`/`color2`). A `== 1` test
    // (not `<= 1`) keeps an all-digit name — which `sanitize` never actually
    // emits — mapping to itself rather than to the empty string.
    if base.len() == 1 {
        base.to_string()
    } else {
        name.to_string()
    }
}

fn unique_visible_name(base: &str, visible: &FxHashMap<String, usize>) -> String {
    if !visible.contains_key(base) {
        return base.to_string();
    }
    let mut counter = 2;
    loop {
        let candidate = crate::name_spelling::suffixed(base, counter);
        if !visible.contains_key(&candidate) {
            return candidate;
        }
        counter += 1;
    }
}

fn restore_visible_names(visible: &mut FxHashMap<String, usize>, undo: &mut Vec<(String, Option<usize>)>, checkpoint: usize) {
    while undo.len() > checkpoint {
        let (name, previous) = undo.pop().unwrap();
        if let Some(ptr) = previous { visible.insert(name, ptr); }
        else { visible.remove(&name); }
    }
}

fn reserve_without_shadow(local: &RcLocal, visible: &mut FxHashMap<String, usize>, undo: &mut Vec<(String, Option<usize>)>) {
    let ptr = local_ptr(local);
    let Some(mut name) = current_name(local) else {
        return;
    };

    if visible.get(&name).is_some_and(|&existing| existing != ptr) {
        let mut lock = local.0 .0.lock();
        let base = lock.namer_stem().map_or_else(|| shadow_safe_base(&name), |(stem, _)| stem.to_string());
        let mut counter = 2;
        loop {
            let candidate = crate::name_spelling::suffixed(&base, counter);
            if !visible.contains_key(&candidate) {
                lock.set_counted_name(candidate.clone(), &base);
                name = candidate;
                break;
            }
            counter += 1;
        }
    }

    let previous = visible.insert(name.clone(), ptr);
    undo.push((name, previous));
}

fn split_reused_loop_local(
    local: &mut RcLocal,
    body: &mut Block,
    visible: &FxHashMap<String, usize>,
) {
    let ptr = local_ptr(local);
    if !visible.values().any(|&existing| existing == ptr) {
        return;
    }

    let base = current_name(local)
        .map(|name| shadow_safe_base(&name))
        .unwrap_or_else(|| "v".to_string());
    let name = unique_visible_name(&base, visible);
    let mut fresh = Local::new(None);
    fresh.set_counted_name(name, &base);
    let new_local = RcLocal::new(fresh);
    let mut map = std::collections::HashMap::new();
    map.insert(local.clone(), new_local.clone());
    crate::replace_locals::replace_locals(body, &map);
    *local = new_local;
}

fn avoid_shadowing_in_function(function: &mut crate::Function, visible: &mut FxHashMap<String, usize>, undo: &mut Vec<(String, Option<usize>)>,
    creating: Option<&FxHashSet<usize>>) {
    let checkpoint = undo.len();
    for parameter in &function.parameters {
        reserve_without_shadow(parameter, visible, undo);
    }
    avoid_shadowing(&mut function.body, visible, undo, creating);
    restore_visible_names(visible, undo, checkpoint);
}

fn avoid_shadowing(block: &mut Block, visible: &mut FxHashMap<String, usize>, undo: &mut Vec<(String, Option<usize>)>,
    creating: Option<&FxHashSet<usize>>) {
    let checkpoint = undo.len();
    for statement in &mut block.0 {
        if let Statement::Assign(assign) = &*statement
            && assign.prefix
        {
            for lvalue in &assign.left {
                if let Some(local) = lvalue.as_local() {
                    reserve_without_shadow(local, visible, undo);
                }
            }
        }

        for function in created_functions(statement, creating) {
            avoid_shadowing_in_function(&mut function.lock(), visible, undo, creating);
        }

        match statement {
            Statement::If(r#if) => {
                avoid_shadowing(&mut r#if.then_block.lock(), visible, undo, creating);
                avoid_shadowing(&mut r#if.else_block.lock(), visible, undo, creating);
            }
            Statement::While(r#while) => {
                avoid_shadowing(&mut r#while.block.lock(), visible, undo, creating)
            }
            Statement::Repeat(repeat) => avoid_shadowing(&mut repeat.block.lock(), visible, undo, creating),
            Statement::NumericFor(numeric_for) => {
                let loop_checkpoint = undo.len();
                let mut body = numeric_for.block.lock();
                split_reused_loop_local(&mut numeric_for.counter, &mut body, visible);
                reserve_without_shadow(&numeric_for.counter, visible, undo);
                avoid_shadowing(&mut body, visible, undo, creating);
                restore_visible_names(visible, undo, loop_checkpoint);
            }
            Statement::GenericFor(generic_for) => {
                let loop_checkpoint = undo.len();
                let mut body = generic_for.block.lock();
                for res_local in &mut generic_for.res_locals {
                    split_reused_loop_local(res_local, &mut body, visible);
                    reserve_without_shadow(res_local, visible, undo);
                }
                avoid_shadowing(&mut body, visible, undo, creating);
                restore_visible_names(visible, undo, loop_checkpoint);
            }
            _ => {}
        }
    }
    restore_visible_names(visible, undo, checkpoint);
}

pub fn name_locals(block: &mut Block, rename: bool) {
    name_locals_with_script_name(block, rename, None);
}

pub fn name_locals_with_script_name(block: &mut Block, rename: bool, script_name: Option<&str>) {
    name_locals_with_options(block, rename, script_name, NameLocalOptions::default());
}

pub fn name_locals_with_options(
    block: &mut Block,
    rename: bool,
    script_name: Option<&str>,
    options: NameLocalOptions,
) {
    name_locals_with_evidence(block, rename, script_name, options, false);
}

/// Collect all accepted hint proposals, including losers, without retaining any
/// local ownership or changing the winner/scope/cleanup decisions.
pub fn name_locals_with_evidence(
    block: &mut Block,
    rename: bool,
    script_name: Option<&str>,
    options: NameLocalOptions,
    collect_evidence: bool,
) -> crate::naming_evidence::Report {
    name_locals_impl::<false>(block, rename, script_name, options, collect_evidence)
}

fn name_locals_impl<const REFERENCE: bool>(
    block: &mut Block, rename: bool, script_name: Option<&str>, options: NameLocalOptions,
    collect_evidence: bool,
) -> crate::naming_evidence::Report {
    let mut evidence = collect_evidence.then(crate::naming_evidence::Collector::default);
    // All these facts describe the same immutable naming input. No fact is
    // shared across pipeline phases, worker publication, or final local splits.
    #[cfg(test)]
    let preparation = if REFERENCE { reference::prepare(block, collect_evidence) }
        else { NamingPreparation::for_naming(block, collect_evidence) };
    #[cfg(not(test))]
    let preparation = NamingPreparation::for_naming(block, collect_evidence);
    let NamingPreparation { create_element_aliases, collapse_candidates, class_signal_locals,
        field_aliases, mut callee_aliases, counts, identities, definitions, creating, methods, .. } = preparation;
    // An alias written again may call anything.
    callee_aliases.retain(|ptr, _| counts.get(ptr).is_some_and(|usage| usage.writes == 1));
    let mut usage = FxHashMap::with_capacity_and_hasher(counts.len(), Default::default());
    #[cfg(test)]
    if REFERENCE { reference::gather_usage(block, false, &create_element_aliases, &callee_aliases, &mut usage); }
    else { gather_usage(block, false, &create_element_aliases, &field_aliases, &callee_aliases, &mut usage); }
    #[cfg(not(test))]
    gather_usage(block, false, &create_element_aliases, &field_aliases, &callee_aliases, &mut usage);
    if let (Some(evidence), Some(identities)) = (&mut evidence, identities) {
        for (ptr, id) in identities { evidence.register(ptr, id); }
    }
    drop(field_aliases);
    // Carry count/size roles back through immutable scalar snapshots.
    // This names parameters only; it cannot pin an otherwise removable temp.
    for _ in 0..8 {
        let sources: Vec<_> = usage.iter().flat_map(|(ptr, fact)| {
            let stable = counts.get(ptr).is_some_and(|u| u.writes == 1);
            [
                (stable && fact.repetition_count).then_some(fact.count_role_source).flatten().map(|source| (source, false)),
                (stable && fact.buffer_size).then_some(fact.size_role_source).flatten().map(|source| (source, true)),
            ].into_iter().flatten()
        }).filter(|(source, size)| !usage.get(source).is_some_and(|fact| if *size { fact.buffer_size } else { fact.repetition_count })).collect();
        if sources.is_empty() { break; }
        for (source, size) in sources {
            let fact = usage.entry(source).or_default();
            if size { fact.buffer_size = true; } else { fact.repetition_count = true; }
        }
    }
    let mut namer = Namer {
        rename,
        dont_reuse_var: options.dont_reuse_var,
        vector_global: options.vector_spelling.global(),
        module_hint: script_name.and_then(script_module_hint),
        reserved: crate::FxIndexSet::default(),
        used_file_names: FxHashSet::default(),
        next_file_suffix: FxHashMap::default(),
        next_scope_suffix: FxHashMap::default(),
        hints: FxHashMap::default(),
        evidence,
        evidence_rule: "expression_and_usage_hint",
        context_hints: FxHashMap::default(),
        isa_families: FxHashMap::default(),
        isa_conflicts: FxHashSet::default(),
        isa_derived_hints: FxHashMap::default(),
        instance_assignment_hints: FxHashMap::default(),
        instance_assignment_conflicts: FxHashSet::default(),
        module_table_locals: FxHashSet::default(),
        loaded: FxHashSet::default(),
        named: FxHashSet::default(),
        repeated_declaration: false,
        closure_locals: FxHashSet::default(),
        usage,
        create_element_aliases,
        callee_aliases,
        counts,
        movable_temp_locals: FxHashSet::default(),
        receiver_like_depth: 0,
        at_root: false,
        collapse_candidates,
        class_signal_locals,
        root_spellings: FxHashMap::default(),
        creating,
        function_names: FxHashMap::default(),
        function_stack: vec![0],
        named_functions: FxHashSet::default(),
    };
    namer.collect(block, true);
    namer.usage_based_hints();
    // A parameter named after the helper it is passed to can in turn name the
    // parameters it is passed to (`_writeFrame(instance, ...)`).
    namer.evidence_rule = "parameter_of_argument";
    namer.argument_hints_from_parameters(block, &definitions);
    namer.evidence_rule = "event_signature";
    namer.event_reference_hints(block, &definitions);
    namer.evidence_rule = "resolved_call_consensus";
    #[cfg(test)]
    if REFERENCE { reference::interprocedural_param_hints(&mut namer, block); }
    else { namer.interprocedural_param_hints(block, &definitions); }
    #[cfg(not(test))]
    namer.interprocedural_param_hints(block, &definitions);
    namer.method_param_hints(block, methods);
    // Definitions were collected while syntax was unchanged and contain only
    // numeric identities. No analysis owner reaches unused detection.
    drop(definitions);
    namer.evidence_rule = "declaration_and_type_hint";
    namer.apply(block, true);
    // Every fresh declaration used unique() in its lexical scope or was
    // spelled "_" (ignored by the shadow pass). Only an identity seen
    // twice can reuse a name without acquiring it first, or require a new
    // loop binding. The test reference always walks the resulting tree.
    if rename && (REFERENCE || namer.repeated_declaration) {
        avoid_shadowing(block, &mut FxHashMap::default(), &mut Vec::new(), namer.creating.as_ref());
    }
    namer.evidence.take().map(|evidence| evidence.finish(|ptr| {
        namer.hints.get(&ptr).map(|hint| (hint.name.clone(), hint.score))
    })).unwrap_or_default()
}

#[cfg(test)]
mod reference;
#[cfg(test)]
mod preparation_tests;

#[cfg(test)]
mod tests {
    #[test]
    fn a_function_named_like_a_type_names_what_it_builds() {
        use super::type_call_name;
        assert_eq!(type_call_name("FrameClock").as_deref(), Some("frameClock"));
        assert_eq!(type_call_name("GetState").as_deref(), Some("state"));
        assert_eq!(type_call_name("PropertyOf").as_deref(), Some("property"));
        assert_eq!(type_call_name("ReplicaNew").as_deref(), Some("replica"));
        assert_eq!(type_call_name("PI"), None);
        assert_eq!(type_call_name("frameClock"), None);
    }

    #[test]
    fn a_helper_named_after_a_verb_names_what_it_returns() {
        use super::helper_result_noun;
        assert_eq!(helper_result_noun("loadTrack").as_deref(), Some("track"));
        assert_eq!(helper_result_noun("computeJaggedOffset").as_deref(), Some("jaggedOffset"));
        assert_eq!(helper_result_noun("findItemByName").as_deref(), Some("item"));
        assert_eq!(helper_result_noun("toCF").as_deref(), Some("cf"));
        // A verb alone names an action, a connective a qualifier.
        assert_eq!(helper_result_noun("fade"), None);
        assert_eq!(helper_result_noun("cloneFromNode"), None);
    }

    #[test]
    fn suffix_release_restores_all_numeric_base_splits() {
        let mut cursors: rustc_hash::FxHashMap<String, usize> =
            [("v", 100), ("v2", 80), ("v22", 70), ("v02", 90), ("x", 9)]
                .into_iter().map(|(base, suffix)| (base.to_string(), suffix)).collect();
        super::rewind_scope_suffixes(&mut cursors, "v222");
        assert_eq!(cursors["v"], 100);
        assert_eq!(cursors["v2"], 22);
        assert_eq!(cursors["v22"], 2);
        super::rewind_scope_suffixes(&mut cursors, "v022");
        assert_eq!(cursors["v"], 100); // `v` + 022 is not canonical suffix spelling.
        assert_eq!(cursors["v02"], 2);
        assert_eq!(cursors["x"], 9);
    }

    use super::{
        name_locals, name_locals_with_options, name_locals_with_script_name, pluralize,
        sanitize, sanitize_preserve,
    };
    use crate::formatter::Formatter;
    use crate::{
        Assign, Binary, BinaryOperation, Block, Call, Closure, Function, GenericFor, Global, If,
        Index, LValue, Literal, MethodCall, NumericFor, RValue, RcLocal, Return, Select, Statement,
        Table, Unary, UnaryOperation, Upvalue,
    };
    use by_address::ByAddress;
    use parking_lot::Mutex;
    use std::fmt;
    use triomphe::Arc;

    fn global(name: &str) -> RValue {
        RValue::Global(Global::from(name))
    }

    fn string(value: &str) -> RValue {
        RValue::Literal(Literal::String(value.as_bytes().to_vec()))
    }

    fn number(value: f64) -> RValue {
        RValue::Literal(Literal::Number(value))
    }

    #[test]
    fn fused_preparation_matches_independent_censuses_and_retains_no_owners() {
        fn tree(seed: usize, depth: usize, class: &RcLocal) -> Block {
            let alias = RcLocal::default();
            let selected = RcLocal::default();
            let mut empty = Assign::new(vec![selected.clone().into()], vec![]);
            empty.prefix = true;
            let arm = |n| Block(vec![Assign::new(vec![selected.clone().into()], vec![number(n)]).into()]);
            let mut block = Block(vec![
                declare(&alias, Index::new(global("React"), string(if seed % 3 == 0 { "other" } else { "createElement" })).into()),
                empty.into(), If::new(global("condition"), arm(1.0), arm(2.0)).into(),
                Call::new(global("consume"), vec![selected.into()]).into(),
                Assign::new(vec![Index::new(class.clone().into(), string(if seed % 5 == 0 { "__index" } else { "field" })).into()], vec![number(0.0)]).into(),
                Call::new(global("setmetatable"), vec![number(0.0), class.clone().into()]).into(),
                MethodCall::new(class.clone().into(), "method".into(), vec![]).into(),
                Return::new(vec![Select::Call(Call::new(global("setmetatable"), vec![number(0.0), alias.clone().into()])).into(),
                    Select::MethodCall(MethodCall::new(alias.into(), "method".into(), vec![])).into()]).into(),
            ]);
            if depth > 0 {
                let child = tree(seed * 13 + 1, depth - 1, class);
                let closure = || RValue::Closure(Closure { node_origin: Default::default(),
                    function: ByAddress(Arc::new(Mutex::new(Function { body: child.clone(), ..Default::default() }))),
                    upvalues: vec![] });
                match seed % 8 {
                    0 => block.push(If::new(global("condition"), child.clone(), child).into()),
                    1 => block.push(crate::While::new(global("condition"), child).into()),
                    2 => block.push(crate::Repeat::new(global("condition"), child).into()),
                    3 => block.push(NumericFor::new(number(1.0), number(3.0), number(1.0), RcLocal::default(), child).into()),
                    4 => block.push(GenericFor::new(vec![RcLocal::default()], vec![global("items")], child).into()),
                    5 => {
                        let shared = closure();
                        block.push(Call::new(global("consume"), vec![shared.clone(), shared]).into());
                    }
                    6 => block.push(Assign::new(vec![Index::new(closure(), string("key")).into()], vec![number(0.0)]).into()),
                    _ => block.push(crate::GenericForNext::new(vec![RcLocal::default()], closure(), RcLocal::default(), RcLocal::default()).into()),
                }
            }
            block
        }
        for seed in 0..64 {
            let class = RcLocal::default();
            let mut block = tree(seed, 3, &class);
            let owners = Arc::count(&class.0.0);
            let mut aliases = Default::default();
            let mut collapses = Default::default();
            let mut classes = Default::default();
            super::collect_create_element_aliases(&mut block, &mut aliases);
            super::collect_collapse_candidates(&mut block, &mut collapses);
            super::collect_class_signals(&mut block, &mut classes);
            let actual = super::NamingPreparation::collect(&block);
            assert_eq!(actual.create_element_aliases, aliases, "aliases, seed {seed}");
            assert_eq!(actual.collapse_candidates, collapses, "collapses, seed {seed}");
            assert_eq!(actual.class_signal_locals, classes, "classes, seed {seed}");
            assert_eq!(Arc::count(&class.0.0), owners, "preparation retained a local owner");
        }
    }

    /// What a function named for what it gives returns on every path is
    /// that: `getScanRoots` returns `scanRoots`; a function returning two
    /// locals names neither.
    #[test]
    fn a_getter_names_the_local_it_returns() {
        let run = |name: &str, two: bool| {
            let roots = RcLocal::default();
            let other = RcLocal::default();
            let mut body = vec![
                declare(&roots, RValue::Table(Table::default())),
                Statement::Call(Call::new(global("fill"), vec![RValue::Local(roots.clone())])),
            ];
            if two {
                body.push(declare(&other, RValue::Table(Table::default())));
                body.push(If::new(global("flag"), Block(vec![ret(vec![RValue::Local(other.clone())])]), Block::default()).into());
            }
            body.push(ret(vec![RValue::Local(roots.clone())]));
            let function = Function { name: Some(name.into()), body: Block(body), ..Default::default() };
            let mut block = Block(vec![Return::new(vec![Closure {
                node_origin: Default::default(),
                function: ByAddress(Arc::new(Mutex::new(function))),
                upvalues: vec![],
            }.into()]).into()]);
            name_locals(&mut block, true);
            name_of(&roots)
        };
        assert_eq!(run("getScanRoots", false), "scanRoots");
        assert_eq!(run("createButton", false), "button");
        assert_ne!(run("getScanRoots", true), "scanRoots");
        assert_ne!(run("update", false), "update");
    }

    #[test]
    fn evidence_preserves_unused_detection_type_fallback_and_cleanup() {
        let build = || {
            let parameter = RcLocal::default();
            let unused = RcLocal::default();
            let function = Function {
                parameters: vec![parameter.clone()],
                parameter_name_hints: vec![Some("number".into())],
                body: Block(vec![
                    declare(&unused, number(0.0)),
                    Assign::new(vec![LValue::Index(Index::new(global("record"), string("Width")))],
                        vec![parameter.clone().into()]).into(),
                ]),
                ..Default::default()
            };
            Block(vec![Return::new(vec![Closure {
                node_origin: Default::default(),
                function: ByAddress(Arc::new(Mutex::new(function))),
                upvalues: vec![],
            }.into()]).into()])
        };
        let (mut plain, mut audited) = (build(), build());
        super::name_locals_with_evidence(&mut plain, true, None, Default::default(), false);
        let report = super::name_locals_with_evidence(&mut audited, true, None, Default::default(), true);
        assert_eq!(plain.to_string(), audited.to_string());
        assert!(audited.to_string().contains("local _ = 0"));
        let row = report.bindings.iter().find(|b| b.candidates.iter()
            .any(|c| c.rule == "bytecode_parameter_type_fallback")).unwrap();
        assert!(row.candidates.iter().any(|c| c.name == "number"));
        assert!(row.candidates.iter().any(|c| c.name == "width"));
        assert_ne!(row.selected_hint.as_ref().unwrap().0, "number");
        crate::inline_temps::inline_single_use_temps(&mut plain);
        crate::inline_temps::inline_single_use_temps(&mut audited);
        assert_eq!(plain.to_string(), audited.to_string());
    }

    #[test]
    fn identifier_hints_are_not_truncated_to_32_characters() {
        assert_eq!(
            sanitize_preserve("createAnimationFromKeyframeSequence"),
            Some("createAnimationFromKeyframeSequence".to_string())
        );
    }

    #[test]
    fn lowercase_sanitizer_preserves_constant_identifiers() {
        assert_eq!(sanitize("DEFAULT_BRUSH"), Some("DEFAULT_BRUSH".to_string()));
        assert_eq!(sanitize("RGB24"), Some("RGB24".to_string()));
        assert_eq!(sanitize("BasePart"), Some("basePart".to_string()));
    }

    #[test]
    fn constant_field_hint_preserves_its_casing() {
        let brush = RcLocal::default();
        let mut block = Block(vec![
            declare(
                &brush,
                RValue::Index(Index::new(global("config"), string("DEFAULT_BRUSH"))),
            ),
            use_local(&brush),
        ]);

        name_locals(&mut block, true);

        assert_eq!(name_of(&brush), "DEFAULT_BRUSH");
        assert!(
            block
                .to_string()
                .contains("local DEFAULT_BRUSH = config.DEFAULT_BRUSH")
        );
    }

    fn boolean(value: bool) -> RValue {
        RValue::Literal(Literal::Boolean(value))
    }

    // `print(local)` — a use site so the local isn't treated as unused.
    fn use_local(local: &RcLocal) -> Statement {
        Statement::Call(Call::new(
            global("print"),
            vec![RValue::Local(local.clone())],
        ))
    }

    fn declare(local: &RcLocal, value: RValue) -> Statement {
        let mut assign = Assign::new(vec![LValue::Local(local.clone())], vec![value]);
        assign.prefix = true;
        assign.into()
    }

    fn name_of(local: &RcLocal) -> String {
        local.to_string()
    }

    fn named_local(name: &str) -> RcLocal {
        RcLocal::new(crate::Local::new(Some(name.to_string())))
    }

    #[test]
    fn meaningful_unique_non_shadowing_names() {
        let svc = RcLocal::default();
        let hum = RcLocal::default();
        let cfg = RcLocal::default();
        let counter = RcLocal::default();
        let callback = RcLocal::default();
        let param_a = RcLocal::default();
        let param_b = RcLocal::default();

        // local svc = game:GetService("Players")
        let svc_value = RValue::MethodCall(MethodCall::new(
            global("game"),
            "GetService".to_string(),
            vec![string("Players")],
        ));
        // local hum = char.Humanoid
        let hum_value = RValue::Index(Index::new(global("char"), string("Humanoid")));
        // local cfg = config   (config is also referenced as a global -> must not be shadowed)
        let cfg_value = global("config");

        // for counter = 1, 10 do print(counter) end
        let for_body = Block(vec![use_local(&counter)]);
        let numeric_for = NumericFor::new(
            number(1.0),
            number(10.0),
            number(1.0),
            counter.clone(),
            for_body,
        );

        // local callback = function(param_a, param_b) print(param_a) print(param_b) end
        let mut function = Function::default();
        function.parameters = vec![param_a.clone(), param_b.clone()];
        function.body = Block(vec![use_local(&param_a), use_local(&param_b)]);
        let closure = Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(function))),
            upvalues: Vec::new(),
        };

        let mut block = Block(vec![
            declare(&svc, svc_value),
            use_local(&svc),
            declare(&hum, hum_value),
            use_local(&hum),
            declare(&cfg, cfg_value),
            use_local(&cfg),
            Statement::NumericFor(Box::new(numeric_for)),
            declare(&callback, RValue::Closure(closure)),
            use_local(&callback),
        ]);

        name_locals(&mut block, true);

        // Hints produce readable names.
        assert_eq!(name_of(&svc), "Players");
        assert_eq!(name_of(&hum), "humanoid");
        assert_eq!(name_of(&counter), "i");
        assert_eq!(name_of(&callback), "fn");

        // The alias must not shadow the still-used `config` global.
        assert_eq!(name_of(&cfg), "config2");

        // Parameters get sequential, unique names.
        assert_eq!(name_of(&param_a), "p");
        assert_eq!(name_of(&param_b), "p2");

        // All assigned names are valid identifiers, unique, and never equal a
        // referenced global.
        let names = [
            name_of(&svc),
            name_of(&hum),
            name_of(&cfg),
            name_of(&counter),
            name_of(&callback),
            name_of(&param_a),
            name_of(&param_b),
        ];
        let used_globals = ["game", "char", "config", "print"];
        for name in &names {
            assert!(
                Formatter::<fmt::Formatter>::is_valid_name(name.as_bytes()),
                "{name} is not a valid identifier"
            );
            assert!(
                !used_globals.contains(&name.as_str()),
                "{name} shadows a referenced global"
            );
        }
        let unique: std::collections::HashSet<_> = names.iter().collect();
        assert_eq!(unique.len(), names.len(), "names are not unique: {names:?}");

        // Block-level statements are separated by blank lines for readability.
        let output = block.to_string();
        assert!(
            output.contains("\n\n"),
            "expected blank lines around block statements:\n{output}"
        );
    }

    #[test]
    fn upvalues_and_generic_for() {
        let upvalue = RcLocal::default();
        let callback = RcLocal::default();
        let tbl = RcLocal::default();
        let key = RcLocal::default();
        let value = RcLocal::default();

        // local upvalue = state.Value
        let upvalue_decl = declare(
            &upvalue,
            RValue::Index(Index::new(global("state"), string("Value"))),
        );

        // local callback = function() print(upvalue) end   -- captures `upvalue`
        let mut function = Function::default();
        function.body = Block(vec![use_local(&upvalue)]);
        let closure = Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(function))),
            upvalues: vec![Upvalue::Ref(upvalue.clone())],
        };
        let callback_decl = declare(&callback, RValue::Closure(closure));

        // local tbl = data.Items
        let tbl_decl = declare(
            &tbl,
            RValue::Index(Index::new(global("data"), string("Items"))),
        );

        // for key, value in pairs(tbl) do print(key) print(value) end
        let for_body = Block(vec![use_local(&key), use_local(&value)]);
        let generic_for = GenericFor::new(
            vec![key.clone(), value.clone()],
            vec![RValue::Call(Call::new(
                global("pairs"),
                vec![RValue::Local(tbl.clone())],
            ))],
            for_body,
        );

        let mut block = Block(vec![
            upvalue_decl,
            callback_decl,
            use_local(&callback),
            tbl_decl,
            Statement::GenericFor(generic_for),
        ]);

        name_locals(&mut block, true);

        // The captured local is named once, from its field hint.
        assert_eq!(name_of(&upvalue), "value");
        // `pairs` iteration names the key `k`; the element variable is
        // singularized from the iterated collection `items` -> `item`.
        assert_eq!(name_of(&key), "k");
        assert_eq!(name_of(&value), "item");
        assert_eq!(name_of(&tbl), "items");

        // The closure body refers to the upvalue by the very same name.
        let output = block.to_string();
        assert!(
            output.contains("print(value)"),
            "closure should reference the captured local consistently:\n{output}"
        );
    }

    #[test]
    fn getter_method_hint() {
        let kids = RcLocal::default();
        let mouse = RcLocal::default();
        let mut block = Block(vec![
            declare(
                &kids,
                RValue::MethodCall(MethodCall::new(
                    global("workspace"),
                    "GetChildren".to_string(),
                    vec![],
                )),
            ),
            use_local(&kids),
            declare(
                &mouse,
                RValue::MethodCall(MethodCall::new(
                    RValue::Local(kids.clone()),
                    "GetMouse".to_string(),
                    vec![],
                )),
            ),
            use_local(&mouse),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&kids), "children");
        assert_eq!(name_of(&mouse), "mouse");
    }

    #[test]
    fn ipairs_child_names_flow_through_dynamic_lookup() {
        let index = RcLocal::default();
        let child_name = RcLocal::default();
        let child = RcLocal::default();

        let child_decl = declare(
            &child,
            RValue::MethodCall(MethodCall::new(
                global("workspace"),
                "FindFirstChild".to_string(),
                vec![RValue::Local(child_name.clone())],
            )),
        );
        let loop_body = Block(vec![child_decl, use_local(&child)]);
        let generic_for = GenericFor::new(
            vec![index.clone(), child_name.clone()],
            vec![RValue::Call(Call::new(
                global("ipairs"),
                vec![RValue::Table(Table::new(vec![
                    (None, string("RevealRigs")),
                    (None, string("DoubleRigs")),
                ]))],
            ))],
            loop_body,
        );
        let mut block = Block(vec![Statement::GenericFor(generic_for)]);

        name_locals(&mut block, true);

        assert_eq!(name_of(&index), "i");
        assert_eq!(name_of(&child_name), "childName");
        assert_eq!(name_of(&child), "child");
        let output = block.to_string();
        assert!(
            output.contains("for i, childName in ipairs"),
            "unexpected loop binder naming:\n{output}"
        );
        assert!(
            output.contains("local child = workspace:FindFirstChild(childName)"),
            "dynamic lookup result should be named child:\n{output}"
        );
    }

    #[test]
    fn dynamic_lookup_hypernym_does_not_leak_through_require() {
        let module_name = named_local("moduleName");
        let module = RcLocal::default();
        let lookup = RValue::MethodCall(MethodCall::new(
            global("script"),
            "FindFirstChild".to_string(),
            vec![RValue::Local(module_name)],
        ));
        let mut block = Block(vec![
            declare(
                &module,
                RValue::Call(Call::new(global("require"), vec![lookup])),
            ),
            use_local(&module),
        ]);

        name_locals(&mut block, true);

        // The `child` hypernym of the dynamic lookup never leaks onto the
        // required value; it is honestly a `module`.
        assert_eq!(name_of(&module), "module");
    }

    #[test]
    fn concrete_isa_evidence_beats_dynamic_child_hypernym() {
        let child_name = named_local("childName");
        let child = RcLocal::default();
        let lookup = RValue::MethodCall(MethodCall::new(
            global("workspace"),
            "FindFirstChild".to_string(),
            vec![RValue::Local(child_name)],
        ));
        let isa = RValue::MethodCall(MethodCall::new(
            RValue::Local(child.clone()),
            "IsA".to_string(),
            vec![string("BasePart")],
        ));
        let mut block = Block(vec![
            declare(&child, lookup),
            If::new(isa, Block(vec![use_local(&child)]), Block::default()).into(),
        ]);

        name_locals(&mut block, true);

        assert_eq!(name_of(&child), "part");
    }

    #[test]
    fn loop_api_slot_refuses_conflicting_or_non_string_type_facts() {
        fn typeof_guard(local: &RcLocal, ty: &str) -> RValue {
            RValue::Binary(Binary::new(
                RValue::Call(Call::new(
                    global("typeof"),
                    vec![RValue::Local(local.clone())],
                )),
                string(ty),
                BinaryOperation::Equal,
            ))
        }
        fn loop_with_guards(value: &RcLocal, guards: &[&str]) -> Statement {
            let mut body = guards
                .iter()
                .map(|ty| {
                    If::new(
                        typeof_guard(value, ty),
                        Block(vec![use_local(value)]),
                        Block::default(),
                    )
                    .into()
                })
                .collect::<Vec<Statement>>();
            body.push(method_stmt(
                global("workspace"),
                "FindFirstChild",
                vec![RValue::Local(value.clone())],
            ));
            Statement::GenericFor(GenericFor::new(
                vec![RcLocal::default(), value.clone()],
                vec![RValue::Call(Call::new(
                    global("ipairs"),
                    vec![global("values")],
                ))],
                Block(body),
            ))
        }

        let number_value = RcLocal::default();
        let conflicting_value = RcLocal::default();
        let mut block = Block(vec![
            loop_with_guards(&number_value, &["number"]),
            loop_with_guards(&conflicting_value, &["string", "Instance"]),
        ]);

        name_locals(&mut block, true);

        assert_ne!(name_of(&number_value), "childName");
        assert_ne!(name_of(&conflicting_value), "childName");
    }

    #[test]
    fn conflicting_loop_api_slots_do_not_guess_a_name() {
        let index = RcLocal::default();
        let value = RcLocal::default();
        let loop_body = Block(vec![
            method_stmt(
                global("workspace"),
                "FindFirstChild",
                vec![RValue::Local(value.clone())],
            ),
            method_stmt(
                global("instance"),
                "GetAttribute",
                vec![RValue::Local(value.clone())],
            ),
        ]);
        let generic_for = GenericFor::new(
            vec![index, value.clone()],
            vec![RValue::Call(Call::new(
                global("ipairs"),
                vec![global("values")],
            ))],
            loop_body,
        );
        let mut block = Block(vec![Statement::GenericFor(generic_for)]);

        name_locals(&mut block, true);

        assert_eq!(name_of(&value), "v");
    }

    #[test]
    fn usage_context_names_module_target_folders_and_descendants() {
        let workspace = RcLocal::default();
        let module = RcLocal::default();
        let folders = RcLocal::default();
        let self_param = RcLocal::default();
        let folder_param = RcLocal::default();
        let index = RcLocal::default();
        let descendant = RcLocal::default();

        let workspace_decl = declare(
            &workspace,
            RValue::MethodCall(MethodCall::new(
                global("game"),
                "GetService".to_string(),
                vec![string("Workspace")],
            )),
        );

        let module_decl = declare(&module, RValue::Table(Table::default()));
        let folders_decl = declare(
            &folders,
            RValue::Table(Table::new(vec![
                (
                    None,
                    RValue::MethodCall(MethodCall::new(
                        RValue::Local(workspace.clone()),
                        "WaitForChild".to_string(),
                        vec![string("NPCS")],
                    )),
                ),
                (
                    None,
                    RValue::MethodCall(MethodCall::new(
                        RValue::Local(workspace.clone()),
                        "FindFirstChild".to_string(),
                        vec![string("Debris")],
                    )),
                ),
                (
                    None,
                    RValue::Index(Index::new(
                        RValue::Local(workspace.clone()),
                        string("Animals"),
                    )),
                ),
            ])),
        );

        let mut collision_assign = Assign::new(
            vec![LValue::Index(Index::new(
                RValue::Local(descendant.clone()),
                string("CollisionGroup"),
            ))],
            vec![string("Default")],
        );
        collision_assign.prefix = false;

        let loop_body = Block(vec![If::new(
            RValue::MethodCall(MethodCall::new(
                RValue::Local(descendant.clone()),
                "IsA".to_string(),
                vec![string("BasePart")],
            )),
            Block(vec![Statement::Assign(collision_assign)]),
            Block::default(),
        )
        .into()]);

        let generic_for = GenericFor::new(
            vec![index.clone(), descendant.clone()],
            vec![RValue::Call(Call::new(
                global("ipairs"),
                vec![RValue::MethodCall(MethodCall::new(
                    RValue::Local(folder_param.clone()),
                    "GetDescendants".to_string(),
                    vec![],
                ))],
            ))],
            loop_body,
        );

        let mut function = Function::default();
        function.parameters = vec![self_param.clone(), folder_param.clone()];
        function.body = Block(vec![Statement::GenericFor(generic_for)]);
        let method_assign = Statement::Assign(Assign::new(
            vec![LValue::Index(Index::new(
                RValue::Local(module.clone()),
                string("DisableCollision"),
            ))],
            vec![RValue::Closure(Closure {
                node_origin: Default::default(),
                function: ByAddress(Arc::new(Mutex::new(function))),
                upvalues: Vec::new(),
            })],
        ));

        let mut block = Block(vec![
            workspace_decl,
            module_decl,
            folders_decl,
            method_assign,
            Statement::Return(crate::Return::new(vec![RValue::Local(module.clone())])),
        ]);

        name_locals_with_script_name(&mut block, true, Some("collision.client.luau"));

        assert_eq!(name_of(&workspace), "Workspace");
        assert_eq!(name_of(&module), "Collision");
        assert_eq!(name_of(&folders), "TargetFolders");
        // Whatever has descendants: a folder, a model, a character, a GUI.
        assert_eq!(name_of(&folder_param), "instance");
        assert_eq!(name_of(&descendant), "part");
    }

    #[test]
    fn mixed_isa_get_descendants_uses_context_name() {
        let index = RcLocal::default();
        let descendant = RcLocal::default();

        let loop_body = Block(vec![
            If::new(
                RValue::MethodCall(MethodCall::new(
                    RValue::Local(descendant.clone()),
                    "IsA".to_string(),
                    vec![string("Script")],
                )),
                Block(vec![use_local(&descendant)]),
                Block::default(),
            )
            .into(),
            If::new(
                RValue::MethodCall(MethodCall::new(
                    RValue::Local(descendant.clone()),
                    "IsA".to_string(),
                    vec![string("LocalScript")],
                )),
                Block(vec![use_local(&descendant)]),
                Block::default(),
            )
            .into(),
            If::new(
                RValue::MethodCall(MethodCall::new(
                    RValue::Local(descendant.clone()),
                    "IsA".to_string(),
                    vec![string("BasePart")],
                )),
                Block(vec![use_local(&descendant)]),
                Block::default(),
            )
            .into(),
        ]);

        let generic_for = GenericFor::new(
            vec![index.clone(), descendant.clone()],
            vec![RValue::MethodCall(MethodCall::new(
                global("model"),
                "GetDescendants".to_string(),
                vec![],
            ))],
            loop_body,
        );

        let mut block = Block(vec![Statement::GenericFor(generic_for)]);

        name_locals(&mut block, true);

        assert_eq!(name_of(&descendant), "descendant");
    }

    #[test]
    fn mixed_isa_ipairs_get_descendants_uses_context_name() {
        let index = RcLocal::default();
        let descendant = RcLocal::default();

        let loop_body = Block(vec![
            If::new(
                RValue::MethodCall(MethodCall::new(
                    RValue::Local(descendant.clone()),
                    "IsA".to_string(),
                    vec![string("Script")],
                )),
                Block(vec![use_local(&descendant)]),
                Block::default(),
            )
            .into(),
            If::new(
                RValue::MethodCall(MethodCall::new(
                    RValue::Local(descendant.clone()),
                    "IsA".to_string(),
                    vec![string("BasePart")],
                )),
                Block(vec![use_local(&descendant)]),
                Block::default(),
            )
            .into(),
        ]);

        let generic_for = GenericFor::new(
            vec![index.clone(), descendant.clone()],
            vec![RValue::Call(Call::new(
                global("ipairs"),
                vec![RValue::MethodCall(MethodCall::new(
                    global("model"),
                    "GetDescendants".to_string(),
                    vec![],
                ))],
            ))],
            loop_body,
        );

        let mut block = Block(vec![Statement::GenericFor(generic_for)]);

        name_locals(&mut block, true);

        assert_eq!(name_of(&descendant), "descendant");
    }

    #[test]
    fn script_and_local_script_isa_stays_script() {
        let index = RcLocal::default();
        let value = RcLocal::default();

        let loop_body = Block(vec![
            If::new(
                RValue::MethodCall(MethodCall::new(
                    RValue::Local(value.clone()),
                    "IsA".to_string(),
                    vec![string("Script")],
                )),
                Block(vec![use_local(&value)]),
                Block::default(),
            )
            .into(),
            If::new(
                RValue::MethodCall(MethodCall::new(
                    RValue::Local(value.clone()),
                    "IsA".to_string(),
                    vec![string("LocalScript")],
                )),
                Block(vec![use_local(&value)]),
                Block::default(),
            )
            .into(),
        ]);

        let generic_for = GenericFor::new(
            vec![index.clone(), value.clone()],
            vec![RValue::MethodCall(MethodCall::new(
                global("model"),
                "GetChildren".to_string(),
                vec![],
            ))],
            loop_body,
        );

        let mut block = Block(vec![Statement::GenericFor(generic_for)]);

        name_locals(&mut block, true);

        // `script` itself is a builtin a derived name never spells.
        assert_eq!(name_of(&value), "Script");
    }

    #[test]
    fn module_script_mixed_with_script_stays_script() {
        let index = RcLocal::default();
        let value = RcLocal::default();

        let loop_body = Block(vec![
            If::new(
                RValue::MethodCall(MethodCall::new(
                    RValue::Local(value.clone()),
                    "IsA".to_string(),
                    vec![string("ModuleScript")],
                )),
                Block(vec![use_local(&value)]),
                Block::default(),
            )
            .into(),
            If::new(
                RValue::MethodCall(MethodCall::new(
                    RValue::Local(value.clone()),
                    "IsA".to_string(),
                    vec![string("Script")],
                )),
                Block(vec![use_local(&value)]),
                Block::default(),
            )
            .into(),
        ]);

        let generic_for = GenericFor::new(
            vec![index.clone(), value.clone()],
            vec![RValue::MethodCall(MethodCall::new(
                global("model"),
                "GetChildren".to_string(),
                vec![],
            ))],
            loop_body,
        );

        let mut block = Block(vec![Statement::GenericFor(generic_for)]);

        name_locals(&mut block, true);

        // `script` itself is a builtin a derived name never spells.
        assert_eq!(name_of(&value), "Script");
    }

    #[test]
    fn mixed_effect_isa_uses_family_name() {
        let index = RcLocal::default();
        let value = RcLocal::default();

        let loop_body = Block(vec![
            If::new(
                RValue::MethodCall(MethodCall::new(
                    RValue::Local(value.clone()),
                    "IsA".to_string(),
                    vec![string("ParticleEmitter")],
                )),
                Block(vec![use_local(&value)]),
                Block::default(),
            )
            .into(),
            If::new(
                RValue::MethodCall(MethodCall::new(
                    RValue::Local(value.clone()),
                    "IsA".to_string(),
                    vec![string("Beam")],
                )),
                Block(vec![use_local(&value)]),
                Block::default(),
            )
            .into(),
        ]);

        let generic_for = GenericFor::new(
            vec![index.clone(), value.clone()],
            vec![RValue::MethodCall(MethodCall::new(
                global("model"),
                "GetChildren".to_string(),
                vec![],
            ))],
            loop_body,
        );

        let mut block = Block(vec![Statement::GenericFor(generic_for)]);

        name_locals(&mut block, true);

        assert_eq!(name_of(&value), "effect");
    }

    #[test]
    fn later_cross_family_isa_clears_prior_family_hint() {
        let index = RcLocal::default();
        let value = RcLocal::default();
        let mut checks = Vec::new();
        for class in ["ParticleEmitter", "Beam", "Part"] {
            checks.push(
                If::new(
                    RValue::MethodCall(MethodCall::new(
                        RValue::Local(value.clone()),
                        "IsA".to_string(),
                        vec![string(class)],
                    )),
                    Block(vec![use_local(&value)]),
                    Block::default(),
                )
                .into(),
            );
        }
        let mut block = Block(vec![Statement::GenericFor(GenericFor::new(
            vec![index, value.clone()],
            vec![RValue::MethodCall(MethodCall::new(
                global("model"),
                "GetChildren".to_string(),
                vec![],
            ))],
            Block(checks),
        ))]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&value), "child");
    }

    #[test]
    fn lookup_and_constructor_class_conflict_is_refused() {
        let model = RcLocal::default();
        let lookup = RValue::MethodCall(MethodCall::new(
            global("workspace"),
            "FindFirstChild".to_string(),
            vec![string("Folder")],
        ));
        let constructor = RValue::Call(Call::new(
            RValue::Index(Index::new(global("Instance"), string("new"))),
            vec![string("Model")],
        ));
        let mut block = Block(vec![
            declare(&model, lookup),
            Statement::Assign(Assign::new(
                vec![LValue::Local(model.clone())],
                vec![constructor],
            )),
            use_local(&model),
        ]);

        name_locals(&mut block, true);

        assert_eq!(name_of(&model), "v");
    }

    #[test]
    fn conflicting_instance_constructor_assignments_are_refused() {
        let value = RcLocal::default();
        let constructor = |class| {
            RValue::Call(Call::new(
                RValue::Index(Index::new(global("Instance"), string("new"))),
                vec![string(class)],
            ))
        };
        let mut block = Block(vec![
            declare(&value, RValue::Literal(Literal::Nil)),
            Statement::Assign(Assign::new(
                vec![LValue::Local(value.clone())],
                vec![constructor("Model")],
            )),
            Statement::Assign(Assign::new(
                vec![LValue::Local(value.clone())],
                vec![constructor("Folder")],
            )),
            use_local(&value),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&value), "v");
    }

    #[test]
    fn incoming_parameter_and_conflicting_getter_results_keep_neutral_names() {
        for assigned in [Index::new(global("model"), string("Head")).into(),
            Call::new(Index::new(global("Instance"), string("new")).into(), vec![string("Part")]).into()]
        {
            let value = RcLocal::default();
            let function = Function { parameters: vec![value.clone()], body: Block(vec![
                If::new(global("condition"), Block(vec![Assign::new(vec![value.clone().into()],
                    vec![assigned]).into()]), Block::default()).into(),
                use_local(&value), Return::new(vec![value.clone().into()]).into(),
            ]), ..Default::default() };
            let mut block = Block(vec![Return::new(vec![closure_of(function)]).into()]);
            name_locals(&mut block, true);
            assert_eq!(name_of(&value), "p");
        }

        let value = RcLocal::default();
        let mut block = Block(vec![declare(&value, Call::new(global("getHead"), vec![]).into()),
            Assign::new(vec![value.clone().into()], vec![Call::new(global("getTail"), vec![]).into()]).into(),
            use_local(&value)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&value), "v");
    }

    #[test]
    fn branch_rhs_names_require_consensus_before_publication() {
        for (first, second, expected) in [
            ("Head", "Tail", "v"), ("Tail", "Head", "v"), ("Head", "Head", "head"),
        ] {
            let value = RcLocal::default();
            let write = |key| Assign::new(vec![value.clone().into()],
                vec![Index::new(global("model"), string(key)).into()]).into();
            let mut block = Block(vec![declare(&value, Literal::Nil.into()),
                If::new(global("condition"), Block(vec![write(first)]), Block(vec![write(second)])).into(),
                use_local(&value), use_local(&value)]);
            let report = super::name_locals_with_evidence(&mut block, true, None, Default::default(), true);
            assert_eq!(name_of(&value), expected);
            let row = report.bindings.iter().find(|row| row.id == value.stable_id()).unwrap();
            assert_eq!(row.invalidations.contains(&"conflicting_assignment_names"), first != second);
        }
    }

    #[test]
    fn arithmetic_updates_keep_the_noun_but_a_new_role_still_vetoes_it() {
        for operation in [None, Some(BinaryOperation::Add), Some(BinaryOperation::Sub),
            Some(BinaryOperation::Mul), Some(BinaryOperation::Div), Some(BinaryOperation::IDiv),
            Some(BinaryOperation::Mod), Some(BinaryOperation::Pow)]
        {
            for conflict in [false, true] {
                let value = RcLocal::default();
                let update = match operation {
                    None => Unary::new(value.clone().into(), UnaryOperation::Negate).into(),
                    Some(op) => Binary::new(value.clone().into(), number(2.0), op).into(),
                };
                let mut block = Block(vec![declare(&value, Index::new(global("model"), string("Weight")).into()),
                    Assign::new(vec![value.clone().into()], vec![update]).into(), use_local(&value)]);
                if conflict {
                    block.push(Assign::new(vec![value.clone().into()],
                        vec![Index::new(global("model"), string("Height")).into()]).into());
                }
                name_locals(&mut block, true);
                assert_eq!(name_of(&value), if conflict { "v" } else { "weight" });
            }
        }
        let value = RcLocal::default();
        let mut block = Block(vec![declare(&value, MethodCall::new(global("model"), "Dot".into(), vec![number(1.0)]).into()),
            Assign::new(vec![value.clone().into()], vec![Unary::new(value.clone().into(), UnaryOperation::Negate).into()]).into(),
            use_local(&value)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&value), "dot");
    }

    #[test]
    fn unknown_rhs_and_tuple_writes_veto_narrow_names_but_keep_literal_roles() {
        for tuple in [false, true] {
            for literal_role in [false, true] {
                let value = RcLocal::default();
                let unknown = RcLocal::default();
                let first = Assign::new(vec![value.clone().into()],
                    vec![Index::new(global("model"), string("Head")).into()]).into();
                let other = if tuple {
                    Assign::new(vec![unknown.clone().into(), value.clone().into()],
                        vec![Select::Call(Call::new(global("read"), vec![])).into()]).into()
                } else { Assign::new(vec![value.clone().into()], vec![unknown.into()]).into() };
                let mut block = Block(vec![declare(&value, Literal::Nil.into()),
                    If::new(global("condition"), Block(vec![first]), Block(vec![other])).into(),
                    use_local(&value), use_local(&value)]);
                if literal_role {
                    block.push(Assign::new(vec![Index::new(value.clone().into(), string("Name")).into()],
                        vec![string("Chosen")]).into());
                }
                name_locals(&mut block, true);
                assert_eq!(name_of(&value), if literal_role { "chosen" } else { "v" });
            }
        }
    }

    #[test]
    fn literal_object_names_need_unanimous_stores_and_yield_to_source_names() {
        for kind in 0..7 {
            let object = RcLocal::default();
            let store = |key, value| Assign::new(vec![Index::new(object.clone().into(), key).into()], value).into();
            let initial = if kind == 6 { Table::new(vec![(Some(string("Name")), string("Greeting"))]) }
                else { Table::default() };
            let mut block = Block(vec![declare(&object, initial.into()),
                store(string("Name"), vec![string("Greeting")]), use_local(&object)]);
            block.push(match kind {
                0 | 5 | 6 => store(string("Name"), vec![string("Greeting")]),
                1 => store(string("Name"), vec![string("Other")]),
                2 => store(string("Name"), vec![global("unknown")]),
                3 => store(global("key"), vec![string("Other")]),
                _ => Assign::new(vec![global("ignored").as_global().unwrap().clone().into(),
                    Index::new(object.clone().into(), string("Name")).into()],
                    vec![Select::Call(Call::new(global("read"), vec![])).into()]).into(),
            });
            if kind == 5 {
                object.0.lock().add_source_binding(crate::SourceBinding {
                    name: "SourceObject".into(), origin: crate::BindingOrigin::DebugLocal {
                        prototype: 0, register: 1, start_pc: 0, end_pc: 100,
                    },
                });
            }
            name_locals(&mut block, true);
            assert_eq!(name_of(&object), match kind { 0 | 6 => "greeting", 5 => "SourceObject", _ => "v" });
        }
    }

    #[test]
    fn non_instance_write_invalidates_constructor_consensus() {
        let value = RcLocal::default();
        let constructor = RValue::Call(Call::new(
            RValue::Index(Index::new(global("Instance"), string("new"))),
            vec![string("Model")],
        ));
        let mut block = Block(vec![
            declare(&value, constructor),
            Statement::Assign(Assign::new(
                vec![LValue::Local(value.clone())],
                vec![string("done")],
            )),
            use_local(&value),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&value), "v");
    }

    #[test]
    fn multi_result_write_invalidates_constructor_consensus() {
        let ignored = RcLocal::default();
        let value = RcLocal::default();
        let constructor = RValue::Call(Call::new(
            RValue::Index(Index::new(global("Instance"), string("new"))),
            vec![string("Model")],
        ));
        let mut block = Block(vec![
            declare(&value, constructor),
            Statement::Assign(Assign::new(
                vec![LValue::Local(ignored), LValue::Local(value.clone())],
                vec![RValue::Select(Select::Call(Call::new(
                    global("getState"),
                    vec![],
                )))],
            )),
            use_local(&value),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&value), "v");
    }

    #[test]
    fn coroutine_yield_tuple_names_values_received_on_resume() {
        fn names(namespace: &str, member: &str, followed_by_value: bool) -> (String, String) {
            let first = RcLocal::default();
            let second = RcLocal::default();
            let mut values = vec![RValue::Call(Call::new(
                RValue::Index(Index::new(global(namespace), string(member))),
                vec![number(1.0)],
            ))];
            if followed_by_value {
                values.push(number(2.0));
            }
            let mut assignment = Assign::new(
                vec![LValue::Local(first.clone()), LValue::Local(second.clone())],
                values,
            );
            assignment.prefix = true;
            let mut block = Block(vec![
                Statement::Assign(assignment),
                use_local(&first),
                use_local(&second),
            ]);
            name_locals(&mut block, true);
            (name_of(&first), name_of(&second))
        }

        assert_eq!(
            names("coroutine", "yield", false),
            ("resumeValue".into(), "resumeValue2".into())
        );
        for (namespace, member, trailing) in [
            ("coroutine", "resume", false),
            ("scheduler", "yield", false),
            ("coroutine", "yield", true),
        ] {
            let (first, second) = names(namespace, member, trailing);
            assert!(!first.starts_with("resumeValue") && !second.starts_with("resumeValue"));
        }
    }

    #[test]
    fn pcall_tuple_gets_success_and_result_names() {
        let success = RcLocal::default();
        let result = RcLocal::default();
        let mut function = Function::default();
        function.body = Block(vec![Statement::Return(crate::Return::new(vec![number(
            1.0,
        )]))]);
        let closure = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(function))),
            upvalues: Vec::new(),
        });

        let mut pcall_assign = Assign::new(
            vec![
                LValue::Local(success.clone()),
                LValue::Local(result.clone()),
            ],
            vec![RValue::Call(Call::new(global("pcall"), vec![closure]))],
        );
        pcall_assign.prefix = true;
        let mut block = Block(vec![
            Statement::Assign(pcall_assign),
            use_local(&success),
            use_local(&result),
        ]);

        name_locals(&mut block, true);

        assert_eq!(name_of(&success), "success");
        assert_eq!(name_of(&result), "result");
    }

    #[test]
    fn pcall_tuple_hints_only_expand_from_last_rhs() {
        let first_success = RcLocal::default();
        let fallback = RcLocal::default();
        let prefix_value = RcLocal::default();
        let later_success = RcLocal::default();
        let later_result = RcLocal::default();
        let mut function = Function::default();
        function.body = Block(vec![Statement::Return(crate::Return::new(vec![number(
            1.0,
        )]))]);
        let closure = || {
            RValue::Closure(Closure {
                node_origin: Default::default(),
                function: ByAddress(Arc::new(Mutex::new(function.clone()))),
                upvalues: Vec::new(),
            })
        };

        let mut non_expanding = Assign::new(
            vec![
                LValue::Local(first_success.clone()),
                LValue::Local(fallback.clone()),
            ],
            vec![
                RValue::Call(Call::new(global("pcall"), vec![closure()])),
                boolean(false),
            ],
        );
        non_expanding.prefix = true;

        let mut expanding = Assign::new(
            vec![
                LValue::Local(prefix_value.clone()),
                LValue::Local(later_success.clone()),
                LValue::Local(later_result.clone()),
            ],
            vec![
                boolean(false),
                RValue::Call(Call::new(global("pcall"), vec![closure()])),
            ],
        );
        expanding.prefix = true;

        let mut block = Block(vec![
            Statement::Assign(non_expanding),
            use_local(&first_success),
            use_local(&fallback),
            Statement::Assign(expanding),
            use_local(&prefix_value),
            use_local(&later_success),
            use_local(&later_result),
        ]);

        name_locals(&mut block, true);

        assert_eq!(name_of(&first_success), "v");
        assert_eq!(name_of(&fallback), "v2");
        assert_eq!(name_of(&later_success), "success");
        assert_eq!(name_of(&later_result), "result");
    }

    #[test]
    fn use_state_tuple_gets_state_and_setter_names() {
        let state = RcLocal::default();
        let setter = RcLocal::default();
        let mut use_state_assign = Assign::new(
            vec![LValue::Local(state.clone()), LValue::Local(setter.clone())],
            vec![RValue::Call(Call::new(
                RValue::Index(Index::new(global("React"), string("useState"))),
                vec![boolean(false)],
            ))],
        );
        use_state_assign.prefix = true;
        let mut block = Block(vec![
            Statement::Assign(use_state_assign),
            use_local(&state),
            Statement::Call(Call::new(
                RValue::Local(setter.clone()),
                vec![boolean(true)],
            )),
        ]);

        name_locals(&mut block, true);

        assert_eq!(name_of(&state), "state");
        assert_eq!(name_of(&setter), "setState");
    }

    #[test]
    fn module_script_name_does_not_override_non_declaration_table_assignment() {
        let module = RcLocal::default();
        let mut module_decl = Assign::new(
            vec![LValue::Local(module.clone())],
            vec![RValue::Call(Call::new(
                global("require"),
                vec![RValue::Index(Index::new(global("script"), string("Foo")))],
            ))],
        );
        module_decl.prefix = true;

        let mut reset_assign = Assign::new(
            vec![LValue::Local(module.clone())],
            vec![RValue::Table(Table::default())],
        );
        reset_assign.prefix = false;

        let mut block = Block(vec![
            Statement::Assign(module_decl),
            Statement::Assign(reset_assign),
            Statement::Return(crate::Return::new(vec![RValue::Local(module.clone())])),
        ]);

        name_locals_with_script_name(&mut block, true, Some("Collision.luau"));

        // Reassignment no longer lets the original module's narrow RHS name win.
        assert_eq!(name_of(&module), "v");
    }

    #[test]
    fn a_returned_table_is_the_module_and_a_component_has_its_name() {
        for (script, value, expected) in [
            (Some("Gamepad.luau"), Call::new(global("setmetatable"), vec![crate::Table::default().into(), global("Base")]).into(), "Gamepad"),
            (Some("3.luau"), crate::Table::default().into(), "Module"),
            (None, RValue::from(crate::Table::default()), "Module"),
            (None, MethodCall::new(global("Component"), "extend".to_string(), vec![string("Tooltip")]).into(), "Tooltip"),
        ] {
            let module = RcLocal::default();
            let mut block = Block(vec![declare(&module, value), Return::new(vec![RValue::Local(module.clone())]).into()]);
            name_locals_with_script_name(&mut block, true, script);
            assert_eq!(name_of(&module), expected);
        }
    }

    #[test]
    fn module_script_name_uses_dot_path_parent_for_init_modules() {
        let module = RcLocal::default();
        let mut block = Block(vec![
            declare(&module, RValue::Table(Table::default())),
            use_local(&module),
            Statement::Return(crate::Return::new(vec![RValue::Local(module.clone())])),
        ]);

        name_locals_with_script_name(
            &mut block,
            true,
            Some("ReplicatedStorage.Client.UI.Inventory.init"),
        );

        assert_eq!(name_of(&module), "Inventory");
    }

    // local part = Instance.new("Part") — a hint-bearing declaration whose hint
    // resolves to "part".
    fn declare_part(local: &RcLocal) -> Statement {
        declare(
            local,
            RValue::Call(Call::new(
                RValue::Index(Index::new(global("Instance"), string("new"))),
                vec![string("Part")],
            )),
        )
    }

    // Two SIBLING closures, each declaring its own `part`. The scopes are
    // disjoint, so the second must NOT be suffixed — both end up `part`.
    #[test]
    fn sibling_closures_reuse_base_name() {
        let part_a = RcLocal::default();
        let part_b = RcLocal::default();

        let mut fn_a = Function::default();
        fn_a.body = Block(vec![declare_part(&part_a), use_local(&part_a)]);
        let closure_a = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(fn_a))),
            upvalues: Vec::new(),
        });

        let mut fn_b = Function::default();
        fn_b.body = Block(vec![declare_part(&part_b), use_local(&part_b)]);
        let closure_b = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(fn_b))),
            upvalues: Vec::new(),
        });

        // Two anonymous closures invoked as statements (sibling, non-overlapping).
        let mut block = Block(vec![
            Statement::Call(Call::new(closure_a, vec![])),
            Statement::Call(Call::new(closure_b, vec![])),
        ]);

        name_locals(&mut block, true);

        assert_eq!(name_of(&part_a), "part");
        assert_eq!(
            name_of(&part_b),
            "part",
            "sibling closure should reuse `part`"
        );
    }

    #[test]
    fn dont_reuse_var_suffixes_regular_sibling_closure_locals() {
        let part_a = RcLocal::default();
        let part_b = RcLocal::default();

        let mut fn_a = Function::default();
        fn_a.body = Block(vec![declare_part(&part_a), use_local(&part_a)]);
        let closure_a = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(fn_a))),
            upvalues: Vec::new(),
        });

        let mut fn_b = Function::default();
        fn_b.body = Block(vec![declare_part(&part_b), use_local(&part_b)]);
        let closure_b = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(fn_b))),
            upvalues: Vec::new(),
        });

        let mut block = Block(vec![
            Statement::Call(Call::new(closure_a, vec![])),
            Statement::Call(Call::new(closure_b, vec![])),
        ]);

        name_locals_with_options(
            &mut block,
            true,
            None,
            super::NameLocalOptions {
                dont_reuse_var: true,
                ..Default::default()
            },
        );

        assert_eq!(name_of(&part_a), "part");
        assert_eq!(name_of(&part_b), "part2");
    }

    // Two SIBLING numeric `for` loops both name their counter `i` — the second
    // loop's variable is out of scope of the first, so no `i2`.
    #[test]
    fn sibling_for_loops_reuse_counter() {
        let i_a = RcLocal::default();
        let i_b = RcLocal::default();

        let for_a = Statement::NumericFor(Box::new(NumericFor::new(
            number(1.0),
            number(10.0),
            number(1.0),
            i_a.clone(),
            Block(vec![use_local(&i_a)]),
        )));
        let for_b = Statement::NumericFor(Box::new(NumericFor::new(
            number(1.0),
            number(10.0),
            number(1.0),
            i_b.clone(),
            Block(vec![use_local(&i_b)]),
        )));

        let mut block = Block(vec![for_a, for_b]);
        name_locals(&mut block, true);

        assert_eq!(name_of(&i_a), "i");
        assert_eq!(name_of(&i_b), "i", "sibling for loop should reuse `i`");
    }

    #[test]
    fn dont_reuse_var_keeps_sibling_loop_headers_reusable() {
        let i_a = RcLocal::default();
        let i_b = RcLocal::default();
        let k_a = RcLocal::default();
        let v_a = RcLocal::default();
        let k_b = RcLocal::default();
        let v_b = RcLocal::default();

        let for_a = Statement::NumericFor(Box::new(NumericFor::new(
            number(1.0),
            number(10.0),
            number(1.0),
            i_a.clone(),
            Block(vec![use_local(&i_a)]),
        )));
        let for_b = Statement::NumericFor(Box::new(NumericFor::new(
            number(1.0),
            number(10.0),
            number(1.0),
            i_b.clone(),
            Block(vec![use_local(&i_b)]),
        )));
        let generic_a = Statement::GenericFor(GenericFor::new(
            vec![k_a.clone(), v_a.clone()],
            vec![global("pairs")],
            Block(vec![use_local(&k_a), use_local(&v_a)]),
        ));
        let generic_b = Statement::GenericFor(GenericFor::new(
            vec![k_b.clone(), v_b.clone()],
            vec![global("pairs")],
            Block(vec![use_local(&k_b), use_local(&v_b)]),
        ));

        let mut block = Block(vec![for_a, for_b, generic_a, generic_b]);
        name_locals_with_options(
            &mut block,
            true,
            None,
            super::NameLocalOptions {
                dont_reuse_var: true,
                ..Default::default()
            },
        );

        assert_eq!(name_of(&i_a), "i");
        assert_eq!(name_of(&i_b), "i");
        assert_eq!(name_of(&k_a), "k");
        assert_eq!(name_of(&v_a), "v");
        assert_eq!(name_of(&k_b), "k");
        assert_eq!(name_of(&v_b), "v");
    }

    #[test]
    fn dont_reuse_var_regular_local_avoids_prior_loop_header_name() {
        let k = RcLocal::default();
        let loop_v = RcLocal::default();
        let regular_v = RcLocal::default();

        let generic = Statement::GenericFor(GenericFor::new(
            vec![k.clone(), loop_v.clone()],
            vec![global("pairs")],
            Block(vec![use_local(&loop_v)]),
        ));
        let mut block = Block(vec![
            generic,
            declare(&regular_v, number(1.0)),
            use_local(&regular_v),
        ]);

        name_locals_with_options(
            &mut block,
            true,
            None,
            super::NameLocalOptions {
                dont_reuse_var: true,
                ..Default::default()
            },
        );

        assert_eq!(name_of(&loop_v), "v");
        assert_eq!(name_of(&regular_v), "v2");
    }

    #[test]
    fn already_named_branch_local_is_reserved_for_nested_scopes() {
        let shared = RcLocal::default();
        let key = RcLocal::default();
        let value = RcLocal::default();

        let then_block = Block(vec![declare(&shared, number(1.0)), use_local(&shared)]);
        let else_block = Block(vec![
            declare(&shared, number(2.0)),
            GenericFor::new(
                vec![key.clone(), value.clone()],
                vec![global("pairs")],
                Block(vec![use_local(&value)]),
            )
            .into(),
            use_local(&shared),
        ]);
        let mut block = Block(vec![If::new(global("cond"), then_block, else_block).into()]);

        name_locals(&mut block, true);

        assert_eq!(name_of(&shared), "v");
        assert_eq!(name_of(&key), "k");
        assert_eq!(
            name_of(&value),
            "v2",
            "loop value must not shadow the already-named branch local"
        );
    }

    #[test]
    fn rename_false_preserves_existing_shadowing_names() {
        let outer = named_local("value");
        let inner = named_local("value");

        let mut function = Function::default();
        function.body = Block(vec![declare(&inner, number(2.0)), use_local(&inner)]);
        let closure = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(function))),
            upvalues: vec![Upvalue::Ref(outer.clone())],
        });

        let mut block = Block(vec![
            declare(&outer, number(1.0)),
            Statement::Call(Call::new(closure, vec![])),
            use_local(&outer),
        ]);

        name_locals(&mut block, false);

        assert_eq!(name_of(&outer), "value");
        assert_eq!(
            name_of(&inner),
            "value",
            "rename=false must not rewrite existing shadowing names"
        );
    }

    // A nested local that COEXISTS with a still-visible outer local of the same
    // hint MUST be suffixed — the invariant that simultaneously-visible locals
    // never share a name. The outer `part` is declared in the block, captured by
    // a closure that also declares its own `part` and is then used AFTER the
    // closure, so both are live at once.
    #[test]
    fn coexisting_locals_stay_distinct() {
        let outer = RcLocal::default();
        let inner = RcLocal::default();

        // local outer = Instance.new("Part")
        let outer_decl = declare_part(&outer);

        // closure that captures `outer` and declares its own `inner` part:
        //   function() print(outer) local inner = Instance.new("Part") print(inner) end
        let mut function = Function::default();
        function.body = Block(vec![
            use_local(&outer),
            declare_part(&inner),
            use_local(&inner),
        ]);
        let closure = RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(function))),
            upvalues: vec![Upvalue::Ref(outer.clone())],
        });

        let mut block = Block(vec![
            outer_decl,
            Statement::Call(Call::new(closure, vec![])),
            // outer is still used here, so it stays in scope across the closure.
            use_local(&outer),
        ]);

        name_locals(&mut block, true);

        assert_eq!(name_of(&outer), "part");
        assert_eq!(
            name_of(&inner),
            "part2",
            "inner local coexisting with a visible outer `part` must be suffixed"
        );
        assert_ne!(name_of(&outer), name_of(&inner));
    }

    // Prints a representative decompilation. Run with:
    //   cargo test -p ast demo_output -- --nocapture
    #[test]
    fn demo_output() {
        let players = RcLocal::default();
        let part = RcLocal::default();
        let handler = RcLocal::default();
        let i = RcLocal::default();
        let hit = RcLocal::default();

        // local players = game:GetService("Players")
        let s1 = declare(
            &players,
            RValue::MethodCall(MethodCall::new(
                global("game"),
                "GetService".to_string(),
                vec![string("Players")],
            )),
        );
        // local part = Instance.new("Part")
        let s2 = declare(
            &part,
            RValue::Call(Call::new(
                RValue::Index(Index::new(global("Instance"), string("new"))),
                vec![string("Part")],
            )),
        );
        // part.Name = "Greeting"
        let mut name_assign = Assign::new(
            vec![LValue::Index(Index::new(
                RValue::Local(part.clone()),
                string("Name"),
            ))],
            vec![string("Greeting")],
        );
        name_assign.prefix = false;
        let s3 = Statement::Assign(name_assign);
        // for i = 1, 5 do print(i) end
        let s4 = Statement::NumericFor(Box::new(NumericFor::new(
            number(1.0),
            number(5.0),
            number(1.0),
            i.clone(),
            Block(vec![use_local(&i)]),
        )));
        // local handler = function(hit) print(hit) end
        let mut function = Function::default();
        function.parameters = vec![hit.clone()];
        function.body = Block(vec![use_local(&hit)]);
        let s5 = declare(
            &handler,
            RValue::Closure(Closure {
                node_origin: Default::default(),
                function: ByAddress(Arc::new(Mutex::new(function))),
                upvalues: Vec::new(),
            }),
        );

        let mut block = Block(vec![
            s1,
            s2,
            s3,
            s4,
            s5,
            use_local(&handler),
            use_local(&players),
        ]);
        name_locals(&mut block, true);
        println!("\n===== DECOMPILED OUTPUT =====\n{block}\n=============================");
    }

    // ---- Heuristics: props / children / result / ref / callback / iterator ----

    fn field(local: &RcLocal, key: &str) -> RValue {
        RValue::Index(Index::new(RValue::Local(local.clone()), string(key)))
    }

    /// `react.createElement(args...)`.
    fn create_element(args: Vec<RValue>) -> RValue {
        RValue::Call(Call::new(
            RValue::Index(Index::new(global("react"), string("createElement"))),
            args,
        ))
    }

    fn closure_of(function: Function) -> RValue {
        RValue::Closure(Closure {
            node_origin: Default::default(),
            function: ByAddress(Arc::new(Mutex::new(function))),
            upvalues: vec![],
        })
    }

    fn ret(values: Vec<RValue>) -> Statement {
        Statement::Return(Return::new(values))
    }

    fn keyed_assign(table: &RcLocal, key: RValue, value: RValue) -> Statement {
        Assign::new(
            vec![LValue::Index(Index::new(RValue::Local(table.clone()), key))],
            vec![value],
        )
        .into()
    }

    /// A component (returns `createElement`) whose sole parameter is read as a
    /// record of >=3 distinct named fields becomes `props`.
    #[test]
    fn props_param_named_from_record_fields() {
        let p = RcLocal::default();
        let (a, b, c) = (RcLocal::default(), RcLocal::default(), RcLocal::default());
        let mut function = Function::default();
        function.parameters = vec![p.clone()];
        function.body = Block(vec![
            declare(&a, field(&p, "visible")),
            declare(&b, field(&p, "currentTabId")),
            declare(&c, field(&p, "onClose")),
            ret(vec![create_element(vec![
                string("Frame"),
                RValue::Table(Table::default()),
            ])]),
        ]);
        let comp = RcLocal::default();
        let mut block = Block(vec![declare(&comp, closure_of(function)), use_local(&comp)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&p), "props");
    }

    /// Two fields is not enough: a Vector-like `p.X`, `p.Y` must stay `p`.
    #[test]
    fn props_param_refused_with_too_few_fields() {
        let p = RcLocal::default();
        let (a, b) = (RcLocal::default(), RcLocal::default());
        let mut function = Function::default();
        function.parameters = vec![p.clone()];
        function.body = Block(vec![
            declare(&a, field(&p, "x")),
            declare(&b, field(&p, "y")),
            ret(vec![create_element(vec![string("Frame")])]),
        ]);
        let comp = RcLocal::default();
        let mut block = Block(vec![declare(&comp, closure_of(function)), use_local(&comp)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&p), "p");
    }

    /// A parameter that is invoked (`p()`) is a callback, not a record: `props`
    /// is refused (used_as_callee), and the `callee_callback` dataflow signal
    /// then names it `callback`.
    #[test]
    fn props_param_refused_when_invoked() {
        let p = RcLocal::default();
        let (a, b, c) = (RcLocal::default(), RcLocal::default(), RcLocal::default());
        let mut function = Function::default();
        function.parameters = vec![p.clone()];
        function.body = Block(vec![
            declare(&a, field(&p, "x")),
            declare(&b, field(&p, "y")),
            declare(&c, field(&p, "z")),
            Statement::Call(Call::new(RValue::Local(p.clone()), vec![])),
            ret(vec![create_element(vec![string("Frame")])]),
        ]);
        let comp = RcLocal::default();
        let mut block = Block(vec![declare(&comp, closure_of(function)), use_local(&comp)]);
        name_locals(&mut block, true);
        assert_ne!(name_of(&p), "props");
        assert_eq!(name_of(&p), "callback");
    }

    #[test]
    fn props_param_refused_when_invoked_as_selected_call() {
        let p = RcLocal::default();
        let (a, b, c) = (RcLocal::default(), RcLocal::default(), RcLocal::default());
        let out_a = RcLocal::default();
        let out_b = RcLocal::default();
        let mut selected = Assign::new(
            vec![LValue::Local(out_a), LValue::Local(out_b)],
            vec![RValue::Select(Select::Call(Call::new(
                RValue::Local(p.clone()),
                vec![],
            )))],
        );
        selected.prefix = true;
        let mut function = Function::default();
        function.parameters = vec![p.clone()];
        function.body = Block(vec![
            declare(&a, field(&p, "x")),
            declare(&b, field(&p, "y")),
            declare(&c, field(&p, "z")),
            Statement::Assign(selected),
            ret(vec![create_element(vec![string("Frame")])]),
        ]);
        let comp = RcLocal::default();
        let mut block = Block(vec![declare(&comp, closure_of(function)), use_local(&comp)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&p), "callback");
    }

    // ===== §param dataflow naming v1 =====

    /// Build a top-level closure with the given params + body, name the whole
    /// program, then the params' names can be read with `name_of`.
    fn name_param_fn(params: Vec<RcLocal>, body: Vec<Statement>) {
        let mut function = Function::default();
        function.parameters = params;
        function.body = Block(body);
        let f = RcLocal::default();
        let mut block = Block(vec![declare(&f, closure_of(function)), use_local(&f)]);
        name_locals(&mut block, true);
    }

    fn method_stmt(receiver: RValue, method: &str, args: Vec<RValue>) -> Statement {
        Statement::MethodCall(MethodCall::new(receiver, method.to_string(), args))
    }

    /// `self.Range = p` — a param stored into a named field takes the field name.
    #[test]
    fn field_store_names_param_from_key() {
        let (this, p) = (RcLocal::default(), RcLocal::default());
        name_param_fn(
            vec![this.clone(), p.clone()],
            vec![keyed_assign(
                &this,
                string("Range"),
                RValue::Local(p.clone()),
            )],
        );
        assert_eq!(name_of(&p), "range");
    }

    /// A private-field convention key (`self._balance = p`) strips the leading `_`.
    #[test]
    fn field_store_strips_leading_underscore() {
        let (this, p) = (RcLocal::default(), RcLocal::default());
        name_param_fn(
            vec![this.clone(), p.clone()],
            vec![keyed_assign(
                &this,
                string("_balance"),
                RValue::Local(p.clone()),
            )],
        );
        assert_eq!(name_of(&p), "balance");
    }

    /// A generic-content destination key (`self.Value = p`) is no better than `p`,
    /// so it is refused.
    #[test]
    fn field_store_generic_key_refused() {
        let (this, p) = (RcLocal::default(), RcLocal::default());
        name_param_fn(
            vec![this.clone(), p.clone()],
            vec![keyed_assign(
                &this,
                string("Value"),
                RValue::Local(p.clone()),
            )],
        );
        assert_ne!(name_of(&p), "value");
        assert_eq!(name_of(&p), "p2"); // param0 `this` takes `p`; refused param1 -> `p2`
    }

    /// A param stored into two *different* fields is ambiguous — refuse.
    #[test]
    fn field_store_conflict_refused() {
        let (this, p) = (RcLocal::default(), RcLocal::default());
        name_param_fn(
            vec![this.clone(), p.clone()],
            vec![
                keyed_assign(&this, string("Range"), RValue::Local(p.clone())),
                keyed_assign(&this, string("Width"), RValue::Local(p.clone())),
            ],
        );
        assert_eq!(name_of(&p), "p2"); // param0 `this` takes `p`; refused param1 -> `p2`
    }

    /// A param WRAPPED in a constructor on the RHS (`self.Size = Vector3.new(p)`)
    /// is NOT the field's value, so it is not named from the field.
    #[test]
    fn field_store_wrapped_rhs_skipped() {
        let (this, p) = (RcLocal::default(), RcLocal::default());
        let wrapped = RValue::Call(Call::new(
            RValue::Index(Index::new(global("Vector3"), string("new"))),
            vec![RValue::Local(p.clone())],
        ));
        name_param_fn(
            vec![this.clone(), p.clone()],
            vec![keyed_assign(&this, string("Size"), wrapped)],
        );
        assert_ne!(name_of(&p), "size");
        assert_eq!(name_of(&p), "p2"); // param0 `this` takes `p`; refused param1 -> `p2`
    }

    /// `workspace:FindFirstChild(p)` — the lookup argument is a child-name string.
    #[test]
    fn find_first_child_arg_named_child_name() {
        let p = RcLocal::default();
        name_param_fn(
            vec![p.clone()],
            vec![method_stmt(
                global("workspace"),
                "FindFirstChild",
                vec![RValue::Local(p.clone())],
            )],
        );
        assert_eq!(name_of(&p), "childName");
    }

    /// `x:SetAttribute("PlantKey", p)` — the literal key names the value.
    #[test]
    fn set_attribute_literal_key_names_value() {
        let p = RcLocal::default();
        name_param_fn(
            vec![p.clone()],
            vec![method_stmt(
                global("model"),
                "SetAttribute",
                vec![string("PlantKey"), RValue::Local(p.clone())],
            )],
        );
        assert_eq!(name_of(&p), "plantKey");
    }

    /// A child-name arg that is ALSO used as an Instance receiver is contradicted
    /// — the name-string hint is refused and the instance shape wins.
    #[test]
    fn child_name_refused_when_also_instance() {
        let p = RcLocal::default();
        name_param_fn(
            vec![p.clone()],
            vec![
                method_stmt(
                    global("workspace"),
                    "WaitForChild",
                    vec![RValue::Local(p.clone())],
                ),
                method_stmt(RValue::Local(p.clone()), "Destroy", vec![]),
            ],
        );
        assert_ne!(name_of(&p), "childName");
        assert_eq!(name_of(&p), "instance");
    }

    /// A param used as a string method receiver (`p:gsub(...)`) is a string value.
    #[test]
    fn string_method_receiver_named_value() {
        let p = RcLocal::default();
        name_param_fn(
            vec![p.clone()],
            vec![method_stmt(
                RValue::Local(p.clone()),
                "gsub",
                vec![string("%s"), string("")],
            )],
        );
        assert_eq!(name_of(&p), "value");
    }

    /// `local x = p or {}` — an empty-table default reveals an options table.
    #[test]
    fn or_default_empty_table_named_options() {
        let (p, x) = (RcLocal::default(), RcLocal::default());
        let or_default = RValue::Binary(Binary::new(
            RValue::Local(p.clone()),
            RValue::Table(Table::default()),
            BinaryOperation::Or,
        ));
        name_param_fn(
            vec![p.clone()],
            vec![declare(&x, or_default), use_local(&x)],
        );
        assert_eq!(name_of(&p), "options");
    }

    /// An invoked param (`p()`) with no stronger evidence reads as a callback.
    #[test]
    fn invoked_param_named_callback() {
        let p = RcLocal::default();
        name_param_fn(
            vec![p.clone()],
            vec![Statement::Call(Call::new(RValue::Local(p.clone()), vec![]))],
        );
        assert_eq!(name_of(&p), "callback");
    }

    /// A field-store dataflow fact (48) outranks a weaker type hypernym (string
    /// method => value, 40) on the same param.
    #[test]
    fn field_store_beats_string_method() {
        let (this, p) = (RcLocal::default(), RcLocal::default());
        name_param_fn(
            vec![this.clone(), p.clone()],
            vec![
                keyed_assign(&this, string("Label"), RValue::Local(p.clone())),
                method_stmt(
                    RValue::Local(p.clone()),
                    "gsub",
                    vec![string("a"), string("b")],
                ),
            ],
        );
        assert_eq!(name_of(&p), "label");
    }

    /// A digit-suffixed field key (`self.BackgroundColor3 = p`) strips the
    /// trailing type digit so the disambiguator can't chain a `backgroundColor33`.
    #[test]
    fn field_store_strips_trailing_digit() {
        let (this, p) = (RcLocal::default(), RcLocal::default());
        name_param_fn(
            vec![this.clone(), p.clone()],
            vec![keyed_assign(
                &this,
                string("BackgroundColor3"),
                RValue::Local(p.clone()),
            )],
        );
        assert_eq!(name_of(&p), "backgroundColor");
    }

    /// `obj:GetAttribute(p)` — the single argument is an attribute-name string.
    #[test]
    fn get_attribute_arg_named_attribute_name() {
        let p = RcLocal::default();
        name_param_fn(
            vec![p.clone()],
            vec![method_stmt(
                global("model"),
                "GetAttribute",
                vec![RValue::Local(p.clone())],
            )],
        );
        assert_eq!(name_of(&p), "attributeName");
    }

    /// A leading-`_` attribute key strips the underscore (shared with field-store
    /// sanitization): `SetAttribute("_internal", p)` -> `internal`.
    #[test]
    fn set_attribute_strips_leading_underscore() {
        let p = RcLocal::default();
        name_param_fn(
            vec![p.clone()],
            vec![method_stmt(
                global("model"),
                "SetAttribute",
                vec![string("_internalFlag"), RValue::Local(p.clone())],
            )],
        );
        assert_eq!(name_of(&p), "internalFlag");
    }

    /// A param that sets two *different* attribute keys is ambiguous — refuse.
    #[test]
    fn attr_key_conflict_refused() {
        let p = RcLocal::default();
        name_param_fn(
            vec![p.clone()],
            vec![
                method_stmt(
                    global("a"),
                    "SetAttribute",
                    vec![string("Foo"), RValue::Local(p.clone())],
                ),
                method_stmt(
                    global("b"),
                    "SetAttribute",
                    vec![string("Bar"), RValue::Local(p.clone())],
                ),
            ],
        );
        assert_eq!(name_of(&p), "p");
    }

    /// A param that fills two *different* API slots (child name vs attribute name)
    /// is ambiguous — refuse.
    #[test]
    fn api_slot_conflict_refused() {
        let p = RcLocal::default();
        name_param_fn(
            vec![p.clone()],
            vec![
                method_stmt(
                    global("a"),
                    "FindFirstChild",
                    vec![RValue::Local(p.clone())],
                ),
                method_stmt(global("b"), "GetAttribute", vec![RValue::Local(p.clone())]),
            ],
        );
        assert_eq!(name_of(&p), "p");
    }

    /// `local x = p or 1` — a numeric default reveals a scalar value.
    #[test]
    fn or_default_number_named_value() {
        let (p, x) = (RcLocal::default(), RcLocal::default());
        let or_default = RValue::Binary(Binary::new(
            RValue::Local(p.clone()),
            number(1.0),
            BinaryOperation::Or,
        ));
        name_param_fn(
            vec![p.clone()],
            vec![declare(&x, or_default), use_local(&x)],
        );
        assert_eq!(name_of(&p), "value");
    }

    /// An invoked param contradicted by a `typeof(p) == "string"` guard is NOT a
    /// callback — the string type wins (`value`).
    #[test]
    fn callee_refused_when_typeof_string() {
        let p = RcLocal::default();
        let guard = RValue::Binary(Binary::new(
            RValue::Call(Call::new(global("typeof"), vec![RValue::Local(p.clone())])),
            string("string"),
            BinaryOperation::Equal,
        ));
        name_param_fn(
            vec![p.clone()],
            vec![
                Statement::Call(Call::new(RValue::Local(p.clone()), vec![])),
                declare(&RcLocal::default(), guard),
            ],
        );
        assert_ne!(name_of(&p), "callback");
        assert_eq!(name_of(&p), "value");
    }

    /// A numerically-indexed parameter (`p[1]`) is an array, not a record.
    #[test]
    fn props_param_refused_when_numeric_indexed() {
        let p = RcLocal::default();
        let (a, b, c, d) = (
            RcLocal::default(),
            RcLocal::default(),
            RcLocal::default(),
            RcLocal::default(),
        );
        let mut function = Function::default();
        function.parameters = vec![p.clone()];
        function.body = Block(vec![
            declare(&a, field(&p, "x")),
            declare(&b, field(&p, "y")),
            declare(&c, field(&p, "z")),
            declare(
                &d,
                RValue::Index(Index::new(RValue::Local(p.clone()), number(1.0))),
            ),
            ret(vec![create_element(vec![string("Frame")])]),
        ]);
        let comp = RcLocal::default();
        let mut block = Block(vec![declare(&comp, closure_of(function)), use_local(&comp)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&p), "p");
    }

    /// A parameter the bytecode declares `Color3` is no table record, however
    /// many fields it reads.
    #[test]
    fn a_declared_userdata_parameter_is_not_a_record() {
        let p = RcLocal::default();
        let (r, g, b) = (RcLocal::default(), RcLocal::default(), RcLocal::default());
        let mut function = Function::default();
        function.parameters = vec![p.clone()];
        function.parameter_name_hints = vec![Some("color".to_string())];
        function.body = Block(vec![
            declare(&r, field(&p, "R")),
            declare(&g, field(&p, "G")),
            declare(&b, field(&p, "B")),
            ret(vec![boolean(true)]),
        ]);
        let helper = RcLocal::default();
        let mut block = Block(vec![declare(&helper, closure_of(function)), use_local(&helper)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&p), "color");
    }

    /// Without a `createElement` render the function is not a component, so a
    /// record-shaped parameter is not `props` (it gets the generic `data`).
    #[test]
    fn props_param_refused_for_non_component() {
        let p = RcLocal::default();
        let (a, b, c) = (RcLocal::default(), RcLocal::default(), RcLocal::default());
        let mut function = Function::default();
        function.parameters = vec![p.clone()];
        function.body = Block(vec![
            declare(&a, field(&p, "x")),
            declare(&b, field(&p, "y")),
            declare(&c, field(&p, "z")),
            ret(vec![boolean(true)]),
        ]);
        let comp = RcLocal::default();
        let mut block = Block(vec![declare(&comp, closure_of(function)), use_local(&comp)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&p), "data");
    }

    /// `local t = {}` filled in a loop with `createElement` is a `children` map.
    #[test]
    fn children_accumulator_named_from_create_element_fill() {
        let children = RcLocal::default();
        let (k, v, list) = (RcLocal::default(), RcLocal::default(), RcLocal::default());
        let loop_body = Block(vec![keyed_assign(
            &children,
            string("Paragraph_1"),
            create_element(vec![string("TextLabel"), RValue::Table(Table::default())]),
        )]);
        let generic_for = GenericFor::new(
            vec![k.clone(), v.clone()],
            vec![RValue::Call(Call::new(
                global("pairs"),
                vec![RValue::Local(list.clone())],
            ))],
            loop_body,
        );
        let mut block = Block(vec![
            declare(&children, RValue::Table(Table::default())),
            Statement::GenericFor(generic_for),
            ret(vec![RValue::Local(children.clone())]),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&children), "children");
    }

    /// `local t = {}` filled in a loop with plain data and returned is `result`.
    #[test]
    fn result_accumulator_named_when_filled_in_loop_and_returned() {
        let out = RcLocal::default();
        let counter = RcLocal::default();
        let loop_body = Block(vec![keyed_assign(
            &out,
            RValue::Local(counter.clone()),
            boolean(true),
        )]);
        let numeric_for = NumericFor::new(
            number(1.0),
            number(10.0),
            number(1.0),
            counter.clone(),
            loop_body,
        );
        let mut block = Block(vec![
            declare(&out, RValue::Table(Table::default())),
            Statement::NumericFor(Box::new(numeric_for)),
            ret(vec![RValue::Local(out.clone())]),
        ]);
        name_locals(&mut block, true);
        // The accumulator is `result`; the loop counter keeps `i` (score 40 > 35).
        assert_eq!(name_of(&out), "result");
        assert_eq!(name_of(&counter), "i");
    }

    #[test]
    fn connection_collection_named_from_table_insert() {
        let connections = RcLocal::default();
        let callback = RcLocal::default();
        let connection = RValue::MethodCall(MethodCall::new(
            global("signal"),
            "Connect".to_string(),
            vec![RValue::Local(callback)],
        ));
        let insert = Statement::Call(Call::new(
            RValue::Index(Index::new(global("table"), string("insert"))),
            vec![RValue::Local(connections.clone()), connection],
        ));
        let mut block = Block(vec![
            declare(&connections, RValue::Table(Table::default())),
            insert,
            use_local(&connections),
        ]);

        name_locals(&mut block, true);

        assert_eq!(name_of(&connections), "connections");
    }

    #[test]
    fn mixed_collection_fill_refuses_connections_name() {
        let values = RcLocal::default();
        let callback = RcLocal::default();
        let connection = RValue::MethodCall(MethodCall::new(
            global("signal"),
            "Connect".to_string(),
            vec![RValue::Local(callback)],
        ));
        let insert = |value| {
            Statement::Call(Call::new(
                RValue::Index(Index::new(global("table"), string("insert"))),
                vec![RValue::Local(values.clone()), value],
            ))
        };
        let mut block = Block(vec![
            declare(&values, RValue::Table(Table::default())),
            insert(connection),
            insert(string("not a connection")),
            use_local(&values),
        ]);

        name_locals(&mut block, true);

        assert_ne!(name_of(&values), "connections");
    }

    /// `react.useRef(...)` reads as `ref`.
    #[test]
    fn ref_named_from_use_ref_call() {
        let r = RcLocal::default();
        let use_ref = RValue::Call(Call::new(
            RValue::Index(Index::new(global("react"), string("useRef"))),
            vec![number(0.0)],
        ));
        let mut block = Block(vec![declare(&r, use_ref), use_local(&r)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&r), "ref");
    }

    /// A closure stored under an `onClose` field takes that name; one under a
    /// non-callback field (`layout`) does not.
    #[test]
    fn callback_named_from_event_field() {
        let on_close = RcLocal::default();
        let layout = RcLocal::default();
        let handlers = RcLocal::default();
        let table = Table::new(vec![
            (Some(string("onClose")), RValue::Local(on_close.clone())),
            (Some(string("layout")), RValue::Local(layout.clone())),
        ]);
        let mut block = Block(vec![
            declare(&on_close, closure_of(Function::default())),
            declare(&layout, closure_of(Function::default())),
            declare(&handlers, RValue::Table(table)),
            use_local(&handlers),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&on_close), "onClose");
        assert_eq!(name_of(&layout), "fn");
    }

    #[test]
    fn forward_declared_callback_named_from_event_use() {
        let handler = RcLocal::default();
        let declaration = Statement::Assign(Assign {
            node_origin: Default::default(),
            left: vec![LValue::Local(handler.clone())],
            right: Vec::new(),
            prefix: true,
            parallel: false, compound: false,
        });
        let definition = Statement::Assign(Assign::new(
            vec![LValue::Local(handler.clone())],
            vec![closure_of(Function::default())],
        ));
        let connect = Statement::MethodCall(MethodCall::new(
            RValue::Index(Index::new(global("folder"), string("ChildAdded"))),
            "Connect".to_string(),
            vec![RValue::Local(handler.clone())],
        ));
        let mut block = Block(vec![declaration, definition, connect]);

        name_locals(&mut block, true);

        assert_eq!(name_of(&handler), "onChildAdded");
    }

    #[test]
    fn debug_function_name_outranks_event_context() {
        let handler = RcLocal::default();
        let mut function = Function::default();
        function.name = Some("rebuildCache".to_string());
        let mut block = Block(vec![
            declare(&handler, closure_of(function)),
            Statement::MethodCall(MethodCall::new(
                RValue::Index(Index::new(global("folder"), string("ChildAdded"))),
                "Connect".to_string(),
                vec![RValue::Local(handler.clone())],
            )),
        ]);

        name_locals(&mut block, true);

        assert_eq!(name_of(&handler), "rebuildCache");
    }

    /// The element variable is singularized from the iterated collection name.
    #[test]
    fn iterator_element_singularized_from_collection() {
        let crops = RcLocal::default();
        let (index, crop) = (RcLocal::default(), RcLocal::default());
        let for_body = Block(vec![use_local(&index), use_local(&crop)]);
        let generic_for = GenericFor::new(
            vec![index.clone(), crop.clone()],
            vec![RValue::Local(crops.clone())],
            for_body,
        );
        let mut block = Block(vec![
            declare(
                &crops,
                RValue::Index(Index::new(global("data"), string("Crops"))),
            ),
            Statement::GenericFor(generic_for),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&crops), "crops");
        assert_eq!(name_of(&crop), "crop");
    }

    /// A non-plural collection name (`status`) is not singularized into a
    /// non-word; the element variable falls back to the default.
    #[test]
    fn iterator_element_refuses_non_plural_collection() {
        let status = RcLocal::default();
        let (k, v) = (RcLocal::default(), RcLocal::default());
        let for_body = Block(vec![use_local(&k), use_local(&v)]);
        let generic_for = GenericFor::new(
            vec![k.clone(), v.clone()],
            vec![RValue::Local(status.clone())],
            for_body,
        );
        let mut block = Block(vec![
            declare(
                &status,
                RValue::Index(Index::new(global("data"), string("Status"))),
            ),
            Statement::GenericFor(generic_for),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&status), "status");
        assert_eq!(name_of(&v), "v");
    }

    /// A known irregular collection supplies the element's singular name.
    #[test]
    fn iterator_element_uses_irregular_plural() {
        let indices = RcLocal::default();
        let (k, v) = (RcLocal::default(), RcLocal::default());
        let for_body = Block(vec![use_local(&k), use_local(&v)]);
        let generic_for = GenericFor::new(
            vec![k.clone(), v.clone()],
            vec![RValue::Local(indices.clone())],
            for_body,
        );
        let mut block = Block(vec![
            declare(
                &indices,
                RValue::Index(Index::new(global("mesh"), string("Indices"))),
            ),
            Statement::GenericFor(generic_for),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&indices), "indices");
        assert_eq!(name_of(&v), "index");
    }

    #[test]
    fn saved_iterator_preserves_method_element_and_collection_names() {
        for iterator in ["pairs", "ipairs"] {
            for (method, element_name, collection_name) in [
                ("GetChildren", "child", "children"),
                ("GetDescendants", "descendant", "descendants"),
            ] {
                let (alias, collection, key, element) = (
                    RcLocal::default(), RcLocal::default(), RcLocal::default(), RcLocal::default(),
                );
                let call = Call::new(RValue::Local(alias.clone()), vec![
                    method_call(global("workspace"), method, vec![]),
                ]);
                let generator = if iterator == "pairs" {
                    RValue::Select(Select::Call(call))
                } else {
                    RValue::Call(call)
                };
                let mut block = Block(vec![
                    declare(&alias, global(iterator)),
                    declare(&collection, RValue::Table(Table::default())),
                    Statement::GenericFor(GenericFor::new(
                        vec![key.clone(), element.clone()], vec![generator],
                        Block(vec![
                            use_local(&key),
                            Statement::Call(Call::new(
                                RValue::Index(Index::new(global("table"), string("insert"))),
                                vec![RValue::Local(collection.clone()), RValue::Local(element.clone())],
                            )),
                        ]),
                    )),
                    use_local(&collection),
                ]);
                name_locals(&mut block, true);
                assert_eq!(name_of(&key), "i");
                assert_eq!(name_of(&element), element_name);
                assert_eq!(name_of(&collection), collection_name);
                let Statement::GenericFor(loop_) = &block[2] else { panic!() };
                let (RValue::Call(call) | RValue::Select(Select::Call(call))) = &loop_.right[0] else { panic!() };
                assert!(matches!(&*call.value, RValue::Local(local) if local == &alias));
            }
        }
    }

    #[test]
    fn saved_iterator_preserves_collection_element_name() {
        for (iterator, key_name) in [("pairs", "k"), ("ipairs", "i"), ("next", "k")] {
            let (alias, crops, key, crop) = (
                RcLocal::default(), RcLocal::default(), RcLocal::default(), RcLocal::default(),
            );
            let mut block = Block(vec![
                declare(&alias, global(iterator)),
                declare(&crops, RValue::Index(Index::new(global("data"), string("Crops")))),
                Statement::GenericFor(GenericFor::new(
                    vec![key.clone(), crop.clone()],
                    vec![RValue::Call(Call::new(RValue::Local(alias), vec![RValue::Local(crops.clone())]))],
                    Block(vec![use_local(&key), use_local(&crop)]),
                )),
            ]);
            name_locals(&mut block, true);
            assert_eq!(name_of(&key), key_name);
            assert_eq!(name_of(&crop), "crop");
        }
    }

    #[test]
    fn iterator_alias_rejects_reassignments_members_and_copies() {
        for variant in ["reassigned", "captured_write", "member", "copy"] {
            let (alias, original, key, element) = (
                RcLocal::default(), RcLocal::default(), RcLocal::default(), RcLocal::default(),
            );
            let mut block = Block(vec![declare(&original, global("pairs"))]);
            block.push(declare(&alias, match variant {
                "member" => RValue::Index(Index::new(global("custom"), string("pairs"))),
                "copy" => RValue::Local(original),
                _ => global("pairs"),
            }));
            let replacement = || Statement::Assign(Assign::new(
                vec![LValue::Local(alias.clone())], vec![global("replacement")],
            ));
            match variant {
                "reassigned" => block.push(replacement()),
                "captured_write" => {
                    let callback = RcLocal::default();
                    block.push(declare(&callback, RValue::Closure(Closure {
                        node_origin: Default::default(),
                        function: ByAddress(Arc::new(Mutex::new(Function {
                            body: Block(vec![replacement()]), ..Function::default()
                        }))),
                        upvalues: vec![Upvalue::Ref(alias.clone())],
                    })));
                    block.push(use_local(&callback));
                }
                _ => {}
            }
            block.push(Statement::GenericFor(GenericFor::new(
                vec![key.clone(), element.clone()],
                vec![RValue::Call(Call::new(RValue::Local(alias.clone()), vec![
                    method_call(global("workspace"), "GetChildren", vec![]),
                ]))],
                Block(vec![use_local(&key), use_local(&element)]),
            )));
            name_locals(&mut block, true);
            assert_ne!(name_of(&element), "child", "{variant}");
        }
    }

    #[test]
    fn captured_iterator_alias_keeps_nested_child_name_distinct() {
        let outer_child = RcLocal::default();
        let (alias, callback, key, child) = (
            RcLocal::default(), RcLocal::default(), RcLocal::default(), RcLocal::default(),
        );
        let function = Function {
            body: Block(vec![Statement::GenericFor(GenericFor::new(
                vec![key.clone(), child.clone()],
                vec![RValue::Call(Call::new(RValue::Local(alias.clone()), vec![
                    method_call(global("workspace"), "GetChildren", vec![]),
                ]))],
                Block(vec![use_local(&key), use_local(&child), use_local(&outer_child)]),
            ))]),
            ..Function::default()
        };
        let mut block = Block(vec![
            declare(&outer_child, RValue::Index(Index::new(global("state"), string("child")))),
            declare(&alias, global("pairs")),
            declare(&callback, RValue::Closure(Closure {
                node_origin: Default::default(),
                function: ByAddress(Arc::new(Mutex::new(function))),
                upvalues: vec![Upvalue::Copy(alias), Upvalue::Ref(outer_child.clone())],
            })),
            use_local(&callback),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&outer_child), "child");
        assert_eq!(name_of(&child), "child2");
        assert!(block.to_string().contains("print(child)"));
    }

    #[test]
    fn irregular_plural_names_roundtrip_without_guessing_ambiguous_words() {
        for &(plural, singular) in super::IRREGULAR_PLURALS {
            assert_eq!(super::singularize(plural).as_deref(), Some(singular));
            assert_eq!(super::singularize(&plural.to_ascii_uppercase()).as_deref(), Some(singular));
            assert_eq!(super::pluralize(singular).as_deref(), Some(plural));
            assert_eq!(super::pluralize(plural).as_deref(), Some(plural));
        }
        for word in ["axes", "bases", "status", "species", "series", "data", "đứa trẻ"] {
            assert_eq!(super::singularize(word), None, "{word}");
        }
    }

    #[test]
    fn element_names_of_collections() {
        for (collection, element) in [("parts", "part"), ("modulesByName", "module"), ("zoneIdToZoneObj", "zoneObj"),
            ("pointList", "point"), ("partsList", "part"), ("questArray", "quest"), ("dtorMap", "dtor"), ("CHANNEL_NAMES", "channelName")]
        {
            assert_eq!(super::element_name(collection).as_deref(), Some(element), "{collection}");
        }
        for collection in ["list", "historyToKeep", "standBy", "Map", "status"] {
            assert_eq!(super::element_name(collection), None, "{collection}");
        }
        assert!(super::bare_collection("list2") && !super::bare_collection("lists"));
    }

    /// A config/props table that merely holds ONE nested element among scalar
    /// fields (no loop) must NOT be mislabeled `children`.
    #[test]
    fn children_refused_for_single_inline_element() {
        let t = RcLocal::default();
        let mut block = Block(vec![
            declare(&t, RValue::Table(Table::default())),
            keyed_assign(&t, string("Padding"), number(8.0)),
            keyed_assign(
                &t,
                string("Icon"),
                create_element(vec![string("ImageLabel"), RValue::Table(Table::default())]),
            ),
            ret(vec![RValue::Local(t.clone())]),
        ]);
        name_locals(&mut block, true);
        assert_ne!(name_of(&t), "children");
    }

    /// `table.insert(children, createElement(...))` in a loop is an array-style
    /// children map -> `children` (not `result`).
    #[test]
    fn children_from_table_insert_create_element_in_loop() {
        let children = RcLocal::default();
        let (k, v, list) = (RcLocal::default(), RcLocal::default(), RcLocal::default());
        let insert = Statement::Call(Call::new(
            RValue::Index(Index::new(global("table"), string("insert"))),
            vec![
                RValue::Local(children.clone()),
                create_element(vec![string("TextLabel"), RValue::Table(Table::default())]),
            ],
        ));
        let generic_for = GenericFor::new(
            vec![k.clone(), v.clone()],
            vec![RValue::Call(Call::new(
                global("pairs"),
                vec![RValue::Local(list.clone())],
            ))],
            Block(vec![insert]),
        );
        let mut block = Block(vec![
            declare(&children, RValue::Table(Table::default())),
            Statement::GenericFor(generic_for),
            ret(vec![RValue::Local(children.clone())]),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&children), "children");
    }

    /// A `setX` field also names a stored closure (the `set` branch of the
    /// callback key check).
    #[test]
    fn callback_named_from_setter_field() {
        let setter = RcLocal::default();
        let handlers = RcLocal::default();
        let table = Table::new(vec![(
            Some(string("setVisible")),
            RValue::Local(setter.clone()),
        )]);
        let mut block = Block(vec![
            declare(&setter, closure_of(Function::default())),
            declare(&handlers, RValue::Table(table)),
            use_local(&handlers),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&setter), "setVisible");
    }

    // `receiver and receiver:FindFirstChild("Child")` — the nil-guarded lookup.
    fn guarded_find(receiver: RValue, child: &str) -> RValue {
        RValue::Binary(Binary::new(
            receiver.clone(),
            RValue::MethodCall(MethodCall::new(
                receiver,
                "FindFirstChild".to_string(),
                vec![string(child)],
            )),
            BinaryOperation::And,
        ))
    }

    fn find_first_child(receiver: RValue, child: &str) -> RValue {
        RValue::MethodCall(MethodCall::new(
            receiver,
            "FindFirstChild".to_string(),
            vec![string(child)],
        ))
    }

    /// Problem 1: `local character = localPlayer.Character or
    /// localPlayer.CharacterAdded:Wait()`. The `or`'s LEFT (primary) operand is a
    /// field read, so the local is named after that field; the method-call
    /// fallback on the right is not consulted.
    #[test]
    fn or_primary_field_names_local() {
        let local_player = named_local("localPlayer");
        let character = RcLocal::default();
        let value = RValue::Binary(Binary::new(
            RValue::Index(Index::new(
                RValue::Local(local_player.clone()),
                string("Character"),
            )),
            RValue::MethodCall(MethodCall::new(
                RValue::Index(Index::new(
                    RValue::Local(local_player.clone()),
                    string("CharacterAdded"),
                )),
                "Wait".to_string(),
                vec![],
            )),
            BinaryOperation::Or,
        ));
        let mut block = Block(vec![
            declare(&character, value),
            use_local(&character),
            use_local(&local_player),
        ]);

        name_locals(&mut block, true);
        assert_eq!(name_of(&character), "character");
    }

    /// An `and`-guard whose RIGHT (guarded) operand is a plain field read is now
    /// named after that field: `local parent = inst and inst.Parent` -> `parent`.
    #[test]
    fn and_guard_field_rhs_names_local() {
        let inst = named_local("inst");
        let parent = RcLocal::default();
        let value = RValue::Binary(Binary::new(
            RValue::Local(inst.clone()),
            RValue::Index(Index::new(RValue::Local(inst.clone()), string("Parent"))),
            BinaryOperation::And,
        ));
        let mut block = Block(vec![
            declare(&parent, value),
            use_local(&parent),
            use_local(&inst),
        ]);

        name_locals(&mut block, true);
        assert_eq!(name_of(&parent), "parent");
    }

    /// Regression anchor: the nil-guarded *method-call* lookup is unchanged by the
    /// generalized binary hint — `inst and inst:FindFirstChild("Humanoid")` still
    /// names `humanoid` (And -> right MethodCall -> method_call_hint).
    #[test]
    fn and_guard_method_lookup_still_named() {
        let inst = named_local("inst");
        let humanoid = RcLocal::default();
        let mut block = Block(vec![
            declare(
                &humanoid,
                guarded_find(RValue::Local(inst.clone()), "Humanoid"),
            ),
            use_local(&humanoid),
            use_local(&inst),
        ]);

        name_locals(&mut block, true);
        assert_eq!(name_of(&humanoid), "humanoid");
    }

    /// A left-associated `or` chain names after the LEFTMOST primary:
    /// `local first = a.First or b or c` -> `first` (Or -> left -> Or -> left ->
    /// Index). Exercises the recursive descent through nested `Or`.
    #[test]
    fn or_left_associated_chain_names_leftmost() {
        let first = RcLocal::default();
        let inner = RValue::Binary(Binary::new(
            RValue::Index(Index::new(global("a"), string("First"))),
            global("b"),
            BinaryOperation::Or,
        ));
        let value = RValue::Binary(Binary::new(inner, global("c"), BinaryOperation::Or));
        let mut block = Block(vec![declare(&first, value), use_local(&first)]);

        name_locals(&mut block, true);
        assert_eq!(name_of(&first), "first");
    }

    /// A binary whose chosen operand carries no name (`alpha and beta`, both bare
    /// locals) leaves the local at its default generated name — the soundness
    /// boundary: we never invent a name from an unnameable operand.
    #[test]
    fn binary_with_unnameable_operands_stays_default() {
        let alpha = named_local("alpha");
        let beta = named_local("beta");
        let result = RcLocal::default();
        let value = RValue::Binary(Binary::new(
            RValue::Local(alpha.clone()),
            RValue::Local(beta.clone()),
            BinaryOperation::And,
        ));
        let mut block = Block(vec![
            declare(&result, value),
            use_local(&result),
            use_local(&alpha),
            use_local(&beta),
        ]);

        name_locals(&mut block, true);
        assert_eq!(name_of(&result), "v");
    }

    /// The flagship case (ClientPerformanceDebug): guarded lookups are named after
    /// the looked-up child, and the two colliding generic `Client` children are
    /// parent-qualified instead of becoming `client`/`client2`.
    #[test]
    fn guarded_lookup_names_and_qualifies_generic_children() {
        let world = RcLocal::default();
        let seeds = RcLocal::default();
        let pots = RcLocal::default();
        let seeds_client = RcLocal::default();
        let pots_client = RcLocal::default();

        let mut block = Block(vec![
            declare(&world, find_first_child(global("workspace"), "World")),
            use_local(&world),
            declare(
                &seeds,
                guarded_find(RValue::Local(world.clone()), "PlantedSeeds"),
            ),
            use_local(&seeds),
            declare(
                &pots,
                guarded_find(RValue::Local(world.clone()), "PlacedPots"),
            ),
            use_local(&pots),
            declare(
                &seeds_client,
                guarded_find(RValue::Local(seeds.clone()), "Client"),
            ),
            use_local(&seeds_client),
            declare(
                &pots_client,
                guarded_find(RValue::Local(pots.clone()), "Client"),
            ),
            use_local(&pots_client),
        ]);

        name_locals(&mut block, true);

        // A chunk-root child of a handle keeps its source spelling.
        assert_eq!(name_of(&world), "World");
        assert_eq!(name_of(&seeds), "plantedSeeds");
        assert_eq!(name_of(&pots), "placedPots");
        assert_eq!(name_of(&seeds_client), "plantedSeedsClient");
        assert_eq!(name_of(&pots_client), "placedPotsClient");
    }

    /// The guarded-lookup hint (60) beats the GetDescendants->folder hint (55), so
    /// a lookup result that is later iterated still takes the lookup name.
    #[test]
    fn guarded_lookup_beats_get_descendants() {
        let world = RcLocal::default();
        let seeds = RcLocal::default();
        let index = RcLocal::default();
        let descendant = RcLocal::default();

        let loop_for = GenericFor::new(
            vec![index.clone(), descendant.clone()],
            vec![RValue::MethodCall(MethodCall::new(
                RValue::Local(seeds.clone()),
                "GetDescendants".to_string(),
                vec![],
            ))],
            Block(vec![use_local(&descendant)]),
        );

        let mut block = Block(vec![
            declare(&world, find_first_child(global("workspace"), "World")),
            use_local(&world),
            declare(
                &seeds,
                guarded_find(RValue::Local(world.clone()), "PlantedSeeds"),
            ),
            Statement::GenericFor(loop_for),
        ]);

        name_locals(&mut block, true);
        assert_eq!(name_of(&seeds), "plantedSeeds");
    }

    /// A `... or default` tail is stripped: the local is named after the guarded
    /// lookup, never after the fallback.
    #[test]
    fn guarded_lookup_strips_or_default_tail() {
        let world = RcLocal::default();
        let visual = RcLocal::default();

        let guard = guarded_find(RValue::Local(world.clone()), "Visual");
        let with_default =
            RValue::Binary(Binary::new(guard, global("workspace"), BinaryOperation::Or));

        let mut block = Block(vec![
            declare(&world, find_first_child(global("workspace"), "World")),
            use_local(&world),
            declare(&visual, with_default),
            use_local(&visual),
        ]);

        name_locals(&mut block, true);
        assert_eq!(name_of(&visual), "visual");
    }

    /// A dynamic (non-literal) lookup cannot recover a concrete child name, but
    /// the API contract still proves that the yielded value is a child.
    #[test]
    fn guarded_dynamic_lookup_uses_child_hypernym() {
        let key = named_local("key");
        let result = RcLocal::default();

        let dynamic = RValue::Binary(Binary::new(
            global("folder"),
            RValue::MethodCall(MethodCall::new(
                global("folder"),
                "FindFirstChild".to_string(),
                vec![RValue::Local(key.clone())],
            )),
            BinaryOperation::And,
        ));

        let mut block = Block(vec![declare(&result, dynamic), use_local(&result)]);

        name_locals(&mut block, true);
        assert_eq!(name_of(&result), "child");
    }

    #[test]
    fn dynamic_lookup_refuses_non_child_or_fallback() {
        let child_name = named_local("childName");
        let result = RcLocal::default();
        let lookup = RValue::MethodCall(MethodCall::new(
            global("workspace"),
            "FindFirstChild".to_string(),
            vec![RValue::Local(child_name)],
        ));
        let with_table_fallback =
            RValue::Binary(Binary::new(lookup, RValue::Table(Table::default()), BinaryOperation::Or));
        let mut block = Block(vec![declare(&result, with_table_fallback), use_local(&result)]);

        name_locals(&mut block, true);

        assert_eq!(name_of(&result), "v");
    }

    #[test]
    fn dynamic_lookup_allows_nil_or_fallback() {
        let child_name = named_local("childName");
        let result = RcLocal::default();
        let lookup = RValue::MethodCall(MethodCall::new(
            global("workspace"),
            "FindFirstChild".to_string(),
            vec![RValue::Local(child_name)],
        ));
        let with_nil_fallback = RValue::Binary(Binary::new(
            lookup,
            RValue::Literal(Literal::Nil),
            BinaryOperation::Or,
        ));
        let mut block = Block(vec![declare(&result, with_nil_fallback), use_local(&result)]);

        name_locals(&mut block, true);

        assert_eq!(name_of(&result), "child");
    }

    /// A specific (non-generic) child stays bare even when the receiver is named —
    /// only the generic-child set is parent-qualified.
    #[test]
    fn guarded_lookup_specific_child_not_qualified() {
        let character = named_local("character");
        let part = RcLocal::default();

        let mut block = Block(vec![
            declare(
                &part,
                guarded_find(RValue::Local(character.clone()), "HumanoidRootPart"),
            ),
            use_local(&part),
            use_local(&character),
        ]);

        name_locals(&mut block, true);
        assert_eq!(name_of(&part), "humanoidRootPart");
    }

    // `(primary) or fallback` — the `... or default` tail of a guarded lookup.
    fn or_fallback(primary: RValue) -> RValue {
        RValue::Binary(Binary::new(primary, boolean(false), BinaryOperation::Or))
    }

    /// A `... or default` tail must not defeat parent-qualification: the generic
    /// `Server` children still become `plantedSeedsServer`/`placedPotsServer`
    /// rather than colliding to `server`/`server2` (regression fixed after review).
    #[test]
    fn guarded_lookup_qualifies_through_or_default_tail() {
        let world = RcLocal::default();
        let seeds = RcLocal::default();
        let pots = RcLocal::default();
        let seeds_server = RcLocal::default();
        let pots_server = RcLocal::default();

        let mut block = Block(vec![
            declare(&world, find_first_child(global("workspace"), "World")),
            use_local(&world),
            declare(
                &seeds,
                guarded_find(RValue::Local(world.clone()), "PlantedSeeds"),
            ),
            use_local(&seeds),
            declare(
                &pots,
                guarded_find(RValue::Local(world.clone()), "PlacedPots"),
            ),
            use_local(&pots),
            declare(
                &seeds_server,
                or_fallback(guarded_find(RValue::Local(seeds.clone()), "Server")),
            ),
            use_local(&seeds_server),
            declare(
                &pots_server,
                or_fallback(guarded_find(RValue::Local(pots.clone()), "Server")),
            ),
            use_local(&pots_server),
        ]);

        name_locals(&mut block, true);
        assert_eq!(name_of(&seeds_server), "plantedSeedsServer");
        assert_eq!(name_of(&pots_server), "placedPotsServer");
    }

    /// A bare `X:FindFirstChild("Name") or fallback` (no leading `and` guard) is
    /// still named after the primary lookup, not left as `v`.
    #[test]
    fn bare_lookup_or_fallback_is_named() {
        let remotes = named_local("remotes");
        let beanstalk = RcLocal::default();

        let lookup_or = RValue::Binary(Binary::new(
            find_first_child(RValue::Local(remotes.clone()), "Beanstalk"),
            RValue::MethodCall(MethodCall::new(
                RValue::Local(remotes.clone()),
                "WaitForChild".to_string(),
                vec![string("Beanstalk")],
            )),
            BinaryOperation::Or,
        ));

        let mut block = Block(vec![
            declare(&beanstalk, lookup_or),
            use_local(&beanstalk),
            use_local(&remotes),
        ]);

        name_locals(&mut block, true);
        assert_eq!(name_of(&beanstalk), "beanstalk");
    }

    /// Qualification is skipped when the receiver name already ends with the child
    /// word, so `clientModel:FindFirstChildWhichIsA("Model")` reads as `model`,
    /// not the stuttering `clientModelModel`.
    #[test]
    fn guarded_lookup_avoids_stutter() {
        let client_model = named_local("clientModel");
        let model = RcLocal::default();

        let lookup = RValue::Binary(Binary::new(
            RValue::Local(client_model.clone()),
            RValue::MethodCall(MethodCall::new(
                RValue::Local(client_model.clone()),
                "FindFirstChildWhichIsA".to_string(),
                vec![string("Model")],
            )),
            BinaryOperation::And,
        ));

        let mut block = Block(vec![
            declare(&model, lookup),
            use_local(&model),
            use_local(&client_model),
        ]);

        name_locals(&mut block, true);
        assert_eq!(name_of(&model), "model");
    }

    // ---- §2.1 param name inference from usage ----

    fn declare_closure_fn(param_fn: Function) -> (RcLocal, Statement) {
        let f = RcLocal::default();
        (f.clone(), declare(&f, closure_of(param_fn)))
    }

    /// A param `typeof`-guarded as a string reads as `value` (ground truth:
    /// ChatTipsClient `trimString(value)`), and a `~=` guard counts the same way.
    #[test]
    fn typeof_string_guard_names_param_value() {
        let p = RcLocal::default();
        let guard = RValue::Binary(Binary::new(
            RValue::Call(Call::new(global("typeof"), vec![RValue::Local(p.clone())])),
            string("string"),
            BinaryOperation::NotEqual,
        ));
        let mut function = Function::default();
        function.parameters = vec![p.clone()];
        function.body = Block(vec![
            If::new(guard, Block(vec![ret(vec![])]), Block::default()).into(),
            use_local(&p),
        ]);
        let (f, decl) = declare_closure_fn(function);
        let mut block = Block(vec![decl, use_local(&f)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&p), "value");
    }

    /// A param checked against different types gets a neutral value role.
    #[test]
    fn typeof_conflict_uses_neutral_param_name() {
        let p = RcLocal::default();
        let guard = |ty: &str| {
            RValue::Binary(Binary::new(
                RValue::Call(Call::new(global("typeof"), vec![RValue::Local(p.clone())])),
                string(ty),
                BinaryOperation::Equal,
            ))
        };
        let mut function = Function::default();
        function.parameters = vec![p.clone()];
        function.body = Block(vec![
            If::new(
                guard("string"),
                Block(vec![use_local(&p)]),
                Block::default(),
            )
            .into(),
            If::new(
                guard("number"),
                Block(vec![use_local(&p)]),
                Block::default(),
            )
            .into(),
        ]);
        let (f, decl) = declare_closure_fn(function);
        let mut block = Block(vec![decl, use_local(&f)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&p), "value");
    }

    /// A param used as the receiver of an instance method reads as `instance`.
    #[test]
    fn instance_method_receiver_names_param_instance() {
        let p = RcLocal::default();
        let mut function = Function::default();
        function.parameters = vec![p.clone()];
        function.body = Block(vec![Statement::Call(Call::new(
            global("print"),
            vec![RValue::MethodCall(MethodCall::new(
                RValue::Local(p.clone()),
                "GetChildren".to_string(),
                vec![],
            ))],
        ))]);
        let (f, decl) = declare_closure_fn(function);
        let mut block = Block(vec![decl, use_local(&f)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&p), "instance");
    }

    /// `:IsA("Class")` (score 55) beats the generic instance-shape hint (42).
    #[test]
    fn isa_class_beats_instance_shape() {
        let p = RcLocal::default();
        let isa = RValue::MethodCall(MethodCall::new(
            RValue::Local(p.clone()),
            "IsA".to_string(),
            vec![string("BasePart")],
        ));
        let get = RValue::MethodCall(MethodCall::new(
            RValue::Local(p.clone()),
            "GetChildren".to_string(),
            vec![],
        ));
        let mut function = Function::default();
        function.parameters = vec![p.clone()];
        function.body = Block(vec![
            If::new(isa, Block(vec![use_local(&p)]), Block::default()).into(),
            Statement::Call(Call::new(global("print"), vec![get])),
        ]);
        let (f, decl) = declare_closure_fn(function);
        let mut block = Block(vec![decl, use_local(&f)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&p), "part");
    }

    /// `.UserId` alone can describe a plain data record, so it must not invent
    /// the semantically stronger `player` name.
    #[test]
    fn user_id_field_alone_does_not_name_player() {
        let p = RcLocal::default();
        let mut function = Function::default();
        function.parameters = vec![p.clone()];
        function.body = Block(vec![Statement::Call(Call::new(
            global("print"),
            vec![field(&p, "UserId")],
        ))]);
        let (f, decl) = declare_closure_fn(function);
        let mut block = Block(vec![decl, use_local(&f)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&p), "p");
    }

    /// `.Character` is a Player-specific field and remains a strong signal.
    #[test]
    fn character_field_names_param_player() {
        let p = RcLocal::default();
        name_param_fn(
            vec![p.clone()],
            vec![Statement::Call(Call::new(
                global("print"),
                vec![field(&p, "Character")],
            ))],
        );
        assert_eq!(name_of(&p), "player");
    }

    #[test]
    fn table_state_operations_do_not_claim_sequence_roles() {
        for member in ["clear", "freeze", "isfrozen", "sort"] {
            let param = RcLocal::default();
            let callee = RValue::Index(Index::new(global("table"), string(member)));
            name_param_fn(
                vec![param.clone()],
                vec![Statement::Call(Call::new(callee, vec![param.clone().into()]))],
            );
            assert_eq!(name_of(&param) == "list", member == "sort", "{member}");
        }
    }

    #[test]
    fn standard_library_slots_name_parameters() {
        let value = RcLocal::default();
        let min = RcLocal::default();
        let max = RcLocal::default();
        let duration = RcLocal::default();
        let clamp = RValue::Index(Index::new(global("math"), string("clamp")));
        let wait = RValue::Index(Index::new(global("task"), string("wait")));
        name_param_fn(
            vec![value.clone(), min.clone(), max.clone(), duration.clone()],
            vec![
                Statement::Call(Call::new(
                    clamp,
                    vec![
                        RValue::Local(value.clone()),
                        RValue::Local(min.clone()),
                        RValue::Local(max.clone()),
                    ],
                )),
                Statement::Call(Call::new(wait, vec![RValue::Local(duration.clone())])),
            ],
        );
        assert_eq!(name_of(&value), "value");
        assert_eq!(name_of(&min), "min");
        assert_eq!(name_of(&max), "max");
        assert_eq!(name_of(&duration), "duration");
    }

    #[test]
    fn unanimous_call_sites_name_local_function_parameter() {
        let parameter = RcLocal::default();
        let mut function = Function::default();
        function.parameters = vec![parameter.clone()];
        function.body = Block(vec![use_local(&parameter)]);
        let binder = RcLocal::default();
        let call = |owner: &str, key: &str| {
            Statement::Call(Call::new(
                RValue::Local(binder.clone()),
                vec![RValue::Index(Index::new(global(owner), string(key)))],
            ))
        };
        let mut block = Block(vec![
            declare(&binder, closure_of(function)),
            call("record", "PetData"),
            call("cache", "PetData"),
        ]);

        name_locals(&mut block, true);

        assert_eq!(name_of(&parameter), "petData");
    }

    /// A rebuilt call never outvotes the calls written in the source; it
    /// names a parameter only for a helper that has none, and then its
    /// literal or left-out arguments (folded into the copy) are no evidence.
    #[test]
    fn rebuilt_call_sites_do_not_veto_a_parameter_name() {
        let run = |calls: &dyn Fn(&RcLocal) -> Vec<Statement>| {
            let parameter = RcLocal::default();
            let mut function = Function::default();
            function.parameters = vec![parameter.clone()];
            function.body = Block(vec![use_local(&parameter)]);
            let binder = RcLocal::default();
            let mut block = Block(vec![declare(&binder, closure_of(function))]);
            block.0.extend(calls(&binder));
            name_locals(&mut block, true);
            name_of(&parameter)
        };
        let call = |binder: &RcLocal, arguments: Vec<RValue>, rebuilt: bool| {
            let mut call = Call::new(RValue::Local(binder.clone()), arguments);
            if rebuilt {
                call = call.reconstructed(crate::call_origins::Kind::StatementDeinline);
            }
            Statement::Call(call)
        };
        let pet = || RValue::Index(Index::new(global("record"), string("PetData")));
        let other = || RValue::Index(Index::new(global("record"), string("Other")));
        // A literal in a source call still says the parameter takes values
        // without that name.
        assert_eq!(run(&|f| vec![call(f, vec![pet()], false), call(f, vec![number(1.0)], false)]), "p");
        assert_eq!(run(&|f| vec![call(f, vec![pet()], false), call(f, vec![other()], true)]), "petData");
        assert_eq!(run(&|f| vec![call(f, vec![pet()], true), call(f, vec![RValue::Literal(Literal::Boolean(false))], true)]), "petData");
        // Source calls that disagree still leave it unnamed.
        assert_eq!(run(&|f| vec![call(f, vec![pet()], false), call(f, vec![other()], false)]), "p");
    }

    #[test]
    fn a_constructor_argument_does_not_rename_a_typed_parameter() {
        // `local function move(point: Vector2) ... end; move(Vector2.new(1, 2))`
        let parameter = RcLocal::default();
        let mut function = Function::default();
        function.parameters = vec![parameter.clone()];
        function.parameter_name_hints = vec![Some("point".to_string())];
        function.body = Block(vec![use_local(&parameter)]);
        let binder = RcLocal::default();
        let vector = Call::new(RValue::Index(Index::new(global("Vector2"), string("new"))), vec![number(1.0), number(2.0)]);
        let mut block = Block(vec![
            declare(&binder, closure_of(function)),
            Statement::Call(Call::new(RValue::Local(binder), vec![RValue::Call(vector)])),
        ]);

        name_locals(&mut block, true);

        assert_eq!(name_of(&parameter), "point");
    }

    #[test]
    fn a_parameter_passed_to_a_helper_takes_the_helper_parameter_name() {
        // `local function texProp(decal) return decal:IsA("Decal") end`
        // `local function run(p) texProp(p) end`: what `run` passes straight on
        // is what `texProp` takes, whether the call was rebuilt or written.
        for rebuilt in [true, false] {
            let helper_parameter = RcLocal::default();
            let mut helper = Function::default();
            helper.parameters = vec![helper_parameter.clone()];
            helper.body = Block(vec![ret(vec![method_call(RValue::Local(helper_parameter), "IsA", vec![string("Decal")])])]);
            let (texture, run, parameter) = (RcLocal::default(), RcLocal::default(), RcLocal::default());
            let mut call = Call::new(RValue::Local(texture.clone()), vec![RValue::Local(parameter.clone())]);
            if rebuilt {
                call = call.reconstructed(crate::call_origins::Kind::StatementDeinline);
            }
            let mut caller = Function::default();
            caller.parameters = vec![parameter.clone()];
            caller.body = Block(vec![Statement::Call(call)]);
            let mut block = Block(vec![
                declare(&texture, closure_of(helper)),
                declare(&run, closure_of(caller)),
                use_local(&run),
            ]);

            name_locals(&mut block, true);

            assert_eq!(name_of(&parameter), "decal");
        }
    }

    /// `scope:Computed(function(use, scope) local size = use(props.Size) ... end)`
    #[test]
    fn fusion_builders_name_use_scope_and_state_reads() {
        let (scope, props) = (RcLocal::default(), RcLocal::default());
        let (use_, inner_scope, size) = (RcLocal::default(), RcLocal::default(), RcLocal::default());
        let mut computed = Function::default();
        computed.parameters = vec![use_.clone(), inner_scope.clone()];
        computed.body = Block(vec![
            declare(&size, call(RValue::Local(use_.clone()), vec![field(&props, "Size")])),
            use_local(&inner_scope),
            ret(vec![RValue::Local(size.clone())]),
        ]);
        let (key, value, for_use) = (RcLocal::default(), RcLocal::default(), RcLocal::default());
        let mut pairs = Function::default();
        pairs.parameters = vec![for_use.clone(), RcLocal::default(), key.clone(), value.clone()];
        pairs.body = Block(vec![
            Statement::Call(Call::new(RValue::Local(for_use.clone()), vec![RValue::Local(key.clone())])),
            use_local(&value),
        ]);
        let mut block = Block(vec![
            declare(&props, RValue::Table(crate::Table::new(vec![]))),
            Statement::MethodCall(MethodCall::new(RValue::Local(scope.clone()), "Computed".into(), vec![closure_of(computed)])),
            Statement::MethodCall(MethodCall::new(RValue::Local(scope), "ForPairs".into(), vec![RValue::Local(props), closure_of(pairs)])),
        ]);

        name_locals(&mut block, true);

        assert_eq!((name_of(&use_), name_of(&inner_scope), name_of(&size)), ("use".into(), "scope".into(), "size".into()));
        assert_eq!((name_of(&for_use), name_of(&key), name_of(&value)), ("use".into(), "key".into(), "value".into()));
    }

    /// A value read from a named state reads as that state's current value;
    /// a `...State` suffix names the value itself, a generic state nothing.
    #[test]
    fn a_state_read_names_the_states_current_value() {
        let named = |name: &str| RcLocal::new(crate::Local::new(Some(name.to_string())));
        let use_ = named("use");
        let (scale, text_state, value) = (named("deviceScale"), named("textState"), named("value"));
        let reads: Vec<RcLocal> = (0..3).map(|_| RcLocal::default()).collect();
        let mut block = Block(vec![
            declare(&reads[0], call(RValue::Local(use_.clone()), vec![RValue::Local(scale)])),
            declare(&reads[1], call(RValue::Local(use_.clone()), vec![RValue::Local(text_state)])),
            declare(&reads[2], call(RValue::Local(use_), vec![RValue::Local(value)])),
        ]);
        block.0.extend(reads.iter().map(use_local));

        name_locals(&mut block, true);

        assert_eq!(name_of(&reads[0]), "currentDeviceScale");
        assert_eq!(name_of(&reads[1]), "text");
        assert!(name_of(&reads[2]).starts_with('v'), "{}", name_of(&reads[2]));
    }

    /// A first parameter that is indexed is no `use`.
    #[test]
    fn fusion_builder_refuses_an_indexed_first_parameter() {
        let p = RcLocal::default();
        let mut computed = Function::default();
        computed.parameters = vec![p.clone()];
        computed.body = Block(vec![ret(vec![field(&p, "Value")])]);
        let mut block = Block(vec![Statement::MethodCall(MethodCall::new(
            global("scope"),
            "Computed".into(),
            vec![closure_of(computed)],
        ))]);

        name_locals(&mut block, true);

        assert_ne!(name_of(&p), "use");
    }

    #[test]
    fn disagreeing_call_sites_do_not_name_parameter() {
        let parameter = RcLocal::default();
        let mut function = Function::default();
        function.parameters = vec![parameter.clone()];
        function.body = Block(vec![use_local(&parameter)]);
        let binder = RcLocal::default();
        let mut block = Block(vec![
            declare(&binder, closure_of(function)),
            Statement::Call(Call::new(
                RValue::Local(binder.clone()),
                vec![RValue::Index(Index::new(
                    global("record"),
                    string("PetData"),
                ))],
            )),
            Statement::Call(Call::new(
                RValue::Local(binder),
                vec![RValue::Index(Index::new(
                    global("record"),
                    string("Config"),
                ))],
            )),
        ]);

        name_locals(&mut block, true);

        assert_eq!(name_of(&parameter), "p");
    }

    /// `local function copy(petData) ... copy(petData.child) end;
    /// copy(record.PetData)`: the function's own call passes a value of its
    /// own making, and vetoes no name another call gives.
    #[test]
    fn recursive_calls_do_not_veto_a_parameter_name() {
        let parameter = RcLocal::default();
        let child = RcLocal::default();
        let binder = RcLocal::default();
        let mut function = Function::default();
        function.parameters = vec![parameter.clone()];
        function.body = Block(vec![
            use_local(&parameter),
            declare(&child, RValue::Index(Index::new(RValue::Local(parameter.clone()), string("child")))),
            Statement::Call(Call::new(RValue::Local(binder.clone()), vec![RValue::Local(child.clone())])),
        ]);
        let mut block = Block(vec![
            declare(&binder, closure_of(function)),
            Statement::Call(Call::new(
                RValue::Local(binder.clone()),
                vec![RValue::Index(Index::new(global("record"), string("PetData")))],
            )),
        ]);

        name_locals(&mut block, true);

        assert_eq!(name_of(&parameter), "petData");
    }

    /// With no other call, the function's own calls still name a parameter
    /// (`render(scope, Utils.merge(...))` inside `render`).
    #[test]
    fn recursive_calls_name_a_parameter_no_other_call_names() {
        let parameter = RcLocal::default();
        let binder = RcLocal::default();
        let mut function = Function::default();
        function.parameters = vec![parameter.clone()];
        function.body = Block(vec![
            use_local(&parameter),
            Statement::Call(Call::new(
                RValue::Local(binder.clone()),
                vec![RValue::Index(Index::new(global("record"), string("PetData")))],
            )),
        ]);
        let mut block = Block(vec![declare(&binder, closure_of(function))]);

        name_locals(&mut block, true);

        assert_eq!(name_of(&parameter), "petData");
    }

    #[test]
    fn reassigned_function_binder_disables_callsite_consensus() {
        let parameter = RcLocal::default();
        let mut function = Function::default();
        function.parameters = vec![parameter.clone()];
        function.body = Block(vec![use_local(&parameter)]);
        let binder = RcLocal::default();
        let mut block = Block(vec![
            declare(&binder, closure_of(function)),
            Statement::Assign(Assign::new(
                vec![LValue::Local(binder.clone())],
                vec![global("other")],
            )),
            Statement::Call(Call::new(
                RValue::Local(binder),
                vec![RValue::Index(Index::new(
                    global("record"),
                    string("PetData"),
                ))],
            )),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&parameter), "p");
    }

    /// A bare `RunService.Heartbeat:Connect(function(p) ...)` names `p` -> `dt`.
    #[test]
    fn heartbeat_callback_param_named_dt() {
        let p = RcLocal::default();
        let mut function = Function::default();
        function.parameters = vec![p.clone()];
        function.body = Block(vec![use_local(&p)]);
        let connect = Statement::MethodCall(MethodCall::new(
            RValue::Index(Index::new(global("RunService"), string("Heartbeat"))),
            "Connect".to_string(),
            vec![closure_of(function)],
        ));
        let mut block = Block(vec![connect]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&p), "dt");
    }

    #[test]
    fn event_parameter_role_beats_its_store_destination() {
        for (event, expected) in [
            ("CharacterAdded", &["character"][..]), ("PlayerAdded", &["player"][..]),
            ("Triggered", &["player"][..]), ("PromptTriggered", &["prompt", "player"][..]),
        ] {
            let parameters: Vec<_> = expected.iter().map(|_| RcLocal::default()).collect();
            let mut function = Function::default();
            function.parameters = parameters.clone();
            function.body = Block(parameters.iter().map(|parameter| Assign::new(
                vec![Index::new(global("part"), string("Parent")).into()],
                vec![RValue::Local(parameter.clone())],
            ).into()).collect());
            let mut block = Block(vec![MethodCall::new(
                Index::new(global("signalOwner"), string(event)).into(),
                "Connect".into(), vec![closure_of(function)],
            ).into()]);
            name_locals(&mut block, true);
            for (parameter, expected) in parameters.iter().zip(expected) {
                assert_eq!(name_of(parameter), *expected, "{event}");
                assert_eq!(parameter.0.lock().4.name_tier, crate::NameTier::Evidence);
            }
        }
    }

    #[test]
    fn vector_dimension_is_not_a_collision_counter() {
        let a = RcLocal::default();
        let b = RcLocal::default();
        let c = RcLocal::default();
        let mut block = Block(vec![
            declare(&a, lib_call("Vector3", "new", vec![])),
            declare(&b, lib_call("Vector2", "new", vec![])),
            declare(&c, lib_call("Vector3", "new", vec![])),
            use_local(&a), use_local(&b), use_local(&c),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&a), "vector3");
        assert_eq!(name_of(&b), "vector2");
        assert_eq!(name_of(&c), "vector3_2");
    }

    /// An assigned `InputBegan:Connect(function(p, p2) ...)` names the params from
    /// the signature: `input`, `gameProcessed`.
    #[test]
    fn input_began_callback_params_named() {
        let p = RcLocal::default();
        let p2 = RcLocal::default();
        let mut function = Function::default();
        function.parameters = vec![p.clone(), p2.clone()];
        function.body = Block(vec![use_local(&p), use_local(&p2)]);
        let conn = RcLocal::default();
        let connect = RValue::MethodCall(MethodCall::new(
            RValue::Index(Index::new(global("UserInputService"), string("InputBegan"))),
            "Connect".to_string(),
            vec![closure_of(function)],
        ));
        let mut block = Block(vec![declare(&conn, connect), use_local(&conn)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&p), "input");
        assert_eq!(name_of(&p2), "gameProcessed");
    }

    /// A `table.sort` comparator's two params read as `a`/`b`.
    #[test]
    fn table_sort_comparator_params_named_a_b() {
        let a = RcLocal::default();
        let b = RcLocal::default();
        let mut function = Function::default();
        function.parameters = vec![a.clone(), b.clone()];
        function.body = Block(vec![ret(vec![RValue::Binary(Binary::new(
            RValue::Local(a.clone()),
            RValue::Local(b.clone()),
            BinaryOperation::LessThan,
        ))])]);
        let sort = Statement::Call(Call::new(
            RValue::Index(Index::new(global("table"), string("sort"))),
            vec![global("items"), closure_of(function)],
        ));
        let mut block = Block(vec![sort]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&a), "a");
        assert_eq!(name_of(&b), "b");
    }

    /// A non-event method receiver (`Changed` is overloaded -> not in the dict)
    /// does NOT get a fabricated callback-param name.
    #[test]
    fn unknown_event_does_not_name_callback_param() {
        let p = RcLocal::default();
        let mut function = Function::default();
        function.parameters = vec![p.clone()];
        function.body = Block(vec![use_local(&p)]);
        let connect = Statement::MethodCall(MethodCall::new(
            RValue::Index(Index::new(global("part"), string("Changed"))),
            "Connect".to_string(),
            vec![closure_of(function)],
        ));
        let mut block = Block(vec![connect]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&p), "p");
    }

    // A `typeof(p)`-guarded param. Helper builds `local function f(p) if
    // typeof(p) == ty then use(p) end use(p) end`.
    fn typeof_guarded_param(ty: &str) -> (RcLocal, Block) {
        let p = RcLocal::default();
        let guard = RValue::Binary(Binary::new(
            RValue::Call(Call::new(global("typeof"), vec![RValue::Local(p.clone())])),
            string(ty),
            BinaryOperation::Equal,
        ));
        let mut function = Function::default();
        function.parameters = vec![p.clone()];
        function.body = Block(vec![
            If::new(guard, Block(vec![use_local(&p)]), Block::default()).into(),
            use_local(&p),
        ]);
        let (f, decl) = declare_closure_fn(function);
        (p, Block(vec![decl, use_local(&f)]))
    }

    /// `typeof(p) == "Instance"` reads as `instance`.
    #[test]
    fn typeof_instance_guard_names_param_instance() {
        let (p, mut block) = typeof_guarded_param("Instance");
        name_locals(&mut block, true);
        assert_eq!(name_of(&p), "instance");
    }

    /// `typeof(p) == "function"` reads as `callback`.
    #[test]
    fn typeof_function_guard_names_param_callback() {
        let (p, mut block) = typeof_guarded_param("function");
        name_locals(&mut block, true);
        assert_eq!(name_of(&p), "callback");
    }

    /// `RunService.Stepped:Connect(function(p, p2))` -> `time`, `dt` (two slots).
    #[test]
    fn stepped_callback_params_named_time_dt() {
        let p = RcLocal::default();
        let p2 = RcLocal::default();
        let mut function = Function::default();
        function.parameters = vec![p.clone(), p2.clone()];
        function.body = Block(vec![use_local(&p), use_local(&p2)]);
        let connect = Statement::MethodCall(MethodCall::new(
            RValue::Index(Index::new(global("RunService"), string("Stepped"))),
            "Connect".to_string(),
            vec![closure_of(function)],
        ));
        let mut block = Block(vec![connect]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&p), "time");
        assert_eq!(name_of(&p2), "dt");
    }

    /// `AncestryChanged:Connect(function(p, p2))` keeps slot 0 default (signature
    /// `None`) and names slot 1 `parent`.
    #[test]
    fn ancestry_changed_names_second_param_parent_only() {
        let p = RcLocal::default();
        let p2 = RcLocal::default();
        let mut function = Function::default();
        function.parameters = vec![p.clone(), p2.clone()];
        function.body = Block(vec![use_local(&p), use_local(&p2)]);
        let connect = Statement::MethodCall(MethodCall::new(
            RValue::Index(Index::new(global("part"), string("AncestryChanged"))),
            "Connect".to_string(),
            vec![closure_of(function)],
        ));
        let mut block = Block(vec![connect]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&p), "p");
        assert_eq!(name_of(&p2), "parent");
    }

    /// `:Once` and `:ConnectParallel` are recognised exactly like `:Connect`.
    #[test]
    fn heartbeat_once_and_connect_parallel_name_dt() {
        for method in ["Once", "ConnectParallel"] {
            let p = RcLocal::default();
            let mut function = Function::default();
            function.parameters = vec![p.clone()];
            function.body = Block(vec![use_local(&p)]);
            let connect = Statement::MethodCall(MethodCall::new(
                RValue::Index(Index::new(global("RunService"), string("Heartbeat"))),
                method.to_string(),
                vec![closure_of(function)],
            ));
            let mut block = Block(vec![connect]);
            name_locals(&mut block, true);
            assert_eq!(name_of(&p), "dt", "method {method}");
        }
    }

    /// `props` (50) wins over the instance-shape hint (42) for a component param
    /// that is both read as a record and used as an instance receiver.
    #[test]
    fn props_beats_instance_shape() {
        let p = RcLocal::default();
        let (a, b, c) = (RcLocal::default(), RcLocal::default(), RcLocal::default());
        let mut function = Function::default();
        function.parameters = vec![p.clone()];
        function.body = Block(vec![
            declare(&a, field(&p, "visible")),
            declare(&b, field(&p, "currentTabId")),
            declare(&c, field(&p, "onClose")),
            Statement::Call(Call::new(
                global("print"),
                vec![RValue::MethodCall(MethodCall::new(
                    RValue::Local(p.clone()),
                    "FindFirstChild".to_string(),
                    vec![string("X")],
                ))],
            )),
            ret(vec![create_element(vec![
                string("Frame"),
                RValue::Table(Table::default()),
            ])]),
        ]);
        let comp = RcLocal::default();
        let mut block = Block(vec![declare(&comp, closure_of(function)), use_local(&comp)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&p), "props");
    }

    /// A param used as an instance receiver but ALSO `typeof`-guarded as a scalar
    /// is a contradiction -> emit nothing -> stays `p`.
    #[test]
    fn instance_shape_with_typeof_scalar_stays_default() {
        let p = RcLocal::default();
        let guard = RValue::Binary(Binary::new(
            RValue::Call(Call::new(global("typeof"), vec![RValue::Local(p.clone())])),
            string("string"),
            BinaryOperation::Equal,
        ));
        let get_children = RValue::MethodCall(MethodCall::new(
            RValue::Local(p.clone()),
            "GetChildren".to_string(),
            vec![],
        ));
        let mut function = Function::default();
        function.parameters = vec![p.clone()];
        function.body = Block(vec![
            If::new(guard, Block(vec![use_local(&p)]), Block::default()).into(),
            Statement::Call(Call::new(global("print"), vec![get_children])),
        ]);
        let (f, decl) = declare_closure_fn(function);
        let mut block = Block(vec![decl, use_local(&f)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&p), "p");
    }

    fn predicate_call(callee: &str) -> RValue {
        RValue::Call(Call::new(global(callee), vec![global("x")]))
    }

    fn bool_compare(value: RValue, literal: RValue, op: BinaryOperation) -> RValue {
        RValue::Binary(Binary::new(value, literal, op))
    }

    fn index_of(base: &str, key: &str) -> RValue {
        RValue::Index(Index::new(global(base), string(key)))
    }

    #[test]
    fn predicate_is_prefix_names_subject() {
        let v = RcLocal::default();
        let mut block = Block(vec![
            declare(&v, predicate_call("isGraphicsDisabled")),
            use_local(&v),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "graphicsDisabled");
    }

    #[test]
    fn predicate_has_prefix_names_subject() {
        let v = RcLocal::default();
        let mut block = Block(vec![declare(&v, predicate_call("hasOwner")), use_local(&v)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "owner");
    }

    /// `is`/`has` with nothing after the verb is not a predicate -> default name.
    #[test]
    fn predicate_bare_verb_refused() {
        let v = RcLocal::default();
        let mut block = Block(vec![declare(&v, predicate_call("is")), use_local(&v)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "v");
    }

    /// `island` is `is` + lowercase -> not a predicate -> default name.
    #[test]
    fn predicate_lowercase_after_prefix_refused() {
        let v = RcLocal::default();
        let mut block = Block(vec![declare(&v, predicate_call("island")), use_local(&v)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "v");
    }

    /// `isEnd` strips to `End` -> `end`, a Lua keyword -> sanitize refuses -> default.
    #[test]
    fn predicate_keyword_stem_refused() {
        let v = RcLocal::default();
        let mut block = Block(vec![declare(&v, predicate_call("isEnd")), use_local(&v)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "v");
    }

    /// A non-predicate call whose callee is also not a factory/getter verb
    /// (`frobnicate`) is left alone by both Layer A (predicate) and the verb-call
    /// hint -> default name.
    #[test]
    fn predicate_non_predicate_call_refused() {
        let v = RcLocal::default();
        let mut block = Block(vec![
            declare(&v, predicate_call("frobnicate")),
            use_local(&v),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "v");
    }

    /// The callee is a recovered `local function isReady` reference; its name lives
    /// on the closure hint set earlier in the collect, so Layer A resolves it.
    #[test]
    fn predicate_local_function_callee_resolves() {
        let is_ready = RcLocal::default();
        let mut function = Function::default();
        function.name = Some("isReady".to_string());
        let v = RcLocal::default();
        let mut block = Block(vec![
            declare(&is_ready, closure_of(function)),
            declare(
                &v,
                RValue::Call(Call::new(
                    RValue::Local(is_ready.clone()),
                    vec![global("x")],
                )),
            ),
            use_local(&v),
            use_local(&is_ready),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "ready");
    }

    /// `local v1, v2 = canFn(...)` — Layer A only names the first lvalue (the extra
    /// return slot has no paired rvalue). Uses an `is` predicate to keep it firing.
    #[test]
    fn predicate_tuple_names_only_first() {
        let v1 = RcLocal::default();
        let v2 = RcLocal::default();
        let mut assign = Assign::new(
            vec![LValue::Local(v1.clone()), LValue::Local(v2.clone())],
            vec![predicate_call("isReady")],
        );
        assign.prefix = true;
        let mut block = Block(vec![assign.into(), use_local(&v1), use_local(&v2)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v1), "ready");
        assert_eq!(name_of(&v2), "v");
    }

    #[test]
    fn bool_field_eq_true_names_field() {
        let v = RcLocal::default();
        let cmp = bool_compare(
            index_of("obj", "Visible"),
            boolean(true),
            BinaryOperation::Equal,
        );
        let mut block = Block(vec![declare(&v, cmp), use_local(&v)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "visible");
    }

    // ---- Bucket A: factory/getter verb-strip call naming ----

    /// `local v = getOwnPlot()` -> `ownPlot`.
    #[test]
    fn verb_call_get_names_subject() {
        let v = RcLocal::default();
        let call = RValue::Call(Call::new(global("getOwnPlot"), vec![]));
        let mut block = Block(vec![declare(&v, call), use_local(&v)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "ownPlot");
    }

    /// `createButton(...)` -> `button`; `normalizeContentId(...)` -> `contentId`.
    #[test]
    fn verb_call_create_and_normalize() {
        let b = RcLocal::default();
        let c = RcLocal::default();
        let mut block = Block(vec![
            declare(&b, RValue::Call(Call::new(global("createButton"), vec![]))),
            declare(
                &c,
                RValue::Call(Call::new(global("normalizeContentId"), vec![global("x")])),
            ),
            use_local(&b),
            use_local(&c),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&b), "button");
        assert_eq!(name_of(&c), "contentId");
    }

    /// Compound factory verb: `getOrCreateWorkspaceFolder(...)` -> `workspaceFolder`,
    /// never the garbage `orCreateWorkspaceFolder` a naive `get`-only strip yields.
    /// The `FX` acronym stays one word: `getOrCreateFXPart` -> `fxPart`.
    #[test]
    fn verb_call_compound_getorcreate() {
        let folder = RcLocal::default();
        let fx = RcLocal::default();
        let mut block = Block(vec![
            declare(
                &folder,
                RValue::Call(Call::new(global("getOrCreateWorkspaceFolder"), vec![])),
            ),
            declare(
                &fx,
                RValue::Call(Call::new(global("getOrCreateFXPart"), vec![])),
            ),
            use_local(&folder),
            use_local(&fx),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&folder), "workspaceFolder");
        assert_eq!(name_of(&fx), "fxPart");
    }

    /// `summarize*` is excluded (deny-list): `summarizeStatus(...)` would name
    /// the result `status`, inverting a summary-of-status into a status. Stays `v`.
    #[test]
    fn verb_call_summarize_refused() {
        let v = RcLocal::default();
        let call = RValue::Call(Call::new(global("summarizeStatus"), vec![global("x")]));
        let mut block = Block(vec![declare(&v, call), use_local(&v)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "v");
    }

    // ---- Bucket B: TweenService:Create -> tween (receiver-gated) ----

    /// `local tween = TweenService:Create(...)` where TweenService is the
    /// GetService-preserved header local.
    #[test]
    fn tween_create_named_when_receiver_is_tween_service() {
        let svc = RcLocal::default();
        let v = RcLocal::default();
        let svc_value = RValue::MethodCall(MethodCall::new(
            global("game"),
            "GetService".to_string(),
            vec![string("TweenService")],
        ));
        let create = RValue::MethodCall(MethodCall::new(
            RValue::Local(svc.clone()),
            "Create".to_string(),
            vec![global("inst"), global("info")],
        ));
        let mut block = Block(vec![
            declare(&svc, svc_value),
            declare(&v, create),
            use_local(&v),
            use_local(&svc),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&svc), "TweenService");
        assert_eq!(name_of(&v), "tween");
    }

    /// A custom class constructor `SomeClass:Create()` is NOT a tween — receiver
    /// gate refuses, so the result keeps the default name.
    #[test]
    fn create_on_non_tween_service_refused() {
        let v = RcLocal::default();
        let create = RValue::MethodCall(MethodCall::new(
            global("EmiliaFBXTalkFX"),
            "Create".to_string(),
            vec![],
        ));
        let mut block = Block(vec![declare(&v, create), use_local(&v)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "v");
    }

    // ---- Bucket C: :Raycast -> raycastResult ----

    /// `local v = workspace:Raycast(...)` -> `raycastResult` (type-accurate for any
    /// receiver).
    #[test]
    fn raycast_names_raycast_result() {
        let v = RcLocal::default();
        let raycast = RValue::MethodCall(MethodCall::new(
            global("workspace"),
            "Raycast".to_string(),
            vec![global("origin"), global("dir")],
        ));
        let mut block = Block(vec![declare(&v, raycast), use_local(&v)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "raycastResult");
    }

    // ---- OOP class-table naming ----

    /// An `__index` assignment alone does not establish a class role.
    #[test]
    fn empty_table_with_only_index_signal_is_not_named_class() {
        let t = RcLocal::default();
        let index_assign: Statement = Assign::new(
            vec![LValue::Index(Index::new(
                RValue::Local(t.clone()),
                string("__index"),
            ))],
            vec![RValue::Local(t.clone())],
        )
        .into();
        let mut block = Block(vec![
            declare(&t, RValue::Table(Table::default())),
            index_assign,
            use_local(&t),
        ]);
        name_locals(&mut block, true);
        assert_ne!(name_of(&t), "class");
    }

    /// An empty table that is colon-invoked (`t:method()`) is a class even without
    /// `__index` (matches the `collision.client.luau` shape).
    #[test]
    fn empty_table_colon_called_named_class() {
        let t = RcLocal::default();
        let colon: Statement = Statement::MethodCall(MethodCall::new(
            RValue::Local(t.clone()),
            "DoThing".to_string(),
            vec![],
        ));
        let mut block = Block(vec![
            declare(&t, RValue::Table(Table::default())),
            colon,
            use_local(&t),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&t), "class");
    }

    /// A plain empty table with no class signal must NOT be named `class`.
    #[test]
    fn empty_table_without_signal_not_class() {
        let t = RcLocal::default();
        let field_assign: Statement = Assign::new(
            vec![LValue::Index(Index::new(
                RValue::Local(t.clone()),
                string("x"),
            ))],
            vec![number(1.0)],
        )
        .into();
        let mut block = Block(vec![
            declare(&t, RValue::Table(Table::default())),
            field_assign,
            use_local(&t),
        ]);
        name_locals(&mut block, true);
        assert_ne!(name_of(&t), "class");
    }

    /// A SINGLE-USE empty-table colon-call temp must NOT be named `class`: an empty
    /// `{}` is movable, so `inline_single_use_temps` would fold it; naming would
    /// suppress that inline (+lines). The reads==1/writes==1 guard refuses it even
    /// though the colon-call still flags it as a class signal.
    #[test]
    fn single_use_empty_table_colon_call_not_class() {
        let t = RcLocal::default();
        let colon: Statement = Statement::MethodCall(MethodCall::new(
            RValue::Local(t.clone()),
            "DoThing".to_string(),
            vec![],
        ));
        let mut block = Block(vec![declare(&t, RValue::Table(Table::default())), colon]);
        name_locals(&mut block, true);
        assert_ne!(name_of(&t), "class");
    }

    /// A field key whose stem is a keyword keeps its digit (`End1` -> `end1`,
    /// never `end`), and no hint may spell a keyword (Blox Fruits `Chain`).
    #[test]
    fn field_keys_never_name_a_keyword() {
        use super::param_name_from_field_key;
        assert_eq!(param_name_from_field_key("End1").as_deref(), Some("end1"));
        assert_eq!(param_name_from_field_key("Then2").as_deref(), Some("then2"));
        assert_eq!(param_name_from_field_key("Part0").as_deref(), Some("part"));
        assert_eq!(param_name_from_field_key("icon_0").as_deref(), Some("icon"));
        assert!(param_name_from_field_key("end").is_none());
    }

    /// A verb-strip whose remainder leads with a preposition/conjunction is refused
    /// (reads as a qualifier, worse than `vN`): `cloneFromNode` -> `FromNode` and
    /// `cloneAndPosition` -> `AndPosition` both stay `v`.
    #[test]
    fn verb_call_connective_remainder_refused() {
        let a = RcLocal::default();
        let b = RcLocal::default();
        let mut block = Block(vec![
            declare(
                &a,
                RValue::Call(Call::new(global("cloneFromNode"), vec![global("x")])),
            ),
            declare(
                &b,
                RValue::Call(Call::new(global("cloneAndPosition"), vec![global("x")])),
            ),
            use_local(&a),
            use_local(&b),
        ]);
        name_locals(&mut block, true);
        // Refused -> the misleading connective name is never emitted; both fall back
        // to the generic `vN` form.
        assert_ne!(name_of(&a), "fromNode");
        assert_ne!(name_of(&b), "andPosition");
        assert!(name_of(&a).starts_with('v'), "got {}", name_of(&a));
        assert!(name_of(&b).starts_with('v'), "got {}", name_of(&b));
    }

    /// A genuine noun that merely starts with a connective's letters is NOT refused
    /// (`getInventory` -> `Inventory` != `In`, `getOutput` -> `Output` != `Out`).
    #[test]
    fn verb_call_noun_resembling_connective_kept() {
        let inv = RcLocal::default();
        let out = RcLocal::default();
        let mut block = Block(vec![
            declare(
                &inv,
                RValue::Call(Call::new(global("getInventory"), vec![])),
            ),
            declare(&out, RValue::Call(Call::new(global("getOutput"), vec![]))),
            use_local(&inv),
            use_local(&out),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&inv), "inventory");
        assert_eq!(name_of(&out), "output");
    }

    /// A compound verb with no trailing noun (`getOrCreate`) is refused (would
    /// otherwise name the local after the bare factory verb `create`).
    #[test]
    fn verb_call_compound_without_noun_refused() {
        let v = RcLocal::default();
        let call = RValue::Call(Call::new(global("getOrCreate"), vec![]));
        let mut block = Block(vec![declare(&v, call), use_local(&v)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "v");
    }

    /// `X.Locked == false` is negated polarity (the value is true when Locked is
    /// FALSE), so naming it `locked` would mislead -> refused.
    #[test]
    fn bool_field_eq_false_refused() {
        let v = RcLocal::default();
        let cmp = bool_compare(
            index_of("obj", "Locked"),
            boolean(false),
            BinaryOperation::Equal,
        );
        let mut block = Block(vec![declare(&v, cmp), use_local(&v)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "v");
    }

    /// `X.Enabled ~= false` is positive polarity (true when Enabled is truthy — the
    /// default-true idiom), matching source (`UseFXTop ~= false` -> `useFXTop`).
    #[test]
    fn bool_field_neq_false_names_field() {
        let v = RcLocal::default();
        let cmp = bool_compare(
            index_of("obj", "Enabled"),
            boolean(false),
            BinaryOperation::NotEqual,
        );
        let mut block = Block(vec![declare(&v, cmp), use_local(&v)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "enabled");
    }

    /// `X.Favorite ~= true` is negated polarity (the value is the INVERSE of the
    /// field — it is the toggled/next state), so naming it `favorite` would mislead
    /// (source calls such a result `newState`) -> refused.
    #[test]
    fn bool_field_neq_true_refused() {
        let v = RcLocal::default();
        let cmp = bool_compare(
            index_of("obj", "Favorite"),
            boolean(true),
            BinaryOperation::NotEqual,
        );
        let mut block = Block(vec![declare(&v, cmp), use_local(&v)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "v");
    }

    /// `X.Field ~= nil` is a boolean that is NOT the field — must NOT be named after
    /// it (source calls `Parent ~= nil` `hadParent`). `nil` is not a boolean literal,
    /// so it is excluded by construction.
    #[test]
    fn bool_field_neq_nil_refused() {
        let v = RcLocal::default();
        let cmp = bool_compare(
            index_of("obj", "Parent"),
            RValue::Literal(Literal::Nil),
            BinaryOperation::NotEqual,
        );
        let mut block = Block(vec![declare(&v, cmp), use_local(&v)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "v");
    }

    #[test]
    fn bool_field_eq_nil_refused() {
        let v = RcLocal::default();
        let cmp = bool_compare(
            index_of("obj", "Color"),
            RValue::Literal(Literal::Nil),
            BinaryOperation::Equal,
        );
        let mut block = Block(vec![declare(&v, cmp), use_local(&v)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "v");
    }

    /// `X.Count == 5` compares against a number, not a boolean -> not named.
    #[test]
    fn bool_field_eq_number_refused() {
        let v = RcLocal::default();
        let cmp = bool_compare(
            index_of("obj", "Count"),
            number(5.0),
            BinaryOperation::Equal,
        );
        let mut block = Block(vec![declare(&v, cmp), use_local(&v)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "v");
    }

    /// A bare global (`count == true`) has no field key -> not named.
    #[test]
    fn bool_non_index_lhs_refused() {
        let v = RcLocal::default();
        let cmp = bool_compare(global("count"), boolean(true), BinaryOperation::Equal);
        let mut block = Block(vec![declare(&v, cmp), use_local(&v)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "v");
    }

    /// A leading `_` (private marker) is dropped: `obj._isOpen == true` -> `isOpen`.
    #[test]
    fn bool_field_leading_underscore_stripped() {
        let v = RcLocal::default();
        let cmp = bool_compare(
            index_of("obj", "_isOpen"),
            boolean(true),
            BinaryOperation::Equal,
        );
        let mut block = Block(vec![declare(&v, cmp), use_local(&v)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "isOpen");
    }

    /// Defensive: a boolean literal on the LEFT (`true == X.Visible`) still names
    /// after the field. (Corpus always has the literal on the right, but the code
    /// handles both orders.)
    #[test]
    fn bool_field_literal_on_left_names_field() {
        let v = RcLocal::default();
        let cmp = bool_compare(
            boolean(true),
            index_of("obj", "Visible"),
            BinaryOperation::Equal,
        );
        let mut block = Block(vec![declare(&v, cmp), use_local(&v)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "visible");
    }

    /// `inst:GetAttribute("IsPlanted") == true` -> `isPlanted` (named after the
    /// attribute string; NOT stem-stripped, matching source).
    #[test]
    fn bool_attribute_eq_true_names_attribute() {
        let v = RcLocal::default();
        let getattr = RValue::MethodCall(MethodCall::new(
            global("inst"),
            "GetAttribute".to_string(),
            vec![string("IsPlanted")],
        ));
        let cmp = bool_compare(getattr, boolean(true), BinaryOperation::Equal);
        let mut block = Block(vec![declare(&v, cmp), use_local(&v)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "isPlanted");
    }

    #[test]
    fn bool_attribute_leading_underscore_stripped() {
        let v = RcLocal::default();
        let getattr = RValue::MethodCall(MethodCall::new(
            global("inst"),
            "GetAttribute".to_string(),
            vec![string("__StaticMode")],
        ));
        let cmp = bool_compare(getattr, boolean(true), BinaryOperation::Equal);
        let mut block = Block(vec![declare(&v, cmp), use_local(&v)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "staticMode");
    }

    /// A bare reassignment `v = X.Field == true` (NOT a `local` declaration) must
    /// keep its default name — it is typically the arm of a `conditional_expressions`
    /// diamond (`local v if c then v = A else v = false end; return v`) that the later
    /// pass collapses to `c and A`; naming it would suppress that collapse.
    #[test]
    fn bool_compare_reassignment_not_named() {
        let v = RcLocal::default();
        let reassign = Assign::new(
            vec![LValue::Local(v.clone())],
            vec![bool_compare(
                index_of("obj", "Visible"),
                boolean(true),
                BinaryOperation::Equal,
            )],
        ); // prefix defaults to false -> a reassignment, not a declaration
        let mut block = Block(vec![
            declare(&v, RValue::Literal(Literal::Nil)),
            reassign.into(),
            use_local(&v),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "v");
    }

    /// Layer A predicate naming likewise only fires on declarations, not a bare
    /// reassignment `v = isFoo(x)`.
    #[test]
    fn predicate_reassignment_not_named() {
        let v = RcLocal::default();
        let reassign = Assign::new(
            vec![LValue::Local(v.clone())],
            vec![predicate_call("isReady")],
        );
        let mut block = Block(vec![
            declare(&v, RValue::Literal(Literal::Nil)),
            reassign.into(),
            use_local(&v),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "v");
    }

    /// Layer B (Equal/NotEqual) must not disturb the And/Or guarded-lookup path:
    /// `x and x:FindFirstChild("Humanoid")` still names after the lookup.
    #[test]
    fn bool_compare_does_not_disturb_guarded_lookup() {
        let v = RcLocal::default();
        let lookup = RValue::Binary(Binary::new(
            global("x"),
            RValue::MethodCall(MethodCall::new(
                global("x"),
                "FindFirstChild".to_string(),
                vec![string("Humanoid")],
            )),
            BinaryOperation::And,
        ));
        let mut block = Block(vec![declare(&v, lookup), use_local(&v)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "humanoid");
    }

    // ----- §2.1-locals: RHS-driven local naming rules -----

    fn reassign(local: &RcLocal, value: RValue) -> Statement {
        let mut assign = Assign::new(vec![LValue::Local(local.clone())], vec![value]);
        assign.prefix = false;
        assign.into()
    }

    fn method_call(receiver: RValue, method: &str, args: Vec<RValue>) -> RValue {
        RValue::MethodCall(MethodCall::new(receiver, method.to_string(), args))
    }

    fn call(callee: RValue, args: Vec<RValue>) -> RValue {
        RValue::Call(Call::new(callee, args))
    }

    #[test]
    fn names_clone_connection_track() {
        let c = RcLocal::default();
        let conn = RcLocal::default();
        let track = RcLocal::default();
        let mut block = Block(vec![
            declare(&c, method_call(global("inst"), "Clone", vec![])),
            use_local(&c),
            declare(&conn, method_call(global("sig"), "Connect", vec![])),
            use_local(&conn),
            declare(
                &track,
                method_call(global("humanoid"), "LoadAnimation", vec![]),
            ),
            use_local(&track),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&c), "clone");
        assert_eq!(name_of(&conn), "connection");
        assert_eq!(name_of(&track), "track");
    }

    #[test]
    fn names_get_attribute_after_its_key_not_attribute() {
        let v = RcLocal::default();
        let mut block = Block(vec![
            declare(
                &v,
                method_call(global("inst"), "GetAttribute", vec![string("OwnerId")]),
            ),
            use_local(&v),
        ]);
        name_locals(&mut block, true);
        // Must be the attribute key, not the generic "attribute" the Get-prefix
        // getter rule would otherwise produce.
        assert_eq!(name_of(&v), "ownerId");
    }

    #[test]
    fn names_tonumber_after_inner_field() {
        let v = RcLocal::default();
        let mut block = Block(vec![
            declare(
                &v,
                call(
                    global("tonumber"),
                    vec![RValue::Index(Index::new(
                        global("config"),
                        string("PlaceId"),
                    ))],
                ),
            ),
            use_local(&v),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "placeId");
    }

    #[test]
    fn tonumber_of_bare_local_or_literal_stays_default() {
        // No name signal in the argument -> no hint -> default `v`.
        let v = RcLocal::default();
        let mut block = Block(vec![
            declare(&v, call(global("tonumber"), vec![number(5.0)])),
            use_local(&v),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "v");
    }

    #[test]
    fn names_bare_time_as_now() {
        let a = RcLocal::default();
        let b = RcLocal::default();
        let mut block = Block(vec![
            declare(
                &a,
                call(
                    RValue::Index(Index::new(global("os"), string("clock"))),
                    vec![],
                ),
            ),
            use_local(&a),
            declare(&b, call(global("tick"), vec![])),
            use_local(&b),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&a), "now");
        assert_eq!(name_of(&b), "now2");
    }

    #[test]
    fn saved_clock_subtraction_base_named_last_time() {
        let saved = RcLocal::default();
        let clock = || {
            call(
                RValue::Index(Index::new(global("os"), string("clock"))),
                vec![],
            )
        };
        let mut block = Block(vec![
            declare(&saved, clock()),
            Statement::Call(Call::new(
                global("print"),
                vec![RValue::Binary(Binary::new(
                    clock(),
                    RValue::Local(saved.clone()),
                    BinaryOperation::Sub,
                ))],
            )),
        ]);
        name_locals(&mut block, true);
        // Never read again: when it started.
        assert_eq!(name_of(&saved), "startTime");
    }

    #[test]
    fn elapsed_requires_a_stable_sample_of_the_same_clock() {
        for (saved_clock, delta_clock, named) in [
            ("time", "time", true),
            ("tick", "tick", true),
            ("tick", "time", false),
            ("notTime", "time", false),
        ] {
            let saved = RcLocal::default();
            let elapsed = RcLocal::default();
            let mut block = Block(vec![
                declare(&saved, call(global(saved_clock), vec![])),
                declare(&elapsed, Binary::new(
                    call(global(delta_clock), vec![]),
                    saved.clone().into(),
                    BinaryOperation::Sub,
                ).into()),
                Statement::Return(Return::new(vec![elapsed.clone().into()])),
            ]);
            name_locals(&mut block, true);
            assert_eq!(name_of(&elapsed) == "elapsed", named, "{saved_clock} {delta_clock}");
            assert_eq!(name_of(&saved) == "startTime", named, "{saved_clock} {delta_clock}");
        }
    }

    #[test]
    fn non_clock_subtraction_base_is_not_named_last_time() {
        let duration = RcLocal::default();
        let clock = || {
            call(
                RValue::Index(Index::new(global("os"), string("clock"))),
                vec![],
            )
        };
        let mut block = Block(vec![
            declare(&duration, number(5.0)),
            Statement::Call(Call::new(
                global("print"),
                vec![RValue::Binary(Binary::new(
                    clock(),
                    RValue::Local(duration.clone()),
                    BinaryOperation::Sub,
                ))],
            )),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&duration), "v");
    }

    #[test]
    fn multi_result_overwrite_invalidates_last_time() {
        let ignored = RcLocal::default();
        let saved = RcLocal::default();
        let clock = || {
            call(
                RValue::Index(Index::new(global("os"), string("clock"))),
                vec![],
            )
        };
        let mut block = Block(vec![
            declare(&saved, clock()),
            Statement::Assign(Assign::new(
                vec![LValue::Local(ignored), LValue::Local(saved.clone())],
                vec![RValue::Select(Select::Call(Call::new(
                    global("getState"),
                    vec![],
                )))],
            )),
            Statement::Call(Call::new(
                global("print"),
                vec![RValue::Binary(Binary::new(
                    clock(),
                    RValue::Local(saved.clone()),
                    BinaryOperation::Sub,
                ))],
            )),
        ]);
        name_locals(&mut block, true);
        assert_ne!(name_of(&saved), "lastTime");
    }

    #[test]
    fn increment_only_local_named_count() {
        let value = RcLocal::default();
        let mut block = Block(vec![
            declare(&value, number(0.0)),
            Statement::Assign(Assign::new(
                vec![LValue::Local(value.clone())],
                vec![RValue::Binary(Binary::new(
                    RValue::Local(value.clone()),
                    number(1.0),
                    BinaryOperation::Add,
                ))],
            )),
            use_local(&value),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&value), "count");
    }

    #[test]
    fn guarded_boolean_cell_named_flag() {
        let value = RcLocal::default();
        let mut block = Block(vec![
            declare(&value, boolean(false)),
            Statement::If(If::new(
                RValue::Local(value.clone()),
                Block(vec![Statement::Assign(Assign::new(
                    vec![LValue::Local(value.clone())],
                    vec![boolean(true)],
                ))]),
                Block::default(),
            )),
            use_local(&value),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&value), "flag");
    }

    #[test]
    fn connection_map_named_from_value_and_key_roles() {
        let map = RcLocal::default();
        let event = RValue::Index(Index::new(global("button"), string("Activated")));
        let connection = RValue::MethodCall(MethodCall::new(
            event,
            "Connect".to_string(),
            vec![global("handler")],
        ));
        let mut block = Block(vec![
            declare(&map, RValue::Table(Table::default())),
            Statement::Assign(Assign::new(
                vec![LValue::Index(Index::new(
                    RValue::Local(map.clone()),
                    RValue::Index(Index::new(global("Players"), string("LocalPlayer"))),
                ))],
                vec![connection],
            )),
            use_local(&map),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&map), "connectionsByLocalPlayer");
    }

    #[test]
    fn unknown_map_key_prevents_partial_by_suffix() {
        let map = RcLocal::default();
        let connection = || {
            RValue::MethodCall(MethodCall::new(
                global("event"),
                "Connect".to_string(),
                vec![global("handler")],
            ))
        };
        let mut block = Block(vec![
            declare(&map, RValue::Table(Table::default())),
            Statement::Assign(Assign::new(
                vec![LValue::Index(Index::new(
                    RValue::Local(map.clone()),
                    RValue::Index(Index::new(global("Players"), string("LocalPlayer"))),
                ))],
                vec![connection()],
            )),
            Statement::Assign(Assign::new(
                vec![LValue::Index(Index::new(
                    RValue::Local(map.clone()),
                    call(global("getKey"), vec![]),
                ))],
                vec![connection()],
            )),
            use_local(&map),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&map), "connections");
    }

    #[test]
    fn generic_map_key_is_not_used_as_by_suffix() {
        let map = RcLocal::default();
        let key = named_local("k");
        let connection = RValue::MethodCall(MethodCall::new(
            global("event"),
            "Connect".to_string(),
            vec![global("handler")],
        ));
        let mut block = Block(vec![
            declare(&map, RValue::Table(Table::default())),
            Statement::Assign(Assign::new(
                vec![LValue::Index(Index::new(
                    RValue::Local(map.clone()),
                    RValue::Local(key),
                ))],
                vec![connection],
            )),
            use_local(&map),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&map), "connections");
    }

    #[test]
    fn pluralizer_preserves_existing_plural() {
        assert_eq!(pluralize("points").as_deref(), Some("points"));
        assert_eq!(pluralize("models").as_deref(), Some("models"));
        assert_eq!(pluralize("status").as_deref(), Some("statuses"));
    }

    #[test]
    fn names_color3_constructor() {
        let v = RcLocal::default();
        let mut block = Block(vec![
            declare(
                &v,
                call(
                    RValue::Index(Index::new(global("Color3"), string("fromRGB"))),
                    vec![number(255.0), number(0.0), number(0.0)],
                ),
            ),
            use_local(&v),
        ]);
        name_locals(&mut block, true);
        // The trailing digit of `Color3` is dropped so disambiguating suffixes
        // read cleanly (`color`, `color2`, ... not `color3`, `color32`).
        assert_eq!(name_of(&v), "color");
    }

    #[test]
    fn index_field_named_self_is_rejected() {
        // `local v = t.self` must NOT yield a local named `self` (would break
        // §2.8 colon-method recovery); it falls back to the default `v`.
        let v = RcLocal::default();
        let mut block = Block(vec![
            declare(&v, RValue::Index(Index::new(global("t"), string("self")))),
            use_local(&v),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "v");
    }

    #[test]
    fn conditional_diamond_arm_is_not_named() {
        // `local v; if c then v = Color3.fromRGB(..) else v = Color3.fromRGB(..) end; use(v)`
        // is a conditional_expressions collapse candidate (reads==1, writes==3).
        // Naming the arm RHS would set `is_generated_temp(v)` false and suppress
        // the later collapse, so it must stay the generated `v`.
        let v = RcLocal::default();
        let arm = |r, g, b| {
            reassign(
                &v,
                call(
                    RValue::Index(Index::new(global("Color3"), string("fromRGB"))),
                    vec![number(r), number(g), number(b)],
                ),
            )
        };
        let mut block = Block(vec![
            declare(&v, RValue::Literal(Literal::Nil)),
            Statement::If(crate::If::new(
                global("cond"),
                Block(vec![arm(255.0, 0.0, 0.0)]),
                Block(vec![arm(0.0, 255.0, 0.0)]),
            )),
            use_local(&v),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "v");
    }

    #[test]
    fn non_adjacent_diamond_arm_is_still_named() {
        // Same counts (reads==1, writes==3) as a real diamond, but a statement
        // sits between the decl and the `if`, so conditional_expressions never
        // collapses it (it requires the `if` at decl+1). The STRUCTURAL gate (not
        // just the count gate) must therefore allow naming: v -> "clone".
        let v = RcLocal::default();
        let arm = || reassign(&v, method_call(global("inst"), "Clone", vec![]));
        let mut block = Block(vec![
            declare(&v, RValue::Literal(Literal::Nil)),
            Statement::Call(Call::new(global("print"), vec![string("sep")])),
            Statement::If(crate::If::new(
                global("cond"),
                Block(vec![arm()]),
                Block(vec![arm()]),
            )),
            use_local(&v),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "clone");
    }

    #[test]
    fn tostring_recurses_and_two_arg_tonumber_refused() {
        let a = RcLocal::default();
        let b = RcLocal::default();
        let mut block = Block(vec![
            // tostring(inst:GetAttribute("OwnerId")) -> "ownerId"
            declare(
                &a,
                call(
                    global("tostring"),
                    vec![method_call(
                        global("inst"),
                        "GetAttribute",
                        vec![string("OwnerId")],
                    )],
                ),
            ),
            use_local(&a),
            // tonumber(x, 16): 2 args -> no name signal -> stays default.
            declare(
                &b,
                call(global("tonumber"), vec![global("x"), number(16.0)]),
            ),
            use_local(&b),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&a), "ownerId");
        assert_eq!(name_of(&b), "v");
    }

    #[test]
    fn color3_alternate_constructor_named_color() {
        let v = RcLocal::default();
        let mut block = Block(vec![
            declare(
                &v,
                call(
                    RValue::Index(Index::new(global("Color3"), string("fromHSV"))),
                    vec![number(0.5), number(1.0), number(1.0)],
                ),
            ),
            use_local(&v),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "color");
    }

    // ---- ROADMAP B: type-info + usage naming -------------------------------

    fn lib_call(namespace: &str, member: &str, args: Vec<RValue>) -> RValue {
        RValue::Call(Call::new(
            RValue::Index(Index::new(global(namespace), string(member))),
            args,
        ))
    }

    fn declare_and_use(local: &RcLocal, value: RValue) -> Vec<Statement> {
        vec![declare(local, value), use_local(local), use_local(local)]
    }

    fn name_decl(value: RValue) -> String {
        let v = RcLocal::default();
        let mut block = Block(declare_and_use(&v, value));
        name_locals(&mut block, true);
        name_of(&v)
    }

    /// `state:Computed(fn)` -> `computed`; `rng:NextNumber(a, b)` -> `number`;
    /// `v:IsValid(x)` -> `isValid`; a bare action verb (`x:InvokeSelf()`) and a
    /// verb-led compound (`x:FireAll()`) are refused; `x:Length(t)` -> `length`.
    #[test]
    fn method_noun_fallback_names_result() {
        let recv = || global("state");
        assert_eq!(name_decl(method_call(recv(), "Computed", vec![])), "computed");
        assert_eq!(name_decl(method_call(recv(), "NextNumber", vec![])), "number");
        assert_eq!(name_decl(method_call(recv(), "IsValid", vec![])), "isValid");
        assert_eq!(name_decl(method_call(recv(), "Length", vec![])), "length");
        assert_eq!(name_decl(method_call(recv(), "ToObjectSpace", vec![])), "objectSpace");
        assert_eq!(name_decl(method_call(recv(), "InvokeSelf", vec![])), "v");
        assert_eq!(name_decl(method_call(recv(), "FireAll", vec![])), "v");
        assert_eq!(name_decl(method_call(recv(), "andThen", vec![])), "v");
        assert_eq!(name_decl(method_call(recv(), "sub", vec![])), "v");
    }

    #[test]
    fn query_result_names_omit_search_qualifiers_without_truncating_words() {
        for (method, expected) in [
            ("FindPartOnRayWithIgnoreList", "part"),
            ("GetPlayerFromCharacter", "playerFromCharacter"),
            ("FindUserByAccountId", "user"),
            ("GetAssetsByType", "assetsByType"),
            ("GetPositionOnGround", "positionOnGround"),
            ("FindClosestPointOnPath", "closestPointOnPath"),
            ("FindRecordsWithTag", "records"),
            ("GetBypassToken", "bypassToken"),
            ("GetOnlinePlayers", "onlinePlayers"),
            ("GetPlatform", "platform"),
            ("ToWorldSpace", "worldSpace"),
            ("GetPointInWorldSpace", "pointInWorldSpace"),
        ] {
            assert_eq!(name_decl(method_call(global("api"), method, vec![])), expected, "{method}");
        }
        // A literal lookup key remains stronger evidence.
        assert_eq!(name_decl(method_call(global("api"), "FindFirstChild", vec![string("PartOnRay")])), "partOnRay");
    }

    /// `state:KeyOf(t, "InputType")` -> `inputType`; `TKeyOf(t, {"DisplayName"})`
    /// -> `displayName`; a keyless `ChildOf(x, y)` -> `child`.
    #[test]
    fn relation_lookup_names_from_literal_key() {
        let recv = || global("state");
        assert_eq!(
            name_decl(method_call(recv(), "KeyOf", vec![global("t"), string("InputType")])),
            "inputType"
        );
        let table = RValue::Table(Table::new(vec![(None, string("DisplayName"))]));
        assert_eq!(
            name_decl(method_call(recv(), "TKeyOf", vec![global("t"), table])),
            "displayName"
        );
        assert_eq!(
            name_decl(method_call(recv(), "ChildOf", vec![global("x"), global("y")])),
            "child"
        );
    }

    /// `scope:New("Frame")` names the result `frame` and the receiver `scope`;
    /// the curried `scope:New("Frame")(props)` form too.
    #[test]
    fn fusion_new_names_class_and_scope() {
        let (p, v, w) = (RcLocal::default(), RcLocal::default(), RcLocal::default());
        let curried = RValue::Call(Call::new(
            method_call(RValue::Local(p.clone()), "New", vec![string("TextLabel")]),
            vec![RValue::Table(Table::new(vec![]))],
        ));
        let mut body = declare_and_use(
            &v,
            method_call(RValue::Local(p.clone()), "New", vec![string("Frame")]),
        );
        body.extend(declare_and_use(&w, curried));
        name_param_fn(vec![p.clone()], body);
        assert_eq!(name_of(&p), "scope");
        assert_eq!(name_of(&v), "frame");
        assert_eq!(name_of(&w), "textLabel");
    }

    /// `require(<local>)` -> `module`; `require(script.Parent)` -> `parentModule`.
    #[test]
    fn require_without_path_name_is_module() {
        let p = RcLocal::default();
        let v = RcLocal::default();
        name_param_fn(
            vec![p.clone()],
            declare_and_use(
                &v,
                RValue::Call(Call::new(global("require"), vec![RValue::Local(p.clone())])),
            ),
        );
        assert_eq!(name_of(&v), "module");
        assert_eq!(name_of(&p), "moduleScript");
        let parent = RValue::Index(Index::new(global("script"), string("Parent")));
        assert_eq!(
            name_decl(RValue::Call(Call::new(global("require"), vec![parent]))),
            "parentModule"
        );
    }

    /// A required module keeps its own spelling, as source binds it:
    /// `require(script.Signal)` -> `Signal`, `require(script.nameOf)` ->
    /// `nameOf`, `require(folder:WaitForChild("Table"))` -> `Table`.
    #[test]
    fn required_module_keeps_its_spelling() {
        let at = |key: &str| RValue::Index(Index::new(global("script"), string(key)));
        let require = |path: RValue| RValue::Call(Call::new(global("require"), vec![path]));
        assert_eq!(name_decl(require(at("Signal"))), "Signal");
        assert_eq!(name_decl(require(at("nameOf"))), "nameOf");
        let child = method_call(global("folder"), "WaitForChild", vec![string("Table")]);
        assert_eq!(name_decl(require(child)), "Table");
    }

    /// Single-argument transforms are transparent: `math.floor(x.Y)` -> `y`,
    /// `peek(state.Key)` -> `key`; a transform verb names its product
    /// (`utils.merge(a, b)` -> `merged`, `table.freeze(t)` -> `frozen`).
    #[test]
    fn transparent_wrappers_and_verb_results() {
        let height = RValue::Index(Index::new(global("x"), string("Height")));
        assert_eq!(name_decl(lib_call("math", "floor", vec![height])), "height");
        let key = RValue::Index(Index::new(global("state"), string("Key")));
        assert_eq!(
            name_decl(RValue::Call(Call::new(global("peek"), vec![key]))),
            "key"
        );
        assert_eq!(
            name_decl(lib_call("utils", "merge", vec![global("a"), global("b")])),
            "merged"
        );
        let literal = RValue::Table(Table::new(vec![]));
        assert_eq!(name_decl(lib_call("table", "freeze", vec![literal])), "frozen");
        assert_eq!(name_decl(lib_call("table", "find", vec![global("t"), global("x")])), "index");
        assert_eq!(name_decl(lib_call("coroutine", "running", vec![])), "thread");
        assert_eq!(
            name_decl(RValue::Call(Call::new(global("getmetatable"), vec![global("t")]))),
            "metatable"
        );
        assert_eq!(
            name_decl(RValue::Call(Call::new(global("typeof"), vec![global("t")]))),
            "typeName"
        );
        assert_eq!(name_decl(lib_call("CFrame", "Angles", vec![number(0.0)])), "cframe");
        // `vector` is also the library global used right there, so the reserved-
        // name guard may suffix it.
        assert!(name_decl(lib_call("vector", "create", vec![number(0.0)])).starts_with("vector"));
    }

    #[test]
    fn collection_names_keep_transform_role_through_direct_and_local_values() {
        for verb in ["Serialize", "Deserialize", "Filter", "Normalize", "Encode"] {
            for via_local in [false, true] {
                let output = RcLocal::default();
                let element = RcLocal::default();
                let i = RcLocal::default();
                let transformed = lib_call("codec", verb, vec![global("input")]);
                let mut body = Vec::new();
                let value = if via_local {
                    body.push(declare(&element, transformed));
                    body.push(use_local(&element));
                    RValue::Local(element)
                } else { transformed };
                body.push(keyed_assign(&output, RValue::Local(i.clone()), value));
                name_param_fn(vec![], vec![
                    declare(&output, RValue::Table(Table::default())),
                    GenericFor::new(vec![i], vec![global("entries")], Block(body)).into(),
                    ret(vec![RValue::Local(output.clone())]),
                ]);
                assert_eq!(name_of(&output), "result", "{verb}, local={via_local}");
            }
        }
        // Real noun roles and literal source names are not suffix-filtered.
        for noun in ["part", "seed", "thread"] {
            let source = named_local(noun);
            let output = RcLocal::default();
            name_param_fn(vec![source.clone()], vec![
                declare(&output, RValue::Table(Table::default())),
                keyed_assign(&output, number(1.0), RValue::Local(source)),
                ret(vec![RValue::Local(output.clone())]),
            ]);
            assert_eq!(name_of(&output), format!("{noun}s"));
        }
    }

    #[test]
    fn polymorphic_parameter_is_not_named_by_one_branch_shape() {
        for reverse in [false, true] {
            for source_name in [None, Some("input")] {
                let p = source_name.map(named_local).unwrap_or_default();
                if let Some(name) = source_name {
                    p.0.lock().add_source_binding(crate::SourceBinding {
                        name: name.into(),
                        origin: crate::BindingOrigin::DebugLocal { prototype: 0, register: 0, start_pc: 0, end_pc: 100 },
                    });
                }
                let guard = |tag: &str| RValue::Binary(Binary::new(
                    RValue::Call(Call::new(global("typeof"), vec![RValue::Local(p.clone())])),
                    string(tag), BinaryOperation::Equal,
                ));
                let element = RcLocal::default();
                let neighbor = RcLocal::default();
                let mut branches = vec![
                    If::new(guard("table"), Block(vec![
                        GenericFor::new(vec![RcLocal::default(), element.clone()], vec![RValue::Local(p.clone())], Block(vec![
                            use_local(&element),
                            declare(&neighbor, RValue::Index(Index::new(RValue::Local(p.clone()), global("nextIndex")))),
                            use_local(&neighbor),
                        ])).into(),
                        use_local(&p),
                    ]), Block::default()).into(),
                    If::new(guard("string"), Block(vec![use_local(&p)]), Block::default()).into(),
                ];
                if reverse { branches.reverse(); }
                name_param_fn(vec![p.clone()], branches);
                assert_eq!(name_of(&p), source_name.unwrap_or("value"));
                assert_eq!(name_of(&element), "item");
                assert!(name_of(&neighbor).starts_with("item"));
            }
        }
    }

    #[test]
    fn callable_table_and_function_alternatives_keep_callback_role() {
        for alternative in ["table", "nil", "string"] {
            let param = RcLocal::default();
            let guard = |tag: &str| RValue::Binary(Binary::new(
                RValue::Call(Call::new(global("type"), vec![RValue::Local(param.clone())])),
                string(tag), BinaryOperation::Equal,
            ));
            name_param_fn(vec![param.clone()], vec![
                If::new(guard(alternative), Block(vec![use_local(&param)]), Block::default()).into(),
                If::new(guard("function"), Block(vec![use_local(&param)]), Block::default()).into(),
                Statement::Call(Call::new(RValue::Local(param.clone()), vec![])),
            ]);
            assert_eq!(name_of(&param), if alternative != "string" { "callback" } else { "value" });
        }
    }

    #[test]
    fn weak_collection_and_callsite_hints_keep_their_confidence() {
        let request = RcLocal::default();
        let requests = RcLocal::default();
        let param = RcLocal::default();
        let helper = RcLocal::default();
        let mut function = Function::default();
        function.parameters = vec![param.clone()];
        function.body = Block(vec![ret(vec![RValue::Unary(Unary::new(RValue::Local(param.clone()), UnaryOperation::Length))])]);
        let mut block = Block(vec![
            declare(&requests, RValue::Table(Table::default())),
            declare(&request, method_call(global("node"), "Request", vec![])),
            keyed_assign(&requests, number(1.0), RValue::Local(request.clone())),
            use_local(&request),
            declare(&helper, closure_of(function)),
            Statement::Call(Call::new(RValue::Local(helper), vec![RValue::Local(requests.clone())])),
            use_local(&requests),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&request), "request");
        assert_eq!(name_of(&requests), "requests");
        // A callee's own array use outranks a weak method-noun guess that has
        // passed through a collection and a call argument.
        assert_eq!(name_of(&param), "list");
    }

    #[test]
    fn literal_repetition_names_count_through_immutable_offsets() {
        for mutated in [false, true] {
            let param = RcLocal::default();
            let base = RcLocal::default();
            let offset = RcLocal::default();
            let mut body = vec![
                declare(&base, RValue::Binary(Binary::new(RValue::Local(param.clone()), number(0.0), BinaryOperation::Or))),
            ];
            if mutated { body.push(Assign::new(vec![LValue::Local(base.clone())], vec![global("replacement")]).into()); }
            body.push(declare(&offset, RValue::Binary(Binary::new(RValue::Local(base), number(1.0), BinaryOperation::Add))));
            body.push(ret(vec![RValue::MethodCall(MethodCall::new(string("    "), "rep".into(), vec![RValue::Local(offset.clone())]))]));
            name_param_fn(vec![param.clone()], body);
            assert_eq!(name_of(&param), if mutated { "value" } else { "count" });
            assert!(name_of(&offset).starts_with('v'));
        }
        let param = RcLocal::default();
        name_param_fn(vec![param.clone()], vec![
            method_stmt(global("object"), "rep", vec![RValue::Local(param.clone())]),
        ]);
        assert_eq!(name_of(&param), "p");
    }

    #[test]
    fn buffer_size_role_reaches_scaled_capacity_but_not_reassigned_snapshots() {
        for kind in 0..4 {
            let param = RcLocal::default();
            let capacity = RcLocal::default();
            let divisor = if kind == 2 { global("factor") } else { number(0.7272727272727273) };
            let mut body = vec![declare(&capacity, RValue::Binary(Binary::new(
                RValue::Local(param.clone()), divisor, BinaryOperation::IDiv,
            )))];
            if kind == 1 { body.push(Assign::new(vec![LValue::Local(capacity.clone())], vec![number(16.0)]).into()); }
            if kind == 3 {
                param.0.lock().add_source_binding(crate::SourceBinding {
                    name: "requestedBytes".into(),
                    origin: crate::BindingOrigin::DebugLocal { prototype: 0, register: 0, start_pc: 0, end_pc: 100 },
                });
            }
            body.push(ret(vec![lib_call("buffer", "create", vec![RValue::Local(capacity)])]));
            name_param_fn(vec![param.clone()], body);
            assert_eq!(name_of(&param), match kind { 0 => "size", 3 => "requestedBytes", _ => "p" });
        }
    }

    /// A returned `setmetatable(...)` object in a plain constructor is `self`;
    /// one captured by a nested closure (which would block the closure's own
    /// method recovery) or declared at chunk level is `object`.
    #[test]
    fn setmetatable_object_is_self_only_in_plain_constructor() {
        let v = RcLocal::default();
        let call = || {
            RValue::Call(Call::new(
                global("setmetatable"),
                vec![RValue::Table(Table::new(vec![])), global("Class")],
            ))
        };
        name_param_fn(
            vec![],
            vec![declare(&v, call()), ret(vec![RValue::Local(v.clone())])],
        );
        assert_eq!(name_of(&v), "self");

        let root = RcLocal::default();
        let mut block = Block(vec![declare(&root, call()), ret(vec![RValue::Local(root.clone())])]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&root), "object");

        let captured = RcLocal::default();
        let mut inner = Function::default();
        inner.body = Block(vec![use_local(&captured)]);
        let mut closure = closure_of(inner);
        if let RValue::Closure(closure) = &mut closure {
            closure.upvalues.push(crate::Upvalue::Ref(captured.clone()));
        }
        let f = RcLocal::default();
        name_param_fn(
            vec![],
            vec![
                declare(&captured, call()),
                declare(&f, closure),
                use_local(&f),
                ret(vec![RValue::Local(captured.clone())]),
            ],
        );
        assert_eq!(name_of(&captured), "object");
    }

    /// `local v = #t` is `count` when multi-use; a single-use temp keeps its
    /// default so the later temp inline is not suppressed.
    #[test]
    fn length_named_count_unless_inlinable_temp() {
        let len = || RValue::Unary(Unary::new(global("t"), UnaryOperation::Length));
        assert_eq!(name_decl(len()), "count");
        let v = RcLocal::default();
        let mut block = Block(vec![declare(&v, len()), use_local(&v)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "v");
    }

    /// Argument checks, checked fields, a key and a setter name parameters; a
    /// dotted method's receiver is `self`.
    #[test]
    fn checks_fields_and_setters_name_parameters() {
        let check = |condition: RValue, message: &str| Statement::Call(Call::new(global("assert"), vec![condition, string(message)]));
        let [receiver, bag, player, key, color] = std::array::from_fn(|_| RcLocal::default());
        let is_player = Call::new(member(global("Players"), "isPlayer"), vec![player.clone().into()]);
        let checked = Call::new(global("assert"), vec![bag.clone().into(), string("No bag here")]);
        let mut method = Function::default();
        method.parameters = vec![receiver.clone(), bag.clone(), player.clone(), key.clone()];
        method.body = Block(vec![
            declare(&RcLocal::default(), member(receiver.clone().into(), "_maid")),
            keyed_assign(&receiver, string("_serviceBag"), Select::Call(checked).into()),
            check(Select::Call(is_player).into(), "Bad player"),
            declare(&RcLocal::default(), Index::new(global("cache"), key.clone().into()).into()),
        ]);
        let mut setter = Function::default();
        setter.name = Some("SetColor".into());
        setter.parameters = vec![color.clone()];
        setter.body = Block(vec![use_local(&color)]);
        let f = RcLocal::default();
        let store = Assign::new(vec![LValue::Index(Index::new(global("M"), string("Init")))], vec![closure_of(method)]);
        let mut block = Block(vec![store.into(), declare(&f, closure_of(setter)), use_local(&f)]);
        name_locals(&mut block, true);
        assert_eq!([&receiver, &bag, &player, &key, &color].map(name_of), ["self", "serviceBag", "player", "key", "color"]);
        // Checks that disagree, a message that names nothing, two locals in one condition.
        let [twice, message, left, right] = std::array::from_fn(|_| RcLocal::default());
        let both = Binary::new(left.clone().into(), right.clone().into(), BinaryOperation::And);
        name_param_fn(vec![twice.clone(), message.clone(), left.clone(), right.clone()], vec![
            check(twice.clone().into(), "No first"), check(twice.clone().into(), "No second"),
            check(message.clone().into(), "Bad thing was passed"), check(both.into(), "Bad pair"),
        ]);
        assert_eq!([&twice, &message, &left, &right].map(name_of), ["p", "p2", "p3", "p4"]);
    }

    /// Modules a loader returns carry the names asked for, what their classes
    /// make follows, and a class table is named by its `ClassName`.
    #[test]
    fn loaded_modules_and_classes_carry_their_names() {
        let [load, maid, made, plain, part, class] = std::array::from_fn(|_| RcLocal::default());
        let call = |callee: RValue, arguments: Vec<RValue>| RValue::Call(Call::new(callee, arguments));
        let mut block = Block(vec![
            declare(&load, call(member(global("loader"), "load"), vec![global("script")])),
            declare(&maid, call(load.clone().into(), vec![string("Maid")])),
            declare(&made, call(member(maid.clone().into(), "new"), vec![])),
            declare(&plain, RValue::Closure(match closure_of(Function::default()) { RValue::Closure(closure) => closure, _ => unreachable!() })),
            declare(&part, call(plain.clone().into(), vec![string("Widget")])),
            declare(&class, Table::new(vec![]).into()),
            keyed_assign(&class, string("ClassName"), string("CameraState")),
        ]);
        for local in [&load, &maid, &made, &plain, &part, &class] {
            block.0.extend([use_local(local), use_local(local)]);
        }
        name_locals(&mut block, true);
        assert_eq!([&maid, &made, &class].map(name_of), ["Maid", "maid", "CameraState"]);
        assert_ne!(name_of(&part), "Widget");
        for (path, name) in [("@pkg/React", "React"), ("./Util/init.luau", "Util"), ("@pkg/@jsdotlua/luau-polyfill", "LuauPolyfill")] {
            assert_eq!(super::module_name_of(&string(path)).as_deref(), Some(name));
        }
    }

    /// The documented roles of `workspace:Raycast(origin, direction, params)`.
    #[test]
    fn raycast_argument_roles() {
        let (origin, direction) = (RcLocal::default(), RcLocal::default());
        let cast = MethodCall::new(global("workspace"), "Raycast".into(), vec![RValue::Local(origin.clone()), RValue::Local(direction.clone())]);
        name_param_fn(vec![origin.clone(), direction.clone()], vec![Statement::MethodCall(cast)]);
        assert_eq!((name_of(&origin).as_str(), name_of(&direction).as_str()), ("origin", "direction"));
    }

    /// `local v = {}` stored only `v[child.Name] = true` -> `nameSet`.
    #[test]
    fn boolean_set() {
        let set = RcLocal::default();
        let key = RValue::Index(Index::new(global("child"), string("Name")));
        let store = Assign::new(
            vec![LValue::Index(Index::new(RValue::Local(set.clone()), key))],
            vec![RValue::Literal(Literal::Boolean(true))],
        );
        let mut block = Block(vec![declare(&set, RValue::Table(Table::new(Vec::new()))), store.into(), use_local(&set)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&set), "nameSet");
    }

    /// `v = math.max(v, part.Size.X)` -> `maxX`; against a constant it is a
    /// bound (`math.max(v, 0)`), named nothing.
    #[test]
    fn running_extremum() {
        let extremum = |local: &RcLocal, other: RValue| -> Statement {
            Assign::new(
                vec![LValue::Local(local.clone())],
                vec![lib_call("math", "max", vec![RValue::Local(local.clone()), other])],
            )
            .into()
        };
        let x = RValue::Index(Index::new(RValue::Index(Index::new(global("part"), string("Size"))), string("X")));
        let largest = RcLocal::default();
        let mut block = Block(vec![declare(&largest, number(0.0)), extremum(&largest, x), use_local(&largest)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&largest), "maxX");

        let bounded = RcLocal::default();
        let mut block = Block(vec![declare(&bounded, number(0.0)), extremum(&bounded, number(1.0)), use_local(&bounded)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&bounded), "v");
    }

    #[test]
    fn dispatched_helpers_need_unambiguous_string_labels() {
        let key = RcLocal::default();
        let fetch = RcLocal::default();
        let shared = RcLocal::default();
        let arm = |label: &str, target: &RcLocal| {
            let cmp = Binary::new(
                RValue::Local(key.clone()),
                string(label),
                BinaryOperation::Equal,
            );
            let call = Call::new(RValue::Local(target.clone()), vec![]);
            Statement::If(If::new(
                cmp.into(),
                Block(vec![ret(vec![call.into()])]),
                Block::default(),
            ))
        };
        let mut block = Block(vec![
            declare(&fetch, closure_of(Function::default())),
            declare(&shared, closure_of(Function::default())),
            use_local(&fetch),
            arm("fetch", &fetch),
            arm("left", &shared),
            arm("right", &shared),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&fetch), "fetch");
        assert!(!matches!(name_of(&shared).as_str(), "left" | "right"));
    }

    #[test]
    fn a_sum_can_include_debits_but_a_reversed_subtraction_is_not_a_sum() {
        let update = |item: &RcLocal, left, right, op| {
            Statement::Assign(Assign::new(
                vec![LValue::Local(item.clone())],
                vec![Binary::new(left, right, op).into()],
            ))
        };
        for reversed in [true, false] {
            let sum = RcLocal::default();
            let acc = RValue::Local(sum.clone());
            let (left, right) = if reversed {
                (global("cost"), acc.clone())
            } else {
                (acc.clone(), global("cost"))
            };
            let mut block = Block(vec![
                declare(&sum, number(0.0)),
                update(&sum, acc, global("credit"), BinaryOperation::Add),
                update(&sum, left, right, BinaryOperation::Sub),
                use_local(&sum),
            ]);
            name_locals(&mut block, true);
            assert_eq!(name_of(&sum) == "total", !reversed);
        }
    }

    #[test]
    fn range_roles_do_not_overwrite_meaningful_debug_names() {
        let bound = RcLocal::default();
        let step = named_local("stride");
        step.0.lock().add_source_binding(crate::SourceBinding {
            name: "stride".into(),
            origin: crate::BindingOrigin::DebugLocal {
                prototype: 0,
                register: 1,
                start_pc: 0,
                end_pc: 100,
            },
        });
        let bind = NumericFor::new(
            number(0.0),
            RValue::Local(bound.clone()),
            RValue::Local(step.clone()),
            RcLocal::default(),
            Block::default(),
        );
        let function = Function {
            parameters: vec![bound.clone(), step.clone()],
            body: Block(vec![bind.into()]),
            ..Default::default()
        };
        let mut block = Block(vec![ret(vec![closure_of(function)])]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&bound), "limit");
        assert_eq!(name_of(&step), "stride");
    }

    /// `local v = parts[i]` -> `part`; a running sum (`v = v + dt`) -> `total`.
    #[test]
    fn indexed_element_and_accumulator() {
        let parts = named_local("parts");
        let element = RValue::Index(Index::new(RValue::Local(parts.clone()), global("i")));
        let v = RcLocal::default();
        let mut block = Block(vec![use_local(&parts), declare(&v, element), use_local(&v)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&v), "part");

        let total = RcLocal::default();
        let update = Assign::new(
            vec![LValue::Local(total.clone())],
            vec![RValue::Binary(Binary::new(
                RValue::Local(total.clone()),
                global("dt"),
                BinaryOperation::Add,
            ))],
        );
        let mut block = Block(vec![
            declare(&total, number(0.0)),
            update.into(),
            use_local(&total),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&total), "total");

        // Summing into `vector.create(0, 0, 0)` names the role, not the type.
        let sum = RcLocal::default();
        let update = Assign::new(
            vec![LValue::Local(sum.clone())],
            vec![RValue::Binary(Binary::new(RValue::Local(sum.clone()), global("offset"), BinaryOperation::Add))],
        );
        let zero = lib_call("vector", "create", vec![number(0.0), number(0.0), number(0.0)]);
        let mean = RcLocal::default();
        let length = RValue::Unary(Unary::new(global("points"), UnaryOperation::Length));
        let mut block = Block(vec![
            declare(&sum, zero), update.into(),
            declare(&mean, RValue::Binary(Binary::new(RValue::Local(sum.clone()), length, BinaryOperation::Div))),
            use_local(&mean),
        ]);
        name_locals(&mut block, true);
        assert_eq!((name_of(&sum).as_str(), name_of(&mean).as_str()), ("total", "average"));
    }

    /// A bytecode-type hint names an otherwise anonymous local (`vector`), is
    /// outranked by any usage hint, and never names an inlinable movable temp.
    #[test]
    fn type_hint_is_lowest_priority_and_temp_safe() {
        let typed = RcLocal::new(crate::Local::with_type_hint("vector".to_string()));
        let call = RValue::Call(Call::new(global("f"), vec![]));
        let mut block = Block(declare_and_use(&typed, call));
        name_locals(&mut block, true);
        assert_eq!(name_of(&typed), "vector");
        assert_eq!(typed.0.lock().4.name_tier, crate::NameTier::TypeFallback);

        let named = RcLocal::new(crate::Local::with_type_hint("vector".to_string()));
        let mut block = Block(declare_and_use(&named, lib_call("Vector3", "new", vec![])));
        name_locals(&mut block, true);
        assert_eq!(name_of(&named), "vector3");
        assert_eq!(named.0.lock().4.name_tier, crate::NameTier::Evidence);

        let getter = RcLocal::new(crate::Local::with_type_hint("vector".to_string()));
        let mut block = Block(declare_and_use(
            &getter,
            method_call(global("part"), "GetPivot", vec![]),
        ));
        name_locals(&mut block, true);
        assert_eq!(name_of(&getter), "pivot");

        let temp = RcLocal::new(crate::Local::with_type_hint("vector".to_string()));
        let mut block = Block(vec![declare(&temp, number(1.0)), use_local(&temp)]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&temp), "v");
    }

    /// A single-use copy temp (`local t = outer; table.insert(t, x)`) is never
    /// named from a collection fill: naming it would keep the copy alive.
    #[test]
    fn movable_copy_temp_not_named_from_fill() {
        let outer = named_local("threads");
        let thread = named_local("thread");
        let temp = RcLocal::default();
        let mut block = Block(vec![
            use_local(&outer),
            use_local(&thread),
            declare(&temp, RValue::Local(outer.clone())),
            Statement::Call(Call::new(
                RValue::Index(Index::new(global("table"), string("insert"))),
                vec![RValue::Local(temp.clone()), RValue::Local(thread.clone())],
            )),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&temp), "v");
    }

    /// Params: iteration -> `items`; `#p` / `p[1]` / `table.insert(p, ..)` ->
    /// `list`; a record read through several fields -> `data` (`state` when
    /// mutated); a custom-method receiver -> `object`.
    #[test]
    fn param_collection_record_and_object_hypernyms() {
        let (items, list, list2, data, state, object) = (
            RcLocal::default(),
            RcLocal::default(),
            RcLocal::default(),
            RcLocal::default(),
            RcLocal::default(),
            RcLocal::default(),
        );
        let (k, v) = (RcLocal::default(), RcLocal::default());
        let generic_for = GenericFor::new(
            vec![k.clone(), v.clone()],
            vec![RValue::Local(items.clone())],
            Block(vec![use_local(&k), use_local(&v)]),
        );
        let len = RValue::Unary(Unary::new(RValue::Local(list.clone()), UnaryOperation::Length));
        let insert = Statement::Call(Call::new(
            RValue::Index(Index::new(global("table"), string("insert"))),
            vec![RValue::Local(list2.clone()), number(1.0)],
        ));
        let reads = |local: &RcLocal| {
            vec![
                Statement::Call(Call::new(global("print"), vec![field(local, "Graphs")])),
                Statement::Call(Call::new(global("print"), vec![field(local, "Seeds")])),
                Statement::Call(Call::new(global("print"), vec![field(local, "LifeTime")])),
            ]
        };
        let mut body = vec![
            Statement::GenericFor(generic_for),
            Statement::Call(Call::new(global("print"), vec![len])),
            insert,
            method_stmt(RValue::Local(object.clone()), "PauseRender", vec![]),
        ];
        body.extend(reads(&data));
        body.extend(reads(&state));
        body.push(keyed_assign(&state, string("CurrentStep"), number(1.0)));
        name_param_fn(
            vec![
                items.clone(),
                list.clone(),
                list2.clone(),
                data.clone(),
                state.clone(),
                object.clone(),
            ],
            body,
        );
        assert_eq!(name_of(&items), "items");
        assert_eq!(name_of(&list), "list");
        assert_eq!(name_of(&list2), "list2");
        assert_eq!(name_of(&data), "data");
        assert_eq!(name_of(&state), "state");
        assert_eq!(name_of(&object), "object");
    }

    /// A stored connection is named after its event, including the
    /// deprecated lowercase `:connect`; an anonymous signal's stays
    /// `connection`.
    #[test]
    fn a_connection_is_named_after_its_event() {
        let (touched, health, moved, plain) = (RcLocal::default(), RcLocal::default(), RcLocal::default(), RcLocal::default());
        let changed = method_call(global("humanoid"), "GetPropertyChangedSignal", vec![string("Health")]);
        let mut block = Block(vec![
            declare(&touched, method_call(RValue::Index(Index::new(global("part"), string("Touched"))), "Connect", vec![global("f")])),
            declare(&health, method_call(changed, "Connect", vec![global("f")])),
            declare(&moved, method_call(RValue::Index(Index::new(global("UserInputService"), string("TouchMoved"))), "connect", vec![global("f")])),
            declare(&plain, method_call(global("signal"), "Connect", vec![global("f")])),
            Statement::Call(Call::new(global("print"), [&touched, &health, &moved, &plain].map(|l| RValue::Local(l.clone())).to_vec())),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&touched), "touchedConnection");
        assert_eq!(name_of(&health), "healthChangedConnection");
        assert_eq!(name_of(&moved), "touchMovedConnection");
        assert_eq!(name_of(&plain), "connection");
    }

    /// A keyed getter names its result after the key; a key that names
    /// nothing does not.
    #[test]
    fn a_keyed_getter_names_the_value_under_its_key() {
        let (config, delay, coins, plain) = (RcLocal::default(), RcLocal::default(), RcLocal::default(), RcLocal::default());
        let get = |key: &str| RValue::Call(Call::new(
            RValue::Index(Index::new(RValue::Local(config.clone()), string("get"))),
            vec![global("ref"), string(key), number(0.0)],
        ));
        let mut block = Block(vec![
            declare(&config, RValue::Call(Call::new(global("require"), vec![global("Config")]))),
            declare(&delay, get("Transparency_Duration")),
            declare(&coins, method_call(global("ClientStatCache"), "Get", vec![string("Coins")])),
            declare(&plain, get("Value")),
            Statement::Call(Call::new(global("print"), vec![RValue::Local(delay.clone()), RValue::Local(coins.clone()), RValue::Local(plain.clone())])),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&delay), "transparencyDuration");
        assert_eq!(name_of(&coins), "coins");
        assert_ne!(name_of(&plain), "value");
    }

    /// A call through a single-write local alias of a library member names
    /// its result and arguments as a call of the member does:
    /// `local innerScope = Fusion.innerScope` makes `scope` from `outerScope`,
    /// `local floor = math.floor` is as transparent as `math.floor`.
    #[test]
    fn a_call_through_a_member_alias_names_like_the_member() {
        let (fusion, alias, floor, outer, scope, size) =
            (RcLocal::default(), RcLocal::default(), RcLocal::default(), RcLocal::default(), RcLocal::default(), RcLocal::default());
        let mut function = Function::default();
        function.parameters = vec![outer.clone()];
        function.body = Block(vec![
            declare(&scope, RValue::Call(Call::new(RValue::Local(alias.clone()), vec![RValue::Local(outer.clone()), RValue::Local(fusion.clone())]))),
            declare(&size, RValue::Call(Call::new(RValue::Local(floor.clone()), vec![field(&scope, "Size")]))),
            Statement::Call(Call::new(global("print"), vec![RValue::Local(scope.clone()), RValue::Local(size.clone())])),
        ]);
        let f = RcLocal::default();
        let mut block = Block(vec![
            declare(&fusion, RValue::Call(Call::new(global("require"), vec![global("FusionModule")]))),
            declare(&alias, RValue::Index(Index::new(RValue::Local(fusion.clone()), string("innerScope")))),
            declare(&floor, RValue::Index(Index::new(global("math"), string("floor")))),
            declare(&f, closure_of(function)),
            use_local(&f),
        ]);
        name_locals(&mut block, true);
        assert_eq!((name_of(&outer), name_of(&scope), name_of(&size)), ("outerScope".into(), "scope".into(), "size".into()));
    }

    #[test]
    fn saved_api_callees_preserve_argument_roles() {
        for (namespace, member, expected) in [
            (Some("buffer"), "readstring", &["buf", "offset", "count"][..]),
            (Some("buffer"), "writestring", &["buf", "offset", "str", "count"][..]),
            (Some("buffer"), "copy", &["target", "targetOffset", "source", "sourceOffset", "count"][..]),
            (Some("math"), "clamp", &["value", "min", "max"][..]),
            (Some("task"), "delay", &["duration", "callback"][..]),
            (Some("string"), "sub", &["text"][..]),
            (None, "unpack", &["list"][..]),
            (None, "require", &["moduleScript"][..]),
            (None, "error", &["message"][..]),
            (None, "pcall", &["callback"][..]),
        ] {
            let alias = RcLocal::default();
            let parameters: Vec<_> = expected.iter().map(|_| RcLocal::default()).collect();
            let callee = namespace.map_or_else(|| global(member), |namespace| {
                RValue::Index(Index::new(global(namespace), string(member)))
            });
            name_param_fn(parameters.clone(), vec![
                declare(&alias, callee),
                Statement::Call(Call::new(RValue::Local(alias), parameters.iter().cloned().map(RValue::Local).collect())),
            ]);
            assert_eq!(parameters.iter().map(name_of).collect::<Vec<_>>(), expected, "{namespace:?}.{member}");
        }
    }

    #[test]
    fn saved_api_callees_preserve_numeric_and_collection_usage() {
        for (namespace, member, name) in [("buffer", "create", "size"), ("string", "rep", "count")] {
            let (alias, parameter, amount) = (RcLocal::default(), RcLocal::default(), RcLocal::default());
            let mut arguments = vec![RValue::Local(amount.clone())];
            if member == "rep" { arguments.insert(0, string(" ")); }
            name_param_fn(vec![parameter.clone()], vec![
                declare(&alias, RValue::Index(Index::new(global(namespace), string(member)))),
                declare(&amount, RValue::Binary(Binary::new(RValue::Local(parameter.clone()), number(1.0), BinaryOperation::Add))),
                ret(vec![RValue::Call(Call::new(RValue::Local(alias), arguments))]),
            ]);
            assert_eq!(name_of(&parameter), name);
        }
        let (alias, connections) = (RcLocal::default(), RcLocal::default());
        let mut block = Block(vec![
            declare(&alias, RValue::Index(Index::new(global("table"), string("insert")))),
            declare(&connections, RValue::Table(Table::default())),
            Statement::Call(Call::new(RValue::Local(alias.clone()), vec![
                RValue::Local(connections.clone()), method_call(global("signal"), "Connect", vec![global("callback")]),
            ])),
            use_local(&connections),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&connections), "connections");
        let Statement::Call(call) = &block[2] else { panic!() };
        assert!(matches!(&*call.value, RValue::Local(local) if local == &alias));
    }

    #[test]
    fn saved_api_roles_reject_mutation_shadowed_namespace_and_alias_chains() {
        for variant in ["reassigned", "captured_write", "shadowed_namespace", "copy"] {
            let (alias, original, namespace) = (RcLocal::default(), RcLocal::default(), RcLocal::default());
            let parameters: Vec<_> = (0..5).map(|_| RcLocal::default()).collect();
            let mut body = vec![declare(&namespace, global("custom"))];
            body.push(declare(&original, RValue::Index(Index::new(global("buffer"), string("copy")))));
            body.push(declare(&alias, match variant {
                "shadowed_namespace" => RValue::Index(Index::new(RValue::Local(namespace), string("copy"))),
                "copy" => RValue::Local(original),
                _ => RValue::Index(Index::new(global("buffer"), string("copy"))),
            }));
            let overwrite = || Assign::new(vec![LValue::Local(alias.clone())], vec![global("replacement")]).into();
            match variant {
                "reassigned" => body.push(overwrite()),
                "captured_write" => {
                    let callback = RcLocal::default();
                    body.push(declare(&callback, RValue::Closure(Closure {
                        node_origin: Default::default(),
                        function: ByAddress(Arc::new(Mutex::new(Function {
                            body: Block(vec![overwrite()]), ..Function::default()
                        }))),
                        upvalues: vec![Upvalue::Ref(alias.clone())],
                    })));
                    body.push(use_local(&callback));
                }
                _ => {}
            }
            body.push(Statement::Call(Call::new(RValue::Local(alias.clone()), parameters.iter().cloned().map(RValue::Local).collect())));
            name_param_fn(parameters.clone(), body);
            for (parameter, role) in parameters.iter().zip(["target", "targetOffset", "source", "sourceOffset", "count"]) {
                assert_ne!(name_of(parameter), role, "{variant}");
            }
        }
    }

    #[test]
    fn captured_api_alias_keeps_outer_and_parameter_roles_distinct() {
        let (outer_target, alias, callback, target) = (
            RcLocal::default(), RcLocal::default(), RcLocal::default(), RcLocal::default(),
        );
        let function = Function {
            parameters: vec![target.clone()],
            body: Block(vec![
                Statement::Call(Call::new(RValue::Local(alias.clone()), vec![
                    RValue::Local(target.clone()), number(0.0), global("sourceBuffer"), number(0.0), number(1.0),
                ])),
                use_local(&outer_target),
            ]),
            ..Function::default()
        };
        let mut block = Block(vec![
            declare(&outer_target, RValue::Index(Index::new(global("state"), string("target")))),
            declare(&alias, RValue::Index(Index::new(global("buffer"), string("copy")))),
            declare(&callback, RValue::Closure(Closure {
                node_origin: Default::default(), function: ByAddress(Arc::new(Mutex::new(function))),
                upvalues: vec![Upvalue::Copy(alias), Upvalue::Ref(outer_target.clone())],
            })),
            use_local(&callback),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&outer_target), "target");
        assert_eq!(name_of(&target), "target2");
    }

    /// API-slot params: `innerScope(p)` -> `outerScope`, `peek(p)` -> `state`,
    /// `buffer.writeu8(b, o, v)` -> `buffer`/`offset`/`value`, a statement-level
    /// `p:RegisterType(..)` -> `registry`, `p:Add(function ..)` -> `maid`,
    /// `p:LoadAnimation(a)` -> `animator`, `p:IsA` against unrelated classes ->
    /// `instance`, `p.Parent`+`p.Position` -> `instance`, `p[Children]` -> `props`.
    #[test]
    fn param_api_slots_and_receiver_kinds() {
        let (scope, state, buf, off, val, registry, maid, animator, isa, inst, props) = (
            RcLocal::default(),
            RcLocal::default(),
            RcLocal::default(),
            RcLocal::default(),
            RcLocal::default(),
            RcLocal::default(),
            RcLocal::default(),
            RcLocal::default(),
            RcLocal::default(),
            RcLocal::default(),
            RcLocal::default(),
        );
        let children = RcLocal::default();
        let mut inner = Function::default();
        inner.body = Block(vec![]);
        let condition = RValue::Binary(Binary::new(
            method_call(RValue::Local(isa.clone()), "IsA", vec![string("Model")]),
            method_call(RValue::Local(isa.clone()), "IsA", vec![string("Light")]),
            BinaryOperation::Or,
        ));
        let body = vec![
            Statement::Call(Call::new(global("innerScope"), vec![RValue::Local(scope.clone())])),
            Statement::Call(Call::new(global("peek"), vec![RValue::Local(state.clone())])),
            Statement::Call(Call::new(
                RValue::Index(Index::new(global("buffer"), string("writeu8"))),
                vec![
                    RValue::Local(buf.clone()),
                    RValue::Local(off.clone()),
                    RValue::Local(val.clone()),
                ],
            )),
            method_stmt(RValue::Local(registry.clone()), "RegisterType", vec![string("x")]),
            method_stmt(RValue::Local(maid.clone()), "Add", vec![closure_of(inner)]),
            method_stmt(RValue::Local(animator.clone()), "LoadAnimation", vec![global("anim")]),
            Statement::Call(Call::new(global("print"), vec![condition])),
            Statement::Call(Call::new(global("print"), vec![field(&inst, "Parent")])),
            Statement::Call(Call::new(global("print"), vec![field(&inst, "Position")])),
            Statement::Call(Call::new(
                global("print"),
                vec![RValue::Index(Index::new(
                    RValue::Local(props.clone()),
                    RValue::Local(children.clone()),
                ))],
            )),
        ];
        let mut function = Function::default();
        function.parameters = vec![
            scope.clone(),
            state.clone(),
            buf.clone(),
            off.clone(),
            val.clone(),
            registry.clone(),
            maid.clone(),
            animator.clone(),
            isa.clone(),
            inst.clone(),
            props.clone(),
        ];
        function.body = Block(body);
        let f = RcLocal::default();
        let mut block = Block(vec![
            declare(
                &children,
                RValue::Index(Index::new(global("Fusion"), string("Children"))),
            ),
            use_local(&children),
            declare(&f, closure_of(function)),
            use_local(&f),
        ]);
        name_locals(&mut block, true);
        assert_eq!(name_of(&scope), "outerScope");
        assert_eq!(name_of(&state), "state");
        assert_eq!(name_of(&buf), "buf");
        assert_eq!(name_of(&off), "offset");
        assert_eq!(name_of(&val), "value");
        assert_eq!(name_of(&registry), "registry");
        assert_eq!(name_of(&maid), "maid");
        assert_eq!(name_of(&animator), "animator");
        assert_eq!(name_of(&isa), "instance");
        assert_eq!(name_of(&inst), "instance2");
        assert_eq!(name_of(&props), "props");
    }

    /// `Instance:HasTag(tag)` names the argument `tag`; `CollectionService:HasTag(
    /// instance, tag)` names its two arguments by role.
    #[test]
    fn has_tag_arity_distinguishes_receiver_kind() {
        let (tag, inst, tag2) = (RcLocal::default(), RcLocal::default(), RcLocal::default());
        name_param_fn(
            vec![tag.clone(), inst.clone(), tag2.clone()],
            vec![
                method_stmt(global("part"), "HasTag", vec![RValue::Local(tag.clone())]),
                method_stmt(
                    global("CollectionService"),
                    "HasTag",
                    vec![RValue::Local(inst.clone()), RValue::Local(tag2.clone())],
                ),
            ],
        );
        assert_eq!(name_of(&tag), "tag");
        assert_eq!(name_of(&inst), "instance");
        assert_eq!(name_of(&tag2), "tag2");
    }

    fn require(module: &str) -> RValue {
        call(global("require"), vec![RValue::Index(Index::new(global("script"), string(module)))])
    }

    fn member(base: RValue, key: &str) -> RValue {
        RValue::Index(Index::new(base, string(key)))
    }

    /// A chunk-root alias of a handle's PascalCase member keeps its source
    /// spelling; a lowercase key, a non-handle base and any alias inside a
    /// function stay camelCase.
    #[test]
    fn root_aliases_of_handles_keep_their_source_spelling() {
        let (fusion, children, scoped, character, humanoid, shared, inner) = (
            RcLocal::default(), RcLocal::default(), RcLocal::default(), RcLocal::default(),
            RcLocal::default(), RcLocal::default(), RcLocal::default(),
        );
        let mut function = Function::default();
        function.body = Block(vec![declare(&inner, member(fusion.clone().into(), "Children")), use_local(&inner)]);
        let mut block = Block(vec![
            declare(&fusion, require("Fusion")),
            declare(&children, member(fusion.clone().into(), "Children")),
            declare(&scoped, member(fusion.clone().into(), "scoped")),
            declare(&character, member(global("player"), "Character")),
            declare(&humanoid, method_call(character.clone().into(), "WaitForChild", vec![string("Humanoid")])),
            declare(&shared, method_call(global("game"), "WaitForChild", vec![string("Shared")])),
            Statement::Call(Call::new(global("run"), vec![closure_of(function)])),
        ]);
        for local in [&fusion, &children, &scoped, &character, &humanoid, &shared] {
            block.0.push(use_local(local));
        }
        name_locals(&mut block, true);
        assert_eq!(name_of(&fusion), "Fusion");
        assert_eq!(name_of(&children), "Children");
        assert_eq!(name_of(&scoped), "scoped");
        assert_eq!(name_of(&character), "character");
        assert_eq!(name_of(&humanoid), "humanoid");
        assert_eq!(name_of(&shared), "Shared");
        assert_eq!(name_of(&inner), "children");
    }

    /// As roblox-ts writes them: what it loads, what it takes of it, a class.
    #[test]
    fn roblox_ts_modules_and_classes_keep_their_names() {
        let [ts, react, layout, rect, icon, class, object] = std::array::from_fn(|_| RcLocal::default());
        let import = |arguments: Vec<RValue>| call(member(ts.clone().into(), "import"), [vec![global("script")], arguments].concat());
        let package = call(member(ts.clone().into(), "getModule"), vec![global("script"), string("@rbxts"), string("react-roblox")]);
        let mut text = Function::default();
        text.body = Block(vec![Return::new(vec![string("SelectTest")]).into()]);
        let metatable = RValue::Table(crate::Table(vec![(Some(string("__tostring")), closure_of(text))], Default::default(), Default::default()));
        let mut new = Function::default();
        new.body = Block(vec![
            declare(&object, call(global("setmetatable"), vec![crate::Table::default().into(), class.clone().into()])),
            Return::new(vec![Binary::new(method_call(object.clone().into(), "constructor", vec![]), object.clone().into(), BinaryOperation::Or).into()]).into(),
        ]);
        let mut class_declaration = Assign::new(vec![class.clone().into()], vec![]);
        class_declaration.prefix = true;
        let mut block = Block(vec![
            class_declaration.into(),
            declare(&ts, RValue::Index(Index::new(global("_G"), global("script")))),
            declare(&react, import(vec![member(package, "out")])),
            declare(&layout, import(vec![global("script"), string("Helpers"), string("layout.helper")])),
            declare(&rect, member(layout.clone().into(), "Rect")),
            declare(&icon, member(import(vec![global("script"), string("Surface")]), "Icon")),
            Assign::new(vec![class.clone().into()], vec![call(global("setmetatable"), vec![crate::Table::default().into(), metatable])]).into(),
            Statement::Call(Call::new(global("run"), vec![closure_of(new)])),
        ]);
        for local in [&ts, &react, &rect, &icon, &class] {
            block.0.extend([use_local(local), use_local(local)]);
        }
        name_locals(&mut block, true);
        let names = [&ts, &react, &layout, &rect, &icon, &class, &object].map(name_of);
        assert_eq!(names, ["TS", "ReactRoblox", "_layout_helper", "Rect", "Icon", "SelectTest", "self"]);
    }

    /// An unused declaration still evaluates its value, so strong evidence
    /// names it: the source spelling for a chunk header import, `_` and the
    /// hint inside a function. Tuple slots stay `_`.
    #[test]
    fn unused_declarations_are_named_for_what_they_read() {
        // Only the block may hold an unused local, or it is not unused.
        let (fusion, value, data) = (RcLocal::default(), RcLocal::default(), RcLocal::default());
        let mut tuple = Assign::new(
            vec![LValue::Local(RcLocal::default()), LValue::Local(value.clone())],
            vec![call(global("pair"), vec![])],
        );
        tuple.prefix = true;
        let mut function = Function::default();
        function.parameters = vec![data.clone()];
        function.body = Block(vec![
            declare(&RcLocal::default(), member(data.clone().into(), "Player")),
            declare(&RcLocal::default(), member(data.clone().into(), "G")),
            tuple.into(),
            use_local(&value),
        ]);
        let mut block = Block(vec![
            declare(&fusion, require("Fusion")),
            declare(&RcLocal::default(), member(fusion.clone().into(), "OnEvent")),
            Statement::Call(Call::new(global("run"), vec![closure_of(function)])),
        ]);
        drop((fusion, value, data));
        name_locals(&mut block, true);
        let text = block.to_string();
        assert!(text.contains("local OnEvent = Fusion.OnEvent"), "{text}");
        assert!(text.contains("local _player = p.Player"), "{text}");
        // `G` spells `g`: never the global `_G`.
        assert!(text.contains("local _g = p.G"), "{text}");
        assert!(text.contains("local _, v = pair()"), "{text}");
    }

    /// `xpcall`'s results read as `pcall`'s; nested loop counters as `i`, `j`,
    /// `k`; builtin-spelled keys as their alternatives, while an alias of the
    /// builtin keeps its spelling (counted here, while the global is read).
    #[test]
    fn xpcall_loops_and_builtin_spellings() {
        let (ok, result, outer, middle, kind, alias) = (
            RcLocal::default(), RcLocal::default(), RcLocal::default(), RcLocal::default(),
            RcLocal::default(), RcLocal::default(),
        );
        let mut protected = Assign::new(
            vec![LValue::Local(ok.clone()), LValue::Local(result.clone())],
            vec![call(global("xpcall"), vec![global("work"), global("handler")])],
        );
        protected.prefix = true;
        let inner_loop = Statement::NumericFor(Box::new(NumericFor::new(
            number(1.0), number(2.0), number(1.0), middle.clone(),
            Block(vec![Statement::Call(Call::new(global("print"), vec![outer.clone().into(), middle.clone().into()]))]),
        )));
        let mut block = Block(vec![
            protected.into(),
            Statement::NumericFor(Box::new(NumericFor::new(number(1.0), number(2.0), number(1.0), outer.clone(), Block(vec![inner_loop])))),
            declare(&kind, member(global("data"), "Type")),
            declare(&alias, global("type")),
        ]);
        for local in [&ok, &result, &kind, &alias] {
            block.0.push(use_local(local));
        }
        name_locals(&mut block, true);
        assert_eq!((name_of(&ok), name_of(&result)), ("success".into(), "result".into()));
        assert_eq!((name_of(&outer), name_of(&middle)), ("i".into(), "j".into()));
        assert_eq!(name_of(&kind), "kind");
        assert_eq!(name_of(&alias), "type2");
        assert_eq!(alias.0 .0.lock().namer_stem(), Some(("type", 2)));
    }
}
