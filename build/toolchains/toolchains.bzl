"""Use the same Rust ABI for the host and the restricted interpreter sysroot."""

load("@rules_rs//rs/toolchains:declare_rustc_toolchains.bzl", "declare_rustc_toolchains")
load("@rules_rust//rust:rust_stdlib_filegroup.bzl", "rust_stdlib_filegroup")

_TRIPLES = [
    "aarch64-apple-darwin",
    "aarch64-unknown-linux-gnu",
    "x86_64-apple-darwin",
    "x86_64-unknown-linux-gnu",
]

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
            out = ctx.actions.declare_file("lib/rustlib/" + f.path.split("/lib/rustlib/")[1])
            ctx.actions.symlink(output = out, target_file = f)
            files.append(out)
    return [DefaultInfo(files = depset(files))]

_filter = rule(implementation = _filter_impl, attrs = {"std": attr.label(mandatory = True)})

def toolchains(version):
    # Ask rules_rs for the release's target stdlib selector without registering
    # another set of compilers.
    declare_rustc_toolchains(
        name = "full",
        version = version,
        exec_triples = [],
        target_triples = _TRIPLES,
    )
    _filter(name = "filtered", std = ":full_rust_std")
    rust_stdlib_filegroup(name = "restricted", srcs = [":filtered"])
    native.alias(
        name = "sysroot",
        actual = select({
            "//build:core_only": ":restricted",
            "//conditions:default": ":full_rust_std",
        }),
    )

    # An interpreter dependency of a host tool may use the exec configuration.
    # Apply the same policy in both configurations, including Clippy.
    safety_flags = {triple: ["-Funsafe_code"] for triple in _TRIPLES}
    declare_rustc_toolchains(
        name = "jill",
        version = version,
        edition = "2024",
        exec_triples = _TRIPLES,
        target_triples = _TRIPLES,
        rust_std = ":sysroot",
        extra_rustc_flags = safety_flags,
        extra_exec_rustc_flags = safety_flags,
    )
