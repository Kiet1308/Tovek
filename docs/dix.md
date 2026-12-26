# DIX, the Luau decompiler index

DIX (Decompiler Intelligence Index) gives every Luau decompiler one number from 0 to 100. A
decompiler reads bytecode and writes source; DIX runs that source, compares it with the original,
and asks how much of the original a reader gets back.

[See the board](https://kiet1308.github.io/Tovek/dix/) (it shows index 1.1 and, until the first
round of version 2 is held, a trial of it that is no ranking). The scorer is `scripts/dix.py`. Everything that makes a score is in this repository, and `scores.json` keeps the result of every single case.

**Who runs this.** DIX is kept by the author of Tovek, and Tovek is one of the tools it ranks. The
section [Fair play](#fair-play) says what that means and what is done about it.

## What is measured

| | Weight | Question | How |
|---|---|---|---|
| **Correct** | 1/2 | Does the output do what the bytecode did? | It is compiled again at the level of its input and run in the same world as the original: prints, results, errors, and the library calls that change something or ask the world are compared |
| **Struct** | 1/4 | Is the program built like the source? | The syntax trees of both, names, layout and style left aside, are aligned; the score is the share they have in common |
| **Names** | 1/4 | Do the variables have their names? | Each variable of the output is paired with the source variable used in the same places, one to one; the score is the F1 of pairs with the same name |

**Correct** has two halves of equal weight.

- *Real programs:* the files of Luau's own benchmark programs. One file is one item. It is judged in
  every program it is part of, while the other files stay as Luau compiled them, so a wrong module is
  one failure and not one for every program that loads it. It is right only when all its levels
  (`-O0`, `-O1`, `-O2`, and `-O2` without debug info) and all its variants are right. A variant is a
  copy changed by `emi_fuzz.py` in ways that keep what it prints. A file counts only if the programs
  print something else when an empty file stands in its place.
- *Generated programs:* 3,000 new ones for each round from the typed grammar of
  `fuzz_roundtrip.py`, each at one of the nine `-O`/`-g` levels, in five sizes from about 100 to
  1,000 lines. What they are asked is drawn too.

Points are `25 × log10((items + 1) / (failed + 1))`, at most 100: **every factor of ten of right items
for each failure is worth 25 points.** 99% right is about 50 points, 99.9% about 75. A tool without a
failure gets what the number of items supports, 59 points for 220 files and 87 for 3,000 programs, because few items cannot
tell a perfect tool from a very good one. An output that is wrong
and a program the tool refuses cost the same; the board shows them apart.

**Struct and Names** are means over 300 open source modules, at most three of one repository, drawn
for each round from public Luau repositories that are younger than 90 days, have a licence and two
stars. One that the tool refuses, or whose output does not compile, gets 0. The modules need Roblox or
another host, so nobody can run them and see whether the output is right. Therefore both means are
multiplied by the share of real programs the tool gets right: code that does something else is not
worth reading. Junk declarations cost points in both, and a good name on the wrong variable is worth
nothing. Upper and lower case and underscores do not count (`_maxCount` is `max_count`); `_` counts as
a name where the variable is used.

**Shown, but not counted:** the index without the generated programs; Struct and Names on the benchmark
programs, which are public for years; what went wrong (another behavior; not Luau; no output; a
service that did not take the file, by size or time); the calls Luau inlined that the output makes
again in the same place (per file, without the `prequire` helper all benchmark programs begin with);
and the time.

## How sure is it

- Each score has a 95% interval. Whole groups are drawn again 2,000 times, the same draw for all
  tools: the files of one repository, or of one folder of benchmark programs, err together. Failures
  that so few items cannot rule out are part of it, for all tools alike: 0 of 200 still allows a rate
  of 1.8%.
- **Ranks are ranges.** Two tools share a rank unless 99% of the draws agree which one is better. In a
  simulation two equally good tools were then called apart in 1.5 to 4% of all rounds.
- *The test is tested.* `check` plants one wrong token at a time in the sources and counts how many of
  these errors the runs notice. That share stands beside Correct (in the trial round 48% in real programs and
  64% in generated ones; some of the rest change nothing), and `check` stops when it falls below 30%. A clean sheet means "no error of the kind the
  tests see".
- *Control rows* stand on the board: the source itself (it must get full marks, or scoring stops),
  the source with its names replaced by `v1`, `v2`, the source with its names shuffled, `return nil`
  for every file, and a real tool with junk names added.

## Fair play

- **Who owns what.** The scorer, the generator and the program that makes the variants were written by
  the author of Tovek, and the generator grew from mistakes Tovek once made. Real and generated
  programs are therefore separate columns.
- **What Tovek has seen.** The benchmark programs are public, and Tovek was developed with them. Its
  naming rules were even tuned with this Names measure, on the 171 modules of five repositories that
  version 1 used and on the benchmark programs. That is why version 2 reads modules nobody has seen.
  On those of the trial round Tovek V3 Beta found 17 points fewer names than on the old ones, AnnonyA
  22 and Sunberry 16; only Fission found more.
  The generated programs and the variants of a round are new to everybody, but their *kind* is not new
  to Tovek: both tools are used in its development every day.
- **Freeze first, seed after.** `freeze` writes down the version and hash of every tool, script,
  compiler and VM, where the public half of the seed will come from (a number that nobody knows yet)
  and the hash of its secret half, the salt. `freeze.json` is committed to this repository before that
  number is known; only then are the inputs drawn. The salt is published when the last tool has
  answered: a web service cannot be frozen, and with the seed it could draw the inputs itself. If
  anything differs from `freeze.json` when a round is scored, the board says what.
- **One version of each tool is ranked**, Tovek included.
- **A decompiler decompiles.** A tool that knows inputs by heart, writes down a recording of a run, or
  ships an interpreter with the bytecode leaves the board. Command line tools must run without network;
  each gets its input alone, in an empty folder under a neutral name. Drawn modules, programs and
  questions leave little to know by heart, except for the benchmark programs: a tool that knew all of
  them would have gained 5 to 12 points in the trial round, if it had failures there. All outputs of a
  round are published, so everybody can look. Tovek has a table of public libraries, from which it
  takes the names their authors gave: it runs with `--no-library-names`, and `collect` stops if an
  output says that it was used.
- **Inputs are judged before tools.** An input stays only when its own source agrees with itself at all
  nine `-O`/`-g` levels and once more with its lines moved. What does not is listed with the reason. A
  program that stops at an error of its own is left out. No output of a decompiler is looked at for this.
- **All inputs are what the newest Luau writes** (bytecode version 14 today). A tool that reads nothing
  newer than version 9 gets a round of its own with an older compiler, shown apart.
- **Authors see their results first.** They get all inputs, outputs and cases seven days before a round
  is published.
- **Found a fault?** Open an issue with the case id (it is in `scores.json`) and why the output is
  right. If the source, or an output that is right, fails, the test is mended for everybody, all
  tools are scored again, and the fault is added to the list below.
- **Bring programs.** Real programs that run without Roblox, or a generator, are welcome. They are
  checked like all inputs and do not count for their author's own tool.

### Mended faults

Every one of these cost other tools points; no released Tovek gained by a mend (the build in
development gained 1.1 by the first). Version 1.1 is version 1 with these mends, scored from the
same stored outputs:

| | Published 2026-12-22 | 1.1 | | Published 2026-12-22 | 1.1 |
|---|---|---|---|---|---|
| Tovek V3 | not out yet | 90.9 | Tovek V2.7 | 77.4 | 77.3 |
| unlu 0.5.9 | not out yet | 90.2 | Fission 1.0.11 | 72.8 | 75.6 |
| Tovek V3 Beta | 89.4 | 89.4 | Oracle v2 | 65.3 | 74.8 |
| Composite | 83.7 | 86.0 | unlu 0.5.2 | 70.8 | 74.4 |
| luacid | 71.7 | 82.8 | lua.expert | 65.8 | 72.1 |
| Sunberry 0.5.7 | 79.4 | 82.2 | Astra 0.7.1 | 54.9 | 63.5 |
| LuaRust 2.11.2 | 78.1 | 81.3 | AnnonyA 0.2.0 | 59.8 | 62.3 |

unlu 0.5.7 and 0.5.9 came out after version 1 was published; their outputs were collected on
2026-12-23 and 2026-12-24 for the same inputs, and both score the same. With the mended test they are
ahead of Tovek V3 Beta. Tovek V3 was scored on 2026-12-26 with `--no-library-names`, because some of
the public modules in the test are libraries it knows by name.

The failures that were left after the mends of 23 December were run again and their first differences
read: the output really did something else. The rule about spellings, made on 24 December, lets two of
them pass (both of Fission), because what a pure function gave was never used.

| Date | Fault | Mend |
|---|---|---|
| 2026-12-23 | Outputs were compiled at `-g1` even when the input was `-g2`; reported by the author of another decompiler | The level of the input |
| 2026-12-23 | The test world did not know `Vector3`, so right outputs stopped there. The author of DIX had met this on 2026-12-19 with Tovek's Roblox mode and changed the spelling back in a script for that test only; version 1 was published without doing the same for others | It does now, in all runs |
| 2026-12-23, 2026-12-24 | All library calls were recorded, also those the compiler may work out itself (`math.max(1, 2)`) and those with a second spelling (`s:rep(2)` and `string.rep(s, 2)`, `t[#t + 1] = v` and `table.insert`), so an output could differ by its spelling alone | Only calls that change something or ask the world are recorded; what the others give shows by its use |
| 2026-12-23 | The order in which `pairs` and `next` visit a table, which Luau does not promise, showed in the record: fields written in another order counted as another behavior | The test world visits every table in one fixed order |
| 2026-12-23 | Generated programs asked for things that change with the level even in the source (which closures are one object, what `debug.info` sees) | Such inputs are left out, and the generator no longer makes them |
| 2026-12-23 | Generated programs of the trial round of version 2 printed the table key `0` with its sign, though `0` and `-0` are one key | They print it without |
| 2026-12-22 | Block comments counted as lines of code | They do not |

Two reviews, made to attack version 2 before its first round, also found: files that no run tested
counted as real programs; a wrong module counted once for every program that loads it; Struct and Names
stood on public files Tovek was tuned on; a tool could read the source beside its input, or play back a
recording of a generated program; nothing said when a script changed after the freeze; `_` in place of
a doubtful name was free, and `_Types` was not `Types`; and ranks were called sure too often. All of
this is mended in the rules above.

## Run it

You need the Luau compiler with its AST tool and the test VM, built as in the
[README](../README.md#reproducible-decompiler-benchmark), and Luau's `bench` folder. `prepare` asks
GitHub for the modules and writes to `modules.json` where each comes from.

```sh
# 1. Before the seed is known: which tools, which scripts, where the seed will come from. Commit RUN/freeze.json.
python scripts/dix.py freeze --out RUN --seed-from "the winning number of ..." \
    --compiler out/luau-build/luau-compile --ast out/luau-build/luau-ast --vm out/benchmark-vm/benchmark-vm \
    --tool "Mine 1.0=./my-decompiler {input}" --tool "A service=http-raw https://example.com/decompile"

# 2. Draw the inputs and check them against themselves (left out, planted errors: checked.json).
python scripts/dix.py prepare --out RUN --seed 123456 --bench /path/to/luau/bench

# 3. Let each tool translate every input, with the same --tool words as in 1.
python scripts/dix.py collect --out RUN --tool "Mine 1.0=./my-decompiler {input}"
python scripts/dix.py collect --out RUN --tool "A service=http-raw https://example.com/decompile" --rpm 55

# 4. Score (scores.json) and print the board (dix-scores.csv). Then publish RUN/salt.txt.
python scripts/dix.py score --out RUN --junk "Mine 1.0"
python scripts/dix.py board --out RUN
```

Every stage can be stopped and started again; it goes on where it was (a `prepare` that already wrote
`plan.json` goes on with `check`). `collect` tries inputs that took longer than `--timeout` (60 seconds)
again each time it is run.

The column of inlined calls needs a second compiler that says which calls it inlined; without
`freeze --labeled out/labeled-build/luau-compile` it stays empty:

```sh
python scripts/inline_oracle.py prepare /path/to/luau out/luau-labeled
cmake -S out/luau-labeled -B out/labeled-build -DCMAKE_BUILD_TYPE=Release -DLUAU_BUILD_TESTS=OFF
cmake --build out/labeled-build --target Luau.Compile.CLI --parallel 4
```

- **A command line tool:** `{input}` is the path of a raw bytecode file, as `luau-compile --binary`
  writes it, with plain opcodes. Add `{output}` if the command writes a file; otherwise its standard
  output is read. The command runs in the folder of its input.
- **A web service:** `http-raw URL` posts the bytes, `http-json URL` posts `{"script": "<base64>"}`.
  `--rpm` limits the requests per minute. After a 429 or 5xx answer it waits as long as the service
  asks, then tries again.
- `freeze` hashes the files the command names. If one of them is only a script, name what it starts or
  loads too, in `freeze` and in `collect`: `--part "Mine 1.0=path/to/file-or-folder"`.
- A decompiler that only reads Roblox's encoded opcodes needs a small wrapper that encodes first.

## Index 1.1

The first index was the mean of nine evaluations. Four of them (Run, Strip, Fuzz, EMI) and Valid
measured correctness as `100 × p¹⁰` for a pass rate `p`; Struct, Read, Inline and Names compared with
the source. Version 2 replaced it because five of the nine votes asked one question that four tools had
answered in full, because Read could be won by spelling (`return nil` got 100), and because Names did not
ask which variable a name was on. `check`, `score --index 1.1` and `board --index 1.1` still score a plan
of that time. Its generated programs were drawn on 18 December 2026. Tovek V3 and
its Beta are newer and were run on them while they were built, so for these two they are not new.

## Limits

- The programs are benchmarks and libraries, not Roblox game scripts, and a run proves only the paths
  that ran. The modules are never run at all.
- There are only about 220 real files, so the real half of Correct cannot go past 59.
- The generated half counts how often the generator draws a construct, so one mistake can fail many
  programs. In the trial round 52 of the 72 wrong programs of one tool came from one mistake, and all
  16 of unlu 0.5.9 from another: it writes `0` for `-0` when it puts back a call of one small helper.
  That helper stands in 210 of the 389 programs, and in 60 of them it gets `-0`; the 521 real files of
  the round never use that number. Without the mistake unlu has 61.0 instead of 53.3. The column
  without generated programs shows what such a mistake does to the order.
- Names asks for the author's own word: `amount` for `count` is worth nothing, however good it is.
  Bytecode does not hold the names of local variables, so nobody gets near 100.
- A tool that builds a program very differently pairs fewer variables, and so can score less in Names.
- Results of web services depend on the day; the stored outputs are what was scored.
