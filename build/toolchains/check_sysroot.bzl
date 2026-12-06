"""Compile controls on the interpreter platform with the resolved Rust toolchain."""

load("@rules_rust//rust:defs.bzl", "rust_common")
load(":coverage.bzl", "coverage_flags")

_CONTROLS = {
    "std": ("extern crate std;", "error[E0463]: can't find crate for `std`"),
    "alloc": ("extern crate alloc;", "error[E0463]: can't find crate for `alloc`"),
    "safe": ("pub fn probe() {}", ""),
    "unsafe": ("pub unsafe fn probe() {}", "error: declaration of an `unsafe` function"),
    "allow": ("#[allow(unsafe_code)] pub unsafe fn probe() {}", "error[E0453]: allow(unsafe_code) incompatible with previous forbid"),
    "expect": ("#[expect(unsafe_code)] pub unsafe fn probe() {}", "error[E0453]: expect(unsafe_code) incompatible with previous forbid"),
}

def _check_impl(ctx):
    tc = ctx.toolchains[rust_common.toolchain_type]
    flags = tc.extra_rustc_flags
    if "-Funsafe_code" not in flags or flags != tc.extra_exec_rustc_flags:
        fail("interpreter target and exec toolchain flags must agree and forbid unsafe code")
    inputs = tc.all_files
    if ctx.file.profiler:
        flags = flags + coverage_flags(ctx.bin_dir.path, True)
        inputs = depset([ctx.file.profiler], transitive = [inputs])
    for flag in flags:
        if flag.startswith("--cap-lints") or flag.startswith("--force-warn"):
            fail("interpreter toolchain must preserve lint levels")

    outputs = []
    for name, (source, error) in _CONTROLS.items():
        out = ctx.actions.declare_file(ctx.label.name + "_" + name + ".ok")
        outputs.append(out)
        ctx.actions.run_shell(
            inputs = inputs,
            outputs = [out],
            arguments = [tc.rustc.path, tc.sysroot, tc.target_triple.str, name, source, error, out.path] + flags,
            mnemonic = "CheckCoreSysroot",
            command = """
set -eu
status=0
trap 'rm -f "$7.rmeta"' EXIT
"$1" --sysroot="$2" --target="$3" --crate-name="jillclimb_probe_$4" --crate-type=lib --edition=2024 --emit=metadata -o "$7.rmeta" "${@:8}" - 2>"$7" <<RS || status=$?
#![no_std]
$5
RS
if [ -z "$6" ] && [ "$status" -eq 0 ] && [ -s "$7.rmeta" ]; then exit 0; fi
if [ -n "$6" ] && [ "$status" -eq 1 ] && grep -Fxq "$6" "$7"; then exit 0; fi
echo "unexpected rustc result for interpreter probe $4 (exit $status)" >&2
cat "$7" >&2
exit 1
""",
        )
    return [DefaultInfo(files = depset(outputs))]

check_sysroot = rule(
    implementation = _check_impl,
    attrs = {"profiler": attr.label(allow_single_file = [".rmeta"])},
    toolchains = [rust_common.toolchain_type],
)
