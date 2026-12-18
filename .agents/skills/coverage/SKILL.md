---
name: coverage
description: Collect and audit Rust line and branch coverage for the jillclimb and willclimb interpreters, extensions and shared libraries.
---

## Choose what to measure

Use `branch_coverage` on x86-64 Linux to check both
[coverage targets](../../../AGENTS.md#testing). It selects a pinned nightly and
matching LLVM tools. Stable `source_coverage` on 64-bit Linux measures lines
only. Missing branch maps mean the branch result is unavailable, even at 100%
line coverage.

## Collect one run

Collection needs a clean, trusted checkout, pinned tools, a clean loader
environment and several GiB of free disk space. Run from the checkout root.

```sh
.agents/skills/coverage/scripts/collect.sh
```

The [script](scripts/collect.sh) prints the evidence directory. It saves
uninstrumented reporting tools, then uses one configuration for the object
inventory, LLVM tools and uncached tests. The invocation ID ties each profile to
this run.

- The default includes upstream suites. If upstream failures block collection,
  `--project-only` omits those suites. Label the result **project tests only**
  and keep `upstream.txt`. Both scopes include every interpreter library.
- `--lines-only` selects stable Rust and omits the branch report.

## Audit the result

The [reporter](../../../build/coverage_report/main.rs) returns 0 above 99%
overall and in every code-bearing library, 1 for a shortfall, 2 for missing or
ambiguous maps and 3 for rejected input. Report each tree and the total. A
sealed declarations-only library has no percentage.

- Preserve the checkout, configured binaries and archives, test logs, raw
  profiles and child receipts before rebuilding. The evidence directory refers
  to files in Bazel outputs. Keep the transcript and events private.
- Match the effective flags, graph, actions and logs to the
  [collector](../../../build/coverage/collect.rs) inventory and digests. Check
  each parent’s process launches against child receipts and profiles, including
  nested launches and test peers. A child killed before the launcher starts
  leaves no receipt. Lints still have to pass.
- Reconcile `functions/*/profiles.txt` with `profiles.txt`. For shared
  functions, match spans and sum counts across partitions. Check totals against
  LCOV `FN` and `FNDA`. Compare linked, empty and archive-only maps to source
  roots. List unmapped sources and ranges separately from misses.
- Count distinct mapped lines and unmerged branch outcomes. LLVM summaries can
  take the best instantiation while LCOV combines hits. Folded decisions may
  appear only in file-level JSON. Compare full spans and repeated occurrences
  across JSON and LCOV. A `match` can lack a counter. Withhold the branch result
  on unresolved differences, including `branch-line-unmapped`. A line hit cannot
  establish an outcome.

Run the ordinary build, tests and strict conformance checks separately at the
same revision. When changing the nightly pin, update the distribution hashes,
target standard library, Clippy and LLVM tools together. Check both toolchains
and the [empty-profile control](../../../build/toolchains/check_sysroot.bzl).

## Inspect a single decision

Run this separately to see both outcomes of the
[grant check](../../../tests/suites/realm_permission/test.rs). The test
exercises denial and cancellation under both policies. A retry after a terminal
stop must skip the callback.

```bash
set -eu
out=$(mktemp -d)
run=$(cat /proc/sys/kernel/random/uuid)
bazel build --config=branch_coverage //build/toolchains:coverage_tools
bazel test --config=branch_coverage --nocache_test_results --invocation_id="$run" \
    --test_env=JILLCLIMB_COVERAGE_RUN="$run" //tests/suites/realm_permission:permission_test
client=tests/suites/realm_permission/permission_test
raw=$PWD/bazel-testlogs/$client/test.outputs/llvm
(cd "$raw" && sha256sum -c SHA256SUMS)
(cd bazel-bin && sha256sum -c "$raw/programs.sha256")
tools=bazel-bin/build/toolchains
"$tools/llvm-profdata" merge --failure-mode=any -sparse "$raw"/*.profraw -o "$out/test.profdata"
"$tools/llvm-cov" show --compilation-dir="$PWD" --show-branches=count \
    -instr-profile="$out/test.profdata" "bazel-bin/$client" jillclimb/runtime/policy/lib.rs
```
