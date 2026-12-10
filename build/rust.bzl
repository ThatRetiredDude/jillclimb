"""Single-source Rust libraries with separate interpreter and host policies."""

load("@rules_cc//cc/common:cc_info.bzl", "CcInfo")
load("@rules_rs//rs:rust_binary.bzl", "rust_binary")
load("@rules_rs//rs:rust_library.bzl", "rust_library")
load("@rules_rs//rs:rust_test.bzl", "rust_test")
load("@rules_rust//rust:defs.bzl", "rust_clippy_aspect", "rust_clippy_test", "rust_common", "rustfmt_aspect", "rustfmt_test")
load("//build:inventory.bzl", "InterpreterTree", "check_invocations", "rust_inventory")
load("//build/toolchains:coverage.bzl", "coverage_flags")

_Interpreter = provider(doc = "A library built by interpreter_library.")

def _core_only_impl(_settings, _attr):
    return {
        "//command_line_option:platforms": ["//build:interpreter"],
        # "alloc" is the only enabled no_std mode in rules_rust. The
        # interpreter platform separately excludes alloc from the sysroot.
        "@rules_rust//rust/settings:no_std": "alloc",
    }

_core_only = transition(
    implementation = _core_only_impl,
    inputs = [],
    outputs = ["//command_line_option:platforms", "@rules_rust//rust/settings:no_std"],
)

def _tool_checks_impl(ctx):
    return [DefaultInfo(files = ctx.attr._verify[0][DefaultInfo].files)]

# Bazel does not request _validation outputs for exec dependencies. Apply the
# same platform transition in the exec configuration and request the probes
# from the public library in its target configuration too.
tool_checks = rule(
    implementation = _tool_checks_impl,
    attrs = {
        "_verify": attr.label(cfg = _core_only, default = "//build/toolchains:verify"),
        "_allowlist_function_transition": attr.label(default = "@bazel_tools//tools/allowlists/function_transition_allowlist"),
    },
)

def _boundary_impl(ctx):
    lib = ctx.attr.lib[0]
    checked_sysroot = ctx.attr._verify[0][DefaultInfo].files
    tree = ctx.attr.tree[InterpreterTree]
    package = ctx.label.package
    if not any([package == p or package.startswith(p + "/") for p in tree.roots]):
        fail("%s is outside the roots of %s" % (ctx.label, ctx.attr.tree.label))
    check_invocations(lib, tree.prefix, core_root = checked_sysroot.to_list()[0].root.path, tree = tree)
    groups = lib[OutputGroupInfo]
    return [
        _Interpreter(),
        lib[DefaultInfo],
        lib[rust_common.crate_info],
        lib[rust_common.dep_info],
        lib[CcInfo],
        OutputGroupInfo(
            clippy_checks = groups.clippy_checks,
            rustfmt_checks = groups.rustfmt_checks,
            _validation = depset(transitive = [groups.clippy_checks, groups.rustfmt_checks, checked_sysroot, ctx.attr._tool_checks[DefaultInfo].files]),
        ),
    ]

_boundary = rule(
    implementation = _boundary_impl,
    attrs = {
        "deps": attr.label_list(providers = [_Interpreter]),
        "tree": attr.label(providers = [InterpreterTree], mandatory = True),
        "_tool_checks": attr.label(cfg = "exec", default = "//build:tool_checks"),
        "_verify": attr.label(cfg = _core_only, default = "//build/toolchains:verify"),
        "lib": attr.label(cfg = _core_only, aspects = [rust_clippy_aspect, rustfmt_aspect]),
        "_allowlist_function_transition": attr.label(default = "@bazel_tools//tools/allowlists/function_transition_allowlist"),
    },
)

def lint_flags(profile):
    """A response file may contain lint levels, never overrides or further inputs."""
    native.genrule(
        name = profile + "_flags",
        srcs = [profile + "/clippy.args"],
        outs = [profile + "/checked.args"],
        cmd = """
LC_ALL=C awk '
    !/^-[ADFW][a-z_][a-z_0-9:]*$$/ { print "invalid lint option at line " NR; exit 1 }
    /^-[ADW]unsafe_code$$/ { print "conflicting unsafe_code level"; exit 1 }
    /^-Funsafe_code$$/ { safe++ }
    END { if (safe != 1) { print "expected one -Funsafe_code"; exit 1 } }
' $< >&2 && cp $< $@
""",
        tags = ["manual"],
    )

def _crate(rule_fn, name, src, profile, compile_data = [], **kwargs):
    tree = native.package_name().split("/")[0]
    if "/" in src or not src.endswith(".rs"):
        fail("crate root must be a local Rust source file")
    rust_inventory()
    flags = "//build:interpreter_flags" if profile == "interpreter" else "//%s:rust_tree" % tree
    layout = name + "_layout"

    # Keep the response file beside generated outputs. rules_rust expands
    # @files there when compile_data includes generated inputs.
    native.genrule(
        name = layout,
        testonly = kwargs.get("testonly", False),
        srcs = [src, flags],
        tools = ["//build:check_layout.sh"],
        outs = [layout + ".args"],
        cmd = "$(location //build:check_layout.sh) %s $(location %s) && cp $(location %s) $@" % (profile, src, flags),
        tags = ["manual"],
    )
    if profile == "interpreter":
        compile_data = compile_data + select({
            "//build:source_coverage": ["//build/toolchains:profiler_metadata"],
            "//conditions:default": [],
        })
    instrumentation = select({
        "//build:source_coverage": coverage_flags("$(BINDIR)", profile == "interpreter"),
        "//conditions:default": [],
    })
    if rule_fn != rust_library:
        instrumentation = instrumentation + select({
            "//build:source_coverage_linux": ["-Clink-arg=-Wl,--build-id=sha1"],
            "//conditions:default": [],
        })
    rule_fn(
        name = name,
        srcs = [src],
        crate_root = src,
        edition = "2024",
        compile_data = compile_data + [":" + layout],
        rustc_flags = ["@$(location :%s)" % layout] + instrumentation,
        clippy_config = "//build:" + profile + "/clippy.toml",
        **kwargs
    )

def _check_library_name(name):
    # The package basename is the unique library target in that directory.
    if name != native.package_name().split("/")[-1]:
        fail("put library %s in its own %s/BUILD.bazel" % (name, name))

def _crate_name(name, library, namespace):
    package = native.package_name()
    prefix = namespace + "_"
    if library:
        suffix = name
    else:
        # Tests and host programs often share names like "script" or "generate".
        parts = package.split("/")
        leaf = parts[-1]
        if name == leaf or name.startswith(leaf + "_"):
            parts = parts[:-1]
        suffix = "_".join(parts + [name])
    if prefix in suffix:
        fail("the Rust rules supply the crate prefix: //%s:%s" % (package, name))
    return prefix + suffix

def interpreter_library(name, src, deps = [], visibility = None, compile_data = [], namespace = None):
    tree = native.package_name().split("/")[0]
    suffix = "interpreter" if tree == native.package_name() else name
    _check_library_name(name)
    inner = name + "_core_only"
    _crate(
        rust_library,
        inner,
        src,
        "interpreter",
        compile_data = compile_data,
        deps = deps,
        crate_name = _crate_name(suffix, True, namespace or tree),
        target_compatible_with = ["//build:core_only"],
        visibility = ["//visibility:private"],
        tags = ["manual"],
    )
    _boundary(
        name = name,
        lib = ":" + inner,
        tree = "//%s:rust_tree" % tree,
        deps = deps,
        visibility = visibility,
    )

def _host(rule_fn, name, src, **kwargs):
    kwargs["target_compatible_with"] = kwargs.get("target_compatible_with", []) + select({
        "//build:core_only": ["@platforms//:incompatible"],
        "//conditions:default": [],
    })
    _crate(rule_fn, name, src, "global", crate_name = _crate_name(name, rule_fn == rust_library, native.module_name()), **kwargs)
    rust_clippy_test(name = name + "_clippy", targets = [":" + name], size = "small")
    rustfmt_test(name = name + "_fmt", targets = [":" + name], size = "small")

def host_binary(name, src, **kwargs):
    _host(rust_binary, name, src, **kwargs)

def host_test(name, src, **kwargs):
    kwargs.setdefault("testonly", True)
    _host(rust_test, name, src, **kwargs)

def host_library(name, src, **kwargs):
    _check_library_name(name)
    _host(rust_library, name, src, **kwargs)
