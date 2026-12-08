# Working on Jillclimb

## Development

- Manage development tools through mise and Bazel. With mise active, run
  `bazel test //...` to build and test. Run
  `mise run format` to apply rustfmt and buildifier throughout the checkout.
- Run `bazel test //:crate_inventory_test` to check Rust roots and compiler
  actions. Non-root packages without Rust targets call `rust_inventory()`
  from `//build:inventory.bzl` so the test can traverse all subpackages.
  Keep Rust and executable targets under `tests/` test-only.
- Use the macros in `build/rust.bzl`. Keep libraries small and dependencies
  narrow so a change rebuilds as little as possible. Use no third-party Rust
  dependencies.
- Put build tools and generators in `build/`, the front end in
  `jillclimb/compiler/` and execution and storage in `jillclimb/runtime/`,
  including its `builtins/` and `bytecode/` libraries. Require the core-only
  platform throughout `jillclimb/`, including any optional Web or Node
  extensions. Expose services through purpose-specific host traits.
- Use the selected host platform throughout `tests/`. Keep pinned upstream
  suites and their host in `tests/conformance/`, pinned test engines in
  `tests/oracles/` and first-party integration tests in `tests/suites/`.
  Preserve authentic historical fixture bytes and their producer identities.
- Keep `//jillclimb` as the public entry label for `jillclimb_interpreter`.
  Give every first-party Rust crate, including tools and tests, a unique
  name beginning with exactly one `jillclimb_` prefix. Check actual compiler
  names, source inventories and platform boundaries in Bazel. Keep forwarding
  test labels free of duplicates.
- Keep project constraints here, external constraints in code comments,
  executable requirements in tests and operational procedures in skills.
  Do not add standalone documentation or comments about rejected approaches.

## Rust

- Require `-Funsafe_code` on interpreter rustc and Clippy invocations,
  including execution-tool and coverage configurations. Keep literal
  `#![forbid(unsafe_code)]` in every host crate root. Interpreter crates
  use `#![no_std]` and rely on the toolchain and checked Bazel lint flags.
  Standalone compilation does not inherit Bazel flags.
- Check toolchain selection, effective arguments and response files. Reject
  lint caps and forced warnings. Without a source forbid, prove that safe
  code compiles, unsafe declarations fail and both `allow` and `expect`
  overrides fail. Test imports of `std` and `alloc` separately.
- Present public traits first, then primary types in order of importance,
  then helpers. Keep impls with their type. Put constructors first, other
  inherent impls from most to least generic next, and trait impls last.
  Put error types after their users.
- Prefer imperative control flow, nominal types, small interfaces and minimal
  visibility. Give related behavior to the type that owns it. Review for
  duplication, unnecessary abstractions and invalid representable states.
- Use a small exhaustive error enum where a library owns distinct failures.
  Forward existing errors through layers that add no failure modes. Match
  variants explicitly and preserve typed causes through the embedding API.
  Implement `Display` and `core::error::Error` where appropriate. Keep
  diagnostics allocation-free and omit guest data. Expose underlying errors
  through `source` without formatting untrusted payloads.

## Interpreter

- Preserve observable ECMAScript semantics. Compile to compact bytecode for
  modern 64-bit processors. Design opcode handlers to allow future
  direct-threaded dispatch using guaranteed tail calls without growing the
  native stack. Avoid speculative optimizations.
- Expose compilation and async execution as separate entry points. Use
  typed instructions and operands. Make verified programs immutable and
  reusable across runtimes. Keep realm state, linking, capabilities and mutable
  caches out of compiled programs. Verify imported bytecode within the caller's
  limits before exposing an executable value. Bind compatibility to the exact
  source, compilation options, script or module goal and bytecode version.
  Structural verification cannot prove that instructions implement a source.
  The embedder must control cache provenance.
- Separate untrusted records and mutable builders from verified values.
  Restrict construction of verified values to the code that proves their
  invariants. Issue compact handles only for the operations they permit.
  Distinguish branch destinations from patch sites. Tie each handle
  or lease to its owner and valid lifetime, or reject stale and foreign use
  before mutation. Recheck every changing host view. A typed handle grants
  no exemption from metering, verification, cancellation or authority checks.
- Keep `Builder::writer` synchronous and exclusive. Give each invocation
  a fresh invariant lifetime shared by its writer and move-only patches.
  Allow multiple live patches. Keep the builder and raw write sites private
  during the callback. Recheck the entire pending instruction in the mutable
  view used to resolve it. An abandoned or failed patch must prevent publication.
- Distinguish invalid patch sites, operands and control flow, incompatible
  images, malformed records, changing storage, refusal and exhausted limits.
  Test the precise error, cleanup and publication of state at public entry
  points. Pair compile-fail clients for prohibited operations with valid
  integration tests. Measure type sizes and native stack use with different
  concrete host errors before accepting an API change.
- Stream caches through typed `CacheReader` records and require exact end
  of input. Preflight section sizes and quotas before decoding the body.
  Charge `ImportBytes` for 38 header bytes and the packed program size,
  independent of the codec. Charge `VerifyWork` for the header, source
  bytes and structural verification. The embedder bounds its own transport,
  decompression and codec work. Bump `BYTECODE_VERSION` on incompatible
  changes to records or instruction semantics.
- Verify every instruction in its function region, including unreachable code.
  Keep private cursor slots disjoint from public registers and call windows.
  Derive lexical depths on reachable paths with temporary, metered
  `CodeHost::verification_slots` storage. Check new control transfers, scope
  changes and guest throws in that analysis. Retain independent checks at
  runtime for frame boundaries, handle kinds and capability ownership.
- Use only core in the interpreter. Obtain storage through fallible runtime
  operations specific to its purpose, such as providing a bytecode buffer or
  allocating a JS object. Use host-defined buffers and handles. Do not expose
  a general allocator. Apply the same rule to growth, scratch space, guest
  stacks and snapshot restore. Check returned capacities and propagate host
  errors without panicking or leaving partial guest state.
- Route typed buffer requests through `Budget::storage` or
  `Reservation::extend_storage`. Require stable, exclusive views of exactly
  the requested length. Check the actual slice used by each consumer against
  the charged extent, even after a successful reservation. Initialize guest
  data before reading it. Count both
  buffers during replacement. Keep guards until storage is dropped, or
  transfer the charge with `keep` and release it when storage is freed.
  Never replace a budget through a guard.
- Reserve `BufferHost::ADDRESSABLE_BYTES` for a permanent representation
  bound on one contiguous byte block. It defaults to `usize::MAX`. Check
  the requested maximum after constructor prototype lookup and recheck
  live blocks against the destination host when restoring. Impossible
  lengths raise a guest `RangeError` at construction and a terminal
  `Fault::Overflow` on restore. Use `Resource::MemoryBytes` for quotas.
  Exhaustion and fallible storage errors remain terminal.
- Add each new runtime storage purpose to the test host inventory and
  exercise it through the public API in `//tests/suites/policy/integration:storage`.
  Each observed request, including growth, must support interruption and safe
  cleanup under both policy presets. Exercise loader storage separately.
- Make the interpreter generic over an embedder-supplied runtime trait. Use
  associated types for locks and other host services. Top-level evaluation
  and host extension points must support async/await. Suspend without blocking
  an OS thread or holding a lock or mutable borrow across an await.
- Keep every interpreter and host service future `Send`, including compilation,
  module linking, jobs, cache import and snapshot restore. Use `Send` for
  owned state and exclusively borrowed readers, and `Sync` for shared
  references that cross a suspension. Prove the generic API without boxing or
  unsafe implementations. Keep the generic client checks in
  `//tests/suites/send_futures` current. Poll and drop suspended operations
  on different threads in tests. A thread switch preserves the exclusive
  realm lease, cancellation and budget. Hold the host's realm lock only
  while transferring state, never while calling a service or polling a future.
- Share memory across agents only by explicit host grant. Use the same
  sequentially consistent atomic words for ordinary and atomic accesses of
  every width. Preserve adjacent bytes across overlapping writes and growth.
  Recheck the address after guest conversions. After suspension, resolve
  the grant again before accessing the store and reject a changed identity.
  Require explicit rebinding or authorized coherent capture for snapshots.
- During evaluation, accept `HostResult::BindShared` only for the isolated
  buffer selected in the current `HostCall`. Recheck the argument, storage,
  grant and pending waits before replacing the backing. Preserve all views.
  Attachment discards isolated bytes. The host must bound any initialization
  of a fresh block and confirm attachment before distributing it. Keep
  registry keys stable and out of guest data. Waiter scheduling and idle
  rebinding of restored identities need separate authorization.
- Atomic loads and failed guest comparisons take effect at the sampled read.
  Stage result storage, check charges and check cancellation before the
  irreversible atomic write. On a contested update, meter each retry and
  discard provisional integers without repeating guest conversions. A later
  fault or cancellation cannot undo a write another agent could observe.
- Serialize waiter registration with comparison and notification. Resolve
  races with timeout and cancellation exactly once, preserve waiter order
  and deliver effects in the owning agent. The host grants blocking permission
  and controls time and scheduling. Keep the default isolated.
- Isolate untrusted scripts in-process. Keep execution deterministic by
  default. All I/O, clocks, entropy, module access, scheduling and other
  external or nondeterministic effects require explicit capabilities from
  the embedder. Prevent recursive host re-entry.
- Redact all frames in the built-in `Error.prototype.stack` getter. Its
  empty trace on branded errors reveals no host paths or callers and
  requires no reads of guest-controlled diagnostic properties.
- `Realm::execute` denies module requests without a loader. Each
  `Realm::execute_module` call links a fresh graph. Module keys index an
  explicit registry of immutable programs and have meaning only within
  that call. Repeated keys in the graph share evaluation and bindings.
  Check authorities and link errors before executing any body. Keep the
  loader out of retained code and snapshots. Charge one live module per
  retained module program and verify this count against the checkpoint.
  Link scratch covers the supplied registry. Only reachable programs are
  admitted, instantiated and executed. Per-instance `import.meta` begins
  as an empty extensible object with null prototype and no host authority.
  Namespace objects retain live links to direct module bindings. Reserve
  each identity once before filling cyclic namespace references. Preserve
  UTF-16 key order, including integer names, and distinguish membership
  from reading uninitialized exports.
- Dynamic imports require explicit opt-in through `Host::allow_dynamic_import`.
  Limit module loading to the primary realm. Check the initiating promise,
  even after foreign callbacks, and reject foreign module owners on restore.
  `Realm::pending_module` exposes the oldest ready request while the realm is
  locked. Treat the retained referrer and exact UTF-16 specifier as guest data.
  Compare `ReferrerId` only within the lifetime of a single registry and
  running instance. Discard host associations on restore. Equal text can
  belong to distinct referrers. Identity grants no authority or authenticity.
  `Realm::run_next_module_job` requires a fresh `ModuleLoader::resolve_dynamic`
  grant, including after restore and on repeated requests. Both grants default
  to denial. Recheck consent across loader suspensions and keep registry keys
  local to each operation. Reuse a pending or completed evaluation for the
  same referrer and request only after comparing the full verified module
  images under the active budget. Each authorized asynchronous import adds
  one internal reaction to the evaluation promise owned by the module scope.
  Check that link and the namespace for queued and dormant work on restore.
  Queue the import result behind jobs from the evaluation.
  Read a live namespace's `then` at Promise resolution. Snapshots preserve
  retained outcomes and pending jobs. Supply all loader authority separately.
- Expose `%AbstractModuleSource%` only by explicit host binding. Its
  prototype confers neither module authority nor a module source brand.
- `Realm::has_ready_job` checks the active FIFO without advancing it or
  exposing a request. Charge one unit of execution fuel even when empty.
  A ready import still needs authorization. An empty FIFO says nothing
  about dormant reactions, remote notifications or timers.
- Synchronous module execution returns undefined on success. Asynchronous
  evaluation returns a realm-local Promise. Advance jobs explicitly and
  observe `Realm::promise_result` until fulfillment or rejection. Pending at
  an empty queue does not mean success. A resumed module shares the original
  budgets, environment and import metadata.
- A realm's lock transfers exclusive ownership for one top-level operation.
  Re-entry while occupied by an evaluation returns Busy. Release temporary
  storage and check cancellation before exposing any guest return or throw.
  Retire a realm if an interrupted evaluation may have mutated guest state.
  Acquire each write lease with its typed retirement hook. Clear external
  waits on retirement or terminal budget failure, even before mutation.
  Preserve a clean state's original terminal error. Hosts can discard an
  interrupted instance and resume a previously authorized checkpoint.
- Replace a strict synchronous caller in tail position on the metered frame
  stack. Preserve its original return destination and move the arguments
  before overwriting its registers. Keep any pending handler, cleanup or
  constructor work live. Meter the search for a tail position and derive
  handler bounds from verified instructions on import and restore.
- Reuse a departing caller's scope only after successful frame transfer
  and proof that its records are private. Restrict that proof to a fresh
  call, instructions that cannot expose its scope and unshared bindings
  owned by that scope. A new instruction must invalidate the proof by
  default. Keep the full buffer charged and never import the proof.
- Store suspended callers and resumable built-ins on the metered frame stack.
  Keep each pending instruction until its call returns normally. Unwind
  guest exceptions across frames, never host faults. Retain verified code in
  the realm when closures escape the original evaluation. A continuation
  that owns temporary storage must release it even when its future is dropped
  before the first poll. Transfer ownership only after validating the incoming
  guest result. Host calls use
  realm-local handles. Promise executors run synchronously and reactions run
  FIFO when the embedder calls `Realm::run_next_job`. Charge ready jobs,
  queued async generator requests and pending finite atomic timeouts
  against `Resource::Jobs`. Count
  dormant promise reactions against memory until they become ready.
- Keep each instance isolated by default. To enable shared waits the
  host attaches a fixed `WaitQueue` to each granted `SharedMemory` and
  explicitly joins each realm to that queue. Match by block and absolute
  byte offset, even across views of different widths. Stage allocations
  and recheck the grant before acquiring the monitor. Compare and
  register in one critical section. Select a FIFO prefix atomically. Release
  the monitor before any host callback, wake, suspension or guest work.
  Cancellation after selection cannot retract a peer's notification.
- Resolve same-agent asynchronous notifications inline. After ready
  Promise jobs, `Realm::run_next_job` delivers one remote notification
  in selection order. Charge one job per external asynchronous wait,
  including indefinite waits. External registrations make snapshots busy
  until delivered or timed out. Never serialize agent or queue grants.
  Never invoke a guest-supplied callback to wake a waiter.
- A matching positive finite wait needs a fresh host UTC clock reading.
  Round up to whole milliseconds. `Realm::poll_timeout` advances async
  timers by deadline, then registration order. Release the job charge
  before enqueueing reactions. Preserve an isolated timer's deadline and
  charge on restore. Indefinite waits and immediate results need no clock.
- `BufferHost::can_suspend` defaults to false. Synchronous waits require
  permission after argument conversion. A matching zero timeout can race
  notification. For longer waits, `suspend` must subscribe before
  rechecking `WaitSignal` and the deadline. Arrange a wake on notification,
  timeout, cancellation or revocation. Unsubscribe on drop. Keep
  `wake_waiters` prompt. Never block an executor thread. A wake is a hint
  to recheck the signal, clock and grants.
- Use `Budget::host_call` for async services. Start the request inside
  the callback after admission. Keep clock and randomness disabled unless
  the executing host supplies them. The embedder must wake suspended tasks
  on cancellation. Check cancellation before publishing staged changes.
- Reserve `HostBinding::HtmlDda` for embedders modeling a web host's
  Annex B `[[IsHTMLDDA]]` callable. Ordinary realms have no such object.
  Preserve the internal slot on restore and require a fresh service grant
  before invoking it.
- Bound read-only object inspection by the originating realm's fuel and
  lock. Report accessors without calling them and decline exotic objects.
  Observed properties and prototypes convey no authority.
- Install host functions only with explicit embedder grants. Service IDs
  belong to the executing runtime and must never appear in bytecode or
  snapshot payloads. Restore host functions unbound. Bind or revoke them
  by trusted object identity so all aliases reflect the same authority.
  Keep authorized identities outside the guest snapshot. A restored object
  may have new aliases anywhere in the instance. Regrant a service only if
  the entire restored instance may use it. Check callback inputs and outputs in
  the originating heap and integer store. A handle's numeric index alone
  cannot prove its provenance. Keep host failures outside guest handlers.
  Apply explicit host requests after the host operation finishes. A requested
  global script also needs the running host's string-compilation grant.
  Dispatch it on the existing guest stack under the same realm budget.
- Use separate running instances for security isolation. Child ECMAScript
  realms share the same heap, budget, jobs and instance-wide services such
  as clocks and string compilation. Require `Host::allow_secondary_realms`
  for each new realm and for restore. Revoking creation permission leaves
  existing globals and aliases intact. Install only explicit
  `RealmSetup` bindings in the same unpublished batch as the new intrinsics.
  Never inherit host functions or retain their grants in snapshots. Use
  the active function's realm for global declarations, intrinsics and
  errors. On return restore the caller's context before resuming it.
- Before restoring additional globals, require fresh permission both before
  storage requests and after the final read. Verify reciprocal links between
  intrinsic tables and global scopes, distinct original roots with valid
  brands and owners, and agreement between closures and captured scopes.
  Shared symbols and cross-realm guest references retain their identities.
  A snapshot never authorizes a new service or restores extension grants.
- Make every resource quota configurable. Use finite defaults and offer a
  permissive preset that disables all optional quotas. Each limit has explicit
  units and scope. Zero is a real limit and unlimited is a separate choice.
  Unlimited execution can run forever or exhaust process resources. Keep
  representation bounds, verification, build-time stack checks, capability checks,
  cancellation and fallible storage in both modes. Exhaustion must stop
  execution and be uncatchable by guest code. Account for work, memory,
  guest call depth and jobs across compilation, execution, suspension and
  restore. Cache reuse, suspension and snapshots must never raise the host's
  limits or replenish a depleted budget.
- Add quotas to the `Resource` inventory in `policy`. Keep separate budgets
  for top-level compilation and cache import. Persist execution charges across
  calls in the same realm. Release only live reservations. Cumulative work
  and the first terminal budget failure survive cleanup.
- Use `Budget::spend` for synchronous work and `Budget::poll` for an
  uncharged cancellation check. Both return a compact `Stop`. In scans
  that cannot produce a host error, propagate `Stop` or `Fault<Infallible>`
  and convert with `Stop::fault` or `Fault::widen` at the host boundary.
  This keeps large host error payloads out of inner native stack frames.
  Apply this to both synchronous lowering passes. Share the public
  builder's checked record writes. Preserve the caller's error type
  through storage requests and public limb callbacks.
- Deny guest string compilation by default. Only the executing host may
  enable it with `Host::allow_string_compilation`. Guest `eval` and function
  constructors share the realm's cumulative source, parsing, compilation,
  bytecode and verification limits. Charge their temporary storage alongside
  live guest memory. Never reset these counters on suspension or restore.
  Keep `Goal::Eval` internal. Preserve it for retained code in snapshots
  and reject it in public compilation, cache import and top-level execution.
- Pin nested host storage futures before awaiting them. Generic stack
  estimates can miss large copies when a host implements a service with
  its own inline state. Test the linked interpreter with representative
  host futures, errors and buffer types on a bounded native stack.
- Use bounded explicit stacks. Eliminate recursion throughout the interpreter,
  including mutual calls, traversal and destruction.
- Design for panic freedom. Allocate fallibly and reserve wrapping arithmetic
  for specified modular behavior. Distinguish guest exceptions from invalid
  input or state, host failures, cancellation and terminal exhaustion.
- Support snapshots only between top-level evaluations. Preserve all guest
  state, including heap identity, closures, modules, pending jobs and remaining
  budgets. Let embedders choose the format. Validate restored state and
  explicitly rebind host capabilities. Hold the same exclusive lease for
  export as for execution. Restore into a fresh instance. Authenticate or
  protect the checkpoint separately from the guest stream, restrict each
  saved limit with the embedder's current ceiling, retain cumulative usage
  and charge live resources for the reconstructed state. A checkpoint
  cannot prevent rollback on its own. The host controls which checkpoints
  are authorized and must bound external codec work and encoded bytes.
  Meter logical snapshot field widths and validation work independently of
  the chosen format. Discard partial output from failed exports. Bump the
  snapshot schema version when changing field order or interpretation.
  Reverify retained bytecode, resolve all cross-store references and
  reconstruct job links before exposing a restored realm. Structural
  verification does not prove a guest snapshot came from the recorded
  program. Authenticate the whole payload when provenance matters.
- Authorize historical restore explicitly. Authenticate the writer revision,
  its storage element widths, the original checkpoint and the entire payload
  together. A writer ordinal is meaningful only within its recorded ancestry.
  Assign divergent first-parent histories distinct immutable anchors.
  Check the full writer identity even when header versions and ordinals agree.
  Admit new histories only after checking every applicable section layout.
  Never let a stream choose which historical interpretation to authorize.
  Check old references within their original domains before adding addressable
  slots. Reconcile original memory charges and receiving capacities separately.
- Keep the original heap indices when a migration adds an intrinsic. Admit
  only qualified writer layouts. Check roots, old references, charges and
  codec EOF before installing new links in the unpublished realm. Lend the
  decoder's remaining work meter to this step and recheck cancellation.
  Validate reciprocal ownership and uniqueness of relocated identities.
- Bind the live `RealmSchema` to the authenticated checkpoint and payload.
  Ordinary exports keep schema 13. Schema 14 requires a relocated primary
  Intl key. Secondary realms keep adjacent keys. Reopen a live variant with
  the original checkpoint or `Checkpoint::from_live_parts` and its trusted
  schema. `Checkpoint::from_trusted_parts` selects the standard layout.
  A successful empty restore or a typed denial earns no populated migration
  support. Resume the original guest continuation through both codecs and
  compare aliases, effects and restricted budgets after another round trip.
- Version persisted schemas and semantics independently of host codecs.
  Declare old representations, supported forward steps and fallible upgrades
  beside the types that own them. Compose those steps iteratively for caches
  and idle snapshots, including retained code. Reject unknown versions,
  missing steps and incompatible data. Identify the schema and failing step.
  Never interpret a missing field as a current record, recompile source as an
  upgrade, grant a capability or trust a historical verification result.
- Recover historical binding roles only from checked instruction sequences
  and matching names. Meter the context scan and every name comparison.
  Reject conflicting roles and selectors absent from the admitted schema.
  Use the same upgrade and verification view for typed and packed code.
  Restore a legacy program slot without referrer metadata as detached.
  Never infer loader authority from source text or a historical slot number.
- Charge migration work and temporary storage under the active policy.
  Preserve identity, linkage, pending jobs and spent budgets. Release all
  reservations on refusal, cancellation or drop. Apply current validation to
  the entire migrated program or realm before publishing it.

## Testing

- Prefer integration tests through the public API and the conformance embedder.
  Document the invariant each test protects. Exercise cancellation and resource
  exhaustion. Check that restoring a snapshot preserves observable behavior.
- Keep the 8 KiB stack lint and examine linked native frame sizes. Exercise
  nested calls, jobs, restoration and cancellation on bounded native stacks.
  Record aggregate use including caller frames. The lint cannot bound a whole
  call chain. Hosts must allow for their own service, codec and polling stacks.
- Scope Test262 agents, shared blocks, timers and deadlines to one request.
  Grant blocking permission independently of worker creation. Run worker
  sources as separate scripts. Confirm each shared attachment before
  distributing or acknowledging it. Join every worker and check leaving,
  returned promises and callback completion before accepting the parent's
  reply. Once worker jobs drain, check for unhandled promise rejections.
  The metered idle query reports current state, which can change when a
  job installs a handler. A worker error cannot satisfy a negative test
  in the parent. Keep fixture requests with their module registry and
  decline agent grants for modules and scripts carrying fixtures.
- Keep test identities, expectations and verdicts in the test host. Preserve
  raw replies and identify unsupported matches separately. A missing method
  that happens to throw the expected error earns no credit. Require every
  mode exactly once across a complete run and count modern specification
  conflicts as failures in the original inventory.
- Before crediting a Test262 subject's completion, drain runnable jobs and
  inspect native promise rejections through the idle public API. A detached
  assertion can fail after an async completion signal or beside a synchronous
  exception. Preserve the original observation in a numbered diagnostic.
  For an asynchronous module, first require settlement of the exact evaluation
  promise returned by the graph. If `promise_result` yields its guest
  exception, `unhandled_rejections` must report none or only that promise.
  Another promise can reject with the same reason. Treat every other unhandled
  rejection as ambiguous and withhold credit without disclosing guest values
  or inspecting source to infer intent.
- Keep supplemental profiles in `tests/conformance/additional` separate from
  the six pinned suites. Before measuring, review each upstream family, its
  license, overlap and exclusions. Pin the revision, file hashes and ordered
  case IDs. Identify internal algorithm checks and freeze generated vectors,
  seeds and offline reference builds separately.
- Run upstream scripts only through the bounded public test host. Preserve
  original assertions and require evidence they ran. Exercise negative
  controls for missing operations, skipped assertions and wrong errors.
  Treat upstream shell directives and tool sources as inert data.
- Schedule jobs explicitly in each supplemental adapter. At the end of
  `Subject::run`, check for unhandled rejections and unexecuted ready jobs
  with the remaining fuel. Neither observation advances the schedule.
  Forward the module's rejection unchanged to identify the evaluation
  promise that supplied a reported exception. Only `Run::result` may
  earn credit. Keep `Run::withheld()` and the transcript for audit.
- Start new profiles with all failures expected. Update each baseline from
  reviewed observations and reject stale, missing or duplicate IDs. Compare
  the complete normal and strict reports at the same revision. Keep raw
  per-case evidence, unexpected passes and failures, unsupported and
  ambiguous outcomes, exhausted quotas, timeouts and infrastructure errors.
  Report each profile's own denominator. Crashes and incomplete runs
  invalidate the assessment.
- Compare trusted probes with the pinned test-only engines. Use seeded
  simulations to reproduce inputs, host responses and scheduling. Minimize
  disagreements, consult the specification and add regression tests.
- Assert that futures are `Send` in generic clients. Poll suspended public
  operations across OS threads and check cancellation, drop and re-entry.
  Pair synchronized races between independent guest evaluations with isolated
  controls and deterministic schedules for wakeups and missed notifications.
- Maintain a schema history with real first-writer commits, changes, support
  gaps and reproducible hashed fixtures. Exercise each adjacent upgrade and
  every origin to current. Start each feature at its earliest supported
  revision. Restore, execute, export and advance under both test codecs.
  Compare fresh execution and include malformed and mixed-version inputs.
- Run Bazel coverage separately from the ordinary checks at the same commit.
  Use pinned Rust and matching LLVM tools. Link the profiler in test hosts,
  preserve the core-only transition and lints, and collect separate profiles
  for all binaries, subprocesses and shards. Audit the merge against every
  first-party `no_std` interpreter library. Report unmapped and unexecuted
  code, missed spans, exact line counts by library and in aggregate, and
  region, function and branch counts where supported. Require
  `covered * 100 > total * 99` over all executable lines. Use tests with
  behavioral assertions. Never omit code or round a percentage to meet a goal.
