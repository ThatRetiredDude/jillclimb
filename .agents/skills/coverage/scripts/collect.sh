#!/usr/bin/env bash
# Keep the object inventory, LLVM tools and profiles on the same configuration.
set -euo pipefail
config=branch_coverage
scope=full
for arg in "$@"; do
    case "$arg" in
        --lines-only) config=source_coverage ;;
        --project-only) scope=project ;;
        *) echo "usage: $0 [--lines-only] [--project-only]" >&2; exit 2 ;;
    esac
done
cd "$(git rev-parse --show-toplevel)"
status=$(git status --porcelain)
if [ -n "$status" ]; then
    echo "coverage collection requires a clean checkout" >&2
    exit 1
fi

evidence=$(mktemp -d)
echo "Writing $scope $config results to $evidence"
git rev-parse HEAD 'HEAD^{tree}' > "$evidence/revision"
git ls-files -- '*.rs' > "$evidence/tracked.txt"
run=$(cat /proc/sys/kernel/random/uuid)
echo "$run" > "$evidence/run.txt"

bazel build //build/coverage:collect //build/coverage_report
cp bazel-bin/build/coverage/collect bazel-bin/build/coverage_report/coverage_report "$evidence/"
bazel query 'labels(crate_root, labels(lib, kind("_boundary", //...)))' > "$evidence/roots.txt"
objects='kind("^(rust_test|rust_binary|_boundary) rule$", //...) except attr(tags, "manual", //...)'
selection=//...
if [ "$scope" = project ]; then
    upstream='tests(//tests/conformance:all_suites + //tests/conformance/additional:all_suites)'
    bazel query "$upstream" > "$evidence/upstream.txt"
    objects="($objects) except $upstream"
    bazel query "(tests(//...) except attr(tags, manual, //...)) except $upstream" \
        > "$evidence/first-party.txt"
fi
bazel query "$objects" > "$evidence/targets.txt"
if [ "$scope" = project ]; then
    sort -u "$evidence/targets.txt" "$evidence/first-party.txt" > "$evidence/selected.txt"
    selection="--target_pattern_file=$evidence/selected.txt"
fi
# Configure only selected artifacts. A wildcard would resolve toolchains for
# excluded manual targets before cquery can apply the tag filter.
objects="set($(cat "$evidence/targets.txt"))"
bazel cquery --config="$config" --output=starlark --starlark:file=build/coverage/inventory.star \
    "$objects" > "$evidence/objects.tsv"
bazel build --config="$config" //build/toolchains:coverage_tools
cp bazel-bin/build/toolchains/coverage_tools.versions "$evidence/"
bazel test --nocache_test_results --config="$config" --invocation_id="$run" \
    --test_env=JILLCLIMB_COVERAGE_RUN="$run" --build_event_json_file="$evidence/events.json" \
    "$selection"
"$evidence/collect" "$evidence"
git rev-parse HEAD 'HEAD^{tree}' | cmp - "$evidence/revision"
status=$(git status --porcelain)
if [ -n "$status" ]; then
    echo "checkout changed during coverage collection" >&2
    exit 1
fi

lines=0
"$evidence/coverage_report" "$PWD" "$evidence" > "$evidence/lines.tsv" || lines=$?
echo "Line report exit $lines"
if [ "$config" = branch_coverage ]; then
    branches=0
    "$evidence/coverage_report" "$PWD" "$evidence" --branches > "$evidence/branches.tsv" || branches=$?
    echo "Branch report exit $branches"
    test "$branches" = 0
fi
test "$lines" = 0
