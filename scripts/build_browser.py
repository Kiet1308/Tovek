"""Build the website's in-browser Tovek: browser/ -> docs/assets/v3/tovek/tovek.wasm, and library.table beside it.

    python scripts/build_browser.py "V3" [--wasm-opt PATH]

wasm-opt comes with Binaryen (`npm i binaryen`); a path that ends in .js or has no .exe is run with node.
Check the result against the command line with `node scripts/check_browser.mjs <luau-lifter>`.
"""
import argparse, gzip, hashlib, json, os, pathlib, shutil, subprocess

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = pathlib.Path(os.environ.get("TOVEK_WASM_OUT", ROOT / "docs/assets/v3/tovek"))
TARGET = ROOT / "target/browser"
TABLE = ROOT / "luau-lifter/src/engine/library/public.table"


def run(*command, **kwargs):
    return subprocess.run([str(part) for part in command], check=True, **kwargs)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("version", help='shown on the page, e.g. "V3"')
    parser.add_argument("--wasm-opt", default=shutil.which("wasm-opt"), help="Binaryen's wasm-opt")
    args = parser.parse_args()
    if not args.wasm_opt:
        parser.error("wasm-opt not found: pass --wasm-opt")

    commit = subprocess.check_output(["git", "rev-parse", "--short", "HEAD"], cwd=ROOT, text=True).strip()
    # A panic traps at once, without a message: worker.js starts the module again. So nothing that unwinds or formats one
    # is in the module, and for that std has to be built along.
    # The home and checkout folders are taken out of the panic messages: they would name the person who built it.
    remap = [f"--remap-path-prefix={path}={name}" for path, name in
             ((ROOT, "tovek"), (pathlib.Path.home() / ".cargo", "cargo"), (pathlib.Path.home() / ".rustup", "rustup"))]
    env = os.environ | {
        "TOVEK_VERSION": args.version, "TOVEK_COMMIT": commit, "RUST_MIN_STACK": "134217728",
        "CARGO_ENCODED_RUSTFLAGS": "\x1f".join(["-Zunstable-options", "-Cpanic=immediate-abort", "-Clink-arg=-zstack-size=8388608", *remap]),
    }
    run("cargo", "build", "--locked", "--release", "--target", "wasm32-unknown-unknown", "-Zbuild-std=std,panic_abort",
        "--manifest-path", ROOT / "browser/Cargo.toml", "--target-dir", TARGET, cwd=ROOT, env=env)

    built = TARGET / "wasm32-unknown-unknown/release/tovek_browser.wasm"
    OUT.mkdir(parents=True, exist_ok=True)
    wasm = OUT / "tovek.wasm"
    runner = [] if args.wasm_opt.endswith(".exe") else ["node"]
    run(*runner, args.wasm_opt, built, "-o", wasm, "-Oz", "--strip-debug", "--strip-producers", "--strip-target-features",
        "--enable-bulk-memory", "--enable-sign-ext", "--enable-mutable-globals",
        "--enable-nontrapping-float-to-int", "--enable-multivalue", "--enable-reference-types")
    # What the command line has in it. The worker fetches it once the module runs, and unpacks it.
    table = gzip.compress(TABLE.read_bytes(), 9, mtime=0)
    (OUT / "library.table").write_bytes(table)
    data = wasm.read_bytes()
    info = {"version": args.version, "commit": commit, "sha256": hashlib.sha256(data).hexdigest(), "bytes": len(data),
            "gzip_bytes": len(gzip.compress(data, 9)), "bytes_before_wasm_opt": built.stat().st_size,
            "library_bytes": TABLE.stat().st_size, "library_gzip_bytes": len(table)}
    (OUT / "build.json").write_text(json.dumps(info, indent=2) + "\n", encoding="utf8")
    print(json.dumps(info, indent=2))


if __name__ == "__main__":
    main()
