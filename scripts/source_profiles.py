"""Compare public round-trip results by source identity and compiler profile.

One position in a lock row corresponds to one optimization level. A new
certificate never pays for a lost one, even within the same source file.
"""
from collections import Counter
import hashlib
import json
import re


STATES = frozenset(("proved", "unknown", "different"))


def manifest_id(manifest):
    text = json.dumps(manifest, sort_keys=True, ensure_ascii=False, separators=(",", ":"))
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def write_lock(path, name, manifest, report):
    """Lock the results of a complete run, once each lost proof was looked at.

    The other groups in the file stay, if they were made with the same tools.
    """
    fields = dict(schema_version=1, compiler_commit=manifest["compiler_commit"], compiler_flags=report["compiler_flags"],
                  debug_level=manifest["debug_level"], bytecode_version=report["bytecode_version"],
                  lifter_args=report["lifter_args"], optimization_levels=manifest["optimization_levels"])
    old = json.loads(path.read_text(encoding="utf-8")) if path.exists() else {}
    groups = {key: group for key, group in old.get("manifests", {}).items()
              if group["name"] != name and all(old[field] == value for field, value in fields.items())}
    profiles = {}
    for row in sorted(report["rows"], key=lambda row: (row["repo"], row["file"], row["opt"])):
        if row["status"] != "passed":
            raise ValueError(f"{row['repo']}/{row['file']} at O{row['opt']} did not pass")
        profiles.setdefault(row["repo"], {}).setdefault(row["file"], []).append(row["dataflow"]["status"])
    groups[manifest_id(manifest)] = dict(name=name, profiles=profiles)
    lock = dict(fields, manifests=dict(sorted(groups.items(), key=lambda group: group[1]["name"])))
    check_profiles(manifest, report, lock)
    text = json.dumps(lock, indent=2, ensure_ascii=False)
    # The levels of a file on one line.
    text = re.sub(r"\[\s+((?:\"\w+\"|\d)(?:,\s+(?:\"\w+\"|\d))*)\s+\]", lambda row: f"[{re.sub(r'\s+', ' ', row[1])}]", text)
    path.write_text(text + "\n", encoding="utf-8", newline="\n")


def check_profiles(manifest, report, lock):
    """Return all regressions, rejecting incomplete or incomparable evidence."""
    group = lock["manifests"].get(manifest_id(manifest))
    if group is None:
        raise ValueError("unrecognized public source manifest")
    levels = manifest["optimization_levels"]
    if (manifest["schema_version"] != 1 or report["schema_version"] != 1
            or lock["schema_version"] != 1 or levels != [0, 1, 2] or lock["optimization_levels"] != levels
            or lock["compiler_commit"] != report["compiler_commit_expected"]
            or lock["compiler_commit"] != manifest["compiler_commit"]
            or lock["debug_level"] != manifest["debug_level"]
            or lock["compiler_flags"] != report["compiler_flags"]
            or lock["bytecode_version"] != report["bytecode_version"]
            or lock["lifter_args"] != report["lifter_args"]):
        raise ValueError("public source profile differs from the lock")

    remaining = {}
    for source in manifest["sources"]:
        key = source["repo"], source["file"]
        if key in remaining:
            raise ValueError(f"duplicate source {key}")
        remaining[key] = source["source_sha256"]
    locked = {}
    for repo, files in group["profiles"].items():
        for path, statuses in files.items():
            key = repo, path
            if key not in remaining or len(statuses) != len(levels) or set(statuses) - STATES:
                raise ValueError(f"invalid locked result for {key}")
            source_hash = remaining.pop(key)
            for opt, status in zip(levels, statuses, strict=True):
                locked[repo, path, opt] = source_hash, status
    if remaining or not locked:
        raise ValueError("incomplete source profile lock")

    transitions = Counter()
    regressions = []
    for row in report["rows"]:
        key = row["repo"], row["file"], row["opt"]
        if type(row["opt"]) is not int or key not in locked:
            raise ValueError(f"duplicate or unexpected profile {key}")
        source_hash, previous = locked.pop(key)
        if row["source_sha256"] != source_hash:
            raise ValueError(f"source digest mismatch for {key}")
        current = row["dataflow"]["status"] if row["status"] == "passed" else row["status"]
        transitions[f"{previous}->{current}"] += 1
        if (row["status"] != "passed" or current not in STATES
                or previous == "proved" and current != "proved"
                or previous == "unknown" and current == "different"):
            regressions.append(dict(repo=key[0], file=key[1], opt=key[2], previous=previous,
                                    current=current, status=row["status"]))
    if locked:
        raise ValueError(f"missing {len(locked)} profiles, including {next(iter(locked))}")
    return dict(group=group["name"], total=sum(transitions.values()),
                transitions=dict(sorted(transitions.items())), regressions=regressions)
