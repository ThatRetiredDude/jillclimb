"""Standalone SpiderMonkey shell from the Ubuntu 26.04 release archive."""

def _spidermonkey(ctx):
    # The development package includes a shell that needs no libmozjs install.
    # Pin the release pocket authenticated by dists/resolute/InRelease.
    ctx.download_and_extract(
        url = "https://archive.ubuntu.com/ubuntu/pool/main/m/mozjs140/libmozjs-140-dev_140.8.0-4_amd64.deb",
        sha256 = "a2ec9efa3e08dc5ae8ab75380a696197cbcab70f60c44e1871138037c67f82f8",
        output = "deb",
    )
    ctx.extract("deb/data.tar.zst", stripPrefix = "usr/lib/x86_64-linux-gnu/mozjs-140")
    ctx.delete("deb")
    ctx.file("BUILD.bazel", 'exports_files(["js140"])\n')
    return ctx.repo_metadata(reproducible = True)

spidermonkey = repository_rule(implementation = _spidermonkey)
