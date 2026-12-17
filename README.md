# jillclimb

jillclimb is an in-process ECMAScript interpreter for 64-bit hosts. The
[`jillclimb`](jillclimb/lib.rs) crate uses only `core` and first-party
dependencies. Language and internationalization support are incomplete.
[willclimb](#willclimb) provides a separate WebAssembly interpreter.

## Run JavaScript and benchmarks

After setting up the toolchain below, run the [shell](bin/README.md) or the
[benchmark suites](tests/benchmarks/README.md) from the checkout root.
In the [browser demo](bin/README.md#time-travel-repl), inspect variables,
rewind to a checkpoint and run new code to fork the timeline.

```sh
bazel run -c opt //bin -- -e '6 * 7'
bazel run -c opt //bin -- --bounded --fuel 100000 script.js
bazel run -c opt //bin -- --repl
bazel test --config=benchmark //tests/benchmarks:all_suites
bazel test --config=callgrind //tests/benchmarks:all_suites
```

The shell starts with unlimited quotas for trusted input. Use `--bounded`
for the finite host preset and `--help` for individual overrides. The
pinned benchmarks include all 74 JavaScript and 12 WebAssembly workloads
in the single-agent JetStream 3 inventory. They use unlimited quotas and save per-case results under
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
  //tests/suites/snapshot_examples:round_trip //tests/suites/snapshot_examples:rebind
```

### Inspect the interpreter crates with Cargo

Bazel can export two disposable workspaces from the same interpreter
inventory. `//:cargo_workspace` includes the Rust sources, generated tables
and local dependencies. Its packages inherit `publish = false`. The separate
`//:cargo_placeholders` target exports only dependency-free reservation stubs.
Neither target publishes anything.

```sh
bazel build //:cargo_workspace //:cargo_placeholders
workspace=$(mktemp -d)
cp -R bazel-bin/cargo_workspace/. "$workspace/"
bazel run @rules_rust//tools/upstream_wrapper:cargo -- \
  tree --offline --manifest-path "$workspace/Cargo.toml" -p jillclimb --depth 1
```

Use a fresh copy so Cargo can write its lockfile and build outputs without
changing Bazel's output tree. Bazel enforces the restricted interpreter
sysroot; the Cargo exports do not.

* `bazel test //:cargo_workspace_test` checks the source workspace offline
  and compares the placeholder names and contents with the source inventory.
* `bazel test //:cargo_publish_test` runs `cargo publish --workspace --dry-run`
  on both exports and checks that Cargo verified every crate. This slower,
  manual test uses Git to create a local registry. It enables that registry
  only in a temporary copy of the source workspace. It never contacts crates.io.

## willclimb

[`//willclimb`](willclimb/lib.rs) is a standalone WebAssembly Core 3.0
interpreter. It uses the same restricted Rust toolchain and host credit
pump as jillclimb. With the tools above installed, run

```sh
bazel build //willclimb
bazel test -c opt --nocache_test_results //tests/conformance/wasm:core
bazel test //tests/suites/willclimb:all //tests/suites/wasm_cache:all \
  //tests/suites/wasm_snapshot:all //tests/suites/wasm_module:all
```

The [strict runner](tests/conformance/wasm/core.rs) runs all 260 scripts
and 62,804 assertions in the [pinned core suite](https://github.com/WebAssembly/spec/tree/9b21aa82d4c0505884771e33b4dfa37405b63e88/test/core),
both fresh and through the module cache. The cached run restores each
store halfway through the script and again at the end. A test-only WAT
parser checks 1,284 malformed text assertions. willclimb decodes, validates and
executes the binaries. The runner permits no skipped or expected failures.
Proposal suites, JS bindings, WASI and the component model are outside this
target.

### Embed a Wasm module

See [one module in two stores](tests/suites/willclimb/example.rs) and the
[test host](tests/suites/wasm_host/lib.rs). The public crate is
`willclimb`.

* Implement `Storage` for exclusive, stable, fallible in-memory buffers.
  Only `reserve` may allocate. The host accounts for allocator overhead.
  Supply per-parse work and storage bounds in `Limits`. Its default
  permits every representable size. The JS extension also asks the store
  for fuel and scratch space during parsing, including validation-only
  requests. Standalone parsing needs no store credit. A `Module` owns
  its original binary and validated section and branch indices. The engine
  interprets the binary through its typed view. Each store borrows the code.
* Optionally return `EmbeddingLimits` from `Storage::limits` to bound
  module structure, memory pages and table elements. The receiving host
  controls admission of cached or shared modules and restored stores.
  Initial allocation and growth respect that host's live size limits.
  The [JS extension](extensions/wasm/lib.rs) supplies `WEB_LIMITS` for
  hosts implementing the [web JS API](https://webassembly.github.io/spec/js-api/index.html#limits).
  Core validation and the module's declared maxima always apply.
* Implement `Host` for asynchronous imports and credit requests. Resolve
  each import to an explicitly granted host key or an export in the same
  store. Handles and external reference IDs must stay with their store.
  A store retains instances, objects and exceptions until dropped.
  If a new instance exceeds the instance count or its initial memory or
  table size cannot fit in a host byte count, the store rejects it before
  registration. Existing instances remain callable and can be saved.
* Instantiation and invocation take exclusive access to the store.
  Resume the same future after granting fuel or live storage. A trap ends
  the call and preserves completed writes. Dropping an unfinished operation
  can retire the store. Bound direct imports in `Host::call`. For stepped
  execution, `Host::allow_callback` can refuse nested callbacks.
* Wasm shared memories and integer atomics work within one agent. Stores
  cannot share linear memory across agents. Blocking waits trap. In stepped
  execution, resume `Step::Notify` with the number of waiters woken. The
  [JavaScript extension](tests/suites/wasm_js/shared.js) wakes local
  `Atomics.waitAsync` waiters, including those registered before growth.
* [Cache import](willclimb/cache/lib.rs) checks the version, exact binary
  and section counts. Counts guide reservations. Validation derives
  executable metadata anew. The host chooses the encoding.
* [Snapshot an idle store](tests/suites/wasm_snapshot/test.rs) with an
  in-memory codec. Authenticate the stream and checkpoint together and
  guard against rollback. Each distinct module contributes its binary once.
  Supply validated modules in allocation order, reusing the same module
  for all its instances, and reauthorize host functions on restore.
  Budget for temporary name validation under both saved and receiving
  memory limits. Allow up to 21 machine words above the saved live bytes
  per distinct host import slot, counting each image once. Restore
  preserves aliases, spent fuel and storage capacity. It checks the tighter
  policy and does not repeat initializers or start functions.
  Store and bridge snapshots use `willclimb::SnapshotError`. Only those
  operations and their codecs can report `Version` or `Identity`. A
  `Runtime(error)` retains the original `willclimb::Error`, including
  cancellation, host denial and quota failures.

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
let mut task = std::pin::pin!(second.execute(&program));
let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
assert!(task.as_mut().poll(&mut cx).is_pending());
```

The [test host](tests/conformance/host/lib.rs) and the shell share a
[storage implementation](bin/local_storage/lib.rs). `Local` enables guest
string compilation and never cancels. Its `run` helper panics
on suspension. For an async host, pin and poll futures with an executor that
handles wakeups. Handle guest exceptions separately from interpreter faults.

## Schedule an interpreter task

Every realm treats finite `Fuel` and `MemoryBytes` as initial credit.
CPU fuel counts cumulative guest work. Storage counts live bytes, including
both buffers during growth. Freeing a buffer returns its bytes. Starting
with zero fuel parks the task before it enters guest code.

Use one [`FuelPump`](lib/runtime/fuel_pump/lib.rs) per independently
scheduled instance. Supply a `FuelLock` for its inline state and delegate
`Host::refill` to `self.pump.refill(request)`. After polling the interpreter
to `Pending`, the scheduler can fund the next step.

```rust
if let Some(ticket) = host.pump.request() {
    let request = ticket.request();
    ticket.grant(request.minimum)?;
}
```

Choose the grant by `request.resource`. Larger grants amortize wakeups.
Partial grants keep the task asleep until it has enough credit. Each grant
invalidates the old ticket. Withhold credit to leave the future parked
indefinitely. The default `Host::refill` never supplies credit. Other host
operations can also return `Pending` without requesting credit.

Resume the **same future**. It retains the instruction, temporary storage,
realm lease and completed host effects. To stop, drop the future or set
`Host::cancelled` and call `pump.wake()`. Dropping an unfinished operation
can retire the realm and cannot undo external effects.
See the [cross-thread execution tests](tests/suites/threads/test.rs).

Scheduling is cooperative. Synchronous helpers can run past their credit
until the next suspension point. Fuel does not set a wall-clock deadline.
Allocation waits for the full reservation before calling the host. An
impossible size, invalid buffer or physical allocation failure can still
return a fault.

## Snapshot a REPL

After `execute` returns, a guest async function can still be waiting for
a promise. Its locals, promise reactions and ready jobs belong to the realm
and can be saved. A [REPL example](tests/suites/snapshot_examples/round_trip.rs)
saves before resolving a promise in a later turn and again before running
the queued reaction. Neither save advances the guest.

`realm.snapshot(&mut writer)` tries once. To wait for a safe boundary, poll
`realm.wait_snapshot(&mut writer)` alongside the application’s event loop.
It saves on the first poll if possible. Otherwise it registers a waker and
leaves the writer untouched until the realm is ready.

| Blocker | What the host must keep doing |
| --- | --- |
| A top-level operation still holds the lease, including a job waiting on I/O or credit | Poll that operation and supply any required grants. |
| [Native async disposal](tests/suites/async_dispose/script.rs) is suspended | Resolve the awaited work and drive the cleanup jobs. |
| An [external atomic waiter](tests/suites/shared_wait/dispatch.rs) is registered | Deliver its notification or process its timeout. |

The waiter never runs guest code. It can remain pending indefinitely.
A wake requests another readiness check and does not reserve the next turn.
Schedule the waiter before starting more work if the exact boundary matters.
Only one request can wait per realm. Another returns `Busy`. Drop the
future to withdraw it, or publish cancellation and call
`realm.wake_snapshot()`. An export error such as missing escrow or codec
failure is final for that request. Discard partial output.

### Shared buffer escrow

[Shared-buffer snapshots](tests/suites/shared_store/test.rs) reconnect to
live host storage. Peer writes and growth since export remain visible.
The snapshot includes an opaque `SharedToken`, the saved buffer shape and
waiter capacity. It contains no external bytes or host grant. Local buffers
still save their bytes.

1. Before export, retain each block in a host registry. Every alias must
   map to the same stable token through `BufferHost::escrow_shared`.
   Never recycle a token or change which block it identifies.
2. Authenticate the stream and checkpoint together. Scope the receiving
   host's grants to the tenant and this checkpoint. Prepare any resources
   and perform I/O before restore.
3. After validating the stream, links, storage charges and end of input,
   restore calls `BufferHost::authorize_shared` to obtain a local key.
   It checks the reverse token mapping, shape, waiter capacity and live
   grant before publishing the realm. Both registry lookups are bounded,
   synchronous, fallible and deny by default. Token possession grants no
   authority. Rejoin the wait queue explicitly if the new realm needs it.
4. Keep the registry entry available for as long as the checkpoint may
   be reopened. Keep the block alive for all live grants. The host controls
   retention and cleanup, including after a failed export or restore.

## Embedder responsibilities

- **Storage and isolation.** [Compilation](jillclimb/lib.rs) needs `ParseHost`
  and `LowerAccess` with a common error type. A [compiler-only client](tests/suites/lower/publication_test.rs)
  provides storage and cancellation without any execution services. This
  [tested runtime](tests/suites/regexp_builtin/provider.rs) selects separate
  `NodeHost`, `ParseFrameHost`, `PatternHost`, `LowerHost`, `ImageHost` and
  `VerificationHost` providers. A separate [`MatchHost`](tests/suites/regexp/regexp_stack/test.rs)
  supplies scratch when a regular expression runs. Cache import needs only [`CodeHost`](jillclimb/runtime/bytecode/lib.rs).
  Implement [`Runtime`](jillclimb/runtime/vm/lib.rs) for execution. Provide
  fallible, purpose-specific buffers with stable, exclusive views of exactly
  the requested length. Keep program storage immutable. Interpreter and host
  futures are `Send`. An executor can [poll a suspended operation on another
  thread](tests/suites/threads/test.rs). The operation retains exclusive use
  of the realm. Re-entry returns `Busy`. Implement `Lock<T>::with` to
  serialize short updates to the slot. The realm moves state and wakers
  out of the lock before running operations or waking the executor.
- **Object handles.** `install` and `execute_object` issue borrowed
  `ObjectHandle`s. Installing on a parent, rebinding a function, binding
  a shared block, `call_object` and `inspect_object` check the handle's
  owner. Keep raw `Value`s, including arguments, receivers, exceptions and
  promise results, in their originating instance. Slot numbers alone
  cannot distinguish two instances.
- **Additional globals.** [Secondary realms](tests/suites/guest_realm/test.rs)
  share the instance's services, budget, heap and jobs. Select
  [`NoSecondaryRealms`](jillclimb/runtime/realm_permission/lib.rs) through
  `SecondaryRealmHost::secondary_realms` to deny creation and restore.
  Revoking permission leaves existing aliases intact. Use separate
  instances for isolation.
- **Authority and scheduling.** Clock, randomness and guest string compilation
  require host opt-in. Select [`NoStringCompilation`](jillclimb/runtime/compile_permission/lib.rs)
  through `StringCompilationHost::string_compilation` to deny new guest
  code from strings. A [source provider](tests/suites/dynamic/source_client.rs)
  implements only `DynamicHost`. [Bind it independently](tests/suites/dynamic/sources.rs)
  through `SourceAccess::source_provider`. It supplies temporary bytes only
  after admission. Already compiled functions remain usable, even
  [after restore](tests/suites/vm_dynamic/test.rs).
  Grant only the [extensions](tests/suites/extension/integration/test.rs)
  the guest may use. Drive [promise jobs](tests/suites/host/functions.rs)
  with `Realm::run_next_job`. Signal cancellation through `Host::cancelled`
  and wake pending operations. Interruption can retire the realm.
- **Modules.** Supply a registry of compiled modules and a loader to
  [`Realm::execute_module`](tests/suites/module_graph/test.rs). For an async
  graph, advance jobs and check the returned promise with `Realm::promise_result`.
  It can still be pending when the job queue is empty. To service
  [dynamic imports](tests/suites/module_jobs/test.rs), select
  a [permission provider](jillclimb/runtime/import_permission/lib.rs)
  through `ImportHost::imports`. Each realm samples it once at creation or
  restore. Use `NoImports` for denial. On each turn,
  try `Realm::run_next_module_job`.
  If it returns `Ok(false)`, call `Realm::run_next_job`.
  `ModuleLoader::resolve_dynamic` must authorize each load, even for
  repeated requests or after restore. The loader must also grant the same
  dependencies before reuse. Inconsistent grants fail with `InvalidState`
  without replacing live bindings. Keep referrer IDs local to the running
  instance and registry. To share live bindings and evaluation across graphs,
  return a stable [module identity](jillclimb/runtime/module_graph/requests/lib.rs)
  for each resolved module. It must still name the same source and
  dependencies after restore. Distinct modules can have identical source.
  A failed evaluation can leave linked siblings unvisited. Importing
  one later starts its own depth-first walk. A checkpoint retains both
  the shared bindings and the order of pending evaluations.
- **Sharing.** Agents are isolated by default. [Bind a shared buffer](tests/suites/shared_store/test.rs)
  with `Realm::bind_shared` or [authorize attachment during a host call](tests/suites/shared_effect/test.rs).
  Attachment replaces the local bytes and preserves aliases. Never redirect a
  granted key to another block. Cancellation cannot undo a committed atomic
  write. [Join a wait queue](tests/suites/shared_wait/dispatch.rs) to share
  notifications. Synchronous waits require
  [host permission and scheduling](tests/suites/shared_wait/suspend.rs).
  Bound blocks require escrow for snapshots. External wait registrations
  must be delivered or expired first.
- **Budgets.** Start with `Policy::default()` for finite work and live storage
  quotas. Set each [resource](lib/runtime/credit/lib.rs) to `Limit::Finite(n)`
  or `Limit::Unlimited`. Parsing, lowering and verification count work.
  Frames, jobs and modules count live entries. Top-level compilation and
  cache import start fresh budgets. Guest string compilations share the
  realm's work allowance.
  A realm keeps its spent fuel across calls, suspension and restore.
  Read cumulative charges and live reservations with `Realm::used` while
  the realm is idle. Source offsets fit in 32 bits. Parsing also charges
  work for each input byte.
  `Policy::permissive()` disables all optional quotas. Use it only for
  trusted code, which can then run forever or exhaust process resources.
  Verification, cancellation and capability checks still apply.
- **Host limits.** Bound source and JSON when loading them. For generated
  source, `DynamicHost::source_buffer` gets the requested UTF-8 size.
  `ImageHost::bytecode_buffer` gets the program allocation size. To limit
  borrowed programs, check `Program::source_len` and `Program::byte_len`
  before execution. Cache and snapshot codecs control their own encoded
  sizes and must bound any decoding or decompression. Each async service
  can limit concurrency across all realms it serves. Hold any permit
  until completion or cancellation and release it on drop.
  Hosts can also select guest-visible limits with `StackHost::call_limit`,
  `StringCompilationHost::compilation_depth_limit`, `JsonHost::max_json_depth`
  and `BigIntHost::MAX_RESULT_LIMBS`. The compilation limit checks the
  peak number of grammar frames after parsing and before lowering. Keep
  separate work and memory budgets for the parser.
- **Explicit collection.** [`HostResult::CollectGarbage`](jillclimb/runtime/extension/lib.rs)
  compacts storage and releases spare capacity. All published handles stay
  rooted. It does not reclaim arbitrary unreachable objects or cycles.
- **Caches.** [Export and import](tests/suites/cache/cache_test.rs) use typed
  records. Import checks the exact source, options and script or module goal.
  It accepts only the current version and verifies every program under the
  caller's import budget. Authenticate cache entries. Structural verification
  cannot prove that the instructions implement the source.
  For [hand-built bytecode](tests/suites/bytecode/bytecode_test.rs), resolve
  forward patches within the issuing `Builder::writer` callback. Finishing
  the builder still verifies the entire image.
- **Snapshots.** [Snapshot between evaluations](tests/suites/snapshot_examples/round_trip.rs)
  using a [host-selected encoding](bin/snapshot_codec/lib.rs).
  Snapshots can preserve live module namespaces and pending jobs.
  Discard partial output. Keep the checkpoint separate from the guest stream.
  Authenticate the pair outside jillclimb and prevent rollback. Restore
  into a fresh realm under the tighter of saved and current limits. If
  the fuel limit is below the spent amount, restore preserves the count
  and leaves zero credit. Host functions start unbound. Save the trusted
  handle's `id()` alongside the authenticated checkpoint. Recover a new
  handle through `trusted_restored_object` and
  [rebind](tests/suites/snapshot_examples/rebind.rs) only if every alias
  may use the service. Never let a guest choose the slot to authorize.
  Save and restore use the same format version. Other versions are refused.
  Snapshot processing checks cancellation, framing, sizes and links without
  charging execution fuel. Compact BigInt tables with more than 32 entries
  require four temporary bytes per entry to check for duplicate values.
  Indexed tables reuse their buckets for that check.
  If many stored strings collide in the intern
  index, restore checks their exact spellings with temporary memory: 12
  bytes per string record plus 12 bytes per UTF-16 unit in the physical
  span covering the possible duplicates.
  This space counts against the memory limit only during validation.

Cache and snapshot readers accept only their current formats. Any future
migration must be generated from declarations beside the persisted types.
Do not add hand-written conversion tables or depend on a serialization
framework in the interpreter.

## Check for Rust panic paths

On Linux, `bazel build //jillclimb` and builds that depend on the public
interpreter run this validation by default. To run it alone, use
`bazel build //jillclimb:panic_check`. It checks a separate optimized
build for the host with overflow checks enabled and `panic=abort`.
LLD prints a chain of references for each retained panic helper. A
retained check can fail the build even when no guest input can trigger it.

The [link check](build/panic_check/link.sh) keeps the external symbols
emitted by the interpreter libraries and their dependencies. A
[link-only host](build/panic_check/witness.rs) also instantiates the
compiler, VM, module, cache and snapshot APIs. Opaque callbacks let the
optimizer see both suspension and completion. The check never runs the
linked code. Other host types, uninstantiated generics, stack exhaustion
and machine traps are outside its scope.

The only Rust panic exceptions are `panic_const_async_fn_resumed` and
`panic_const_async_fn_resumed_panic` in `core::panicking::panic_const`.
These generated guards handle polling after completion or panic. The
exception can hide an incorrect poll by jillclimb itself. It applies
only to the check and leaves runtime behavior unchanged.

Run `bazel build //build/panic_check:controls` to verify the exceptions
independently. These controls use unwinding to exercise both guards
and require other panic paths to fail the link.

## Limits

Bound host allocation overhead, encoded input and codec work separately.
Use the Bazel toolchain to enforce the core-only boundary and
`-Funsafe_code`. Standalone Rust compilation does not inherit these checks.
Measure native stack use with your actual host, executor, compiler and
target, including polling, cancellation and drop. Inline host errors can
push individual interpreter frames above the 16 KiB frame limit. The
lint cannot bound an entire call chain.

## Run conformance and coverage

To build the JSON used by the [browser demo](bin/README.md#conformance),
run `bazel build //tests/conformance/report:summary`. Bazel runs each
optimized strict shard as a build action and writes the combined report to
`bazel-bin/tests/conformance/report/conformance.json`. It can reuse unchanged
shards across commits. A failed grade appears in the report; incomplete
shards fail the build.

To report on a `bazel test` invocation instead, run

```sh
bazel run //tests/conformance:report
```

The target runs the optimized strict tests with Bazel on your PATH and
writes `conformance.json` in the directory where you ran the command.
Bazel may reuse cached test results. To rerun every shard and choose a
destination, use

```sh
bazel run //tests/conformance:report -- --fresh --output /tmp/conformance.json
```

The report records the run time, each profile's pinned source, strict
grade and raw counts. It includes case IDs, verdicts and review reasons
for misses, and identifies stale baselines and ungraded checks. Test262
staging cases and unfinished proposals have separate totals. Test sources,
raw observations and Bazel events stay out of the site.

The build records the Git revision when available. For `bazel run`, use
`--commit` with a full Git hash to identify the tested revision. A complete
run with failing grades writes the report and exits with status 3. If
results are missing or inconsistent, the command fails and leaves any
previous file intact.

On Linux x86-64, add `--comparisons /tmp/peers.json` after `--` to replay
raw misses, including graded exceptions, staging and proposal misses, in a
separate Bazel test. Keep this per-case file private. The replay uses the
[pinned shells](tests/oracles/engines.MODULE.bazel): Node for V8, Bun
for JavaScriptCore and the standalone SpiderMonkey shell. These are
observations, not grades. For example, a syntax error may be the expected
result. The TC39 parser comparison does not execute the inputs; only
SpiderMonkey also exposes trees for the paired inputs.

The adapters cover Test262, the TC39 parser and selected JerryScript,
mjsunit and ChakraCore cases. Unsupported cases and host limitations
are labeled, not counted as engine failures. The native shells have
host access. Review the pinned inputs before requesting comparisons or
run them in an isolated environment.

Scored JavaScript uses one [host configuration](tests/conformance/host/lib.rs)
and the current language grammar. All runners enable string compilation and
Intl, use standard JSON quoting, and throw RangeError on stack exhaustion.
They share limits of 1,024 active call frames, 8,192 grammar frames for
dynamic compilation, 1,024 nested JSON containers and 2²⁷ 32-bit limbs
per BigInt result. A [shared guest probe](tests/conformance/host/behavior.js)
checks the primary, supplemental and WebAssembly JS hosts.

Keep fixture loading, assertion helpers and required host services explicit.
Do not patch built-ins or change language behavior to satisfy a suite.
When expectations conflict, prefer Test262, then JavaScriptCore, then
the other suites. Within Test262, prefer tests outside `staging/`.
Ask for a decision on ties. Record the losing expectation and the reason
alongside the observed result.

For a sloppy block function named `arguments`, jillclimb follows
[Test262's upstream correction](https://github.com/tc39/test262/pull/5112).
The declaration replaces the implicit binding and preserves an explicit
parameter of the same name. When the pin includes that correction, remove the
[exception](tests/conformance/test262_exceptions.tsv), [merged commit](tests/conformance/BUILD.bazel)
and [independent check](tests/conformance/test262.rs).

Workers use `Policy::permissive()` for fuel and storage. Run them with
external process supervision. Bazel sets a timeout on each shard. The
[Core](tests/conformance/wasm/core.rs) and [JavaScript API](tests/conformance/wasm_js/api.rs)
runners also set WebAssembly limits. Use [integration tests](tests/suites)
to exercise finite credit, cancellation and host failures.

The compatibility target is published standards and finished (Stage 4) proposals.
Test262 executes its entire [pinned inventory](tests/conformance/BUILD.bazel).
The required score excludes every variant under `staging/` and every
variant tagged for an unfinished TC39 proposal. [Test262 staging](https://github.com/tc39/test262/blob/b0f0d0972a66d8d35665c16edba725889faef15b/CONTRIBUTING.md#staging)
has fewer test review and style requirements and can cover standardized
features. Reports count a staging variant tagged for an unfinished proposal
only in the staging totals.

The [runner](tests/conformance/test262.rs) retains each variant's verdict
in `results.tsv`, including `PROPOSAL_PASS` and `PROPOSAL_FAIL`. Each shard
checks the full inventory and the entire proposal subset by count and ID
digest. Staging cases still undergo the same baseline and exception checks.
An interrupted run fails regardless of the score group.

Review [TC39's proposal registries](https://github.com/tc39/proposals/tree/442c38c9d02aafadd1e2cb43416c777427adf121)
when refreshing Test262. Remove a feature from the proposal subset at
Stage 4 and update the subset digest and baseline together. Text imports, iterator
join, Intl locale info, era and month codes, and number format v3 already
qualify despite their labels in the pinned feature list. Other profiles
keep their full inventories. Engine-specific tests do not consistently
declare proposals and may exercise nonstandard behavior.

Supplemental cases that require a particular engine's diagnostic text
still run. The [profile declarations](tests/conformance/additional/README.md#inventory)
list their exact IDs in `implementation_details`. Neither matching nor
differing text counts toward the pass rate, required misses, strict
grade or peer replay. See `IMPLEMENTATION_DETAIL` in `results.tsv` for
the original comparison. An incomplete run still fails. Separate
[integration tests](tests/suites/error_conditions) check exception types,
timing and side effects without comparing the wording.

Keep the [Unicode data](build/generators/ucd/ucd.MODULE.bazel) aligned with
the pinned Test262 property and casing tests. Unicode 17 supplies the
normalization, segmentation and collation inventories. Review their counts
and digests together when changing versions. The [time-zone tables](jillclimb/runtime/builtins/time_zone/iana.MODULE.bazel)
use 2026f transitions and the 2026b backward links to preserve the aliases
required by Test262.

Ordinary mode checks each required result against the
[expected failures](tests/conformance/known_failures.bzl) and the
[additional profiles](tests/conformance/additional). Strict mode also
fails on known bugs (`XFAIL`). To rerun both modes without cached results, use

```sh
bazel test -c opt --keep_going --nocache_test_results \
  //tests/conformance:all_suites //tests/conformance/additional:all_suites
bazel test -c opt --config=strict --keep_going --nocache_test_results \
  //tests/conformance:all_suites //tests/conformance/additional:all_strict
```

Inspect the per-case results. Expected failures, runner errors and
missing cases do not count as passes. Some profiles overlap. Passing
ordinary mode establishes neither full conformance nor security.
See the [coverage workflow](build/coverage/README.md) and
[project requirements](AGENTS.md).

### Reviewed conformance exceptions

Both `suite` and `additional_suite` accept an `exceptions` dictionary.
Use the exact case ID and copy the observation field from `results.tsv`,
including any quotes and escapes. Give a reason that another reviewer can
verify. For conflicting requirements, name the opposing test or standard.

```starlark
load("//tests/conformance:exceptions.bzl", "exception")

# Inside suite(...) or additional_suite(...)
exceptions = {
    "early/12a74c60f52a60de.js": exception(
        kind = "CONFLICT",
        observation = "ok 8a476f462c9a630f",
        reason = "Test262 annexB/language/function-code/function-redeclaration-block.js permits this sloppy redeclaration.",
    ),
},
```

For a longer list, pass a label such as `exceptions = "parser_conflicts.tsv"`.
Each row contains the case ID, kind, observation and reason, separated by
tabs, with no header. The default kind is `EXCEPTION`. Use `CONFLICT` for
verified disagreements. Keep outstanding engine bugs in `known_failures`.

Use `INVALID_TEST` only for a required case when upstream has **merged a
correction to that test** and the pin still predates it. An open PR, a spec
disagreement or another engine's behavior is not enough. Verify the merge
and affected case during review. Cite the correction in the reason and map
the exact case ID to the full upstream commit hash in `merged_corrections`.
The runner and report use this declaration offline. A matching result
appears under `excluded`, outside the pass count, denominator and peer
replays. Remove both declarations when updating to the corrected test.

Every case still runs. Both modes require a completed observation.
If a Test262 script returns `ok` but a separate probe detects skipped
assertions, the declaration must match `ok missing ` followed by the
exact reason in `unsupported_matches.tsv`. Such a case earns no credit.
Worker failures and throws with missing prerequisites remain ineligible.
Changed observations, unexpected passes, missing
IDs, duplicate or overlapping entries, and blank reasons fail the check.
Each shard writes the matched declarations and their reasons to
`exceptions.tsv`. `EXCEPTION` and `CONFLICT` remain **misses** in `results.tsv`.
Only required cases contribute to the raw rate. A green strict run can
therefore have raw misses.
The [TC39 parser table](tests/conformance/parser_conflicts.tsv) separates
syntax conflicts from pairs with different program structure.
The [Test262 controls](tests/conformance/test262.rs) check the opposing
behavior separately after the original test fails.

## License

jillclimb is licensed under the [Apache License 2.0](LICENSE).
See [NOTICE](NOTICE) for the inventory of vendored code and data, their
attributions, and the license files in each `vendor/` directory.
