//! Words: how a key, a class or a callee is spelled as the name of a variable,
//! and the few lists of English and Luau words that decide it. All of it
//! depends on the text alone, so the [`Pool`] works it out once for a word.
//! Text of the input is untrusted: only letters, digits and `_` get through,
//! never a keyword, and at most [`LONGEST`] of them are read.

use super::{
    pool::{By, CAPITAL, CAPITALIZED, COUNTED, LEGAL, LONGEST, Own, Pool, PLAIN, SHORT, SMALL, Start, UNCAPITALIZED, Word},
    vocabulary as w,
};

pub(super) use crate::engine::program::is_name as legal;

/// Globals no guess may take, even where the script never reads them: a local
/// `math` reads as the library. Names sources give their own variables
/// (`task`, `time`, `delay`, `wait`, `vector`) are not among them.
pub(super) fn builtin(name: Word) -> bool {
    matches!(
        name,
        w::CFrame | w::Color3 | w::Enum | w::Instance | w::UDim | w::UDim2 | w::Vector2 | w::Vector3 | w::_ENV | w::_G
            | w::_VERSION | w::assert | w::bit32 | w::buffer | w::coroutine | w::debug | w::error | w::game | w::getfenv
            | w::getmetatable | w::ipairs | w::math | w::newproxy | w::next | w::os | w::pairs | w::pcall | w::plugin | w::print
            | w::rawequal | w::rawget | w::rawlen | w::rawset | w::require | w::script | w::select | w::setfenv
            | w::setmetatable | w::shared | w::string | w::table | w::tonumber | w::tostring | w::r#type | w::r#typeof | w::unpack
            | w::utf8 | w::warn | w::workspace | w::xpcall
    )
}

pub(super) fn upper(c: char) -> bool {
    c.is_ascii_uppercase()
}

// ---- words of the pool

impl Pool {
    /// A word that is derived from another one alone.
    pub fn once(&mut self, by: By, word: Word, write: impl FnOnce(&Self, &str, &mut String) -> bool) -> Option<Word> {
        let own = self.derived(by, word, |pool, word| {
            pool.draft(|pool, name| write(pool, pool.str(word), name)).map(|name| Own::new(name, 0))
        });
        own.map(|own| own.name)
    }

    /// The letters of a word as they are spelled.
    pub fn kept(&mut self, raw: Word) -> Option<Word> {
        if self.is(raw, LEGAL | SHORT) {
            return Some(raw).filter(|name| !matches!(*name, w::UNREAD | w::SELF));
        }
        self.once(By::Kept, raw, |_, raw, name| keep(raw, name))
    }

    /// The name of a variable that holds what the word names.
    pub fn camel(&mut self, raw: Word) -> Option<Word> {
        if self.is(raw, LEGAL | SHORT | UNCAPITALIZED) {
            return Some(raw).filter(|name| *name != w::SELF);
        }
        // `Position`: only its first letter changes.
        if self.is(raw, LEGAL | SHORT | PLAIN) {
            let name = self.small(raw);
            return Some(name).filter(|&name| name != w::SELF && self.is(name, LEGAL));
        }
        self.once(By::Camel, raw, |_, raw, name| camel_case(raw, name))
    }

    pub fn pascal(&mut self, raw: Word) -> Option<Word> {
        self.kept(raw).map(|name| self.capitalized(name))
    }

    pub fn capitalized(&mut self, name: Word) -> Word {
        if self.is(name, UNCAPITALIZED) { self.word(&capitalized(self.str(name))) } else { name }
    }

    pub fn uncapitalized(&mut self, name: Word) -> Word {
        if self.is(name, CAPITALIZED) { self.word(&uncapitalized(self.str(name))) } else { name }
    }

    /// Two names as one, spelled as the second is.
    pub fn joined(&mut self, first: Word, second: Word) -> Word {
        let name = self.draft(|pool, name| {
            write_joined(pool.str(first), pool.str(second), name);
            true
        });
        name.expect("written at once")
    }

    /// The name of a class or a module: `Maid`, `RxBinderUtils`.
    pub fn type_like(&self, name: Word) -> bool {
        self.is(name, LEGAL | CAPITALIZED | SMALL)
    }

    pub fn constant(&self, name: Word) -> bool {
        self.is(name, CAPITAL) && constant(self.str(name))
    }

    /// `part2` is `part` with a counter, `v7` is `v`.
    pub fn uncounted(&mut self, name: Word) -> Word {
        if self.is(name, COUNTED) { self.word(&uncounted(self.str(name)).to_owned()) } else { name }
    }

    /// What a value stored under `key` is called: without the private `_` and
    /// the number of a type or a place (`BackgroundColor3`, `icon_0`). `Err`
    /// for a key that says too little.
    pub fn of_key(&mut self, key: Word) -> Result<Word, Option<Word>> {
        let own = self.derived(By::Key, key, |pool, key| {
            let mut says = None;
            let name = pool.draft(|pool, name| {
                says = key_case(pool.str(key), name);
                says.is_some()
            })?;
            Some(Own::new(name, u8::from(says == Some(true))))
        });
        match own {
            Some(Own { name, rank: 0, .. }) => Err(Some(name)),
            Some(own) => Ok(own.name),
            None => Err(None),
        }
    }

    /// What a getter hands out: `emitters` of `getEmitters`. What an `IsA` on
    /// children says is better.
    pub fn of_getter(&mut self, getter: Word) -> Option<Word> {
        self.once(By::Getter, getter, |_, getter, name| {
            let Some(got) = ["GetAll", "getAll", "Get", "get"].iter().find_map(|verb| getter.strip_prefix(verb)) else {
                return false;
            };
            name.push_str(&uncapitalized(got));
            got.starts_with(upper) && !matches!(got, "Children" | "Descendants")
        })
    }

    /// One element of a collection.
    pub fn element(&mut self, collection: Word) -> Option<Word> {
        self.once(By::Element, collection, |_, collection, name| write_element(collection, name))
    }

    /// What many of a thing are called; nobody says `enableds` or `vector2s`.
    pub fn many(&mut self, name: Word) -> Option<Word> {
        self.once(By::Many, name, |_, name, many| {
            let name = uncounted(name);
            let asks = ["is", "has", "are"].iter().any(|verb| name.strip_prefix(verb).is_some_and(|rest| rest.starts_with(upper)));
            name.len() >= 3 && !participle(name) && !asks && !matches!(name, "visible" | "props") && write_plural(name, many)
        })
    }

    /// What a table of such things is called: `buttonsByName`, or `buttons`.
    pub fn many_by(&mut self, value: Word, key: Option<Word>) -> Option<Word> {
        let many = self.many(value)?;
        let said = self.str(many).to_ascii_lowercase();
        let Some(key) = key.filter(|&key| key != value && !said.ends_with(&self.str(key).to_ascii_lowercase())) else { return Some(many) };
        let name = format!("{}By{}", self.str(many), capitalized(self.str(key)));
        Some(self.word(&name))
    }

    pub fn singular(&mut self, name: Word) -> Option<Word> {
        self.draft(|pool, one| write_singular(pool.str(name), one))
    }

    /// What a setter sets: `color` of `SetColor`.
    pub fn of_setter(&mut self, function: Word) -> Option<Word> {
        if !self.starts(function, Start::of("Set")) && !self.starts(function, Start::of("set")) {
            return None;
        }
        self.once(By::Setter, function, |_, function, name| {
            let Some(set) = function.strip_prefix("Set").or_else(|| function.strip_prefix("set")) else { return false };
            let what = set.strip_prefix('_').unwrap_or(set);
            (what.len() < set.len() || set.starts_with(upper)) && legal(what.as_bytes()) && camel_case(what, name)
        })
    }

    /// What `true` stands for in a call of `setCursorHidden(cursor, true)`.
    pub fn state_set_by(&mut self, function: Word) -> Option<Word> {
        let mut all = words(self.str(function));
        let verb = self.verb(all.next()?);
        if verb == w::toggle {
            return Some(w::enabled);
        }
        let state = all.last().filter(|_| verb == w::set).map(str::to_ascii_lowercase)?;
        (state.len() > 3 && participle(&state) || matches!(&*state, "visible" | "hidden" | "active" | "open" | "shown"))
            .then(|| self.word(&state))
    }

    /// The words two names have in common at their end.
    pub fn shared_end(&mut self, a: Word, b: Word) -> Option<Word> {
        self.draft(|pool, end| {
            shared_end(pool.str(a), pool.str(b)).is_some_and(|shared| camel_case(shared, end)) && end.len() > 1
        })
    }

    /// A collection named for being one alone: `list`, `array2`.
    pub fn bare_collection(&self, name: Word) -> bool {
        matches!(name, w::list | w::List | w::array | w::Array)
            || self.is(name, COUNTED) && matches!(uncounted(self.str(name)), "list" | "List" | "array" | "Array")
    }

    /// `beam` of a `beamClone`: what takes it or is made of it does not ask
    /// where it is from.
    pub fn uncloned(&mut self, name: Word) -> Word {
        match self.str(name).strip_suffix("Clone").filter(|rest| !rest.is_empty()).map(str::to_owned) {
            Some(rest) => self.word(&rest),
            None => name,
        }
    }

    /// Whether a word is `require`, however it is spelled.
    pub fn requires(&self, name: Word) -> bool {
        name == w::require || self.str(name).eq_ignore_ascii_case("require")
    }

    /// What loads a module by its name.
    pub fn loader(&self, name: Word) -> bool {
        matches!(
            name,
            w::load | w::Load | w::import | w::Import | w::include | w::loadModule | w::LoadModule | w::getModule | w::GetModule
                | w::requireModule | w::loadLibrary | w::LoadLibrary | w::getController | w::GetController | w::getService
        ) || self.requires(name)
    }

    /// Whether a result of [`Self::result_of`] tells what was done, not what
    /// it is: a list of them is no `mergeds`.
    pub fn participle(&self, name: Word) -> bool {
        participle(self.str(name))
    }
}

/// The class a variable was tested for, as its name.
pub(super) fn of_class(class: Word) -> Option<Word> {
    Some(match class {
        w::BasePart | w::Part | w::MeshPart | w::UnionOperation => w::part,
        w::Script | w::LocalScript => w::script,
        w::GuiButton | w::TextButton | w::ImageButton => w::button,
        w::TextLabel => w::label,
        w::ImageLabel => w::image,
        w::ParticleEmitter => w::emitter,
        w::PointLight | w::SpotLight | w::SurfaceLight => w::light,
        _ => return None,
    })
}

/// What classes that are tested one after the other have in common.
pub(super) fn family(class: Word) -> Word {
    match class {
        w::BasePart | w::Part | w::MeshPart | w::UnionOperation => w::part,
        w::Script | w::LocalScript | w::ModuleScript | w::BaseScript => w::script,
        w::ParticleEmitter | w::Beam | w::Trail => w::effect,
        w::GuiObject | w::GuiButton | w::TextButton | w::ImageButton | w::Frame | w::ScrollingFrame | w::TextLabel
        | w::ImageLabel => w::guiObject,
        w::PointLight | w::SpotLight | w::SurfaceLight => w::light,
        other => other,
    }
}

// ---- text

/// What a guess is called instead of a builtin: the usual short word, else the
/// word in Pascal case (`shared` -> `Shared`, the folder).
pub(super) fn beside_builtin(name: &str) -> String {
    match name {
        "error" => "err".into(),
        "type" => "kind".into(),
        "next" => "nextNode".into(),
        "string" => "str".into(),
        "table" => "tbl".into(),
        "select" => "selection".into(),
        "buffer" => "buf".into(),
        _ => capitalized(name),
    }
}

pub(super) fn capitalized(name: &str) -> String {
    let mut name = name.to_owned();
    capitalize(&mut name);
    name
}

/// Two names as one, spelled as the second is: `maxSize`, `rootCFrame`,
/// `last_tick_rate`.
pub(super) fn joined(first: &str, second: &str) -> String {
    let mut name = String::new();
    write_joined(first, second, &mut name);
    name
}

pub(super) fn write_joined(first: &str, second: &str, name: &mut String) {
    name.push_str(first);
    if second.contains('_') && !second.contains(upper) {
        name.push('_');
        name.push_str(second);
        return;
    }
    let start = name.len();
    name.push_str(second);
    for (small, spelled) in [("cframe", "CFrame"), ("udim", "UDim")] {
        if second.starts_with(small) {
            return name.replace_range(start..start + small.len(), spelled);
        }
    }
    capitalize(&mut name[start..]);
}

pub(super) fn capitalize(name: &mut str) {
    if let Some(first) = name.get_mut(..1) {
        first.make_ascii_uppercase();
    }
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

/// A field `_light` holds a light: the `_` says private, not what it is. Kept
/// where it is the whole word (`_x`, `__index`).
pub(super) fn public(name: &str) -> &str {
    match name.strip_prefix('_') {
        Some(rest) if rest.len() >= 2 && rest.starts_with(|c: char| c.is_ascii_alphabetic()) => rest,
        _ => name,
    }
}

/// A name no guess may have.
fn taken(name: &str) -> bool {
    matches!(name, "_" | "self") || !legal(name.as_bytes())
}

/// Writes the letters of a string as they are spelled, if they are a name.
fn keep(raw: &str, name: &mut String) -> bool {
    let bytes = raw.as_bytes();
    let whole = raw.len() <= LONGEST
        && bytes.first().is_some_and(|first| !first.is_ascii_digit())
        && bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_');
    if whole {
        name.push_str(raw);
    } else {
        let mut letters = raw.bytes().take(LONGEST).filter(|b| b.is_ascii_alphanumeric() || *b == b'_').peekable();
        if letters.peek().is_some_and(u8::is_ascii_digit) {
            name.push('_');
        }
        name.extend(letters.map(char::from));
    }
    !taken(name)
}

/// Writes the name of a variable that holds what the string names: lower camel
/// case without the private `_`.
pub(super) fn camel_case(raw: &str, name: &mut String) -> bool {
    keep(public(raw), name) && {
        lower_first_word(name);
        !taken(name)
    }
}

pub(super) fn kept(raw: &str) -> Option<String> {
    let mut name = String::new();
    keep(raw, &mut name).then_some(name)
}

pub(super) fn pascal(raw: &str) -> Option<String> {
    kept(raw).map(|name| capitalized(&name))
}

pub(super) fn camel(raw: &str) -> Option<String> {
    let mut name = String::new();
    camel_case(raw, &mut name).then_some(name)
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

fn constant(name: &str) -> bool {
    name.contains(upper) && name.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

/// The name of a class or a module: `Maid`, `RxBinderUtils`.
fn type_like(name: &str) -> bool {
    legal(name.as_bytes()) && name.starts_with(upper) && name.contains(|c: char| c.is_ascii_lowercase())
}

/// Words that say nothing about a thing but that it is there.
const VAGUE_KEYS: [&str; 9] = ["value", "val", "data", "item", "key", "index", "type", "result", "arg"];

pub(super) fn vague_key(key: Word) -> bool {
    matches!(
        key,
        w::value | w::Value | w::VALUE | w::val | w::Val | w::VAL | w::data | w::Data | w::DATA | w::item | w::Item | w::ITEM | w::key | w::Key | w::KEY | w::index | w::Index | w::INDEX | w::r#type | w::Type | w::TYPE | w::result | w::Result | w::RESULT | w::arg | w::Arg | w::ARG
    )
}

/// Writes what a value stored under a key is called, and says whether that
/// says enough.
fn key_case(key: &str, name: &mut String) -> Option<bool> {
    if !camel_case(key.trim_start_matches('_'), name) {
        return None;
    }
    let stem = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '_').len();
    // `Slot2` is one of several slots, a `BackgroundColor3` is no third one.
    let of_type = ["olor3", "ector3", "ector2", "Dim2", "dim2"].iter().any(|end| name.ends_with(end));
    if stem >= 2 && (of_type || name[stem..].starts_with('_')) && !taken(&name[..stem]) {
        name.truncate(stem);
    }
    if VAGUE_KEYS.contains(&name.as_str()) {
        Some(false)
    } else if name.len() < 2 && !part(name) || shouts(key) {
        None
    } else {
        Some(true)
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
        return no_constant(key).and_then(|key| stored_as(&key));
    }
    let mut parts = key.split('_').filter(|part| !part.is_empty());
    let first = parts.next()?.to_owned();
    stored_as(&parts.fold(first, |name, part| name + &capitalized(part)))
}

/// `MAX_SPEED` as the name of something that is not always the same.
pub(super) fn no_constant(name: &str) -> Option<String> {
    camel(&name.to_ascii_lowercase().split('_').map(capitalized).collect::<String>())
}

fn stored_as(key: &str) -> Option<String> {
    let mut name = String::new();
    (key_case(key, &mut name) == Some(true)).then_some(name)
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
        return script_module_hint(name).map(|name| capitalized(&name));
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

/// Where the next word with a capital starts.
pub(super) fn second_word(name: &str) -> Option<usize> {
    name.bytes().skip(1).position(|b| b.is_ascii_uppercase()).map(|at| at + 1)
}

/// `cloneFromNode`, `andThen`: a rest that starts with a connective qualifies
/// something else, it names nothing.
pub(super) fn noun(rest: &str) -> Option<&str> {
    (rest.starts_with(upper) && !connective(&rest[..second_word(rest).unwrap_or(rest.len())])).then_some(rest)
}

pub(super) fn connective(word: &str) -> bool {
    let all = ["and", "or", "from", "to", "with", "by", "of", "in", "for", "on", "into", "out", "off", "via", "at", "as",
        "the", "a", "where", "when"];
    word.len() <= 5 && all.iter().any(|connective| word.eq_ignore_ascii_case(connective))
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

pub(super) fn participle(name: &str) -> bool {
    name.ends_with("ed") || name == "chosen"
}

/// What a check says it checks: `player` of "Bad player", or the word in
/// backticks.
pub(super) fn of_message(message: &str) -> Option<(String, u8)> {
    if let Some((complaint, name)) = message.split_once(' ')
        && matches!(complaint, "Bad" | "No" | "Missing" | "Invalid") && legal(name.as_bytes())
    {
        return Some((camel(name)?, 49));
    }
    let mut parts = message.split('`').skip(1);
    let name = parts.next()?;
    (parts.next().is_some() && parts.next().is_none() && legal(name.as_bytes()) && !taken(name) && name.len() <= 64)
        .then(|| (name.to_owned(), 93))
}

/// The module of a script name: the last part of a path, `init` read as its
/// folder, without the endings of files. Its first letter is that of the file.
/// Part of the cache key.
pub fn script_module_hint(script: &str) -> Option<String> {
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
    let small = name.starts_with(|c: char| c.is_ascii_lowercase());
    let name: String = name.split(|c: char| !c.is_ascii_alphanumeric()).map(capitalized).collect();
    // `1`: a script of a series says what it is by its folder.
    if name.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if small { kept(&uncapitalized(&name)).or_else(|| kept(&name)) } else { kept(&name) }
}

/// The name of a file without the endings of scripts.
fn stem(mut name: &str) -> &str {
    while let Some((rest, end)) = name.rsplit_once('.')
        && matches!(end.to_ascii_lowercase().as_str(), "lua" | "luau" | "client" | "server" | "module")
    {
        name = rest;
    }
    name.trim()
}

/// Whether a class can have the [`script_module_hint`] of this script: it is
/// not put together from a file that is called something else, `Turret v1.2`.
pub(super) fn class_file(script: &str, hint: &str) -> bool {
    let mut files = script.split(['\\', '/']).rev().map(|part| stem(part.trim())).filter(|file| !file.is_empty());
    let file = files.find(|file| !file.eq_ignore_ascii_case("init"));
    type_like(hint) && file.is_some_and(|file| legal(file.as_bytes()))
}

const IRREGULAR: [(&str, &str); 15] = [
    ("children", "child"), ("people", "person"), ("indices", "index"), ("vertices", "vertex"), ("matrices", "matrix"),
    ("analyses", "analysis"), ("crises", "crisis"), ("theses", "thesis"), ("diagnoses", "diagnosis"),
    ("hypotheses", "hypothesis"), ("parentheses", "parenthesis"), ("feet", "foot"), ("teeth", "tooth"),
    ("mice", "mouse"), ("geese", "goose"),
];

/// Whether a name starts with a word, whatever the case.
pub(super) fn starts(name: &str, start: &str) -> bool {
    name.as_bytes().get(..start.len()).is_some_and(|head| head.eq_ignore_ascii_case(start.as_bytes()))
}

/// Whether a name ends in a word, whatever the case.
pub(super) fn ends(name: &str, end: &str) -> bool {
    let at = name.len().checked_sub(end.len());
    at.is_some_and(|at| name.as_bytes()[at..].eq_ignore_ascii_case(end.as_bytes()))
}

/// Writes one of many: `crops` -> `crop`, `entries` -> `entry`; nothing where
/// that would make a word nobody writes (`status`, `movies`, `heroes`).
fn write_singular(name: &str, one: &mut String) -> bool {
    const NO_MANY: [&str; 40] = [
        "status", "address", "class", "process", "bonus", "physics", "analysis", "axis", "props", "series", "species",
        "news", "progress", "pass", "mass", "boss", "loss", "glass", "lens", "gas", "basis", "access", "success",
        "focus", "bias", "canvas", "radius", "virus", "this", "kudos", "axes", "bases", "movies", "cookies",
        "zombies", "rookies", "newbies", "selfies", "calories", "brownies",
    ];
    // Of `boneMatrices` the last word has many.
    let last = words(name).last().unwrap_or(name);
    if let Some((_, irregular)) = IRREGULAR.iter().find(|(many, _)| last.eq_ignore_ascii_case(many)) {
        if last.len() == name.len() {
            one.push_str(irregular);
            return true;
        }
        let rest = if last.starts_with(upper) { capitalized(irregular) } else { (*irregular).to_owned() };
        return camel_case(&(name[..name.len() - last.len()].to_owned() + &rest), one);
    }
    // Those of React are no many; the `hiddenProps` of a game are.
    let props = last.len() != name.len() && ends(last, "props");
    if !ends(name, "s") || !props && NO_MANY.iter().any(|word| last.eq_ignore_ascii_case(word)) {
        return false;
    }
    if let Some(stem) = name.strip_suffix("ies") {
        return stem.len() >= 3
            && !stem.ends_with(|c: char| "aeiouAEIOU".contains(c))
            && camel_case(&format!("{stem}y"), one);
    }
    let cut = if adds_es(name) {
        2
    } else if !name.ends_with('s') || ["oes", "ss", "is", "us"].iter().any(|end| ends(name, end)) {
        return false;
    } else {
        1
    };
    name.len() >= cut + 2 && camel_case(&name[..name.len() - cut], one)
}

/// Whether the plural of a word has an `e` more: `boxes`, `statuses`, but not
/// `cases`, `houses` and `sizes`.
fn adds_es(many: &str) -> bool {
    let one_of = |all: &[&str]| all.iter().any(|end| ends(many, end));
    ends(many, "es")
        && (one_of(&["sses", "xes", "zzes", "ches", "shes", "aliases", "atlases", "canvases", "biases", "gases", "lenses"])
            && !one_of(&["caches", "aches", "axes"])
            || many.len() > 4 && ends(many, "uses") && !many.ends_with("Uses") && !one_of(&["auses", "ouses", "fuses", "cuses"]))
}

/// Writes one element of a collection: `part` of `parts`, `module` of
/// `modulesByName`, `zoneObj` of `zoneIdToZoneObj`, `point` of `pointList`.
pub(super) fn write_element(collection: &str, one: &mut String) -> bool {
    if !collection.is_ascii() {
        return false;
    }
    if constant(collection) {
        let mut words = collection.split('_').filter(|word| !word.is_empty()).map(str::to_ascii_lowercase);
        let Some(first) = words.next() else { return false };
        return write_singular(&words.fold(first, |name, word| name + &capitalized(&word)), one);
    }
    if write_singular(collection, one) {
        return true;
    }
    one.clear();
    let base = uncounted(collection);
    let bytes = base.as_bytes();
    let boundary = |at: usize| at > 0 && bytes[at].is_ascii_uppercase() && bytes[at - 1].is_ascii_lowercase();
    let split = |word: &str| {
        base.find(word).filter(|&at| boundary(at) && bytes.get(at + 2).is_some_and(u8::is_ascii_uppercase))
    };
    if let Some(at) = split("By") {
        return write_element(&base[..at], one);
    }
    if let Some(at) = split("To") && ["Id", "Name", "Key", "Index"].iter().any(|key| base[..at].ends_with(key)) {
        return camel_case(&uncapitalized(&base[at + 2..]), one);
    }
    // `local seedData = SeedData[seed]`
    if base.starts_with(upper) && ["Data", "Info"].iter().any(|end| base.ends_with(end)) {
        return camel_case(base, one);
    }
    let stem = ["List", "Array", "Map", "Dict", "Lookup", "Registry", "Cache", "Table", "Stack", "Queue", "Pool"].iter()
        .find_map(|end| base.strip_suffix(end).filter(|stem| !stem.is_empty() && boundary(stem.len())));
    stem.is_some_and(|stem| {
        write_singular(stem, one) || {
            one.clear();
            camel_case(stem, one)
        }
    })
}

/// Writes what many of a thing are called.
fn write_plural(name: &str, many: &mut String) -> bool {
    if !name.is_ascii() || name.is_empty() {
        return false;
    }
    let is_many = matches!(name, "children" | "people" | "data") || name.ends_with("Data") || write_singular(name, many);
    many.clear();
    if let Some((irregular, _)) = IRREGULAR.iter().find(|(_, one)| *one == name && !is_many) {
        many.push_str(irregular);
        return true;
    }
    many.push_str(name);
    if is_many {
    } else if let Some(stem) = name.strip_suffix('y')
        && stem.ends_with(|c: char| c.is_ascii_alphabetic() && !"aeiouAEIOU".contains(c))
    {
        many.truncate(stem.len());
        many.push_str("ies");
    } else {
        many.push_str(if ["s", "x", "z", "ch", "sh"].iter().any(|end| name.ends_with(end)) { "es" } else { "s" });
    }
    true
}

pub(super) fn plural(name: &str) -> Option<String> {
    let mut many = String::new();
    write_plural(name, &mut many).then_some(many)
}

/// The words two names have in common at their end: `AnimationTrack` of
/// `playingAnimationTrack` and `animationTrack`. Things that are called so are
/// all one of these.
pub(super) fn shared_end<'a>(a: &'a str, b: &str) -> Option<&'a str> {
    let (a, b) = (uncounted(a), uncounted(b));
    // Where the last word before a place starts.
    let start = |name: &str, end: usize| {
        let bytes = name.as_bytes();
        (0..end).rev().find(|&at| match at.checked_sub(1).map(|before| bytes[before]) {
            _ if bytes[at] == b'_' => false,
            None | Some(b'_') => true,
            Some(before) => bytes[at].is_ascii_uppercase() && !before.is_ascii_uppercase(),
        })
    };
    let (mut shared, mut at, mut other) = (None, a.len(), b.len());
    while let (Some(one), Some(two)) = (start(a, at), start(b, other))
        && a.as_bytes()[one..].eq_ignore_ascii_case(&b.as_bytes()[two..])
    {
        shared = Some(one);
        (at, other) = (one, two);
    }
    shared.map(|start| &a[start..])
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
