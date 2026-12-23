# DIX, the Luau decompiler index

DIX (Decompiler Intelligence Index) gives every Luau decompiler one number. It works like the
composite indexes for language models: independent evaluations, each scored 0 to 100 on a set of
inputs that is fixed first, and the index is their mean. Speed is measured on its own and is not
part of the index.

[See the board](https://kiet1308.github.io/Tovek/dix/). The scorer is `scripts/dix.py`, and the
tool that changes programs for the EMI evaluation is `scripts/emi_fuzz.py`.

## The nine evaluations

| Evaluation | Group | What it measures | Inputs |
|---|---|---|---|
| Run | Correct | The output, compiled again and run, does exactly what the original did: what it prints, what it returns, its errors, and every library call (name, arguments, results) | 210 of Luau's benchmark programs at `-O0`, `-O1` and `-O2`, with line info |
| Strip | Correct | The same, for bytecode without debug info | The 210 programs at `-O2 -g0` |
| Fuzz | Correct | The same, for typed random programs (`fuzz_roundtrip.py`) | 300 new seeds, one compiler profile each. The 297 programs that Luau itself runs cleanly count |
| EMI | Correct | The same, for changed copies of the real programs (`emi_fuzz.py`) | Up to two variants of each program at `-O2`, with and without debug info |
| Valid | Robust | There is output, without a crash or a hang, and it compiles | Every input: 2,111 different bytecode files |
| Struct | Readable | The structure matches the source (`source_fidelity.py`, with style normalized) | 171 open source modules and the 210 programs, `-O2 -g1` |
| Read | Readable | How easy it is to read next to the source: made-up names (numbered by role, like `v1`, `arg1` and `Argument1`, or by type, like `num1`, `tbl1` and `Table1`), length, nesting, and leftovers nobody would write (loops that run once, empty branches, `== true`, `not not`, a needless `do`). A string wrapped with `\z` is one line, and block comments are not lines of code | The same |
| Inline | Readable | Calls that Luau inlined at `-O2` and the output makes again: the F1 score between the calls in the output and in the source, for each pair of calling and inlined function. The right answers come from labels the compiler prints | The pairs with inlining in the same set |
| Names | Readable | Local variable names of the source that the output declares too (`-g1` does not hold them) | The same |

Every output is compiled again at the `-O` and `-g` level of its input, so the original source itself
always passes the correct evaluations. (Until 2026-12-23 it was always `-g1`. Three Fuzz programs
compiled at `-g2` then failed even as their own source.)

Output that does not compile scores 0 in every readable evaluation, so a decompiler gains nothing
by refusing the hard files.

## Scoring

- **Correct and robust evaluations score reliability**, not the share that passed. Wrong output
  costs more than ugly output: whoever reads it is misled and does not know. The score is the
  chance that **ten files in a row are all right**, `100 × p¹⁰` for a pass rate `p` (the way
  pass^k in τ-bench scores agents). Passing 98.3% gives 84 points, 99.7% gives 97, everything
  gives 100. The plain rates stay beside the scores (`pass_rates` in `scores.json`).
- **Readable evaluations** score 0 to 100 directly.
- **DIX** is the plain mean of the nine.
- **Holdout** is the mean of Fuzz and EMI. Both are made fresh for each round, so no decompiler
  was developed against them. Tovek was developed with the other sets, much like a language model
  that has seen the exam. Holdout is the fairest number for comparing Tovek with somebody else.
- **Speed** is the median time of one file on one thread, with the start of the process. For a
  web service it includes the network, so take it as a hint.

## Run it

You need the Luau compiler, its AST tool and the isolated VM, built as in the
[README](../README.md#reproducible-decompiler-benchmark), plus two more things that are only used
to know the right answers:

```sh
# a second compiler that says which calls it inlined
python scripts/inline_oracle.py prepare /path/to/luau out/luau-labeled
cmake -S out/luau-labeled -B out/labeled-build -DCMAKE_BUILD_TYPE=Release -DLUAU_BUILD_TESTS=OFF
cmake --build out/labeled-build --target Luau.Compile.CLI --parallel 4

# the list of open source modules; out/vendor holds their repositories, one folder each,
# at the commits named in docs/source_corpus_v2.json
python -c "import json; [print('public-O2', *'----', s['repo'] + '/' + s['file'], sep='\t') for s in json.load(open('docs/source_corpus_v2.json', encoding='utf8'))['sources']]" > out/public.tsv
```

Then:

```sh
# 1. Make the test set, once: compile, run the originals, make the EMI variants, collect the labels.
python scripts/dix.py prepare --out RUN --bench /path/to/luau/bench --vendor out/vendor \
    --public out/public.tsv --compiler out/luau-build/luau-compile --ast out/luau-build/luau-ast \
    --vm out/benchmark-vm/benchmark-vm --labeled out/labeled-build/luau-compile

# 2. Let each decompiler translate every input. Results are kept, so this can run again later.
python scripts/dix.py collect --out RUN --tool "Mine=./my-decompiler {input}"
python scripts/dix.py collect --out RUN --tool "A service=http-raw https://example.com/decompile" --rpm 55

# 3. Score, and write the board (board.html and dix-scores.csv in RUN).
python scripts/dix.py score --out RUN
python scripts/dix.py board --out RUN
```

- **A command line tool:** `--tool "Name=command {input}"`. `{input}` is the path of a raw
  bytecode file, as `luau-compile --binary` writes it, with plain opcodes. Add `{output}` if the
  command writes a file. Otherwise its standard output is read.
- **A web service:** `http-raw URL` posts the bytes, `http-json URL` posts
  `{"script": "<base64>"}`. `--rpm` limits the requests per minute. After a 429 or 5xx answer it
  waits as long as the service asks, then tries again.
- A decompiler that only reads Roblox's encoded opcodes needs a small wrapper that encodes the
  file first.

## The two fuzzers

- **`fuzz_roundtrip.py`** writes programs from a typed grammar. Its shapes come from mistakes we
  have met: variables held by closures, metamethods, several return values, inlined helpers and
  more. It can shrink a failing program.
- **`emi_fuzz.py`** changes real programs, after EMI testing (Le et al., PLDI 2014). Five kinds of
  insertion keep what the program prints and change its bytecode a lot: a dead branch copied from
  a statement above, a dead exit (`break`, `continue`, `return`), a loop that runs once, a guard,
  and an expression moved into a helper, which `-O2` inlines again and a decompiler should find.

  `DIX_OFF` is a global the program never sets. It is `nil` when the program runs, and the
  compiler cannot know that. Every variant is run first, and one that prints something else than
  its original (for example because an error message holds a line number) is dropped. A variant
  that fails is shrunk to the fewest insertions that still fail.

  ```sh
  python scripts/emi_fuzz.py --bench /path/to/luau/bench --compiler ... --vm ... --ast ... \
      --tool "path/to/luau-lifter {input}" --variants 8 --operators 12 --seed 11 \
      --work out/emi --report out/emi.json
  ```

## Limits

- The inputs are public libraries and benchmark programs, not Roblox game scripts, because the VM
  used for checking has no Roblox API.
- Read is a formula with fixed weights: names 35%, length 25%, nesting 20%, leftovers 20%. It does
  not replace a person.
- Names is low for every decompiler: the best on the board has 24.6. The bytecode does not hold the
  names of local variables, so this evaluation only measures good guesses.
- Running a program proves only the paths that ran.
