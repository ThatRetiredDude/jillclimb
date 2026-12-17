"""Single-source Rust libraries with separate interpreter and host policies."""

load("@rules_cc//cc/common:cc_info.bzl", "CcInfo")
load("@rules_rs//rs:rust_binary.bzl", "rust_binary")
load("@rules_rs//rs:rust_library.bzl", "rust_library")
load("@rules_rs//rs:rust_shared_library.bzl", "rust_shared_library")
load("@rules_rs//rs:rust_test.bzl", "rust_test")
load("@rules_rust//rust:defs.bzl", "rust_clippy_aspect", "rust_clippy_test", "rust_common", "rustfmt_aspect", "rustfmt_test")
load("//build:cargo.bzl", "cargo_package")
load("//build:inventory.bzl", "InterpreterTree", "check_invocations", "rust_inventory")
load("//build/toolchains:check_sysroot.bzl", "INTERPRETER_FLAGS")
load("//build/toolchains:coverage.bzl", "coverage_flags")

_Interpreter = provider(fields = {
    "tree": "The policy target that owns this library.",
    "services": "Host services reachable within the tree, keyed by canonical label.",
})

def _core_only_impl(settings, _attr):
    # The transition also runs between interpreter crates. Preserve wasm64
    # on those edges without cross-compiling native code generators.
    platforms = settings["//command_line_option:platforms"]
    wasm = platforms and platforms[0] in [
        Label("@rules_rs//rs/platforms:wasm64-unknown-unknown"),
        Label("//build:wasm_interpreter"),
    ]
    return {
        "//command_line_option:platforms": ["//build:wasm_interpreter" if wasm else "//build:interpreter"],
        # "alloc" is the only enabled no_std mode in rules_rust. The
        # interpreter platform separately excludes alloc from the sysroot.
        "@rules_rust//rust/settings:no_std": "alloc",
    }

_core_only = transition(
    implementation = _core_only_impl,
    inputs = ["//command_line_option:platforms"],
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

def _dependency_policy(ctx, lib):
    # Propagate services within their owning tree. Crossing an engine
    # boundary is governed by interpreter_tree.
    services = {}
    for dep in ctx.attr.deps:
        if dep[_Interpreter].tree == ctx.attr.tree.label:
            services.update(dep[_Interpreter].services)
    if sorted(services) != sorted(ctx.attr.uses_services):
        fail("%s declares uses_services = %s but reaches %s" % (ctx.label, ctx.attr.uses_services, sorted(services)))
    if ctx.attr.host_service:
        services[str(ctx.label)] = True

    if ctx.attr.limit_deps or ctx.attr.forbidden_deps:
        # Use the transitioned Rust closure. Import aliases do not change
        # the owning target. Strip the private suffix to match public labels.
        reached = {str(c.owner).removesuffix("_core_only"): True for c in lib[rust_common.dep_info].transitive_crates.to_list()}
        if ctx.attr.limit_deps and sorted(reached) != sorted(ctx.attr.expected_deps):
            fail("%s declares expected_deps = %s but reaches %s" % (ctx.label, ctx.attr.expected_deps, sorted(reached)))
        for forbidden in ctx.attr.forbidden_deps:
            if forbidden in reached:
                fail("%s must stay independent of %s" % (ctx.label, forbidden))
    return _Interpreter(tree = ctx.attr.tree.label, services = services)

def _boundary_impl(ctx):
    lib = ctx.attr.lib[0]
    checked_sysroot = ctx.attr._verify[0][DefaultInfo].files
    tree = ctx.attr.tree[InterpreterTree]
    package = ctx.label.package
    if not any([package == p or package.startswith(p + "/") for p in tree.roots]):
        fail("%s is outside the roots of %s" % (ctx.label, ctx.attr.tree.label))
    check_invocations(ctx, lib, tree.prefix, core_root = checked_sysroot.to_list()[0].root.path, tree = tree)
    groups = lib[OutputGroupInfo]
    return [
        _dependency_policy(ctx, lib),
        cargo_package(lib[rust_common.crate_info], ctx.files.compile_data),
        lib[DefaultInfo],
        lib[rust_common.crate_info],
        lib[rust_common.dep_info],
        lib[CcInfo],
        OutputGroupInfo(
            clippy_checks = groups.clippy_checks,
            rustfmt_checks = groups.rustfmt_checks,
            _validation = depset(ctx.files.validations, transitive = [groups.clippy_checks, groups.rustfmt_checks, checked_sysroot, ctx.attr._tool_checks[DefaultInfo].files]),
        ),
    ]

_boundary = rule(
    implementation = _boundary_impl,
    attrs = {
        "compile_data": attr.label_list(cfg = _core_only, allow_files = True),
        "deps": attr.label_list(cfg = _core_only, providers = [_Interpreter]),
        "host_service": attr.bool(),
        "uses_services": attr.string_list(),
        "limit_deps": attr.bool(),
        "expected_deps": attr.string_list(),
        "forbidden_deps": attr.string_list(),
        "tree": attr.label(providers = [InterpreterTree], mandatory = True),
        "validations": attr.label_list(),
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
        package_metadata = ["//:license"],
        srcs = [profile + "/clippy.args"],
        outs = [profile + "/checked.args"],
        cmd = """
LC_ALL=C awk '
    !/^-[ADFW][a-z_][a-z_0-9:]*$$/ { print "invalid lint option at line " NR; exit 1 }
    /^-[ADFW]unsafe_code$$/ { print "set unsafe_code on the crate, outside the lint file"; exit 1 }
' $< >&2 && cp $< $@
""",
        tags = ["manual"],
    )

def _crate(rule_fn, name, src, profile, compile_data = [], rustc_flags = [], **kwargs):
    tree = native.package_name().split("/")[0]
    if "/" in src or not src.endswith(".rs"):
        fail("crate root must be a local Rust source file")
    rust_inventory(testonly = profile != "interpreter")
    flags = "//build:interpreter_flags" if profile == "interpreter" else "//%s:rust_tree" % tree
    layout = name + "_layout"

    # Keep the response file beside generated outputs. rules_rust expands
    # @files there when compile_data includes generated inputs.
    native.genrule(
        name = layout,
        package_metadata = ["//:license"],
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
        "//build:branch_coverage": coverage_flags("$(BINDIR)", profile == "interpreter", branch = True),
        "//build:source_coverage": coverage_flags("$(BINDIR)", profile == "interpreter"),
        "//conditions:default": [],
    })
    if rule_fn != rust_library:
        instrumentation = instrumentation + select({
            "//build:source_coverage_linux": ["-Clink-arg=-Wl,--build-id=sha1"],
            "//conditions:default": [],
        })

    # The project licenses each single-source crate. Embedded data needs
    # its own attribution on the rule that supplies it.
    kwargs.setdefault("package_metadata", ["//:license"])
    rule_fn(
        name = name,
        srcs = [src],
        crate_root = src,
        edition = "2024",
        compile_data = compile_data + [":" + layout],
        rustc_flags = ["@$(location :%s)" % layout] + instrumentation + rustc_flags,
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

def _labels(names):
    # These comparisons must not add dependency edges to the Rust graph.
    return [str(native.package_relative_label(n)) for n in names]

def interpreter_library(
        name,
        src,
        deps = [],
        visibility = None,
        compile_data = [],
        crate_name = None,
        namespace = None,
        host_service = False,
        uses_services = [],
        expected_deps = None,
        forbidden_deps = [],
        validations = []):
    """Build a core-only library. Dependency checks include indirect imports.

    A host_service must be listed in uses_services by consumers within its
    tree. For a small interface, expected_deps fixes its entire Rust closure.
    Use forbidden_deps to keep a larger consumer independent of specific APIs.
    Additional validations run when building the library or its consumers.
    """
    tree = native.package_name().split("/")[0]
    _check_library_name(name)
    inner = name + "_core_only"
    _crate(
        rust_library,
        inner,
        src,
        "interpreter",
        rustc_flags = INTERPRETER_FLAGS,
        compile_data = compile_data,
        deps = deps,
        crate_name = crate_name or _crate_name(name, True, namespace or tree),
        target_compatible_with = ["//build:core_only"],
        visibility = ["//visibility:private"],
        tags = ["manual"],
    )
    _boundary(
        name = name,
        compile_data = compile_data,
        package_metadata = ["//:license"],
        lib = ":" + inner,
        tree = "//%s:rust_tree" % tree,
        deps = deps,
        validations = validations,
        host_service = host_service,
        uses_services = _labels(uses_services),
        limit_deps = expected_deps != None,
        expected_deps = _labels(expected_deps or []),
        forbidden_deps = _labels(forbidden_deps),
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

def host_shared_library(name, src, **kwargs):
    _host(rust_shared_library, name, src, **kwargs)

def host_test(name, src, **kwargs):
    kwargs.setdefault("testonly", True)
    _host(rust_test, name, src, **kwargs)

def host_library(name, src, **kwargs):
    _check_library_name(name)
    _host(rust_library, name, src, **kwargs)
