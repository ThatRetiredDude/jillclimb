"""Compile controls on the interpreter platform with the resolved Rust toolchain."""

load("@rules_rust//rust:defs.bzl", "rust_common")
load(":coverage.bzl", "coverage_flags")

INTERPRETER_FLAGS = ["-Funsafe_code"]
SYSROOT_PROBES = ["//build/toolchains:checks/" + name + ".rs" for name in ["std", "alloc", "safe", "unsafe", "allow", "expect"]]

def _check_impl(ctx):
    tc = ctx.toolchains[rust_common.toolchain_type]
    if tc.extra_rustc_flags != tc.extra_exec_rustc_flags:
        fail("interpreter target and exec toolchain flags must agree")
    flags = tc.extra_rustc_flags + INTERPRETER_FLAGS
    inputs = tc.all_files
    if ctx.file.profiler:
        flags = flags + coverage_flags(ctx.bin_dir.path, True, ctx.attr.branch_llvm != None)
        inputs = depset([ctx.file.profiler], transitive = [inputs])
    for flag in flags:
        if flag.startswith("--cap-lints") or flag.startswith("--force-warn"):
            fail("interpreter toolchain must preserve lint levels")

    outputs = []
    for src in ctx.files._controls:
        name = src.basename.removesuffix(".rs")
        out = ctx.actions.declare_file(ctx.label.name + "_" + name + ".ok")
        outputs.append(out)
        ctx.actions.run_shell(
            inputs = depset([src, ctx.file._runner], transitive = [inputs]),
            outputs = [out],
            arguments = [ctx.file._runner.path, tc.rustc.path, tc.sysroot, tc.target_triple.str, name, src.path, out.path] + flags,
            mnemonic = "CheckCoreSysroot",
            command = 'exec /bin/bash "$@"',
        )
    if ctx.attr.branch_llvm:
        outputs.append(_branch_control(ctx, tc, inputs, flags))
    return [DefaultInfo(files = depset(outputs))]

def _branch_control(ctx, tc, inputs, flags):
    # An accepted option alone cannot prove that the compiler emitted a map.
    # Check both short-circuit conditions in an unexecuted no_std object. This
    # control stays outside all measured archives and contributes no counters.
    cov = [f.path for f in ctx.files.branch_llvm if f.basename == "llvm-cov"]
    if len(cov) != 1 or not ctx.file.profiler:
        fail("branch coverage requires the selected LLVM tools and profiler metadata")
    result = ctx.actions.declare_file(ctx.label.name + "_branches.ok")
    ctx.actions.run_shell(
        inputs = depset(ctx.files.branch_llvm, transitive = [inputs]),
        outputs = [result],
        arguments = [tc.rustc.path, tc.sysroot, tc.target_triple.str, cov[0], result.path] + flags,
        mnemonic = "CheckCoreBranchMap",
        command = """
set -eu
trap 'rm -f "$5.o" "$5.raw"' EXIT
"$1" --sysroot="$2" --target="$3" --crate-name=jillclimb_probe_branches --crate-type=lib --edition=2024 --emit=obj -o "$5.o" "${@:6}" - <<'RS'
#![no_std]
pub fn allowed(grant: bool, cancelled: bool) -> u8 {
    if grant && !cancelled { 1 } else { 0 }
}
RS
"$4" export --empty-profile --format=lcov "$5.o" > "$5.raw"
sed -n '/^BR/p' "$5.raw" > "$5"
if ! cmp -s "$5" - <<'EXPECTED'
BRDA:3,0,0,-
BRDA:3,0,1,-
BRDA:3,1,2,-
BRDA:3,1,3,-
BRF:4
BRH:0
EXPECTED
then
    echo "expected four unexecuted Rust branch outcomes" >&2
    cat "$5" >&2
    exit 1
fi
""",
    )
    return result

check_sysroot = rule(
    implementation = _check_impl,
    attrs = {
        "branch_llvm": attr.label(),
        "profiler": attr.label(allow_single_file = [".rmeta"]),
        "_controls": attr.label_list(
            allow_files = [".rs"],
            default = SYSROOT_PROBES,
        ),
        "_runner": attr.label(default = "//build/toolchains:check_sysroot.sh", allow_single_file = True),
    },
    toolchains = [rust_common.toolchain_type],
)
