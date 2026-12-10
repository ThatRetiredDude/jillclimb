"""Linux host tools from the Rust distribution used for branch coverage."""

_NAME = "llvm-tools-nightly-x86_64-unknown-linux-gnu"
_ROOT = "llvm-tools-preview/lib/rustlib/x86_64-unknown-linux-gnu/"

def _llvm_tools_impl(ctx):
    ctx.download_and_extract(
        url = "https://static.rust-lang.org/dist/%s/%s.tar.xz" % (ctx.attr.date, _NAME),
        sha256 = ctx.attr.sha256,
        stripPrefix = _NAME,
    )

    # libLLVM looks for zlib relative to itself. Mirror the rustc_repository
    # pin from rules_rs so both the sandbox check and the collector use it.
    ctx.download_and_extract(
        url = [
            "https://archive.ubuntu.com/ubuntu/pool/main/z/zlib/zlib1g_1.3.dfsg-3.1ubuntu2.3_amd64.deb",
            "https://launchpad.net/ubuntu/+archive/primary/+files/zlib1g_1.3.dfsg-3.1ubuntu2.3_amd64.deb",
            "https://snapshot.ubuntu.com/ubuntu/20261110T000000Z/pool/main/z/zlib/zlib1g_1.3.dfsg-3.1ubuntu2.3_amd64.deb",
        ],
        sha256 = "376249c8de139568221dbb242318cc8cb8f02299e3a62b7432948e1754fbddf9",
        output = "zlib",
        type = ".deb",
    )
    ctx.extract("zlib/data.tar.zst", output = _ROOT + "lib", stripPrefix = "usr/lib/x86_64-linux-gnu")
    ctx.delete("zlib")
    ctx.file("BUILD.bazel", """
filegroup(
    name = "tools",
    srcs = ["git-commit-hash"] + glob(["%s" + f for f in [
        "bin/llvm-ar",
        "bin/llvm-cov",
        "bin/llvm-objcopy",
        "bin/llvm-profdata",
        "lib/libLLVM*",
        "lib/libz.so.1*",
    ]]),
    visibility = ["//visibility:public"],
)
""" % _ROOT)
    return ctx.repo_metadata(reproducible = True)

rust_llvm_tools = repository_rule(
    implementation = _llvm_tools_impl,
    attrs = {"date": attr.string(mandatory = True), "sha256": attr.string(mandatory = True)},
)
