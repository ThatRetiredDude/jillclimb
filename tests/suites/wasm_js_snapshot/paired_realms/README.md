# Historical Wasm adapter fixtures

Each file is an unmodified JS realm stream in the example Varint encoding.
[lib.rs](lib.rs) holds the original JS header values.
Keep these inputs unchanged.

| Realm | Pair | Writer | Private binding |
| --- | --- | --- | --- |
| 35 | 8 | `c7ce8929a` | Heap slot |
| 36 | 9 | `f0593e72a` | Persistent handle |
| 36 | 10 | Prerelease script adapter | Persistent handle |

The original writers installed the Wasm adapter in a new realm under a permissive
policy. The script saved the Tag and Module constructors and an exported
function that increments a mutable Wasm global starting at 40. It called that
function once before capture.

The prerelease writer saved two streams. One uses its revised adapter source.
The other comes from restoring the v9 pair and saving immediately, before any
guest call. That stream contains the original source and migrated instructions.

The native v10 bridge requires host methods that none of these streams contain.
The [resume test](../historical.rs) restores only the JS state, checks that the
saved constructors keep iterators private and refuses to grant a native service
to a saved script binding.
