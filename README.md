<h1><picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/brand/tovek-logo-dark.svg">
  <img alt="Tovek" src="docs/assets/brand/tovek-logo.svg" height="64">
</picture></h1>

**A high-readability, high-performance Luau decompiler.** **Tovek V3**

[![Read any Roblox script. A shore at sunrise, and in the wet sand lines of code written in light](docs/assets/home/og.jpg)](https://kiet1308.github.io/Tovek/)

[**Download V3 for Windows, Linux or macOS**](https://github.com/Kiet1308/Tovek/releases/tag/v3.0) · [Try it in your browser](https://kiet1308.github.io/Tovek/) · [What’s new in V3](https://kiet1308.github.io/Tovek/changelog/v3/) · [Watch the film](https://kiet1308.github.io/Tovek/changelog/v3/#film) · [DIX, the decompiler index](https://kiet1308.github.io/Tovek/dix/) · [All release notes](https://kiet1308.github.io/Tovek/changelog.html)

Builds are published for Windows x86_64, Linux x86_64, Linux aarch64 and macOS on Apple silicon. Each package holds the two programs, `luau-lifter` (CLI) and `web-server` (local HTTP server), plus the licence; the executor client scripts live in this repository. The release tag is `v3.0`; Rust package versions are `3.0.0`.

[**💬 Join the Tovek Discord →**](https://discord.gg/phY6VUDSF7)

Tovek is a fork of the [medal](https://github.com/Stefanuk12/medal-decompiler) Luau
decompiler, rebuilt around a single goal: **output you can actually read.** Where most
decompilers hand you a wall of `v1, v2, v3 …` and inlined compiler noise, Tovek
reconstructs names, methods, control flow and idioms so the result reads close to the
source a human would have written — without sacrificing correctness.

There is no AI in Tovek. It follows fixed rules, loads no models and calls no AI
services. Model weights and model caches must not be committed or uploaded to GitHub,
including release assets, workflow artifacts or Git LFS.

---

## What's new in V3

One engine for every function. The Beta gave about a tenth of the functions, and
every script compiled with full debug info, to the engine of V2; that one is gone, and so
is the lifter for Lua 5.1.

- None of 46,504 real scripts is refused, as with the Beta (13 of them hold only an error
  message of Roblox's compiler). In 9,000 of them 12,723 calls are back where the compiler
  had copied a function, from 12,525.
- Decompiling alone, on one thread, is 5 times as fast as with the Beta and 12 times as fast as with
  V2.7. On a Core Ultra 9 285K with 24 threads, 46,504 scripts that are in memory take 11 s,
  and 1 s once their sources are there.
- More calls come back in stripped scripts: a small function that nothing uses anymore is one
  that Luau copied.
- More of the short loops that `-O2` wrote out are loops again: `for i = 0, 3 do buffer.writef32(buf, i * 4, list[i + 1]) end`.
- Classes, private members and `export` of Luau 0.751 are printed as such.
- Two kinds of scripts the Beta refused are read: those whose calls the VM had rewritten while
  they ran (`CMPPROTO`), and those whose blocks somebody put in another order.
- A function flattened into a state machine is printed in the order it runs. A branch behind a
  test the code answers itself is left out; if it did anything, a comment says what.
- Functions that no code creates anymore, because Luau dropped the branch around them, are
  printed too.
- The scripts of a game name each other's objects: `object:AimAt(point)` is `turret:AimAt(point)`
  if only `Turret.lua` of the game has that method (`--no-game-names`). A dump may hold several games.
- Functions that are the same as in a public library, such as Promise, React or Trove, take the
  names their author gave them, and a line at the top says so (`--no-library-names`). The website
  does it too.
- Parameters are called `self`, or after the field they are stored in, more often, and
  more counters, sums, last values and lists have names of their own. What a script waits for is called after what
  the event gives: `dt = RunService.Heartbeat:Wait()`.
- A variable whose type the bytecode recorded for native code says it where nothing else does:
  `local size: vector = p.size`.
- A function says the types of its parameters too, and of more results, where its code leaves only one:
  `function Turret:FindPlayer(p): Player?`.
- Constants read as somebody writes them: `Price = 2_500_000`, `Chance = 1 / 4500`, `Vector3.zero`.
- Scripts are read from any `.lua`, `.luac`, `.luauc` or `.bin` file, as bytecode or as base64, with
  the key each one tells, from bytecode version 3 on.
- A folder run reads and writes files beside the decompiling, on threads of their own. No source is
  left in part by a full disk or by Ctrl+C.
- `return a < b`, `x = if a then b else c`, `` `{a}: {b}` `` and `t.x, t.y = f()` where the Beta wrote
  statements, temporaries or `:format`; no needless parentheses around library calls.
- Local variables stand where the author had them, as far as registers and lines tell: a step stays a
  step, `x = x or 5` an assignment, `local x, z = p.X, p.Z` one statement and
  `expect(...).to.be.ok()` a chain, also over several lines. 87 % of the functions
  of 381 public modules compile back to the very same bytecode, from 84 % with the Beta; without
  line numbers it is 84 %, from 74 %.
- A function that nearly fills the 200 variables or 255 registers Luau has gets blocks of its own;
  if there is no room for any text it is refused, never written wrong.
- In bytecode that is not Roblox's, folded vectors stand where they are used instead of in a
  `createVector` at the top.
- An output that is compiled again at the levels of its input makes a new function or one
  object where the bytecode does, and tables of the same size, so `==` and `pairs` agree.
- The decompiler on the website is 1.8 MB, from 6.6 MB.
- `--engine`, `--no-synth-helpers` and `--synthesize-arithmetic-loops` are accepted and do
  nothing. `--emit-binding-provenance` writes schema 2.

## What's new in V3 Beta

| | Tovek V2.7 | **Tovek V3 Beta** |
|---|---|---|
| 1,500 random game scripts, one thread | 4.66 s | **2.84 s** |
| The 330 largest scripts, one thread each | 34.2 s | **12.3 s** |
| The slowest script found (351 KB) | 3,690 ms | **73 ms** |
| Scripts it cannot decompile, of 46,504 from 13 games | 75 | **0** |
| Rebuilt helper calls in those scripts | 56,263 | **74,843** |
| Test programs that still behave the same, of 1,555 | 1,527 | **1,555** |
| [DIX](https://kiet1308.github.io/Tovek/dix/), out of 100 | 77.3 | **89.4** |

V3 Beta has a new core. It reads a whole function first (facts, then one
intermediate form), plans how the source should look, verifies that plan against
the bytecode, and only then writes the code. The new core builds about 90% of the
functions; the older engine still does the rest, and every script compiled with
full debug info (`-g2`). Single files take `-o` and `--threads`, and
`--no-deinline` leaves the compiler's copies in place. See the
[V3 Beta release notes](https://kiet1308.github.io/Tovek/changelog/v3-beta/).

## What's new in V2.5

| | Tovek V2.1.1 | **Tovek V2.5** |
|---|---|---|
| Semantic fuzzing: wrong or missing outputs (2,700 runs) | 198 | **0** |
| Edge-case suite from reported and fuzzed bugs (318 runs) | 264 | **318** |
| Rebuilt helper calls, four real games | 1,630 | **4,260** |
| Anonymous `local` declarations, four real games | 57,700 | **36,949** |
| Scripts that fail to decompile, four real games | 7 | **0** |
| Native builds | Windows, Linux (x86_64) | **+ Linux aarch64, macOS Apple silicon** |

V2.5 fixes the structuring failures, captured-variable and evaluation-order bugs
found in real game dumps, two external reviews and semantic fuzzing; recognises
far more of the helper shapes Luau `-O2` inlines (tuple and local returns, loop
returns, trimmed copies, first-read arguments, constant arguments the compiler
folded away); and names values from events, state, modules, getters and the
helpers that produced them. Scripts Roblox could not compile come out as a
comment holding the compiler's message. New opt-in flags: `--style compact` (if-expressions)
and `--assume-standard-libraries` (spell folded `math.pi`, `Vector3.new`, ...).
See the [V2.5 release notes](https://kiet1308.github.io/Tovek/changelog/v2.5/).

## What's new in V2.1

| | Tovek V2 | **Tovek V2.1** |
|---|---|---|
| Full 3,978-script game, one thread | 20.1 s | **11.5 s** |
| Full game, 16 threads | 1.94 s | **1.13 s** |
| Peak memory, full game at 16 threads | 122 MB | **103 MB** |
| Deep-review behaviour suite | 80 / 199 | **199 / 199** |
| Luau bytecode v14 | Not supported | **Supported** (252 / 252 runtime profiles) |
| Damaged files that abort the process | 104 of 1,500 | **0 of 1,500** |

V2.1 fixes every case found by three code reviews since V2 where decompiled code
could behave differently from the original, validates bytecode before analysis,
and hardens the local HTTP server (shared job slots with a FIFO queue in front,
upload deadline via `TOVEK_UPLOAD_TIMEOUT_SECS`). See the
[V2.1 release notes](https://kiet1308.github.io/Tovek/changelog/v2.1/) for
methodology, examples and output changes.

## What's new in V2

| | v0.9 beta | **Tovek V2** |
|---|---|---|
| Roblox bytecode v12 | Not supported | Native support, including CALLFB |
| Anonymous p/v bindings | 54,058 | 36,826 |
| Lines over 180 characters | 382 | 98 |
| Passing shared runtime profiles | 138 / 198 | 198 / 198 |
| Public parse/recompile profiles | 513 / 513 | 513 / 513 |

Readability counts use the same 3,975 private files parseable in both versions.
The public profiles cover 171 source files at three optimization levels.
See the [release evaluation](https://kiet1308.github.io/Tovek/changelog/v2/#evaluation)
for scope, methodology and remaining regressions.

### What it does

- **Names.** A variable is called after what the bytecode recorded, what its value
  calls itself (`game:GetService("Players")` is `Players`, `script.Door:Clone()` a `doorClone`), what is
  done with it (a counter is `count`, a sum `sum`, a table of texts `texts`), or what calls
  say of each other. A function of a public library has the names of its author, and an object
  of a game that of the script with its methods. Where nothing tells, it stays `v` or `p` with a
  number.
- **Calls come back.** Luau `-O2` copies small functions into the code that calls them,
  works out what it can of constant arguments and writes out short loops. Tovek compares
  such code with the functions of the script, operation by operation, and puts the call
  back where both do the same on the same values. Every line such a call starts on ends
  with `-- inferred equivalent call`: the bytecode holds the code of the function there, so
  a hook on the function does not catch that place. The function says how many there are:
  `local function emit(part, n) -- 3 equivalent calls inferred from this helper`.
- **Shape.** `if`, `elseif`, guards, loops, `and`/`or`, `t.x += 1`, backtick strings,
  `function T:method()`, tables with their entries, and line breaks where the line numbers
  in the bytecode have them.
- **Numbers.** `math.pi`, `math.rad(30)`, `7 / 60`, `Color3.new(190 / 255, ...)` and hexadecimal
  masks, wherever they are the same constant bit for bit. 64-bit integers keep their `i`.
  A folded vector is `Vector3.new(x, y, z)` in bytecode from Roblox, `vector.create(x, y, z)`
  elsewhere.
- **Bytecode versions 3 to 14**, with the fast calls, call feedback and `FASTPCALL` of
  Roblox. A call that the VM had rewritten while the script ran (`CMPPROTO`) is the call it was.
- **Classes** of Luau, which are still behind a flag there (`DebugLuauUserDefinedClasses`, bytecode
  version 100): `class Dog extends Animal` with its fields, methods and private members, and
  `Dog { name = "Rex" }`. The bytecode has only numbers for private members, so each is named after
  what the class does with it: `getBalance` returns `self._balance`. `export local`,
  `export function` and `export class` come back as well.
- **The same bytes** for any number of threads. A folder is decompiled in parallel; an
  optional cache makes repeated runs of a folder fast.

### Better tooling

- A native **`decompile-folder`** subcommand that decompiles an entire SynSaveInstance dump
  in parallel.
- A native **`validate-folder`** subcommand that decompiles *and* validates every output
  against Luau's parser in one pass.
- A small **HTTP server** (`web-server`) for the executor → server workflow, plus a
  ready-to-use client script.
- A **Cloudflare Worker** target (`luau-worker`) for serverless deployment.

---

## What is promised

Compiled again at the optimization and debug level of its input, the output does what
the bytecode does, in the same order. Before anything is written, a plan of the source is
proven against the bytecode. If there is no such plan the script is refused, with the
function, the place and the reason; no part of a source is ever printed as if it were
all of it.

That rests on these assumptions:

- **Libraries are what they are.** A global the script never stores into (`print`,
  `Vector2.new`) keeps the value it had when the script was loaded, as Luau's own imports
  assume. A script that names `getfenv` or `setfenv` is decompiled without this.
  `--preserve-builtin-arity` drops it for the functions of the libraries.
- **Other scripts do not look at this one's call stack.** A call that was put back has a
  frame that the copied code did not have. Where the script itself looks at frames
  (`debug.info`, `debug.traceback`), functions it could notice are not called.
- **At another level the output is another program**, as any source is: `-O2` works out
  library calls on constants, `-O1` makes one object of a function that takes nothing that
  changes, and both read some variables later than `-O0`.

Where it takes something odd to keep the behaviour, the output has it: `local tag` and
`tag = 7` for a function that has to be a new object each time, `({})` or a key in brackets
where the size of a table decides the order of `pairs`, `(f(x))` where only one result is
wanted. Hand-made bytecode can still have a table size no source gives; then `pairs` may
go in another order.

Refused is what no source says, all of it from patched bytecode: a method or, beside
`getfenv`, a global whose name is no identifier; a fast call whose fallback calls another
function; a loop prepared for `next` over something else; a NaN with a payload.

How that is tested is in [docs/v3_engine.md](docs/v3_engine.md), how the engine works too.
Private bytecode and output from it are not part of this repository.

---

## Usage

### CLI

Single file:

```sh
luau-lifter <file.luac>
luau-lifter <script.lua> --script-name "Workspace.Script"
```

Decompile a whole folder in parallel. Each source goes to the place its script has, as
`.luau`:

```sh
luau-lifter decompile-folder ./dump ./out
```

A script may be stored as bytecode, versions 3 to 14, or as base64 in UTF-8 or UTF-16,
below comment lines that start with `--`, as UniversalSynSaveInstance writes it. What is
in the file decides, not its name; a folder run looks at `.lua`, `.luac`, `.luauc` and `.bin` files. A file with
source text in it is refused as such. A folder without any script, or with nothing but
comments in all its files, ends with exit code 1.

A Roblox client multiplies every opcode, and other programs may do so with another number.
Single files are read with key 1 (`-e`: the client's, 203), folders with 203 (`--key N`). A
script that this key does not fit is read with the one it tells itself, since the code of
every script begins with the same operation. With `-e` and for a folder it says
so: `read with key 1 instead of 203`.

The scripts of a game help each other with names: where `object:AimAt(point)` calls a
method that only `Turret.lua` has, it is written `turret:AimAt(point)`. A script may so
come out with other names than on its own, never with other code, and the end of the run
says how many did. A dump may hold several games: a folder that has folders of services in
it, like `ReplicatedStorage`, `StarterPlayer` or `Workspace`, is a game of its own. Without
any of these, all scripts are taken for those of one. `--no-game-names` turns it off.

`-t N` (`--threads N`) says how many threads decompile, all logical CPUs if it is left out.
Files are read and written by threads of their own, since they mostly wait; `-t 1` has them
too. The sources are the same for any number.

A source is written whole or not at all, also on a full disk, and Ctrl+C ends a run between two
files. Only a run that is killed may leave a few new files in part. The next run writes them again.

On Windows most of that waiting is for Microsoft Defender. It looks at every script the
first time somebody reads it, and at every source that is written, and needs some 5 ms of
processor time for each, as much as Tovek for 25 scripts. On 24 threads 46,504 scripts that
are in memory take 11 s when all sources are new, but 3 s where Defender does not look. Once
the sources are there, a run over them takes 1 s. If you trust your dumps, keep them and the output in a folder
that Defender leaves out (`Add-MpPreference -ExclusionPath D:\dumps` in a PowerShell run as
administrator), or on a Dev Drive, where it looks at files later. Tovek never changes such
settings.

For repeated folder runs, add `--cache-dir ./tovek-cache`. The optional cache
keys artifacts by the exact binary, bytecode, options and module naming context;
it rebuilds path-specific metadata on each run. What the scripts of a game tell each other
is in the key too: a new class makes all entries of its game new, unless `--no-game-names`
is given. Keep the cache outside the input and output trees. `--cache-max-mib` defaults to 512.

Add `--emit-binding-provenance` for a sidecar member that says of every variable
where each of its names stands in the text, which register it is and which
instructions store into it, what the bytecode calls it, and why it has the name
it prints with; and of every call that was put back where it stands and which
prototype it calls. With `--compact-annotations` the comments beside such calls
are short and their full text is in the sidecar. These locations identify
emitted calls; they do not prove original source call sites.

Volt/static-analysis mode writes clean `.lua` source directly and keeps all
upvalue metadata in hidden sidecars. The Volt export manifest is authoritative,
so source fallbacks are copied cleanly and never interpreted as bytecode:

```sh
luau-lifter decompile-folder ./dump ./out \
  --output-extension lua \
  --emit-upvalue-analysis \
  --export-manifest ./dump/.volt-export-manifest.json
```

Analysis output lives under `./out/.tovek-analysis/`. It includes deterministic
static function/site IDs, ordered zero-based VM upvalue slots, one-based ordinals,
`VAL`/`REF`/`UPVAL` capture chains, final emitted names, and decompiled spans. No
IDs, comments, or metadata are inserted into the decompiled source.
Sidecars are content-addressed and hash-bound by the folder manifest, which is
published last. Before that final publication, Tovek atomically publishes
`.tovek-analysis/source-write-provenance.json`, a hidden generation-bound
recovery snapshot. Its schema-v2 `sources` records bind every normalized output
path to the authoritative SHA-256 and byte length committed by that generation;
`generated_source_paths` remains as compatibility metadata. This makes a user
edit after an interrupted generation distinguishable from Tovek-owned bytes,
including writes completed before a later sidecar or manifest failure. It
carries the same `generation_id` as a successful analysis manifest and, for
Volt exports, the authoritative export-manifest SHA-256. A cross-process
output-generation lock prevents overlapping folder runs from mixing source
files and analysis generations.

Decompile **and** validate every output with Luau's own parser:

```sh
luau-lifter validate-folder ./dump ./out
```

There is one engine. `--engine adaptive` and `--engine general`, and the flag
`FORCE_GENERAL_CFG`, are still accepted and change nothing. A function is
planned, the plan is proven against the bytecode, and only then written; a script
with a function that has no proven plan is refused with the prototype, the
bytecode PC and the reason, never printed in part. `engine.functions` in
`--stats-json` lists every function in the order it was taken up, or the one a
script was refused for.

#### Local release comparison and rollback

`python scripts/engine_shadow.py --lifter ./next --report sample.json`
compares up to 24 repository fixtures with a previous release given as
`--stable ./old`. Both processes
use strict control flow and one thread. The report records build and output
hashes. Source differences need separate review and runtime checks.

For a local trial use `--input ./raw --group pilot --key 1` with raw
`*.luaubc` files. Copy the exact `builds` object from the comparison report
into a policy and choose a percentage for each bytecode version, group and
key. Selection uses the input hash. All unlisted inputs use the stable build.

```json
{
  "schema": "tovek-release/1",
  "builds": {"stable": "<old SHA-256>", "candidate": "<new SHA-256>"},
  "routes": [{"version": 9, "key": 1, "group": "pilot", "percent": 5}]
}
```

```sh
python scripts/engine_shadow.py --input ./raw --group pilot --stable ./old --lifter ./next --policy trial.json --report run.json --emit ./trial
python scripts/engine_shadow.py --input ./raw --group pilot --stable ./old --rollback --report rollback.json --emit ./control
```

Only `--emit` saves source. It needs a fresh directory. `--selected-only`
skips the other build. Use `--rollback` to bypass the candidate and policy
entirely. The tool never runs the generated program or sends bytecode over
the network. The defaults allow 4 MiB of input in total, 16 MiB of output
per process, 10 seconds per process and 90 seconds for the sample. Exceeding
a budget can leave a partial trial directory. Check the exit code and report
before using an emitted set. The timings include process startup and file I/O.

#### Library and frame settings

The single-file, folder and validation commands accept the same library
and call-frame settings.

| Option | Contract |
| --- | --- |
| `--assume-standard-libraries` | Default. The host has the standard libraries: `return math.abs(x)` and `math.pi` say what the bytecode does. A one-result `math.modf` keeps its parentheses. |
| `--preserve-builtin-arity` | The host may replace a library function: keep `return (math.abs(x))`, the raw number of a folded `math.pi`, and the order in which a library is read among other values. Mutually exclusive with the preceding option. |
| `--call-frames conservative` | Default. Check for observable changes to the call stack before recovering helpers. |
| `--call-frames preserve` | Put no call back, as `--no-deinline`. |
| `--call-frames relaxed` | Allow indirect debug observers outside guarded helpers to see a recovered frame. |

Condition normalization is NaN-safe by default. `--assume-no-nan` permits the
more aggressive rewrite `not (a < b)` → `a >= b` when static proof is unavailable;
use it only when inputs cannot be NaN, because the two forms differ for NaN.

`--style compact` keeps a value that tests choose an `if` expression however
long it is, with `then` and `else` on lines of their own. The default style
writes it as an `if` statement where it does not read well on one line.
Available in single-file and folder modes.

Constants the compiler folded out of `math` read
as `math.pi`, `2 * math.pi`, `math.rad(30)` and `math.huge` instead of
`3.141592653589793`, `6.283185307179586`, `0.5235987755982988` and `1e999`, and
vector constants as `Vector3.new(x, y, z)` in bytecode from Roblox (`-e`), or
`Vector3.zero`, `Vector3.one` and `Vector3.yAxis` where they are that, and as
`vector.create(x, y, z)` elsewhere. This applies only when the script
never writes the library and never names getfenv/setfenv, so the spelling
compiles back to the same constant, bit for bit. It assumes no other script
replaces `math` in its environment; `--preserve-builtin-arity` does not assume
that and keeps the number.

A number constant that is exactly `p / q` with `q <= 1000`, or one part of up to a
million, prints as that fraction when it reads shorter than its decimal:
`task.wait(7 / 60)` instead of `task.wait(0.11666666666666667)`, `x * (8 / 11)`,
`Chance = 1 / 4500`. Division is correctly
rounded, so the fraction compiles back to the identical constant at every
optimization level, with no library involved; this is the default. A fraction
prints over the denominator its source most likely divided by when its lowest
one is no denominator anyone writes, or the script keeps using a larger one:
`Color3.new(190 / 255, ...)` rather than `38 / 51`, `UDim2.fromScale(1492 / 1920,
814 / 1080)` in a 1920x1080 layout, `28 / 60` beside other sixtieths; unit
fractions (`1 / 30`) stay as they are. Short decimals, fractions in a vector and literal table keys stay
as they are, and such numbers are no longer hoisted into named constants
(`WAIT_INTERVAL`).

Whole thousands from 100,000 on are grouped, `Price = 2_500_000`. A list of numbers is
grouped as a whole or not at all. Keys, what is stored
as an `Id`, numbers with other digits at the end and times in seconds are not.

Many scripts are, in part or as a whole, a library everybody has: Promise, React,
Fusion, Vide, Iris, Cmdr, TopbarPlus, Sift, Trove. Tovek knows about 12,000 functions
of 70 such libraries, in the versions that games hold, by a hash of what they do. Where
enough functions of a script are the same as in one source file of a library, or the
script is one such file and nothing else, their variables get the names the author gave
them, and a line at the top says so and names the functions that are not the same. An
author's `v` or `t` is `item` or `list` where Tovek can tell what it is:

```lua
-- 17 of 20 functions are the same as in trove 1.8.0 (Sleitnick/RbxUtil, MIT) and take their names from there; others: new, Clean, _findAndRemoveFromObjects
```

Nothing but names and that line depends on it, and nothing is loaded: the table is in
the program. `--no-library-names` turns it off, for a tool that compares names with a
source, say. The website loads the table once the decompiler runs (0.4 MB); the Worker does
without.
[docs/library/NOTICES.md](docs/library/NOTICES.md) lists the libraries, their
authors and licences.

`--stats-json stats.json` (single-file and folder modes) writes per script the
calls that were put back where the compiler had copied a function, as printed: how
many, by the function they call with its prototype and name, and by the function
they stand in; and what became of each function. `scripts/scorecard.py --lifter
<exe>` uses it to score the research sample set (lines, rebuilt calls,
generated-name share, name recall, token similarity, line-info census recall).

`--no-synth-helpers` and `--synthesize-arithmetic-loops` are accepted and change
nothing.

### Web server + executor

Build and start the decompiler server (binds `http://127.0.0.1:3000/decompile`):

```powershell
.\run-server.ps1            # builds the release binary first if missing
.\run-server.ps1 -Build     # force a fresh release rebuild
```

It accepts `POST /decompile` with a base64-encoded bytecode body and an optional
`X-Script-Name` header (used to name the chunk). Load `decompile.client.luau` in your
executor to hook `getgenv().decompile` and drive SynSaveInstance through it.

#### Raw bytecode and batch endpoints

Two extra routes skip per-script overhead — ideal for dumping a whole game in one shot:

| Route | Body | Response |
| --- | --- | --- |
| `POST /decompile` | base64 bytecode (one script) | `text/plain` source |
| `POST /decompile/raw` | **raw** bytecode (one script, no base64) | `text/plain` source |
| `POST /decompile/batch` | **many** scripts in one request | JSON results array |

The local server runs at most four requests at once across these routes. Later
requests wait in a first-come, first-served queue without their bodies being read,
up to `TOVEK_QUEUE_LIMIT` waiting requests (default 1024) for at most
`TOVEK_QUEUE_TIMEOUT_SECS` (default 120). Only a full queue or an expired wait is
answered with HTTP `503` and `Retry-After: 1`; the bundled client scripts retry it.
Admitted uploads have a **30-second total body-read deadline**;
set `TOVEK_UPLOAD_TIMEOUT_SECS` to a positive integer to change it. An expired
upload receives HTTP `408` with `Connection: close` and releases its slot.
Completed uploads are not subject to this deadline while decompilation runs;
CPU work retains its slot until it finishes, even if the client disconnects.
Decompilation uses one thread per CPU; each running thread holds the working
memory of its script, so `TOVEK_THREADS` set lower trades speed for peak memory.
Once no request is running, the server returns the memory it freed.

- **Raw** (`/decompile/raw`): send the bytecode bytes verbatim — no base64 encode/decode.
  Use `Content-Type: application/octet-stream`, the optional `X-Script-Name` header, and an
  optional `X-Encode-Key` header (defaults to `203`).
- **Batch** (`/decompile/batch`): decompile many scripts in one request, in parallel. Two
  encodings, chosen by `Content-Type`:
  - `application/json` — `{ "key": 203, "scripts": [ { "id"?, "script_name"?, "bytecode": "<base64>" } ] }`
  - `application/octet-stream` — the binary **MDB1** framing (raw bytecode, no base64):
    `"MDB1"` magic, `u8` version `1`, `u8` key, flags byte, reserved zero byte, `u32`-LE count, then per entry
    a `u32`-LE-length-prefixed name and a `u32`-LE-length-prefixed bytecode blob (all little-endian).
  - Response: `{ "count", "ok_count", "results": [ { "index", "id"?, "script_name"?, "ok",
    "decompilation"?, "error"? } ] }`, in input order. **One bad script never fails the
    batch** — that item gets `ok:false` + an `error`; only a malformed request framing is a
    `400`.

The server and Worker accept `X-Decompile-Flags` as a decimal mask or a
list such as `PRESERVE_BUILTIN_ARITY|PRESERVE_CALL_FRAMES`. The JSON
`flags` field accepts a list string or a number. Header and body flags
combine, with conflicting library or frame settings rejected. Both
single-file HTTP transports accept `X-Encode-Key` and default to 203.
The Worker's WebSocket messages default to key 1 and accept a `key` field.

MDB1 v1 retains its two flag bits, `DONT_REUSE_VAR` (1) and
`STRICT_NO_SYNTHETIC_CONTROL` (8). Send the following options in the HTTP
header when using MDB1.

| Flag | Bit value |
| --- | ---: |
| `COMPACT_STYLE` | 128 |
| `ASSUME_STANDARD_LIBRARIES` | 256 |
| `NO_DEINLINE` | 512 |
| `PRESERVE_BUILTIN_ARITY` | 1024 |
| `FORCE_GENERAL_CFG` | 2048 |
| `PRESERVE_CALL_FRAMES` | 4096 |
| `RELAX_CALL_FRAMES` | 8192 |
| `NO_LIBRARY_NAMES` | 16384 |

Load `decompile-batch.client.luau` to pre-walk every script, decompile them all in one batch
(raw by default — flip `USE_RAW` if your executor mangles binary bodies), and drive
SynSaveInstance from the cached results.

---

## Building from source

Tovek uses nightly Rust feature gates and pins a specific toolchain — stable will not build it:

```sh
rustup toolchain install nightly-2026-06-15
cargo +nightly-2026-06-15 build --release --locked -p web-server -p luau-lifter
```

The release profile is tuned for distribution: fat LTO, a single codegen unit, no debug
info, and stripped symbols — maximum runtime speed and the smallest possible binary.
Prebuilt binaries are attached to each [release](https://github.com/Kiet1308/Tovek/releases/latest).
They are built by `scripts/pgo_build.py`, which takes the same arguments as `cargo build` and lays the
code out for what the test fixtures use most: about 4% faster, and twice as long to build.

### Worker: build and authentication

The Worker needs `worker-build 0.8.7` and `--panic-unwind`, so that an error in one script
does not end the whole batch. This version of the tool calls `cargo +nightly` to build std
again. The newest nightly has dropped features the workspace still uses, and rustup does not
allow the name `nightly` for a toolchain of one's own, so CI uses a small `cargo` shim that
turns `+nightly` into the pinned toolchain (job `worker` in `.github/workflows/ci.yaml`). Do
the same for a local build in a POSIX shell:

```sh
rustup toolchain install nightly-2026-06-15 --component rust-src --target wasm32-unknown-unknown
mkdir -p ~/.cargo-shim
cat > ~/.cargo-shim/cargo <<'SHIM'
#!/usr/bin/env bash
if [ "${1:-}" = "+nightly" ]; then shift; set -- +nightly-2026-06-15 "$@"; fi
exec "${CARGO_HOME:-$HOME/.cargo}/bin/cargo" "$@"
SHIM
chmod +x ~/.cargo-shim/cargo
export PATH="$HOME/.cargo-shim:$PATH"
cargo install worker-build --version 0.8.7 --locked
cd luau-worker
worker-build --release --panic-unwind --no-opt
```

On Windows, once the toolchain and the `worker-build` version above are installed, run this in
PowerShell from the root folder. The script changes the environment only while it builds the
Worker. The pinned nightly cannot link wasm on Windows with LTO or ThinLTO, so the script uses
16 codegen units and turns LTO off, for the Worker only. The native release profile stays as
it is.

```powershell
./scripts/build_worker_windows.ps1
npm install --prefix target/worker-runtime --no-audit --no-fund miniflare@5.20260925.0-alpha
node scripts/check_worker_runtime.mjs target/worker-bundle target/worker-runtime
```

Do not use the default WASM build with `panic=abort`: the Worker's source refuses to compile
that way. `--no-opt` keeps exception handling as it is, and the Worker's profile keeps the
metadata wasm-bindgen needs. To check the runtime locally, from the root folder:

```sh
npm install --prefix out/worker-runtime --no-audit --no-fund miniflare@5.20260925.0-alpha
node scripts/check_worker_runtime.mjs luau-worker/build out/worker-runtime
```

The endpoints read `AUTH_SECRET` from the Worker's secret binding. Before you deploy, run
`wrangler secret put AUTH_SECRET` in `luau-worker` and enter a new value; never use a key again
that was once committed. Without the binding the answer is HTTP 503, with a wrong key HTTP 403.
The old key stays in the Git history until an administrator deals with it; deleting it from the
source does not change the key of a deployment that is running.

### Regression tests of the deep review

`scripts/check_deep_review.py` compiles the fixtures with Luau 0.736, runs the original
bytecode in the VM, decompiles it, compiles the result again and compares what the two do, at
all three optimization levels. Programs that replace library functions are decompiled with
`--preserve-builtin-arity`. `--cross-optimization` compiles the output at another level than the
input: there it has to do what the input does, or what the source itself does at that level; the
exceptions that were looked into are in
`docs/failure_fixtures/deep_review_cross_level_limits.json`. The results go to `--work`, with
the bytecode and a `result.json` for each case.

`scripts/semantic_roundtrip.py` runs every program in
`docs/failure_fixtures/semantic_roundtrip` before and after decompiling, with bytecode v9 or v14
(`--bytecode-version`) and at every debug level (`--debug-level`).

```sh
python scripts/check_deep_review.py --compiler /path/to/luau-compile --vm /path/to/benchmark-vm --lifter target/release/luau-lifter --work out/deep-review
```

### Typed fuzzing against the bytecode itself

`scripts/fuzz_roundtrip.py` makes random programs from a typed grammar. Its groups of features
come from the kinds of faults the reviews had found: captures written between operands,
metamethods, method calls, several return values, constructors with the keys `±0` and `nil`,
comparisons with NaN, loops with `break`/`continue`, closures inside loops, helpers beside an
inlined copy of themselves, shadowed libraries, `debug.info`, register pressure. The groups
`capture-factory` and `recursive-arm` draw from a random stream of their own, so a seed without
them still gives the program it always gave: a closure stored over the variable that holds the
very value it captures (through a factory -O2 inlines, or as an argument of a call at any
level), and a recursive local function inside one arm of a choice between values. The five
groups for calls the compiler copied draw from a third stream in the same way. Each has a helper
that -O2 really inlines, beside code that looks like a copy of it: `written-param` (a parameter
that is written; the copy writes to a variable of the caller that is still read after the `if`,
around a loop or in the condition of a `while`), `returned-cell` (gives an outer variable to a
statement that reads other state first), `error-level` (`error(msg, level)` inside `pcall`),
`closure-identity` (compares closures made in a loop with `==`; a seed with this group is
compiled again on the same side of -O1 as its bytecode, because DUPCLOSURE exists only from -O1
on) and `service-handle` (a handle from GetService/require through a global stub). The reference
is the compiled bytecode, run in the benchmark VM; the output is compiled again at a random
level and run with the same driver. Bytecode of -O0 is compiled again at -O0 when the program
itself prints something else at -O0 than at the level that was drawn (from -O1 on Luau reads a
local passed to a builtin at the moment of the call, so an argument after it that writes this
local shows only at -O1); the line of the result then says `source_differs`. `--mutate` changes
the bytecode in ways only a chunk made by hand has (strings that are no identifiers, NaN
payloads): the decompiler has to refuse it or keep what it does. The grammar stays away from what
Luau itself does differently at different levels (from -O1 on POWK computes `^ 0.5` with `sqrt`;
at -O2 the loop `for i = -0, 1` is unrolled and starts at `0`; the inliner of -O2 drops frames;
closures are shared by DUPCLOSURE only from -O1 on, so every function is printed as `fn`) and
from what depends on the layout of a table (the order of `pairs`, `#` with `nil` holes, the sign
of the key `0` in a slot that holds `nil`). A heap address that a changed chunk prints (the
string `"function"` under another name) is compared as one token. CI runs 80 fixed seeds on every
push. DIX (`scripts/dix.py`) takes its generated programs from here as well, so the generator
stays as it is.

```sh
python scripts/fuzz_roundtrip.py --compiler /path/to/luau-compile --vm /path/to/benchmark-vm --lifter target/release/luau-lifter --seeds 500 --mutate --reduce --work out/fuzz --report out/fuzz.json
```

### Fuzzing in a pretend Roblox

`scripts/mock_world` runs the original bytecode and the decompiled source in the same pretend
world: every global, member and result the script does not make itself is an object named after
the way that leads to it (`game:GetService()@1.LocalPlayer@5`). The two sides have to agree on
every event in its order: calls to the outside, writes, errors, returned values. So a program
does not have to print its results, and a call that is missing, goes to the wrong function or
comes in another order always shows. Functions the script hands out (`:Connect(...)`,
`task.spawn`, returned tables) are called back with pretend arguments; the seed of the world
turns some values into strings, numbers or `nil`, to get into many branches.

`scripts/mock_sources.py` does this with the source of libraries (the report of
`public_source_roundtrip.py`) or with every bytecode file under a folder.

```sh
cmake -S scripts/mock_world -B out/mock-world -DCMAKE_BUILD_TYPE=Release -DLUAU_SOURCE_DIR=/path/to/luau
cmake --build out/mock-world --target mock-world --parallel 4
python scripts/mock_sources.py --mock out/mock-world/mock-world --lifter target/release/luau-lifter --key 203 --work out/mock --bytecode DIR
```

### Programs nobody wrote

`scripts/program_fuzz.py` is the main fuzzer. Each seed is one program of one of three kinds:
many features that meet, a few variables that are written again and again, and small functions
-O2 copies to where they are called. Each seed takes a few features as its theme and leaves a few
others out. The programs run with the real libraries (NaN, -0, buffer, vector, coroutine,
metamethods), and `scripts/program_fuzz/runner.cpp` compares every value that is written, returned
or thrown between the bytecode and the output, at the optimization level of the input and at some
others. Everything runs in batches inside one process: about 1,500 programs a minute with four
threads. A case that fails is made smaller on the tree of the program and kept in `--work`. The
workflow `Nightly fuzz` runs a new range of seeds every night.

```sh
cmake -S scripts/program_fuzz -B out/program-fuzz -DCMAKE_BUILD_TYPE=Release -DLUAU_SOURCE_DIR=/path/to/luau
cmake --build out/program-fuzz --target program-fuzz --parallel 4
python scripts/program_fuzz.py --lifter target/release/luau-lifter --runner out/program-fuzz/program-fuzz --start 1000 --seeds 2000 --work out/fuzz
```

`--flags 1` turns on all flags of Luau (the newest bytecode), `--wide 10` makes only large
programs, and `--crowded` makes functions that nearly use up what Luau has: 255 registers, or 200
variables, many of them out of scope already. There the output needs `do` blocks of its own, and
one register counted short breaks the whole script.

The manifest of a batch analysis uses `corpus_hash_algorithm: ordered-content-sha256-v2`: a
hash of the paths in their order, together with the SHA-256 of the very data each worker has read. It is not
the value of the old corpus algorithm; compare hashes only under the same name of the algorithm.

---

## Reproducible decompiler benchmark

`scripts/decompiler_benchmark.py` compares local CLI binaries and the optional
[lua.expert API](https://lua.expert/docs) using identical compiler-produced bytes.
It separates bytecode support, recompilation, tested runtime behavior, source
structure and latency. There is no AI judge or combined winner score.

Build the compiler, AST parser and isolated VM from Luau commit
`c2ec0d4e5ca50796ba174a7565298f59aa572268`:

```sh
cmake -S /path/to/luau -B out/luau-build -DCMAKE_BUILD_TYPE=Release
cmake --build out/luau-build --target Luau.Compile.CLI Luau.Ast.CLI --parallel 4
cmake -S scripts/benchmark_vm -B out/benchmark-vm -DCMAKE_BUILD_TYPE=Release -DLUAU_SOURCE_DIR=/path/to/luau
cmake --build out/benchmark-vm --target benchmark-vm --parallel 4
```

Stage the licensed public repositories using `public_source_roundtrip.py
--checkout` (see its `--help`). Then run the stages below, substituting tool paths
and adding `.exe` on Windows as needed:

```sh
python scripts/decompiler_benchmark.py prepare --out out/comparison --vendor out/vendor --compiler out/luau-build/luau-compile --ast out/luau-build/luau-ast --vm out/benchmark-vm/benchmark-vm
python scripts/decompiler_benchmark.py collect --out out/comparison --native tovek-v2=target/release/luau-lifter --native beta-v09=/path/to/beta-v0.9 --online
python scripts/decompiler_benchmark.py evaluate --out out/comparison
python scripts/decompiler_benchmark.py timing --out out/comparison --native tovek-v2=target/release/luau-lifter --native beta-v09=/path/to/beta-v0.9 --online
python scripts/decompiler_benchmark.py report --out out/comparison
```

Open `out/comparison/index.html` to inspect every outcome and compare untouched
outputs against the original source. The frozen plan, binary hashes, HTTP
receipts and raw timing attempts remain beside the report. Collection resumes
from verified responses; use a new directory for a new provider snapshot.

Only `collect --online` and `timing --online` contact lua.expert, at 120 requests
per minute by default. They upload the benchmark's owned fixtures, generated
programs and pinned public sources; private dumps are not part of this corpus.
CI runs offline controls only. Reports and collected outputs stay under ignored
`out/`; no model downloads or AI features are enabled.

The default plan covers 41 development regressions, all 171 selected public
files and 24 fresh generated seeds with alpha-renamed variants, across v9/v12
and optimization/debug profiles. Six capability probes are excluded from quality
scores. Existing fixtures and generator grammar have Tovek development exposure;
fresh seeds are not an independent language-family holdout. Public Roblox modules
receive syntax/structural checks, not full experience execution. Runtime checks
prove only the supplied observations. Profile variants are clustered by original
program/seed for paired uncertainty estimates. API latency includes the network;
CLI latency includes process startup, so their ratio is not engine throughput.

---

## Community

Questions, bug reports, or want to follow development? **[Join the Tovek Discord](https://discord.gg/phY6VUDSF7).**

---

## Credits

Tovek stands on the work of the original **medal** decompiler. All credit for the
foundation goes, in honour and memory, to:

- **Jujhar Singh** (KowalskiFX)
- **Mathias Pedersen** (Costomality)

Keep the Singh and Pedersen families in your prayers. We love you both.

---

## License

MIT — see [LICENSE.txt](LICENSE.txt). © 2024 Jujhar Singh, Mathias Pedersen.
