"""Direct host dependencies for rules_rs, which takes a Cargo manifest as input."""

def _pin(version, features):
    return "{ version = %s, default-features = false, features = %s }" % (
        json.encode("=" + version),
        json.encode(features),
    )

_DEPS = {
    "anyhow": _pin("1.0.105", ["std"]),
    "base16ct": _pin("1.0.0", ["alloc"]),
    "base64": _pin("0.22.1", ["alloc"]),
    "clap": _pin("4.6.10", ["error-context", "help", "std", "string", "suggestions", "usage"]),
    "divan": _pin("0.1.21", ["help"]),
    "miniz_oxide": _pin("0.8.9", ["with-alloc"]),
    "rand_mt": _pin("6.1.0", []),
    "serde": _pin("1.0.228", ["derive", "std"]),
    "serde_json": _pin("1.0.157", ["std"]),
    "sha2": _pin("0.11.3", []),
    "spdx": _pin("0.13.8", []),
    "tokio": _pin("1.54.1", ["fs", "io-std", "io-util", "rt"]),
    "wasm-bindgen": _pin("0.2.130", ["std"]),
    "wasmparser": _pin("0.264.0", ["features", "simd", "std", "validate"]),
    "wast": _pin("264.0.0", ["wasm-module"]),
}

def _manifest(ctx):
    ctx.file("src/lib.rs", "")
    ctx.file("BUILD.bazel", 'exports_files(["Cargo.toml"])')
    ctx.file("Cargo.toml", """[package]
name = "jillclimb-deps"
version = "0.0.0"
edition = "2024"

[dependencies]
""" + "".join(["%s = %s\n" % item for item in _DEPS.items()]))
    return ctx.repo_metadata(reproducible = True)

crate_inputs = repository_rule(implementation = _manifest)
