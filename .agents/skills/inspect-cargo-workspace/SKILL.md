---
name: inspect-cargo-workspace
description: Inspect the interpreter dependency graph in Cargo, verify the exported crates or dry-run their packaging offline.
---

## Inspect the crates

Bazel [exports](../../../build/cargo.bzl) a disposable workspace with source,
generated tables, local dependencies and `publish = false`. A copy lets Cargo
write lockfiles and build outputs without changing Bazel's files.

```sh
bazel build //:cargo_workspace
workspace=$(mktemp -d)
cp -R bazel-bin/cargo_workspace/. "$workspace/"
bazel run @rules_rust//tools/upstream_wrapper:cargo -- \
  tree --offline --manifest-path "$workspace/Cargo.toml" -p jillclimb --depth 1
```

Use `-p willclimb` for WebAssembly. Only the Bazel build restricts the
interpreter sysroot to `core`.

## Verify the export

* `bazel test //:cargo_workspace_test` checks the source workspace offline
  and compares it with `//:cargo_placeholders`, the dependency-free stubs
  for reserving crate names.
* `bazel test //:cargo_publish_test` verifies every package in both exports
  with a temporary Git registry and `cargo publish --workspace --dry-run`.
  It never contacts crates.io or publishes a crate.
