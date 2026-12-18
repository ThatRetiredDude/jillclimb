# JavaScript persistence compatibility

These files are inputs, not expected output to regenerate on test failure. They
come from actual writers. A file made by editing a version number on today's
output cannot establish compatibility.

## Changing a format

1. Bump the affected version by one. Append an adjacent step to the
   [bytecode](../../../jillclimb/runtime/bytecode/sections/lib.rs) or
   [realm](../../../jillclimb/runtime/snapshot/lib.rs) chain. The build checks
   the number of steps. Keep the old reader's field meanings and limits,
   including verification costs. If a change moves instructions or changes
   storage, migrate saved references and accounting too.
2. Exercise the change with an old file and an observable guest check. Record
   with the previous writer **before** removing it if necessary. Add a case for
   new state rather than editing existing setup programs.
3. From the repository root, run the new writer. It creates new files only.
   Append the new (realm, bytecode) pair to `REALMS` in [test.rs](test.rs) and
   check in the files. On a bytecode bump, pin the outgoing writer's instruction
   count in `migrate_programs`. Never replace an earlier pair.

   ```sh
   mise exec -- bazel run //tests/suites/compatibility:record -- \
     "$PWD/tests/suites/compatibility/fixtures"
   mise exec -- bazel test //tests/suites/compatibility/... \
     //tests/suites/cache:all //tests/suites/bytecode/... \
     //tests/suites/programs:all //tests/suites/snapshot:all \
     //tests/suites/module_jobs:all //bin/web:web_test
   ```

The recorder writes a packed program per bytecode version, a realm per
(snapshot, bytecode) pair and one empty realm per snapshot version. A
bytecode-only bump still needs new populated realms: they contain programs too.
The recorder never overwrites files. In a separate test, `current_writer`
compares the checkpoint and every typed field, including verification work. A
difference requires investigation, not a new baseline.

## Reading a fixture

The [test host](fixture_text/lib.rs) uses canonical TextProto. Start with
[one v22 program](fixtures/regexp-22.textproto) or
[a suspended realm](fixtures/frame_groups/realm-29-24.textproto). For example,
find `owner_id: 4915` in the suspended frames, then look up heap slot 4915 and
environment 5. Slots and programs start at zero. Environment zero is the global
scope.

The [snapshot API](../../../jillclimb/runtime/snapshot/lib.rs) calls `structure`
on readers and writers to announce record boundaries and the name and type of
each field. Positional codecs ignore these events. They do not change the atom
stream, checkpoint, or interpreter versions. Keep the read and write events
symmetric, including on repeated records.

For a named record, `#[derive(Snapshot)]` generates both directions and
`Snapshot::SCHEMA` in declaration order. Add `//build/snapshot_derive` to
`proc_macro_deps` and `//jillclimb/runtime/snapshot` to `deps`. Preserve wire
names with `#[snapshot(rename = "old_name")]`. Unit enum variants require
explicit `#[snapshot(tag = N)]` byte values. Use `#[snapshot(validate)]` and
implement `ValidateSnapshot` for local invariants, as in
[RegExp spans](../../../jillclimb/runtime/builtins/regexp/regexp_record/lib.rs).
Keep checks that need other records in the enclosing reader.

The test host uses the [schema](fixture_text/snapshot.proto) to recover widths
and tags independently of the interpreter. Keep each declaration on one line and
in stream order. For a new field, extend the schema and record a case. Never
reuse an old field name for a different width.

The [packed program view](fixture_text/packed.proto) uses the opcode and operand
names from the interpreter's record declarations. It reconstructs the original
bytes, including padding, rather than encoding a migrated program. Strings
appear next to their slots or constants. Unpaired surrogates use little-endian
UTF-16 bytes; numbers retain all 64 bits. The canonical reader expects the
recorder's field order and line breaks, not arbitrary TextProto formatting. To
check a file with protobuf itself:

```sh
cd tests/suites/compatibility/fixture_text
protoc --encode=jillclimb.fixture.Fixture snapshot.proto \
  < ../fixtures/regexp-22.textproto > /dev/null
```

`frozen_fields` decodes and re-encodes every fixture. Each file pins a SHA-256
of the checkpoint block (through its final newline) followed by the atoms in
order, each prefixed by its one-byte width in bytes and written little-endian.
This catches a change in how the test host interprets an old field. It is
**not** authentication. Only the trusted test host may supply checkpoint data.

Compare [early v22](fixtures/patterns/realm-26-22.textproto) and
[late v22](fixtures/patterns/realm-27-22.textproto) without running the
interpreter:

```sh
cd tests/suites/compatibility/fixtures/patterns
diff -u realm-26-22.textproto realm-27-22.textproto
```

The bytecode version stays at 22 while the verification work changes from 1797
to 1792. The reader accepts both historical charges.

[capture_cost](corpus/capture_cost.raw.js) makes the distinction larger. Its 128
alternatives cost [23416 ticks](fixtures/capture_cost/realm-26-22.textproto) in
the first v22 writer and [7414](fixtures/capture_cost/realm-27-22.textproto) in
the second. The omitted checks alone cost 16002 ticks. The reader stops counting
them once they exceed the claim, but still verifies the whole image and requires
an exact match.

The migration preview and main both wrote v23. Main indexed capture names and
module rows, so its verifier can charge more or less than the preview. For
example, [one module](fixtures/module/bytecode-23.textproto) went from 232 to
[233](fixtures/module/bytecode-23-main.textproto). Reconstruct the old
comparisons from the indexes, never by replaying quadratic scans. Match a single
writer's total for the entire program. Keep only the current cost for admission.
v24 accepts only that cost.

The two v24 writers also differ. Main added a tag for implicit base constructors
and fixed class scope exits. Five packed programs have both variants, e.g.
[preview](fixtures/bindings/bytecode-24.textproto) and
[main](fixtures/bindings/bytecode-24-main.textproto). Keep the original
instructions and class tags. Older writers never emitted the new tag.

Realm v28 added two links to each parked frame slot. Reprice the whole table,
including spare capacity, without raising either memory ceiling. v29 removed the
Intl flag at the end of each heap. The old
[no-Intl configuration](fixtures/no-intl-27.textproto) cannot be resumed without
changing locale behavior. Reject it explicitly; never infer the mode from a
guest-mutable global.

The next writers on main were v30 (`702dba7c`), v32 (`444c4f73`) and v33
(`994636cc`). Main skipped v31. Their fixtures retain the writers' original
atoms, including saved charges for buffer and job slots.

- v30 added three intrinsic roots and captured the realm of adopted cleanup
  callbacks. Recover the originals from built-in identities, never guest
  properties. Reject an ambiguous registration realm.
- v32 recorded mirror owners and pending writes. v33 recorded job sources and
  callers replaced by tail calls into adapters.
- v34 can save a pre-v30 root table without moving object IDs and a protected
  local buffer without inventing a memory owner. Only migration can produce
  these states, so
  [protected_local](fixtures/protected_local/realm-34-24.textproto) saves a
  restored [v29 realm](fixtures/protected/realm-29-24.textproto) before any
  guest code runs.

## Growing the corpus

- Add `corpus/name.raw.js` and `corpus/name.resume.js`. Register
  `script!("name", (snapshot, bytecode))` in [CASES](lib.rs), using the
  **literal first versions** for that input. Run the recorder above. Every
  subsequent writer includes it. Keep [setup.raw.js](setup.raw.js) and the
  existing corpus inputs frozen; bytecode retains the exact source.
- Script setup runs in an isolated realm and must return `true`. Leave
  interesting state live. By default, the writer leaves ready jobs queued. Set
  `drain_before_save` to reach a later suspension point, as in
  [the parked mappers and iterator closes](corpus/staged.raw.js). After restore,
  the test drains the queue, runs the resume script and drains again. Return
  `true` or a diagnostic string. To check work queued by the probe, supply a
  third argument, e.g. [`CHECK_JOBS`](cases/check_jobs.js) as in
  [jobs](corpus/jobs.resume.js). Test observable results, identity, and which
  effects have already happened.
- For a standalone module use a module entry like
  [module.mjs](corpus/module.mjs). If setup needs host capabilities, register a
  realm in `HOST_CASES`. [Shared memory and timed waits](shared/lib.rs) and
  [pending imports and cyclic modules](imports/lib.rs) demonstrate restoring
  host state without rerunning setup.

When auditing a missed branch, trace it back to a writer, not just a decoder
tag. For example, [growth](shared/lib.rs) grants enough memory for a table of
five slots while the three old slots are still live. The old reader incorrectly
assumed that a table with spare capacity always had even length. The probe adds
a fifth closure and checks that the host did not grow the table. Other examples
include [overlapping private registers](corpus/registers.raw.js),
[links between heap records](corpus/links.raw.js),
[cross-realm closures](shared/children.raw.js) and
[a parent suspended after its dependency finished](imports/waiting.mjs).

The [parameters host case](shared/lib.rs) uses verified bytecode that the
compiler does not emit. It moves the call to `inner` in
[parameters.raw.js](shared/parameters.raw.js) ahead of the instruction that maps
`outer`'s arguments, then imports the typed cache and runs the program. The
normal writer saves parameter cells in the opposite order from their scopes. The
[probe](shared/parameters.resume.js) writes through one arguments object and the
other closure, and checks both aliases. The
[reused name](shared/reused_name.raw.js) case uses the same cache adapter to
share a name constant between two assignments to the same register pair. The
[probe](shared/reused_name.resume.js) finishes the suspended assignment without
repeating the first one.

The reader tests import each program two ways: directly from its packed snapshot
and as typed cache records decoded from the original file **before migration**.
They compare the resulting images and verification costs, reload the upgraded
program in a different encoding, and execute the same probes on each copy. When
the wire layout changes, keep the old record decoder in `import_frozen_cache`
for that version. Re-exporting an upgraded program would only test the current
cache importer.

`migrate_programs` and `packed_programs` count stored instruction variants
independently per writer, excluding probes. A stored instruction need not
execute, so check its effects too. `migrate_realms` and `saved_realms` resume
both the original and re-saved realms, checking spent fuel and observable
behavior. They never replay setup.

## Measuring coverage

Run `mise run snapshot-coverage --branches` on x86-64 Linux to test the checker
and enforce line and branch coverage for successful restores. The
[mise task](../../../mise.toml) selects the pinned nightly with
`--config=branch_coverage`. Omit `--branches` for line reports without
enforcement.

The manual [Bazel target](../../../build/coverage/snapshots.bzl)
`//build/coverage:snapshots` runs the tests, merges profiles, renders reports
and (in branch mode) checks exclusions as separate actions. Find the results
under `bazel-bin/build/coverage/snapshots/`. The checker reads only the two
restore maps, the runtime sources and `restore.txt`.

For strict filesystem isolation on x86-64 Linux with user namespaces, run:

```sh
mise exec -- bazel build --config=hermetic --config=branch_coverage //build/coverage:snapshots
```

This requires the project's pinned Linux sandbox. The default sandbox can fall
back to process-wrapper isolation on hosts without namespace support.

Each run produces three profiles of the linked JavaScript runtime:

- `restore.lcov` and `restore/index.html` run only [`restore_only`](test.rs).
  This reads all supported versions in `fixtures/`, including typed cache
  imports of the packed programs. It does not compile or run guest code, save
  anything, or try rejected inputs. Use this profile to audit successful
  restores.
- `migrations.lcov` and `migrations/index.html` measure old inputs only,
  including packed imports, resumption, re-saving, the shared module graph and
  the browser checkpoint. They exclude recording, current-only round trips,
  tighter-limit tests, the shared-memory grant refusal and the unrecoverable v26
  private graph.
- `runtime.lcov` and `html/index.html` also include those extra checks.

None includes `damaged_*` tests or unrelated suites. This is not the
[full branch coverage workflow](../../../.agents/skills/coverage/SKILL.md). Use
misses to find new guest states. Malformed records and host failures need
separate tests; never count a modified file as evidence of successful migration.
Review both outcomes of each short-circuit condition. Count unresolved cases as
gaps and keep the raw counts beside any estimate of what a successful restore
can reach. Do not reuse line-number exclusions across revisions.

### Reviewing a failed check

The [checker](../../../build/coverage_report/main.rs) compares the
`restore_only` LCOV details with an empty profile from the same binary. Every
zero-count line and branch outcome in a reviewed function needs an entry in
[restore.txt](restore.txt). Improving coverage elsewhere cannot offset a miss.
The checker also flags new decoder functions and previously unclassified
functions that ran with partial coverage.

1. Find the reported line in `restore/index.html`. If a supported writer can
   produce the state, add a corpus case and a resume probe. Never edit a saved
   stream to reach it.
2. Otherwise explain why a successful restore cannot take that path. Put the
   exact keys the checker reports before `|` and the reason after it. For
   example, `  3:1 4 | Duplicate IDs abort the load.` covers only outcome 1 at
   offset 3 and the line at offset 4. Offsets start at zero on the function
   declaration. For a derived reader, use the type name and count from the
   `struct` or `enum` line. `@2` means the second definition of the same name in
   that file.
3. Recheck all exclusions when the function changes. Only then use the new
   fingerprint printed by the checker. Remove stale exclusions.

Use `shared` only for general routines outside the reader, with a reason. The
checker recognizes rustfmt-formatted functions, not the full call graph.
Register new restore helpers even if they take no decoder argument. Reviewers
must still check scope and reasons; the checker cannot prove reachability.

## Original writers

| Files in `fixtures/`                                                                            | Writer                                                                                                                |
| ----------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------- |
| `bytecode-18.textproto`                                                                         | `06ad305a`                                                                                                            |
| `bytecode-19.textproto`                                                                         | `42d882fa`                                                                                                            |
| `bytecode-20.textproto`                                                                         | `c4b3397d`                                                                                                            |
| `bytecode-21.textproto`                                                                         | `566ca615`                                                                                                            |
| `realm-26-22.textproto`, `regexp-22.textproto`                                                  | `87f6685b` (original web demo)                                                                                        |
| `bytecode-22.textproto`, `realm-27-22.textproto`                                                | `76834b04` writer                                                                                                     |
| `bytecode-23.textproto`, `realm-27-23.textproto`, `no-intl-27.textproto`, `module-23.textproto` | Migration preview (`5b47b8fd`); the standalone module interns the last two `var x` binding IDs via typed cache import |
| `bytecode-23-main.textproto`, `realm-28-23.textproto`                                           | `c3a51569`; store the second packed image only where it differs                                                       |
| `realm-29-23.textproto`                                                                         | `6db3df6d`                                                                                                            |
| `bytecode-24.textproto`, `realm-29-24.textproto`                                                | First writer after reconciling both v23 costs                                                                         |
| `empty-26.textproto` through `empty-29.textproto`                                               | `87f6685b`, `76834b04`, `c3a51569`, `6db3df6d` respectively; no embedded programs                                     |
| Subdirectories of `fixtures/`                                                                   | Same writers as above, except `dynamic/bytecode-22.textproto` and `patterns/bytecode-22.textproto` use `87f6685b`     |

The first 21 programs have packed files from every bytecode version.
[bindings](corpus/bindings.raw.js), [callbacks](corpus/callbacks.raw.js),
[capture_cost](corpus/capture_cost.raw.js), [cursors](corpus/cursors.raw.js),
[precision](corpus/precision.raw.js) and [styles](corpus/styles.raw.js) start at
v22. Every realm/bytecode pair has those 27 programs and 12 host cases,
including reordered parameters, a protected buffer with a separate wait beyond
the clock's range, and a settled module graph.
[The single-unit generator argument](corpus/unit_argument.raw.js),
[capture lookups](corpus/indexed_names.raw.js) and
[module aliases](corpus/module_rows.mjs) start at realm v27 with bytecode v23.
The first v24 writer also covers
[interleaved parked programs](corpus/frame_groups.raw.js) and
[shared validation keys](corpus/validation.raw.js).

Later additions start at their literal first versions in [lib.rs](lib.rs). To
backfill a case, build the recorder against the original interpreter revision in
a separate directory. For v18–21 record only the packed program. Keep the exact
source and compilation options, including the host-supplied strict flag for
[strict.raw.js](corpus/strict.raw.js).

The packed program tests start with v18. The realm promise starts with v26,
which embedded v22 programs. There was no v26 release with earlier bytecode. The
v22 regular expression case uses three alternatives with the same capture name.
Two v22 writers charged different amounts for this pattern. Both exact amounts
must verify, not an arbitrary upper bound. The two old
[patterns](corpus/patterns.raw.js) realms retain the same program with different
verification charges. The [dynamic](corpus/dynamic.raw.js) realms exercise the
older encoding of guest-generated source with unpaired surrogates.

The first conversion from tagged varints preserved each width and value. For the
TextProto conversion, the reader labeled the original atoms before migration. No
historical fixture came from re-exporting a restored realm. Both v22 writers
retain their original verification work.

Two [module fixtures](../module_jobs/test.rs) from `87f6685b` cover shared and
private import graphs. The [browser test](../../../bin/web/test.rs) uses the
same writer's `JILLWEB1` checkpoint after the third starter cell, including the
original console callback. Its TextProto fixture preserves the browser header
fields. The test reconstructs the original browser transport before calling the
real REPL loader.
