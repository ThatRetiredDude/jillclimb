# Working on Jillclimb

Implement current ECMA-262 and ECMA-402. Keep lasting project constraints
here, external requirements beside the code they govern and executable
invariants in tests. See the [README](README.md) for tested embedding examples.

## Build and layout

Use mise and Bazel from the checkout root. Review the pinned configuration
before trusting it. Keep the repository's sandbox, platform and lint checks.
Run only trusted builds and native oracle probes.

```sh
mise trust
mise install --locked
export PATH="$(dirname "$(mise which bazel)"):$PATH"
unset TMPDIR
test "$(bazel --version)" = "bazel $(cat .bazelversion)"
mise run format
bazel test //:crate_inventory_test //build:sandbox_test //conformance/embedder:embedder_test //oracles:smoke_test
bazel build //...
bazel test --nocache_test_results //...
```

- Use [the shared Rust rules](build/rust.bzl). Keep libraries small, with one
  module each and narrow, first-party dependencies. Give every first-party
  Rust crate a unique name with exactly one `jillclimb_` prefix. Keep
  `//jillclimb` as the stable entry label for `jillclimb_interpreter`.
- Put host tools and generators in `build/`. Put the front end in
  `jillclimb/compiler/` and execution and storage in `jillclimb/runtime/`,
  including `builtins/` and `bytecode/`. Apply the restricted platform to
  everything under `jillclimb/`, including any optional extensions.
- Use the selected host platform and test-only targets under `tests/`.
  Put upstream suites and their host in `tests/conformance/`, pinned engines
  in `tests/oracles/` and first-party integration tests in `tests/suites/`.
  Include every package in the crate inventory. Avoid duplicate test labels.

## Rust and safety

- Use only `core` and first-party `#![no_std]` libraries in the interpreter.
  Forbid `std`, `alloc`, unsafe code, FFI and implicit allocation. Host tools
  and tests may use `std`. Use no third-party Rust dependencies.
- Enforce `-Funsafe_code` on interpreter rustc and Clippy actions in every
  configuration. Keep `#![forbid(unsafe_code)]` in host roots. Check effective
  flags, names, toolchains and transitive dependencies. Reject lint caps and
  forced warnings. Without a source attribute, verify that safe code compiles
  and that unsafe declarations fail even with `allow` or `expect` overrides.
  Test rejection of `std` and `alloc` imports separately.
  Standalone compilation does not inherit Bazel flags.
- Prevent panics with checked arithmetic and indexing. Wrap only for specified
  modular operations. Use explicit metered stacks. Forbid native recursion,
  including mutual calls, traversal and destruction. Keep the 8 KiB frame lint.
  Measure linked frames and whole call chains separately on bounded stacks
  with concrete host errors, buffers and futures, including polling and drop.
- Order modules by documentation, imports, re-exports, constants, public
  traits, primary types, helpers and tests. Keep impls beside their type,
  constructors first, then inherent impls from most to least generic, then
  trait impls. Put helper and error types after their users.
- Prefer imperative control flow, nominal types, minimal visibility and one
  implementation of each shared rule. Parse into types that encode established
  invariants. Keep related operations with their owner. Mark partial work with
  `TODO(anp)` and the condition for resolving it. Avoid unrelated churn.
- Give distinct library failures small exhaustive error enums. Forward existing
  errors where no new failure is possible. Match variants explicitly. Preserve
  typed causes through the embedding API. Use `Display`, `core::error::Error`
  and `source` without allocation or disclosure of guest data or host details.

## Compilation and execution

- Compile once to owned, immutable, verified bytecode. Execute it asynchronously
  by reference across independent instances without reparsing. Retain source
  information required by the language. Keep linkage, grants, budgets and
  mutable caches in the running instance.
- Use instruction enums, distinct operand types and a private compact layout
  for 64-bit processors. Allow for guaranteed tail-call dispatch. Avoid
  speculative optimization. Separate untrusted records and builders from
  executable values. Tie handles and leases to their owner, purpose and lifetime.
- Bind cache compatibility to source identity, options, goal and bytecode
  version. Meter import and verify all instructions, operands, control flow
  and references before publication. Verification cannot authenticate a
  compilation. The embedder controls cache provenance.

## Hosts and resources

- Give each capability its own provider type and narrow trait. Compose associated
  providers and locks at the public runtime boundary. Lower-level operations
  and crates must require only the services they use, with local typed errors.
  Test standalone providers and their composition in a heterogeneous runtime.
- Keep interpreter and extension futures `Send` without boxing. Require `Sync`
  for shared references across suspension. Reject re-entry. Retain exclusive
  instance ownership without holding locks across host callbacks or suspension.
  Never block an executor thread.
- Isolate guests in separate instances. Child realms share resources. Deny
  ambient authority and nondeterminism. Require explicit grants for effects,
  module loading, string compilation, shared memory, clocks and scheduling.
  Validate host inputs, outputs, identities and grants after suspension.
- Synchronize shared storage across agents and overlapping views. Make atomic
  updates linearizable. Check cancellation and stage fallible work before
  irreversible effects. Serialize wait registration with comparison and FIFO
  notification. Resolve timeout, cancellation and wakeup races exactly once.
- Use fallible, purpose-specific host storage for every allocation and growth,
  including temporary state. Never expose a general allocator. Charge all live
  storage. Check capacities and each changing view at use. Initialize before
  reading. On failure, cancellation or drop, release reservations, preserve
  the first cause and prevent partial publication. Retire interrupted instances
  when their state cannot safely be reused.
- Give every quota explicit units, scope, finite defaults and independent
  finite or unlimited overrides. Zero is a real limit. The permissive preset
  for trusted code disables every optional quota. Unlimited execution can run
  forever or exhaust process resources. Both presets retain
  cancellation, authority checks, verification and representation bounds.
- Meter source, parsing, compilation, import, verification, execution fuel,
  memory, guest frames, modules, jobs, host operations and snapshots. Keep
  faults and exhaustion outside guest exception handling. Cache reuse,
  suspension and restore must never replenish spent budgets or raise limits.

## Persistence

- Use typed, format-neutral cache and snapshot interfaces. Snapshot only idle
  instances under exclusive ownership. Restore into a fresh instance under
  the tighter saved and current limits. Preserve aliases, closures, retained
  code, module linkage, pending jobs and resource usage. Rebind capabilities
  explicitly. Reject shared state without authority for rebinding or capture.
- The embedder bounds codec work and authenticates the checkpoint, entire
  payload and historical writer identity and layout together. Prevent rollback
  outside the guest. Never infer authority from serialized data.
- Version schemas and semantics separately from codecs. Declare historical
  representations, supported forward steps and fallible upgrades beside each
  owning type. Compose upgrades iteratively, including nested code. Check
  references in their original domains. Meter work and storage. Reject unknown
  versions, gaps, incompatible records and trailing input. Identify the failing
  type and step. Never default missing fields, recompile or trust old verifier
  results. Apply current validation before publishing any program or realm.
- Record actual first writers, changes, gaps and reproducible hashed fixtures.
  Exercise every adjacent step and every origin to current. Resume populated
  fixtures with both codecs, export again and compare effects, identities and
  remaining budgets with uninterrupted execution.

## Testing

- Prefer public integration tests. Give each new test a short doc comment
  naming its invariant. Pair compile-fail clients with valid uses. Test every
  quota at zero, at its boundary and beyond. Exercise malformed inputs, storage
  refusal and changing capacity, suspension, cancellation, drop and retry
  under both presets. Test cross-thread polling and races with isolated controls.
- Preserve upstream pins, assertions and inventories. Run upstream scripts
  only through the bounded interpreter. Keep expectations in the test host.
  Check completion, error phases, jobs and detached rejections. Retain raw
  observations. Count unsupported matches and legacy conflicts as failures.
  Target full conformance in each suite and [supplemental profile](tests/conformance/additional/README.md).
  Strict tests expose remaining known failures.

```sh
bazel test --nocache_test_results --config=strict //conformance:all_suites
bazel test --nocache_test_results //tests/conformance/additional:all_strict
```

- Use the pinned Node, Bun and QuickJS-NG engines only for trusted, bounded
  comparisons. Seed inputs, host responses and schedules. Resolve disagreements
  against the specification and keep minimized, replayable regressions.
- Follow the [Bazel source coverage workflow](build/coverage/collect.rs) with
  pinned Rust and matching LLVM tools. Link the profiler only in test hosts.
  Include all binaries, subprocesses and shards. Audit every interpreter library,
  including unmapped and unexecuted code. Report line counts and missed spans
  by library and in aggregate, plus region, function and branch coverage where
  supported. Require `covered * 100 > total * 99` over all executable lines.
  Keep behavioral assertions and all safety checks enabled.
