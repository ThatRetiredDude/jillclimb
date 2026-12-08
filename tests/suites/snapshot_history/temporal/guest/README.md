# Temporal guest history

[versions.tsv](versions.tsv) identifies the realm schema, first commit for that
schema, sampled writer, bytecode version and any format-only change. Writer
ordinals follow the first parents from `c6f0a69` to `1dd79579`.
[cases.tsv](cases.tsv) contains the original setup and continuation. These
setups retain objects, including reference cycles, without retaining code.

| Case | First public writer | Observations |
| --- | --- | --- |
| slots | 739 `185fb72` | All eight Temporal object types. Negative nanoseconds, UTC, a negative offset, daylight saving time, negative duration fields, leap day and alias mutation. |
| eras | 740 `b46ab4f` | Heisei to Reiwa transition, Buddhist and ROC calendars. |
| calendars | 757 `843c1d7` | Eleven further calendar identifiers and epoch dates. Hebrew leap month. |

Internal Temporal slots appeared in writer 736 and named zones in 737.
Fixed-offset string getters returned `Unsupported` until writer 774.
The original continuation checks the numeric offset. The modern test also
checks the string, arithmetic across transitions and denial of clock access.

Run `bazel test --nocache_test_results //tests/suites/snapshot_history/temporal/guest:all`.
The tests check the original fields in both codecs, stricter restore limits
and current execution before and after restore. Whole historical realm replay
still needs migration of initialized heaps.

## Reproduce the original bytes

Set `MODERN` to the absolute path of the checkout containing these tests.
Stage the [shared producer](../../realms/writer.producer) and original images
outside a disposable checkout.

```bash
root="$MODERN/tests/suites/snapshot_history"
kit="$(mktemp -d)"
cp -r "$root/temporal/guest/"{[0-9]*,cases.tsv,versions.tsv} "$kit"
cp "$root/realms/"{replay.sh,writer.producer} "$kit"
cp "$root/realms/796/formatter.diff" "$kit/796"
```

With pinned Bazel on `PATH`, run `bash "$kit/replay.sh"` at the root of each
clean writer checkout from the ledger. It validates the commit and versions,
runs live and self-restored continuations, and compares the complete set of
original snapshots and checkpoints byte for byte and by SHA-256. Writer 796
requires the shared formatter diff removing two line breaks before the
default build can succeed. The other six use unchanged interpreter sources.
Move the generated `conformance/early_history` host to scratch space after
each run. At 796, also reverse the verified diff with
`git apply -R -C1 "$kit/796/formatter.diff"`.
