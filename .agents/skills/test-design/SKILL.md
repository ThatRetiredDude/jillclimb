---
name: test-design
description: Choose a suite and assertions for jillclimb or willclimb when fixing a bug, adding behavior or checking whether existing tests catch a regression.
---

## Choose the test surface

Follow the [testing policy](../../../AGENTS.md#testing). Use the highest-level
interface where you can trigger the failure and observe its consequences.

- For language behavior, look for an upstream assertion first. If one is
  missing, add a small JavaScript or WAT program to the nearest suite.
- For grants, scheduling or injected faults, drive the guest from Rust with an
  existing test host.
- For a Rust API restriction, use a
  [paired compile-fail test](../../../tests/suites/send_futures/clients/test.rs).
  Change one thing in a valid client and check the expected compiler error.
- For an invariant the guest and embedder cannot expose, test the component
  directly in `//tests/suites`.

## Check what existing tests catch

Read the assertion. To check a suspected gap, briefly break the invariant and
see which tests fail for the intended reason. Undo only that change and rerun.

Add a regression case if it catches a distinct failure. Verify that it fails
without the fix and passes with it. See [conformance](../conformance/SKILL.md)
for upstream results and [coverage](../coverage/SKILL.md) for untested paths.

## Choose assertions for the change

- Guest semantics — distinguish compile errors, guest throws, traps and host
  faults. Check values, exception identity and the order of visible effects.
- Suspension — run from the same state uninterrupted and with
  [minimum grants](../../../tests/suites/fuel_pump/guest_work.rs). Compare
  results and fuel spent. Check that each effect happens once.
- Recovery — after refusal, cancellation or dropping a pending future, check
  which effects remain, what storage was released and whether retry is allowed.
- Persistence — run the same guest code fresh and cached, or continue from
  original and restored state. Check what the receiving host allows.
- Generated inputs — check a property or compare with an independent
  implementation. Report the failing input and any seed. Use trusted, bounded
  programs with
  [native engines](../../../tests/suites/oracles/differential_test.rs).

## Write the case

Keep guest source out of Rust literals. Put each program in a named `.js` or
`.wat` file under `cases/` or `<name>_cases/`. Avoid the target name because
Bazel puts the binary and inputs in the same tree. Declare the files in the
target's [`compile_data`](../../../tests/suites/object_builtin/BUILD.bazel) and
load them with
[`include_str!`](../../../tests/suites/object_builtin/embedding_test.rs). Use
`.raw.js` or `.raw.wat` only when formatting would break the test or the
formatter cannot parse the input. For parameters, including literal carriage
returns, use `.js.in` or `.wat.in` and supply the values from Rust.
`mise run format` skips both kinds.

For a compiler rejection, write two complete Rust clients in `<driver>_cases/`.
Pass them to `check` with `include_str!`. `compile_fail_test` declares the
directory's Rust sources as compile data. Start the control (`.pass.rs`) with
`//@ check-pass` and the rejected client (`.fail.rs`) with `//@ check-fail`. On
the next line of the rejected client, mark the changed columns with
`//@ diagnostic-span: 5..20` (one-based, exclusive end). Keep the rest of the
program identical. Directly below the changed line, write `//~^ ERROR E0382`
with the expected code or exact macro message. For two distinct sites on that
line, add `//~| ERROR E0382`. `mise run format` skips these files to preserve
the marked columns.

Prefer a separate case for new behavior. Reuse existing hosts and helpers. Ask
before adding mocks, test-only helpers or custom fixtures. Leave test timeouts
to the runner.
