//! `broken`: bytecode with a few bytes changed, as a whole request. Nothing it
//! holds may make the core panic or take long. `BROKEN=n` changed files of
//! each, `FROM=seed`. With `BROKEN_DIR=dir` the accepted ones go there with
//! their source, to be run against each other in the mock world.

use super::{Job, check::mutants::Dice};
use crate::engine::Request;
use std::{
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

static DONE: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];
static EMPTY: AtomicUsize = AtomicUsize::new(0);
static SLOWEST: Mutex<(Duration, String)> = Mutex::new((Duration::ZERO, String::new()));

fn number(name: &str, other: u64) -> u64 {
    std::env::var(name).ok().and_then(|n| n.parse().ok()).unwrap_or(other)
}

fn damage(bytes: &mut Vec<u8>, dice: &mut Dice) {
    for _ in 0..=dice.below(3) {
        let (at, from) = (dice.below(bytes.len()), dice.below(bytes.len()));
        match dice.below(16) {
            0..=3 => bytes[at] = dice.next() as u8,
            4..=6 => bytes[at] = bytes[from],
            7..=9 => bytes[at] = bytes[at].wrapping_add(1),
            10..=12 => bytes[at] = bytes[at].wrapping_sub(1),
            13 => bytes[at] ^= 1 << dice.below(8),
            // An instruction, or half of two.
            14 if at.max(from) + 4 <= bytes.len() => {
                let word: [u8; 4] = bytes[from..from + 4].try_into().expect("four bytes");
                bytes[at..at + 4].copy_from_slice(&word);
            }
            _ => bytes[at] = [0, 1, 0x7F, 0x80, 0xFF][dice.below(5)],
        }
    }
    if dice.below(200) == 0 {
        bytes.truncate(dice.below(bytes.len()));
    }
}

pub(super) fn run(mode: &str, job: &Job) -> Option<Result<String, String>> {
    if mode != "broken" {
        return None;
    }
    let folder = std::env::var("BROKEN_DIR").ok();
    let from = number("FROM", 0);
    let name = job.name.unwrap_or("?").replace(|c: char| !c.is_ascii_alphanumeric(), "_");
    let mut panics = Vec::new();
    for seed in from..from + number("BROKEN", 20) {
        let salt = job.bytecode.iter().fold(seed, |salt, &byte| salt.rotate_left(5) ^ u64::from(byte));
        let mut dice = Dice(salt.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut bytes = job.bytecode.to_vec();
        damage(&mut bytes, &mut dice);
        let request = Request::new(&bytes, job.key);
        let start = Instant::now();
        let done = request.execute();
        let took = start.elapsed();
        let mut slowest = SLOWEST.lock().expect("the time");
        if took > slowest.0 {
            *slowest = (took, format!("{name} seed {seed}"));
        }
        drop(slowest);
        DONE[0].fetch_add(1, Relaxed);
        match done {
            Err(failure) if failure.message.starts_with("panicked: ") => {
                panics.push(format!("seed {seed}: {}", failure.message));
                if let Some(folder) = &folder {
                    std::fs::write(format!("{folder}/{name}-{seed}.panic"), &bytes).expect("a folder");
                }
            }
            Ok(source) if bytes != job.bytecode => {
                DONE[1].fetch_add(1, Relaxed);
                EMPTY.fetch_add(usize::from(source.source.trim().is_empty()), Relaxed);
                if let Some(folder) = &folder {
                    std::fs::write(format!("{folder}/{name}-{seed}.luac"), &bytes).expect("a folder");
                    std::fs::write(format!("{folder}/{name}-{seed}.luau"), source.source).expect("a folder");
                }
            }
            _ => {}
        }
    }
    Some(if panics.is_empty() { Ok(String::new()) } else { Err(panics.join("; ")) })
}

pub(super) fn report() -> Option<String> {
    let [all, accepted] = [&DONE[0], &DONE[1]].map(|count| count.swap(0, Relaxed));
    let (time, place) = std::mem::take(&mut *SLOWEST.lock().expect("the time"));
    let empty = EMPTY.swap(0, Relaxed);
    (all != 0).then(|| {
        format!("{all} broken files, {accepted} of them accepted, {empty} with nothing in them; the slowest took {time:?}: {place}")
    })
}
