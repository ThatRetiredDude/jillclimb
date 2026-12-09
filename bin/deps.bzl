"""Pinned crates and enabled features for the host shell. No build scripts."""

load("@rules_rs//rs:rust_library.bzl", "rust_library")

_CLAP = ["error-context", "help", "std", "string", "suggestions", "usage"]

def _crate(version, sha256, edition = "2021", features = [], deps = []):
    return struct(version = version, sha256 = sha256, edition = edition, features = features, deps = deps)

# anyhow's build.rs only probes old or nightly compilers. Our pinned stable
# compiler needs none of those cfgs. The other crates need no build scripts.
_CRATES = {
    "anstyle": _crate(
        "1.0.14",
        "940b3a0ca603d1eade50a4846a2afffd5ef57a9feac2c0e2ec2e14f9ead76000",
        features = ["std"],
    ),
    "anyhow": _crate(
        "1.0.105",
        "2cb931c189b85683d69a5cfad41d4d418671e1ac413dd209f3f2fc31e3cfd902",
        features = ["std"],
    ),
    "bytes": _crate(
        "1.12.2",
        "776dfebd015e2d8732c684a2c71003674ccb49457b539b9e82151ba38e96dd7c",
        features = ["std"],
    ),
    "clap": _crate(
        "4.6.10",
        "50066ca966813ca8957ee15361752f19424a8ff620dbe9c8993d9f99d99b04b3",
        edition = "2024",
        features = _CLAP,
        deps = ["clap_builder"],
    ),
    "clap_builder": _crate(
        "4.6.10",
        "a0ed97c96ef4efb3cc84e09fa388df4463e7cc3224ec38d7b1d9e45749333590",
        edition = "2024",
        features = _CLAP,
        deps = ["anstyle", "clap_lex", "strsim"],
    ),
    "clap_lex": _crate(
        "1.1.2",
        "e0921b3876b3a1df8a1c9f912e7f94342458022c2e84288015893d83c4d62a79",
        edition = "2024",
    ),
    "pin-project-lite": _crate(
        "0.2.19",
        "f120c8d5021b34abd2f2ffd7ee96687cbcd6c54a3e68d86b6169f4a5cd480ffe",
        edition = "2018",
    ),
    "strsim": _crate(
        "0.11.1",
        "7da8b5736845d9f2fcb837ea5d9e2628564b3b043a70948a3f0b778838c5fb4f",
        edition = "2015",
    ),
    "tokio": _crate(
        "1.54.1",
        "b52fd3255258d26fac7264ab5a76b53c13367136dc011d3d6ad4f8ed070396a3",
        features = ["bytes", "fs", "io-std", "io-util", "rt"],
        deps = ["bytes", "pin-project-lite"],
    ),
}

def _fetch(ctx):
    for name, crate in _CRATES.items():
        archive = name + "-" + crate.version
        ctx.download_and_extract(
            url = "https://static.crates.io/crates/%s/%s.crate" % (name, archive),
            type = "tar.gz",
            sha256 = crate.sha256,
            strip_prefix = archive,
            output = name,
        )
    ctx.file("BUILD.bazel", """load("%s", "shell_libraries")
shell_libraries()
""" % Label("//bin:deps.bzl"))
    return ctx.repo_metadata(reproducible = True)

shell_deps = repository_rule(implementation = _fetch)

def shell_libraries():
    """Define the downloaded libraries inside the shell_deps repository."""
    for name, crate in _CRATES.items():
        docs = native.glob([name + "/README.md"], allow_empty = True)
        if name == "clap":
            docs += ["clap/examples/demo.md", "clap/examples/demo.rs"]
        rust_library(
            name = name,
            crate_name = name.replace("-", "_"),
            version = crate.version,
            edition = crate.edition,
            crate_features = crate.features,
            crate_root = name + "/src/lib.rs",
            srcs = native.glob([name + "/src/**/*.rs"]),
            compile_data = docs,
            deps = [":" + dep for dep in crate.deps],
            # Like rules_rs, apply the cap only to downloaded third-party crates.
            # The shared host toolchain forbids unsafe code in first-party crates.
            rustc_flags = ["--cap-lints=allow"],
            visibility = [str(Label("//bin:__pkg__"))] if name in ["anyhow", "clap", "tokio"] else ["//visibility:private"],
        )
