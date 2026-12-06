"""Verify that explicit imports of std and alloc each fail in the interpreter."""

load("@rules_rust//rust:defs.bzl", "rust_common")
load(":coverage.bzl", "coverage_flags")

def _check_impl(ctx):
    tc = ctx.toolchains[rust_common.toolchain_type]
    flags = []
    inputs = tc.all_files
    if ctx.file.profiler:
        flags = coverage_flags(ctx.bin_dir.path, True)
        inputs = depset([ctx.file.profiler], transitive = [inputs])
    outputs = []
    for crate in ["std", "alloc"]:
        out = ctx.actions.declare_file(ctx.label.name + "_" + crate + ".ok")
        outputs.append(out)
        ctx.actions.run_shell(
            inputs = inputs,
            outputs = [out],
            arguments = [tc.rustc.path, tc.sysroot, tc.target_triple.str, crate, out.path] + flags,
            mnemonic = "CheckCoreSysroot",
            command = """
set -eu
if "$1" --sysroot="$2" --target="$3" "${@:6}" --crate-type=lib --emit=metadata -o /dev/null - 2>"$5" <<RS
#![no_std]
#![forbid(unsafe_code)]
extern crate $4;
RS
then
    echo "interpreter can import $4" >&2
    exit 1
fi
grep -Fxq "error[E0463]: can't find crate for \\`$4\\`" "$5" || { cat "$5" >&2; exit 1; }
""",
        )
    return [DefaultInfo(files = depset(outputs))]

check_sysroot = rule(
    implementation = _check_impl,
    attrs = {"profiler": attr.label(allow_single_file = [".rmeta"])},
    toolchains = [rust_common.toolchain_type],
)
