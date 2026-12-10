# Jillclimb shell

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
