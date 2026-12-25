#!/usr/bin/env python3
"""Make the table of public libraries (luau-lifter/src/engine/library), or hold
the one inside a lifter against the sources with --check.

A manifest has the form of docs/source_corpus_v2.json. A repository is a Git
commit, or a folder in an archive: its own or that of the manifest. If `sources`
lists none of its files, all below `production_root` are taken but tests and
stories. Modules of other libraries among them stand under `carried`, with a home
and a licence of their own. The keys of the functions depend on how the engine
shapes a program: after a change of that, or of the compiler, make the table
again. Only names of variables go into it, never source text or comments.
"""
import argparse
import concurrent.futures
import json
import pathlib
import re
import subprocess
import tempfile
import urllib.request
import zipfile

from public_source_roundtrip import checkout
from roadmap_v2 import ROOT, checked, fixture_path, sha256

MANIFESTS = [ROOT / "docs" / name for name in
             ("source_corpus_v2.json", "engine-v3/source-holdout.json", "library/studio.json", "library/community.json")]
TABLE = ROOT / "luau-lifter/src/engine/library/public.table"
NOTICES = ROOT / "docs/library/NOTICES.md"
# Roblox compiles constant vectors into the bytecode. The rest is the default of
# the newest compiler: one build of a source finds those of all others.
FLAGS = ["--binary", "-O2", "-g2", "--vector-lib=Vector3", "--vector-ctor=new", "--vector-type=Vector3"]
# Roblox compiles these members into the bytecode as well. The public compiler cannot be told so.
MEMBERS = {b"zero": b"0, 0, 0", b"one": b"1, 1, 1", b"xAxis": b"1, 0, 0", b"yAxis": b"0, 1, 0", b"zAxis": b"0, 0, 1"}
MEMBER = re.compile(rb"\bVector3\.(" + b"|".join(MEMBERS) + rb")\b")
TEST = re.compile(r"(\.(spec|test|story|stories)\.|/(__tests__|__mocks__|tests?|jest\.config)[./])")


def unpack(archive, vendor):
    """The folder of an archive, which is loaded once."""
    folder = vendor / archive["sha256"][:16]
    packed = folder.with_suffix(".zip")
    if not packed.exists():
        request = urllib.request.Request(archive["url"], headers=archive.get("headers", {}))
        with urllib.request.urlopen(request, timeout=180) as answer:
            packed.write_bytes(answer.read())
    if sha256(packed) != archive["sha256"]:
        raise ValueError(f"not the pinned archive: {archive['url']}")
    if not folder.exists():
        with zipfile.ZipFile(packed) as files:
            files.extractall(folder)
    return folder


def version(root, file):
    """Name and version by the package manifest next to a file or above it."""
    for folder in file.parents:
        if (folder / "wally.toml").is_file():
            text = (folder / "wally.toml").read_text(encoding="utf-8")
            name, number = (re.search(rf'(?m)^{key}\s*=\s*"([^"]+)"', text)[1] for key in ("name", "version"))
            return f"{name.split('/')[-1]} {number}"
        if folder == root:
            return None


def as_roblox(source):
    return MEMBER.sub(lambda member: b"Vector3.new(" + MEMBERS[member[1]] + b")", source)


def called(repository):
    return " ".join(filter(None, map(repository.get, ("name", "version"))))


def sources(manifest, vendor):
    """The library and the path of every source."""
    vendor = vendor.resolve()
    checkout({**manifest, "repositories": [entry for entry in manifest["repositories"] if "commit" in entry]}, vendor, fetch=True)
    for repository in manifest["repositories"]:
        pinned = "commit" in repository
        root = vendor / repository["name"] if pinned else unpack(repository.get("archive") or manifest["archive"], vendor)
        files = [entry["file"] for entry in manifest["sources"] if entry["repo"] == repository["name"]]
        if not files:
            below = fixture_path(root, repository["production_root"]).rglob("*.lua*")
            files = sorted(path.relative_to(root).as_posix() for path in below if path.suffix in (".lua", ".luau"))
            files = [file for file in files if not TEST.search("/" + file)]
        if not files:
            raise ValueError(f"no sources: {repository['name']}")
        carried = {}
        for module in repository.get("carried", []):
            own = [file for file in files if any(pathlib.PurePosixPath(file).is_relative_to(path) for path in module["paths"])]
            if not own:
                raise ValueError(f"no sources: {module['name']} in {repository['name']}")
            carried |= dict.fromkeys(own, module)
        for file in files:
            path = fixture_path(root, file)
            named = version(root, path) if pinned and "version" not in repository else called(repository)
            named = named or repository["name"]
            owner = carried.get(file, repository)
            named = named if owner is repository else f"{owner['name']} in {named}"
            home = ", ".join(filter(None, (owner["lineage"], owner["license"]["spdx"])))
            yield f"{named} ({home})", path


def notices(manifests, vendor, texts):
    """The table of all libraries, and below it what NOTICES.md has there: the text of every licence."""
    text = ("# Public libraries\n\nTovek recognises functions of these libraries by a hash of what they do and takes the names\n"
            "of their variables from there. None of their text is in Tovek. `scripts/library_table.py` makes the\n"
            "table and keeps the licence texts below it.\n\n| Library | Copyright | Licence |\n| --- | --- | --- |\n")
    for repository in (entry for manifest in manifests for entry in manifest["repositories"]):
        for entry in (repository, *repository.get("carried", [])):
            licence = entry["license"]
            owners = licence.get("copyright")
            if not owners:
                lines = fixture_path(vendor / repository["name"], licence["path"]).read_text(encoding="utf-8").splitlines()
                owners = [line.strip() for line in lines if re.match(r"\s*Copyright (?!.*\[)\S*\s*\d", line)]
            owners = owners or [f"Copyright (c) the authors of {entry['lineage']}"]
            name = called(repository)
            name = f"[{name}]({repository['url'].removesuffix('.git')})" if "url" in repository else name
            name = name if entry is repository else f"{entry['name']} in {name}"
            for part in (licence["spdx"] or "").split(" AND "):
                if part and f"\n## {part}\n" not in texts:
                    raise ValueError(f"{NOTICES.name} has no text of {part}, the licence of {name}")
            spdx = f"[{licence['spdx']}]({licence['url']})" if "url" in licence else licence["spdx"] or "none stated"
            text += f"| {name} | {'; '.join(owners)} | {spdx} |\n"
    return text + texts


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--manifest", type=pathlib.Path, action="append",
                        help="instead of the ones that are shipped; may be repeated")
    parser.add_argument("--vendor", type=pathlib.Path, required=True, help="where the sources are kept, or loaded to")
    parser.add_argument("--compiler", type=pathlib.Path, required=True, help="luau-compile at NEWEST_LUAU_COMMIT")
    parser.add_argument("--lifter", type=pathlib.Path, required=True)
    parser.add_argument("--out", type=pathlib.Path, default=TABLE)
    parser.add_argument("--check", action="store_true", help="write nothing: the lifter has to know every function")
    parser.add_argument("--workers", type=int, default=3)
    args = parser.parse_args()
    args.vendor.mkdir(parents=True, exist_ok=True)
    manifests = [json.loads(path.read_text(encoding="utf-8")) for path in args.manifest or MANIFESTS]
    found = list(dict.fromkeys(row for manifest in manifests for row in sources(manifest, args.vendor)))
    with tempfile.TemporaryDirectory() as work, concurrent.futures.ThreadPoolExecutor(args.workers) as pool:
        def compiled(at):
            path = pathlib.Path(work, f"{at}-{found[at][1].name}")
            path.write_bytes(as_roblox(found[at][1].read_bytes()))
            code, _ = checked([args.compiler.resolve(), *FLAGS, path], timeout=60)
            path.write_bytes(code)
            return f"{found[at][0]}\t{path}\n"

        rows = pathlib.Path(work, "list.tsv")
        rows.write_text("".join(pool.map(compiled, range(len(found)))), encoding="utf-8")
        command = [args.lifter.resolve(), "library-table", rows, *([] if args.check else [args.out.resolve()])]
        done = subprocess.run(command, capture_output=True, text=True, encoding="utf-8")
    print(done.stdout + done.stderr, end="")
    if done.returncode == 0 and not args.check:
        print(f"{len(found)} sources, {args.out.stat().st_size} bytes: build the lifter again")
        if args.out == TABLE:
            text = NOTICES.read_text(encoding="utf-8")
            NOTICES.write_text(notices(manifests, args.vendor, text[text.index("\n## "):]), encoding="utf-8", newline="\n")
    return done.returncode


if __name__ == "__main__":
    raise SystemExit(main())
