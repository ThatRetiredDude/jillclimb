#!/usr/bin/env bash
# From a clean detached worktree at each revision in writers.tsv, run
# bash "$modern/tests/suites/snapshot_history/nested/history/replay.sh"
# after the locked setup. The temporary host target uses unmodified
# interpreter sources. Its output contains typed payloads only.
set -euo pipefail
dir="$(cd -- "$(dirname -- "$0")" && pwd)"
test -z "$(git rev-parse --show-prefix)"
test -z "$(git branch --show-current)"
test -z "$(git status --porcelain)"
ordinal=$(git rev-list --count --first-parent c6f0a69..HEAD)
row=$(awk -F '\t' -v n="$ordinal" '$1 == n {print}' "$dir/writers.tsv")
read -r writer revision tree client count digest _ <<<"$row"
test "$writer" = "$ordinal"
test "$(git rev-parse HEAD)" = "$revision"
test "$(git rev-parse HEAD^{tree})" = "$tree"
export PATH="$(dirname "$(mise which bazel)"):$PATH"
unset TMPDIR
test "$(bazel --version)" = "bazel $(cat .bazelversion)"

case $writer in
    736|737|740|757) kind=temporal; deps='"//jillclimb/temporal", "//jillclimb/temporal_record"' ;;
    994|1189) kind=iterator; deps='"//jillclimb/iterator_state", "//jillclimb/value"' ;;
    *) exit 1 ;;
esac
pkg=jillclimb/nested_history_probe
mkdir "$pkg"
trap 'rm -f -- "$pkg/BUILD.bazel" "$pkg/probe.rs"; rmdir -- "$pkg"' EXIT
cat > "$pkg/BUILD.bazel" <<BUILD
load("//build:rust.bzl", "host_test")

host_test(
    name = "jillclimb_nested_history_probe",
    src = "probe.rs",
    deps = ["//jillclimb/policy", "//jillclimb/snapshot", $deps],
)
BUILD
{
    cat "$dir/producer/driver.in"
    echo
    cat "$dir/producer/$kind.in"
    case $writer in
        994) printf '\nfn buffered() -> Vec<iterator_state::State> {\n    Vec::new()\n}\n' ;;
        1189) echo; cat "$dir/producer/buffered.in" ;;
    esac
} > "$pkg/probe.rs"
echo "$client  $pkg/probe.rs" | sha256sum -c -
bazel test --nocache_test_results "//$pkg:all"
output="bazel-testlogs/$pkg/jillclimb_nested_history_probe/test.outputs/records.txt"
test "$(wc -l < "$output")" = "$count"
echo "$digest  $output" | sha256sum -c -
cmp "$output" "$dir/$writer.txt"
