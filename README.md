# Jillclimb

Jillclimb is an in-process ECMAScript interpreter for 64-bit hosts. The
[`jillclimb_interpreter`](jillclimb/lib.rs) crate uses only `core` and first-party
dependencies. Language and internationalization support are incomplete.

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
  //tests/suites/cache:cache_test //tests/suites/extension/integration:extension_api_test \
  //tests/suites/snapshot_examples:round_trip //tests/suites/snapshot_examples:rebind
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

The [test host](tests/conformance/host/lib.rs) shows each storage request. `Local`
enables guest string compilation and never cancels. Its `run` helper panics
on suspension. For an async host, pin and poll futures with an executor that
handles wakeups. Handle guest exceptions separately from interpreter faults.

## Embedder responsibilities

- **Storage and isolation.** Implement `ParseHost` and `LowerHost` for
  compilation and [`Runtime`](jillclimb/runtime/vm/lib.rs) for execution. Provide
  fallible, purpose-specific buffers with stable, exclusive views of exactly
  the requested length. Keep program storage immutable. The lock gives one
  operation exclusive use of realm state even while suspended. Re-entry
  returns `Busy`. Keep guest handles in their originating realm.
- **Authority and scheduling.** Clock, randomness and guest string compilation
  require host opt-in. Grant only the [extensions](tests/suites/extension/integration/test.rs)
  the guest may use. Authorize module access through the loader supplied to
  `Realm::execute_module`. Drive [promise jobs](tests/suites/host/functions.rs)
  with `Realm::run_next_job`. Signal cancellation through `Host::cancelled`
  and wake pending operations. Interruption can retire the realm.
- **Budgets.** Start with `Policy::default()` for untrusted inputs. Set each
  [resource](jillclimb/runtime/policy/lib.rs) to `Limit::Finite(n)` or
  `Limit::Unlimited`. Zero permits no usage. Guest code cannot catch
  exhaustion. Top-level compilation and cache import each get a fresh budget.
  A realm keeps its spent fuel across calls, suspension and restore.
  `Policy::permissive()` disables all optional quotas. Use it only for
  trusted code, which can then run forever or exhaust process resources.
  Verification, cancellation and capability checks still apply.
- **Caches.** [Export and import](tests/suites/cache/cache_test.rs) use typed
  records. Import checks source, options, script or module goal, version and
  bytecode structure under the caller's limits. Authenticate cache entries.
  Verification cannot prove that the instructions implement the source.
- **Snapshots.** [Snapshot between evaluations](tests/suites/snapshot_examples/round_trip.rs)
  using a [host-selected encoding](tests/suites/snapshot_examples/lib.rs).
  Some suspended guest states still return `Fault::Unsupported`. Discard
  partial output. Keep the checkpoint separate from the guest stream.
  Authenticate the pair outside Jillclimb and prevent rollback. Restore
  into a fresh realm under the tighter of saved and current limits. Host
  functions start unbound. [Rebind by trusted identity](tests/suites/snapshot_examples/rebind.rs)
  with `Realm::bind_function` only if every alias may use the service.

## Limits

Bound host allocation overhead, encoded input and codec work separately.
Use the Bazel toolchain to enforce the core-only boundary and
`-Funsafe_code`. Standalone Rust compilation does not inherit these checks.
Measure native stack use with your actual host, executor, compiler and
target. The 8 KiB lint estimates individual frames. It cannot bound an
entire call chain or account for every host type.

Module loading, async state and locale coverage have gaps. A successful
default conformance run allows [known failures](tests/conformance/known_failures.bzl)
and establishes neither full conformance nor security. See
[AGENTS.md](AGENTS.md) for interpreter and testing requirements.
