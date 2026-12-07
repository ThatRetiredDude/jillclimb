# Promise job snapshots

`cases.tsv` lists each name, jobs run before export, ready count, jobs until
idle, setup script and assertion. The observer records which outcome of
`task` was delivered. It consumes one additional job. The scripts cover
dormant reactions, resolving twice, closure aliases, replacement of the
public resolver, an initialized executor, `finally` before and after its
callback, and both outcomes of `allSettled`.

`writers.tsv` records the first-parent ordinal after `c6f0a69`, full producer
commit, snapshot version, compiler bytecode version and captured cases.
Some images have no retained program. Each pair of `.fixed` and `.varint`
files contains the historical codecs' original output. The bytes were
identical under both original policies. The `.default` and `.open` files
preserve their separate limits, spent counters, logical size and slot widths.
Protect this metadata and the binding to the producer separately from guest
data. A stream header alone cannot identify the writer.

The producer checks uninterrupted and restored execution on its own
revision. Run the current tests from the repository root with

```sh
bazel test --nocache_test_results //tests/suites/snapshot_history/jobs:all
(cd tests/suites/snapshot_history/jobs && sha256sum -c SHA256SUMS)
```

The current tests reject unbound historical streams and interrupt new
evaluations between jobs, including the newly attached observer. Each
restart checks the current schema, alternates codecs and compares the saved
counters and bytes. With fuel limited to exactly the spent amount, restore
succeeds and the next queued job stops with a fuel error.

For each bound historical image the tests count codec reads while
tightening the spent fuel, logical image size and work limits. One work unit
per upgrade is required before the first section. These checks alone do not
establish forward migration. The cases contain Promise reactions with
ordinary guest callbacks. They do not cover suspended async frames.

## Reproduce a historical writer

`producers.tgz` holds the test patches used for each capture, with their
original paths and crate names. `overlays.tsv` lists the ordinal, complete
tree after applying the patch and SHA-256 of the patch. All patches append a
probe to the historical host test. **Writer 796 also removes one newline
before a match arm arrow in each of `jillclimb/heap/lib.rs` and
`jillclimb/heap_record/lib.rs`.** These are the same rustfmt changes as
`4df3dd6`. All four unmodified version 5 revisions failed formatting or
stack checks. This writer is separate evidence with those two corrections.
The other captures used unchanged interpreter sources.

In Bash, set `d` to the absolute path of this directory. Use a separate
clean checkout of the producer revision with its locked tools and the
ordinary build safeguards. The following example uses the first writer of
the `finally` callbacks. Inspect the extracted patch before applying it.

```sh
set -euo pipefail
n=467
(cd "$d" && sha256sum -c SHA256SUMS)
read -r id sha root bc names < <(awk -v n="$n" '$1 == n' "$d/writers.tsv")
read -r id tree digest < <(awk -v n="$n" '$1 == n' "$d/overlays.tsv")
test "$(git rev-parse HEAD)" = "$sha"
test -z "$(git status --porcelain)"
tmp=$(mktemp -d)
tar -xOzf "$d/producers.tgz" "$n.patch" >"$tmp/probe.patch"
echo "$digest  $tmp/probe.patch" | sha256sum -c -
cat "$tmp/probe.patch"
```

Check the complete tree, then rerun the host test and compare guest bytes
and all checkpoint fields.

```sh
git apply --index "$tmp/probe.patch"
test "$(git write-tree)" = "$tree"
bazel test --nocache_test_results //conformance/snapshot_examples:round_trip{,_fmt,_clippy}
p=bazel-testlogs/conformance/snapshot_examples/round_trip/test.outputs
IFS=, read -ra cases <<<"$names"
for name in "${cases[@]}"; do
  for preset in default open; do
    for codec in fixed varint; do
      old="$p/$name-$preset-$codec"
      cmp "$old.bin" "$d/data/$n-$name.$codec"
      awk -F '\t' 'BEGIN {OFS="\t"}
          $1=="bytes" {print}
          $1=="limit" {print $2, $4, $3}
          $1=="width" {w[++i]=$2 OFS $3}
          END {for (j=1; j<=i; ++j) print w[j]}' "$old.tsv" >"$tmp/usage"
      cmp "$tmp/usage" "$d/data/$n-$name.$preset"
    done
  done
done
```
