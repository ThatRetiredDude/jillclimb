"""Use the same Rust ABI for the host and the restricted interpreter sysroot."""

load("@rules_rs//rs/toolchains:declare_rustc_toolchains.bzl", "declare_rustc_toolchains")
load("@rules_rust//rust:rust_stdlib_filegroup.bzl", "rust_stdlib_filegroup")

_HOSTS = [
    "aarch64-apple-darwin",
    "aarch64-unknown-linux-gnu",
    "x86_64-apple-darwin",
    "x86_64-unknown-linux-gnu",
]
_TARGETS = _HOSTS + ["wasm64-unknown-unknown"]

def _filter_impl(ctx):
    files = []
    for crate in ["compiler_builtins", "core"]:
        selected = [
            f
            for f in ctx.files.std
            if f.basename.startswith("lib" + crate + "-") and f.extension in ["rlib", "rmeta"]
        ]
        if not selected:
            fail("missing sysroot crate: " + crate)
        for f in selected:
            # Source-built standard libraries do not have the prebuilt
            # archives' directory layout. Give both the same sysroot paths.
            out = ctx.actions.declare_file("lib/rustlib/%s/lib/%s" % (ctx.attr.triple, f.basename))
            ctx.actions.symlink(output = out, target_file = f)
            files.append(out)
    return [DefaultInfo(files = depset(files))]

_filter = rule(
    implementation = _filter_impl,
    attrs = {
        "std": attr.label(mandatory = True),
        "triple": attr.string(mandatory = True),
    },
)

def toolchains(version, branch_version):
    # Ask rules_rs for the release's target stdlib selector without registering
    # another set of compilers.
    declare_rustc_toolchains(
        name = "full",
        version = version,
        exec_triples = [],
        target_triples = _TARGETS,
    )
    coverage_triples = ["x86_64-unknown-linux-gnu"]
    native.alias(
        name = "selected_std",
        actual = select(
            {
                "@rules_rust//rust/toolchain/channel:stable": ":full_rust_std",
                "//build:branch_toolchain": "@coverage_std//:rust_std-x86_64-unknown-linux-gnu",
            },
            no_match_error = "nightly rustc is reserved for --config=branch_coverage",
        ),
    )
    _filter(
        name = "filtered",
        std = ":selected_std",
        triple = select({"@rules_rs//rs/platforms/config:" + t: t for t in _TARGETS}),
    )
    rust_stdlib_filegroup(name = "restricted", srcs = [":filtered"])
    native.alias(
        name = "sysroot",
        actual = select({
            "//build:core_only": ":restricted",
            "//conditions:default": ":selected_std",
        }),
    )

    # An interpreter dependency of a host tool may use the exec configuration.
    # Apply the same policy in both configurations, including Clippy.
    for name, release, hosts, triples in [
        ("jill", version, _HOSTS, _TARGETS),
        ("jill_branch", branch_version, coverage_triples, coverage_triples),
    ]:
        safety_flags = {triple: ["-Funsafe_code"] for triple in triples}
        declare_rustc_toolchains(
            name = name,
            version = release,
            edition = "2024",
            exec_triples = hosts,
            target_triples = triples,
            rust_std = ":sysroot",
            extra_rustc_flags = safety_flags,
            extra_exec_rustc_flags = safety_flags,
        )
