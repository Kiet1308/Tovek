//! lab MODE LIST.tsv [OUT]          run one part of the new core on every file of a list; OUT is a folder, or a file NAME.txt
//! lab MODE=OTHER LIST.tsv          run two and compare their texts
//! lab MODE,OTHER,.. LIST.tsv       the least time of each over 12 turns; `lab new, LIST` for one; with LAB_THREADS=1
//! LIST: tab separated, `_ name path key`. Errors are counted by text without digits; LAB_THREADS=1 to time,
//! LAB_STACK=bytes for each thread. LAB_GAME=1: the files are the scripts of one game.
use luau_lifter::engine::{Game, Told, lab};
use rayon::prelude::*;
use std::{collections::BTreeMap, fs, time::Instant};

#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

type Out = Result<String, String>;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let files: Vec<(String, String, Vec<u8>, u8)> = fs::read_to_string(&args[2])
        .expect("a list")
        .lines()
        .map(|row| {
            let row: Vec<_> = row.split('\t').collect();
            (row[1].into(), row[2].into(), fs::read(row[2]).expect("a file of the list"), row[3].parse().expect("a key"))
        })
        .collect();
    let threads = std::env::var("LAB_THREADS").ok().and_then(|n| n.parse().ok()).unwrap_or(20);
    let stack = std::env::var("LAB_STACK").ok().and_then(|n| n.parse().ok()).unwrap_or(luau_lifter::DECOMPILE_STACK_BYTES);
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).stack_size(stack).build().unwrap();
    if std::env::var_os("LAB_PANIC").is_none() {
        std::panic::set_hook(Box::new(|_| {}));
    }
    let game = std::env::var_os("LAB_GAME").map(|_| {
        let start = Instant::now();
        let told: Vec<_> = pool.install(|| files.par_iter().filter_map(|(name, _, bytes, key)| Told::read(bytes, *key, name).ok()).collect());
        let read = start.elapsed().as_secs_f64();
        let game = Game::new(told);
        println!("the game read in {read:.4} s, put in order in {:.4} s", start.elapsed().as_secs_f64() - read);
        game
    });
    let all = |mode: &str| -> Vec<Out> {
        let start = Instant::now();
        let done: Vec<Out> = pool.install(|| {
            files.par_iter().map(|(name, _, bytes, key)| {
                std::panic::catch_unwind(|| lab::run(mode, bytes, *key, Some(name), game.as_ref())).unwrap_or_else(|payload| {
                    Err(format!("panic: {}", payload.downcast_ref::<String>().map(String::as_str)
                        .or(payload.downcast_ref::<&str>().copied()).unwrap_or("?")))
                })
            }).collect()
        });
        let mut errors = BTreeMap::<String, (usize, usize)>::new();
        for (at, error) in done.iter().enumerate().filter_map(|(at, out)| Some((at, out.as_ref().err()?))) {
            let text: String = error.chars().filter(|c| !c.is_ascii_digit()).take(160).collect();
            errors.entry(text).or_insert((0, at)).0 += 1;
        }
        println!("{mode}: {} files in {:.2} s, {} errors", files.len(), start.elapsed().as_secs_f64(), errors.values().map(|e| e.0).sum::<usize>());
        if let Some(report) = lab::report() {
            println!("  {report}");
        }
        let mut errors: Vec<_> = errors.into_iter().collect();
        errors.sort_by_key(|(_, (count, _))| std::cmp::Reverse(*count));
        for (text, (count, at)) in errors.into_iter().take(40) {
            println!("  {count:6}  {text}   {}", files[at].1);
        }
        done
    };
    if args[1].contains(',') {
        let mut least = BTreeMap::new();
        for mode in std::iter::repeat_n(args[1].split(',').filter(|mode| !mode.is_empty()), 12).flatten() {
            let start = Instant::now();
            pool.install(|| files.par_iter().for_each(|(name, _, bytes, key)| drop(lab::run(mode, bytes, *key, Some(name), game.as_ref()))));
            let (time, report) = (start.elapsed().as_secs_f64(), lab::report());
            let best = least.entry(mode).or_insert((f64::MAX, None));
            if time < best.0 {
                *best = (time, report);
            }
        }
        for (mode, (time, report)) in least {
            println!("{mode}: {time:.4} s  {}", report.unwrap_or_default());
        }
        return;
    }
    if let Some((a, b)) = args[1].split_once('=') {
        let (left, right) = (all(a), all(b));
        let differ: Vec<usize> = (0..files.len()).filter(|&at| left[at] != right[at]).collect();
        println!("{} differ", differ.len());
        for &at in differ.iter().take(12) {
            let (Ok(x), Ok(y)) = (&left[at], &right[at]) else {
                println!("  {}: one of them fails", files[at].1);
                continue;
            };
            let line = x.lines().zip(y.lines()).position(|(x, y)| x != y).unwrap_or(x.lines().count().min(y.lines().count()));
            println!("  {}:{}\n    {a}: {:?}\n    {b}: {:?}", files[at].1, line + 1, x.lines().nth(line), y.lines().nth(line));
        }
        return;
    }
    let done = all(&args[1]);
    if let Some(file) = args.get(3).filter(|out| out.ends_with(".txt")) {
        let all = files.iter().zip(&done).map(|((_, path, ..), out)| {
            format!("## {path}\n{}", out.as_ref().map_or_else(|error| format!("-- ERROR {error}\n"), Clone::clone))
        });
        fs::write(file, all.collect::<String>()).unwrap();
    } else if let Some(folder) = args.get(3) {
        for (at, out) in done.iter().enumerate().filter(|(_, out)| out.as_ref().map_or(true, |text| !text.is_empty())) {
            let path = format!("{folder}/{at:05}_{}.luau", files[at].0.replace(|c: char| !c.is_ascii_alphanumeric(), "_"));
            fs::create_dir_all(folder).unwrap();
            fs::write(path, out.as_ref().map_or_else(|error| format!("-- ERROR {error}\n"), Clone::clone)).unwrap();
        }
    }
}
