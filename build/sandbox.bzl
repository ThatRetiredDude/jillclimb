"""Pinned userspace for the Linux execution platform."""

_VERSION = "24.04.5"

# https://cdimage.ubuntu.com/ubuntu-base/releases/24.04.5/release/SHA256SUMS
_DIGESTS = {
    "amd64": "e77b6f10c2590cef872b33ee9f635a0e3fd1f57fb074c0e52b5c7f56147a0c86",
    "arm64": "a91d5a93010193712d346d761372b7c9db6dfcf093893161c64ca107f05914f2",
}

def _sandbox_impl(ctx):
    arch = {"x86_64": "amd64", "aarch64": "arm64"}.get(ctx.os.arch, ctx.os.arch)
    if ctx.os.name != "linux" or arch not in _DIGESTS:
        fail("the execution sandbox requires x86-64 or ARM64 Linux")
    sha = _DIGESTS[arch]
    ctx.download_and_extract(
        url = "https://cdimage.ubuntu.com/ubuntu-base/releases/%s/release/ubuntu-base-%s-base-%s.tar.gz" % (_VERSION, _VERSION, arch),
        sha256 = sha,
    )

    # Archive extraction rebases absolute /etc/alternatives symlinks onto
    # the host. Keep the required tools self-contained under /usr/bin.
    for name, tool in {"awk": "mawk", "which": "which.debianutils"}.items():
        ctx.delete("usr/bin/" + name)
        ctx.rename("usr/bin/" + tool, "usr/bin/" + name)
    for name in ["pager", "nawk"]:
        ctx.delete("usr/bin/" + name)

    if arch == "arm64":
        # ARM64's ELF interpreter lives under /lib.
        ctx.file("usr/lib64/.keep", "", executable = False)

    # The mount contents must participate in the execution platform cache key.
    ctx.file("BUILD.bazel", """
platform(
    name = "linux",
    parents = ["@platforms//host"],
    exec_properties = {"jillclimb-userspace": "%s"},
    visibility = ["//visibility:public"],
)
""" % sha)

sandbox_root = repository_rule(implementation = _sandbox_impl)
