---
name: snapshot-versioning
description: Use when changing or reviewing bytecode, caches, runtime snapshots or language semantics that affect restored behavior. Covers breaking changes, saved verification costs, storage accounting, version bumps, migrations, compatibility fixtures and restore coverage.
---

## Identify breaking changes

Check whether the new reader can verify, restore and resume old output. A change
can break compatibility without changing the bytes. Check instruction semantics,
saved verification costs, object IDs and charges for live storage. Verify caches
against the exact source and compilation options.

Support snapshots between top-level executions. Let the host choose the
encoding. Preserve spent fuel and charge no guest fuel for saving or restoring.
Under the same limits and grants, a restored instance must behave like one that
was never snapshotted.

## Version and migrate

- Write only the current version. Keep every JavaScript
  [bytecode writer](../../../jillclimb/runtime/bytecode/sections/lib.rs) from
  v18 and every [realm writer](../../../jillclimb/runtime/snapshot/lib.rs) from
  v26 readable. Never raise these floors to make a change pass. Other formats
  require an exact version match unless they define migrations.
- For each breaking change, bump the affected version by one and declare the
  adjacent migration beside the persisted types. Reconcile version numbers with
  main before landing.
- Run the full chain on import and restore, including nested programs. Never
  recompile source, replay scripts, infer grants or bypass current verification.
  Explicitly reject unknown versions and invalid or unauthorized state.

## Verify JavaScript compatibility

- For each new writer, record the entire
  [compatibility corpus](../../../tests/suites/compatibility/README.md#changing-a-format).
  A bytecode bump also needs new realm fixtures with embedded programs. Keep old
  inputs and fixtures unchanged. Never replace a fixture to fix a same-version
  writer mismatch.
- When extending language semantics or bytecode, add a compatibility case if the
  change affects behavior that can survive a snapshot. Exercise that behavior
  after restore, even when the encoding and restore paths are unchanged.
- Add a setup and resume probe for each new persisted state. Every current
  instruction must occur in a saved program. Run the suite against every
  supported version before landing.
- Keep `restore_only` at 100% line and branch coverage of successful restores.
  Run `mise run snapshot-coverage --branches` on x86-64 Linux. Extend the corpus
  for reachable gaps. Justify every exclusion in
  [restore.txt](../../../tests/suites/compatibility/restore.txt).
