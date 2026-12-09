# Interpreter benchmarks

These Bazel tests run fixed amounts of JavaScript on the [deterministic test host](../conformance/embedder/services/lib.rs). They report Jillclimb's time and resource use per workload. They do not calculate official browser scores or compare against another engine.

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

## Workloads

| Label | Inventory | Work per case |
| --- | --- | --- |
| [`//tests/benchmarks/jetstream3`](jetstream3/README.md) | All 74 JavaScript workloads in the JetStream 3.0 default inventory | One fixed iteration per workload. Excludes 12 WebAssembly workloads and two browser workers. |
| [`//tests/benchmarks/sunspider`](sunspider/test.rs) | All 26 scripts in WebKit's SunSpider 1.0 `LIST` | One full script. For the three files without self-checks, check the final formatted date or validation output length. |
| [`//tests/benchmarks/boa`](boa/test.rs) | All 8 V8 v7 groups used in [Boa's interpreter comparison](https://boajs.dev/benchmarks) | One setup, run and teardown per registered benchmark, in order. Crypto and Earley-Boyer each register two. RegExp setup itself runs the workload once. |

The [manifests](pins.MODULE.bazel) pin revisions and file hashes. Bazel fetches the files as data. The host assembles each script in memory and preserves upstream assertions. It reads the V8 v7 runner as an inventory and bypasses its guest-timed loop. The RegExp adapter checks 8,355 calls, including rejected inputs, capture lengths and URL schemes. For Navier-Stokes, the adapter checks the first frame's diagonal density checksum against a scalar solution.

JetStream runs in 37 shards. Each shard writes its own rows. The source-map workload uses the JavaScript consumer from its own pinned inputs. See the [JetStream profile](jetstream3/README.md) for the adapter and the per-case checks.

Combine a single full run's measurements into one table with the following command.

```sh
root=bazel-testlogs/tests/benchmarks
awk 'NR == 1 || FNR > 1' \
  "$root"/boa/boa/test.outputs/metrics.tsv \
  "$root"/sunspider/sunspider/test.outputs/metrics.tsv \
  "$root"/jetstream3/jetstream3/shard_*/test.outputs/metrics.tsv
```

## Output and limits

Each test writes `metrics.tsv` under `test.outputs`, one row per case. Cases can overlap across suites. Keep the suite ID with each case ID.

- `source_bytes` counts the UTF-8 bytes compiled, including the adapter.
- `compile_ns` measures successful compilation through bytecode verification, excluding file I/O.
- `execute_ns` measures fresh realm creation, first execution and draining ready jobs. It includes guest setup, validation and teardown. The host clock is monotonic. The guest gets a virtual clock starting at midnight UTC on January 1, 2020, and a fresh random seed for each case.
- `fuel` and `live_bytes` count spent fuel and currently reserved realm bytes after draining jobs. Live bytes exclude host overhead and do not measure peak memory.
- `status` and `detail` describe the result. Execution metrics require a successful completion signal, fulfillment of any returned promise and no unhandled rejection. The final host checks and destruction fall outside the measurements.

`PASS` requires the case to run and satisfy its checks. `FAIL` leaves execution metrics blank and fails the Bazel target. Missing or duplicate cases also fail the test. There are no expected failures. `BENCH_CASE` is the only selection filter.

`limits.tsv` lists the effective quotas per attempted case. Every quota is `unlimited`, including fuel and memory. The interpreter still meters resource use, verifies bytecode and enforces representation bounds. A Bazel timeout, process termination or host allocation failure invalidates the run.
