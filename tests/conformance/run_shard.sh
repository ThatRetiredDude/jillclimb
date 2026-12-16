#!/bin/bash
# Reproduce the test runner's runfiles cwd and shard contract. Keep worker
# logs, probes and other private diagnostics out of the declared artifact.
set -euo pipefail
runner="$PWD/$1"
workspace=$2
out="$PWD/$3"
shift 3
export TEST_TMPDIR="$out/tmp"
export TEST_UNDECLARED_OUTPUTS_DIR="$out/tmp/outputs"
mkdir -p "$TEST_UNDECLARED_OUTPUTS_DIR"
if [[ -n ${TEST_TOTAL_SHARDS:-} ]]; then
    export TEST_SHARD_STATUS_FILE="$TEST_TMPDIR/shard"
fi
if (( $# == 0 )); then
    export JILLCLIMB_REPORT_GRADE="$out/grade"
fi

cd "$runner.runfiles/$workspace"
timeout -k 10 172800 "$runner" --nocapture
if [[ -n ${TEST_TOTAL_SHARDS:-} ]]; then
    test -f "$TEST_SHARD_STATUS_FILE"
fi

cd "$TEST_UNDECLARED_OUTPUTS_DIR"
if (( $# )); then
    # Assertion-only profiles fail the executable on any missed check.
    mv "$@" "$out/"
    echo PASSED > "$out/grade"
else
    test -s "$out/grade"
    mv results.tsv "$out/"
    if [[ -f exceptions.tsv ]]; then mv exceptions.tsv "$out/"; fi
fi
cd "$out"
rm -r tmp
