"""Check compiler actions and join package-local inventories without a second crate list."""

load("@rules_rust//rust:defs.bzl", "rust_clippy_aspect", "rust_common")

_Inventory = provider(fields = ["entries"])

def _crate(target):
    if rust_common.test_crate_info in target:
        return target[rust_common.test_crate_info].crate
    return target[rust_common.crate_info]

def _check_core_paths(label, args, root, sysroot):
    library = root + "/jillclimb/"
    profiler = root + "/build/toolchains/coverage"
    coverage = "-Cinstrument-coverage" in args
    for i, arg in enumerate(args):
        if arg.startswith("--extern"):
            if not arg.startswith("--extern=jillclimb_") or not arg.split("=")[-1].startswith(library):
                fail("%s has an external interpreter dependency: %s" % (label, arg))
        elif arg == "-L":
            arg = args[i + 1]
            if not arg.startswith(sysroot + "/lib/rustlib/"):
                fail("%s searches outside its sysroot: %s" % (label, arg))
        elif arg.startswith("-L"):
            if coverage and arg in ["-Lcrate=" + profiler, "-Ldependency=" + profiler]:
                continue
            if not arg.startswith("-Ldependency=" + library):
                fail("%s has an unexpected interpreter search path: %s" % (label, arg))
        else:
            continue
        if ".." in arg.split("/"):
            fail("%s has a non-canonical interpreter path: %s" % (label, arg))

def check_invocations(target, core_root = None):
    """Check the actions in the actual configuration, including Clippy and metadata builds."""
    crate = _crate(target)
    label = target.label
    if not crate.name.startswith("jillclimb_") or crate.name.count("jillclimb_") != 1:
        fail("%s has invalid crate name %s" % (label, crate.name))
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
        if "-Funsafe_code" not in args:
            fail("%s %s lacks the toolchain forbid" % (label, kind))
        driver, source = args[args.index("--") + 1:args.index("--") + 3]
        tool = "clippy-driver" if kind == "Clippy" else "rustc"
        if not driver.startswith(root + "/build/toolchains/jill_") or not driver.endswith("/bin/" + tool):
            fail("%s %s bypasses the Jillclimb toolchain" % (label, kind))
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
            _check_core_paths(label, args, root, sysroot)
    if not ("Rustc" in found and "Clippy" in found):
        fail("%s must compile and run Clippy" % label)

def _inventory_impl(ctx):
    entries = []
    roots = {}
    for target in ctx.attr.host:
        check_invocations(target)
    for target in ctx.attr.host + ctx.attr.core:
        crate = _crate(target)
        source = crate.root.short_path
        roots[source] = True
        entries.append((crate.name, target.label))
    files = {f.short_path: True for f in ctx.files.sources}
    if files != roots:
        fail("%s declares Rust roots %s, but has sources %s" % (ctx.label.package, roots.keys(), files.keys()))
    return [_Inventory(entries = depset(entries, transitive = [t[_Inventory].entries for t in ctx.attr.children]))]

_inventory = rule(
    implementation = _inventory_impl,
    attrs = {
        "children": attr.label_list(providers = [_Inventory]),
        "core": attr.label_list(),
        "host": attr.label_list(aspects = [rust_clippy_aspect]),
        "sources": attr.label(),
    },
)

def _finish_impl(name, visibility, children):
    core = []
    host = []
    for r in native.existing_rules().values():
        if "crate_name" not in r:
            continue
        if native.package_name().split("/")[0] == "jillclimb":
            if r["kind"] != "rust_library" or not r["name"].endswith("_core_only"):
                fail("interpreter libraries must use the core-only boundary")
            core.append(":" + r["name"].removesuffix("_core_only"))
        else:
            host.append(":" + r["name"])
    _inventory(
        name = name,
        children = ["//%s/%s:%s" % (native.package_name(), child, name) for child in children],
        core = core,
        host = host,
        sources = ":_rust_sources",
        tags = ["manual"],
        testonly = True,
        visibility = visibility,
    )

_finish = macro(
    implementation = _finish_impl,
    attrs = {"children": attr.string_list(configurable = False)},
    finalizer = True,
)

def rust_inventory():
    """Register once per package. Packages with only data or subpackages call this explicitly."""
    if native.existing_rule("_rust_sources"):
        return
    native.filegroup(
        name = "_rust_sources",
        srcs = native.glob(["**/*.rs"], allow_empty = True),
        tags = ["manual"],
        visibility = ["//visibility:private"],
    )
    _finish(
        name = "_rust_inventory",
        children = native.subpackages(include = ["**"], allow_empty = True),
        visibility = ["//visibility:public"],
    )

def _test_impl(ctx):
    crates = {}
    failures = []
    for package in ctx.attr.packages:
        for name, label in package[_Inventory].entries.to_list():
            if name in crates:
                failures.append("%s and %s share crate name %s" % (crates[name], label, name))
            crates[name] = label
    if crates.get("jillclimb_interpreter") != Label("//jillclimb"):
        failures.append("expected public crate jillclimb_interpreter at //jillclimb")
    return [AnalysisTestResultInfo(
        success = not failures,
        message = "\n".join(failures) if failures else "%d unique first-party crate names" % len(crates),
    )]

_inventory_test = rule(
    implementation = _test_impl,
    attrs = {"packages": attr.label_list(providers = [_Inventory])},
    analysis_test = True,
)

def crate_inventory_test(name):
    """Cover every package under the three first-party trees in the checkout."""
    packages = native.subpackages(include = ["build", "jillclimb", "tests/**"])
    _inventory_test(
        name = name,
        packages = ["//%s:_rust_inventory" % package for package in packages],
        size = "small",
    )
