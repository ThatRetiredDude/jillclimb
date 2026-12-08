"""Instrument restricted Rust libraries and select matching LLVM host tools."""

load("@rules_cc//cc:action_names.bzl", "ACTION_NAMES")
load("@rules_cc//cc:find_cc_toolchain.bzl", "find_cc_toolchain", "use_cc_toolchain")
load("@rules_cc//cc/common:cc_common.bzl", "cc_common")
load("@rules_rust//rust:defs.bzl", "rust_common")

def coverage_flags(bin_dir, interpreter):
    """Keep compiler, Clippy and core-only checks on the same search paths."""
    flags = ["-Cinstrument-coverage", "--remap-path-prefix=" + bin_dir + "=."]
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
    cc = find_cc_toolchain(ctx)
    features = cc_common.configure_features(ctx = ctx, cc_toolchain = cc)
    actions = [
        ("llvm-ar", ACTION_NAMES.cpp_link_static_library),
        ("llvm-cov", ACTION_NAMES.llvm_cov),
        ("llvm-objcopy", ACTION_NAMES.objcopy_embed_data),
        ("llvm-profdata", ACTION_NAMES.llvm_profdata),
    ]
    tools = {}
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
        inputs = depset(tools.values(), transitive = [rust.all_files]),
        outputs = [versions],
        arguments = [versions.path, rust.rustc.path] + [t.path for t in tools.values()],
        mnemonic = "CheckCoverageTools",
        command = """
set -eu
out="$1"
"$2" -vV > "$out"
shift 2
llvm=$(sed -n 's/^LLVM version: //p' "$out")
test -n "$llvm"
for tool in "$@"; do
    info=$("$tool" --version)
    echo "${tool##*/}" >> "$out"
    echo "$info" >> "$out"
    version=$(echo "$info" | sed -n 's/^ *LLVM version //p')
    if test "${version%None}" != "$llvm"; then
        cat "$out" >&2
        echo "coverage requires the exact LLVM release used by rustc" >&2
        exit 1
    fi
done
""",
    )
    return [DefaultInfo(files = depset(tools.values() + [versions]))]

coverage_tools = rule(
    implementation = _tools_impl,
    fragments = ["cpp"],
    toolchains = use_cc_toolchain() + [rust_common.toolchain_type],
)
