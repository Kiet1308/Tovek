//! What a function gives, told by its name alone: `ownPlot` of `getOwnPlot`,
//! `sortedItems` of `sortItems`, `emitter` of `ParticleEmitter()`. A name is
//! taken apart once; what decides is whether the vocabulary has its first word,
//! and as what kind of verb.

use super::{
    pool::{By, Own, Pool, Word},
    vocabulary as w,
    words::{
        camel, camel_case, capitalized, connective, noun, of_hook, of_predicate, of_title, participle, public,
        second_word, uncapitalized, unqualified, upper, words,
    },
};

/// The name of a function taken apart. The case of its first letter says nothing.
#[derive(Clone, Copy)]
struct Callee<'a> {
    /// Without the `_` of a private one.
    name: &'a str,
    /// Its first word as the vocabulary has it, and all of it.
    verb: Word,
    whole: Word,
    /// What stands behind the first word, if a capital follows it at once.
    rest: Option<&'a str>,
}

impl Pool {
    fn callee<'a>(&self, name: &'a str) -> Callee<'a> {
        let name = public(name);
        let first = words(name).next().unwrap_or_default();
        let verb = self.verb(first);
        let whole = if first.len() == name.len() { verb } else { self.verb(name) };
        let rest = second_word(name).filter(|&at| at == first.len()).map(|at| &name[at..]);
        Callee { name, verb, whole, rest }
    }

    /// Whether a name says what is done, like `Encode` and `CreateButton`, and
    /// not what does it. Verbs that are nouns too, `lock` or `request`, do not.
    pub fn is_deed(&self, name: &str) -> bool {
        matches!(self.callee(name).verb, w::apply | w::calculate | w::compress | w::compute | w::convert | w::create | w::decode
            | w::decompress | w::deserialize | w::encode | w::ensure | w::fetch | w::find | w::generate | w::get | w::make | w::merge
            | w::normalize | w::parse | w::remove | w::resolve | w::serialize | w::set | w::validate)
    }

    /// The word of the vocabulary a verb is, whatever its first letter.
    pub fn verb(&self, verb: &str) -> Word {
        let mut small = [0; 24];
        let Some(small) = small.get_mut(..verb.len()) else { return w::NOTHING };
        small.copy_from_slice(verb.as_bytes());
        if let [first, ..] = small {
            first.make_ascii_lowercase();
        }
        std::str::from_utf8(small).map_or(w::NOTHING, |verb| self.known(verb))
    }

    /// What a function of that name gives. `by`: how it is reached.
    pub fn gives(&mut self, by: By, name: Word) -> Option<Own> {
        self.derived(by, name, |pool, callee| {
            let mut said = None;
            let name = pool.draft(|pool, name| {
                said = pool.says(pool.str(callee), by, name);
                said.is_some()
            })?;
            said.map(|(rank, noun)| Own { name, rank, noun })
        })
    }

    /// Writes what a function gives, and says how sure that is and whether it is
    /// a noun.
    fn says(&self, text: &str, by: By, name: &mut String) -> Option<(u8, bool)> {
        let callee = self.callee(text);
        let asked = of_predicate(callee.name);
        if by == By::Method {
            if let Some(got) = text.strip_prefix("Get").filter(|rest| !rest.is_empty()) {
                return camel_case(unqualified(got), name).then_some((60, true));
            }
        } else {
            if let Some(used) = of_hook(text) {
                return camel_case(used, name).then_some((44, true));
            }
            if let Some(asked) = asked {
                return camel_case(asked, name).then_some((60, true));
            }
        }
        if let Some(sure) = self.made(callee, name) {
            let rank = match name.as_str() {
                _ if by == By::Method => if sure { 54 } else { 40 },
                // `findChild(x, "Drop")`: what it looks for says more, if anything does.
                "child" | "descendant" => 20,
                // Everything on a screen is one: where it is put says which.
                "element" => 40,
                _ if sure => 60,
                _ => 40,
            };
            return Some((rank, true));
        }
        name.clear();
        if let Some(changed) = self.changed(callee) {
            name.push_str(&changed);
            return Some((40, true));
        }
        if by == By::Variable {
            // Of a variable only a verb or a type says what it makes:
            // `callback()` does not.
            name.push_str(&self.built(callee, text)?);
            return Some((41, true));
        }
        if by != By::Method
            && callee.name.len() == text.len()
            && let Some(result) = result_of(callee.whole)
        {
            name.push_str(self.str(result));
            return Some((60, !participle(name)));
        }
        let given = match asked {
            _ if by == By::Global => false,
            Some(asked) => camel_case(asked, name),
            None => self.given(callee, name),
        };
        // `merged` of `mergeDeep` says what was done, `computed` of `Computed`
        // what it is.
        given.then(|| (24, !participle(name) || text.to_ascii_lowercase().ends_with(name.as_str())))
    }

    /// What a function named for what it gets or makes gives back: `ownPlot` of
    /// `getOwnPlot`, `track` of `loadTrack`, `item` of `findItemByName`.
    pub fn of_maker(&mut self, callee: Word) -> Option<Word> {
        self.once(By::Maker, callee, |pool, callee, name| pool.made(pool.callee(callee), name).is_some())
    }

    /// What a function gives that hardly takes the same: `FindPlayer(part)`,
    /// `createButton(parent)`. In public sources one in ten of these has a parameter
    /// called so; with a verb that does something to what it names every second.
    pub fn of_giver(&mut self, callee: Word) -> Option<Word> {
        let verb = self.callee(self.str(callee)).verb;
        let takes = matches!(verb, w::add | w::register | w::resolve | w::normalize | w::clone | w::ensure | w::open | w::load | w::convert);
        if takes { None } else { self.of_maker(callee) }
    }

    /// Writes that, and says whether the verb is one of those that always give it.
    fn made(&self, callee: Callee<'_>, name: &mut String) -> Option<bool> {
        // `tryGetPlayer` gives one or none.
        let callee = match callee.rest {
            Some(rest) if callee.verb == w::r#try => self.callee(rest),
            _ => callee,
        };
        // `get_weight_table`.
        let snake = callee.rest.is_none() && callee.name.contains('_') && second_word(callee.name).is_none();
        let title = if snake { Some(of_title(callee.name)?) } else { None };
        let callee = title.as_deref().map_or(callee, |title| self.callee(title));
        let made = made_by(callee);
        let rest = made.or_else(|| given_by(callee))?;
        let noun = if matches!(callee.verb, w::get | w::find) { unqualified(rest) } else { rest };
        // An acronym alone (`toCF`) would read as a constant.
        let named = if noun.bytes().any(|b| b.is_ascii_lowercase()) {
            camel_case(noun, name)
        } else {
            camel_case(&noun.to_ascii_lowercase(), name)
        };
        named.then_some(made.is_some())
    }

    /// What a function named like a type builds: `FrameClock()`, `PropertyOf()`.
    fn built(&self, callee: Callee<'_>, text: &str) -> Option<String> {
        if !text.starts_with(upper) || !text.contains(|c: char| c.is_ascii_lowercase()) || acts(callee.verb) {
            return None;
        }
        let text = uncapitalized(text);
        let noun = made_by(callee).or_else(|| of_predicate(&text)).unwrap_or(&text);
        let cut = ["New", "Of"].iter().find_map(|end| noun.strip_suffix(end).filter(|rest| rest.len() > 1));
        camel(cut.unwrap_or(noun))
    }

    /// What a verb makes of a value.
    pub fn result_of(&self, verb: Word) -> Option<Word> {
        result_of(self.verb(self.str(verb)))
    }

    /// What a function gives that is named for a change and what it changes:
    /// `sortedItems` of `sortItems`, `formattedTime` of `format_time`.
    fn changed(&self, callee: Callee<'_>) -> Option<String> {
        let done = result_of(callee.verb).filter(|done| self.participle(*done))?;
        // `snapPointToPlane` gives a point, `mergeDeep` says how.
        let what = |word: &&str| {
            noun(&capitalized(word)).is_some() && !matches!(uncapitalized(word).as_str(), "deep" | "shallow" | "async" | "all"
                | "recursive" | "down" | "up")
        };
        let rest: Vec<_> = words(callee.name).skip(1).take_while(what).collect();
        if rest.is_empty() || rest.len() > 2 {
            return None;
        }
        let snake = !callee.name.contains(upper);
        let done = self.str(done).to_owned();
        Some(rest.into_iter().fold(done, |name, word| if snake { name + "_" + word } else { name + &capitalized(word) }))
    }

    /// Writes the callee read as what it gives: `scope:Computed(fn)` a
    /// `computed`, `rng:NextNumber()` a `number`, `x:Fire()` nothing.
    fn given(&self, callee: Callee<'_>, name: &mut String) -> bool {
        let Callee { name: text, verb, whole, .. } = callee;
        // `mergeDeep` gives something merged, whatever else it says.
        let done = || result_of(verb).filter(|done| self.participle(*done));
        if let Some(result) = result_of(whole).or_else(done) {
            name.push_str(self.str(result));
            return true;
        }
        // The rest of a word that starts with a verb is no noun either.
        if text.len() < 3 || acts(whole) || acts(verb) || makes(verb) || gives(verb)
            || !text.starts_with(|c: char| c.is_ascii_alphabetic())
            || connective(&text[..second_word(text).unwrap_or(text.len())])
        {
            return false;
        }
        let cut = text.strip_suffix("Of").or_else(|| text.strip_suffix("By")).filter(|rest| !rest.is_empty());
        camel_case(cut.unwrap_or(text), name)
    }

    /// What a function of the script gives that is only named, not told: `plot`
    /// of `plotOf`, `rootPart` of `rootPart`.
    pub fn of_function(&mut self, function: Word) -> Option<Word> {
        self.once(By::Function, function, |pool, function, name| {
            let text = ["Of", "For", "_of", "_for"].iter().find_map(|end| function.strip_suffix(end)).unwrap_or(function);
            // `rgbToLuv`, `deepEqual`, `getid`: a phrase or a verb after all.
            let phrase = |text: &str| {
                let word = pool.verb(text);
                acts(word) || makes(word) || gives(word)
                    || matches!(&*uncapitalized(text), "to" | "from" | "by" | "with" | "in" | "at" | "and" | "or" | "if" | "equal")
            };
            let glued = ["get", "set", "make", "calc", "is", "has", "find", "create", "adjust", "capture", "correct", "prompt", "locate", "fill"]
                .iter()
                .any(|verb| text.starts_with(verb));
            let changes = words(text).next().is_some_and(|first| ["ize", "ise", "ify"].iter().any(|end| first.ends_with(end)));
            // Nobody says `vec2` for the second of `vec()`.
            text.len() > 3 && !glued && !changes && !words(text).skip(1).any(phrase) && pool.given(pool.callee(text), name)
        })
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

    /// The parameters of a curve like `inOutQuad`, in the order they have in
    /// every script that moves a value from `start` by `change`.
    pub fn curve(&self, function: Word, count: usize) -> &'static [Word] {
        const ELASTIC: &[Word] = &[w::t, w::start, w::change, w::duration, w::amplitude, w::period];
        const BACK: &[Word] = &[w::t, w::start, w::change, w::duration, w::overshoot];
        let mut way = false;
        let last = words(self.str(function)).map(|word| self.verb(word)).inspect(|&word| way |= matches!(word, w::r#in | w::out)).last();
        match last {
            Some(w::linear) if count == 4 => &BACK[..4],
            Some(w::elastic) if way => ELASTIC,
            Some(w::back) if way => BACK,
            Some(last) if way && last != w::lerp && last != w::bezier && self.eases(function) => &BACK[..4],
            _ => &[],
        }
    }

    /// Whether a function answers with yes or no.
    pub fn asks(&self, function: Word) -> bool {
        let mut all = words(self.str(function)).map(str::to_ascii_lowercase);
        all.next().is_some_and(|verb| matches!(&*verb, "is" | "are" | "has")) && all.next().is_some()
    }

    /// Whether a function calls another one with every new value of what it is
    /// told by name.
    pub fn watches(&self, function: Word) -> bool {
        let text = self.str(function);
        matches!(text, "OnChange" | "OnChanged" | "OnSet" | "onChange" | "onChanged" | "onSet")
            || matches!(words(text).next(), Some("observe" | "Observe")) && !["Tag", "Child", "Descendant", "Key"].iter().any(|other| text.contains(other))
    }

    /// A field that adds up time.
    pub fn timer(&self, field: Word) -> bool {
        words(self.str(field)).last().is_some_and(|word| {
            matches!(self.verb(word), w::time | w::elapsed | w::timer | w::clock | w::accumulator | w::accumulated | w::age)
        })
    }
}

/// Verbs whose object is what the call gives: `getOwnPlot`, `createButton`. Not
/// `summarize` (a summary of a status is no status), nor verbs that act
/// (`apply`, `update`). `getOrCreateFXPart` is one phrase.
fn made_by(callee: Callee<'_>) -> Option<&str> {
    if matches!(callee.verb, w::get | w::find)
        && let Some(rest) = callee.rest.and_then(|rest| rest.strip_prefix("Or").or_else(|| rest.strip_prefix("And")))
        && rest.starts_with(upper)
    {
        let verbs = ["Create", "Make", "Build", "Get", "Find", "Spawn", "WaitFor"];
        return noun(verbs.iter().find_map(|verb| rest.strip_prefix(verb)).unwrap_or(rest));
    }
    callee.rest.filter(|_| makes(callee.verb)).and_then(noun)
}

/// Verbs of methods whose object is what they give: `NextNumber`,
/// `ToObjectSpace`. The value of an expression or the size of a text is
/// something else.
fn given_by(callee: Callee<'_>) -> Option<&str> {
    let of_code = |rest: &&str| matches!(*rest, "Text" | "Expr" | "Expression" | "Node");
    callee.rest.filter(|rest| gives(callee.verb) && !of_code(rest)).and_then(noun)
}

/// What a verb that changes a value makes of it.
fn result_of(verb: Word) -> Option<Word> {
    Some(match verb {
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
