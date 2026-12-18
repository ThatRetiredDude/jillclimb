"""Link optimized interpreter code with no Rust panic handler."""

load("@rules_rust//rust:defs.bzl", "rust_common")

def _checking_impl(_ctx):
    return []

# The witness depends on the same public library as every embedder. Suppress
# the recursive validation only in this private link configuration.
checking = rule(implementation = _checking_impl, build_setting = config.bool())

def _optimized_impl(_settings, attr):
    # Controls use unwind so that rustc generates both repoll guards.
    # The uninstrumented link and its build tools need the stable sysroot
    # even when the requesting client is measuring nightly branch coverage.
    return {
        "//build/panic_check:checking": True,
        "//command_line_option:compilation_mode": "opt",
        "//command_line_option:features": [],
        "//command_line_option:host_features": [],
        "//command_line_option:platforms": ["@platforms//host"],
        "@rules_rust//rust/toolchain/channel": "stable",
        "@rules_rust//rust/settings:no_std": "off",
        "@rules_rust//rust/settings:extra_rustc_flags": [
            "-Coverflow-checks=yes",
            "-Cpanic=" + ("abort" if attr.inventory else "unwind"),
        ],
    }

_optimized = transition(
    implementation = _optimized_impl,
    inputs = [],
    outputs = [
        "//build/panic_check:checking",
        "//command_line_option:compilation_mode",
        "//command_line_option:features",
        "//command_line_option:host_features",
        "//command_line_option:platforms",
        "@rules_rust//rust/toolchain/channel",
        "@rules_rust//rust/settings:no_std",
        "@rules_rust//rust/settings:extra_rustc_flags",
    ],
)

def _impl(ctx):
    tc = ctx.toolchains[rust_common.toolchain_type]
    syslibs = []
    for name in ["core", "compiler_builtins"]:
        matches = [f for f in tc.all_files.to_list() if f.basename.startswith("lib" + name + "-") and f.extension == "rlib" and f.path.startswith(tc.sysroot + "/")]
        if len(matches) != 1:
            fail("expected one sysroot rlib for " + name)
        syslibs.extend(matches)

    libs = depset()
    hosts = []
    if ctx.attr.inventory:
        libs = ctx.attr.inventory[OutputGroupInfo].interpreter_rlibs
        if not libs or not ctx.attr.controls or not ctx.attr.roots:
            fail("the panic check needs interpreter libraries, linker controls and entry points")

        # The bridge uses both standalone test hosts. Link their reachable
        # code without treating every host symbol as an interpreter export.
        inventory = {f: True for f in libs.to_list()}
        hosts = [f for f in ctx.attr.probe[rust_common.dep_info].transitive_crate_outputs.to_list() if f not in inventory]
    probe = ctx.attr.probe[rust_common.crate_info]
    out = ctx.actions.declare_file(ctx.label.name + ".ok")
    args = ctx.actions.args()
    args.add_all([ctx.file._nm, ctx.file._ld, out] + syslibs + [probe.output, probe.name])
    args.add_all(ctx.attr.roots, before_each = "--root")
    args.add_all(hosts, before_each = "--host")
    args.add_all(libs)
    ctx.actions.run(
        executable = ctx.file._script,
        tools = [ctx.file._ld, ctx.file._nm],
        inputs = depset(syslibs + [probe.output] + hosts + ctx.files.controls, transitive = [libs]),
        outputs = [out],
        arguments = [args],
        mnemonic = "CheckPanicLink",
    )
    return [DefaultInfo(files = depset([out]))]

panic_link = rule(
    implementation = _impl,
    cfg = _optimized,
    attrs = {
        "controls": attr.label(),
        "inventory": attr.label(),
        "probe": attr.label(mandatory = True, providers = [rust_common.crate_info]),
        "roots": attr.string_list(),
        "_ld": attr.label(default = "@llvm//tools:ld.lld", cfg = "exec", allow_single_file = True),
        "_nm": attr.label(default = "@llvm//tools:llvm-nm", cfg = "exec", allow_single_file = True),
        "_script": attr.label(default = ":link.sh", allow_single_file = True),
        "_allowlist_function_transition": attr.label(default = "@bazel_tools//tools/allowlists/function_transition_allowlist"),
    },
    toolchains = [rust_common.toolchain_type],
)

_INTERPRETER_ROOTS = [
    "compiler_root",
    "cache_root",
    "vm_root",
    "module_root",
    "snapshot_root",
]

def panic_validation(probe, roots = _INTERPRETER_ROOTS):
    """Check all libraries under this facade and its concrete generic entry points."""
    panic_link(
        name = "panic_check",
        controls = "//build/panic_check:controls",
        inventory = ":_rust_inventory",
        probe = probe,
        roots = roots,
        target_compatible_with = ["@platforms//os:linux"],
    )
    return select({
        "//build/panic_check:validate": [":panic_check"],
        "//conditions:default": [],
    })
