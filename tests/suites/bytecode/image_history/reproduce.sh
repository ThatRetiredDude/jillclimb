#!/usr/bin/env bash
# From a clean, locked historical checkout at a revision in writers.tsv, run
# bash /path/to/current/image_history/reproduce.sh
# Use --reads or --parameters with a revision in that family's writers.tsv.
# At 80059c62, use --ambiguity to reproduce the two colliding records.
# The test overlay stays in that checkout for inspection. Only untampered,
# trusted writers on the named history are suitable for this procedure.
set -euo pipefail
fixtures="$(cd "$(dirname "$0")" && pwd -P)"
producer="$fixtures/writer.rs.in"
if (( $# == 1 )) && [[ "$1" = --reads || "$1" = --parameters ]]; then
    fixtures="$fixtures/${1#--}"
    shift
fi
test "$(pwd -P)" = "$(git rev-parse --show-toplevel)"
test -z "$(git status --porcelain)"

base=c6f0a69eb59a735e326c8fb49eee1a98b8edcf8b
tip=8499d24392a2f035ac209b8b877c45b38a6e8570
codec=6686a007bee1fbf1271ecb022ea07ff1982ab5f3
sha="$(git rev-parse HEAD)"
git merge-base --is-ancestor "$base" "$sha"
git merge-base --is-ancestor "$sha" "$tip"
git merge-base --is-ancestor "$codec" "$tip"
IFS=$'\t' read -r index revision ordinal bytecode realm count start length image_hash receipts_hash change < <(
    awk -F '\t' -v sha="$sha" '$1 == sha { print NR-2 "\t" $0 }' "$fixtures/writers.tsv"
)
test "$sha" = "$revision"
cases=cases.tsv
if (( $# != 0 )); then
    test "$#" -eq 1
    test "$1" = --ambiguity
    test "$ordinal" = 313
    cases=ambiguity.tsv
    image_hash=8ebbd026024582f1446d74af8cc3a522e1c5812db0f947953b1add94ee49f010
    receipts_hash=1bc407c7e42823b5f905bd04af8730f12b549b5b95035a01a01bd0f16ab74586
fi
test "$(git rev-list --first-parent --count "$base..$sha")" = "$ordinal"
grep -Fqx "pub const BYTECODE_VERSION: u32 = $bytecode;" jillclimb/bytecode/lib.rs
grep -Fqx "const SNAPSHOT_VERSION: u32 = $realm;" jillclimb/vm/lib.rs
export PATH="$(dirname "$(mise which bazel)"):$PATH"
unset TMPDIR
test "$(bazel --version)" = "bazel $(cat .bazelversion)"

# The singleton versions 3, 5 and 12 cannot build the full VM under the
# required checks. Use the original parser, lowerer, verifier and writer
# on every revision. Only the test host adapts to the new scratch request.
pkg=jillclimb/bytecode/image_history
mkdir "$pkg"
cp "$fixtures/$cases" "$pkg/cases.tsv"
cp "$producer" "$pkg/writer.rs"
if (( bytecode >= 4 )); then
    sed -i '/buffer!(BytecodeBuffer, bytecode_buffer, u8);/a\    buffer!(\n        VerificationSlots,\n        verification_slots,\n        bytecode::VerificationSlot\n    );' "$pkg/writer.rs"
fi
cat > "$pkg/BUILD.bazel" <<'BUILD'
load("//build:rust.bzl", "host_test")

host_test(
    name = "writer",
    src = "writer.rs",
    compile_data = ["cases.tsv"],
    deps = [
        "//jillclimb/bytecode",
        "//jillclimb/bytecode/image_history/snapshot_examples",
        "//jillclimb/lower",
        "//jillclimb/parser",
        "//jillclimb/policy",
        "//jillclimb/snapshot",
    ],
)
BUILD

# A fixed host codec also works before its extraction from round_trip.rs.
# Import the original types directly to avoid depending on a later VM.
mkdir "$pkg/snapshot_examples"
git show "$codec:conformance/snapshot_examples/lib.rs" |
    sed 's/use jillclimb::{Atom, SnapshotReader, SnapshotWriter};/use snapshot::{Atom, Reader as SnapshotReader, Writer as SnapshotWriter};/' > "$pkg/snapshot_examples/lib.rs"
cat > "$pkg/snapshot_examples/BUILD.bazel" <<'BUILD'
load("//build:rust.bzl", "host_library")

host_library(
    name = "snapshot_examples",
    testonly = True,
    src = "lib.rs",
    visibility = ["//jillclimb/bytecode/image_history:__pkg__"],
    deps = ["//jillclimb/snapshot"],
)
BUILD
bazel test --nocache_test_results "//$pkg:all"
git diff --quiet HEAD
cd "bazel-testlogs/$pkg/writer/test.outputs"
printf '%s  images.bin\n%s  receipts.tsv\n' "$image_hash" "$receipts_hash" | sha256sum -c -
if [[ "$cases" = ambiguity.tsv ]]; then
    cmp "$fixtures/ambiguity.bin" images.bin
    printf 'Reproduced the declaration and initializer pair at %s\n' "$sha"
    exit 0
fi
test "$(wc -c < images.bin)" -eq "$length"
cmp -n "$length" "$fixtures/images.bin" images.bin "$start" 0
lines="$(wc -l < "$fixtures/cases.tsv")"
test "$(wc -l < receipts.tsv)" -eq "$lines"
test "$(grep -c -F $'\tok\t' receipts.tsv)" -eq "$count"
sed -n "$((index*lines+1)),$(((index+1)*lines))p" "$fixtures/receipts.tsv" | cmp - receipts.tsv
printf 'Reproduced %s images in two encodings at %s (%s)\n' "$count" "$sha" "$change"
