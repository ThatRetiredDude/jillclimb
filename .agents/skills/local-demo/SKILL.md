---
name: local-demo
description: Run the jillclimb shell or preview and check the time-travel JavaScript console locally.
---

## Shell

From the checkout root, `bazel run -c opt //bin -- -e '6 * 7'` prints
`42`. Run `bazel-bin/bin/jillclimb --help` for input modes, host permissions
and limits. Use `--repl` for a persistent realm and `--bounded` for finite
guest quotas.

## Browser

```sh
mise run web
python3 -m http.server 8754 --bind 127.0.0.1 --directory bazel-bin/bin/web/site
```

The [local console](http://127.0.0.1:8754/) keeps checkpoints in this
browser. Any script on the serving origin can read or replace them.
Use a fresh profile to try the example without losing work. Reset deletes
the existing timeline.

At checkpoint 03, Variables shows `gate` and `result` as pending. `release(2)`
prints `42`. Rewind to 03 and run `release(60)`. Fork 1 prints `100` and
Main keeps `42`. After a reload, both branches and the selection should
survive if the browser saved them.

`bazel test //bin/web:web_test //bin/web:site_test //build/web:all`
checks the host, packaged files and build rules. For [native conformance
results](../conformance/SKILL.md#generate-a-report), build with
`mise run web-with-conformance`, serve `bazel-bin/bin/web/site_with_conformance`
and open [Conformance](http://127.0.0.1:8754/#conformance).

Both builds include [Compare](http://127.0.0.1:8754/#compare).
Runtime covers execution, suspension, snapshots and WebAssembly support.
Embedding covers host capabilities, budgets, dependencies and scheduling.
The review date and peer versions are fixed. The [site builder](../../../build/web/site.rs)
shows the short commit at `HEAD` or `unknown` without Git. Local edits
do not change that label.

## Bundle changes

`bazel build //bin/web:notices` checks licenses for the local site.
Each new asset group or generator needs [license metadata](../../../build/web/licenses.bzl).
Keep the [wasm-bindgen CLI](../../../build/web/tools.MODULE.bazel) in sync
with the [crate](../../../build/crate_inputs.bzl) and the Rust license pins
in [MODULE.bazel](../../../MODULE.bazel) in sync with the toolchain.
