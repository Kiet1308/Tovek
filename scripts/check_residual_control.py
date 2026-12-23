#!/usr/bin/env python3
"""Decompile every pinned residual-control fixture in both modes: all of them come out, with no synthetic control flow."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess

from bytecode_roundtrip import read_saved_bytecode


FIXTURE_ROOT = Path(__file__).resolve().parent.parent / "docs/failure_fixtures/residual_control_flow"
MANIFEST_PATH = FIXTURE_ROOT.with_name("residual_control_flow_manifest.json")
CONTROL_MARKER = re.compile(r"(^|[^\w])goto\s|controlFlowState|GenericFor(?:Init|Next)")
MODES = {"default": [], "strict": ["--strict-no-synthetic-control"]}


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def fixture_manifest():
    """The names of the inputs. Both the saved wrapper and the decoded bytecode are what they were."""
    manifest = json.loads(MANIFEST_PATH.read_text(encoding="utf-8"))
    if manifest.get("schema_version") != 1 or manifest.get("key") != 203:
        raise ValueError("invalid residual fixture manifest")
    entries = {entry["file"]: entry for entry in manifest["files"]}
    inputs = {path.relative_to(FIXTURE_ROOT).as_posix(): path for path in FIXTURE_ROOT.rglob("*.lua")}
    if not entries or len(entries) != len(manifest["files"]) or entries.keys() != inputs.keys():
        raise ValueError("residual fixture inventory mismatch")
    for name, source in inputs.items():
        entry, raw = entries[name], read_saved_bytecode(source)
        if (not raw or sha256(source.read_bytes()) != entry["fixture_sha256"]
                or sha256(raw) != entry["bytecode_sha256"] or raw[0] != entry["bytecode_version"]):
            raise ValueError(f"residual fixture hash mismatch: {name}")
    return sorted(entries)


def problems(names, output):
    """What is wrong with the outputs, by input."""
    expected = {Path(name).with_suffix(".luau").as_posix() for name in names}
    found = {path.relative_to(output).as_posix() for path in output.rglob("*.luau")}
    wrong = [f"{name}: unexpected output" for name in sorted(found - expected)]
    for name in sorted(expected):
        path = output / name
        text = path.read_text(encoding="utf-8") if path.is_file() else ""
        if not text.strip():
            wrong.append(f"{name}: no output")
        elif CONTROL_MARKER.search(text):
            wrong.append(f"{name}: synthetic control flow")
    return wrong


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--lifter", required=True, type=Path)
    parser.add_argument("--work", required=True, type=Path)
    args = parser.parse_args()
    names = fixture_manifest()
    work = args.work.resolve()
    work.mkdir(parents=True, exist_ok=True)
    failed = False
    for mode, flags in MODES.items():
        output = work / f"residual-control-{mode}"
        batch = subprocess.run([str(args.lifter.resolve()), "decompile-folder", str(FIXTURE_ROOT), str(output), "--key", "203",
                                "--threads", "1", "--emit-upvalue-analysis", "--verbose", *flags],
                               capture_output=True, timeout=120)
        (work / f"residual-control-{mode}.log").write_bytes(batch.stdout + batch.stderr)
        wrong = problems(names, output)
        print(f"residual {mode}: {len(names)} inputs, exit {batch.returncode}, {len(wrong)} wrong", *wrong, sep="\n  ")
        failed |= bool(batch.returncode or wrong)
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(main())
