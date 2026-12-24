#!/usr/bin/env python3
"""Build the programs of a release for what they do most.

The same `cargo build` runs twice: once with counters, where `examples/lab.rs`
decompiles the fixtures of the tests; then with what was counted. On 1,500 real
scripts, none of which it was trained on, the core takes 4% fewer cycles. All
arguments go to cargo, as in

    python scripts/pgo_build.py --locked --release --target x86_64-pc-windows-msvc -p luau-lifter

Needs the `llvm-tools` component of the toolchain. The features and packages of
both builds have to be the same: the names in a profile hold a hash of them, and
a profile that does not fit is ignored without a word.
"""
import os
import pathlib
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parents[1]
SUFFIX = '.exe' if os.name == 'nt' else ''


def output(*command):
    return subprocess.check_output(command, cwd=ROOT, text=True).strip()


def main():
    cargo = sys.argv[1:]
    host = next(line[6:] for line in output('rustc', '-vV').splitlines() if line.startswith('host: '))
    target = cargo[cargo.index('--target') + 1] if '--target' in cargo else ''
    merge = pathlib.Path(output('rustc', '--print', 'sysroot'), 'lib/rustlib', host, 'bin/llvm-profdata' + SUFFIX)
    if not merge.is_file():
        sys.exit(f'{merge} is missing: rustup component add llvm-tools')

    def build(flag, folder, *more):
        env = os.environ | {'RUSTFLAGS': f'{os.environ.get("RUSTFLAGS", "")} {flag}', 'CARGO_TARGET_DIR': str(folder)}
        subprocess.run(['cargo', 'build', *cargo, *more], cwd=ROOT, env=env, check=True)

    final = pathlib.Path(os.environ.get('CARGO_TARGET_DIR', ROOT / 'target'))
    counting = final / 'pgo'
    with tempfile.TemporaryDirectory(dir=final if final.is_dir() else None) as work:
        work = pathlib.Path(work)
        build(f'-Cprofile-generate={work.as_posix()}', counting, '--example', 'lab')
        fixtures = (ROOT / 'luau-lifter/tests/fixtures').glob('*.luaubc')
        rows = [f'_\t{path.stem}\t{path}\t1\n' for path in sorted(fixtures)]
        (work / 'fixtures.tsv').write_text(''.join(rows), encoding='utf-8')
        # One thread: the counters are not atomic.
        env = os.environ | {'LLVM_PROFILE_FILE': str(work / 'raw'), 'LAB_THREADS': '1'}
        lab = counting / target / 'release/examples' / ('lab' + SUFFIX)
        subprocess.run([lab, 'new', work / 'fixtures.tsv'], env=env, stdout=subprocess.DEVNULL, check=True)
        profile = work / 'all.profdata'
        subprocess.run([merge, 'merge', '-o', profile, work / 'raw'], check=True)
        build(f'-Cprofile-use={profile.as_posix()}', final)


if __name__ == '__main__':
    main()
