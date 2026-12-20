# jillclimb

Spell `jillclimb` and `willclimb` in lowercase, even at the start of a sentence.

Implement current ECMA-262, ECMA-402 and WebAssembly Core 3.0 in full. Include
TC39 proposals once they reach Stage 4.

## Public and private information

From the first commit, include only material safe to publish. Private context
may guide decisions. Readers must be able to verify the rationale, examples and
test expectations from public evidence alone.

Keep internal telemetry, nonpublic product plans, private links, internal names
and other proprietary material out of code, fixtures, Git history, PRs, issues,
logs and artifacts. If in doubt, ask a maintainer privately before posting.

Verify the provenance and licenses of any material you add. Before pushing,
check the target repository and commit metadata. Keep private development
history out of releases.

## Documentation

Keep lasting project constraints here, external requirements beside the code
they govern, and executable invariants in tests. Document operational tasks in
[skills](.agents/skills).

Get explicit user approval to create or extend any freeform Markdown file,
README or `docs/` directory. Prior approval does not cover later additions.

## Diagnostics

Explain failures in short, original, lowercase prose with no final period. Name
the operation or suggest a fix when useful. Keep identifier casing and
substitutions unchanged. Preserve wording required by the specs or Test262.

Carry typed causes to the caller. Use only guest-visible context, never host
paths or guest callbacks. Meter diagnostic work and storage like other results.

## Build

Install the pinned tools with `mise install --locked`. Prefer, in order:

1. Bazel actions that run as part of `bazel build //...` or `bazel test //...`.
2. Bazel actions on targets tagged `manual` for opt-in work.
3. `bazel run` for work that cannot reasonably run as a build or test action.
4. Standalone scripts or inline `mise` tasks as a last resort.

Declare all tools, inputs, and outputs for Bazel actions. Prefer `mise` tasks
that only select Bazel targets and flags.

- Use the project's Bazel rules for building Rust.
- Build rules and macros must never choose behavior based on the caller's
  package or target name.
- Pin Rust dependencies in Starlark. Refresh generated locks with
  `mise run repin-crates`.
- Keep vendored code and data in `vendor/` or `external/` with the upstream
  license alongside and an entry in [NOTICE](NOTICE).

## Source layout

| Tree                              | Purpose                                        |
| --------------------------------- | ---------------------------------------------- |
| `//bin`                           | Shell and browser demo                         |
| `//build`                         | Host tools, generators and Bazel rules         |
| `//jillclimb/compiler`            | JavaScript parsing and bytecode emission       |
| `//jillclimb/runtime`             | JavaScript bytecode, interpreter and built-ins |
| `//willclimb`                     | WebAssembly interpreter                        |
| `//lib/compiler`, `//lib/runtime` | Shared interpreter libraries                   |
| `//extensions`                    | Optional interpreter capabilities              |
| `//tests/benchmarks`              | Performance suites                             |
| `//tests/conformance`             | Upstream conformance suites                    |
| `//tests/oracles`                 | Other JavaScript engines for comparison        |
| `//tests/suites`                  | Integration tests                              |

## Rust

- Within a module, put documentation first, then imports, re-exports, constants,
  public traits, primary types, helpers and tests. Use `include!()` for tests in
  a separate file to speed up incremental builds.
- Keep impls beside their type. Order inherent impls from most to least generic,
  then trait impls. Put constructors first and helper and error types after the
  impls that use them.
- Encode invariants in types. Parse into nominal types. Use named constants for
  all magic numbers. Prefer imperative control flow and narrow visibility.
- Prefer specific, exhaustive error enums. Match failures exhaustively when
  recovering internally. Use `thiserror` in demos and tests.
- Keep changes focused.

### Interpreter libraries

These rules apply to `//jillclimb`, `//willclimb`, `//lib/compiler`,
`//lib/runtime` and `//extensions`. Of these, only `//extensions` may depend on
both engines.

- Require `#![no_std]` and `#![forbid(unsafe_code)]`. Use only `core` and
  first-party interpreter libraries. No FFI.
- Allocation, arithmetic, indexing and I/O must be fallible, including
  operations exposed by host traits. Return errors to the embedder and allow
  recovery where possible. Never panic.
- I/O must be asynchronous. Never hold a lock across `.await`.
- Do not recurse. Stay within Clippy's stack limits.

Host tools, demos and tests may use `std`, unsafe code, blocking I/O and
crates.io dependencies. Prefer pure Rust dependencies.

## Architecture

### Execution

- Compile JavaScript to owned, immutable, cacheable bytecode. Keep the original
  WebAssembly binary in an owned, immutable, cacheable module with a typed view
  of its instructions.
- Share compiled code by reference across concurrent executions. Interpreter
  futures must be `Send`.
- Design data representations for 64-bit CPUs. Leave room for optimizations such
  as guaranteed tail calls.
- Meter guest work and live storage separately. When either credit runs out,
  suspend until the host supplies more or cancels the task. Resume without
  repeating completed effects.

### Host capabilities

- The host sets all resource bounds and supplies every capability for side
  effects and nondeterminism. Do not hard-code runtime limits.
- Keep generic capability traits small to limit recompilation. Group related
  operations such as allocation and release. Prefer task-specific allocators.

### Persistence

Follow [snapshot versioning](.agents/skills/snapshot-versioning/SKILL.md) when
changing bytecode, caches or runtime snapshots.

## Testing

Prefer public conformance suites, then guest integration tests, then mixed Rust
and guest tests, then unit tests. Compare with other engines where possible. In
committed tests, name each case's invariant in a short comment. Use property
tests and fuzzing for large input spaces. Exercise recovery.

- Run both interpreters' benchmarks and conformance suites without guest quotas,
  optional language limits or host-imposed request deadlines. Keep bounds
  required by the specification. Supervise processes externally.
- Benchmark and profile compilation and execution separately. Count compilation
  triggered by `eval`, `Function` and similar calls as execution.
- Run exhaustion cases, including pinned upstream cases, in `//tests/suites`
  with explicit limits. Keep them out of conformance scores. Test quotas at
  zero, intermediate values and the maximum. Cover suspension, replenishment and
  cancellation.
- Use one JavaScript language configuration across conformance suites. Keep
  fixtures, assertion helpers and host services explicit. Never patch built-ins
  or vary language behavior to satisfy a suite.
- Resolve conflicts in favor of Test262, then JavaScriptCore, then other suites.
  Within Test262, prefer cases outside `staging/`. Ask the user to break ties.
  Record the losing expectation, observation and reason.
- Exclude a required test as invalid only after upstream merges a correction to
  that test. Pin the correction until the suite includes it.
- Maintain [line and branch coverage](.agents/skills/coverage/SKILL.md) above
  99% for the interpreter libraries.
