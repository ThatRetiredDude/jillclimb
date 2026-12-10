# Rust branch maps

Use `--config=branch_coverage` on x86-64 Linux. This opt-in configuration
selects a dated Rust nightly, enables source and branch instrumentation for
targets and uses the corresponding Rust distribution of LLVM tools. Build
tools use the same compiler without instrumentation. The stable configuration
remains available with `--config=source_coverage`.

Follow the [source coverage workflow](collect.rs) on a clean checkout.
Replace `--config=source_coverage` with `--config=branch_coverage` on the
inventory query, coverage tool build and uncached tests together. Keep the
initial build of the reporting tools uninstrumented. Use a fresh evidence
directory for each run, including its compiler and LLVM versions, input
hashes, exports, test logs, raw profiles and child process records.

The core-only checks compile a separate object and verify that its empty map
contains both outcomes of each short-circuit condition. This control never
enters the interpreter inventory. The coverage tool build checks the LLVM
release, Rust commit and loaded LLVM and zlib bytes against the compiler.
Use a clean loader environment for collection. When updating the pin, update
the channel date, distribution hashes, target standard library, Clippy and
LLVM tools together. Recheck the compiler actions and both toolchains.

## Measure project tests separately

An upstream test with a failed or missing action cannot produce complete
coverage evidence. To measure the project tests while running conformance
separately, replace the object query and test selection in
[the workflow](collect.rs) with the following. Keep the full inventory of
interpreter sources and the same invocation ID, compiler and collector.

```sh
upstream='tests(//tests/conformance:all_suites + //tests/conformance/additional:all_suites)'
objects='kind("^(rust_test|rust_binary|_boundary) rule$", //...) except attr(tags, "manual", //...)'
bazel query "$upstream" > "$evidence/upstream.txt"
bazel query "($objects) except $upstream" > "$evidence/targets.txt"
bazel query "(tests(//...) except attr(tags, manual, //...)) except $upstream" \
    > "$evidence/first-party.txt"
cat "$evidence/targets.txt" "$evidence/first-party.txt" | sort -u > "$evidence/selected.txt"
bazel cquery --config=source_coverage --output=starlark \
    --starlark:file=build/coverage/inventory.star "set($(cat "$evidence/targets.txt"))" \
    > "$evidence/objects.tsv"
bazel test --nocache_test_results --config=source_coverage --invocation_id="$run" \
    --test_env=JILLCLIMB_COVERAGE_RUN="$run" --build_event_json_file="$evidence/events.json" \
    --target_pattern_file="$evidence/selected.txt"
```

Keep the upstream list with the report. Label the result as project-test
coverage. The source inventory covers both interpreters, extensions and
their shared libraries. Report each tree separately and include every
library in the aggregate.

## Reproduce a live decision

For a focused check of grant and cancellation ordering, run the existing
realm permission client in a separate checkout or before the full run.

```sh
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
"$tools/llvm-cov" show --compilation-dir="$PWD" --show-branches=count -instr-profile="$out/test.profdata" \
    "bazel-bin/$client" jillclimb/runtime/policy/lib.rs
```

Inspect both directions of the grant predicate. The client exercises denial
and cancellation during authorization under both policy presets. The retry
after a terminal stop must skip the grant callback.

## Interpreting the exports

Treat branch coverage as unverified until the complete inventory, profiles
and decision maps reconcile. LLVM can summarize a generic function using
the most outcomes covered by one instantiation while LCOV rows combine
hits across instantiations. Folded decisions can remain in the JSON file
array yet disappear from the function export and LCOV. Some control flow,
including a Rust `match`, may have no dedicated counter. Keep these cases
visible. Preserve the raw summaries, counts, function identities and full
source spans. Check empty and archive-only maps as well as linked objects.
Never infer hits from line coverage or award credit for missing maps.
