"""Check compiler actions and join package-local inventories without a second crate list."""

load("@rules_rust//rust:defs.bzl", "rust_clippy_aspect", "rust_common")

_Inventory = provider(fields = ["entries"])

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

# Shared libraries cannot depend on an engine. Each engine can use itself
# and the restricted shared libraries, but cannot pull in the other engine.
INTERPRETERS = {"jillclimb": "jillclimb_", "willclimb": "willclimb_", "lib": "climb_", "extensions": "extension_"}

def _check_core_paths(label, args, root, sysroot):
    tree = label.package.split("/")[0]
    libraries = {root + "/lib/" + part + "/": INTERPRETERS["lib"] for part in ["compiler", "runtime"]}
    if tree != "lib":
        libraries[root + "/" + tree + "/"] = INTERPRETERS[tree]
    if tree == "extensions":
        for engine in ["jillclimb", "willclimb"]:
            libraries[root + "/" + engine + "/"] = INTERPRETERS[engine]
    profiler = root + "/build/toolchains/coverage"
    coverage = "-Cinstrument-coverage" in args
    for i, arg in enumerate(args):
        if arg.startswith("--extern"):
            if not any([arg.startswith("--extern=" + prefix) and arg.split("=")[-1].startswith(path) for path, prefix in libraries.items()]):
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

def check_invocations(target, core_root = None):
    """Check the actions in the actual configuration, including Clippy and metadata builds."""
    crate = _crate(target)
    label = target.label
    prefix = INTERPRETERS.get(label.package.split("/")[0], "jillclimb_")
    if not crate.name.startswith(prefix) or crate.name.count(prefix) != 1:
        fail("%s has invalid crate name %s" % (label, crate.name))
    if crate.name.startswith("jillclimb_probe_") or crate.name == "jillclimb_typecheck_client":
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
        if [arg for arg in args if arg in _UNSAFE_LEVELS] != ["-Funsafe_code"]:
            fail("%s %s must set exactly one unsafe_code level, -Funsafe_code" % (label, kind))
        command = args.index("--") + 1
        driver, source = args[command:command + 2]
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
    package = native.package_name()
    tree = package.split("/")[0]
    prefix = "//" + package + "/" if package else "//"
    core = []
    host = []
    rules = native.existing_rules()
    for r in rules.values():
        rust = "crate_name" in r
        executable = r["kind"].endswith("_binary") or r["kind"] == "genrule" and r.get("executable", False)
        if tree in INTERPRETERS and executable:
            fail("put build tools and generators under build/")
        if tree == "tests" and (rust or executable) and not r.get("testonly", False):
            fail("%s:%s must be testonly" % (package, r["name"]))
        if not rust:
            continue
        if tree in INTERPRETERS:
            public = r["name"].removesuffix("_core_only")
            if r["kind"] != "rust_library" or rules.get(public, {}).get("kind") != "_boundary":
                fail("interpreter libraries must use the core-only boundary")
            core.append(":" + public)
        elif tree in ["bin", "build", "tests"]:
            host.append(":" + r["name"])
        else:
            fail("unexpected Rust crate in //%s" % package)
    _inventory(
        name = name,
        children = [prefix + child + ":" + name for child in children],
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
        testonly = True,
        visibility = ["//visibility:private"],
    )
    _finish(
        name = "_rust_inventory",
        children = native.subpackages(include = children, exclude = exclude, allow_empty = True),
        visibility = ["//visibility:public"],
    )

def _test_impl(ctx):
    crates = {}
    failures = []
    for name, label in ctx.attr.inventory[_Inventory].entries.to_list():
        if name in crates:
            failures.append("%s and %s share crate name %s" % (crates[name], label, name))
        crates[name] = label
    for tree in ["jillclimb", "willclimb"]:
        facade = INTERPRETERS[tree] + "interpreter"
        if crates.get(facade) != Label("//" + tree):
            failures.append("expected public crate %s at //%s" % (facade, tree))
    return [AnalysisTestResultInfo(
        success = not failures,
        message = "\n".join(failures) if failures else "%d unique first-party crate names" % len(crates),
    )]

_inventory_test = rule(
    implementation = _test_impl,
    attrs = {"inventory": attr.label(providers = [_Inventory], mandatory = True)},
    analysis_test = True,
)

def crate_inventory_test(name):
    """Cover every package in the checkout."""
    rust_inventory()
    _inventory_test(
        name = name,
        inventory = ":_rust_inventory",
        size = "small",
    )
