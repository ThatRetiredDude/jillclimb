# RegExp idle snapshots

[The ledger](versions.tsv) lists the first writer of each realm schema, the
capture revision, its first-parent ordinal after `c6f0a69`, and the bytecode
version. [Each case](cases.tsv) gives the selected writers, scenario name,
job count, setup and continuation. The original [test host](../realms/writer.producer)
runs each continuation on both live and restored instances. A capture requires
equal results, final streams and counters. Each numbered directory holds the
fixed-width and variable-length streams, a separate checkpoint and SHA-256
checksums. Keep these files and the original producer independent of changes
to the embedder, paths and crate names.

## What information survived

| First writer | Field or operation |
| --- | --- |
| 513 `7112dd8f` | RegExp kind 17 stores the source and flags. The ordinary property table holds `lastIndex`. |
| 514 `ac83ddb5` | Iterator kind 35 stores the matcher, subject, flags and completion state. |
| 540 `a0b60439` | The VM can construct a RegExp from a literal. |
| 611 `b10587a1` | Native iterators track progress, but the public iterator case returns `Unsupported`. |
| 619 `cfee808d` | Scripts can iterate over a native matcher and resume after restore. |
| 1297 `2d7460a1` | Heap slots 104 and 105 store realm-local capture history. |
| 1298 `3fffac62` | Object kinds 17 and 104 distinguish original and derived construction targets. |
| 1300 `5f1d9fc5` | Scripts can access the constructor's legacy match properties. |
| 1306 `032bf044` | Realm schema 11 requires history slots on restore. |

Object kinds and heap slots use separate tag spaces. The two target-order
cases create a pair of matchers with `Reflect.construct` and set both
prototypes to `RegExp.prototype`. The programs differ in which matcher
originally used `Object` as its construction target.

At writer 1297 the two complete streams and protected checkpoints are
identical. At 1298 only the two object tags differ. With current semantics,
the last successful match either sets `RegExp.lastMatch` to `"x"` or
invalidates the getter so it throws a `TypeError`. The old kind 17 has no
unambiguous upgrade at writers 513–1297. Restoring a prototype, accepting
saved verifier flags or repeating compilation cannot reconstruct that
information.

[ECMA-262 RegExpAlloc](https://tc39.es/ecma262/multipage/text-processing.html#sec-regexpalloc)
specifies the initial prototype and index descriptor. The
[RegExp legacy features proposal](https://github.com/tc39/proposal-regexp-legacy-features#regexpalloc--newtarget-)
separately describes the construction-target bit and its effect on matches.
The latter checks cover Jillclimb's legacy behavior.

The first constructor capture here is writer 530. The public build at 513
failed formatting, then the stack lint estimated 8,763 bytes in `vm_call`
after a format-only edit. Writer 514 has the same file. At 530 the constructor
succeeded but the literal and `matchAll` paths returned `Unsupported`.
The two early writers have no public realm fixture here.

## Run the checks

```sh
bazel test --nocache_test_results //tests/suites/snapshot_history/regexp:all
```

The fixture checks compare the codecs, guest observations in the current
interpreter, the original collision and rejection under insufficient
fuel, snapshot bytes and work. A same-writer or current-format replay
alone establishes no historical upgrade.

## Reproduce an original capture

In the current checkout prepare a temporary copy of the data and shared
producer. The two substitutions add only 540 to the historical driver's
allowlist for exact formatter diffs. All build lints remain active.

```sh
root="$PWD/tests/suites/snapshot_history"
kit="$(mktemp -d)"
cp -R "$root/regexp/." "$kit/"
cp "$root/realms/writer.producer" "$kit/"
cp "$root/realms/796/formatter.diff" "$kit/796/"
sed -e 's/test "$ord" = 796/[[ "$ord" = 540 || "$ord" = 796 ]]/' \
    -e 's,here/796,here/$ord,g' \
    "$root/realms/replay.sh" > "$kit/replay.sh"
```

In a **clean disposable worktree** at the exact ledger commit, with the
pinned tools installed, set `kit` to the absolute path above and run

```sh
export PATH="$(dirname "$(mise which bazel)"):$PATH"
unset TMPDIR
bash "$kit/replay.sh"
```

This verifies the writer, both version declarations, all checksums, the
complete file set and the original bytes. It leaves a generated host package
at `conformance/early_history`. Move that directory outside the worktree
before the next replay. Only writers 540 and 796 need `mise run format`.
After each of those replays reverse its recorded diff with
`git apply -R "$kit/$ord/formatter.diff"`, where `ord` is the writer number.
