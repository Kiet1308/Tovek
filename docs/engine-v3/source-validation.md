# Checking reconstructed library source

The public, holdout and support jobs in `.github/workflows/ci.yaml` use
`scripts/public_source_roundtrip.py`. Each profile fixes the original
source hash, compiler flags, bytecode version and requested optimization
and debug levels. Passing compilation and proving dataflow equivalence
are separate observations. The latter applies to the modeled bytecode
semantics. These jobs do not run Roblox services.

Every profile runs twice: as version 9, which the public compiler writes by default,
and as version 14 with the flags of Roblox. The locks `source-proofs.json` and
`source-proofs-v14.json` address each profile separately. A newly proved profile cannot
offset a lost proof, a new disagreement or a missing profile. Preserve all three
requested levels even when the compiler emits identical bytes for more than one of them.
The validator knows less of version 14, so more of it is `unknown` there.

A proof can be lost because the output reads better: `return f(x)` for
`local y = f(x) return y`, or a call written into the argument that takes its
value. Lower an entry only with other evidence for that profile:
`scripts/mock_sources.py` runs the original and the output in the mock world at the
input's level and compares every event. CI does so for all profiles. Then let the run
write its lock:

```sh
python3 scripts/public_source_roundtrip.py ... --proof-lock docs/engine-v3/source-proofs.json --write-proof-lock public
```

The names are `public`, `libraries` and `support`, for `docs/source_corpus_v2.json`,
`source-holdout.json` and `source-support.json`. Say in the commit why proofs were lost.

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

## Tracking equal register values across control flow

`scripts/bytecode_value_graph.py` runs only after the earlier checks return
`unknown`. It reuses the bytecode decoder, definition analysis, CFG and
immediate open-pack validation. External main upvalues or a by-reference
capture exclude the entire chunk. An unpaired open-pack function must
match the original register graph exactly.

The checker pairs parameters by position. At each pair of instructions
it maintains a partition of both register files. Two slots in the same
class must hold equal values on **every** incoming path. The intersection
at a join groups slots by their pair of old and arriving labels. Losing
an equality schedules the block again, including on back edges.

Only a private `MOVE` or `LOADNIL`, and a `JUMP`, can advance independently.
All other steps require equal operation and operand shapes, equal values for
all inputs and the same ordered successors. A branch and its negation are one
operation with exchanged successors. One side may hold several copies of a
tail the other shares: each pair of sites that control reaches has to match.
Results use fresh paired classes outside the entire incoming
range. A result from a previous loop iteration therefore cannot silently
stand in for the current result. Caller clobbers, conditional writes,
the implicit iterator index, concatenation scratch slots and recursive
closure captures receive explicit handling.

This is a sufficient test within the graph model. It excludes debugger
and stack inspection, resource limits and observations of GC timing.
When the budget runs out, a register is invalid or the proof fails, the
result remains `unknown`. The checker never overrides a symbolic
disagreement or edits the source being evaluated.

## One table, two constructors

Luau builds `{ ["key"] = value }` with `NEWTABLE` and `{ key = value }` from a
`DUPTABLE` template. `scripts/bytecode_templates.py` gives both one form before
any comparison, where the hash part has the size of the keys and each key is
stored once, in order, before anything can see the table. A constant stored
into a table nothing has seen yet counts as part of its template.

## Running the Roact package outside Roblox

`scripts/check_roact.py` reads the same hash-pinned module and spec files
as the public and support jobs. It compiles and decompiles every module
separately. The sandbox's `--chunks` mode passes already loaded functions
to a driver. There is no filesystem or bytecode loading API in the guest.
The Luau driver supplies the module tree, cached imports, separate script
environments and a small subset of the test API. This exercises dynamic
module environments, including their effect on Luau import caching.

For each of O0, O1 and O2, each spec runs in a fresh VM in all four
combinations of original and reconstructed test and library. Every trace
must match the original O0 run. A pinned digest covers the original suite
and case names, import order, expectation kinds, explicit skips and case
completions. All 37 library modules must be loaded at least once. A
negative control swaps two captured bindings inside the host component
suite and must fail at the first affected test.

The 37 runnable spec files contain 178 executed cases and five upstream
skips. The driver observes 422 calls to `expect` in one traversal. Other
assertions inside module code also execute. The 444 VM runs repeat this
test set across profiles and combinations. Five additional spec files
need Roblox instances or platform services and remain outside this VM
check. See `ROBLOX_ONLY` in the runner. A passing spec does not change any
dataflow verdict.

Run after the pinned source jobs with the same vendor directory and the
current build of `scripts/benchmark_vm`.

```sh
python3 scripts/check_roact.py --vendor "$VENDOR" --compiler "$COMPILER" \
  --lifter target/release/luau-lifter --vm "$VM" --report engine-roact.json
```

## Running the Luau benchmark programs

`scripts/check_bench_runtime.py` compiles each program in the pinned
`luau/bench` tree at O0, O1 and O2, decompiles it, compiles it again at the
same level and runs both versions in the isolated VM. Sibling modules come
from the same side of the comparison. The random seed is fixed and the clock
counts its own calls, so the runs repeat.

The first run wraps the standard libraries. It compares the order, arguments
and results of up to 200,000 library calls, printed output, returned values
and errors. A program that reaches this limit runs a second time to
completion without the wrappers. Calls through string methods and contents
of tables passed to a library are not recorded.

This is a test over one execution of each program. Code that the program
never reaches is not covered. `unstable` marks a program whose original
version already differs between two runs, and `partial` one that did not
finish within the VM's time limit.

```sh
python3 scripts/check_bench_runtime.py --bench "$LUAU/bench" --compiler "$COMPILER" \
  --lifter target/release/luau-lifter --vm "$VM" --report bench-runtime.json
```
