//! Words: how a key, a class or a callee is spelled as the name of a variable,
//! and the few lists of English and Luau words that decide it. All of it
//! depends on the text alone, so the [`Pool`] works it out once for a word.
//! Text of the input is untrusted: only letters, digits and `_` get through,
//! never a keyword, and at most [`LONGEST`] of them are read.

use super::{
    pool::{By, CAPITAL, CAPITALIZED, COUNTED, LEGAL, LONGEST, Own, Pool, SHORT, SMALL, UNCAPITALIZED, Word},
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
    fn once(&mut self, by: By, word: Word, write: impl FnOnce(&Self, &str, &mut String) -> bool) -> Option<Word> {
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
        self.word(&joined(self.str(first), self.str(second)))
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

    /// What a function named for what it gets or makes gives back: `ownPlot` of
    /// `getOwnPlot`, `track` of `loadTrack`, `item` of `findItemByName`.
    pub fn of_maker(&mut self, callee: Word) -> Option<Word> {
        self.maker(callee).map(|made| made.0)
    }

    /// The same, and whether the verb is one of those that always give it.
    pub fn maker(&mut self, callee: Word) -> Option<(Word, bool)> {
        let own = self.derived(By::Maker, callee, |pool, callee| {
            let mut sure = None;
            let name = pool.draft(|pool, name| {
                sure = pool.made(pool.str(callee), name);
                sure.is_some()
            })?;
            Some(Own::new(name, u8::from(sure == Some(true))))
        });
        own.map(|own| (own.name, own.rank != 0))
    }

    /// One element of a collection.
    pub fn element(&mut self, collection: Word) -> Option<Word> {
        self.once(By::Element, collection, |_, collection, name| {
            element(collection).is_some_and(|one| {
                name.push_str(&one);
                true
            })
        })
    }

    /// What many of a thing are called; nobody says `enableds` or `vector2s`.
    pub fn many(&mut self, name: Word) -> Option<Word> {
        self.once(By::Many, name, |_, name, many| {
            let name = uncounted(name);
            let plural = if name.len() < 3 || participle(name) { None } else { plural(name) };
            plural.is_some_and(|plural| {
                many.push_str(&plural);
                true
            })
        })
    }

    pub fn singular(&mut self, name: Word) -> Option<Word> {
        singular(self.str(name)).map(|one| self.word(&one))
    }

    /// What a setter sets: `color` of `SetColor`.
    pub fn of_setter(&mut self, function: Word) -> Option<Word> {
        self.once(By::Setter, function, |_, function, name| {
            let set = function.strip_prefix("Set").or_else(|| function.strip_prefix("set"));
            set.is_some_and(|set| set.starts_with(upper) && legal(set.as_bytes()) && camel_case(set, name))
        })
    }

    /// The words two names have in common at their end.
    pub fn shared_end(&mut self, a: Word, b: Word) -> Option<Word> {
        shared_end(self.str(a), self.str(b)).map(|end| self.word(&end))
    }

    /// A collection named for being one alone: `list`, `array2`.
    pub fn bare_collection(&self, name: Word) -> bool {
        matches!(name, w::list | w::List | w::array | w::Array)
            || self.is(name, COUNTED) && matches!(uncounted(self.str(name)), "list" | "List" | "array" | "Array")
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

    // ---- the vocabulary in the names of functions

    /// The word of the vocabulary a verb is, whatever its first letter.
    fn verb(&self, verb: &str) -> Word {
        let mut small = [0; 24];
        let Some(small) = small.get_mut(..verb.len()) else { return w::NOTHING };
        small.copy_from_slice(verb.as_bytes());
        if let [first, ..] = small {
            first.make_ascii_lowercase();
        }
        std::str::from_utf8(small).map_or(w::NOTHING, |verb| self.known(verb))
    }

    /// Verbs whose object is what the call gives: `getOwnPlot`, `createButton`.
    /// Not `summarize` (a summary of a status is no status), nor verbs that act
    /// (`apply`, `update`). `getOrCreateFXPart` is one phrase. The case of the
    /// first letter says nothing.
    fn made_by<'a>(&self, name: &'a str) -> Option<&'a str> {
        for phrase in ["getOr", "findOr", "getAnd", "findAnd"] {
            if let Some(rest) = begins(name, phrase).filter(|rest| rest.starts_with(upper)) {
                let verbs = ["Create", "Make", "Build", "Get", "Find", "Spawn", "WaitFor"];
                return noun(verbs.iter().find_map(|verb| rest.strip_prefix(verb)).unwrap_or(rest));
            }
        }
        let (verb, rest) = name.split_at(second_word(name)?);
        if makes(self.verb(verb)) { noun(rest) } else { None }
    }

    /// Verbs of methods whose object is what they give: `NextNumber`,
    /// `ToObjectSpace`. The value of an expression or the size of a text is
    /// something else.
    fn given_by<'a>(&self, name: &'a str) -> Option<&'a str> {
        let (verb, rest) = name.split_at(second_word(name)?);
        if gives(self.verb(verb)) && !matches!(rest, "Text" | "Expr" | "Expression" | "Node") { noun(rest) } else { None }
    }

    /// Writes what a function named for what it gets or makes gives back, and
    /// says whether the verb is one of those that always give it.
    fn made(&self, callee: &str, name: &mut String) -> Option<bool> {
        let callee = public(callee);
        // `tryGetPlayer` gives one or none.
        let callee = begins(callee, "try").filter(|rest| rest.starts_with(upper)).unwrap_or(callee);
        // `get_weight_table`.
        let title = if callee.contains('_') && second_word(callee).is_none() { Some(of_title(callee)?) } else { None };
        let callee = title.as_deref().unwrap_or(callee);
        let made = self.made_by(callee);
        let rest = made.or_else(|| self.given_by(callee))?;
        let asks = begins(callee, "get").is_some() || begins(callee, "find").is_some();
        let noun = if asks { unqualified(rest) } else { rest };
        // An acronym alone (`toCF`) would read as a constant.
        let named = if noun.bytes().any(|b| b.is_ascii_lowercase()) {
            camel_case(noun, name)
        } else {
            camel_case(&noun.to_ascii_lowercase(), name)
        };
        named.then_some(made.is_some())
    }

    /// What a function named like a type builds: `FrameClock()`, `PropertyOf()`.
    pub fn of_type_call(&self, callee: &str) -> Option<String> {
        if !callee.starts_with(upper) || !callee.contains(|c: char| c.is_ascii_lowercase()) {
            return None;
        }
        let callee = uncapitalized(callee);
        if acts(self.verb(words(&callee).next()?)) {
            return None;
        }
        let noun = self.made_by(&callee).or_else(|| of_predicate(&callee)).unwrap_or(&callee);
        let cut = ["New", "Of"].iter().find_map(|end| noun.strip_suffix(end).filter(|rest| rest.len() > 1));
        camel(cut.unwrap_or(noun))
    }

    /// What a verb that changes a value makes of it.
    pub fn result_of(&self, verb: &str) -> Option<Word> {
        Some(match self.verb(verb) {
            w::merge | w::deepMerge | w::shallowMerge => w::merged,
            w::clone | w::deepClone | w::shallowClone => w::clone,
            w::copy | w::deepCopy | w::shallowCopy => w::copy,
            w::sort => w::sorted,
            w::format => w::formatted,
            w::filter => w::filtered,
            w::map => w::mapped,
            w::parse => w::parsed,
            w::load => w::loaded,
            w::fetch => w::fetched,
            w::split => w::parts,
            w::join => w::joined,
            w::trim => w::trimmed,
            w::round => w::rounded,
            w::clamp => w::clamped,
            w::lerp => w::lerped,
            w::reverse => w::reversed,
            w::shuffle => w::shuffled,
            w::flatten => w::flattened,
            w::encode => w::encoded,
            w::jSONEncode => w::json,
            w::jSONDecode => w::decoded,
            w::decode => w::decoded,
            w::serialize => w::serialized,
            w::deserialize => w::deserialized,
            w::compress => w::compressed,
            w::decompress => w::decompressed,
            w::normalize => w::normalized,
            w::resolve => w::resolved,
            w::instantiate => w::instance,
            w::wrap => w::wrapped,
            w::unwrap => w::unwrapped,
            w::hash => w::hash,
            w::compute => w::computed,
            w::calculate => w::calculated,
            w::sum => w::sum,
            w::count => w::count,
            w::measure => w::measured,
            w::sample => w::sample,
            w::convert => w::converted,
            w::scale => w::scaled,
            w::rotate => w::rotated,
            w::translate => w::translated,
            w::transform => w::transformed,
            w::interpolate => w::interpolated,
            w::smooth => w::smoothed,
            w::snap => w::snapped,
            w::mix => w::mixed,
            w::blend => w::blended,
            w::invert => w::inverted,
            w::escape => w::escaped,
            w::unescape => w::unescaped,
            w::pad => w::padded,
            w::combine => w::combined,
            w::reduce => w::reduced,
            w::aggregate => w::aggregated,
            w::extend => w::extended,
            w::choose => w::chosen,
            w::tween => w::tween,
            w::spring => w::spring,
            w::diff => w::diff,
            _ => return None,
        })
    }

    /// What a function gives that is named for a change and what it changes:
    /// `sortedItems` of `sortItems`, `formattedTime` of `format_time`.
    pub fn of_change(&self, callee: &str) -> Option<String> {
        let mut parts = words(public(callee));
        let done = self.result_of(parts.next()?).filter(|done| self.participle(*done))?;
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
        let done = self.str(done).to_owned();
        Some(rest.into_iter().fold(done, |name, word| if snake { name + "_" + word } else { name + &capitalized(word) }))
    }

    /// Writes the callee read as what it gives: `scope:Computed(fn)` a
    /// `computed`, `rng:NextNumber()` a `number`, `x:Fire()` nothing.
    pub fn of_callee(&self, callee: &str, name: &mut String) -> bool {
        let callee = public(callee);
        if let Some(rest) = of_predicate(callee) {
            return camel_case(rest, name);
        }
        if self.made(callee, name).is_some() {
            return true;
        }
        name.clear();
        let first = words(callee).next();
        // `mergeDeep` gives something merged, whatever else it says.
        let done = || self.result_of(first?).filter(|done| self.participle(*done));
        if let Some(result) = self.result_of(callee).or_else(done) {
            name.push_str(self.str(result));
            return true;
        }
        // The first letter is taken for a small one: `X` of `XLocal`.
        let first = if second_word(callee) == Some(1) { &callee[..1] } else { first.unwrap_or_default() };
        let verb = self.verb(first);
        // The rest of a word that starts with a verb is no noun either.
        if callee.len() < 3 || acts(self.verb(callee)) || acts(verb) || makes(verb) || gives(verb)
            || !callee.starts_with(|c: char| c.is_ascii_alphabetic())
            || connective(&callee[..second_word(callee).unwrap_or(callee.len())])
        {
            return false;
        }
        let cut = callee.strip_suffix("Of").or_else(|| callee.strip_suffix("By")).filter(|rest| !rest.is_empty());
        camel_case(cut.unwrap_or(callee), name)
    }

    /// Whether a function is one that is called again for every frame.
    pub fn steps(&self, function: Word) -> bool {
        let mut verbs = words(self.str(function)).map(|word| self.verb(word)).skip_while(|word| *word == w::on);
        verbs.next().is_some_and(|verb| {
            matches!(verb, w::update | w::step | w::stepped | w::tick | w::heartbeat | w::render | w::animate | w::simulate)
        })
    }

    /// Whether a function says how far something is after a share of its time.
    pub fn eases(&self, function: Word) -> bool {
        let mut verbs = words(self.str(function)).map(|word| self.verb(word)).peekable();
        // `toQuart` measures.
        verbs.peek().is_some_and(|word| *word != w::to) && verbs.any(|word| {
            matches!(word, w::ease | w::easing | w::bezier | w::lerp | w::quad | w::cubic | w::quart | w::quint | w::sine | w::expo
                | w::circ | w::elastic | w::bounce | w::back | w::linear | w::quadratic | w::quartic | w::quintic | w::exponential
                | w::circular)
        })
    }

    /// A field that adds up time.
    pub fn timer(&self, field: Word) -> bool {
        words(self.str(field)).last().is_some_and(|word| {
            matches!(self.verb(word), w::time | w::elapsed | w::timer | w::clock | w::accumulator | w::accumulated | w::age)
        })
    }
}

fn makes(verb: Word) -> bool {
    matches!(verb, w::get | w::find | w::create | w::clone | w::resolve | w::ensure | w::build | w::make | w::normalize)
}

fn gives(verb: Word) -> bool {
    matches!(verb, w::add | w::next | w::to | w::compute | w::calculate | w::load | w::fetch | w::read | w::parse | w::render | w::spawn
        | w::generate | w::request | w::query | w::select | w::pick | w::choose | w::derive | w::extract | w::collect | w::gather
        | w::lookup | w::search | w::detect | w::determine | w::evaluate | w::measure | w::sample | w::allocate | w::register
        | w::compose | w::new | w::open | w::acquire | w::obtain | w::retrieve | w::wrap | w::r#as | w::decode | w::encode
        | w::expect | w::convert | w::calc)
}

/// Verbs that act and the operations of number libraries: what they give is
/// not "a fire" and not "a band".
fn acts(verb: Word) -> bool {
    matches!(verb, w::invoke | w::fire | w::destroy | w::set | w::add | w::remove | w::update | w::apply | w::play | w::stop
        | w::pause | w::resume | w::wait | w::connect | w::disconnect | w::clear | w::reset | w::save | w::send | w::emit
        | w::register | w::unregister | w::bind | w::unbind | w::call | w::run | w::start | w::init | w::initialize | w::push
        | w::pop | w::insert | w::append | w::prepend | w::attach | w::detach | w::r#move | w::show | w::hide | w::toggle
        | w::enable | w::disable | w::cancel | w::kick | w::ban | w::teleport | w::print | w::warn | w::log | w::sub | w::gsub
        | w::gmatch | w::find | w::rep | w::byte | w::len | w::get | w::put | w::delete | w::dispose | w::cleanup | w::clean
        | w::close | w::open | w::notify | w::dispatch | w::trigger | w::listen | w::subscribe | w::unsubscribe | w::mount
        | w::unmount | w::refresh | w::reload | w::flush | w::tick | w::step | w::advance | w::execute | w::exec | w::perform
        | w::r#do | w::process | w::handle | w::on | w::once | w::r#await | w::r#yield | w::suspend | w::throw | w::raise | w::error
        | w::assert | w::check | w::verify | w::test | w::ensure | w::require | w::r#use | w::r#try | w::catch | w::finally | w::then
        | w::defer | w::delay | w::schedule | w::queue | w::enqueue | w::dequeue | w::publish | w::broadcast | w::replicate
        | w::sync | w::animate | w::change | w::modify | w::mutate | w::configure | w::setup | w::install | w::uninstall
        | w::write | w::read | w::seek | w::scan | w::walk | w::visit | w::iterate | w::r#loop | w::repeat | w::retry | w::abort
        | w::exit | w::quit | w::kill | w::spawn | w::respawn | w::restore | w::backup | w::store | w::focus | w::blur | w::select
        | w::deselect | w::highlight | w::draw | w::paint | w::erase | w::validate | w::sanitize | w::bump | w::increment
        | w::decrement | w::accumulate | w::watch | w::observe | w::poll | w::ping | w::post | w::patch | w::make | w::create
        | w::build | w::new | w::destruct | w::construct | w::release | w::acquire | w::lock | w::unlock | w::grant | w::revoke
        | w::give | w::take | w::drop | w::pick | w::equip | w::unequip | w::cast | w::reject | w::fulfill | w::finish
        | w::complete | w::begin | w::end | w::peek | w::seed | w::activate | w::deactivate | w::trace | w::debug | w::prepare
        | w::compose | w::invalidate | w::mark | w::unmark | w::tag | w::untag | w::swap | w::exchange | w::replace | w::assign
        | w::reconcile | w::render | w::consume | w::produce | w::collect | w::gather | w::dump | w::eval | w::expect | w::tokenize | w::sign
        | w::band | w::bor | w::bxor | w::bnot | w::btest | w::shl | w::shr | w::lshift | w::rshift | w::arshift | w::lrotate
        | w::rrotate | w::extract | w::mul | w::div | w::idiv | w::r#mod | w::pow | w::neg | w::eq | w::ne | w::lt | w::le | w::gt
        | w::ge | w::cmp | w::ctz | w::clz)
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
fn camel_case(raw: &str, name: &mut String) -> bool {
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

pub(super) fn vague_key(key: &str) -> bool {
    key.len() < 7 && VAGUE_KEYS.iter().any(|vague| key.eq_ignore_ascii_case(vague))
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

/// What follows a verb at the start of a name, whatever the case of the first
/// letter.
fn begins<'a>(name: &'a str, verb: &str) -> Option<&'a str> {
    let (head, rest) = name.split_at_checked(verb.len())?;
    (head.as_bytes()[0].eq_ignore_ascii_case(&verb.as_bytes()[0]) && head[1..] == verb[1..]).then_some(rest)
}

/// Where the next word with a capital starts.
fn second_word(name: &str) -> Option<usize> {
    name.bytes().skip(1).position(|b| b.is_ascii_uppercase()).map(|at| at + 1)
}

/// `cloneFromNode`, `andThen`: a rest that starts with a connective qualifies
/// something else, it names nothing.
fn noun(rest: &str) -> Option<&str> {
    (rest.starts_with(upper) && !connective(&rest[..second_word(rest).unwrap_or(rest.len())])).then_some(rest)
}

fn connective(word: &str) -> bool {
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

fn participle(name: &str) -> bool {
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
    let ends = |all: &[&str]| all.iter().any(|end| many.ends_with(end));
    ends(&["sses", "xes", "zzes", "ches", "shes", "aliases", "atlases", "canvases", "biases", "gases", "lenses"])
        && !ends(&["caches", "aches", "axes"])
        || many.len() > 4 && many.ends_with("uses") && !ends(&["auses", "ouses", "fuses", "cuses"])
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
