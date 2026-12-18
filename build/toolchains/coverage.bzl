"""Instrument restricted Rust libraries and select matching LLVM host tools."""

load("@rules_cc//cc:action_names.bzl", "ACTION_NAMES")
load("@rules_cc//cc:find_cc_toolchain.bzl", "find_cc_toolchain", "use_cc_toolchain")
load("@rules_cc//cc/common:cc_common.bzl", "cc_common")
load("@rules_rust//rust:defs.bzl", "rust_common")

CoverageTools = provider("LLVM executables and their checked runtime inputs.", fields = ["cov", "profdata", "support"])

def coverage_flags(bin_dir, interpreter, branch = False):
    """Keep compiler, Clippy and core-only checks on the same search paths."""
    flags = ["-Cinstrument-coverage", "--remap-path-prefix=" + bin_dir + "=."]
    if branch:
        flags.append("-Zcoverage-options=branch")
    if interpreter:
        # The injected crate must resolve both directly and transitively.
        metadata = bin_dir + "/build/toolchains/coverage"
        flags.extend(["-Lcrate=" + metadata, "-Ldependency=" + metadata])
    return flags

def _metadata_impl(ctx):
    # rustc resolves the profiler even when emitting an rlib. Supply only its
    # metadata outside the sysroot. The runtime comes from the host at link.
    matches = [
        f
        for f in ctx.files.std
        if f.basename.startswith("libprofiler_builtins-") and f.extension == "rmeta"
    ]
    if len(matches) != 1:
        fail("expected exactly one profiler_builtins metadata file")
    out = ctx.actions.declare_file("coverage/" + matches[0].basename)
    ctx.actions.symlink(output = out, target_file = matches[0])
    return [DefaultInfo(files = depset([out]))]

profiler_metadata = rule(
    implementation = _metadata_impl,
    attrs = {"std": attr.label(mandatory = True)},
)

def _tools_impl(ctx):
    rust = ctx.toolchains[rust_common.toolchain_type]
    if ("jillclimb_branch_coverage" in ctx.features) != (ctx.attr.branch_llvm != None):
        fail("use --config=branch_coverage to select the matching compiler and LLVM tools")
    actions = [
        ("llvm-ar", ACTION_NAMES.cpp_link_static_library),
        ("llvm-cov", ACTION_NAMES.llvm_cov),
        ("llvm-objcopy", ACTION_NAMES.objcopy_embed_data),
        ("llvm-profdata", ACTION_NAMES.llvm_profdata),
    ]
    tools = {}
    revision = ""
    if ctx.attr.branch_llvm:
        # Retain the bundled shared library next to the tools in the sandbox.
        revisions = [f.path for f in ctx.files.branch_llvm if f.basename == "git-commit-hash"]
        if len(revisions) != 1:
            fail("missing LLVM build identity")
        revision = revisions[0]
        names = [name for name, _ in actions]
        found = [f for f in ctx.files.branch_llvm if f.basename in names]
        for f in found:
            tools[f.path] = ctx.actions.declare_file(f.basename)
    else:
        cc = find_cc_toolchain(ctx)
        features = cc_common.configure_features(ctx = ctx, cc_toolchain = cc)
        for tool, action in actions:
            path = cc_common.get_tool_for_action(feature_configuration = features, action_name = action)
            tools[path] = ctx.actions.declare_file(tool)
        found = [f for f in cc.all_files.to_list() if f.path in tools]
    if len(found) != len(actions):
        fail("missing LLVM coverage tools in the selected toolchain: %s" % tools.keys())
    for f in found:
        ctx.actions.symlink(output = tools[f.path], target_file = f)

    versions = ctx.actions.declare_file(ctx.label.name + ".versions")
    ctx.actions.run_shell(
        inputs = depset(tools.values() + ctx.files.branch_llvm, transitive = [rust.all_files]),
        outputs = [versions],
        arguments = [versions.path, rust.rustc.path, revision] + [t.path for t in tools.values()],
        mnemonic = "CheckCoverageTools",
        command = """
set -eu
out="$1"
"$2" -vV > "$out"
sysroot="${2%/bin/rustc}"
identity="$3"
shift 3
llvm=$(sed -n 's/^LLVM version: //p' "$out")
test -n "$llvm"
if test -n "$identity"; then
    commit=$(sed -n 's/^commit-hash: //p' "$out")
    release=$(sed -n 's/^release: //p' "$out")
    if test -z "$commit" || test "$commit" != "$(cat "$identity")"; then
        echo "rustc and llvm-tools must come from the same Rust commit" >&2
        exit 1
    fi
    llvm="$llvm-rust-$release"
    sha256sum "$sysroot"/lib/libLLVM.so.* "$sysroot/lib/libz.so.1" "$@" >> "$out"
fi
for tool in "$@"; do
    if test -n "$identity"; then
        libraries=$(LD_TRACE_LOADED_OBJECTS=1 "$tool")
        for lib in "$sysroot"/lib/libLLVM.so.* "$sysroot/lib/libz.so.1"; do
            loaded=$(echo "$libraries" | awk -v name="${lib##*/}" '$1 == name {print $3}')
            if ! cmp -s "$loaded" "$lib"; then
                echo "$tool must load the same ${lib##*/} as rustc" >&2
                exit 1
            fi
        done
    fi
    info=$("$tool" --version)
    echo "${tool##*/}" >> "$out"
    echo "$info" >> "$out"
    version=$(echo "$info" | sed -n 's/^ *LLVM version //p')
    if test -z "$identity"; then version="${version%None}"; fi
    if test "$version" != "$llvm"; then
        cat "$out" >&2
        echo "coverage requires the exact LLVM release used by rustc" >&2
        exit 1
    fi
done
""",
    )
    by_name = {f.basename: f for f in tools.values()}
    return [
        DefaultInfo(files = depset(tools.values() + [versions])),
        CoverageTools(
            cov = by_name["llvm-cov"],
            profdata = by_name["llvm-profdata"],
            support = depset([versions] + ctx.files.branch_llvm),
        ),
    ]

coverage_tools = rule(
    implementation = _tools_impl,
    attrs = {"branch_llvm": attr.label()},
    fragments = ["cpp"],
    toolchains = use_cc_toolchain() + [rust_common.toolchain_type],
)
