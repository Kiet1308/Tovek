//! What the scripts of a game call the objects of each other. The modules of
//! `fixtures/game` are compiled with Luau 0.751: `luau-compile --binary -O1 -g1
//! --fflags=false`.

use base64::prelude::*;
use luau_lifter::{
    BatchInput, EMIT_BINDING_PROVENANCE, EngineOptions, Request, decompile_batch, decompile_game,
    engine::{Game, Told},
    try_decompile_bytecode_with_script_name as alone,
};
use std::{path::PathBuf, process::Command};

const TURRET: &[u8] = include_bytes!("fixtures/game/Turret.luaubc");
/// Calls both methods of a turret, and [`HEAT`] calls one.
const BATTERY: &[u8] = include_bytes!("fixtures/game/Battery.luaubc");
const HEAT: &[u8] = include_bytes!("fixtures/game/Heat.luaubc");
/// Its methods go into `Winch.prototype`, one from inside a function, and one is
/// called as a method of Roblox.
const WINCH: &[u8] = include_bytes!("fixtures/game/Winch.luaubc");
const CRANE: &[u8] = include_bytes!("fixtures/game/Crane.luaubc");
/// Warms a turret, and keeps something that is named late.
const DEPOT: &[u8] = include_bytes!("fixtures/game/Depot.luaubc");

const GAME: [(&str, &[u8]); 5] = [
    ("Defence/Turret.lua", TURRET),
    ("Defence/Battery.lua", BATTERY),
    ("Defence/Heat.lua", HEAT),
    ("Port/Winch/init.lua", WINCH),
    ("Port/Crane.lua", CRANE),
];

fn together(scripts: &[(&str, &[u8])]) -> Vec<String> {
    let input = |&(name, bytecode)| BatchInput { bytecode, encode_key: 1, script_name: Some(name) };
    let items: Vec<_> = scripts.iter().map(input).collect();
    decompile_game(&items, EngineOptions::default()).into_iter().map(Result::unwrap).collect()
}

/// What [`BATTERY`] calls a turret if its class is in a file of this name.
fn turret_of(file: &str, others: &[(&str, &[u8])]) -> String {
    let mut scripts = vec![("Battery.lua", BATTERY), (file, TURRET)];
    scripts.extend(others);
    let source = together(&scripts).swap_remove(0);
    source.split_once("function Battery.fire(").unwrap().1.split_once(',').unwrap().0.to_owned()
}

#[test]
fn an_object_is_called_after_the_script_with_its_methods() {
    let [_, battery, heat, _, crane] = &together(&GAME)[..] else { panic!("five scripts") };
    assert!(battery.contains("if turret:AimAt(p, p2) then\n\t\tturret:Overheat("), "{battery}");
    assert!(heat.contains("function Heat.blend(turret)\n\tturret:Overheat(0.2)\n\treturn turret\n"), "{heat}");
    assert!(crane.contains("function Crane.lift(winch, p)\n\twinch:ReelIn(p)\n\twinch:PayOut(p / 2)\n"), "{crane}");
    // A model of Roblox has a scale as well.
    assert!(crane.contains("function Crane.look(object, p)\n\treturn object:GetScale(p)\n"), "{crane}");
}

#[test]
fn only_one_class_with_a_name_of_its_own_says_anything() {
    assert_eq!(turret_of("Turret.lua", &[]), "turret");
    // The same class at another place, and one that has only one of the methods.
    assert_eq!(turret_of("Turret.lua", &[("Old/Turret.lua", TURRET), ("Crane.lua", CRANE)]), "turret");
    assert_eq!(turret_of("Turret.lua", &[("Cannon.lua", TURRET)]), "object");
    for file in ["Turret v1.2.lua", "Turret.Old.lua", "ModuleScript.lua", "turret.lua", "TURRET.lua", "Object.lua", "Game.lua", "Encode.lua",
        "GetTurret.lua"] {
        assert_eq!(turret_of(file, &[]), "object", "{file}");
    }
    assert_eq!(turret_of("BaseTurret.lua", &[]), "turret");
    assert_eq!(turret_of("AbstractTurret.lua", &[("Turret.lua", CRANE)]), "abstractTurret");
    assert_eq!(turret_of("Turrets.lua", &[]), "turret");
    assert_eq!(turret_of("Lock.lua", &[]), "lock");
    assert_eq!(turret_of("TurretUtils.lua", &[]), "object");
    // The class itself.
    let own = together(&[("Turret.lua", TURRET), ("Turret.lua", BATTERY)]);
    assert_eq!(own[1], alone(BATTERY, 1, Some("Turret.lua")).unwrap());
}

#[test]
fn what_no_script_tells_is_called_as_in_a_script_alone() {
    let source = together(&[("Depot.lua", DEPOT), ("Turret.lua", TURRET)]).swap_remove(0);
    let own = alone(DEPOT, 1, Some("Depot.lua")).unwrap();
    assert!(own.contains("Maid = maid\n") && own.contains("object:Overheat("), "{own}");
    assert_eq!(source, own.replace("object", "turret"));
}

#[test]
fn neither_the_order_nor_the_threads_change_a_name() {
    let expected = together(&GAME);
    for threads in [1, 3] {
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
        for turn in 0..GAME.len() {
            let mut scripts = GAME;
            scripts.rotate_left(turn);
            scripts[1..].reverse();
            let mut sources = pool.install(|| together(&scripts));
            sources[1..].reverse();
            sources.rotate_right(turn);
            assert_eq!(sources, expected, "{threads} threads, turn {turn}");
        }
    }
}

#[test]
fn a_script_on_its_own_and_in_a_batch_knows_nothing_of_it() {
    let items = GAME.map(|(name, bytecode)| BatchInput { bytecode, encode_key: 1, script_name: Some(name) });
    let batch = decompile_batch(&items);
    for ((name, bytecode), source) in GAME.iter().zip(batch) {
        assert_eq!(source, alone(bytecode, 1, Some(name)));
        assert!(!source.unwrap().contains("(turret"));
    }
}

#[test]
fn the_analysis_says_that_another_script_told_the_name() {
    let game = Game::new([Told::read(TURRET, 1, "Turret.lua").unwrap()]);
    let settings = EngineOptions::from_flag_bits(EMIT_BINDING_PROVENANCE).unwrap();
    for (game, reason) in [(Some(&game), "another_script"), (None, "its_uses")] {
        let done = Request { settings, analysis: true, game, ..Request::new(HEAT, 1) }.execute().unwrap();
        assert_eq!(done.helped, game.is_some());
        let names = done.upvalue_analysis.unwrap().name_inference.unwrap();
        let rows = names["bindings"].as_array().unwrap();
        assert!(rows.iter().any(|row| row["reason"] == reason && (row["name"] == "turret") == game.is_some()), "{names}");
    }
}

/// The program, over folders.
#[test]
fn a_folder_is_a_game_unless_somebody_says_no() {
    let root = std::env::temp_dir().join(format!("tovek-game-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let write = |name: &str, bytecode: &[u8]| {
        let path = root.join("src").join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, BASE64_STANDARD.encode(bytecode)).unwrap();
    };
    let run = |args: &[&str]| -> (Vec<String>, String) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_luau-lifter"));
        command.current_dir(&root).args(["decompile-folder", "src", "out"]).args(args);
        let output = command.output().unwrap();
        let said = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{said}");
        let source = |(name, _): (&str, _)| {
            std::fs::read_to_string(root.join("out").join(PathBuf::from(name).with_extension("luau"))).unwrap()
        };
        (GAME.map(source).to_vec(), said)
    };
    let with_end = |sources: Vec<String>| -> Vec<String> { sources.into_iter().map(|source| source + "\n").collect() };
    let one_by_one = with_end(GAME.map(|(name, bytecode)| alone(bytecode, 1, Some(name)).unwrap()).to_vec());
    let game = with_end(together(&GAME));
    GAME.iter().for_each(|(name, bytecode)| write(name, bytecode));
    let helped = "Scripts with objects named after other scripts: 3\n";
    // With the key that is given, and with the one each script tells.
    for args in [&["--key", "1"][..], &[], &["--emit-upvalue-analysis"], &["--cache-dir", "cache"], &["--cache-dir", "cache"]] {
        let (sources, said) = run(args);
        assert_eq!(sources, game, "{args:?}");
        assert!(said.contains(helped), "{args:?}: {said}");
    }
    let (sources, said) = run(&["--no-game-names", "--cache-dir", "cache"]);
    assert_eq!(sources, one_by_one);
    assert!(!said.contains(helped), "{said}");
    // One class more, and what the cache holds is no answer any longer.
    write("Defence/Cannon.lua", TURRET);
    let (sources, _) = run(&["--cache-dir", "cache"]);
    assert_eq!(sources[..3], one_by_one[..3]);
    assert_eq!(sources[3..], game[3..]);
    let _ = std::fs::remove_dir_all(&root);
}

/// Two games side by side: each has a class with the methods of a turret, which
/// together would be no answer, and only one knows cranes.
#[test]
fn games_in_one_folder_know_nothing_of_each_other() {
    let root = std::env::temp_dir().join(format!("tovek-games-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let run = |scripts: &[(&str, &[u8])], names: &[&str]| -> (Vec<String>, String) {
        let _ = std::fs::remove_dir_all(root.join("src"));
        for (name, bytecode) in scripts {
            let path = root.join("src").join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytecode).unwrap();
        }
        let mut command = Command::new(env!("CARGO_BIN_EXE_luau-lifter"));
        let output = command.current_dir(&root).args(["decompile-folder", "src", "out", "--key", "1", "--cache-dir", "cache"]).output().unwrap();
        let said = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{said}");
        (names.iter().map(|name| std::fs::read_to_string(root.join("out").join(name)).unwrap()).collect(), said)
    };
    let scripts = [
        ("One/ReplicatedStorage/Turret.lua", TURRET), ("One/Workspace/Battery.lua", BATTERY), ("One/Workspace/Crane.lua", CRANE),
        ("Two/ReplicatedStorage/Cannon.lua", TURRET), ("Two/ReplicatedStorage/Winch.lua", WINCH), ("Two/Workspace/Battery.lua", BATTERY),
    ];
    let names = ["One/Workspace/Battery.luau", "Two/Workspace/Battery.luau", "One/Workspace/Crane.luau"];
    // The same script twice, and the cache holds both.
    for _ in 0..2 {
        let (sources, said) = run(&scripts, &names);
        assert!(sources[0].contains("turret:AimAt(") && sources[1].contains("cannon:AimAt("), "{sources:?}");
        assert!(!sources[2].contains("winch"), "{}", sources[2]);
        assert!(said.contains("Games, told apart by their folders: 2\nScripts with objects named after other scripts: 2\n"), "{said}");
    }
    // The same without the folders of the services is one game.
    let flat = scripts.map(|(name, bytecode)| (name.replace("ReplicatedStorage", "A").replace("Workspace", "B"), bytecode));
    let flat: Vec<_> = flat.iter().map(|(name, bytecode)| (name.as_str(), *bytecode)).collect();
    let (sources, said) = run(&flat, &["One/B/Battery.luau", "One/B/Crane.luau"]);
    assert!(sources[0].contains("object:AimAt(") && sources[1].contains("winch:ReelIn("), "{sources:?}");
    assert!(!said.contains("told apart"), "{said}");
    let _ = std::fs::remove_dir_all(&root);
}
