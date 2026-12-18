---
name: conformance
description: Assess jillclimb conformance results, investigate mismatches, compare engines or update pinned suites such as Test262.
---

## What counts as a result

Each case counts once per profile. A timeout, crash or missing observation earns
no credit, even when the test expects a throw. Scored hosts have no guest
quotas, optional language limits or request deadlines.

[JavaScript exhaustion tests](../../../tests/suites/limited_host/test.rs) run
pinned Test262, JavaScriptCore, Duktape and Hermes scripts outside the scored
inventories. [Fuel and cancellation](../../../tests/suites/threads/test.rs) also
belong in integration tests.

## Generate a report

`bazel test -c opt //tests/conformance:test262` checks the Test262 baseline.
`--config=strict` changes grading only. It preserves the language mode, script
or module goal and host services.

For a fresh strict report across all suites, use a clean checkout on Linux with
`/usr/bin/prlimit` and the pinned Bazel on `PATH`.

```sh
bazel run //tests/conformance:report -- --fresh \
  --commit "$(git rev-parse HEAD)" --output /tmp/conformance.json
```

Exit 3 means the report is complete but a grade failed. An incomplete run leaves
any old report in place. The demo's `//tests/conformance/report:summary` build
can reuse unchanged shards.

The report records the supplied commit, start time, cached shard count and
profile results. Public case details include the ID, verdict and any reason.
Keep raw observations private. Record the tree, local changes and flags
separately.

Profiles overlap. Report each profile's passes over its required cases
separately from its grade. Both modes fail on `FAIL` and `XPASS`. Strict also
fails on `XFAIL`. An unexpected pass still counts as a raw pass.

- Test262 scores staging and unfinished proposals separately from required
  cases. A variant in both groups counts once, under staging. Staging cases can
  fail the grade. `PROPOSAL_FAIL` is informational in both modes. An interrupted
  proposal is an error.
- Wasm Core counts fresh and cached assertions once. Their totals must match and
  be nonzero. [Stack exhaustion](../../../tests/suites/willclimb/exhaustion.rs)
  runs separately under `//tests/suites/willclimb:exhaustion`. The Wasm JS API
  score counts the pinned subtests only.

Graded JavaScript runs only in the interpreter. Shell directives in fixtures
never authorize host commands. On Linux x86-64, `--comparisons /tmp/peers.json`
adds private peer observations for misses, including those in staging and
proposals. Native shells have host access, so use reviewed inputs or an isolated
environment. Peer results never affect grades.

## Compare supplemental runs

To compare all
[supplemental profiles](../../../tests/conformance/additional/profiles.bzl)
without cached results, run both suites. For one profile, use its package label
and strict target, e.g. `//tests/conformance/additional/acorn` and
`//tests/conformance/additional/acorn:acorn_strict`.

```sh
bazel test -c opt --keep_going --nocache_test_results //tests/conformance/additional:all_suites
bazel test -c opt --keep_going --nocache_test_results //tests/conformance/additional:all_strict
```

Use a separate `--build_event_json_file` per run to locate every shard,
including failures. Save the outputs before rerunning a label. For each profile,
combine the shards' `results.tsv` files in ordinal order with one header. Expect
the pinned number of rows, consecutive ordinals from zero and byte-for-byte
agreement between runs.

Keep event files private. They can contain credentials. Leave downloaded
SpiderMonkey and JavaScriptCore sources out of the checkout and shared
artifacts.

## Review a mismatch

Find shard logs and `test.outputs` under `bazel-testlogs/tests/conformance`. For
an interrupted supplemental group, check `worker-<first ordinal>.log`. The
worker's partial replies earn no credit. The next group starts in a fresh
worker. A `disputes.tsv` entry explains a disputed result already counted in
`results.tsv`.

List exact IDs for engine bugs in `known_failures`. A
[reviewed exception](../../../tests/conformance/exceptions.bzl) pairs the case
ID and exact escaped observation from `results.tsv` with a verifiable reason.
Both modes must reproduce the observation with the original language mode and
host grants. Matched reasons appear in `exceptions.tsv`.

| Verdict        | Evidence                                                                                                                         | Effect on required cases |
| -------------- | -------------------------------------------------------------------------------------------------------------------------------- | ------------------------ |
| `CONFLICT`     | Opposing test or standard and the [precedence rule](../../../AGENTS.md#testing)                                                  | Miss                     |
| `EXCEPTION`    | Reason for accepting the gap                                                                                                     | Miss                     |
| `INVALID_TEST` | Verified upstream fix for this required case, merged but absent from the pin. `merged_corrections` records the full commit hash. | Excluded                 |

A skipped assertion earns no credit. For a missing Test262 prerequisite, only
`ok missing` with the exact reason from `unsupported_matches.tsv` can match an
exception. A throw cannot.

For supplemental cases that depend on engine-specific wording, follow the
[diagnostic policy](../../../tests/conformance/additional/suite.bzl).
`IMPLEMENTATION_DETAIL` and `INVALID_TEST` cases run but stay outside the
required count and peer replay.

## Refresh Test262

The [baseline and inventory](../../../tests/conformance/BUILD.bazel) reflect the
new [pin](../../../tests/conformance/upstreams.MODULE.bazel). The
[runner](../../../tests/conformance/test262.rs) cites the TC39 registry revision
used to classify proposals. Stage 4 features count as standard even if Test262's
labels lag.

The runner checks counts and ID digests for its full inventory and for
proposals, including those in staging. Only the aggregate report checks
`staging_count`. A pin that includes a fix such as the
[block function correction](https://github.com/tc39/test262/pull/5112) no longer
needs that exception, its merged commit entry or its paired control.

Unicode updates affect casing, properties, normalization, segmentation and
collation. Time-zone transitions and backward aliases have separate pins.
