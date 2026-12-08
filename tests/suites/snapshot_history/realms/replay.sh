#!/bin/bash
# From a disposable, clean worktree of a commit listed in versions.tsv:
#   bash /path/to/modern/tests/suites/snapshot_history/realms/replay.sh
# This adds a historical test host. At 796 it also formats the two affected
# files and verifies that the resulting diff matches the recorded overlay.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
test "$PWD" = "$(git rev-parse --show-toplevel)"
test -z "$(git status --porcelain)"
base=c6f0a69eb59a735e326c8fb49eee1a98b8edcf8b
sha="$(git rev-parse HEAD)"
git merge-base --is-ancestor "$base" HEAD
ord="$(git rev-list --count --first-parent "$base..HEAD")"
IFS=$'\t' read -r version first writer commit bytecode overlay < <(
    awk -v n="$ord" '$3 == n' "$here/versions.tsv"
)
test "$writer" = "$ord"
test "$commit" = "$sha"
git merge-base --is-ancestor "$first" "$sha"
grep -Fxq "const SNAPSHOT_VERSION: u32 = $version;" jillclimb/vm/lib.rs
grep -Fxq "pub const BYTECODE_VERSION: u32 = $bytecode;" jillclimb/bytecode/lib.rs
test "$(bazel --version)" = "bazel $(cat .bazelversion)"
unset TMPDIR
if [[ "$overlay" == format ]]; then
    test "$ord" = 796
    mise run format
    git diff --no-ext-diff --no-color --full-index -U1 | cmp "$here/796/formatter.diff" -
else
    test "$overlay" = none
fi
d=conformance/early_history
mkdir "$d"
cp "$here/writer.producer" "$d/history.rs"
example=conformance/snapshot_examples
if [[ -e $example/lib.rs ]]; then
  extra='        "//conformance/snapshot_examples",'
else
  # The two original codecs were private to round_trip.rs.
  extra=''
  sed -i '/^use std::fmt::Write;/i use std::collections::TryReserveError;\nuse std::io::{Error, ErrorKind};' "$d/history.rs"
  sed -i 's/^use snapshot_examples.*/use jillclimb::SnapshotWriter;/' "$d/history.rs"
  sed -n '/^#\[derive(Clone, Copy)\]/,/^\/\/\/ Both formats resume/{ /^\/\/\/ Both formats resume/!p; }' "$example/round_trip.rs" >"$d/codec.tmp"
  cat >>"$d/codec.tmp" <<'RUST'

impl Output {
    fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}
RUST
  sed -i "/^use jillclimb::SnapshotWriter;/r $d/codec.tmp" "$d/history.rs"
  rm "$d/codec.tmp"
fi
cat >"$d/BUILD.bazel" <<BUILD
load("//build:rust.bzl", "host_test")

host_test(
    name = "jillclimb_history_writer",
    src = "history.rs",
    compile_data = ["cases.tsv", "ordinal"],
    deps = [
        "//conformance/host",
$extra
        "//jillclimb",
    ],
)
BUILD
for type in 'BufferSlot<Vec<u8>>' 'CollectionSlot' 'SuspensionSlot<jillclimb::Activation, Vec<Value>>'; do
  name="${type%%<*}"
  if grep -qw "$name" jillclimb/lib.rs; then
    sed -i "/(\"Value\", size_of/a\\        (\"$name\", size_of::<jillclimb::$type>())," "$d/history.rs"
  fi
done
cp "$here/cases.tsv" "$d/cases.tsv"
echo "$ord" >"$d/ordinal"
bazel run @rules_rust//tools/upstream_wrapper:rustfmt -- --config-path rustfmt.toml --config skip_children=true "$d/history.rs"
bazel test --nocache_test_results //conformance/early_history:all
if [[ "$overlay" == format ]]; then
    git diff --no-ext-diff --no-color --full-index -U1 | cmp "$here/796/formatter.diff" -
else
    git diff --exit-code HEAD
fi
# Check the whole file set, not just files enumerated by the checksum list.
cd bazel-testlogs/conformance/early_history/jillclimb_history_writer/test.outputs
LC_ALL=C sha256sum * | LC_ALL=C sort | diff -u <(LC_ALL=C sort "$here/$ord/SHA256SUMS") -
for file in *; do cmp "$file" "$here/$ord/$file"; done
