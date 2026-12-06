"""Compile an explicit std import in the same sysroot as the interpreter."""

load("@rules_rust//rust:defs.bzl", "rust_common")

def _check_impl(ctx):
    tc = ctx.toolchains[rust_common.toolchain_type]
    out = ctx.actions.declare_file(ctx.label.name + ".ok")
    ctx.actions.run_shell(
        inputs = tc.all_files,
        outputs = [out],
        arguments = [tc.rustc.path, tc.sysroot, tc.target_triple.str, out.path],
        mnemonic = "CheckAllocSysroot",
        command = """
set -eu
if "$1" --sysroot="$2" --target="$3" --crate-type=lib --emit=metadata -o /dev/null - 2>"$4" <<'RS'
#![no_std]
#![forbid(unsafe_code)]
extern crate std;
RS
then
    echo 'interpreter can import std' >&2
    exit 1
fi
grep -Fq "error[E0463]: can't find crate for" "$4" && grep -Fq 'for `std`' "$4" || { cat "$4" >&2; exit 1; }
""",
    )
    return [DefaultInfo(files = depset([out]))]

check_sysroot = rule(
    implementation = _check_impl,
    toolchains = [rust_common.toolchain_type],
)
