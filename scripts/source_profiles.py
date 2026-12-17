"""Compare public round-trip results by source identity and compiler profile.

One position in a lock row corresponds to one optimization level. A new
certificate never pays for a lost one, even within the same source file.
"""
from collections import Counter
import hashlib
import json


STATES = frozenset(("proved", "unknown", "different"))


def manifest_id(manifest):
    text = json.dumps(manifest, sort_keys=True, ensure_ascii=False, separators=(",", ":"))
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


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
            or lock["compiler_flags"] != manifest["compiler_flags"]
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
