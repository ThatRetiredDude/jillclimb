# jillclimb

Always spell the project name `jillclimb` in lowercase, even at the start of a sentence.

Implement current ECMA-262, ECMA-402 and WebAssembly Core 3.0. Keep lasting
project constraints here, external requirements beside the code they govern,
and executable invariants in tests.

## Diagnostics

Explain failures in short, original, lowercase prose with no final period.
Name the operation or suggest a fix when useful. Keep identifier casing and
substitutions unchanged. Preserve wording required by the specs or Test262.

## Build

`mise` manages the project's tools. Builds and tests are driven by Bazel.
Use the project's Bazel rules for building Rust.
Build rules and macros must never choose behavior by inspecting the caller's package or target name.
Declare and pin Rust dependencies in Starlark. Refresh generated locks with `mise run repin-crates`.

## Source layout

* `//bin`: engine shell.
* `//build`: host tools, code generators, Bazel macros and rules, etc.
* `//jillclimb`: interpreter libraries.
  * `//jillclimb/compiler`: parsers and bytecode emission.
  * `//jillclimb/runtime`: bytecode, interpreter, built-ins.
* `//extensions`: Optional capabilities. Only this tree may depend on both engines.
* `//willclimb`: WebAssembly interpreter libraries.
* `//lib/compiler` and `//lib/runtime`: libraries shared by both interpreters.
* `//tests`
  * `//tests/benchmarks`: interpreter performance suites.
  * `//tests/conformance`: external conformance suites
  * `//tests/oracles`: Bazel config for downloading other JS runtimes.
  * `//tests/suites`: integration tests for both interpreters.
* Keep vendored code and data under `vendor/` or `external/` directories with adjacent upstream license text and an entry in the root `NOTICE`.

## Rust

### General guidance

* Module layout
  * Module documentation
  * Imports
  * Re-exports
  * Constants
  * Public traits
  * Primary types
  * Helpers
  * Tests (which should be `include!()`d from a separate file for better
    incremental compilation)
* Keep impls by their type. Put constructors first in impl blocks, then
  inherent impls from most to least generic, then trait impls. Put helper
  and error types after their users' impl blocks.
* Prefer imperative control flow and minimal visibility.
* Never use magic numbers and avoid storing or passing basic primitives. Use
  named constants and nominal newtypes wherever possible.
* Parse, don't validate. Parse into types that encode invariants.
* Avoid unrelated churn when making changes.
* Prefer granular exhaustive error enums. Use `thiserror` in demos and tests.
  Match over failure states exhaustively whenever attempting internal recovery
  instead of returning to embedder.

### Interpreter libraries

Apply the same interpreter, architecture and testing rules throughout
`//jillclimb`, `//willclimb`, `//extensions`, `//lib/compiler` and `//lib/runtime`.

The central interpreter libraries are designed to be relatively safe for
in-process execution of arbitrary JS and WebAssembly.

* All operations which may block on I/O must be represented as async.await.
* Must be `#![no_std]`, only using `core` and first-party interpreter libraries.
* Must build with `#![forbid(unsafe_code)]`. No FFI allowed.
* Allocation, arithmetic, and indexing must all be fallible. No panics. Invalid
  state should be made unrepresentable to the greatest degree possible. Errors
  must be returned to embedder. Errors should be recoverable where possible.
* Recursion is disallowed. Respect stack size limits as linted by clippy.

### Demos and tests

Allowances for demo and test code:

* `std`, unsafe code, and dependencies from crates.io are allowed. Prefer
  dependencies which are pure Rust.
* Synchronous blocking I/O is allowed where appropriate.

## Architecture

### Bytecode

* Compile JS source to owned, immutable, versioned bytecode which is suitable
  for caching. Preserve the original WebAssembly binary in an owned,
  immutable, cacheable module with a typed view of its instructions.
* Bump the version when the bytecode format or semantics change. Retain
  the exact source and compilation options for cache verification.

### Interpreter

* Interpret bytecode by-reference to allow for concurrent execution without
  multiple copies.
* Interpreter futures must be `Send` for compatibility with work-stealing
  executors.
* Meter guest-controlled work and live storage separately. Insufficient
  execution or allocation credit parks the task until the host supplies
  more or cancels it. Preserve completed effects across suspension.
* Structure the interpreter to be sympathetic to 64-bit CPUs. Avoid
  representations or abstractions that will make future optimizations harder.
  For example, in the future it should be possible to migrate to guaranteed
  tail calls.
* Interpreter state must be snapshottable between top-level executions.
  Save and restore must preserve spent guest fuel without charging for
  snapshot processing.

### Host capabilities

* The host must be able to control all resource bounds without arbitrary limits
  in the runtime.
* All side effects or nondeterminism the interpreter can perform are provided as
  capabilities injected by the embedding host.
* Use the "smallest" generic trait possible for a given capability to minimize
  incremental build churn. Keep related responsibilities together, like
  alloc/free.
* Handle injected locks conservatively and never hold them across awaits.
* All host capability traits must have fallible APIs for operations which may
  reasonably allocate or perform I/O. I/O operations must also be async.await.
* Prefer task specific allocation APIs over general-purpose allocation.

### Persistence

This guidance applies both to bytecode and interpreter snapshots.

* Allow the embedder to choose the exact encoding of the snapshot state.
* Version each format. Accept only the current version and test round
  trips within that version. Reject incompatible versions explicitly.
* Restored instances must behave identically to an instance that was
  never snapshotted.

## Testing

This guidance applies to tests committed to the source tree. Manual testing
protocols are at agent discretion.

* 100% compliance is required for the specifications either interpreter implements.
* Prefer tests in this order
  1. Well known public conformance tests
  2. Integration tests written in JS or WebAssembly
  3. Integration tests written in a combination of Rust and guest code
  4. Unit tests
* Where possible, also run integration tests against one or more test oracles.
* Each test case should have a short (doc) comment naming the invariants
  the test protects.
* Test resource quotas at 0, max, and interesting values in between.
* Use property and fuzz testing to cover "large" input spaces.
* Exercise error recovery where feasible.
* Use the project's coverage workflow to maintain >99% line and branch coverage
  of interpreter libraries.
