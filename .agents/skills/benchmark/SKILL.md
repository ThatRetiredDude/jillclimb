---
name: benchmark
description: Measure jillclimb and willclimb performance, profile JavaScript and WebAssembly workloads with Callgrind, or refresh pinned benchmark inputs.
---

## Choose a workload

These suites measure fixed work per case. They do not compute official browser
scores. Full runs can take hours and tens of GiB, or days under Callgrind.
[Benchmark hosts](../../../AGENTS.md#testing) have no guest quotas or request
deadline. Use trusted inputs and external process supervision.

From the checkout root, use the [optimized configurations](../../../.bazelrc)
for uncached samples and one local test at a time. Adjust `--test_timeout` for
slow machines. Run `//tests/benchmarks:all_suites` for the full set or select
exact, comma-separated `BENCH_CASE` IDs within one suite.

```sh
bazel test --config=benchmark --runs_per_test=5 \
    --test_env=BENCH_CASE=richards,deltablue //tests/benchmarks/boa
find -L bazel-testlogs/tests/benchmarks/boa -name metrics.tsv
```

See the [Boa](../../../tests/benchmarks/boa/test.rs) and
[SunSpider](../../../tests/benchmarks/sunspider/test.rs) adapters and
JetStream's [JavaScript](../../../tests/benchmarks/jetstream3/cases.tsv) and
[Wasm](../../../tests/benchmarks/jetstream3/wasm/test.rs) inventories. The
Inspector pair exercises large inputs. For one action per case, use
`--test_sharding_strategy=forced=N` with the suite's case count.

## Compare revisions

Alternate optimized builds on the same idle machine. Save each run's
`test.outputs` directories before repeating a target or switching
configurations. Keep the revision, toolchain, flags, `limits.tsv` and individual
samples together. Merge only files from the same invocation, taking the header
once.

- Compare per-case medians in `metrics.tsv`, keyed by `suite` and `case`.
  Inspect outliers and `detail` for adapter changes. Bazel duration includes
  setup and failures. Require a `PASS` for every selected case. `FILTERED` rows
  represent unselected cases. A failed or interrupted run is incomplete.
- [The runner](../../../tests/benchmarks/lib.rs) separates `compile_ns` through
  JS verification from `execute_ns` through the last ready job. Wasm compilation
  and instantiation happen during execution. Add both phases for cold runs.
  `live_bytes` reports outstanding reservations after the jobs drain. It
  excludes host overhead and can be well below peak memory.

## Profile on x86-64 or ARM64 Linux

Bazel supplies
[Callgrind and its loader](../../../tests/benchmarks/callgrind/valgrind.bzl).
The [control](../../../tests/benchmarks/test.rs) checks repeatable instruction
counts (`Ir`) for each phase and rejects invalid samples.

```sh
bazel test --config=callgrind //tests/benchmarks:runner_test
bazel test --config=callgrind --test_env=BENCH_CASE=j2cl-box2d-wasm \
    //tests/benchmarks/jetstream3/wasm
```

Each validated case contributes `compile` and `execute` rows to `callgrind.tsv`.
The timing fields in `metrics.tsv` stay blank. Compare `Ir` on the same
architecture, toolchain and event mode. Guest fuel includes logical work such as
memory transfers. Only `Ir` counts native instructions. Check wall time before
claiming a speedup.

For [cache and branch simulation](../../../tests/benchmarks/callgrind/lib.rs)
use `--config=callgrind-cache`. Cache state carries across phases and misses
depend on address layout. Inspect `profiles/<case>.<phase>.out` with a
separately installed KCachegrind or
`callgrind_annotate --threshold=100 --auto=no`. Use the program total. Adding
inclusive caller costs counts work twice.

## Refresh JetStream

Keep the [JS and Wasm manifests](../../../tests/benchmarks/pins.MODULE.bazel) on
the same upstream release. Two
[JS assets](../../../tests/benchmarks/jetstream3/pins.MODULE.bazel) come from an
older release. Check each current `.js.z` SHA-256, inflate with zlib and verify
the length and SHA-256 against the uncompressed pin before keeping that
substitution. Check the default driver inventory against both suites and review
the per-case assertions when the workload changes.
