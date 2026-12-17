# jillclimb shell

Use the [pinned toolchain](../AGENTS.md#build) from the checkout root.
The shell and tests share [direct dependency pins and features](../build/crate_inputs.bzl).
Bazel generates a manifest from those pins for the
[`rules_rs` crate extension](../build/crates.MODULE.bazel). To change a pin,
edit the Starlark file, run `mise run repin-crates` and check in the updated
`build/Cargo.lock` and `MODULE.bazel.lock`.

```sh
bazel build -c opt //bin:jillclimb
bazel run -c opt //bin -- -e '6 * 7'
js=./bazel-bin/bin/jillclimb
"$js" --help
"$js" -e '6 * 7'
"$js" script.js
printf '%s\n' 'print("hello")' | "$js"
"$js" --module -e 'console.log(await Promise.resolve(42))'
"$js" --bounded --fuel 100000 --memory-bytes 33554432 -e '1 + 2'
"$js" --repl
```

With no input argument, a terminal starts the REPL and a pipe or redirected
file supplies a single UTF-8 script. Pass `-` to read a whole script from
stdin even on a terminal. In the REPL, each line is a script in the same
realm. Syntax errors and guest exceptions leave the REPL open. After each
turn, the shell warns if any promise rejection remains unhandled. End
input or enter `.exit` to quit.

The shell drains ready promise jobs and prints non-undefined completion
values. Use `--quiet` to suppress the completion value. `print` and
`console.log` write space-separated arguments to stdout. Objects and
symbols display as placeholders without calling guest methods. Use
`JSON.stringify` to inspect serializable objects. In batch mode, errors,
unhandled rejections and unfinished module evaluations exit with a nonzero
status.

## Limits and capabilities

**The shell starts with unlimited quotas. Only run trusted input this way.**
A script can run forever or exhaust process resources. Use `--bounded` to
enable the finite host preset. Each interpreter resource has a flag.
`--help` lists the units, scope and bounded values. Each flag accepts an
inclusive integer limit or `unlimited`. Zero permits no use. The flags
override either preset independently. The REPL keeps spent fuel across
lines. The realm also charges work for shell bindings and rejection checks.

Two optional shell limits apply under either preset. `--source-bytes`
limits the UTF-8 bytes in each input script, REPL line (excluding the line
ending) or generated source buffer. `--bytecode-bytes` limits each bytecode
buffer, including its copy of the source. Both default to `unlimited`.
The interpreter still meters parser work and guest memory.

The shell grants output through `print` and `console.log`. Use
`--allow-eval` to grant guest string compilation. `--module` runs a
standalone module. There is no filesystem loader, timer, clock, random
source or shared memory service. Resource flags cannot grant those services.
File and stdin reads respect the source and parser budgets. Guest memory
accounting excludes host overhead such as input and output buffers.

## Time-travel REPL

From the checkout root, build the static site and serve it over HTTP:

```sh
mise run web  # bazel build //bin/web:site
python3 -m http.server 8754 --bind 127.0.0.1 --directory bazel-bin/bin/web/site
```

Open [the demo](http://127.0.0.1:8754/). The browser loads a wasm32 module
in a dedicated worker. It does not need WebAssembly Memory64.

Bazel's pinned `rules_rs` builds the `wasm64-unknown-unknown` sysroot from
source. After `wasm-bindgen` generates the worker bindings, Binaryen lowers
memory and table addresses to 32 bits. Rust's `usize` and the checkpoint
format stay 64-bit. The linker caps linear memory at 256 MiB, including
host allocations, independently of the guest budget.

Bazel fetches the pinned tools for Linux or macOS on x86-64 and arm64.
No local Cargo, Binaryen or Node installation is needed. The build versions
all asset URLs together, including the notices, without changing the worker
pathname used for saved timelines.

1. At checkpoint 03, open **Variables**. Both `gate` and `result` are pending.
   Run `release(2)`. The console prints `42`: `gate` fulfilled with `2` and
   `result` with `42`.
2. Drag the timeline back to 03 or click that cell. The later cells stay
   visible in gray. Click a gray cell to restore it, or stay at 03.
3. At 03, run `release(60)`. The timeline splits. **Fork 1** prints `100`,
   while **Main** still has `42`. Click a branch name to jump to its tip,
   or a dot to restore that checkpoint. You can fork either branch again.
4. On **Fork 1**, rewind to 03 and reload. Both promises are pending again.
   Step forward to see `100`, then switch to **Main** to see `42`.

Each turn runs as a script, drains ready jobs and saves the idle realm.
Use Shift+Enter for a new line. The graphs track cumulative execution fuel
and live guest memory. The worker uses the bounded policy and grants only
`console.log`. If a turn runs out of credit, the previous checkpoint survives.
Console output has its own limit and cannot hide the turn's error or result.
An unhandled promise rejection appears as a status for the selected checkpoint,
not as output from each later script.

The inspector shows global lexical bindings and enumerable global properties.
Expand an array or plain object to see one level of its own enumerable
string keys. Inspection does not invoke getters or proxy traps, run jobs,
or charge the guest. Previews are limited to 48 bindings, 12 properties
per object and 120 UTF-16 units per string. Older timelines gain previews
when you restore a checkpoint, without rerunning the scripts.

The worker saves every branch, the selected branch and the cursor in
IndexedDB. Branches share snapshots up to the fork without replaying any
scripts. Existing linear histories become **Main**. The demo never prunes
old checkpoints. If browser storage is unavailable or full, unsaved changes
last only until reload. **Reset** replaces all branches with the example.
Treat the serving origin as trusted: its scripts can read or replace the
saved data. The guest cannot access browser storage.

### Engine comparison

Open **Compare** or link directly to [`#compare`](http://127.0.0.1:8754/#compare)
on either build. The review date and other engines’ versions are fixed.
Only the final site assembly reads the jillclimb commit from Bazel’s
workspace status. It shows the checkout’s HEAD, not local changes, or
`unknown` when building without Git.

- **Runtime** distinguishes [refilling a suspended call](../README.md#schedule-an-interpreter-task)
  from yielding between slices or [restoring an idle realm](../README.md#snapshot-a-repl).
  It compares implementation languages and memory safety, and distinguishes running guest Wasm
  from [building the engine itself as Wasm](../build/web/web.bzl).
- **Embedding** compares [host grants](../README.md#embedder-responsibilities),
  [compilation budgets](../lib/runtime/credit/lib.rs), dependencies
  and [thread scheduling](../tests/suites/threads/test.rs).

### Conformance

Run `mise run web-with-conformance` to build the demo with
[conformance results](../README.md#run-conformance-and-coverage) in
`bazel-bin/bin/web/site_with_conformance/`. Run
`bazel test //bin/web:site_with_conformance_test` to smoke-test that directory.
Ordinary `mise run web` builds skip the suites and include no scores.

Append `#conformance` to the demo URL to open **Conformance** directly.
It shows native test results, not tests run in the browser.
Each profile links to its pinned source and uses its own units. Expand a
category marked **Why?** to see the review notes and the case IDs they
cover. Tests that depend on an engine's error wording show whether they
matched, but they do not affect the score. Invalid tests (`INVALID_TEST`)
still run but do not affect the raw rate. Each requires a merged upstream
correction. Test262 staging cases and unfinished proposals have separate
totals outside the raw rate.
Among required cases, conflicting requirements
(`CONFLICT`) and accepted gaps (`EXCEPTION`, won’t fix) lower the raw
rate but can pass strict grading. Known bugs (`XFAIL`, will fix) fail
strict grading. Unexpected failures, runner errors and unexpected passes
stay separate. The site does not ship test sources or raw observations.

### Licenses and distribution

**Licenses** lets you expand individual entries or download the site's
`NOTICES.txt`. Both views use the same file. To build just that file, run
`bazel build //bin/web:notices`. Bazel checks the first-party report, not
the test suites that produced it. It walks the inputs to `//bin/web:bundle`,
including the Wasm engine's resolved Rust toolchain. It reads Cargo's SPDX
expressions and license texts for the configured crates. Review new license
expressions before extending the generator.

The build rejects bundle inputs without license metadata. For assets, add
a `filegroup` with a `rules_license` license in `package_metadata`. Use
`//:license` only for first-party files. For generated data, annotate the
[generator rule](../jillclimb/runtime/builtins/lunar/BUILD.bazel), not its
host tool. Each rule needs its own metadata, even if its inputs have licenses.

For external data, pin the data and license text in the same Bazel repository,
as in the [Unicode inputs](../build/generators/ucd/ucd.MODULE.bazel). For
local files under `vendor/` or `external/`, point the license at the text
beside the files. The build rejects native link inputs because Cargo metadata
does not account for them.

Keep the CLI in `build/web/tools.MODULE.bazel` in sync with the `wasm-bindgen`
crate and the Rust license pins in `MODULE.bazel` in sync with the toolchain.
Run `bazel test //build/web:all //bin/web:site_test` to check the site.

To publish the page, use a clean checkout and copy the entire site directory
(`site_with_conformance/` or `site/`), including `NOTICES.txt`, to a static
directory such as `/jillclimb/`.
Serve `.wasm` as `application/wasm` with compression and `.txt` as UTF-8 text.

```html
<a href="/jillclimb/">Try the time-travel JavaScript console</a>
```
