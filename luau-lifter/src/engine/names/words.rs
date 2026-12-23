//! Words: how a key, a class or a callee is spelled as the name of a variable,
//! and the few lists of English and Luau words that decide it. Pure functions
//! of text. Text of the input is untrusted: only letters, digits and `_` get
//! through, never a keyword, and at most [`LONGEST`] of them are read.

/// The longest name derived from a string.
const LONGEST: usize = 128;

/// Globals no guess may take, even where the script never reads them: a local
/// `math` reads as the library. Names sources give their own variables
/// (`task`, `time`, `delay`, `wait`, `vector`) are not among them. Sorted.
const BUILTINS: [&str; 50] = [
    "CFrame", "Color3", "Enum", "Instance", "UDim", "UDim2", "Vector2", "Vector3", "_ENV", "_G", "_VERSION", "assert",
    "bit32", "buffer", "coroutine", "debug", "error", "game", "getfenv", "getmetatable", "ipairs", "math", "newproxy",
    "next", "os", "pairs", "pcall", "plugin", "print", "rawequal", "rawget", "rawlen", "rawset", "require", "script",
    "select", "setfenv", "setmetatable", "shared", "string", "table", "tonumber", "tostring", "type", "typeof",
    "unpack", "utf8", "warn", "workspace", "xpcall",
];

/// By length and first letter: most names are none of them.
const SHAPES: u128 = {
    let (mut shapes, mut at) = (0, 0);
    while at < BUILTINS.len() {
        shapes |= shape(BUILTINS[at].as_bytes());
        at += 1;
    }
    shapes
};

const fn shape(name: &[u8]) -> u128 {
    match name {
        [] => 0,
        [first, ..] => 1 << ((*first as usize + name.len() * 11) % 128),
    }
}

pub(super) fn builtin(name: &str) -> bool {
    SHAPES & shape(name.as_bytes()) != 0 && BUILTINS.binary_search(&name).is_ok()
}

/// What a guess is called instead of a builtin: the usual short word, else the
/// word in Pascal case (`shared` -> `Shared`, the folder).
pub(super) fn beside_builtin(name: &str) -> Option<String> {
    let other = match name {
        "error" => "err".into(),
        "type" => "kind".into(),
        "next" => "nextNode".into(),
        "string" => "str".into(),
        "table" => "tbl".into(),
        "select" => "selection".into(),
        "buffer" => "buf".into(),
        _ => capitalized(name),
    };
    (!builtin(&other)).then_some(other)
}

pub(super) use crate::engine::program::is_name as legal;

pub(super) fn upper(c: char) -> bool {
    c.is_ascii_uppercase()
}

pub(super) fn capitalized(name: &str) -> String {
    let mut name = name.to_owned();
    if let Some(first) = name.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    name
}

/// Two names as one, spelled as the second is: `maxSize`, `rootCFrame`,
/// `last_tick_rate`.
pub(super) fn joined(first: &str, second: &str) -> String {
    if second.contains('_') && !second.contains(upper) {
        return format!("{first}_{second}");
    }
    for (lower, spelled) in [("cframe", "CFrame"), ("udim", "UDim")] {
        if let Some(rest) = second.strip_prefix(lower) {
            return format!("{first}{spelled}{rest}");
        }
    }
    first.to_owned() + &capitalized(second)
}

pub(super) fn uncapitalized(name: &str) -> String {
    let mut name = name.to_owned();
    if let Some(first) = name.get_mut(..1) {
        first.make_ascii_lowercase();
    }
    name
}

/// `part2` is `part` with a counter, `v7` is `v`.
pub(super) fn uncounted(name: &str) -> &str {
    name.trim_end_matches(|c: char| c.is_ascii_digit())
}

/// The names of variables nothing is known of: `v`, `p`, counted or not.
pub(super) fn generated(name: &str) -> bool {
    matches!(uncounted(name), "v" | "p")
}

/// A field `_light` holds a light: the `_` says private, not what it is. Kept
/// where it is the whole word (`_x`, `__index`).
pub(super) fn public(name: &str) -> &str {
    match name.strip_prefix('_') {
        Some(rest) if rest.len() >= 2 && rest.starts_with(|c: char| c.is_ascii_alphabetic()) => rest,
        _ => name,
    }
}

/// A name no guess may have.
pub(super) fn taken(name: &str) -> bool {
    matches!(name, "_" | "self") || !legal(name.as_bytes())
}

/// The variable that holds the `Player`.
pub(super) fn one_of(name: &str) -> Option<String> {
    camel(name)
}

/// The letters of a string as they are spelled.
pub(super) fn kept(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    if raw.len() <= LONGEST
        && !bytes.first()?.is_ascii_digit()
        && bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_')
    {
        return (!taken(raw)).then(|| raw.to_owned());
    }
    let mut letters = raw.bytes().take(LONGEST).filter(|b| b.is_ascii_alphanumeric() || *b == b'_').peekable();
    let mut name = String::with_capacity(raw.len().min(LONGEST) + 1);
    if letters.peek()?.is_ascii_digit() {
        name.push('_');
    }
    name.extend(letters.map(char::from));
    (!taken(&name)).then_some(name)
}

pub(super) fn pascal(raw: &str) -> Option<String> {
    kept(raw).map(|name| capitalized(&name))
}

/// The name of a variable that holds what the string names: lower camel case
/// without the private `_`.
pub(super) fn camel(raw: &str) -> Option<String> {
    let mut name = kept(public(raw))?;
    lower_first_word(&mut name);
    (!taken(&name)).then_some(name)
}

/// A run of capitals is one word (`UIListLayout` -> `uiListLayout`, `IDs` ->
/// `ids`), a constant stays (`DEFAULT_BRUSH`, `MAX_retryCount`, `HTTP2`), and
/// two Roblox types are spelled as everybody does (`cframe`, `udim2`).
fn lower_first_word(name: &mut str) {
    let start = name.len() - name.trim_start_matches('_').len();
    let text = &mut name[start..];
    let word = text.as_bytes();
    if word.first().is_none_or(u8::is_ascii_lowercase) {
        return;
    }
    if !word.iter().any(u8::is_ascii_lowercase) {
        let letters = word.iter().filter(|b| b.is_ascii_alphabetic()).take(3).count();
        if !word.contains(&b'_') && !(letters == 3 && word.iter().any(u8::is_ascii_digit)) {
            text.make_ascii_lowercase();
        }
        return;
    }
    if let Some(at) = word.iter().position(|&b| b == b'_')
        && !word[..at].iter().any(u8::is_ascii_lowercase)
    {
        return;
    }
    for prefix in ["CFrame", "UDim"] {
        if text.starts_with(prefix) {
            text[..prefix.len()].make_ascii_lowercase();
            return;
        }
    }
    let run = word.iter().take_while(|b| b.is_ascii_uppercase()).count();
    // The s of a plural belongs to the acronym: `NPCsFolder`.
    let plural = word.get(run) == Some(&b's') && !word.get(run + 1).is_some_and(u8::is_ascii_lowercase);
    let next_word = run > 1 && word.get(run).is_some_and(u8::is_ascii_lowercase) && !plural;
    text[..run - usize::from(next_word)].make_ascii_lowercase();
}

pub(super) fn constant(name: &str) -> bool {
    name.contains(upper) && name.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

/// `MAX_SPEED` as the name of something that is not always the same.
pub(super) fn no_constant(name: &str) -> Option<String> {
    camel(&name.to_ascii_lowercase().split('_').map(capitalized).collect::<String>())
}

/// The name of a class or a module: `Maid`, `RxBinderUtils`.
pub(super) fn type_like(name: &str) -> bool {
    legal(name.as_bytes()) && name.starts_with(upper) && name.contains(|c: char| c.is_ascii_lowercase())
}

/// Words that say nothing about a thing but that it is there.
const VAGUE_KEYS: [&str; 9] = ["value", "val", "data", "item", "key", "index", "type", "result", "arg"];

pub(super) fn vague_key(key: &str) -> bool {
    key.len() < 7 && VAGUE_KEYS.iter().any(|vague| key.eq_ignore_ascii_case(vague))
}

/// What a value stored under `key` is called: without the private `_` and the
/// number of a type or a place (`BackgroundColor3`, `icon_0`). `Err` for a key
/// that says too little.
pub(super) fn of_key(key: &str) -> Result<String, Option<String>> {
    let mut name = camel(key.trim_start_matches('_')).ok_or(None)?;
    let stem = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '_');
    // `Part0` and `Part1` are two ends of one thing.
    let end = matches!(&name[stem.len()..], "0" | "1");
    if stem.len() >= 2 && stem.len() < name.len() && !end && !taken(stem) {
        name.truncate(stem.len());
    }
    if VAGUE_KEYS.contains(&name.as_str()) {
        Err(Some(name))
    } else if name.len() < 2 && !part(&name) || shouts(key) {
        Err(None)
    } else {
        Ok(name)
    }
}

/// The letters everybody has for an axis, a side, a color or the time.
fn part(letter: &str) -> bool {
    matches!(letter, "x" | "y" | "z" | "w" | "h" | "r" | "g" | "b" | "t")
}

/// `EXTREMELY_DANGEROUS_usedAsValue`: a warning, no name.
fn shouts(key: &str) -> bool {
    key.contains('_') && key.split('_').any(|word| word.len() > 1 && !word.bytes().any(|b| b.is_ascii_lowercase()))
}

/// A string something is looked up by: `"EmitDelay"`, `"Transparency_Duration"`,
/// the end of `"Settings.Volume"`, but not `"rbxassetid://1"`.
pub(super) fn of_lookup(path: &str) -> Option<String> {
    let mut parts = path.split(['.', '/']).rev();
    let key = parts.next()?;
    if !parts.all(|part| legal(part.as_bytes())) {
        return None;
    }
    if !key.starts_with(|c: char| c.is_ascii_alphabetic()) || !legal(key.as_bytes()) {
        return None;
    }
    if constant(key) {
        return no_constant(key).and_then(|key| of_key(&key).ok());
    }
    let mut parts = key.split('_').filter(|part| !part.is_empty());
    let first = parts.next()?.to_owned();
    of_key(&parts.fold(first, |name, part| name + &capitalized(part))).ok()
}

/// Words that stand apart as one name: `"Left Arm"`, `"iris_Text"`. Two
/// numbers stay two (`"Hit_01 (2)"`).
pub(super) fn of_title(title: &str) -> Option<String> {
    let mut parts = title.split(|c: char| !c.is_ascii_alphanumeric()).filter(|part| !part.is_empty());
    let first = parts.next()?.to_owned();
    let digit = |c: char| c.is_ascii_digit();
    camel(&parts.fold(first, |name, part| {
        let between = if name.ends_with(digit) && part.starts_with(digit) { "_" } else { "" };
        name + between + &capitalized(part)
    }))
        .filter(|name| name.len() > 1 && name.len() <= 32 && !name.starts_with('_'))
}

/// What loads a module by its name.
pub(super) fn loader(name: &str) -> bool {
    matches!(name, "load" | "Load" | "import" | "Import" | "include" | "loadModule" | "LoadModule" | "getModule"
        | "GetModule" | "requireModule" | "loadLibrary" | "LoadLibrary" | "getController" | "GetController"
        | "getService") || name.eq_ignore_ascii_case("require")
}

/// The last part of what a loader is asked for: `"package:Promise"`, `"Shared/Util"`.
pub(super) fn of_loaded(path: &str) -> Option<String> {
    let name = path.rsplit([':', '/', '.', '\\']).next()?;
    if name.starts_with(|c: char| c.is_ascii_alphabetic()) && legal(name.as_bytes()) { kept(name) } else { None }
}

/// The module of `require("@pkg/React")`, `require("./Util/init.luau")`.
pub(super) fn of_path(path: &str) -> Option<String> {
    let mut parts = path.rsplit('/')
        .map(|part| part.strip_suffix(".luau").or_else(|| part.strip_suffix(".lua")).unwrap_or(part));
    let name = parts.find(|part| *part != "init")?.trim_start_matches('@');
    if name.contains('-') {
        return script_module_hint(name);
    }
    if name.starts_with(|c: char| c.is_ascii_alphabetic()) { kept(name) } else { None }
}

/// `isGraphicsDisabled` asks for `GraphicsDisabled`. `can` and `should` leave
/// an order (`canEdit`), so they say nothing.
pub(super) fn of_predicate(name: &str) -> Option<&str> {
    ["is", "has"].iter().find_map(|verb| name.strip_prefix(verb)).filter(|rest| rest.starts_with(upper))
}

/// `useFavorites` of React gives the favorites. What the hooks of React itself
/// give is named by what they are given.
pub(super) fn of_hook(name: &str) -> Option<&str> {
    name.strip_prefix("use_").or_else(|| name.strip_prefix("use")).filter(|rest| {
        (rest.starts_with(upper) || name.starts_with("use_"))
            && !matches!(*rest, "Memo" | "Effect" | "LayoutEffect" | "Selector" | "Reducer" | "State" | "Callback")
    })
}

/// `button` of `ButtonFactory.create()`. The verb is as common in a box of
/// tools, whose name says nothing of what it creates.
pub(super) fn of_factory(name: &str) -> Option<String> {
    let made = name.strip_suffix("Factory").or_else(|| name.strip_suffix("Builder")).unwrap_or(name);
    if !type_like(made) || of_tools(made) { None } else { camel(made) }
}

/// Whether a name is that of a box of functions, not of a kind of thing.
pub(super) fn of_tools(name: &str) -> bool {
    ["Util", "Utils", "Utility", "Helper", "Helpers", "Service", "Manager", "Controller", "Handler", "Library", "Lib",
        "Module", "Functions", "System", "Client", "Server", "Shared", "Cmds", "Commands", "Constants"]
        .iter().any(|end| name.ends_with(end))
}

/// Verbs whose object is what the call gives: `getOwnPlot`, `createButton`.
/// Not `summarize` (a summary of a status is no status), nor verbs that act
/// (`apply`, `update`). `getOrCreateFXPart` is one phrase.
fn made_by(name: &str) -> Option<&str> {
    for phrase in ["getOr", "findOr", "getAnd", "findAnd"] {
        if let Some(rest) = name.strip_prefix(phrase).filter(|rest| rest.starts_with(upper)) {
            let verbs = ["Create", "Make", "Build", "Get", "Find", "Spawn", "WaitFor"];
            return noun(verbs.iter().find_map(|verb| rest.strip_prefix(verb)).unwrap_or(rest));
        }
    }
    let (verb, rest) = name.split_at(name.find(upper)?);
    if matches!(verb, "get" | "find" | "create" | "clone" | "resolve" | "ensure" | "build" | "make" | "normalize") {
        noun(rest)
    } else {
        None
    }
}

/// Verbs of methods whose object is what they give: `NextNumber`,
/// `ToObjectSpace`. The value of an expression or the size of a text is
/// something else.
fn given_by(name: &str) -> Option<&str> {
    let (verb, rest) = name.split_at(name.find(upper)?);
    if matches!(verb, "add" | "next" | "to" | "compute" | "calculate" | "load" | "fetch" | "read" | "parse" | "render" | "spawn"
        | "generate" | "request" | "query" | "select" | "pick" | "choose" | "derive" | "extract" | "collect" | "gather"
        | "lookup" | "search" | "detect" | "determine" | "evaluate" | "measure" | "sample" | "allocate" | "register"
        | "compose" | "new" | "open" | "acquire" | "obtain" | "retrieve" | "wrap" | "as" | "decode" | "encode"
        | "expect" | "convert" | "calc") && !matches!(rest, "Text" | "Expr" | "Expression" | "Node")
    {
        noun(rest)
    } else {
        None
    }
}

/// `cloneFromNode`, `andThen`: a rest that starts with a connective qualifies
/// something else, it names nothing.
fn noun(rest: &str) -> Option<&str> {
    let end = rest.strip_prefix(upper)?.find(upper).map_or(rest.len(), |at| at + 1);
    let connective = matches!(rest[..end].to_ascii_lowercase().as_str(), "and" | "or" | "from" | "to" | "with" | "by"
        | "of" | "in" | "for" | "on" | "into" | "out" | "off" | "via" | "at" | "as" | "where" | "when" | "the" | "a");
    (!connective).then_some(rest)
}

/// `PlayerFromCharacter`, `TrackForAnimator` without what they are looked up by. A
/// place alone says something (`ClosestPointOnPath`).
pub(super) fn unqualified(name: &str) -> &str {
    let word = |at: usize, word: &str| {
        name[at..].strip_prefix(word).is_some_and(|rest| rest.starts_with(upper)) && !name[..at].ends_with("Wait")
    };
    (3..name.len())
        .filter(|&at| name.as_bytes()[at].is_ascii_uppercase())
        .find(|&at| ["From", "With", "By", "For"].iter().any(|by| word(at, by))
            || word(at, "On") && (at..name.len()).any(|at| name.is_char_boundary(at) && word(at, "With")))
        .map_or_else(|| name.strip_suffix("For").filter(|rest| rest.len() > 2).unwrap_or(name), |at| &name[..at])
}

/// What a function named for what it gets or makes gives back: `ownPlot` of
/// `getOwnPlot`, `track` of `loadTrack`, `item` of `findItemByName`.
pub(super) fn of_maker(callee: &str) -> Option<String> {
    Some(maker(callee)?.0)
}

/// The same, and whether the verb is one of those that always give it.
pub(super) fn maker(callee: &str) -> Option<(String, bool)> {
    let callee = uncapitalized(public(callee));
    // `tryGetPlayer` gives one or none.
    let callee = match callee.strip_prefix("try").filter(|rest| rest.starts_with(upper)) {
        Some(rest) => uncapitalized(rest),
        None => callee,
    };
    // `get_weight_table`.
    let callee = if callee.contains('_') && !callee.contains(upper) { of_title(&callee)? } else { callee };
    let made = made_by(&callee);
    let rest = made.or_else(|| given_by(&callee))?;
    let noun = if callee.starts_with("get") || callee.starts_with("find") { unqualified(rest) } else { rest };
    // An acronym alone (`toCF`) would read as a constant.
    let name = if noun.bytes().any(|b| b.is_ascii_lowercase()) { camel(noun) } else { camel(&noun.to_ascii_lowercase()) };
    Some((name?, made.is_some()))
}

/// What a function named like a type builds: `FrameClock()`, `PropertyOf()`.
pub(super) fn of_type_call(callee: &str) -> Option<String> {
    if !callee.starts_with(upper) || !callee.contains(|c: char| c.is_ascii_lowercase()) {
        return None;
    }
    let callee = uncapitalized(callee);
    if acts(words(&callee).next()?) {
        return None;
    }
    let noun = made_by(&callee).or_else(|| of_predicate(&callee)).unwrap_or(&callee);
    let cut = ["New", "Of"].iter().find_map(|end| noun.strip_suffix(end).filter(|rest| rest.len() > 1));
    camel(cut.unwrap_or(noun))
}

/// What a verb that changes a value makes of it. Case of the first letter aside.
pub(super) fn result_of(verb: &str) -> Option<&'static str> {
    Some(match uncapitalized(verb).as_str() {
        "merge" | "deepMerge" | "shallowMerge" => "merged",
        "clone" | "deepClone" | "shallowClone" => "clone",
        "copy" | "deepCopy" | "shallowCopy" => "copy",
        "sort" => "sorted",
        "format" => "formatted",
        "filter" => "filtered",
        "map" => "mapped",
        "parse" => "parsed",
        "load" => "loaded",
        "fetch" => "fetched",
        "split" => "parts",
        "join" => "joined",
        "trim" => "trimmed",
        "round" => "rounded",
        "clamp" => "clamped",
        "lerp" => "lerped",
        "reverse" => "reversed",
        "shuffle" => "shuffled",
        "flatten" => "flattened",
        "encode" => "encoded",
        "jSONEncode" => "json",
        "jSONDecode" => "decoded",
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

/// What a function gives that is named for a change and what it changes:
/// `sortedItems` of `sortItems`, `formattedTime` of `format_time`.
pub(super) fn of_change(callee: &str) -> Option<String> {
    let mut parts = words(public(callee));
    let done = result_of(parts.next()?).filter(|done| participle(done))?;
    // `snapPointToPlane` gives a point, `mergeDeep` says how.
    let what = |word: &&str| {
        noun(&capitalized(word)).is_some() && !matches!(uncapitalized(word).as_str(), "deep" | "shallow" | "async" | "all"
            | "recursive" | "down" | "up")
    };
    let rest: Vec<_> = parts.take_while(what).collect();
    if rest.is_empty() || rest.len() > 2 {
        return None;
    }
    let snake = !callee.contains(upper);
    Some(rest.into_iter().fold(done.to_owned(), |name, word| if snake { name + "_" + word } else { name + &capitalized(word) }))
}

/// Whether a result of [`result_of`] tells what was done, not what it is: a
/// list of them is no `mergeds`.
pub(super) fn participle(name: &str) -> bool {
    name.ends_with("ed") || name == "chosen"
}

/// Verbs that act and the operations of number libraries: what they give is
/// not "a fire" and not "a band".
fn acts(verb: &str) -> bool {
    matches!(verb, "invoke" | "fire" | "destroy" | "set" | "add" | "remove" | "update" | "apply" | "play" | "stop"
        | "pause" | "resume" | "wait" | "connect" | "disconnect" | "clear" | "reset" | "save" | "send" | "emit"
        | "register" | "unregister" | "bind" | "unbind" | "call" | "run" | "start" | "init" | "initialize" | "push"
        | "pop" | "insert" | "append" | "prepend" | "attach" | "detach" | "move" | "show" | "hide" | "toggle"
        | "enable" | "disable" | "cancel" | "kick" | "ban" | "teleport" | "print" | "warn" | "log" | "sub" | "gsub"
        | "gmatch" | "find" | "rep" | "byte" | "len" | "get" | "put" | "delete" | "dispose" | "cleanup" | "clean"
        | "close" | "open" | "notify" | "dispatch" | "trigger" | "listen" | "subscribe" | "unsubscribe" | "mount"
        | "unmount" | "refresh" | "reload" | "flush" | "tick" | "step" | "advance" | "execute" | "exec" | "perform"
        | "do" | "process" | "handle" | "on" | "once" | "await" | "yield" | "suspend" | "throw" | "raise" | "error"
        | "assert" | "check" | "verify" | "test" | "ensure" | "require" | "use" | "try" | "catch" | "finally" | "then"
        | "defer" | "delay" | "schedule" | "queue" | "enqueue" | "dequeue" | "publish" | "broadcast" | "replicate"
        | "sync" | "animate" | "change" | "modify" | "mutate" | "configure" | "setup" | "install" | "uninstall"
        | "write" | "read" | "seek" | "scan" | "walk" | "visit" | "iterate" | "loop" | "repeat" | "retry" | "abort"
        | "exit" | "quit" | "kill" | "spawn" | "respawn" | "restore" | "backup" | "store" | "focus" | "blur" | "select"
        | "deselect" | "highlight" | "draw" | "paint" | "erase" | "validate" | "sanitize" | "bump" | "increment"
        | "decrement" | "accumulate" | "watch" | "observe" | "poll" | "ping" | "post" | "patch" | "make" | "create"
        | "build" | "new" | "destruct" | "construct" | "release" | "acquire" | "lock" | "unlock" | "grant" | "revoke"
        | "give" | "take" | "drop" | "pick" | "equip" | "unequip" | "cast" | "reject" | "fulfill" | "finish"
        | "complete" | "begin" | "end" | "peek" | "seed" | "activate" | "deactivate" | "trace" | "debug" | "prepare"
        | "compose" | "invalidate" | "mark" | "unmark" | "tag" | "untag" | "swap" | "exchange" | "replace" | "assign"
        | "reconcile" | "render" | "consume" | "produce" | "collect" | "gather" | "dump" | "eval" | "expect" | "tokenize" | "sign"
        | "band" | "bor" | "bxor" | "bnot" | "btest" | "shl" | "shr" | "lshift" | "rshift" | "arshift" | "lrotate"
        | "rrotate" | "extract" | "mul" | "div" | "idiv" | "mod" | "pow" | "neg" | "eq" | "ne" | "lt" | "le" | "gt"
        | "ge" | "cmp" | "ctz" | "clz")
}

/// The callee read as what it gives: `scope:Computed(fn)` a `computed`,
/// `rng:NextNumber()` a `number`, `x:Fire()` nothing.
pub(super) fn of_callee(name: &str) -> Option<String> {
    let name = public(name);
    if let Some(rest) = of_predicate(name) {
        return camel(rest);
    }
    let lowered = uncapitalized(name);
    if let Some(noun) = of_maker(name) {
        return Some(noun);
    }
    // `mergeDeep` gives something merged, whatever else it says.
    if let Some(result) = result_of(name).or_else(|| result_of(words(name).next()?).filter(|done| participle(done))) {
        return Some(result.to_owned());
    }
    let verb = words(&lowered).next()?;
    // The rest of a word that starts with a verb is no noun either.
    if name.len() < 3 || acts(&lowered) || acts(verb) || made_by(&(verb.to_owned() + "X")).is_some()
        || given_by(&(verb.to_owned() + "X")).is_some() || noun(&capitalized(name)).is_none()
    {
        return None;
    }
    camel(name.strip_suffix("Of").or_else(|| name.strip_suffix("By")).filter(|rest| !rest.is_empty()).unwrap_or(name))
}

/// Whether a function is one that is called again for every frame.
pub(super) fn steps(function: &str) -> bool {
    let mut words = words(function).map(uncapitalized).skip_while(|word| word == "on");
    words.next().is_some_and(|verb| {
        matches!(verb.as_str(), "update" | "step" | "stepped" | "tick" | "heartbeat" | "render" | "animate" | "simulate")
    })
}

/// Whether a function says how far something is after a share of its time.
pub(super) fn eases(function: &str) -> bool {
    let mut words = words(function).map(uncapitalized).peekable();
    // `toQuart` measures.
    words.peek().is_some_and(|word| word != "to") && words.any(|word| {
        matches!(word.as_str(), "ease" | "easing" | "bezier" | "lerp" | "quad" | "cubic" | "quart" | "quint" | "sine"
            | "expo" | "circ" | "elastic" | "bounce" | "back" | "linear" | "quadratic" | "quartic" | "quintic"
            | "exponential" | "circular")
    })
}

/// A field that adds up time.
pub(super) fn timer(field: &str) -> bool {
    words(field).last().is_some_and(|word| {
        matches!(uncapitalized(word).as_str(), "time" | "elapsed" | "timer" | "clock" | "accumulator" | "accumulated" | "age")
    })
}

/// What a setter sets: `color` of `SetColor`.
pub(super) fn of_setter(function: &str) -> Option<String> {
    let name = function.strip_prefix("Set").or_else(|| function.strip_prefix("set"))?;
    if name.starts_with(upper) && legal(name.as_bytes()) { one_of(name) } else { None }
}

/// What a check says it checks: `player` of "Bad player", or the word in
/// backticks.
pub(super) fn of_message(message: &str) -> Option<(String, u8)> {
    if let Some((complaint, name)) = message.split_once(' ')
        && matches!(complaint, "Bad" | "No" | "Missing" | "Invalid") && legal(name.as_bytes())
    {
        return Some((one_of(name)?, 49));
    }
    let mut parts = message.split('`').skip(1);
    let name = parts.next()?;
    (parts.next().is_some() && parts.next().is_none() && legal(name.as_bytes()) && !taken(name) && name.len() <= 64)
        .then(|| (name.to_owned(), 93))
}

/// The class a variable was tested for, as its name.
pub(super) fn of_class(class: &str) -> Option<String> {
    Some(match class {
        "BasePart" | "Part" | "MeshPart" | "UnionOperation" => "part".into(),
        "Script" | "LocalScript" => "script".into(),
        "GuiButton" | "TextButton" | "ImageButton" => "button".into(),
        "TextLabel" => "label".into(),
        "ImageLabel" => "image".into(),
        "ParticleEmitter" => "emitter".into(),
        "PointLight" | "SpotLight" | "SurfaceLight" => "light".into(),
        other => return camel(other),
    })
}

/// What classes that are tested one after the other have in common.
pub(super) fn family(class: &str) -> &str {
    match class {
        "BasePart" | "Part" | "MeshPart" | "UnionOperation" => "part",
        "Script" | "LocalScript" | "ModuleScript" | "BaseScript" => "script",
        "ParticleEmitter" | "Beam" | "Trail" => "effect",
        "GuiObject" | "GuiButton" | "TextButton" | "ImageButton" | "Frame" | "ScrollingFrame" | "TextLabel"
        | "ImageLabel" => "guiObject",
        "PointLight" | "SpotLight" | "SurfaceLight" => "light",
        other => other,
    }
}

/// The module of a script name: the last part of a path, `init` read as its
/// folder, without the endings of files. Part of the cache key.
pub fn script_module_hint(script: &str) -> Option<String> {
    fn stem(mut name: &str) -> &str {
        while let Some((rest, end)) = name.rsplit_once('.')
            && matches!(end.to_ascii_lowercase().as_str(), "lua" | "luau" | "client" | "server" | "module")
        {
            name = rest;
        }
        name.trim()
    }
    let script = script.trim();
    let mut parts = script.split(['\\', '/']).filter(|part| !part.trim().is_empty())
        .flat_map(|part| stem(part.trim()).split('.').filter(|part| !part.trim().is_empty())).rev();
    let mut name = parts.next().unwrap_or(script).trim();
    if name.eq_ignore_ascii_case("init") {
        name = parts.next().map_or("", |part| stem(part.trim()));
    }
    if matches!(name.to_ascii_lowercase().as_str(), "" | "init" | "client" | "server" | "script" | "localscript"
        | "modulescript")
    {
        return None;
    }
    let name: String = name.split(|c: char| !c.is_ascii_alphanumeric()).map(capitalized).collect();
    // `1`: a script of a series says what it is by its folder.
    if name.bytes().all(|b| b.is_ascii_digit()) { None } else { pascal(&name) }
}

const IRREGULAR: [(&str, &str); 15] = [
    ("children", "child"), ("people", "person"), ("indices", "index"), ("vertices", "vertex"), ("matrices", "matrix"),
    ("analyses", "analysis"), ("crises", "crisis"), ("theses", "thesis"), ("diagnoses", "diagnosis"),
    ("hypotheses", "hypothesis"), ("parentheses", "parenthesis"), ("feet", "foot"), ("teeth", "tooth"),
    ("mice", "mouse"), ("geese", "goose"),
];

/// `crops` -> `crop`, `entries` -> `entry`; none where that would make a word
/// nobody writes (`status`, `movies`, `heroes`).
pub(super) fn singular(name: &str) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    if let Some((_, one)) = IRREGULAR.iter().find(|(many, _)| *many == lower) {
        return Some((*one).to_owned());
    }
    if matches!(lower.as_str(), "status" | "data" | "address" | "class" | "process" | "bonus" | "physics" | "analysis"
        | "axis" | "props" | "series" | "species" | "news" | "progress" | "pass" | "mass" | "boss" | "loss" | "glass"
        | "lens" | "gas" | "basis" | "access" | "success" | "focus" | "bias" | "canvas" | "radius" | "virus" | "index"
        | "this" | "kudos" | "axes" | "bases" | "movies" | "cookies" | "zombies" | "rookies" | "newbies" | "selfies"
        | "calories" | "brownies")
    {
        return None;
    }
    let cut = |end: usize| name[..name.len() - end].to_owned();
    let one = if let Some(stem) = name.strip_suffix("ies") {
        if stem.len() < 3 || stem.ends_with(|c: char| "aeiouAEIOU".contains(c)) {
            return None;
        }
        format!("{stem}y")
    } else if adds_es(&lower) {
        cut(2)
    } else if !name.ends_with('s') || ["oes", "ss", "is", "us"].iter().any(|end| lower.ends_with(end)) {
        return None;
    } else {
        cut(1)
    };
    if one.len() < 2 { None } else { camel(&one) }
}

/// Whether the plural of a word has an `e` more: `boxes`, `statuses`, but not
/// `cases`, `houses` and `sizes`.
fn adds_es(many: &str) -> bool {
    ["sses", "xes", "zzes", "ches", "shes", "aliases", "atlases", "canvases", "biases", "gases", "lenses"].iter().any(|end| many.ends_with(end))
        && !["caches", "aches", "axes"].iter().any(|end| many.ends_with(end))
        || many.ends_with("uses") && !["auses", "ouses", "fuses", "cuses"].iter().any(|end| many.ends_with(end)) && many.len() > 4
}

/// One element of a collection: `part` of `parts`, `module` of `modulesByName`,
/// `zoneObj` of `zoneIdToZoneObj`, `point` of `pointList`.
pub(super) fn element(collection: &str) -> Option<String> {
    if !collection.is_ascii() {
        return None;
    }
    if constant(collection) {
        let mut words = collection.split('_').filter(|word| !word.is_empty()).map(str::to_ascii_lowercase);
        let first = words.next()?;
        return singular(&words.fold(first, |name, word| name + &capitalized(&word)));
    }
    if let Some(one) = singular(collection) {
        return Some(one);
    }
    let base = uncounted(collection);
    let bytes = base.as_bytes();
    let boundary = |at: usize| at > 0 && bytes[at].is_ascii_uppercase() && bytes[at - 1].is_ascii_lowercase();
    let split = |word: &str| {
        base.find(word).filter(|&at| boundary(at) && bytes.get(at + 2).is_some_and(u8::is_ascii_uppercase))
    };
    if let Some(at) = split("By") {
        return element(&base[..at]);
    }
    if let Some(at) = split("To") && ["Id", "Name", "Key", "Index"].iter().any(|key| base[..at].ends_with(key)) {
        return camel(&uncapitalized(&base[at + 2..]));
    }
    ["List", "Array", "Map", "Dict", "Lookup", "Registry", "Cache", "Table"].iter()
        .find_map(|end| base.strip_suffix(end).filter(|stem| !stem.is_empty() && boundary(stem.len())))
        .and_then(|stem| singular(stem).or_else(|| camel(stem)))
}

pub(super) fn plural(name: &str) -> Option<String> {
    if !name.is_ascii() || name.is_empty() {
        return None;
    }
    if matches!(name, "children" | "people" | "data") || name.ends_with("Data") || singular(name).is_some() {
        return Some(name.to_owned());
    }
    if let Some((many, _)) = IRREGULAR.iter().find(|(_, one)| *one == name) {
        return Some((*many).to_owned());
    }
    if let Some(stem) = name.strip_suffix('y')
        && stem.ends_with(|c: char| c.is_ascii_alphabetic() && !"aeiouAEIOU".contains(c))
    {
        return Some(format!("{stem}ies"));
    }
    let end = if ["s", "x", "z", "ch", "sh"].iter().any(|end| name.ends_with(end)) { "es" } else { "s" };
    Some(format!("{name}{end}"))
}

/// The words two names have in common at their end: `animationTrack` of
/// `playingAnimationTrack` and `animationTrack`. Things that are called so are
/// all one of these.
pub(super) fn shared_end(a: &str, b: &str) -> Option<String> {
    let (a, b) = (uncounted(a), uncounted(b));
    let starts = |name: &str| {
        let words: Vec<_> = words(name).map(|word| word.as_ptr() as usize - name.as_ptr() as usize).collect();
        words.into_iter().rev()
    };
    let start = starts(a)
        .zip(starts(b))
        .take_while(|&(at, other)| a[at..].eq_ignore_ascii_case(&b[other..]))
        .last()?
        .0;
    camel(&a[start..]).filter(|end| end.len() > 1)
}

/// What many of a thing are called; nobody says `enableds` or `vector2s`.
pub(super) fn many(name: &str) -> Option<String> {
    let name = uncounted(name);
    if name.len() < 3 || participle(name) { None } else { plural(name) }
}

/// A collection named for being one alone: `list`, `array2`.
pub(super) fn bare_collection(name: &str) -> bool {
    matches!(uncounted(name), "list" | "List" | "array" | "Array")
}

/// The words of a name: `getPlayerData` -> get, Player, Data.
pub(super) fn words(name: &str) -> impl Iterator<Item = &str> {
    let mut rest = name;
    std::iter::from_fn(move || {
        rest = rest.trim_start_matches('_');
        let bytes = rest.as_bytes();
        let end = (1..bytes.len())
            .find(|&at| bytes[at] == b'_' || bytes[at].is_ascii_uppercase() && !bytes[at - 1].is_ascii_uppercase())
            .unwrap_or(bytes.len());
        let word;
        (word, rest) = rest.split_at_checked(end)?;
        (!word.is_empty()).then_some(word)
    })
}
