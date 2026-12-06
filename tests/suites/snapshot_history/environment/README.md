# Escaped environments

[The cases](cases.tsv) preserve nested arrow captures, receiver identity,
`new.target`, uninitialized derived receivers and class private names. Both
encodings come from unmodified writers listed in [versions.tsv](versions.tsv).
The `.checkpoint` sidecars record the logical size, limits, usage and storage
widths of those writers. Each writer directory includes SHA-256 sums.

Run `bazel test --nocache_test_results //tests/suites/snapshot_history/environment:all`
for codec agreement, rejection under tighter host ceilings and live versus
resumed execution on the current interpreter. These checks alone cannot
establish forward migration of a complete historical realm. In particular,
writer 315 saved an ordinary receiver without identifying its callee. Writer
495 introduced a separate callee field but could not restore the constructor
case. Writer 500 validates that link.

To reproduce a writer's bytes, use a clean disposable checkout at its full
commit from the ledger. Set `history` to the absolute path of the modern
`tests/suites/snapshot_history` directory in another checkout. With the pinned
Bazel on `PATH`, run the shared [producer](../realms/writer.producer) from the
historical repository root.

```sh
set -eu
kit="$(mktemp -d)"
cp -R "$history/environment" "$kit/data"
cp "$history/realms/replay.sh" "$history/realms/writer.producer" "$kit/data/"
bash "$kit/data/replay.sh"
```

The driver verifies the commit, schema and bytecode versions, adds one
untracked historical host test and checks the entire output set. The writer
executes and snapshots each setup, restores it, then advances the live and
restored realms and compares their saved bytes and counters.
