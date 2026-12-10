"""Callgrind and the Linux dynamic loader used by both launcher and client."""

# Ubuntu Noble's signed dists/noble/InRelease authenticates the hashes in
# main/binary-{amd64,arm64}/Packages.xz. Use the immutable release pocket.
_PLATFORMS = {
    "x86_64": struct(
        archive = "https://archive.ubuntu.com/ubuntu",
        arch = "amd64",
        loader = "ld-linux-x86-64.so.2",
        valgrind = "744e081e5cf3d5c598b499dbb7d2250ea3f2869dde4a4d7b231fe6114f347d7d",
        libc6 = "af36c7ac770770fe3d3c10e85d6bc538e76e57570ba7db7d397fb9f654783ef3",
    ),
    "aarch64": struct(
        archive = "https://ports.ubuntu.com/ubuntu-ports",
        arch = "arm64",
        loader = "ld-linux-aarch64.so.1",
        valgrind = "14c11555cadda5b14fdd383340146afe98408728aba403d6240583d85d36d05f",
        libc6 = "04d7cb73e608b41713b63ef915577f7f5d75e95b1b33174e82e05687fdb6cfaf",
    ),
}

def _deb(ctx, platform, package, sha256):
    ctx.download_and_extract(
        url = "%s/pool/main/%s_%s.deb" % (platform.archive, package, platform.arch),
        sha256 = sha256,
        output = "deb",
    )
    ctx.extract("deb/data.tar.zst", output = "root")
    ctx.delete("deb")

def _valgrind(ctx):
    cpu = {"amd64": "x86_64", "arm64": "aarch64"}.get(ctx.os.arch, ctx.os.arch)
    platform = _PLATFORMS.get(cpu)
    if ctx.os.name != "linux" or platform == None:
        fail("Callgrind requires x86-64 or ARM64 Linux")

    _deb(ctx, platform, "v/valgrind/valgrind_3.22.0-0ubuntu3", platform.valgrind)
    _deb(ctx, platform, "g/glibc/libc6_2.39-0ubuntu8", platform.libc6)

    # The distro's shell wrapper searches the host for debug libraries.
    # Invoke its ELF launcher directly and keep the tool and loader together.
    tools = [
        "callgrind-%s-linux" % platform.arch,
        "vgpreload_core-%s-linux.so" % platform.arch,
    ]
    libraries = [
        platform.loader,
        "libc.so.6",
        "libdl.so.2",
        "libm.so.6",
        "libpthread.so.0",
        "librt.so.1",
    ]
    ctx.rename("root/usr/bin/valgrind.bin", "valgrind.bin")
    for name in tools:
        ctx.rename("root/usr/libexec/valgrind/" + name, name)
    for name in libraries:
        ctx.rename("root/usr/lib/%s-linux-gnu/%s" % (cpu, name), name)
    for name in ["valgrind", "libc6"]:
        ctx.rename("root/usr/share/doc/%s/copyright" % name, "COPYRIGHT." + name)
    ctx.delete("root")
    ctx.file("BUILD.bazel", """
package(default_visibility = ["//visibility:public"])
filegroup(name = "loader", srcs = [%r], testonly = True)
filegroup(name = "files", srcs = %r, testonly = True)
""" % (platform.loader, ["valgrind.bin"] + tools + libraries))

valgrind = repository_rule(implementation = _valgrind)
