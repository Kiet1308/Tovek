# How the engine works

For somebody who wants to change it. Each file under `luau-lifter/src/engine`
begins with what it decides and why that is right; this page only says how the
parts fit together, where a rule belongs and how to test one.

## The idea

A script is read once, planned once and written once. A plan is proven before
anything is written. Nothing walks the finished program again to repair it, and
nothing guesses: a function without a proven plan refuses its script, with the
prototype, the place in the bytecode and the reason. No part of a source is ever
returned as if it were all of it.

"Right" means: compiled again at the `-O` and `-g` level of the input, the output
does what the input does, in the same order. The libraries are taken to be
themselves unless the caller says otherwise (`--preserve-builtin-arity`).

Among all spellings that are right, the one that is easiest to read is printed,
not the one closest to what the author may have written.

## The stages

| Stage | In | Out | What it settles |
|---|---|---|---|
| `input` | bytes | a checked chunk | What Luau never writes, and what no source says, is refused here. No later stage asks whether an index or a register exists. |
| `program` | chunk | `Program` | What no function tells alone: where each is made, its upvalues, its lines, which globals are the libraries. Gathered in the walk that checks the chunk. |
| `calls` | `Program` | `Recovered` | Which code is a copy of a small function that `-O2` put in place of a call. Proven operation by operation. |
| `ssa` | one function and its calls | `Ir` | Registers become values. One step of the program is one operation: a method call, a library call with its fast path, a call that was put back. |
| `decide` | `Ir` | `Plan` | What is a variable and what stands where it is read, what the jumps were, what belongs to a table literal, and that everything happens in order. |
| `check` | `Ir` and `Plan` | nothing, or a `Fault` | Runs the program the plan describes and holds it against the `Ir`. It does not look at how the plan was made. |
| `build` | a checked plan | `Tree` | How statements and expressions are written: guards, `elseif`, `and`/`or`, constructors, `t.x += 1`. |
| `library` | `Tree` | names of some variables | Which functions are the same as in a public library, and what its author called their variables. |
| `names` | `Tree` | names, methods, types | What everything is called. It changes no meaning; `names/check.rs` tests that by itself. |
| `print` | `Tree` and names | text | Line breaks, parentheses, numbers, blank lines, comments beside calls that were put back. |

Before all that, `src/saved.rs` finds the bytecode in a file and the key that fits it,
for the command line and the website: a `Request` is read with the key it has, or refused.

`src/folder.rs` runs a whole folder: it reads every file once, on threads that only read and
write, puts scripts with the same bytecode together, and hands sources to those threads again.
Of these only one at a time is in a folder: the system serves neighbours one after the other.
What is written goes by open folders, never by a path (`folder/publish.rs`, with a part for
Windows and one for Linux and macOS). What was tried in vain there is in
[performance/dead_ends.md](performance/dead_ends.md).

`run.rs` drives the stages. It plans a few functions at once, one stage after the other for
all of them, so that the code of a stage is at hand. A plan that fails its check is made again in a tighter and
then in a plain style, which is right by the way it is made; if that fails too,
the script is refused. Luau has room for 200 variables and 255 registers: a function near
that gets blocks (`decide/limits.rs`), and `decide/registers.rs` counts what each statement
takes, from the text that will be printed and as Luau gives registers out.

`request.rs` and `report.rs` are what a caller sees: options, limits, statistics and the
sidecars. `schedule.rs` spreads files and the functions of large files over threads; the
text does not depend on it.

## What does not stand where the source had it

Some of what Luau does to a program is undone in one place, so that nothing else
has to know of it. A script without any of it pays one test for each.

In `input`, before the first stage:

* **Copies the VM made** (`guards.rs`). Luau 0.751 rewrites a function that keeps
  calling the same small function while it runs: `CMPPROTO`, a copy of the function,
  and the call as it was behind that. Copy and function are run side by side, operation
  by operation; then the copy goes, the call stays and gets its comment. A copy that
  does something else refuses the script. Of a function of another script there is
  nothing to hold the copy against, so that one is believed. Loops that the VM cut
  open in such a function are closed again.
* **Private members** (`src/classes.rs`). They have a number and no name, and the code
  reaches them through a hidden upvalue. Here they become fields like any others;
  `names/private.rs` calls them something, `print/class.rs` writes the class.
* **Moved blocks** (`layout.rs`). Only once a script was refused: blocks that somebody
  put in another order go back to where the compiler has them, and the script is read
  again. A loop that control enters at two places has no such order: the code between
  the other entry and its first block (`layout/entries.rs`) stands in front of it once
  more, if that is little. Otherwise the script stays refused.
* **Tests the code answers itself** (`settle.rs`). A test of a constant, or of what an
  earlier test has told, goes with the code that can never run; a comment says what that
  code did, if it did anything. A flattened function, a loop that only asks a number which
  of its arms comes next, becomes its arms in the order they run. `ssa/asks.rs` notes such
  tests on its walk, and only then the script is read again: `run/left.rs` keeps what the
  first reading decided for all functions the change does not reach. Old and new code are
  run side by side; without a proof the old code stays. Copies of a function are left alone, so that
  their calls can be put back, and so is code with calls the VM rewrote.

In `build`, on the finished statements:

* **Exports** (`exports.rs`). `export local`, `export function` and `export class` keep
  their values in a table no source shows. It goes, and the declarations come back,
  unless the script does anything else with that table.
* **Loops written out** (`shape/alike.rs`). `-O2` writes a short loop as its passes, one
  behind the other. Passes that are the same but for numbers a counter can make, bit for
  bit, are a loop again. Where no line tells it takes four statements, or three that go on
  with a value a loop starts from: `local sum = 0`, then `sum += a[1]`, `sum += a[2]`.
* **Recorded types** (`types.rs`). Native code records the types of its variables: what the
  source said, and what the compiler works out by itself. The first is written where the
  value does not tell it, `local size: vector = p.size`; the second is wrong for some
  fields and is left out. One type is written for the compiler alone (`names/types.rs`):
  Luau takes a variable that begins as a number for one and turns `2 * x` round, as an
  object in `x` or an error may tell. `local x: any = 1` keeps it as the bytecode has it.

## Variables where the author had them

Nothing but recorded names says what was a variable, but the compiler leaves traces, and
`decide/place.rs` and `decide/variables.rs` read them:

* An operand is made above what it is an operand of, and copied into the frame of a call. A
  value in a register of its own below, on a line above its reader, or in a register that the
  next statement still leaves alone was a variable.
* A new variable gets its register before its value is worked out. So what is made of a
  variable, in the register of that variable, is stored there: `label = label or "none"`.
  The newest compiler gives a register away after the last read, so through an operand this
  holds only for what stands on the same line.
* A result that is moved down from where a call left it goes to a variable that was there.
* `local a, b` without values have registers in the order they were written in. With values
  they have one line, and what the first one needs stands above the registers of all.
* A field is read into the register of what it is a field of only within an expression. So
  `.to` of `expect(..).to` belongs to the call, though it stands on a line below where that
  begins, if the call goes on for some lines.

A step that had a variable keeps it: a call, an item of a table, a table that is an argument,
two operations or more. It stands in place all the same where that is short and a name would
only repeat it: one operation, a comparison, `a or b`, a path, and whatever is stored under a
name at once. What had no variable gets none, unless the order asks for it. Short values of
one statement stay together, `local x, z = p.X, p.Z`; calls have a line of their own.

How many functions of public modules compile back to the very same code measures this. It is
no goal by itself: `count += 1` stays, whatever the source says.

## Public libraries

`library.rs` gives every function a key: a hash of what the finished tree says, without
names, types and lines. `library/public.table` has the keys of the functions of public
libraries and what their variables are called there. The names go in as if the bytecode
had recorded them, so nothing behind it knows of the table but the reports, the line at
the top and one rule of the names: a single letter of theirs (`v`, `t`) gives way where
the script itself says a word (`names/letters.rs`).

A function alone says little, small ones are alike by chance. So it counts if 40 tokens of
other functions of its file are in the script too. Helpers of a few lines like `keys` and
`merge` are the same everywhere: if the others say less than 30 tokens beyond the first
twelve of each, they have to be a third of the script and a third of the file. A function
also counts if the script is that file: the same functions and no others, 20 tokens or
more. What its main chunk does is no matter there, since it says where a game keeps the
other modules, but both have one of twelve tokens or more, or none. Libraries of many small
modules (Freeze, Sift, Vide) are told by that rule.

Most scripts hold none of it and should not pay for it. So first come the functions whose
name the table knows, and those without a name only if none of these is large enough to
tell. A look at one ends after its first twelve tokens if none in the table begins like it.
Once a function is found, all others of the script are looked at.

The programs have the table in them. The module of the website would be a third larger with
it, so `docs/assets/v3/tovek/worker.js` fetches `library.table` once the module runs and hands
it over (`library::give`); a script that is there first waits for it a quarter of a second.

The keys depend on how `decide` and `build` shape a program. After a change there the
table is stale: scripts lose names, and no name becomes wrong. `tests/library.rs` or the
CI step `library_table.py --check` notices. Then make it again and build once more:

```sh
python3 scripts/library_table.py --vendor DIR --compiler LUAU_COMPILE --lifter target/release/luau-lifter
```

`LUAU_COMPILE` is the one of `NEWEST_LUAU_COMMIT` in `ci.yaml`; the sources come from the
manifests and are loaded into `DIR` once:

* `docs/source_corpus_v2.json` and `docs/engine-v3/source-holdout.json`: the modules other
  checks use as well.
* `docs/library/studio.json`: packages that come with Roblox Studio.
* `docs/library/community.json`: what else real games hold, in the versions they hold. Where
  two versions of a library name more functions than one, both are there.

That is 12,347 different functions in 2,942 files of 69 repositories. A library more is an
entry in the last one: name, home, licence, and a Git commit or a pinned archive. Its licence
has to be known, also that of modules it carries from others: they stand under `carried`
with a home and a licence of their own, which the line at the top names. List the files
under `sources` to leave some out. The text of the licence goes into
`docs/library/NOTICES.md`, and only names into the table, never text or comments.
`docs/library/roblox.json`, the scripts Roblox itself puts into every game, is not in it.
Every score that compares names with a public source runs with `--no-library-names`.

A source is compiled once, as Roblox does it: by the newest compiler at `-O2`, with
`Vector3.zero` and its like as constants. Built another way most functions have the same key.
What a key cannot see through: a constant that only one of the two builds folded (`math.pi` is
a member at `-O1`), a call that was copied and not put back, and bytecode without the names of
functions (`-g0`).

Where `-O2` copied a small function, the variables of the copy are recorded too, in the
registers of those around them. So a name comes from the outermost record of a register, and
a variable that is two of the source has none.

## The scripts of a game

A script on its own is all that any stage sees, with one exception. `names/game.rs` holds
which script of a game stores a function under which name, and a variable without a good
name on which such methods are called takes the name of the one script that has them. The
caller reads every script once for it (`Told::read`), puts that together (`Game::new`) and
gives it with every `Request`. `decompile-folder`, `validate-folder` and the library function
`decompile_game` do; `decompile_batch`, the server and a single file do not, and pay the
test of an `Option`. `LAB_GAME=1` makes a list of the lab one game. A folder may hold several
games: `folder/games.rs` tells them apart by the folders of their services, since a class
of one says nothing of an object of another.

## The data

* `Ir`, `Plan` and `Tree` are flat arrays. A node is a small value that names
  others by index (`ValueId`, `OpId`, `VarId`, `Id`); a list is a range of a side
  array. An expression stands behind its operands, so a pass over a tree is a loop.
* `Plan` describes a program and does not contain one. `acts` says of every
  operation what it is (a statement, an expression at its reader, an entry of a
  literal, nothing); `variable` says of every value which variable holds it;
  `ends`, `choices` and `loops` are the control flow.
* The order of statements is the order of their operations. That is why the order
  of evaluation can be proven with one walk (`decide/order.rs`). Where Luau does not
  keep to the order of the text, the walk and the check have to know: of `a, b = b, f()`
  it stores a local `a` before it calls `f` (`Plan::stores_early`).
* Storage goes from function to function in a `Workspace` and is cleared, not freed. A
  field that is not makes the text depend on the scripts before it: `tests/options.rs`
  holds every fixture against what a thread of its own gives.
* Input is not trusted. Nothing recurses as deep as the input likes, and nothing is
  quadratic in the number of blocks, variables, calls or entries.

## Where a rule belongs

Ask what the rule needs to know, and put it into the first stage that knows it.

* *This cannot have been written by Luau.* `program/walk.rs`, or `program/walk/spelled.rs`
  if Luau could run it but no source says it.
* *These words are one step.* `ssa/decode.rs`. What it does to other values:
  `ssa/kinds.rs`.
* *This code is a copy of that function.* `calls/operation.rs`, if the compiler left
  something out; `calls/start.rs` only finds places worth a comparison and may never
  leave out one that would fit.
* *This value deserves a name of its own, or none.* `decide/place.rs`.
* *These stores are one constructor.* `decide/literals.rs`.
* *These jumps are that statement.* `decide/flow/`.
* *This reads better as ...*, with the same meaning: `build/shape.rs` for statements,
  `build/select.rs` for conditions and values.
* *This is what its author called ...* a manifest of `scripts/library_table.py`.
* *This is usually called ...* `names/own.rs` if the value says so itself,
  `names/roles.rs` or `names/state.rs` if its use does; `names/api.rs` if only one
  class of Roblox has the member. `names/kinds.rs` says what a word cannot be.
* *This can only be a number*, and the output shall say so: `names/types.rs`. What Luau and
  Roblox document of their functions is in `names/host.rs`, a row only if it holds in every case.
* *This constant is written so*, bit for bit the same: `print/spelling.rs`.
* *This line should break there.* `print/`.

If a new rule lets the plan say more, `check` has to understand it as well, by
different reasoning than `decide` uses. If only `build`, `names` or `print` change,
`check` cannot see a mistake: run the mock world.

Rules that cost the reader something are kept on purpose:

* every call that was put back has a comment on its line, and every function with
  such calls says how many. A hook on the function does not catch those places;
* `local v2 = v` in a function that Luau copies, where the copy held the value over a
  call: read late, the copy would see what the call stored;
* `local tag` and `tag = 7`, where `tag = 7` alone would make one function object of
  many;
* `({})`, `{ nil, nil, nil }`, `{ nil, nil, x = nil }` and one key in brackets, where
  Luau would otherwise make the table with another size, and so another order of `pairs`
  or another `#`. `build/grown.rs` fills both tables as the VM does and leaves `{}` where
  they are the same in the end.

## Tests

```sh
cargo test -p luau-lifter --lib engine::          # rules, next to the code
cargo test -p luau-lifter --test all              # whole scripts, luau-lifter/tests
python3 -m unittest discover -s scripts -p 'test_*.py'
```

A fixture is a small program of your own in `luau-lifter/tests/fixtures/NAME.luau` with
its bytecode beside it as `NAME.luaubc`; the test says how it was compiled. A test
counts if it fails without the rule. Text of real scripts does not belong in the
repository.

What finds mistakes nobody thought of, in the order of what they cost:

| | What it does |
|---|---|
| `scripts/semantic_roundtrip.py` | Runs each program in `docs/failure_fixtures/semantic_roundtrip` before and after, at `-O0` to `-O2`, any `-g`, as version 9 (public Luau) or 14 (Roblox); `--newest`: by the newest Luau with all its features on. |
| `scripts/check_deep_review.py` | The same for programs with a driver around them, and for patched bytecode that has to be refused. |
| `scripts/check_annotations.py` | Compiles the outputs of the first with and without the types they carry, but for `any`: the code has to be the same. |
| `scripts/mock_sources.py`, `scripts/mock_world` | Runs a script and its output in a made-up Roblox and compares every call, store and error in order. Works for any script, also for one that prints nothing. |
| `scripts/program_fuzz.py`, `scripts/program_fuzz` | Programs nobody wrote, run beside their bytecode with the real libraries, many in one process. Reduces what fails. `--crowded`: functions with almost too many registers or variables for Luau. (`scripts/fuzz_roundtrip.py` stays for the programs of DIX.) |
| `scripts/public_source_roundtrip.py` | 1,383 pinned builds of open source modules: all of them decompile, parse and compile, and what was once proven equal stays so ([source-validation.md](engine-v3/source-validation.md)). |
| `scripts/library_table.py --check` | Compiles the pinned sources and finds each of their functions in the table of public libraries. |
| `scripts/check_inline_corpus.py`, `scripts/check_engine_calls.py` | Holds the calls that were put back against what a labeled compiler says it copied. |

`.github/workflows/ci.yaml` runs all of them; `fuzz.yaml` runs new seeds every night.

`cargo run --release --example lab -- MODE LIST` runs one part of the engine over a
list of files: `ir` prints the operations of each function, `calls` the calls put
back, `flow` the control flow as pseudo code, `refused` what no plan was proven for, `new`
the whole engine. `luau-lifter/src/engine/lab/` has all modes. Built with
`--features stage-times`, `new` says how long each stage took.
