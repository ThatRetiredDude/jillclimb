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

See the [Boa](../../../tests/benchmarks/boa/boa_cases/lib.rs) and
[SunSpider](../../../tests/benchmarks/sunspider/sunspider_cases/lib.rs) adapters
and JetStream's
[JavaScript](../../../tests/benchmarks/jetstream3/jetstream_cases/) and
[Wasm](../../../tests/benchmarks/jetstream3/wasm/jetstream_wasm_cases/)
inventories. The Inspector pair exercises large inputs. For one action per case,
use `--test_sharding_strategy=forced=N` with the suite's case count.

## Isolate a phase with Divan

Use `:divan` on any suite for warm, single-threaded measurements. To measure
just execution of Boa's Richards workload and print its sample table, run

```sh
bazel test --config=benchmark --test_output=all --test_env=BENCH_CASE=richards \
    --test_arg=execute --test_arg=--sample-count=3 //tests/benchmarks/boa:divan
```

Omit `BENCH_CASE` for a focused selection or pass `'--test_env=BENCH_CASE=*'`
for all cases. Use `--test_arg=--list` to list phases. To list individual case
names too, enable Divan’s terse listing with
`--test_env=NEXTEST=1 --test_arg=--list --test_arg=--format=terse`. Use at most
one shard per selected case in a phase. Each measurement shard must validate at
least one sample.

| Phase                 | Timed work                                                                                                      |
| --------------------- | --------------------------------------------------------------------------------------------------------------- |
| `parse_source`        | Syntax and early errors                                                                                         |
| `compile_verify`      | Parsing through bytecode verification                                                                           |
| `import_cache_verify` | Reading and verifying resident cache records                                                                    |
| `execute`             | Precompiled program in a fresh realm through job drain, including guest `eval`, `Function` and Wasm compilation |
| `parse_json`          | JSON parsing for the `code_mode` suite's JSON inputs                                                            |

Fixture loading, host checks and realm destruction stay untimed. For upstream
scripts, execution includes realm creation, Wasm bridge installation, one poll
of the execution future and any guest setup and assertions in the pinned
program. The `code_mode` suite prepares its realm and synthetic tool bindings
before execution timing starts.

## Repeat a run in a known order

Use the same plan target for fixed runs and Divan. Run the
[`code_mode` smoke plan](../../../tests/benchmarks/code_mode/BUILD.bazel) on its
own to see the JSON Bazel generated. Then preview both engines.

```sh
t=//tests/benchmarks/code_mode
plan=${t}:smoke
bazel run "$plan"
bazel test --config=benchmark --run_under="$plan" --test_output=all \
    --test_sharding_strategy=disabled --test_env=BENCH_DRY_RUN=1 "$t" "${t}:v8"
```

Expect six steps, starting with `empty` and ending with `rows-0`. Each fixed
preview writes `plan.tsv` and `order.txt` without running guests or producing
scores. Replace the dry-run flag with `--runs_per_test=3` for three fresh
passes. For Divan, list the schedule first, then take three samples per row.

```sh
bazel test --config=benchmark --run_under="$plan" --test_output=all \
    --test_env=NEXTEST=1 --test_arg=--list --test_arg=--format=terse "${t}:divan"
bazel test --config=benchmark --run_under="$plan" --test_output=all \
    --test_arg=--sample-count=3 --test_arg=execute "${t}:divan"
```

Divan measures one iteration per sample. Check the printed counts if you also
set time bounds. Within each phase and shard, Divan follows the plan. Omit the
plan to use Divan's own sort options.

For a one-off sequence, use
`--run_under=//tests/benchmarks/benchmark_plan:selection` with
`--test_env=BENCH_CASE=id1,id2`. For a sequence you'll repeat, declare a target
in the suite's BUILD file.

```starlark
load("//tests/benchmarks/benchmark_plan:plan.bzl", "benchmark_plan")

benchmark_plan(
    name = "compare",
    cases = ["rows-100", "status"],
    order = "shuffle",
    seed = 42,
)
```

Use `inventory` for suite order, `reverse` for last entry first, or `selection`
to follow the case list. For `shuffle`, supply a u64 seed. Subsets keep their
relative order. Omit `cases` to use `BENCH_CASE` or suite defaults. Use
`cases = ["*"]` to select all.

To compare revisions A and B, select one case on both with the same command.

```sh
bazel test --config=benchmark --test_sharding_strategy=disabled \
    --test_env=BENCH_CASE=richards //tests/benchmarks/boa
```

Run it serially in A, B, B, A order. On Linux, choose an allowed CPU N and add
`--run_under='taskset -c N'` to each command. When using a plan, put its label
first with `--run_under="$plan taskset -c N"`. Save each invocation's outputs
and commit ID before the next run. Bazel can schedule shards and repeated
actions in any order. Older revisions may ignore `BENCH_DRY_RUN` and run the
guests.

## Add or update a case

Fixed runs, Divan and Callgrind share the suite's `:inputs` target. Build it to
check assembly without running guests. If a refactor should preserve the
workload, compare generated sources, assets and case order across revisions.

For JetStream, add a case to the
[JS](../../../tests/benchmarks/jetstream3/jetstream_cases/BUILD.bazel) or
[Wasm](../../../tests/benchmarks/jetstream3/wasm/jetstream_wasm_cases/BUILD.bazel)
suite. Its name is the reported ID. Its position determines its shard. Use
labels for pinned files in load order. Put any local guest checks in a directory
named for the case. To see the files that go into Richards, run

```sh
t=//tests/benchmarks/jetstream3/jetstream_cases:richards
bazel aquery "mnemonic(AssembleBenchmarkCase, $t)"
```

Boa and SunSpider take IDs and order from upstream. Only cases with local files
need a directory. Require any local check in the adapter and update the expected
count when adding a case.

For the [`code_mode` suite](../../../tests/benchmarks/code_mode/cases/lib.rs),
follow [`settled`](../../../tests/benchmarks/code_mode/cases/modules/settled/)
to group a program template, input recipe and expected outputs. Preserve
existing ordinals in `pins.tsv` and update the corpus totals.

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

Each validated JavaScript program contributes `compile` and `execute` rows to
`callgrind.tsv`. Each `code_mode` JSON load adds one `execute` row. The timing
fields in `metrics.tsv` stay blank. Compare `Ir` on the same architecture,
toolchain and event mode. Guest fuel includes logical work such as memory
transfers. Only `Ir` counts native instructions. Check wall time before claiming
a speedup.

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
