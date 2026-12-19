"""Check compiler actions and join package-local inventories without a second crate list."""

load("@rules_rust//rust:defs.bzl", "rust_clippy_aspect", "rust_common")
load("//build:cargo.bzl", "CargoPackages")
load("//build/toolchains:check_sysroot.bzl", "SYSROOT_PROBES")

_Inventory = provider(fields = ["entries", "sources"])

# Rust accepts both lint spellings and separate, short or long options.
_UNSAFE_LEVELS = {
    level + lint: True
    for lint in ["unsafe_code", "unsafe-code"]
    for level in ["", "-A", "-D", "-F", "-W", "-A=", "-D=", "-F=", "-W=", "--allow=", "--deny=", "--forbid=", "--warn="]
}

def _crate(target):
    if rust_common.test_crate_info in target:
        return target[rust_common.test_crate_info].crate
    return target[rust_common.crate_info]

# A top-level package can declare exactly one Rust policy. Core boundaries
# require InterpreterTree; host crates require the checked flags from HostTree.
InterpreterTree = provider(fields = ["prefix", "namespace_crate", "roots", "libraries"])
_HostTree = provider(fields = ["prefix", "tests_only"])

def _tree_root(testonly):
    package = native.package_name()
    if not package or "/" in package:
        fail("declare a Rust tree in its top-level package")
    rust_inventory(testonly = testonly)

def _host_tree_impl(ctx):
    return [
        _HostTree(prefix = ctx.attr.prefix, tests_only = ctx.attr.tests_only),
        DefaultInfo(files = ctx.attr._flags[DefaultInfo].files),
    ]

_host_tree = rule(
    implementation = _host_tree_impl,
    attrs = {
        "prefix": attr.string(),
        "tests_only": attr.bool(),
        "_flags": attr.label(default = "//build:global_flags"),
    },
)

def host_tree(tests_only = False):
    """Allow host tools or tests under this package, including generated tools."""
    _tree_root(testonly = True)
    _host_tree(
        name = "rust_tree",
        package_metadata = ["//:license"],
        prefix = native.module_name() + "_",
        tests_only = tests_only,
        testonly = tests_only,
        visibility = ["//%s:__subpackages__" % native.package_name()],
    )

def _tree_impl(ctx):
    tree = ctx.label.package
    namespace = ctx.attr.namespace or tree
    prefix = namespace + "_"
    roots = []
    for child in ctx.attr.subdirs:
        if not child or child.startswith(".") or "/" in child:
            fail("expected a child directory of //%s, got %r" % (tree, child))
        roots.append(tree + "/" + child)
    if not roots:
        roots = [tree]

    # A bare facade must match the whole --extern name, not just its prefix.
    imports = ("--extern=" + prefix,)
    if ctx.attr.export_namespace:
        imports += ("--extern=" + namespace + "=",)
    libraries = {path: imports for path in roots}
    for dep in ctx.attr.deps:
        libraries.update(dep[InterpreterTree].libraries)
    return [InterpreterTree(
        prefix = prefix,
        namespace_crate = namespace if ctx.attr.export_namespace else None,
        roots = roots,
        libraries = libraries,
    )]

_tree = rule(
    implementation = _tree_impl,
    attrs = {
        "deps": attr.label_list(providers = [InterpreterTree]),
        "export_namespace": attr.bool(),
        "namespace": attr.string(),
        "subdirs": attr.string_list(),
    },
)

def interpreter_tree(deps = [], namespace = "", subdirs = [], export_namespace = False):
    """Declare which interpreter trees this tree may import, transitively."""
    _tree_root(testonly = False)
    _tree(
        name = "rust_tree",
        deps = deps,
        export_namespace = export_namespace,
        namespace = namespace,
        subdirs = subdirs,
        visibility = ["//visibility:public"],
    )

def _check_core_paths(label, args, root, sysroot, tree, macros, plugin_dirs):
    libraries = {root + "/" + path + "/": names for path, names in tree.libraries.items()}
    profiler = root + "/build/toolchains/coverage"
    coverage = "-Cinstrument-coverage" in args

    # Accept only the exact declared compiler plugins, never arbitrary
    # libraries from the execution platform or a plugin's dependencies.
    plugin_flags = ["-Ldependency=" + path for path in plugin_dirs.to_list()]
    for dep in macros.to_list():
        tool = dep.crate_info
        if tool.type != "proc-macro" or tool.owner.repo_name or tool.deps or tool.proc_macro_deps:
            fail("%s requires a dependency-free first-party proc macro: %s" % (label, tool.owner))
        plugin_flags.append("--extern=%s=%s" % (tool.name, tool.output.path))
    for i, arg in enumerate(args):
        if arg in plugin_flags:
            continue
        if arg.startswith("--extern"):
            if not any([arg.startswith(names) and arg.split("=")[-1].startswith(path) for path, names in libraries.items()]):
                fail("%s has an external interpreter dependency: %s" % (label, arg))
        elif arg == "-L":
            arg = args[i + 1]
            if not arg.startswith(sysroot + "/lib/rustlib/"):
                fail("%s searches outside its sysroot: %s" % (label, arg))
        elif arg.startswith("-L"):
            if coverage and arg in ["-Lcrate=" + profiler, "-Ldependency=" + profiler]:
                continue
            if not any([(arg + "/").startswith("-Ldependency=" + path) for path in libraries]):
                fail("%s has an unexpected interpreter search path: %s" % (label, arg))
        else:
            continue
        if ".." in arg.split("/"):
            fail("%s has a non-canonical interpreter path: %s" % (label, arg))

def _check_coverage(ctx, label, args, driver):
    source = "jillclimb_source_coverage" in ctx.features
    branch = "jillclimb_branch_coverage" in ctx.features
    nightly = "/jill_branch_" in driver
    if branch and not source and not ctx.configuration.is_tool_configuration():
        fail("%s needs source instrumentation for branch coverage" % label)
    if branch != nightly:
        fail("%s: select nightly rustc and --config=branch_coverage together" % label)
    expected = ["-Cinstrument-coverage"] if source else []
    if branch and source:
        expected.append("-Zcoverage-options=branch")

    # Reject alternate or repeated switches that would change the effective mode.
    coverage = [
        arg
        for arg in args
        if arg.replace("_", "-").startswith((
            "-Cinstrument-coverage",
            "-C=instrument-coverage",
            "--codegen=instrument-coverage",
            "instrument-coverage",
            "-Zcoverage-options",
            "-Z=coverage-options",
            "coverage-options",
        ))
    ]
    if coverage != expected:
        fail("%s has unexpected Rust coverage options %s, expected %s" % (label, coverage, expected))

def check_invocations(ctx, target, prefix, core_root = None, tree = None, plugin_dirs = None):
    """Check the actions in the actual configuration, including Clippy and metadata builds."""
    crate = _crate(target)
    label = target.label
    namespace_crate = tree and crate.name == tree.namespace_crate
    if not namespace_crate and (not crate.name.startswith(prefix) or crate.name.count(prefix) != 1):
        fail("%s has invalid crate name %s" % (label, crate.name))
    if crate.name.startswith(prefix + "probe_") or crate.name == prefix + "typecheck_client":
        fail("%s uses a name reserved for compiler controls" % label)
    root = crate.output.root.path
    if core_root and root != core_root:
        fail("%s and its core sysroot checks use different configurations" % label)
    layout = "@${pwd}/%s/%s/%s_layout.args" % (root, label.package, label.name)
    found = {}
    for action in target.actions:
        kind = action.mnemonic
        if kind != "Clippy" and not kind.startswith("Rustc"):
            continue
        found[kind] = True
        args = action.argv
        if core_root and [arg for arg in args if arg in _UNSAFE_LEVELS] != ["-Funsafe_code"]:
            fail("%s %s must set exactly one unsafe_code level, -Funsafe_code" % (label, kind))
        command = args.index("--") + 1
        driver, source = args[command:command + 2]
        tool = "clippy-driver" if kind == "Clippy" else "rustc"
        if not driver.startswith(root + "/build/toolchains/jill_") or not driver.endswith("/bin/" + tool):
            fail("%s %s bypasses the jillclimb toolchain" % (label, kind))
        _check_coverage(ctx, label, args, driver)
        sysroot = driver.removesuffix("/bin/" + tool)
        expected = [
            "--crate-name=" + crate.name,
            "--sysroot=" + sysroot,
            layout,
        ]
        policy = [arg for arg in args if arg.startswith(("--crate-name", "--sysroot", "@", "--cap-lints", "--force-warn"))]
        if sorted(policy) != sorted(expected) or source != crate.root.path:
            fail("%s %s has unexpected compiler inputs: %s" % (label, kind, policy))
        if core_root:
            _check_core_paths(label, args, root, sysroot, tree, crate.proc_macro_deps, plugin_dirs)
    if not ("Rustc" in found and "Clippy" in found):
        fail("%s must compile and run Clippy" % label)

def _inventory_impl(ctx):
    entries = []
    roots = {}
    test_data = {f.short_path: True for f in ctx.files.probes}
    files = {f.short_path: True for f in ctx.files.sources}
    if ctx.attr.host_tree:
        policy = ctx.attr.host_tree[_HostTree]
        if policy.tests_only and ctx.attr.non_tests:
            fail("%s must be testonly in //%s" % (ctx.attr.non_tests, ctx.label.package))
        for target in ctx.attr.host:
            check_invocations(ctx, target, policy.prefix)
            crate = _crate(target)
            if policy.tests_only and crate.is_test:
                # Standalone compiler clients and included test modules must
                # be actual inputs of a local test. Keep all other Rust
                # sources subject to the crate-root and action checks.
                for data in crate.compile_data_targets.to_list():
                    for f in data[DefaultInfo].files.to_list():
                        if f.is_source and f.short_path in files:
                            test_data[f.short_path] = True
    for target in ctx.attr.host + ctx.attr.core:
        crate = _crate(target)
        source = crate.root.short_path
        roots[source] = True
        entries.append((crate.name, target.label))
    claimed = roots | test_data
    if files != claimed:
        missing = [p for p in claimed if p not in files]
        unclaimed = [p for p in files if p not in claimed]
        fail("%s has missing Rust roots %s and unclaimed Rust sources %s" % (ctx.label.package, missing, unclaimed))
    return [
        _Inventory(
            entries = depset(entries, transitive = [t[_Inventory].entries for t in ctx.attr.children]),
            sources = depset(ctx.files.sources, transitive = [t[_Inventory].sources for t in ctx.attr.children]),
        ),
        CargoPackages(packages = depset(transitive = [t[CargoPackages].packages for t in ctx.attr.core + ctx.attr.children])),
        OutputGroupInfo(interpreter_rlibs = depset(
            transitive = [t[OutputGroupInfo].interpreter_rlibs for t in ctx.attr.core + ctx.attr.children],
        )),
    ]

_inventory = rule(
    implementation = _inventory_impl,
    attrs = {
        "children": attr.label_list(providers = [_Inventory]),
        "core": attr.label_list(),
        "host": attr.label_list(aspects = [rust_clippy_aspect]),
        "probes": attr.label_list(allow_files = [".rs"]),
        "sources": attr.label(),
        "host_tree": attr.label(providers = [_HostTree]),
        "non_tests": attr.string_list(),
    },
)

def _finish_impl(name, visibility, children, testonly):
    package = native.package_name()
    tree = package.split("/")[0]
    prefix = "//" + package + "/" if package else "//"
    core = []
    host = []
    host_tree = None
    non_tests = []
    probes = []
    rules = native.existing_rules()
    for r in rules.values():
        if r["kind"] == "check_sysroot":
            probes = SYSROOT_PROBES
        rust = "crate_name" in r
        executable = r["kind"].endswith("_binary") or r["kind"] == "genrule" and r.get("executable", False)
        if not rust and not executable:
            continue
        public = r["name"].removesuffix("_core_only")
        if r["kind"] == "rust_library" and rules.get(public, {}).get("kind") == "_boundary":
            core.append(":" + public)
            continue

        # An executable or crate without a core boundary must belong to a
        # declared host tree. Unknown trees have no matching policy target.
        host_tree = "//%s:rust_tree" % tree
        if not r.get("testonly", False):
            non_tests.append(r["name"])
        if rust:
            host.append(":" + r["name"])
    _inventory(
        name = name,
        children = [prefix + child + ":" + name for child in children],
        core = core,
        host = host,
        host_tree = host_tree,
        non_tests = non_tests,
        # Claim only the verifier's fixed private inputs, never a directory glob.
        probes = probes,
        sources = ":_rust_sources",
        tags = ["manual"],
        testonly = testonly,
        visibility = visibility,
    )

_finish = macro(
    implementation = _finish_impl,
    attrs = {
        "children": attr.string_list(configurable = False),
        "testonly": attr.bool(configurable = False),
    },
    finalizer = True,
)

def rust_inventory(testonly = True):
    """Register once per package. Packages with only data or subpackages call this explicitly."""
    if native.existing_rule("_rust_sources"):
        return

    # At the root, avoid walking Bazel's output symlinks back into the checkout.
    # glob stops at package boundaries. subpackages supplies those children.
    exclude = []
    sources = ["**/*.rs"]
    children = ["**"]
    if not native.package_name():
        exclude = [".git", "bazel-*"]
        top = native.glob(["*"], exclude = exclude, exclude_directories = 0)
        sources = ["*.rs"] + [entry + "/**/*.rs" for entry in top]
        children = ["*"] + [entry + "/**" for entry in top]
    native.filegroup(
        name = "_rust_sources",
        srcs = native.glob(sources, allow_empty = True),
        tags = ["manual"],
        testonly = testonly,
        visibility = ["//visibility:private"],
    )
    _finish(
        name = "_rust_inventory",
        testonly = testonly,
        children = native.subpackages(include = children, exclude = exclude, allow_empty = True),
        visibility = ["//visibility:public"],
    )

def rust_sources(inventory):
    """Original sources, not the toolchain's symlinks beside generated data."""
    return inventory[_Inventory].sources

def _test_impl(ctx):
    crates = {}
    failures = []
    for name, label in ctx.attr.inventory[_Inventory].entries.to_list():
        if name in crates:
            failures.append("%s and %s share crate name %s" % (crates[name], label, name))
        crates[name] = label
    for label, name in ctx.attr.facades.items():
        if crates.get(name) != Label(label):
            failures.append("expected public crate %s at %s" % (name, label))
    return [AnalysisTestResultInfo(
        success = not failures,
        message = "\n".join(failures) if failures else "%d unique first-party crate names" % len(crates),
    )]

_inventory_test = rule(
    implementation = _test_impl,
    attrs = {
        "inventory": attr.label(providers = [_Inventory], mandatory = True),
        "facades": attr.string_dict(mandatory = True),
    },
    analysis_test = True,
)

def crate_inventory_test(name, facades):
    """Cover every package in the checkout."""
    rust_inventory()
    _inventory_test(
        name = name,
        inventory = ":_rust_inventory",
        facades = facades,
        size = "small",
    )
