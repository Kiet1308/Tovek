# Replaying helper reconstruction

The corpus contains 1,632 small Luau programs. The source and driver generators live in [inline_cases.py](../../scripts/inline_cases.py). The [input lock](inline-baseline.json) fixes the source text, driver text, parameter permutations and stock bytecode for each of the 25 profiles. The lifter only receives the compiled bytes and the filename.

Run [check_inline_corpus.py](../../scripts/check_inline_corpus.py) with the same stock compiler, labeled compiler, AST tool and isolated benchmark VM as [CI](../../.github/workflows/ci.yaml). Use the pinned Luau revision listed in [inline_oracle.py](../../scripts/inline_oracle.py). The optional `--keep` directory must be new.

```sh
python3 scripts/check_inline_corpus.py \
  --compiler "$TOOLS/luau-compile" --labeled "$LABELED/luau-compile" \
  --ast "$TOOLS/luau-ast" --vm "$VM/benchmark-vm" \
  --lifter target/release/luau-lifter --workers 4 \
  --report target/inline-results.json --keep target/inline-review
```

For a failure, locate the row by `group` and `case`. The retained directory contains the original Luau, the original bytecode, the base64 input, the emitted source, the recompiled bytecode and the stats for the group. Compiler events and the VM observation digests are in the report. A label identifies a specific caller and helper prototype. The compiler may separately inline another call in the same file.

## Captured reads after call recovery

Keep the small regression in `luau-lifter/tests/fixtures/inlined_capture_before_return.luau` and its O2g1 bytecode together. The helper writes to the first returned local. The later read must observe the write.

The separate order check generates 17 use sites, three cell behaviors and two declaration forms. It covers all three input debug levels at O2 and recompiles the output at O0, O1 and O2. These 918 VM comparisons are separate from the call-recovery score. A read-only capture still permits the short form when safe.

```sh
python scripts/check_capture_order.py --compiler luau-compile --labeled labeled/luau-compile --vm benchmark-vm --lifter target/release/luau-lifter --report target/capture-order.json
```

## Worker binding identities

Run the built Worker in local workerd with Miniflare installed in a separate runtime directory. The checker generates six closure shapes, varies parent registers, and compiles each with all nine optimization and debug combinations. It first compares the Worker single and batch endpoints for the same request. It then recompiles each of the 378 responses at three optimization levels and checks all 1,134 VM observations against the original bytecode.

```sh
python scripts/check_worker_captures.py --compiler luau-compile --vm benchmark-vm --bundle luau-worker/build --runtime path/to/worker-runtime --report target/worker-captures.json
```

On Windows use `--bundle target/worker-bundle` after running `scripts/build_worker_windows.ps1`. The Worker smoke checks include an intentional malformed loop followed by valid items to verify panic isolation.

## What the checks establish

- The 768 development programs pair 48 source families with manual versions in multiline and single-line layouts. The profiles are O1g1 and O2g0 through O2g2.
- The 864 frozen programs cover 96 parameter permutations in three compiler profiles. Each has a real call, a manual expansion and a nearby variant. For every claimed recovery, the AST check resolves the helper binding by declaration location. In the permutation set it also compares the argument positions by binding identity.
- Both compilers must emit identical bytecode for every original. The unmodified compiler also compiles the output. The VM compares all driver lines, including return counts, nil positions, visible writes and callback order where exercised.
- Of 576 compiler-labeled target calls, 168 have an identical input and filename on a negative example. The checker requires abstention on these pairs. It also rejects unexpected calls on the 1,056 controls, duplicate recoveries and attribution to a different helper.
- Another 37 positive samples have an identical hand-written alternative outside those pairs. These use a local whose unreachable write makes the compiler reserve a result register. Check `additional_manual_stores` in the report for their digests. The runner verifies exact byte identity, zero compiler inline events in the alternative and zero output claims. These extra witnesses do not change the original 1,632-case denominator.
- Six more positives have an identical hand-written expression, an annotated Boolean or a conditional value. Their digests are in `additional_manual_expressions`. Taken together, 211 of the 576 positives have a verified explanation with no call to the helper.
- A different ambiguity occurs when the caller retains only the first of two returned values. In four profiles, ten different inputs to the dropped slot per profile give the same bytes with the same compiler event. Check `erased_argument_variants`. Three of those profiles also have manual controls. The fourth demonstrates missing argument evidence even with private lines.
- Every reported call has an argument audit. The frozen set compares parameter order (`arguments_checked`). The development set compares the original and emitted ASTs by binding, literal type and value, field name, grouping and nested callback arguments (`source_arguments_checked`). Unsupported forms fail the check.
- Agreement with the original source can coexist with other valid spellings. The twelve `unused_position_variants` show that a callback may supply an ignored argument or run after it. Each spelling gives the same bytes and compiler-labeled helper in the tested profiles.
- In `arity_rivals`, two different compiler-labeled callees can produce the same input. The nine programs exercise zero, partial and full debug information. Only one input has a distinct parameter range identifying the longer helper. The other eight require abstention.
- `disposition` counts each positive once and `ambiguity_evidence` keeps every witness. The current lock requires 364 calls with the reference argument expressions. Another 211 positives are indistinguishable from hand-written code with no call, and one further positive has an erased input. These are development results. They do not establish the precision or recall of the matcher on unrelated modules.
- The lock records the old V3 claim counts at `7378e6a` and the specific positive cases that may no longer be lost. A gain in one family cannot hide a loss in another. When promoting new cases, inspect the labels, AST and VM results for each case. Keep input digests unchanged for this version of the corpus.

## Record constructors on full programs

The [record check](../../scripts/check_record_helpers.py) uses two files
from the pinned Luau checkout. The stock and labeled compilers must produce
identical bytecode on both the upstream source and the emitted Luau. The
comparison retains the ordered owner, lexical prototype, callee, formal
parameter counts, nesting depth and result count of each event. Recompilation
of a single restored helper can produce many nested inline events.

The pinned `physics` program has 428 events for `vec`, 22 for
`createDistanceJoint`, 31 for `createRevoluteJoint` and four for
`createWheelJoint`. The collision benchmark `cdx` has one for `RBNode_new`.
The VM runs both sources at O0, O1 and O2 using identical local scaffolding
in place of the benchmark module loader. Each program must complete its own
checks. These observations cover the selected events and workloads only.

```sh
python3 scripts/check_record_helpers.py --luau "$LUAU" \
  --compiler "$TOOLS/luau-compile" --labeled "$LABELED/luau-compile" \
  --vm "$VM/benchmark-vm" --lifter target/release/luau-lifter \
  --report target/record-helpers.json
```

## Inspecting a decision

- `--stats-json <file>` counts the calls put back, by the function they call (`calls_by_helper`) and also by the function they stand in and the arguments written (`calls_by_owner`).
- `--emit-binding-provenance` in folder mode says of each such call where it stands in the text and which prototype it calls.
- `cargo run --release -p luau-lifter --example lab -- calls LIST` prints for each file of a list which code was taken for a copy of which function. The rules for that, and why each is safe, are at the top of the files in `luau-lifter/src/engine/calls/`.

A match does not establish equivalence for every possible environment. Absence of an identical negative example is insufficient to establish unique historical source.
