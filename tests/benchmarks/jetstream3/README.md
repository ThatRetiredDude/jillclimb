# JetStream 3.0 workloads

This test measures fixed amounts of work from the [JetStream 3.0
release](https://github.com/WebKit/JetStream/tree/06785cf861ac44855f168cbbe829278c2802e6de).
It reports per-case timings and resource use. See the [benchmark
guide](../README.md) for output columns and repeated runs. Bazel splits
the JavaScript test into 37 shards of two workloads and the Wasm test into 12 shards of one.

```sh
bazel test --config=benchmark //tests/benchmarks/jetstream3
find -L bazel-testlogs/tests/benchmarks/jetstream3 -name metrics.tsv
```

For a short run that includes a large input, select the two Inspector cases.

```sh
bazel test --config=benchmark \
  --test_env=BENCH_CASE=json-parse-inspector,json-stringify-inspector \
  //tests/benchmarks/jetstream3
```

## Coverage

The [upstream driver](https://github.com/WebKit/JetStream/blob/06785cf861ac44855f168cbbe829278c2802e6de/JetStreamDriver.js#L1885)
tags 77 workloads as default. Expanding the grouped SunSpider score into
its 12 constituent workloads gives 88. [The inventory](cases.tsv) covers
all 74 single-agent JavaScript workloads. Each must run and pass its checks
with all optional quotas disabled. The [Wasm inventory](wasm/test.rs) adds
12 workloads. Only `bomb-workers` and `segmentation` require browser workers
and remain excluded.

## WebAssembly

```sh
bazel test --config=benchmark //tests/benchmarks/jetstream3/wasm
bazel test --config=callgrind --test_env=BENCH_CASE=j2cl-box2d-wasm //tests/benchmarks/jetstream3/wasm
```

The suite ID is `jetstream3-wasm`. The [test host](../../suites/wasm_js_host/lib.rs)
enables the [WebAssembly API](../../../extensions/wasm) in a fresh jillclimb
realm backed by a willclimb store. Each workload must enter a defined Wasm
function, complete the upstream iteration and pass its checks. A successful
JavaScript-only fallback cannot produce metrics. Neither interpreter has a
fuel or memory quota. See the [measurement boundaries](../README.md#output-and-limits).

Bazel pins each JS bundle, Wasm binary, model and UI asset at the same revision
as the JavaScript suite. Local adapters supply preloaded bytes and expose the
generated ES module exports to the script. The managed workloads use promise
jobs for timers. ONNX runs on one agent. No guest needs a network connection,
a browser or another engine.

| Workload | Work and checks |
| --- | --- |
| `tsf-wasm` | Run 50 programs and check the exit status. |
| `richards-wasm` | Schedule 200,000 tasks through individual JS-to-Wasm calls. Check both upstream counters. |
| `sqlite3-wasm` | Run speedtest1 at size 2 with the Unix VFS and check the exit status. |
| `argon2-wasm` | Hash and verify all nine passwords. |
| `zlib-wasm` | Compress and decompress ten times, checking size and final bytes. |
| `Dart-flute-todomvc-wasm` | Run all 100 frames and check the five reports. |
| `Kotlin-compose-wasm` | Check frame counts for all seven UI workloads. |
| `dotnet-interp-wasm`, `dotnet-aot-wasm` | Await the managed task for the upstream batch and ray trace sizes. It returns no image or checksum. |
| `8bitbench-wasm` | Run 120 ticks and require the upstream frame checksum on the validation tick. |
| `j2cl-box2d-wasm` | Require `runFixedCount(5)` to complete. It exports no result. |
| `transformersjs-bert-wasm` | Run quantized DistilBERT and check both labels and finite confidence scores of at least 0.9. |

## JavaScript work per sample

[The adapter](test.rs) concatenates the listed scripts in order and runs them
in a fresh realm. It normally calls `runIteration(0)` once, including any
inner loops, with preparation and validation where supplied. Execution time
includes initialization, guest checks and jobs. Seeded cases use the
generator from the pinned driver. Where a script calls `performance.now`,
the adapter supplies the test host's deterministic clock. The Rust host
measures elapsed time separately.

- Splay runs its teardown check after all 50 tree updates.
- Navier-Stokes needs 15 frames to reach its upstream checksum.
- Both DoxBee cases must fulfill all 10,000 requests with the expected values.
- The Inspector checks cover the array or string length and selected records.
  The parse case also stringifies the input during setup.
- Both date-format cases check each hash against the UTC result. Upstream
  XORs eight identical results, which can hide an invalid date.
- A* must produce a valid path of length 446, the distance from a
  breadth-first traversal of the input grid. Gaussian blur checks three
  pixels against a scalar convolution with binary32 scratch storage.
- Box2D checks the body count and movement. Three.js checks the particle
  count, one particle's displacement and the draw calls. Both reactive
  proxy cases check the reminder store after rendering.
- Noble must produce the expected Ed25519 signature on each of 20 async
  signing calls. The reference uses the benchmark's fixed private key and
  32-byte message with Python's `cryptography.hazmat.primitives.asymmetric.ed25519`.

These measurements do not yield an [official JetStream
score](https://browserbench.org/JetStream3.0/in-depth.html). The release
combines first, average and slowest iterations across the full suite.

## Large inputs

The [manifest](pins.MODULE.bazel) fetches two uncompressed scripts from
[JetStream 2.2](https://github.com/WebKit/JetStream/tree/332d8ee1e4d5c40d9492c56f6865e64a9525ee9f).
Each is byte-identical to its inflated JetStream 3.0 asset. This avoids
running the upstream decompressor or granting guest file access.

| JetStream 3.0 asset | SHA-256 of compressed bytes | Inflated bytes |
| --- | --- | ---: |
| `SeaMonster/inspector-json-payload.js.z` | `1732d22ea0b5e3f1d02739b84454fb9a6382aa59d471f2a7e516929dfac46e4a` | 7,336,062 |
| `RexBench/FlightPlanner/waypoints.js.z` | `0a8666ba24e8a33665f976eaa3d047b817f8e4cdc898747ac810098d61caff07` | 12,210,905 |

To verify the inputs, check each compressed digest against this table,
inflate the file with zlib and compare the resulting SHA-256 with the
corresponding `.js` pin in `benchmark_jetstream3_assets`.

## Preloaded JavaScript

The [asset loader](asset_loader/lib.rs) embeds the pinned inputs in the
script. The compile metrics include those string literals. The guest decodes
Babylon.js scene files from hexadecimal. One-shot timers and animation
callbacks in the scene and startup cases run as promise jobs. An assertion
failure in the startup code throws.

The Web Tooling and TypeScript cases call the same functions as
`runIteration` and check the values it discards. For both Babylon parsers,
the adapter also captures and checks the number of top-level statements.
`source-map-wtb` needs a WebAssembly parser in the release bundle. It
uses the JavaScript 0.5.7 consumer from the pinned source map instead.
The metrics mark that substitution. The test checks the round-trip mappings.

The TypeScript fixture supplies its own globals and file table. It compiles
the DOM and Web Worker declarations together, omits Node's `process`
declaration and imports `immerClass` from a table keyed by `immerclass`.
The adapter expects 54 compiler diagnostics and checks a hash of all messages
and source positions. The fixture sets `noEmit`, so it must produce no files.
Compiling the 118 fixture files separately with TypeScript 5.9.3 reproduced
the diagnostic count and hash (`4207165174`) from the bundled 5.9.2 compiler.

WSL loads all 148 compiler and test scripts in driver order. Each sample
builds the WSL standard library and runs all 285 tests.
