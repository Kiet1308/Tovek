//! Which scripts of a folder are of one game: only those tell each other what
//! their objects are called. Whoever saves the scripts of a game gets a folder
//! for each service of Roblox that holds some, and the folder around these is the
//! game. Without any such folder, all scripts are taken for those of one.

use super::work::Work;
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

/// Those of which only a game has a folder. `Lighting`, `Players`, `Chat` and
/// `Teams` are services too, but also what others call a folder of modules, and
/// no game has scripts in them alone.
const SERVICES: [&str; 7] = [
    "ReplicatedFirst", "ReplicatedStorage", "ServerScriptService", "ServerStorage", "StarterGui", "StarterPlayer", "Workspace",
];

/// The folders around a script, from the outermost: `""`, `"a/"`, `"a/b/"`.
fn folders(rel: &str) -> impl DoubleEndedIterator<Item = &str> {
    std::iter::once("").chain(rel.match_indices('/').map(|(at, _)| &rel[..=at]))
}

/// The folder in which the first service on the way to a script stands.
fn around_service(rel: &str) -> Option<&str> {
    folders(rel).find(|folder| {
        let below = &rel[folder.len()..];
        // Some savers write a whole game into one folder, as
        // `ReplicatedStorage.Modules.Turret.lua`.
        let name = below.split_once('/').or_else(|| below.rsplit_once('.')?.0.split_once('.'));
        name.is_some_and(|(name, _)| SERVICES.contains(&name))
    })
}

/// Numbers the games and says of each script which it is of.
pub(super) fn tell_apart(work: &mut [Work]) {
    let games: FxHashSet<&str> = work.par_iter().filter_map(|item| around_service(&item.rel)).collect();
    // What is beside a game is another thing: the topmost folder without one.
    let above: FxHashSet<&str> = games.iter().flat_map(|game| folders(game).filter(move |folder| folder != game)).collect();
    let around = |rel| {
        let game = around_service(rel).or_else(|| folders(rel).rev().find(|folder| games.contains(folder)));
        game.or_else(|| folders(rel).find(|folder| !above.contains(folder))).or_else(|| folders(rel).last())
    };
    let around: Vec<_> = work.par_iter().map(|item| around(&item.rel)).collect();
    let mut numbers = FxHashMap::default();
    let numbers: Vec<usize> = around.iter().map(|&game| { let next = numbers.len(); *numbers.entry(game).or_insert(next) }).collect();
    work.iter_mut().zip(numbers).for_each(|(item, number)| item.game = number);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folder::work::WorkKind;

    /// Which game each script of a folder is of.
    fn games<const N: usize>(scripts: [&str; N]) -> [usize; N] {
        let work = |rel: &str| Work {
            input: rel.into(),
            output: rel.into(),
            output_root: Default::default(),
            rel: rel.into(),
            source_rel: rel.into(),
            kind: WorkKind::RawBytecode,
            volt_export: None,
            game: 7,
        };
        let mut work = scripts.map(work);
        tell_apart(&mut work);
        work.map(|item| item.game)
    }

    #[test]
    fn the_folder_around_the_services_is_a_game() {
        // One game, and what a saver writes beside its services.
        assert_eq!(games(["Players/Me/a.lua", "ReplicatedStorage/M/b.lua", "Workspace/c.lua", "d.lua", "nil/e.lua"]), [0; 5]);
        // Several, however deep they lie, and things that are beside them.
        assert_eq!(
            games([
                "One/ReplicatedStorage/a.lua", "One/nil/b.lua", "Three/Modules/c.lua", "Three/d.lua", "Two/Place 1/Players/Me/e.lua",
                "Two/Place 1/Workspace/f.lua", "Two/Place 2/StarterGui/g.lua", "Two/h.lua", "i.lua",
            ]),
            [0, 0, 1, 1, 2, 2, 3, 4, 5]
        );
        // All scripts of a game in one folder, by their full names.
        assert_eq!(games(["One/ReplicatedStorage.M.a.lua", "One/nil.b.lua", "Two/Workspace.c.lua"]), [0, 0, 1]);
        // One game inside of another's folder, but not of its services.
        assert_eq!(games(["Old/Workspace/a.lua", "Old/b.lua", "Workspace/c.lua", "d.lua"]), [0, 0, 1, 1]);
    }

    #[test]
    fn without_a_folder_that_only_a_game_has_all_are_one() {
        assert_eq!(games(["Client/a.lua", "Server/Shop/b.lua", "c.lua"]), [0; 3]);
        // Folders of modules, and modules that are called like a service.
        assert_eq!(games(["Modules/Lighting/a.lua", "Modules/Players/b.lua", "Shared/c.lua"]), [0; 3]);
        assert_eq!(games(["Fakes/Workspace.lua", "Fakes/StarterGui.luac", "Shared/a.lua"]), [0; 3]);
        // What stands inside of a service is a part of its game.
        assert_eq!(games(["ReplicatedStorage/Test/Workspace/a.lua", "ReplicatedStorage/b.lua"]), [0; 2]);
        assert_eq!(games([]), [0; 0]);
    }
}
