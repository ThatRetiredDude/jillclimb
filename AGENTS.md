# Working on Jillclimb

## Development

- Manage development tools through mise and Bazel. With mise active, run
  `bazel test //...` to build and test. Run
  `mise run format` to apply rustfmt and buildifier throughout the checkout.
- Use the macros in `build/rust.bzl`. Keep libraries small and dependencies
  narrow so a change rebuilds as little as possible. Use no third-party Rust
  dependencies.
- Keep project constraints here, external constraints in code comments,
  executable requirements in tests and operational procedures in skills.
  Do not add standalone documentation or comments about rejected approaches.

## Rust

- Present public traits first, then primary types in order of importance,
  then helpers. Keep impls with their type. Put constructors first, other
  inherent impls from most to least generic next, and trait impls last.
  Put error types after their users.
- Prefer imperative control flow, nominal types, small interfaces and minimal
  visibility. Give related behavior to the type that owns it. Review for
  duplication, unnecessary abstractions and invalid representable states.

## Interpreter

- Preserve observable ECMAScript semantics. Compile to compact bytecode for
  modern 64-bit processors. Design opcode handlers to allow future
  direct-threaded dispatch using guaranteed tail calls without growing the
  native stack. Avoid speculative optimizations.
- Make the interpreter generic over an embedder-supplied runtime trait. Use
  associated types for locks and other host services. Top-level evaluation
  and host extension points must support async/await. Suspend without blocking
  an OS thread or holding a lock or mutable borrow across an await.
- Isolate untrusted scripts in-process. Keep execution deterministic by
  default. All I/O, clocks, entropy, module access, scheduling and other
  external or nondeterministic effects require explicit capabilities from
  the embedder. Prevent recursive host re-entry.
- Bound execution, memory, guest call depth and jobs. Exhaustion must stop
  execution and be uncatchable by guest code. Account for work and allocations
  across parsing, compilation, evaluation, host suspension and job processing.
- Use bounded explicit stacks. Eliminate recursion throughout the interpreter,
  including mutual calls, traversal and destruction.
- Design for panic freedom. Allocate fallibly and reserve wrapping arithmetic
  for specified modular behavior. Handle every failure mode explicitly with
  granular error types. Implement `Display` and `core::error::Error`, preserve
  error sources and distinguish guest exceptions, invalid input or state,
  host failures and terminal resource exhaustion.
- Support snapshots only between top-level evaluations. Preserve all guest
  state, including heap identity, closures, modules, pending jobs and remaining
  budgets. Let embedders choose the format. Validate restored state and
  explicitly rebind host capabilities.

## Testing

- Prefer integration tests through the public API and the conformance embedder.
  Document the invariant each test protects. Exercise cancellation and resource
  exhaustion. Check that restoring a snapshot preserves observable behavior.
- Compare trusted probes with the pinned test-only engines. Use seeded
  simulations to reproduce inputs, host responses and scheduling. Minimize
  disagreements, consult the specification and add regression tests.
