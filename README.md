# Jillclimb

Jillclimb is an in-process ECMAScript interpreter for 64-bit hosts. The
[`jillclimb_interpreter`](jillclimb/lib.rs) crate uses only `core` and first-party
dependencies. Language and internationalization support are incomplete.

## Run JavaScript and benchmarks

After setting up the toolchain below, run the [shell](bin/README.md) or the
[benchmark suites](tests/benchmarks/README.md) from the checkout root.

```sh
bazel run -c opt //bin -- -e '6 * 7'
bazel run -c opt //bin -- --bounded --fuel 100000 script.js
bazel run -c opt //bin -- --repl
bazel test --config=benchmark //tests/benchmarks:all_suites
bazel test --config=callgrind //tests/benchmarks:all_suites
```

The shell starts with unlimited quotas for trusted input. Use `--bounded`
for the finite host preset and `--help` for individual overrides. The
pinned benchmarks use unlimited quotas and save per-case results under
`bazel-testlogs/tests/benchmarks/`. On Linux, the [Callgrind
configuration](tests/benchmarks/README.md#count-instructions-on-linux)
records machine instructions and call graphs for compilation and execution.

## Run the Rust examples

With mise installed, run these commands from the checkout root.

```sh
mise trust
mise install --locked
export PATH="$(dirname "$(mise which bazel)"):$PATH"
unset TMPDIR
bazel build //jillclimb
bazel test --nocache_test_results \
  //tests/suites/host:example //tests/suites/host:functions \
  //tests/suites/module_graph:graph_test //tests/suites/module_jobs:module_jobs_test \
  //tests/suites/cache:cache_test //tests/suites/extension/integration:extension_api_test \
  //tests/suites/bytecode:bytecode_test //tests/suites/threads:threads_test \
  //tests/suites/shared_store:shared_store_test //tests/suites/shared_effect:shared_effect_test \
  //tests/suites/shared_wait:shared_dispatch_test //tests/suites/shared_wait:shared_suspend_test \
  //tests/suites/snapshot_examples:round_trip //tests/suites/snapshot_examples:rebind \
  //tests/suites/snapshot_history/realms:realm_history_test
```

## Compile once, run in separate realms

Both `compile` and `Realm::execute` are async. Compilation returns owned,
immutable, verified bytecode. Execution borrows it without reparsing. In
[this example](tests/suites/host/example.rs), the second realm has no fuel.

```rust
let policy = Policy::default();
let source = String::from("1 + 2 * 3;");
let program = run(compile(&Local, &source, CompileOptions::default(), &policy)).unwrap();
drop(source);
let first = Realm::new(&Local, &policy);
let mut restricted = Policy::permissive();
restricted.set(Resource::Fuel, Limit::Finite(0));
let second = Realm::new(&Local, &restricted);
assert_eq!(run(first.execute(&program)).unwrap(), Value::Number(7.0));
assert!(matches!(
    run(second.execute(&program)),
    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
));
```

The [test host](tests/conformance/host/lib.rs) and the shell share a
[storage implementation](bin/local_storage/lib.rs). `Local` enables guest
string compilation and never cancels. Its `run` helper panics
on suspension. For an async host, pin and poll futures with an executor that
handles wakeups. Handle guest exceptions separately from interpreter faults.

## Embedder responsibilities

- **Storage and isolation.** Implement `ParseHost` and `LowerHost` for
  compilation and [`Runtime`](jillclimb/runtime/vm/lib.rs) for execution. Provide
  fallible, purpose-specific buffers with stable, exclusive views of exactly
  the requested length. Keep program storage immutable. Interpreter and host
  futures are `Send`. An executor can [poll a suspended operation on another
  thread](tests/suites/threads/test.rs). The operation retains exclusive use
  of the realm. Re-entry returns `Busy`. Keep guest handles in their
  originating realm.
- **Authority and scheduling.** Clock, randomness and guest string compilation
  require host opt-in. Grant only the [extensions](tests/suites/extension/integration/test.rs)
  the guest may use. Drive [promise jobs](tests/suites/host/functions.rs)
  with `Realm::run_next_job`. Signal cancellation through `Host::cancelled`
  and wake pending operations. Interruption can retire the realm.
- **Modules.** Supply a registry of compiled modules and a loader to
  [`Realm::execute_module`](tests/suites/module_graph/test.rs). For an async
  graph, advance jobs and check the returned promise with `Realm::promise_result`.
  It can still be pending when the job queue is empty. To service
  [dynamic imports](tests/suites/module_jobs/test.rs), enable
  `Host::allow_dynamic_import`. On each turn, try `Realm::run_next_module_job`.
  If it returns `Ok(false)`, call `Realm::run_next_job`.
  `ModuleLoader::resolve_dynamic` must authorize each load, even for
  repeated requests or after restore. Keep referrer IDs local to the running
  instance and registry. Matching source text cannot supply a missing
  referrer for legacy code.
- **Sharing.** Agents are isolated by default. [Bind a shared buffer](tests/suites/shared_store/test.rs)
  with `Realm::bind_shared` or [authorize attachment during a host call](tests/suites/shared_effect/test.rs).
  Attachment replaces the local bytes and preserves aliases. Never redirect a
  granted key to another block. Cancellation cannot undo a committed atomic
  write. [Join a wait queue](tests/suites/shared_wait/dispatch.rs) to share
  notifications. Synchronous waits require
  [host permission and scheduling](tests/suites/shared_wait/suspend.rs).
  Bound blocks and pending external waits prevent snapshots.
- **Budgets.** Start with `Policy::bounded()` (the library default) for
  untrusted inputs. Set each [resource](jillclimb/runtime/policy/lib.rs) to `Limit::Finite(n)` or
  `Limit::Unlimited`. Zero permits no usage. Guest code cannot catch
  exhaustion. Top-level compilation and cache import each get a fresh budget.
  A realm keeps its spent fuel across calls, suspension and restore.
  Read cumulative charges and live reservations with `Realm::used` while
  the realm is idle. Source offsets fit in 32 bits. Parsing also charges
  work for each input byte.
  `Policy::permissive()` disables all optional quotas. Use it only for
  trusted code, which can then run forever or exhaust process resources.
  Verification, cancellation and capability checks still apply.
- **Caches.** [Export and import](tests/suites/cache/cache_test.rs) use typed
  records. Import checks the exact source, options and script or module goal.
  It upgrades supported older records and verifies every program under the
  caller's import budget. Authenticate cache entries. Structural verification
  cannot prove that the instructions implement the source.
  For [hand-built bytecode](tests/suites/bytecode/bytecode_test.rs), resolve
  forward patches within the issuing `Builder::writer` callback. Finishing
  the builder still verifies the entire image.
- **Snapshots.** [Snapshot between evaluations](tests/suites/snapshot_examples/round_trip.rs)
  using a [host-selected encoding](tests/suites/snapshot_examples/lib.rs).
  Snapshots can preserve live module namespaces and pending jobs.
  Discard partial output. Keep the checkpoint separate from the guest stream.
  Authenticate the pair outside Jillclimb and prevent rollback. Restore
  into a fresh realm under the tighter of saved and current limits. Host
  functions start unbound. [Rebind by trusted identity](tests/suites/snapshot_examples/rebind.rs)
  with `Realm::bind_function` only if every alias may use the service.
  For [historical upgrades](tests/suites/snapshot_history/realms/test.rs),
  authenticate the writer revision and storage widths along with the pair.
  Current readers accept both flat strings and shared substrings, and
  both compact and indexed BigInt tables. Older readers may reject the
  new substring and indexed-table records.
  Replay of initialized heaps from older writers is incomplete.

## Limits

Bound host allocation overhead, encoded input and codec work separately.
Use the Bazel toolchain to enforce the core-only boundary and
`-Funsafe_code`. Standalone Rust compilation does not inherit these checks.
Measure native stack use with your actual host, executor, compiler and
target, including polling, cancellation and drop. Inline host errors can
push individual interpreter frames above the 8 KiB lint threshold. The
lint cannot bound an entire call chain.

Module loading, async state and locale coverage have gaps. A successful
default conformance run allows [known failures](tests/conformance/known_failures.bzl)
and establishes neither full conformance nor security. Conformance workers
use unlimited execution fuel and keep the other quotas. Use
`bazel test -c opt //tests/conformance:all_suites` for long-running cases.
Bazel still enforces a timeout on each shard. See
[AGENTS.md](AGENTS.md) for interpreter and testing requirements.
