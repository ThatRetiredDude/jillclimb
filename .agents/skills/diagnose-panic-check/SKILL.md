---
name: diagnose-panic-check
description: Trace a JavaScript interpreter panic-check failure to its Rust caller and verify the fix on Linux.
---

## Find the retained panic path

```sh
bazel build //jillclimb:panic_check //build/panic_check:controls
```

The [Linux link check](../../../build/panic_check/link.sh) builds optimized code
with overflow checks and `panic=abort`. It omits the panic handler. LLD's
reference chain shows which calls still need it, even if no guest can trigger
them.

The first interpreter caller in the chain is a good place to look for indexing,
arithmetic or a library call that can panic. A fix makes the operation fallible
or proves its bounds to the compiler. Both targets should pass without new
exemptions. Never run the link output.

## What a pass covers

The check retains emitted external symbols and the generic APIs instantiated by
the [test host](../../../build/panic_check/witness.rs). It cannot cover every
host type, stack exhaustion or machine traps.

Only two compiler-generated guards are exempt. They panic when a caller polls an
async function after completion or panic. The controls check both exemptions and
reject other panic paths. An incorrect poll in the interpreter itself can still
pass the link check.
