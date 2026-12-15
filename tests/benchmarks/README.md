# Interpreter benchmarks

These Bazel tests run fixed amounts of JavaScript and WebAssembly on jillclimb and Willclimb. They share a [deterministic clock and random source](../conformance/embedder/services/lib.rs) and report time and resource use per workload. They do not calculate official browser scores or compare against another engine.

## Run

Use the [pinned toolchain](../../AGENTS.md) from the checkout root. The suites are manual because full runs can take hours and use tens of GiB of memory. Each pinned workload uses the permissive policy, with no fuel or memory limit. The small runner test runs with `bazel test //...`.

The [benchmark configuration](../../.bazelrc) builds with optimizations, disables test result caching and runs one local test process at a time. It gives each large JetStream shard up to four hours of wall time. Use Bazel's `--test_timeout` to adjust this on slower machines.

```sh
bazel test --config=benchmark //tests/benchmarks:all_suites
cat bazel-testlogs/tests/benchmarks/boa/boa/test.outputs/metrics.tsv
cat bazel-testlogs/tests/benchmarks/boa/boa/test.outputs/limits.tsv
```

To measure a single suite repeatedly, run the following command.

```sh
bazel test --config=benchmark --runs_per_test=5 //tests/benchmarks/sunspider
find -L bazel-testlogs/tests/benchmarks/sunspider -name metrics.tsv
```

To select cases by their exact IDs, set `BENCH_CASE` for a single suite. Unselected rows have status `FILTERED`. An unknown name or a selection producing no measurements fails the target.

```sh
bazel test --config=benchmark --test_env=BENCH_CASE=richards,deltablue //tests/benchmarks/boa
```

Copy the outputs before rerunning a label. When comparing revisions, alternate optimized builds on the same idle machine. Keep the revisions, build flags, limits and individual samples together. Compare per-case medians and inspect slow runs. Test duration includes setup and failures and is unsuitable for comparing engines.

## Count instructions on Linux

Use [Valgrind Callgrind](https://valgrind.org/docs/manual/cl-manual.html)
to compare the number of machine instructions executed (`Ir`) on each
workload. Time spent waiting for a CPU does not add instructions. The
configurations use the same inputs, checks and unlimited policy as the
wall-clock tests. They disable test result caching and build optimized
code with source line information.

Start with the small end-to-end test. It profiles a JavaScript promise and a Wasm function twice each and checks that both phases repeat exactly. A syntax error,
failed check, guest exception, pending promise or rejection must produce
no counters.

```sh
bazel test --config=callgrind //tests/benchmarks:runner_test
bazel test --config=callgrind --test_env=BENCH_CASE=richards //tests/benchmarks/boa
out=bazel-testlogs/tests/benchmarks/boa/boa/test.outputs
cat "$out/callgrind.tsv"
```

To profile every case, run the following command. **Allow several days
and tens of GiB of RAM.** Each local test runs serially by default.
Increase `--local_test_jobs` only if the machine can hold several large
realms at once. The Bazel timeout is seven days per large or enormous
shard. Override it with `--test_timeout` if needed.

```sh
bazel test --config=callgrind //tests/benchmarks:all_suites
root=bazel-testlogs/tests/benchmarks
awk 'NR == 1 || FNR > 1' \
  "$root"/boa/boa/test.outputs/callgrind.tsv \
  "$root"/sunspider/sunspider/test.outputs/callgrind.tsv \
  "$root"/jetstream3/jetstream3/shard_*_of_37/test.outputs/callgrind.tsv \
  "$root"/jetstream3/wasm/wasm/shard_*_of_12/test.outputs/callgrind.tsv
```

Save the outputs before switching profiles or repeating a target. To
check repeatability for one workload, use `--runs_per_test=2` and
compare the two TSV files. For an independent Bazel action per case in
one suite, set `--test_sharding_strategy=forced=N` with its case count.

### Outputs and measurement boundaries

- `callgrind.tsv` identifies each row by `suite`, `case` and `phase`.
  A full passing run has 240 rows for 120 cases. `compile` includes verification.
  `execute` includes fresh realm creation, guest setup, checks and
  teardown, and draining ready jobs. Neither phase counts process startup,
  reading fixtures, final host checks, writing reports or realm destruction.
  Add both counts for a cold run.
- `profiles/<case>.compile.out` and `profiles/<case>.execute.out`
  contain the original Callgrind call graphs. Open them with KCachegrind
  or, from the checkout root, run
  `callgrind_annotate --threshold=100 --auto=no <file>` to list functions.
  The default threshold can hide the hot functions beneath callers that
  were already active when counting began. Use the program total. Adding
  the caller costs would count the same work more than once. Paths and
  process IDs in the raw files can differ across runs.
- `metrics.tsv` retains verdicts, fuel, live bytes and adapter notes.
  Both timing columns are empty during profiling. `limits.tsv` is unchanged.
  Only validated cases with two complete, nonempty dumps contribute
  counters. Filtered cases and empty shards contribute none.

### Cache and branch simulation

Use `--config=callgrind-cache` to collect the [simulated cache and branch
events](https://valgrind.org/docs/manual/cg-manual.html) as well.

```sh
bazel test --config=callgrind-cache --test_env=BENCH_CASE=richards //tests/benchmarks/boa
```

The model uses 32 KiB, 8-way instruction and data caches and an 8 MiB,
16-way last-level cache, all with 64-byte lines. The cache state carries
over from compilation to execution within a case. The TSV uses
Callgrind's event names.

| Events | Meaning |
| --- | --- |
| `Ir`, `Dr`, `Dw` | Instructions, data reads and data writes |
| `I1mr`, `D1mr`, `D1mw` | First-level misses for those three events |
| `ILmr`, `DLmr`, `DLmw` | Last-level misses for those three events |
| `Bc`, `Bcm`, `Bi`, `Bim` | Conditional branches and mispredictions, indirect branches and mispredictions |

The miss counts depend on address layout and the simulated hardware.
Use `Ir` for repeatability. Fewer instructions do not guarantee lower
latency. Check the wall-clock configuration when evaluating a speedup.

### Toolchain and reproducibility

Bazel [fetches and verifies](callgrind/valgrind.bzl) Ubuntu Noble's
x86-64 or ARM64 Valgrind 3.22.0 and glibc 2.39 packages. It extracts
the ELF launcher, Callgrind, loader and runtime libraries without
installing packages. No system Valgrind, debug packages or network
access are needed at test time. The normal timing configuration does
not use these tools.

Each case starts a new single-threaded worker with fixed relative paths,
a clean environment and a deterministic clock and random seed.
The launcher checks library resolution, masks CPU-specific libc
optimizations and disables Valgrind configuration files and debug
downloads. Compare the same architecture, build flags, toolchain and
event mode. Differences in generated code, CPU features or allocator
behavior can still affect counts.

## Workloads

| Label | Inventory | Work per case |
| --- | --- | --- |
| [`//tests/benchmarks/jetstream3`](jetstream3/README.md) | All 74 JavaScript workloads in the JetStream 3.0 default inventory | One fixed iteration per workload. |
| [`//tests/benchmarks/jetstream3/wasm`](jetstream3/README.md#webassembly) | All 12 JetStream 3.0 Wasm workloads | One complete first iteration including startup, with the JavaScript API backed by Willclimb. |
| [`//tests/benchmarks/sunspider`](sunspider/test.rs) | All 26 scripts in WebKit's SunSpider 1.0 `LIST` | One full script. For the three files without self-checks, check the final formatted date or validation output length. |
| [`//tests/benchmarks/boa`](boa/test.rs) | All 8 V8 v7 groups used in [Boa's interpreter comparison](https://boajs.dev/benchmarks) | One setup, run and teardown per registered benchmark, in order. Crypto and Earley-Boyer each register two. RegExp setup itself runs the workload once. |

The [manifests](pins.MODULE.bazel) pin revisions and file hashes. Bazel fetches the files as data. The host assembles each script in memory and preserves upstream assertions. It reads the V8 v7 runner as an inventory and bypasses its guest-timed loop. The RegExp adapter checks 8,355 calls, including rejected inputs, capture lengths and URL schemes. For Navier-Stokes, the adapter checks the first frame's diagonal density checksum against a scalar solution.

JetStream uses 37 JavaScript shards and 12 Wasm shards. Only the two browser worker cases remain excluded. Each shard writes its own rows. The source-map workload uses the JavaScript consumer from its own pinned inputs. See the [JetStream profile](jetstream3/README.md) for the adapter and the per-case checks.

Combine a single full run's measurements into one table with the following command.

```sh
root=bazel-testlogs/tests/benchmarks
awk 'NR == 1 || FNR > 1' \
  "$root"/boa/boa/test.outputs/metrics.tsv \
  "$root"/sunspider/sunspider/test.outputs/metrics.tsv \
  "$root"/jetstream3/jetstream3/shard_*_of_37/test.outputs/metrics.tsv \
  "$root"/jetstream3/wasm/wasm/shard_*_of_12/test.outputs/metrics.tsv
```

## Output and limits

For Wasm cases, `source_bytes` and `compile` cover the JavaScript driver and glue.
Reading and decompressing pinned binaries happen before measurement.
`execute` includes installing the WebAssembly API, copying assets into the realm,
decoding and validating modules, instantiation, calls across the two interpreters
and all guest checks. Resource columns sum the realm and Wasm store counters.
Fuel charges for logical memory transfers can greatly exceed the number of Wasm
instructions. Use `Ir` for native machine instructions.

Each test writes `metrics.tsv` under `test.outputs`, one row per case. Cases can overlap across suites. Keep the suite ID with each case ID.

- `source_bytes` counts the UTF-8 bytes compiled, including the adapter.
- `compile_ns` measures successful compilation through bytecode verification, excluding file I/O.
- `execute_ns` measures fresh realm creation, first execution and draining ready jobs. It includes guest setup, validation and teardown. The host clock is monotonic. The guest gets a virtual clock starting at midnight UTC on January 1, 2020, and a fresh random seed for each case.
- `fuel` and `live_bytes` count spent fuel and currently reserved realm bytes after draining jobs. Live bytes exclude host overhead and do not measure peak memory.
- `status` and `detail` describe the result. Execution metrics require a successful completion signal, fulfillment of any returned promise and no unhandled rejection. The final host checks and destruction fall outside the measurements.

`PASS` requires the case to run and satisfy its checks. `FAIL` leaves execution metrics blank and fails the Bazel target. Missing or duplicate cases also fail the test. There are no expected failures. `BENCH_CASE` is the only selection filter.

`limits.tsv` lists the engine quotas per attempted case. Every quota is `unlimited`, including fuel and memory. The benchmark host sets no size or concurrency ceilings and leaves the optional Wasm web profile disabled. The interpreter still meters resource use, verifies bytecode and enforces representation bounds. A Bazel timeout, process termination or host allocation failure invalidates the run.
