---
name: diagnose-panic-check
description: Trace a retained Rust panic path in jillclimb, willclimb or their WebAssembly bridge and verify the fix on Linux.
---

## Find the retained panic path

On Linux, building a public interpreter library or the bridge runs its
[link check](../../../build/panic_check/link.sh). The following build checks all
three.

```sh
bazel build //jillclimb:panic_check //willclimb:panic_check //extensions/wasm:panic_check
```

Each link uses optimized code, overflow checks and `panic=abort` with no panic
handler. LLD shows the chain of calls that still needs the handler. The first
interpreter caller often reveals an unchecked operation or a bound the compiler
can no longer prove after suspension. A retained check alone does not show that
a guest can trigger it.

A fix makes the operation fallible or proves its bounds to the compiler. All
links should pass without new exemptions. Never run the link output.

## What a pass covers

Each check retains the interpreter libraries’ emitted external symbols and
instantiates generic APIs with a concrete host. The
[JavaScript](../../../build/panic_check/witness.rs) and
[WebAssembly](../../../build/panic_check/wasm_probe/lib.rs) checks run
independently. The [bridge](../../../build/panic_check/bridge_probe/lib.rs) also
covers installation, dispatch, snapshots and rebinding.

Other host types, stack exhaustion and machine traps are outside the check. Only
two compiler-generated guards are exempt. They panic on polling an async
function after completion or panic, so an incorrect poll in the interpreter can
still pass. Each link depends on `//build/panic_check:controls`, which tests the
exemptions and requires other panic paths to fail the link.
