# Buffer and view snapshot history

[The ledger](versions.tsv) identifies the public writers on the original
first-parent history after `c6f0a69`. [The cases](cases.tsv) list each
writer, the setup, the exact number of queued job turns and the continuation.
The producer saves the original idle state in both example codecs and records
the original resource limits, usage and slot widths in a separate checkpoint.
Every continuation must return true. Restored and uninterrupted runs must
export identical bytes and accounting.

| First public capture | Persistent state |
| --- | --- |
| 543 (`6b02f40b`, schema 4) | Fixed and tracking views of a shrunken buffer, a transferred buffer, detached aliases and a queued regrowth closure. |
| 543 | All 12 typed-array kinds over one byte sequence, half-precision negative zero, signed and unsigned 64-bit reads, and isolated shared growth. |
| 1161 (`6d1daf48`, schema 9) | An immutable slice and transfer, aliases, refused writes and an independent mutable copy. |

The regrowth case spans schemas 4, 5, 8, 9 and 11. Writer 800, the first
schema 8 revision, failed the stack lint in `Heap::read_slots`. Writer 807
failed to compile with E0596. Writer 808 produced the schema 8 image. Writers
543 and 796 need the exact formatter changes below. The other producers build
without edits to interpreter sources.

## Status

The tests verify the hashes and typed fields, enforce a stricter fuel
ceiling, and compare live and restored execution in the current schema.
The original populated realms still fail historical admission with a typed
schema error. These failures do not count as successful upgrades. A shared
buffer in these files contains isolated guest bytes. No file can authorize
access to a host's shared block.

```sh
bazel test --nocache_test_results //tests/suites/snapshot_history/buffer_fixtures:all
```

## Reproduce the public images

Prepare a temporary copy of the fixtures and the shared original producer
from a checkout with this directory.

```sh
root="$PWD/tests/suites/snapshot_history"
kit="$(mktemp -d)"
cp -R "$root/buffer_fixtures/." "$kit/"
cp "$root/realms/writer.producer" "$kit/"
cp "$root/regexp/540/formatter.diff" "$kit/543/"
cp "$root/realms/796/formatter.diff" "$kit/796/"
sed -e 's/test "$ord" = 796/[[ "$ord" = 543 || "$ord" = 796 ]]/' \
    -e 's,here/796,here/$ord,g' \
    "$root/realms/replay.sh" > "$kit/replay.sh"
```

For each row in the ledger, use a clean disposable checkout of the exact
`commit` with the repository's pinned tools. Use the same absolute `kit` path.

```sh
export PATH="$(dirname "$(mise which bazel)"):$PATH"
unset TMPDIR
bash "$kit/replay.sh"
```

The script verifies the base, writer, both versions, complete file inventory,
hashes and bytes. It leaves the generated host at `conformance/early_history`
and any recorded formatter changes in the disposable checkout.
