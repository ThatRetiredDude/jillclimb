# Idle realm fixtures

[`versions.tsv`](versions.tsv) pairs each schema's first public writer with
the exact commits used for capture. Writer numbers count first-parent
commits after `c6f0a69`. No public writer emitted schema 6, 7 or 10 on that
ancestry. A schema number alone cannot identify the historical heap layout.
[`cases.tsv`](cases.tsv) lists the successful producers, case, number of job
turns, setup script and continuation. The continuation must evaluate to
`true`.

| Case | First successful capture | Earlier attempts |
| --- | --- | --- |
| Arithmetic with spent fuel, cyclic aliases, numeric and UTF-16 edges | 266 | The first V1 writer fails formatting checks. |
| Standalone raw JSON spellings `-0` and `1e400` | 266 | |
| Retained closure and Promise reactions | 315 | The first V2 writer fails formatting checks. |
| Two references to frozen raw JSON in an array | 321 | 266 and 315 return `Fault(Unsupported)` during the continuation. |
| Multi-limb negative BigInt | 454 | Writers 451–453 fail the stack lint. |
| Inherited getter, shadowing and a fixed descriptor | 530 | 266, 315 and 454 return `Fault(Unsupported)` during the continuation. Writer 512 fails formatting checks. |

The last case has an acyclic prototype chain. A fixed data property points
back to the child. The key includes a lone surrogate and NUL. The inherited
getter must receive the child and attempting to overwrite the fixed property
must leave the child without an own property of that name. These scripts
run in the sloppy script goal. Running them in strict mode changes the
assignment errors.

Earlier failed attempts earn no support. To reproduce an unsupported
continuation, copy this directory and add the writer number to the case's
first column in `cases.tsv`. Keep the full scripts and run the capture below
using the modified directory. The historical producer will fail the
continuation check.

## Replay

Run the public client in the current checkout.

```sh
bazel test --nocache_test_results //tests/suites/snapshot_history/realms:all
```

To reproduce the original streams, run the following from a clean disposable
checkout of a capture commit, with that checkout's pinned Bazel on `PATH`.
Set `FIXTURES` to the absolute path of this directory in the modern checkout.

```sh
bash "$FIXTURES/replay.sh"
```

The script installs a test host using the historical public API and both
original codecs. Each continued realm must agree with uninterrupted execution
and export the same final image and counters. The script compares the whole
output inventory, SHA-256 digests and bytes. V5 has no pristine capture.
Writer 796 needs [two newline removals](796/formatter.diff) from the pinned
formatter. The script verifies the entire diff and leaves it and the test
host in the disposable checkout. Every other capture uses pristine sources.

Each `.checkpoint` records trusted byte counts, usage, ceilings and measured
storage widths. Authenticate the producer, metadata and image together.
Reproducing a capture proves behavior on its original writer. Only a
successful historical restore followed by the continuation and a second
current-format round trip demonstrates a working migration. See
[`Scenario::replay`](test.rs) for the cases that require that result.

## Supported continuations

The ten `spent` fixtures have no heap. They check fuel carried across a
stricter restore and refused export. The first populated upgrade uses
[`1306/descriptor`](1306/descriptor.checkpoint) from original writer
`032bf044ca931a42b8d2544c577ee15a48a558b1` (schema 11). Its continuation
must preserve the cycle, inherited getter, fixed descriptor and key, then
shadow the parent's count of 41 with 42 on the child.

This writer's primary Intl object has no private fallback key. Restore
checks references in the original index ranges, accounts for the old and
receiving storage separately, and adds the key after codec EOF. Re-export
uses live schema 14. The checkpoint must authorize the relocated key and
the validated heap must contain its reciprocal link. Ordinary exports keep
schema 13. `legacy_formatters_share_the_migrated_symbol` exercises the new
key through JavaScript before and after changing codecs. The other populated
fixtures in this directory still require historical layout upgrades.
