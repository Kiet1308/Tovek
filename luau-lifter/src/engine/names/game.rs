//! What the scripts of one game tell of each other. The functions of a class
//! are stored under names, so a variable on which methods are called that only
//! one script of the game has is one of what that script makes:
//! `object:AimAt()` is `turret:AimAt()`. A guess, for which somebody has to
//! have all scripts at once: a script on its own knows nothing of it.

use super::{
    MEANINGFUL, Named, Namer, Reason, api,
    methods::Receiver,
    pool::hash,
    uses::{Home, Kind, any},
    vocabulary as w,
    words::{builtin, class_file, script_module_hint, upper},
};
use crate::{
    DecompileFailure,
    deserializer::constant::Constant,
    engine::{
        Limits,
        input::{Input, VerifiedChunk},
        isolated,
        program::Creation,
    },
    op_code::OpCode::{LOP_GETGLOBAL, LOP_GETIMPORT, LOP_GETTABLEKS, LOP_GETUPVAL, LOP_NOP, LOP_SETTABLEKS},
};

/// A better name than this is left alone.
const VAGUE: u8 = 30;

/// So many methods of a variable are looked at.
const METHODS: usize = 8;

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
struct Script {
    /// Empty if it has none that says anything.
    name: String,
    /// It can be that of a class.
    class: bool,
}

/// What one script tells the others.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Told {
    script: Script,
    /// The hashes of the names under which it stores a function with a parameter.
    members: Vec<u64>,
}

impl Told {
    /// Reads a script as far as that. Fails like a decompilation if it cannot be.
    pub fn read(bytecode: &[u8], key: u8, script_name: &str) -> Result<Self, DecompileFailure> {
        let name = script_module_hint(script_name).unwrap_or_default();
        let script = Script { class: class_file(script_name, &name), name };
        let members = match isolated(|| Input::read(bytecode, key, Limits::default()))? {
            Input::CompilerMessage(_) => Vec::new(),
            Input::Program(program) => members(&program),
        };
        Ok(Self { script, members })
    }
}

fn members(VerifiedChunk { chunk, facts }: &VerifiedChunk) -> Vec<u64> {
    let stored = |&Creation { home, child, pc, .. }: &Creation| {
        let (home, child) = (&chunk.functions[home.index()], &chunk.functions[child.index()]);
        let made = home.instructions[pc.index()].a;
        // Behind it stand the words that say what it captures, and what loads
        // the table: `function Class.prototype:Method()`.
        let behind = &home.instructions[pc.index() + 1 + usize::from(child.num_upvalues)..];
        let store = behind.iter().find(|word| {
            let loads = matches!(word.code, LOP_GETUPVAL | LOP_GETIMPORT | LOP_GETGLOBAL | LOP_GETTABLEKS);
            word.code != LOP_NOP && (word.a == made || !loads)
        })?;
        if child.num_parameters == 0 || store.code != LOP_SETTABLEKS || store.a != made {
            return None;
        }
        let Constant::String(name) = home.constants.get(store.aux as usize)? else { return None };
        chunk.string_table.get(name.checked_sub(1)?).map(|name| hash(name))
    };
    let mut members: Vec<u64> = facts.creations.iter().filter_map(stored).collect();
    members.sort_unstable();
    members.dedup();
    members
}

/// The scripts of a game by the names of their functions.
#[derive(Debug, Default, serde::Serialize)]
pub struct Game {
    /// In order.
    scripts: Vec<Script>,
    /// The hash of a name and the place of a script that has it, in order.
    members: Vec<(u64, u32)>,
}

impl Game {
    /// The same in whatever order the scripts come, and however often.
    pub fn new(told: impl IntoIterator<Item = Told>) -> Self {
        let mut told: Vec<Told> = told.into_iter().collect();
        told.sort_unstable();
        told.dedup();
        let of = |(at, one): (usize, &Told)| one.members.iter().map(|&member| (member, at as u32)).collect::<Vec<_>>();
        let mut members: Vec<_> = told.iter().enumerate().flat_map(of).collect();
        members.sort_unstable();
        Self { scripts: told.into_iter().map(|one| one.script).collect(), members }
    }

    /// The scripts that have a function of this name.
    fn with(&self, member: u64) -> &[(u64, u32)] {
        let rest = &self.members[self.members.partition_point(|one| one.0 < member)..];
        &rest[..rest.partition_point(|one| one.0 == member)]
    }

    /// The class that has all these methods, if no script of another name has
    /// them too.
    fn class(&self, methods: &[u64]) -> Option<&str> {
        let mut all = [&[][..]; METHODS];
        let all = &mut all[..methods.len()];
        all.iter_mut().zip(methods).for_each(|(with, &method)| *with = self.with(method));
        let fewest = *all.iter().min_by_key(|with| with.len())?;
        let mut found = None;
        for &(_, at) in fewest {
            if all.iter().all(|with| with.binary_search_by_key(&at, |one| one.1).is_ok()) {
                let script = &self.scripts[at as usize];
                if found.is_some_and(|found| found != script) {
                    return None;
                }
                found = Some(script);
            }
        }
        found.filter(|script| script.class).map(|script| &*script.name)
    }

    /// `Turret` of `BaseTurret`, unless another script is called that.
    fn without_prefix<'a>(&self, name: &'a str) -> &'a str {
        let rest = ["Abstract", "Base"].iter().find_map(|prefix| name.strip_prefix(prefix)).filter(|rest| rest.starts_with(upper));
        rest.filter(|rest| self.scripts.binary_search_by(|script| (*script.name).cmp(rest)).is_err()).unwrap_or(name)
    }
}

/// Calls objects without a good name what the script is called that has their
/// methods. What follows from their names comes with that of all others: before
/// it, many are still called `object`.
pub(super) fn objects(namer: &mut Namer<'_>, game: &Game) {
    let vague = |name| matches!(name, w::object | w::instance | w::item | w::value | w::data | w::result | w::entry);
    for at in 0..namer.on.open.len() {
        let local = namer.on.open[at];
        let Named { name, rank, .. } = namer.on.named[local.index()];
        let binding = namer.binding(local);
        if rank > VAGUE || rank != 0 && !vague(name) || !binding.has(any(&[Kind::Receiver])) {
            continue;
        }
        if binding.home == Home::Parameter(0) && namer.on.receivers[binding.function as usize] != Receiver::None {
            continue;
        }
        let mut methods = [0; METHODS];
        let mut count = 0;
        for used in namer.census.uses(local).iter().filter(|used| used.kind == Kind::Receiver) {
            let method = namer.text(used.name);
            // Those of Luau and Roblox do not tell whose the object is.
            if api::is_host(method, namer.pool.str(method)) {
                continue;
            }
            let method = hash(namer.source.bytes(used.name));
            if count < METHODS && !methods[..count].contains(&method) {
                methods[count] = method;
                count += 1;
            }
        }
        let Some(class) = game.class(&methods[..count]) else { continue };
        if namer.pool.is_deed(class) || namer.file.and_then(script_module_hint).as_deref() == Some(class) {
            continue;
        }
        let class = namer.pool.word(game.without_prefix(class));
        let Some(mut name) = namer.pool.camel(class) else { continue };
        // What `Turrets` makes is one of them. Of a longer name nobody knows:
        // `RangeLimits` are one thing, `TurretTools` make turrets.
        if let Some(one) = namer.pool.singular(name) {
            match namer.pool.str(name) {
                "settings" | "options" | "stats" | "controls" => {}
                many if many.contains(upper) => continue,
                _ => name = one,
            }
        }
        if !vague(name) && !builtin(name) && namer.fits(local, name) {
            namer.rename(local, Named { name, rank: MEANINGFUL, noun: true, why: Reason::Elsewhere });
        }
    }
}
