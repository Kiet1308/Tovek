# Checking reconstructed library source

The public, holdout and support jobs in `.github/workflows/ci.yaml` use
`scripts/public_source_roundtrip.py`. Each profile fixes the original
source hash, compiler flags, bytecode version and requested optimization
and debug levels. Passing compilation and proving dataflow equivalence
are separate observations. The latter applies to the modeled bytecode
semantics. These jobs do not run Roblox services.

The lock in `source-proofs.json` addresses each profile separately. A
newly proved profile cannot offset a lost proof, a new disagreement or a
missing profile. Preserve all three requested levels even when the
compiler emits identical bytes for more than one of them.

## Optimization directives

Luau can override the requested optimization level in a source header.
The bytecode received by the decompiler does not include that comment.
The primary comparison always compiles the unmodified output at the
requested level. A separate `directive_check` records a controlled replay
for a single first-line `--!optimize N` with a different level. Mixed
native headers, repeated directives and unrecognized spellings are outside
this check. An override in the output prevents a replay.

The control file replaces just the directive with spaces, retaining the
line, byte offsets and all other source bytes. The control is compiled at
both levels. If the declared level cannot reproduce the **entire** input
bytecode, the check reports `input_mismatch` and stops. Otherwise it
recompiles the unchanged output at the declared level and compares it
with that same original input. `control_matches_requested` indicates
whether the control also reproduced the input at the requested level.
A match cannot identify a unique compiler setting.

The top-level `directive_checks` summary is supplemental. Its
`changed_input` count includes replays where removing the header changed
the bytes at the requested level. An execution error makes the job fail.
A successful replay never changes the primary dataflow status, the
original denominator, the fidelity score or the proof lock.
