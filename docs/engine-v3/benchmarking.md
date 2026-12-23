# Measuring the Luau engine

Run two compiled releases with the same Rust toolchain, native target, allocator, CPU affinity, strict policy, bytecode and names. Keep their binaries and reports in separate directories. The example uses API entry points shared with V3 at `7378e6a`. Build the CLI and API example in each checkout.

```sh
cargo build --locked --release -p luau-lifter --bin luau-lifter --example benchmark_api
```

## Input contract

Use a folder of base64-encoded bytecode with relative paths ending in `.lua`. Encode a file named `a.luau` as `a.luau.lua` so it enters both folder readers. Preserve the original name mapping across runs. Before measuring, prepare a UTF-8 JSON object mapping each relative path with forward slashes to the SHA-256 of the encoded file. Check the paths and decoded bytes against the original input inventory independently. A missing file, an extra file, an unexpected source extension or a changed hash invalidates the measurement.

Choose the common strict set once and report refusals separately. Keep the full set for coverage checks. Run the two builds on the same manifest, with a new output directory for each experiment.

```sh
python scripts/compare_engine_release.py --reference old/luau-lifter old/benchmark_api --candidate new/luau-lifter new/benchmark_api --corpus inputs --inventory inventory.json --key 1 --sessions 8 --rounds 4 --threads 1 --keep results/t1
python scripts/compare_engine_release.py --reference old/luau-lifter old/benchmark_api --candidate new/luau-lifter new/benchmark_api --corpus inputs --inventory inventory.json --key 1 --sessions 8 --rounds 4 --threads 8 --keep results/t8
```

The comparison runs a fresh strict CLI export per build to lock its own expected source hashes. The harness then alternates the order of the two API processes by session. The Rust example verifies output hashes on **every** call. The artifact cache is off. The same inputs are preloaded for each process, and the batch API can share exact duplicate contexts within one call. A fresh process starts each session.

## Reading the result

- `first_seconds` measures the first batch in each process with input bytes already loaded and the Rayon pool already built.
- `warm_seconds` uses the median of the subsequent full decompilations in that session. Each is a fresh call into the decompiler. CPU and filesystem caches can be warm.
- `cpu_seconds`, `cycles`, `peak_rss_bytes` and `process_seconds` cover the entire process including input, verification and output. Unavailable counters are null. CPU seconds include work across all threads. CPU cycles are available on Windows only.
- The paired ratio is the median of the per-session reference time divided by candidate time. A number greater than one favors the candidate for timing. For memory it means the candidate used less. The percentile interval resamples whole pairs and describes variation on the measured machine. Review the individual samples and rerun under controlled load if unstable.

Do not infer runtime equivalence, source quality, or single-file latency from a batch speed ratio. Compare VM observations, independent compiler events, the source audit and per-file timings separately. Reports and source trees stay in the requested local directory.

## Individual file latency

Add `--per-file` to the comparison command. Both API executables must be
built with the same revision of `luau-lifter/examples/benchmark_api.rs`.
For an older release such as `7378e6a`, place the current example in the
isolated build directory for that revision before building. Use a fresh
`--keep` directory for each mode.

The probe calls `try_decompile_bytecode_with_options` sequentially inside
the constructed Rayon pool. Multiple workers can help with a single file.
No cross-file results or ASTs are reused by the caller. The probe times
each API call, checks the returned source against that build's strict CLI
hash and drops it before calling the next file. Both processes start at
the same index, which rotates across rounds and sessions. The first sweep
contains the first encounter with each file in that process. Only its first
input pays for process-wide lazy initialization.

`results.json` uses the schema `tovek-file-comparison/1`. Its `files`
array records per-input first and warm durations in nanoseconds. For a
single session the warm statistic of a file is the median of its timed
repeats. The report takes the median per build and the median paired
speed ratio across sessions. In `summary`, p50, p95 and p99 use nearest
ranks over files **within each session**, then the same paired analysis
as the batch results. The warm sweep statistic takes the median of the
sums of call durations. Process peak memory includes the preloaded corpus,
thread stacks, the allocator and output verification. Individual file
memory usage cannot be inferred from that process peak.

## Memory pressure

The Rust batch API accepts `engine::BatchLimits` through `decompile_batch_with_limits`. Use `..Default::default()` when changing one allowance. The single-request limits apply to every attempt regardless of the number of threads.

* `parallel_input_bytes` limits the sum of raw bytecode lengths in one active window. Its native default is 32 MiB. An oversized program can still run alone.
* `parallel_work_bytes` controls estimated simultaneous work. Its native default is 512 MiB. An individual request that exceeds this allowance runs alone. Zero serializes files and `usize::MAX` selects scheduling by input bytes alone. A single worker follows the ordinary serial path.
* Each reservation charges five times the input bytes, 256 bytes per expanded VM word, 6 KiB per closure instance and 64 KiB per request. Shared children are counted at every occurrence. These estimates guide concurrency. They do not bound process RSS, allocator pages, stacks, retained input buffers or returned strings.

When testing different allowances, lock the results with the same source hashes. Use distinct module names for repeated workload copies so that each incurs recovery. Measure a fresh process for each configuration, rotate order, and report first-call time, subsequent calls, peak RSS, and refusals together. Keep artificial pressure tests separate from application corpora. The folder CLI also schedules grouped work by input bytes. The validated expansion policy above applies to batches of raw bytecode in the Rust API.
