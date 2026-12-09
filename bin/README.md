# Jillclimb shell

Use the [pinned toolchain](../AGENTS.md#build) from the checkout root.
Bazel fetches the shell's Rust dependencies using the archive digests and
feature lists in [deps.bzl](deps.bzl).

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

The shell grants output through `print` and `console.log`. Use
`--allow-eval` to grant guest string compilation. `--module` runs a
standalone module. There is no filesystem loader, timer, clock, random
source or shared memory service. Resource flags cannot grant those services.
File and stdin reads respect the source and parser budgets. Guest memory
accounting excludes host overhead such as input and output buffers.
